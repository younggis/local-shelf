//! Background maintenance: the scan/extract pipeline, startup discovery and the
//! daily/idle/manual scheduler.

use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use tauri::{AppHandle, Emitter};

use search_core::db::{scans as scan_repo, sources as source_repo};
use search_core::discover;
use search_core::ingest::ExtractBudget;
use search_core::model::{ScanRequest, ScanState, ScanTrigger, Source};
use search_core::scan::{self, ScanProgress};
use search_core::{jobs, scheduler};

use crate::state::AppState;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineSummary {
    pub scan_id: i64,
    pub state: ScanState,
    pub processed: i64,
    pub discovered: i64,
    pub errors: i64,
    pub queued_jobs: i64,
    pub extracted: i64,
    pub failed: i64,
    pub duration_ms: u64,
    pub cancelled: bool,
}

/// Re-run source discovery and persist the result, keeping user choices.
pub fn refresh_sources(state: &AppState) -> search_core::Result<Vec<Source>> {
    let mut outcome = discover::discover(state.platform.as_ref(), &state.rules);
    // Whole-computer default: every readable fixed drive becomes a volume source
    // (documents + images only, image OCR off). Users can disable individual
    // drives; the switch below stops future automatic registration.
    if state.settings().auto_scan_drives {
        outcome
            .sources
            .extend(discover::auto_drive_sources(state.platform.as_ref()));
    }
    let reports = outcome.reports.clone();
    scan::register_sources(&state.db, &outcome.sources)?;
    if let Ok(mut guard) = state.rule_reports.lock() {
        *guard = reports;
    }
    let conn = state.db.writer()?;
    source_repo::list(&conn, true)
}

/// Start a scan + extraction pipeline unless one is already running.
///
/// Repeated triggers are coalesced: the caller gets `false` when work was already
/// in flight, which implements the plan's "multiple clicks create one task".
pub fn spawn_pipeline(app: AppHandle, state: Arc<AppState>, request: ScanRequest) -> bool {
    if state.busy.swap(true, Ordering::SeqCst) {
        return false;
    }
    state.cancel.reset();
    std::thread::spawn(move || {
        let result = run_pipeline(&app, &state, &request);
        state.busy.store(false, Ordering::SeqCst);
        if let Ok(mut progress) = state.last_progress.lock() {
            *progress = None;
        }
        match result {
            Ok(summary) => {
                let _ = app.emit("maintenance://done", &summary);
                tracing::info!(
                    scan_id = summary.scan_id,
                    processed = summary.processed,
                    extracted = summary.extracted,
                    "maintenance finished"
                );
            }
            Err(error) => {
                tracing::error!(%error, "maintenance failed");
                let _ = app.emit(
                    "maintenance://error",
                    serde_json::json!({
                        "kind": error.kind(),
                        "message": error.message(),
                    }),
                );
            }
        }
    });
    true
}

