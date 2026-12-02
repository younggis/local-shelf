//! Scan orchestration: discover → enumerate → upsert metadata → enqueue bodies.
//!
//! Deletion is conservative by construction: a path is only retired when its
//! source root was enumerated without any access failure and the scan was not
//! cancelled. A permission error can therefore never look like a deletion.

use std::collections::HashMap;

use crate::db::{
    self, files as file_repo, jobs as job_repo, scans as scan_repo, sources as source_repo,
    Database,
};
use crate::error::{CoreError, Result};
use crate::model::{FileMeta, ScanRequest, ScanState, ScanStatus, SourceState};
use crate::platform::{CancelFlag, Platform, WalkControl};
use crate::Result as CoreResult;

/// Progress emitted while a scan runs, for the UI and the tray.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub scan_id: i64,
    pub phase: String,
    pub processed: i64,
    pub discovered: i64,
    pub error_count: i64,
    pub current_root: String,
    pub current_source: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanOutcome {
    pub scan_id: i64,
    pub state: ScanState,
    pub processed: i64,
    pub discovered: i64,
    pub error_count: i64,
    pub complete: bool,
    pub cancelled: bool,
    pub duration_ms: u64,
    pub queued_jobs: i64,
}

const BATCH_SIZE: usize = 400;

/// Per-source indexing policy used while walking and while flushing batches.
#[derive(Debug, Clone)]
struct ScanSource {
    id: i64,
    root_key: String,
    display_path: String,
    label: String,
    /// Index only documents and images below this root.
    whole_drive: bool,
    /// Send images under this root to OCR; whole-drive roots default to false.
    ocr_images: bool,
}

impl ScanSource {
    fn covers(&self, path_key: &str) -> bool {
        crate::paths::is_within(path_key, &self.root_key)
    }
}

/// Write one batch of observed metadata and queue body extraction.
fn flush_batch(
    db: &Database,
    batch: &mut Vec<FileMeta>,
    covering: &[ScanSource],
    scan_id: i64,
) -> CoreResult<(i64, i64, i64)> {
    if batch.is_empty() {
        return Ok((0, 0, 0));
    }
    let at = db::now();
    let mut conn = db.writer()?;
    let tx = conn.transaction()?;
    let mut discovered = 0i64;
    let mut queued = 0i64;
    let seen = batch.len() as i64;

    for meta in batch.drain(..) {
        let path_key = crate::paths::path_key(&meta.path);
        let matched: Vec<&ScanSource> = covering
            .iter()
            .filter(|source| source.covers(&path_key))
            .collect();
        // Whole-drive roots index images by name by default: a first full-disk
        // pass must not put every screenshot in the OCR queue. A nested source
        // that does want OCR (Pictures, a chat image dir) keeps the file parsed.
        let skip_extraction = crate::formats::is_image(&meta.ext())
            && !matched.is_empty()
            && matched
                .iter()
                .all(|source| source.whole_drive && !source.ocr_images);

        let outcome = file_repo::upsert_seen(&tx, &meta, scan_id, &at, skip_extraction)?;
        if outcome.is_new {
            discovered += 1;
        }
        for source in matched {
            file_repo::link_source(&tx, outcome.path_id, source.id, scan_id)?;
        }
        if outcome.needs_extraction && (outcome.is_new || outcome.changed) {
            let ext = meta.ext();
            let priority = if crate::formats::is_image(&ext) {
                200
            } else {
                100
            };
            // Stale queued jobs for an older version are harmless: the worker
            // compares `observedVersion` before committing and discards them, so
            // no per-file index scan is needed here (that scan was O(n²)).
            let payload = serde_json::json!({
                "pathId": outcome.path_id,
                "path": meta.display_path,
                "ext": ext,
                "observedVersion": outcome.observed_version,
                "size": meta.size,
                "mtimeNs": meta.mtime_ns,
            })
            .to_string();
            let key = format!(
                "extract:{}:{}:{}:{}",
                outcome.path_id, outcome.observed_version, meta.size, meta.mtime_ns
            );
            if job_repo::enqueue(&tx, job_repo::KIND_EXTRACT, &key, &payload, priority, &at)?
                .is_some()
            {
                queued += 1;
            }
        }
    }
    tx.commit()?;
    Ok((discovered, queued, seen))
}

