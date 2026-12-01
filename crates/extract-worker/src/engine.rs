//! Extraction engine: dispatches a file to the right parser and reports the
//! availability of native components.

use std::path::Path;
use std::path::PathBuf;

use search_core::ingest::{ExtractBudget, ExtractOutcome, ExtractStatus, Extractor};

use crate::chunk::MAX_CHUNK_CHARS;
use crate::detect::{detect, DetectedFormat};
use crate::ocr::{self, OcrEngine, OcrStatus};
use crate::office;
use crate::pdf::PdfEngine;
use crate::textfile;

#[derive(Debug, Clone, Default)]
pub struct EngineConfig {
    pub pdfium_dir: Option<PathBuf>,
    pub ocr_models_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatus {
    pub pdf_ready: bool,
    pub pdf_detail: String,
    pub ocr: OcrStatus,
    pub extractor_version: String,
}

pub struct Engine {
    pdf: PdfEngine,
    ocr: OcrEngine,
}

impl Engine {
    pub fn new(config: EngineConfig) -> Self {
        Self {
            pdf: PdfEngine::new(config.pdfium_dir),
            ocr: OcrEngine::new(config.ocr_models_dir),
        }
    }

    pub fn status(&self) -> EngineStatus {
        EngineStatus {
            pdf_ready: self.pdf.ready(),
            pdf_detail: self.pdf.status_detail(),
            ocr: self.ocr.status(),
            extractor_version: search_core::ingest::EXTRACTOR_VERSION.to_string(),
        }
    }

    /// PDF: read the text layer, then render pages without text and OCR them.
    fn extract_pdf(&self, path: &Path, budget: &ExtractBudget) -> ExtractOutcome {
        let scan = match self.pdf.scan_text(path, budget) {
            Ok(scan) => scan,
            Err(outcome) => return *outcome,
        };

        let units: Vec<(String, serde_json::Value)> = scan
            .pages
            .iter()
            .map(|(page, text)| (text.clone(), serde_json::json!({ "page": page })))
            .collect();
        let mut chunks = crate::chunk::chunk_units(units, "text", Some("zh"), MAX_CHUNK_CHARS);

        let mut ocr_pages = 0usize;
        let mut ocr_lines = 0usize;
        let mut ocr_failures = 0usize;
        if self.ocr.ready() {
            for page in &scan.empty_pages {
                let Some(image) = self.pdf.render_page(path, *page, 1600) else {
                    ocr_failures += 1;
                    continue;
                };
                match self.ocr.recognize_image(&image, budget) {
                    Ok(lines) if !lines.is_empty() => {
                        ocr_pages += 1;
                        ocr_lines += lines.len();
                        let mut page_chunks = ocr::lines_to_chunks(&lines);
                        for chunk in &mut page_chunks {
                            if let Some(object) = chunk.locator.as_object_mut() {
                                object.insert(
                                    "page".to_string(),
                                    serde_json::Value::Number((*page as i64).into()),
                                );
                            }
                        }
                        chunks.extend(page_chunks);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        ocr_failures += 1;
                        tracing::warn!(page, %error, "pdf page OCR failed");
                    }
                }
            }
        }

        let unread_pages = scan
            .empty_pages
            .len()
            .saturating_sub(ocr_pages)
            .saturating_sub(ocr_failures);
        let partial = scan.truncated || unread_pages > 0;
        let detail = format!(
            "pages={}, text_pages={}, ocr_pages={}, ocr_lines={}",
            scan.page_count,
            scan.pages.len(),
            ocr_pages,
            ocr_lines
        );
        let mut outcome = if partial {
            ExtractOutcome {
                status: ExtractStatus::Partial,
                chunks,
                format: "pdf".into(),
                error_code: Some(if scan.truncated {
                    "page_limit".into()
                } else if self.ocr.ready() {
                    "needs_ocr".into()
                } else {
                    "ocr_unavailable".into()
                }),
                detail: Some(detail.clone()),
                extractor_version: search_core::ingest::EXTRACTOR_VERSION.to_string(),
            }
        } else {
            ExtractOutcome::ok("pdf", chunks)
        };
        outcome.detail = Some(detail);
        outcome
    }
}

impl Extractor for Engine {
    fn extract(&self, path: &Path, ext: &str, budget: &ExtractBudget) -> ExtractOutcome {
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) => {
                let code = if error.kind() == std::io::ErrorKind::PermissionDenied {
                    "permission"
                } else {
                    "read_failed"
                };
                return ExtractOutcome::failed(ext, code, error.to_string());
            }
        };
        if metadata.len() > budget.max_bytes {
            let mut outcome = ExtractOutcome::failed(
                ext,
                "file_too_large",
                format!("{} bytes exceeds budget", metadata.len()),
            );
            outcome.status = ExtractStatus::Partial;
            return outcome;
        }

