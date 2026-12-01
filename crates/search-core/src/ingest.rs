//! Turn one indexed path into content, an extraction version and searchable
//! chunks. Extraction itself is injected (`Extractor`) so the worker process and
//! in-process tests share the same commit path.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::db::{self, content as content_repo, files as file_repo, Database};
use crate::error::Result;
use crate::model::FileState;
use crate::platform::Platform;

/// Bump whenever parsing behaviour changes; stored on every content row.
pub const EXTRACTOR_VERSION: &str = "0.4.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractStatus {
    Ok,
    Partial,
    Unsupported,
    Failed,
}

impl ExtractStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Partial => "partial",
            Self::Unsupported => "unsupported",
            Self::Failed => "failed",
        }
    }
}

/// Resource bounds applied to every file.
#[derive(Debug, Clone)]
pub struct ExtractBudget {
    pub max_bytes: u64,
    pub max_chunks: usize,
    pub deadline: Duration,
    pub max_text_bytes: usize,
    pub max_image_pixels: u64,
    pub pdf_page_limit: usize,
}

impl Default for ExtractBudget {
    fn default() -> Self {
        Self {
            max_bytes: 256 * 1024 * 1024,
            max_chunks: 300,
            deadline: Duration::from_secs(120),
            // Bounded text: enough for hundreds of pages, and it keeps the FTS
            // transaction for one huge file from blocking the queue.
            max_text_bytes: 512 * 1024,
            max_image_pixels: 24_000_000,
            pdf_page_limit: 200,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractOutcome {
    pub status: ExtractStatus,
    pub chunks: Vec<content_repo::ChunkInput>,
    pub format: String,
    pub error_code: Option<String>,
    pub detail: Option<String>,
    pub extractor_version: String,
}

impl ExtractOutcome {
    pub fn unsupported(format: &str, detail: impl Into<String>) -> Self {
        Self {
            status: ExtractStatus::Unsupported,
            chunks: Vec::new(),
            format: format.to_string(),
            error_code: Some("unsupported_format".into()),
            detail: Some(detail.into()),
            extractor_version: EXTRACTOR_VERSION.to_string(),
        }
    }

    pub fn failed(format: &str, code: &str, detail: impl Into<String>) -> Self {
        Self {
            status: ExtractStatus::Failed,
            chunks: Vec::new(),
            format: format.to_string(),
            error_code: Some(code.to_string()),
            detail: Some(detail.into()),
            extractor_version: EXTRACTOR_VERSION.to_string(),
        }
    }

    pub fn ok(format: &str, chunks: Vec<content_repo::ChunkInput>) -> Self {
        Self {
            status: ExtractStatus::Ok,
            chunks,
            format: format.to_string(),
            error_code: None,
            detail: None,
            extractor_version: EXTRACTOR_VERSION.to_string(),
        }
    }
}

/// A parser implementation. Must be cancellation-free but bounded by `budget`.
pub trait Extractor: Send + Sync {
    fn extract(&self, path: &Path, ext: &str, budget: &ExtractBudget) -> ExtractOutcome;

    /// Whether OCR is available in this build/environment.
    fn ocr_ready(&self) -> bool {
        false
    }

    /// Whether the PDF engine loaded successfully.
    fn pdf_ready(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum IngestOutcome {
    Extracted {
        chunks: usize,
    },
    Deduped {
        content_id: i64,
    },
    MetadataOnly {
        reason: String,
    },
    /// The file changed since the job was queued; the scanner will requeue it.
    Stale,
    Failed {
        code: String,
        retryable: bool,
    },
    Missing,
}

pub fn hash_file(path: &Path, max_bytes: u64) -> Result<(String, u64, bool)> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut total: u64 = 0;
    let mut truncated = false;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > max_bytes {
            truncated = true;
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok((hex::encode(hasher.finalize()), total, truncated))
}

/// Process one queued extraction job.
pub fn ingest_path(
    db: &Database,
    platform: &dyn Platform,
    path_id: i64,
    expected_version: i64,
    extractor: &dyn Extractor,
    budget: &ExtractBudget,
) -> Result<IngestOutcome> {
    let started = Instant::now();
    let row = {
        let conn = db.writer()?;
        file_repo::get(&conn, path_id)?
    };
    let Some(row) = row else {
        return Ok(IngestOutcome::Missing);
    };
    if row.observed_version != expected_version {
        return Ok(IngestOutcome::Stale);
    }
    if row.is_cloud_placeholder {
        return Ok(IngestOutcome::MetadataOnly {
            reason: "cloud_placeholder".into(),
        });
    }
    let visible = {
        let conn = db.writer()?;
        file_repo::has_visible_source(&conn, path_id)?
    };
    if !visible {
        return Ok(IngestOutcome::MetadataOnly {
            reason: "source_disabled".into(),
        });
    }

    // Re-read metadata: the file may have been rewritten after the scan.
    let path = std::path::PathBuf::from(&row.display_path);
    let current = match platform.file_meta(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == crate::error::ErrorKind::NotFound => {
            return Ok(IngestOutcome::Missing);
        }
        Err(error) => {
            let conn = db.writer()?;
            file_repo::set_state(&conn, path_id, FileState::Restricted, None)?;
            return Ok(IngestOutcome::Failed {
                code: format!("meta_{}", error.kind().as_str()),
                retryable: error.retryable(),
            });
        }
    };
    if current.size != row.size || current.mtime_ns != row.mtime_ns {
        return Ok(IngestOutcome::Stale);
    }

    let (sha256, byte_size, truncated) = match hash_file(&path, budget.max_bytes) {
        Ok(value) => value,
        Err(error) => {
            let conn = db.writer()?;
            let state = if error.kind() == crate::error::ErrorKind::Permission {
                FileState::Restricted
            } else {
                FileState::Failed
            };
            file_repo::set_state(&conn, path_id, state, None)?;
            return Ok(IngestOutcome::Failed {
                code: format!("hash_{}", error.kind().as_str()),
                retryable: error.retryable(),
            });
        }
    };
    if truncated {
        return Ok(IngestOutcome::Failed {
            code: "file_too_large".into(),
            retryable: false,
        });
    }

    let format = if current.ext().is_empty() {
        "binary".to_string()
    } else {
        current.ext()
    };

    let (content_id, already_extracted) = {
        let conn = db.writer()?;
        let content_id =
            content_repo::get_or_create(&conn, &sha256, byte_size as i64, &format, &db::now())?;
        let state = content_repo::extract_state(&conn, content_id)?;
        let active = content_repo::active_extraction(&conn, content_id)?;
        let extracted = state.as_deref() == Some("extracted") && active.is_some();
        (content_id, extracted)
    };

    if already_extracted {
        let conn = db.writer()?;
        file_repo::set_state(&conn, path_id, FileState::Extracted, Some(content_id))?;
        return Ok(IngestOutcome::Deduped { content_id });
    }

    if started.elapsed() > budget.deadline {
        return Ok(IngestOutcome::Failed {
            code: "deadline_exceeded".into(),
            retryable: true,
        });
    }

    let outcome = extractor.extract(&path, &format, budget);
    let at = db::now();
    let mut conn = db.writer()?;
    let tx = conn.transaction()?;
    let extraction_id =
        content_repo::begin_extraction(&tx, content_id, &outcome.extractor_version, &at)?;

    match outcome.status {
        ExtractStatus::Ok | ExtractStatus::Partial => {
            let chunks: Vec<content_repo::ChunkInput> = outcome
                .chunks
                .iter()
                .take(budget.max_chunks)
                .cloned()
                .collect();
            let count = content_repo::finish_extraction(
                &tx,
                extraction_id,
                content_id,
                &chunks,
                outcome.status.as_str(),
                outcome.error_code.as_deref(),
                &at,
            )?;
            let state = if count > 0 {
                FileState::Extracted
            } else {
                FileState::MetadataOnly
            };
            file_repo::set_state(&tx, path_id, state, Some(content_id))?;
            tx.commit()?;
            Ok(IngestOutcome::Extracted { chunks: count })
        }
        ExtractStatus::Unsupported => {
            content_repo::finish_extraction(
                &tx,
                extraction_id,
                content_id,
                &[],
                "unsupported",
                outcome.error_code.as_deref(),
                &at,
            )?;
            file_repo::set_state(&tx, path_id, FileState::MetadataOnly, Some(content_id))?;
            tx.commit()?;
            Ok(IngestOutcome::MetadataOnly {
                reason: outcome
                    .detail
                    .clone()
                    .unwrap_or_else(|| "unsupported_format".into()),
            })
        }
        ExtractStatus::Failed => {
            content_repo::mark_failed(
                &tx,
                content_id,
                Some(extraction_id),
                outcome.error_code.as_deref().unwrap_or("extract_failed"),
                &at,
            )?;
            file_repo::set_state(&tx, path_id, FileState::Failed, Some(content_id))?;
            tx.commit()?;
            Ok(IngestOutcome::Failed {
                code: outcome
                    .error_code
                    .unwrap_or_else(|| "extract_failed".into()),
                retryable: true,
            })
        }
    }
}

/// Human-readable names for extraction error codes shown in the UI.
pub fn describe_error(code: &str) -> &'static str {
    match code {
        "encrypted" => "文件已加密，无法解析",
        "unsupported_format" => "该格式仅索引文件名",
        "corrupt" => "文件内容损坏",
        "deadline_exceeded" => "解析超时",
        "file_too_large" => "文件超过大小上限",
        "ocr_unavailable" => "本机 OCR 组件未就绪",
        "pdf_unavailable" => "PDF 组件未就绪",
        "permission" => "当前用户无法读取",
        _ => "解析失败",
    }
}