/// Run one scan batch.
pub fn run(
    db: &Database,
    platform: &dyn Platform,
    request: &ScanRequest,
    cancel: &CancelFlag,
    on_progress: &mut dyn FnMut(ScanProgress),
) -> Result<ScanOutcome> {
    let started = std::time::Instant::now();
    let at = db::now();

    let scan_id = {
        let conn = db.writer()?;
        scan_repo::create(&conn, request, &at)?
    };
    {
        let conn = db.writer()?;
        scan_repo::mark_running(&conn, scan_id, &at)?;
    }

    // Resolve the target sources: an explicit selection stays inside enabled rows.
    let sources = {
        let conn = db.writer()?;
        let all = source_repo::list(&conn, false)?;
        if request.source_ids.is_empty() {
            all
        } else {
            all.into_iter()
                .filter(|source| request.source_ids.contains(&source.id))
                .collect()
        }
    };

    let mut error_count = 0i64;
    let mut processed = 0i64;
    let mut discovered = 0i64;
    let mut queued = 0i64;
    let mut cancelled = false;
    let mut complete_map: HashMap<i64, bool> =
        sources.iter().map(|source| (source.id, true)).collect();

    // Shortest roots first so a nested root reuses the covering walk; whole-drive
    // roots go last so their allowlist never hides a dedicated source.
    let mut ordered: Vec<ScanSource> = sources
        .iter()
        .map(|source| ScanSource {
            id: source.id,
            root_key: source.root_key.clone(),
            display_path: source.display_path.clone(),
            label: source.label.clone(),
            whole_drive: source.whole_drive,
            ocr_images: source.ocr_images,
        })
        .collect();
    ordered.sort_by_key(|source| (source.whole_drive, source.root_key.len()));

    let covering: Vec<ScanSource> = ordered.clone();

    let mut covered: Vec<String> = Vec::new();
    for source in &ordered {
        let (source_id, root_key, display_path, label) = (
            &source.id,
            &source.root_key,
            &source.display_path,
            &source.label,
        );
        if cancel.is_cancelled() {
            cancelled = true;
            break;
        }
        // A whole-drive root must always be walked, even when a shorter root was
        // already visited (the reverse nesting cannot happen in practice).
        if !source.whole_drive
            && covered
                .iter()
                .any(|root| crate::paths::is_within(root_key, root))
        {
            continue;
        }
        covered.push(root_key.clone());

        {
            let conn = db.writer()?;
            source_repo::set_state(&conn, *source_id, SourceState::Scanning)?;
        }

        let root = std::path::PathBuf::from(display_path);
        let mut batch: Vec<FileMeta> = Vec::new();
        let mut flush_error: Option<CoreError> = None;
        let mut seen_here = 0i64;
        let whole_drive = source.whole_drive;

        let root_complete = {
            let mut visitor = |meta: FileMeta| -> Result<WalkControl> {
                // Whole-volume roots only keep documents and images; skipping
                // here means exe/dll/cache entries never create an index row.
                if whole_drive && !crate::formats::is_indexable(&meta.ext()) {
                    return Ok(WalkControl::Continue);
                }
                batch.push(meta);
                seen_here += 1;
                if batch.len() >= BATCH_SIZE {
                    match flush_batch(db, &mut batch, &covering, scan_id) {
                        Ok((new_files, new_jobs, _seen)) => {
                            discovered += new_files;
                            queued += new_jobs;
                            processed += BATCH_SIZE as i64;
                        }
                        Err(error) => {
                            flush_error = Some(error);
                            return Ok(WalkControl::Stop);
                        }
                    }
                    on_progress(ScanProgress {
                        scan_id,
                        phase: "enumerating".to_string(),
                        processed,
                        discovered,
                        error_count,
                        current_root: display_path.clone(),
                        current_source: label.clone(),
                    });
                }
                Ok(WalkControl::Continue)
            };
            let summary = platform.walk_root(&root, cancel, &mut visitor);
            if let Some(error) = &flush_error {
                return Err(error.clone());
            }
            let (new_files, new_jobs, seen) = flush_batch(db, &mut batch, &covering, scan_id)?;
            discovered += new_files;
            queued += new_jobs;
            processed += seen;
            error_count += summary.errors.len() as i64;
            if summary.cancelled {
                cancelled = true;
            }
            summary.complete && !summary.cancelled
        };

        // A failed walk invalidates deletion for every source it covered.
        for other in &ordered {
            if crate::paths::is_within(&other.root_key, root_key) {
                let entry = complete_map.entry(other.id).or_insert(true);
                *entry = *entry && root_complete;
            }
        }

        let state = if root_complete {
            SourceState::Online
        } else {
            SourceState::Partial
        };
        {
            let conn = db.writer()?;
            scan_repo::update_progress(&conn, scan_id, processed, discovered, error_count, None)?;
            source_repo::set_state(&conn, *source_id, state)?;
        }
        on_progress(ScanProgress {
            scan_id,
            phase: "enumerated".to_string(),
            processed,
            discovered,
            error_count,
            current_root: display_path.clone(),
            current_source: label.clone(),
        });
    }

    // Finalize: retire unseen paths only for fully enumerated sources.
    let finalize_at = db::now();
    for source in &sources {
        let source_complete = *complete_map.get(&source.id).unwrap_or(&false);
        if !source_complete || cancelled {
            let conn = db.writer()?;
            source_repo::set_state(&conn, source.id, SourceState::Partial)?;
            continue;
        }
        let mut conn = db.writer()?;
        let tx = conn.transaction()?;
        file_repo::deactivate_unseen_links(&tx, source.id, scan_id)?;
        file_repo::soft_delete_orphans(&tx, &finalize_at)?;
        source_repo::mark_scanned(&tx, source.id, SourceState::Online)?;
        tx.commit()?;
    }

    let state = if cancelled {
        ScanState::Cancelled
    } else {
        ScanState::Completed
    };
    let finished = db::now();
    {
        let conn = db.writer()?;
        scan_repo::finish(&conn, scan_id, state, !cancelled, &finished)?;
    }

    Ok(ScanOutcome {
        scan_id,
        state,
        processed,
        discovered,
        error_count,
        complete: !cancelled,
        cancelled,
        duration_ms: started.elapsed().as_millis() as u64,
        queued_jobs: queued,
    })
}