        match detect(path, ext) {
            DetectedFormat::PlainText => textfile::extract_text(path, budget, false),
            DetectedFormat::Csv => textfile::extract_text(path, budget, true),
            DetectedFormat::Docx => office::extract_docx(path, budget),
            DetectedFormat::Pptx => office::extract_pptx(path, budget),
            DetectedFormat::Xlsx => office::extract_xlsx(path, budget),
            DetectedFormat::Pdf => self.extract_pdf(path, budget),
            DetectedFormat::Image => self.ocr.recognize(path, budget),
            DetectedFormat::OleContainer => {
                ExtractOutcome::unsupported(ext, "加密或旧版 Office 二进制格式，仅索引文件名")
            }
            DetectedFormat::Unsupported => {
                ExtractOutcome::unsupported(ext, "该格式在本版本仅索引文件名")
            }
            DetectedFormat::Unknown => {
                ExtractOutcome::unsupported(ext, "无法可靠识别文件格式，仅索引文件名")
            }
        }
    }

    fn ocr_ready(&self) -> bool {
        self.ocr.ready()
    }

    fn pdf_ready(&self) -> bool {
        self.pdf.ready()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_file(contents: &[u8], name: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(name);
        let mut file = std::fs::File::create(&path).expect("create");
        file.write_all(contents).expect("write");
        (dir, path)
    }

    fn engine() -> Engine {
        Engine::new(EngineConfig::default())
    }

    #[test]
    fn text_file_goes_through_the_text_path() {
        let (_dir, path) = write_file("中文内容 报价单".as_bytes(), "a.txt");
        let budget = ExtractBudget::default();
        let outcome = engine().extract(&path, "txt", &budget);
        assert_eq!(outcome.status, ExtractStatus::Ok);
        assert_eq!(outcome.format, "text");
        assert!(outcome.chunks[0].text.contains("报价单"));
    }

    #[test]
    fn oversized_file_is_partially_indexed_without_reading() {
        let (_dir, path) = write_file(&vec![b'a'; 2048], "big.txt");
        let budget = ExtractBudget {
            max_bytes: 1024,
            ..Default::default()
        };
        let outcome = engine().extract(&path, "txt", &budget);
        assert_eq!(outcome.status, ExtractStatus::Partial);
        assert_eq!(outcome.error_code.as_deref(), Some("file_too_large"));
    }

    #[test]
    fn unsupported_binary_is_metadata_only() {
        let (_dir, path) = write_file(&[0, 1, 2, 3, 0, 0], "blob.dat");
        let budget = ExtractBudget::default();
        let outcome = engine().extract(&path, "dat", &budget);
        assert_eq!(outcome.status, ExtractStatus::Unsupported);
    }

    #[test]
    fn image_without_ocr_is_reported_precisely() {
        let (_dir, path) = write_file(
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0],
            "shot.png",
        );
        let budget = ExtractBudget::default();
        let outcome = engine().extract(&path, "png", &budget);
        assert_eq!(outcome.status, ExtractStatus::Unsupported);
        assert_eq!(outcome.error_code.as_deref(), Some("ocr_unavailable"));
    }

    #[test]
    fn missing_file_reports_read_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("gone.txt");
        let outcome = engine().extract(&path, "txt", &ExtractBudget::default());
        assert_eq!(outcome.status, ExtractStatus::Failed);
        assert_eq!(outcome.error_code.as_deref(), Some("read_failed"));
    }
}
