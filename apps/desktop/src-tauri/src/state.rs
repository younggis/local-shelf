//! Shared application state for the Tauri commands and background workers.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use search_core::db::{Database, StorageCheck};
use search_core::discover::{RuleReport, RuleSet};
use search_core::model::Settings;
use search_core::platform::{CancelFlag, Platform};
use search_core::scan::ScanProgress;

use crate::extraction::ExtractionService;
use crate::paths::AppPaths;

pub struct AppState {
    pub db: Arc<Database>,
    pub platform: Arc<dyn Platform>,
    pub extractor: Arc<ExtractionService>,
    pub settings: Mutex<Settings>,
    pub paths: AppPaths,
    pub cancel: CancelFlag,
    /// Cooperative cancellation for an in-flight answer request.
    pub answer_cancel: CancelFlag,
    /// True while a scan or extraction pipeline is running.
    pub busy: AtomicBool,
    pub last_progress: Mutex<Option<ScanProgress>>,
    pub rules: RuleSet,
    pub rule_reports: Mutex<Vec<RuleReport>>,
    pub storage: StorageCheck,
    /// Guards against re-triggering the idle scheduler repeatedly.
    pub last_auto_trigger: Mutex<Option<Instant>>,
    /// Set by the tray "quit" item so closing the window really exits.
    pub quitting: AtomicBool,
}

impl AppState {
    pub fn new(
        db: Arc<Database>,
        platform: Arc<dyn Platform>,
        extractor: Arc<ExtractionService>,
        settings: Settings,
        paths: AppPaths,
        rules: RuleSet,
        storage: StorageCheck,
    ) -> Self {
        Self {
            db,
            platform,
            extractor,
            settings: Mutex::new(settings),
            paths,
            cancel: CancelFlag::new(),
            answer_cancel: CancelFlag::new(),
            busy: AtomicBool::new(false),
            last_progress: Mutex::new(None),
            rules,
            rule_reports: Mutex::new(Vec::new()),
            storage,
            last_auto_trigger: Mutex::new(None),
            quitting: AtomicBool::new(false),
        }
    }

    pub fn settings(&self) -> Settings {
        self.settings
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub fn capabilities(&self) -> serde_json::Value {
        let status = self.extractor.status_snapshot();
        serde_json::json!({
            "pdfReady": status.pdf_ready,
            "pdfDetail": status.pdf_detail,
            "ocrReady": status.ocr.ready,
            "ocrDetail": status.ocr.detail,
            "extractionMode": self.extractor.mode(),
            "fts5": self.storage.fts5,
            "trigram": self.storage.trigram,
            "sqliteVersion": self.storage.sqlite_version,
        })
    }
}