fn run_pipeline(
    app: &AppHandle,
    state: &Arc<AppState>,
    request: &ScanRequest,
) -> search_core::Result<PipelineSummary> {
    let started = Instant::now();
    let mut progress = |snapshot: ScanProgress| {
        if let Ok(mut guard) = state.last_progress.lock() {
            *guard = Some(snapshot.clone());
        }
        let _ = app.emit("scan://progress", &snapshot);
    };
    let outcome = scan::run(
        &state.db,
        state.platform.as_ref(),
        request,
        &state.cancel,
        &mut progress,
    )?;
    let _ = app.emit("scan://done", &outcome);

    let settings = state.settings();

    // Chat exports are imported right after the scan, before the (possibly long)
    // extraction pass, so new messages become searchable without waiting for OCR.
    if settings.chat_import_enabled && !state.cancel.is_cancelled() {
        let configured = settings.chat_import_dir.trim();
        let dir = if configured.is_empty() {
            search_core::chat::default_export_dir(&state.paths.data_dir)
        } else {
            std::path::PathBuf::from(configured)
        };
        if let Err(error) = std::fs::create_dir_all(&dir) {
            tracing::warn!(%error, path = %dir.display(), "cannot prepare chat export dir");
        } else {
            match search_core::chat::import_dir(&state.db, &dir, &state.cancel) {
                Ok(report) => {
                    tracing::info!(
                        imported = report.files_imported,
                        messages = report.messages,
                        "chat import finished"
                    );
                    let _ = app.emit("chat://imported", &report);
                }
                Err(error) => {
                    tracing::warn!(%error, "chat import failed");
                    let _ = app.emit(
                        "chat://error",
                        serde_json::json!({ "message": error.message() }),
                    );
                }
            }
        }
    }

    let budget = ExtractBudget {
        max_bytes: settings.max_file_bytes as u64,
        ..Default::default()
    };

    let (extracted, failed) = {
        // Parallel lanes: OCR is CPU-bound and does not hold the database lock
        // while parsing, so a few lanes raise throughput substantially. Writes
        // stay serialized by the single-writer SQLite connection.
        let lanes = settings.extract_concurrency.clamp(1, 4) as usize;
        let extracted_total = AtomicI64::new(0);
        let failed_total = AtomicI64::new(0);
        let platform = state.platform.clone();
        let extractor = state.extractor.clone();
        let db = state.db.clone();
        let cancel = state.cancel.clone();
        let app_handle = app.clone();
        let progress_state = state.clone();
        let scan_id = outcome.scan_id;

        std::thread::scope(|scope| {
            for _ in 0..lanes {
                let platform = platform.clone();
                let extractor = extractor.clone();
                let db = db.clone();
                let cancel = cancel.clone();
                let app_handle = app_handle.clone();
                let progress_state = progress_state.clone();
                let extracted_total = &extracted_total;
                let failed_total = &failed_total;
                let budget = &budget;
                scope.spawn(move || loop {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let report = match jobs::drain_once(
                        &db,
                        platform.as_ref(),
                        extractor.as_ref(),
                        1,
                        budget,
                    ) {
                        Ok(report) => report,
                        Err(error) => {
                            tracing::warn!(%error, "extraction lane stopped");
                            break;
                        }
                    };
                    if report.processed == 0 {
                        break;
                    }
                    let extracted = extracted_total.fetch_add(report.extracted, Ordering::Relaxed)
                        + report.extracted;
                    let failed =
                        failed_total.fetch_add(report.failed, Ordering::Relaxed) + report.failed;
                    if let Ok(mut guard) = progress_state.last_progress.lock() {
                        *guard = Some(ScanProgress {
                            scan_id,
                            phase: "extracting".to_string(),
                            processed: extracted,
                            discovered: 0,
                            error_count: failed,
                            current_root: String::new(),
                            current_source: "正在解析正文与图片文字".to_string(),
                        });
                    }
                    let _ = app_handle.emit(
                        "index://progress",
                        serde_json::json!({
                            "pending": jobs::pending(&db).unwrap_or(0),
                            "extracted": extracted,
                            "failed": failed,
                        }),
                    );
                });
            }
        });
        (
            extracted_total.load(Ordering::Relaxed),
            failed_total.load(Ordering::Relaxed),
        )
    };

    // Semantic index: only when the user enabled it. Failures never touch the
    // keyword index — the pipeline reports and continues.
    if settings.embedding_enabled {
        if let Some(embedder) = crate::model_runtime::build_embedder(&settings) {
            let deadline = Duration::from_secs(300);
            match search_core::embed::drain(&state.db, embedder.as_ref(), deadline, &state.cancel) {
                Ok(report) => {
                    tracing::info!(
                        embedded = report.embedded,
                        remaining = report.remaining,
                        "embedding pass finished"
                    );
                    let _ = app.emit("embed://done", &report);
                }
                Err(error) => {
                    tracing::warn!(%error, "embedding pass failed");
                    let _ = app.emit(
                        "embed://error",
                        serde_json::json!({ "message": error.message() }),
                    );
                }
            }
        }
    }

    Ok(PipelineSummary {
        scan_id: outcome.scan_id,
        state: outcome.state,
        processed: outcome.processed,
        discovered: outcome.discovered,
        errors: outcome.error_count,
        queued_jobs: outcome.queued_jobs,
        extracted,
        failed,
        duration_ms: started.elapsed().as_millis() as u64,
        cancelled: outcome.cancelled,
    })
}

fn last_success(state: &AppState) -> Option<DateTime<Utc>> {
    let conn = state.db.writer().ok()?;
    let raw = scan_repo::last_success(&conn).ok()??;
    DateTime::parse_from_rfc3339(&raw)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

/// Trigger the first scan when this installation has never completed one.
pub fn initial_scan_if_needed(app: AppHandle, state: Arc<AppState>) {
    let latest = {
        let Ok(conn) = state.db.writer() else {
            return;
        };
        scan_repo::latest(&conn).ok().flatten()
    };
    let settings = state.settings();
    if latest.is_some() {
        return;
    }
    if !settings.run_on_startup {
        return;
    }
    let _ = refresh_sources(&state);
    spawn_pipeline(app, state, ScanRequest::all(ScanTrigger::FirstRun));
}

/// Background scheduler: one tick every 20 seconds.
pub fn spawn_scheduler(app: AppHandle, state: Arc<AppState>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(20));
        if state.is_busy() {
            continue;
        }
        let settings = state.settings();
        let now = Local::now();
        let last = last_success(&state);

        let trigger = match settings.schedule_mode {
            search_core::model::ScheduleMode::Manual => None,
            search_core::model::ScheduleMode::Daily => {
                match scheduler::should_catch_up(last, now, &settings.daily_time) {
                    Ok(true) => Some(ScanTrigger::Daily),
                    _ => None,
                }
            }
            search_core::model::ScheduleMode::Idle => {
                let idle = state.platform.idle_seconds().unwrap_or(0);
                let threshold = settings.idle_seconds as u64;
                let recently_run = last
                    .map(|at| (Utc::now() - at).num_minutes() < 60)
                    .unwrap_or(false);
                if idle >= threshold && !recently_run {
                    Some(ScanTrigger::Idle)
                } else {
                    None
                }
            }
        };

        if let Some(trigger) = trigger {
            let stale = {
                let mut guard = state
                    .last_auto_trigger
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                match *guard {
                    Some(at) if at.elapsed() < Duration::from_secs(300) => false,
                    _ => {
                        *guard = Some(Instant::now());
                        true
                    }
                }
            };
            if stale {
                tracing::info!(?trigger, "scheduled scan triggered");
                spawn_pipeline(app.clone(), state.clone(), ScanRequest::all(trigger));
            }
        }
    });
}
