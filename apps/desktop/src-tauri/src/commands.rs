//! Tauri IPC surface. Every command validates its input and returns typed
//! errors; the frontend never passes shell strings or file handles.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use search_core::db::{self, scans as scan_repo, sources as source_repo};
use search_core::discover::RuleReport;
use search_core::error::{CoreError, Result};
use search_core::ingest::Extractor;
use search_core::model::{
    IndexStatus, ScanRequest, ScanStatus, ScanTrigger, SearchPage, SearchRequest, Settings, Source,
    SourceKind,
};
use search_core::platform::KnownFolderInfo;
use search_core::{scan, search};

use crate::maintenance;
use crate::state::AppState;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bootstrap {
    pub version: String,
    pub os: String,
    pub data_dir: String,
    pub db_path: String,
    pub settings: Settings,
    pub sources: Vec<Source>,
    pub status: IndexStatus,
    pub last_scan: Option<ScanStatus>,
    pub capabilities: serde_json::Value,
    pub rules: Vec<RuleReport>,
    pub known_folders: Vec<KnownFolderInfo>,
    pub paths: serde_json::Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatus {
    pub running: bool,
    pub progress: Option<scan::ScanProgress>,
    pub last_scan: Option<ScanStatus>,
    pub status: IndexStatus,
    pub jobs: db::jobs::JobCounts,
}

fn index_status(state: &AppState) -> Result<IndexStatus> {
    let settings = state.settings();
    let _ = settings;
    scan::index_status(
        &state.db,
        state.extractor.mode() == crate::extraction::ExtractionMode::Sidecar,
        state.extractor.ocr_ready(),
        state.extractor.pdf_ready(),
    )
}

#[tauri::command]
pub fn get_bootstrap(state: State<'_, Arc<AppState>>) -> Result<Bootstrap> {
    let conn = state.db.writer()?;
    let sources = source_repo::list(&conn, true)?;
    let last_scan = scan_repo::latest(&conn)?;
    drop(conn);
    let rules = state
        .rule_reports
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    Ok(Bootstrap {
        version: env!("CARGO_PKG_VERSION").to_string(),
        os: os_description(),
        data_dir: state.paths.data_dir.display().to_string(),
        db_path: state.paths.db_path.display().to_string(),
        settings: state.settings(),
        sources,
        status: index_status(&state)?,
        last_scan,
        capabilities: state.capabilities(),
        rules,
        known_folders: state.platform.known_folders(),
        paths: state.paths.describe(),
    })
}

fn os_description() -> String {
    format!(
        "{} {} ({})",
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::consts::FAMILY
    )
}

#[tauri::command]
pub fn search_documents(
    state: State<'_, Arc<AppState>>,
    request: SearchRequest,
) -> Result<SearchPage> {
    let conn = state.db.writer()?;
    search::search(&conn, &request)
}

#[tauri::command]
pub fn list_sources(state: State<'_, Arc<AppState>>) -> Result<Vec<Source>> {
    let conn = state.db.writer()?;
    source_repo::list(&conn, true)
}

#[tauri::command]
pub fn set_source_enabled(state: State<'_, Arc<AppState>>, id: i64, enabled: bool) -> Result<()> {
    let conn = state.db.writer()?;
    if source_repo::get(&conn, id)?.is_none() {
        return Err(CoreError::not_found("来源不存在"));
    }
    source_repo::set_enabled(&conn, id, enabled)?;
    if enabled {
        search_core::db::files::reactivate_links(&conn, id)?;
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddSourceRequest {
    pub path: String,
    #[serde(default)]
    pub label: Option<String>,
}

#[tauri::command]
pub fn add_source(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    request: AddSourceRequest,
) -> Result<Source> {
    let path = Path::new(&request.path);
    if !path.is_dir() {
        return Err(CoreError::invalid("请选择一个可读的文件夹"));
    }
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let label = request
        .label
        .or_else(|| {
            canonical
                .file_name()
                .map(|value| value.to_string_lossy().to_string())
        })
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "自定义目录".to_string());

    let discovered = search_core::model::DiscoveredSource::new(
        "manual.user",
        1,
        label,
        SourceKind::Manual,
        canonical.clone(),
    )
    .verified()
    .with_evidence("user_added");
    let id = {
        let conn = state.db.writer()?;
        source_repo::upsert(&conn, &discovered, &db::now())?
    };
    let state_arc = state.inner().clone();
    maintenance::spawn_pipeline(
        app,
        state_arc,
        ScanRequest {
            trigger: ScanTrigger::Manual,
            source_ids: vec![id],
        },
    );
    let conn = state.db.writer()?;
    source_repo::get(&conn, id)?.ok_or_else(|| CoreError::internal("source vanished"))
}

#[tauri::command]
pub fn remove_source(state: State<'_, Arc<AppState>>, id: i64) -> Result<()> {
    let mut conn = state.db.writer()?;
    let Some(source) = source_repo::get(&conn, id)? else {
        return Err(CoreError::not_found("来源不存在"));
    };
    if source.kind != SourceKind::Manual {
        return Err(CoreError::invalid("只能移除手动添加的目录"));
    }
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM sources WHERE id = ?1", [id])?;
    search_core::db::files::soft_delete_orphans(&tx, &db::now())?;
    tx.commit()?;
    Ok(())
}

#[tauri::command]
pub fn request_scan(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    source_ids: Option<Vec<i64>>,
) -> Result<bool> {
    let state_arc = state.inner().clone();
    let request = ScanRequest {
        trigger: ScanTrigger::Manual,
        source_ids: source_ids.unwrap_or_default(),
    };
    Ok(maintenance::spawn_pipeline(app, state_arc, request))
}

#[tauri::command]
pub fn cancel_scan(state: State<'_, Arc<AppState>>) -> Result<bool> {
    state.cancel.cancel();
    Ok(true)
}

#[tauri::command]
pub fn get_runtime_status(state: State<'_, Arc<AppState>>) -> Result<RuntimeStatus> {
    let (last_scan, jobs) = {
        let conn = state.db.writer()?;
        (scan_repo::latest(&conn)?, db::jobs::counts(&conn)?)
    };
    let progress = state
        .last_progress
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or(None);
    Ok(RuntimeStatus {
        running: state.busy.load(Ordering::SeqCst),
        progress,
        last_scan,
        status: index_status(&state)?,
        jobs,
    })
}

#[tauri::command]
pub fn get_index_status(state: State<'_, Arc<AppState>>) -> Result<IndexStatus> {
    index_status(&state)
}

#[tauri::command]
pub fn open_file(state: State<'_, Arc<AppState>>, path_id: i64) -> Result<()> {
    let display = {
        let conn = state.db.writer()?;
        let (display, _state) = search::openable_path(&conn, path_id)?;
        display
    };
    state.platform.open_file(Path::new(&display))
}

#[tauri::command]
pub fn reveal_file(state: State<'_, Arc<AppState>>, path_id: i64) -> Result<()> {
    let display = {
        let conn = state.db.writer()?;
        let (display, _state) = search::openable_path(&conn, path_id)?;
        display
    };
    state.platform.reveal_file(Path::new(&display))
}

#[tauri::command]
pub fn get_settings(state: State<'_, Arc<AppState>>) -> Result<Settings> {
    Ok(state.settings())
}

#[tauri::command]
pub fn set_settings(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    settings: Settings,
) -> Result<()> {
    {
        let conn = state.db.writer()?;
        db::settings::save(&conn, &settings)?;
    }
    if let Ok(mut guard) = state.settings.lock() {
        *guard = settings.clone();
    }
    apply_autostart(&app, settings.run_on_startup);
    Ok(())
}

fn apply_autostart(app: &AppHandle, enabled: bool) {
    use tauri_plugin_autostart::ManagerExt;
    let manager = app.autolaunch();
    let result = if enabled {
        manager.enable()
    } else {
        manager.disable()
    };
    if let Err(error) = result {
        tracing::warn!(%error, enabled, "cannot update the autostart entry");
    }
}

#[tauri::command]
pub fn rebuild_index(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<bool> {
    {
        let conn = state.db.writer()?;
        drop(conn);
        state.db.clear_index()?;
    }
    let state_arc = state.inner().clone();
    Ok(maintenance::spawn_pipeline(
        app,
        state_arc,
        ScanRequest::all(ScanTrigger::Manual),
    ))
}

#[tauri::command]
pub fn clear_index(state: State<'_, Arc<AppState>>) -> Result<()> {
    state.db.clear_index()
}

#[tauri::command]
pub fn get_rule_reports(state: State<'_, Arc<AppState>>) -> Result<Vec<RuleReport>> {
    Ok(state
        .rule_reports
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default())
}

#[tauri::command]
pub fn refresh_rules(state: State<'_, Arc<AppState>>) -> Result<Vec<Source>> {
    maintenance::refresh_sources(&state)
}

#[tauri::command]
pub fn set_autostart(app: AppHandle, enabled: bool) -> Result<()> {
    apply_autostart(&app, enabled);
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStatus {
    pub embedding_enabled: bool,
    pub chat_enabled: bool,
    pub provider: String,
    pub reachable: bool,
    pub detail: String,
    pub models: Vec<String>,
}

#[tauri::command]
pub fn get_model_status(state: State<'_, Arc<AppState>>) -> Result<ModelStatus> {
    let settings = state.settings();
    let client = model_client::provider::OllamaClient::new(settings.ollama_base_url.clone());
    match client.health() {
        Ok(models) => Ok(ModelStatus {
            embedding_enabled: settings.embedding_enabled,
            chat_enabled: settings.chat_enabled,
            provider: "ollama".into(),
            reachable: true,
            detail: format!("已连接，可用模型 {}", models.len()),
            models,
        }),
        Err(error) => Ok(ModelStatus {
            embedding_enabled: settings.embedding_enabled,
            chat_enabled: settings.chat_enabled,
            provider: "ollama".into(),
            reachable: false,
            detail: format!("未连接：{}", error.message()),
            models: Vec::new(),
        }),
    }
}

#[tauri::command]
pub fn show_main_window(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}
