//! Job runners shared by the desktop app and tests.

use crate::db::{self, jobs as job_repo, Database};
use crate::error::Result;
use crate::ingest::{self, ExtractBudget, Extractor, IngestOutcome};
use crate::platform::Platform;

/// Outcome of one drain pass over the queue.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrainReport {
    pub processed: i64,
    pub extracted: i64,
    pub deduped: i64,
    pub stale: i64,
    pub failed: i64,
    pub metadata_only: i64,
}

/// Process up to `max_jobs` extraction jobs. Returns when the queue is empty or
/// the budget is exhausted; the caller loops until cancelled.
pub fn drain_once(
    db: &Database,
    platform: &dyn Platform,
    extractor: &dyn Extractor,
    max_jobs: i64,
    budget: &ExtractBudget,
) -> Result<DrainReport> {
    let mut report = DrainReport::default();
    for _ in 0..max_jobs {
        let now = db::now();
        let lease_until = (chrono::Utc::now() + chrono::Duration::seconds(150)).to_rfc3339();
        let job = {
            let conn = db.writer()?;
            job_repo::claim(&conn, &now, &lease_until)?
        };
        let Some(job) = job else {
            break;
        };
        report.processed += 1;

        let payload: serde_json::Value = match serde_json::from_str(&job.payload) {
            Ok(value) => value,
            Err(error) => {
                let conn = db.writer()?;
                job_repo::fail(&conn, job.id, &format!("bad payload: {error}"), &db::now())?;
                report.failed += 1;
                continue;
            }
        };
        let path_id = payload["pathId"].as_i64().unwrap_or(0);
        let version = payload["observedVersion"].as_i64().unwrap_or(0);

        let outcome = ingest::ingest_path(db, platform, path_id, version, extractor, budget)?;
        let at = db::now();
        let conn = db.writer()?;
        match outcome {
            IngestOutcome::Extracted { chunks } => {
                job_repo::complete(&conn, job.id, &at)?;
                report.extracted += 1;
                tracing::debug!(path_id, chunks, "extracted");
            }
            IngestOutcome::Deduped { .. } => {
                job_repo::complete(&conn, job.id, &at)?;
                report.deduped += 1;
            }
            IngestOutcome::MetadataOnly { reason } => {
                job_repo::complete(&conn, job.id, &at)?;
                report.metadata_only += 1;
                tracing::debug!(path_id, %reason, "metadata only");
            }
            IngestOutcome::Missing => {
                job_repo::complete(&conn, job.id, &at)?;
            }
            IngestOutcome::Stale => {
                // The file moved on; requeue a fresh job for the current version.
                job_repo::complete(&conn, job.id, &at)?;
                report.stale += 1;
                let row = crate::db::files::get(&conn, path_id)?;
                if let Some(row) = row {
                    if row.state == crate::model::FileState::Extracted {
                        crate::db::files::set_state(
                            &conn,
                            path_id,
                            crate::model::FileState::PendingExtract,
                            None,
                        )?;
                    }
                }
            }
            IngestOutcome::Failed { code, retryable } => {
                if retryable && job.attempts < job.max_attempts {
                    let backoff = 30 * job.attempts.max(1);
                    let next =
                        (chrono::Utc::now() + chrono::Duration::seconds(backoff)).to_rfc3339();
                    job_repo::retry(&conn, job.id, &code, &next, &at)?;
                } else {
                    job_repo::fail(&conn, job.id, &code, &at)?;
                }
                report.failed += 1;
            }
        }
    }
    Ok(report)
}

/// Number of jobs still waiting, used by the UI to show progress.
pub fn pending(db: &Database) -> Result<i64> {
    let conn = db.writer()?;
    job_repo::pending_count(&conn)
}
