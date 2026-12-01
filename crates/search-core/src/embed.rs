//! Embedding pipeline: turn missing chunks into stored vectors.
//!
//! The loop is idempotent (it only looks at chunks without a vector for the
//! active profile), bounded in batch size, and cancellable, so an interrupted
//! build resumes instead of restarting. Vectors are validated before they are
//! written: dimension, finiteness and norm must match the profile.

use std::time::{Duration, Instant};

use serde::Serialize;

use crate::db::{vectors, Database};
use crate::error::{CoreError, Result};
use crate::platform::CancelFlag;
use crate::providers::{normalize, validate_vector, Embedder, RRF_K};

/// Chunks per provider call. Small enough to keep memory bounded, large enough
/// to amortize one HTTP round trip.
pub const BATCH_SIZE: usize = 16;
/// Hard cap on characters sent to the embedding model for one chunk.
pub const MAX_EMBED_CHARS: usize = 2_000;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbedReport {
    pub profile_id: i64,
    pub profile: String,
    pub embedded: usize,
    pub failed: usize,
    pub remaining: i64,
    pub cancelled: bool,
    pub took_ms: u64,
}

/// Build vectors for up to `max_batches` batches of missing chunks.
pub fn run_once(
    db: &Database,
    embedder: &dyn Embedder,
    max_batches: usize,
    cancel: &CancelFlag,
) -> Result<EmbedReport> {
    let started = Instant::now();
    let profile = embedder.profile();
    let profile_id = {
        let conn = db.writer()?;
        vectors::upsert_profile(&conn, &profile)?
    };
    let mut report = EmbedReport {
        profile_id,
        profile: profile.label(),
        ..Default::default()
    };

    for _ in 0..max_batches.max(1) {
        if cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let batch = {
            let conn = db.writer()?;
            vectors::missing_chunks(&conn, profile_id, BATCH_SIZE)?
        };
        if batch.is_empty() {
            break;
        }

        let texts: Vec<String> = batch
            .iter()
            .map(|(_, _, text)| truncate_chars(text, MAX_EMBED_CHARS))
            .collect();
        let embeddings = match embedder.embed(&texts) {
            Ok(values) => values,
            Err(error) => {
                report.failed += batch.len();
                report.remaining = {
                    let conn = db.writer()?;
                    vectors::count_missing(&conn, profile_id)?
                };
                // Configuration errors (dimension mismatch) must surface; a
                // transport error also stops the run so the caller can report it.
                return Err(error);
            }
        };
        if embeddings.len() != batch.len() {
            return Err(CoreError::unavailable("嵌入服务返回的向量数量与输入不一致"));
        }

        let mut conn = db.writer()?;
        let tx = conn.transaction()?;
        for ((chunk_id, _, _), mut values) in batch.iter().zip(embeddings) {
            validate_vector(&values, profile.dims)?;
            if profile.normalize {
                normalize(&mut values);
            }
            vectors::put(&tx, profile_id, *chunk_id, &values)?;
            report.embedded += 1;
        }
        tx.commit()?;
    }

    {
        let conn = db.writer()?;
        report.remaining = vectors::count_missing(&conn, profile_id)?;
    }
    report.took_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

/// Run until the queue is empty, the deadline passes, or the caller cancels.
pub fn drain(
    db: &Database,
    embedder: &dyn Embedder,
    deadline: Duration,
    cancel: &CancelFlag,
) -> Result<EmbedReport> {
    let started = Instant::now();
    let mut total = EmbedReport::default();
    loop {
        if cancel.is_cancelled() || started.elapsed() > deadline {
            total.cancelled = cancel.is_cancelled();
            break;
        }
        let report = run_once(db, embedder, 8, cancel)?;
        if total.profile_id == 0 {
            total.profile_id = report.profile_id;
            total.profile = report.profile.clone();
        }
        total.embedded += report.embedded;
        total.failed += report.failed;
        total.remaining = report.remaining;
        total.cancelled |= report.cancelled;
        if report.remaining == 0 || report.embedded == 0 {
            break;
        }
    }
    total.took_ms = started.elapsed().as_millis() as u64;
    Ok(total)
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    text.chars().take(limit).collect()
}

/// Semantic coverage for the status page.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticCoverage {
    pub profile: Option<String>,
    pub vectors: i64,
    pub chunks: i64,
    pub chunk_limit: usize,
    pub complete: bool,
}

pub fn coverage(db: &Database, embedder: Option<&dyn Embedder>) -> Result<SemanticCoverage> {
    let conn = db.writer()?;
    let chunks: i64 = conn.query_row("SELECT count(*) FROM chunks", [], |row| row.get(0))?;
    let Some(embedder) = embedder else {
        return Ok(SemanticCoverage {
            profile: None,
            vectors: 0,
            chunks,
            chunk_limit: vectors::MAX_VECTORS_IN_MEMORY,
            complete: false,
        });
    };
    let profile = embedder.profile();
    let Some(profile_id) = vectors::find_profile(&conn, &profile)? else {
        return Ok(SemanticCoverage {
            profile: Some(profile.label()),
            vectors: 0,
            chunks,
            chunk_limit: vectors::MAX_VECTORS_IN_MEMORY,
            complete: false,
        });
    };
    let stored = vectors::count(&conn, profile_id)?;
    Ok(SemanticCoverage {
        profile: Some(profile.label()),
        vectors: stored,
        chunks,
        chunk_limit: vectors::MAX_VECTORS_IN_MEMORY,
        complete: stored >= chunks && stored <= vectors::MAX_VECTORS_IN_MEMORY as i64,
    })
}

/// Hybrid rank constant exposed for the UI/testing docs.
pub fn fusion_k() -> f32 {
    RRF_K
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_long_text_on_char_boundaries() {
        let text = "报价单".repeat(1_000);
        let truncated = truncate_chars(&text, 10);
        assert_eq!(truncated.chars().count(), 10);
        assert!(text.starts_with(&truncated));
    }

    #[test]
    fn report_defaults_are_zeroed() {
        let report = EmbedReport::default();
        assert_eq!(report.embedded, 0);
        assert_eq!(report.remaining, 0);
    }
}