/// Register discovered sources, preserving user enable/disable choices.
pub fn register_sources(
    db: &Database,
    discovered: &[crate::model::DiscoveredSource],
) -> Result<usize> {
    let at = db::now();
    let mut conn = db.writer()?;
    let tx = conn.transaction()?;
    let mut count = 0;
    for source in discovered {
        source_repo::upsert(&tx, source, &at)?;
        count += 1;
    }
    tx.commit()?;
    Ok(count)
}

/// Repair the queue after an unclean shutdown.
pub fn recover(db: &Database) -> Result<i64> {
    let at = db::now();
    let conn = db.writer()?;
    let recovered = job_repo::recover_expired(&conn, &at)? as i64;
    let unfinished = scan_repo::unfinished(&conn)?;
    for id in unfinished {
        scan_repo::finish(&conn, id, ScanState::Cancelled, false, &at)?;
    }
    Ok(recovered)
}

/// Latest scan status with the phase the UI should show.
pub fn status(db: &Database, scan_id: i64) -> Result<Option<ScanStatus>> {
    let conn = db.writer()?;
    scan_repo::status(&conn, scan_id)
}

/// Index counters used by the status page.
pub fn index_status(
    db: &Database,
    worker_ready: bool,
    ocr_ready: bool,
    pdf_ready: bool,
) -> Result<crate::model::IndexStatus> {
    let conn = db.writer()?;
    let (files, contents, chunks) = db::content::counts(&conn)?;
    let jobs = job_repo::counts(&conn)?;
    let sources = source_repo::list(&conn, true)?;
    let placeholder: i64 = conn.query_row(
        "SELECT count(*) FROM file_paths WHERE deleted_at IS NULL AND is_cloud_placeholder = 1",
        [],
        |row| row.get(0),
    )?;
    let last_scan = scan_repo::latest(&conn)?;
    Ok(crate::model::IndexStatus {
        file_count: files,
        content_count: contents,
        chunk_count: chunks,
        pending_jobs: jobs.queued + jobs.running,
        failed_jobs: jobs.failed,
        source_count: sources.len() as i64,
        enabled_source_count: sources.iter().filter(|source| source.enabled).count() as i64,
        placeholder_count: placeholder,
        db_bytes: db.disk_usage(),
        last_scan_finished_at: last_scan.as_ref().and_then(|scan| scan.finished_at.clone()),
        last_scan_state: last_scan.map(|scan| scan.state.as_str().to_string()),
        worker_ready,
        ocr_ready,
        pdf_ready,
    })
}
