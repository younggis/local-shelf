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
    IndexStatus, ScanRequest, ScanStatus, ScanTrigger, SearchMode, SearchPage, SearchRequest,
    Settings, Source, SourceKind,
};
use search_core::platform::KnownFolderInfo;
use search_core::{embed, rag, scan, search};

use crate::maintenance;
use crate::model_runtime;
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
    let settings = state.settings();
    let embedder = model_runtime::build_embedder(&settings);
    let conn = state.db.writer()?;
    search::search_with_embedder(&conn, &request, embedder.as_deref())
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
    /// Index only documents and images under this root.
    #[serde(default)]
    pub whole_drive: bool,
    /// Send images under this root to OCR (whole-drive defaults to false).
    #[serde(default)]
    pub ocr_images: Option<bool>,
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

    let whole_drive = request.whole_drive;
    let ocr_images = request.ocr_images.unwrap_or(!whole_drive);
    let mut discovered = search_core::model::DiscoveredSource::new(
        if whole_drive {
            "manual.volume"
        } else {
            "manual.user"
        },
        1,
        label,
        if whole_drive {
            SourceKind::Volume
        } else {
            SourceKind::Manual
        },
        canonical.clone(),
    )
    .verified()
    .with_evidence(if whole_drive {
        "user_added_volume"
    } else {
        "user_added"
    });
    if whole_drive {
        discovered = discovered.volume(ocr_images);
    }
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
    if source.kind != SourceKind::Manual && source.kind != SourceKind::Volume {
        return Err(CoreError::invalid("只能移除手动添加的目录"));
    }
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM sources WHERE id = ?1", [id])?;
    search_core::db::files::soft_delete_orphans(&tx, &db::now())?;
    tx.commit()?;
    Ok(())
}

/// Toggle image OCR for a whole-drive source; a rescan applies the change.
#[tauri::command]
pub fn set_source_ocr(state: State<'_, Arc<AppState>>, id: i64, enabled: bool) -> Result<bool> {
    let conn = state.db.writer()?;
    let Some(source) = source_repo::get(&conn, id)? else {
        return Err(CoreError::not_found("来源不存在"));
    };
    if !source.whole_drive {
        return Err(CoreError::invalid("该来源不是整盘来源"));
    }
    source_repo::set_ocr_images(&conn, id, enabled)?;
    Ok(true)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataDirInfo {
    pub data_dir: String,
    pub db_path: String,
    pub default_dir: String,
    pub db_bytes: i64,
}

#[tauri::command]
pub fn get_data_dir(state: State<'_, Arc<AppState>>) -> Result<DataDirInfo> {
    let db_bytes = std::fs::metadata(&state.paths.db_path)
        .map(|meta| meta.len() as i64)
        .unwrap_or(0);
    Ok(DataDirInfo {
        data_dir: state.paths.data_dir.display().to_string(),
        db_path: state.paths.db_path.display().to_string(),
        default_dir: state.paths.default_data_dir.display().to_string(),
        db_bytes,
    })
}

/// Move the index to another directory. Uses `VACUUM INTO` for a consistent
/// snapshot, then records the new location; the move takes effect on restart.
#[tauri::command]
pub fn move_index_dir(state: State<'_, Arc<AppState>>, target: String) -> Result<String> {
    let target = target.trim().to_string();
    if target.is_empty() {
        return Err(CoreError::invalid("请选择目标目录"));
    }
    let target = std::path::PathBuf::from(target);
    std::fs::create_dir_all(&target)?;
    let probe = target.join(".local-search-write-test");
    std::fs::write(&probe, b"ok")
        .map_err(|error| CoreError::invalid(format!("目标目录不可写：{error}")))?;
    let _ = std::fs::remove_file(&probe);
    let new_db = target.join("index.db");
    if new_db.exists() {
        return Err(CoreError::invalid(
            "目标目录已存在 index.db，请选择一个空目录",
        ));
    }
    {
        let conn = state.db.writer()?;
        conn.execute("VACUUM INTO ?1", [new_db.display().to_string()])?;
    }
    crate::paths::write_location(&state.paths.default_data_dir, &target)?;
    Ok(target.display().to_string())
}

fn chat_export_dir(state: &AppState) -> std::path::PathBuf {
    let settings = state.settings();
    let configured = settings.chat_import_dir.trim();
    if configured.is_empty() {
        search_core::chat::default_export_dir(&state.paths.data_dir)
    } else {
        std::path::PathBuf::from(configured)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatStatus {
    pub export_dir: String,
    pub enabled: bool,
    pub consented: bool,
    pub message_count: i64,
    pub sources: Vec<search_core::chat::ChatSource>,
}

#[tauri::command]
pub fn chat_status(state: State<'_, Arc<AppState>>) -> Result<ChatStatus> {
    let settings = state.settings();
    let export_dir = chat_export_dir(&state);
    let _ = std::fs::create_dir_all(&export_dir);
    let conn = state.db.reader()?;
    let sources = search_core::chat::list_sources(&conn)?;
    let message_count: i64 =
        conn.query_row("SELECT count(*) FROM chat_messages", [], |row| row.get(0))?;
    Ok(ChatStatus {
        export_dir: export_dir.display().to_string(),
        enabled: settings.chat_import_enabled,
        consented: settings.chat_import_consented,
        message_count,
        sources,
    })
}

#[tauri::command]
pub fn import_chat(state: State<'_, Arc<AppState>>) -> Result<search_core::chat::ImportReport> {
    let settings = state.settings();
    if !settings.chat_import_enabled {
        return Err(CoreError::invalid("聊天记录导入未启用"));
    }
    let dir = chat_export_dir(&state);
    std::fs::create_dir_all(&dir)?;
    search_core::chat::import_dir(&state.db, &dir, &state.cancel)
}

#[tauri::command]
pub fn search_chat(
    state: State<'_, Arc<AppState>>,
    request: search_core::chat::ChatSearchRequest,
) -> Result<search_core::chat::ChatSearchPage> {
    let conn = state.db.reader()?;
    search_core::chat::search(&conn, &request)
}

#[tauri::command]
pub fn remove_chat_source(state: State<'_, Arc<AppState>>, id: i64) -> Result<()> {
    let mut conn = state.db.writer()?;
    let tx = conn.transaction()?;
    search_core::chat::remove_source(&tx, id)?;
    tx.commit()?;
    Ok(())
}

#[tauri::command]
pub fn reveal_chat_source(state: State<'_, Arc<AppState>>, id: i64) -> Result<()> {
    let path: String = {
        let conn = state.db.reader()?;
        conn.query_row(
            "SELECT export_path FROM chat_sources WHERE id = ?1",
            [id],
            |row| row.get(0),
        )?
    };
    state.platform.reveal_file(Path::new(&path))
}

#[tauri::command]
pub fn set_chat_import(
    state: State<'_, Arc<AppState>>,
    consented: bool,
    enabled: bool,
    dir: Option<String>,
) -> Result<()> {
    let mut settings = state.settings();
    settings.chat_import_consented = consented;
    settings.chat_import_enabled = enabled;
    if let Some(dir) = dir {
        settings.chat_import_dir = dir;
    }
    {
        let conn = state.db.writer()?;
        db::settings::save(&conn, &settings)?;
    }
    if let Ok(mut guard) = state.settings.lock() {
        *guard = settings;
    }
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
    pub coverage: Option<embed::SemanticCoverage>,
}

#[tauri::command]
pub fn get_model_status(state: State<'_, Arc<AppState>>) -> Result<ModelStatus> {
    let settings = state.settings();
    let embedder = model_runtime::build_embedder(&settings);
    let coverage = embed::coverage(&state.db, embedder.as_deref()).ok();
    let provider = model_runtime::provider_name(&settings).to_string();

    if provider == "openai" {
        let (base, has_key) = model_runtime::openai_endpoint(&settings)
            .unwrap_or_else(|| (settings.openai_base_url.clone(), false));
        return Ok(ModelStatus {
            embedding_enabled: settings.embedding_enabled,
            chat_enabled: settings.chat_enabled,
            provider,
            reachable: has_key,
            detail: if has_key {
                format!("已配置 {base}，点击「测试连接」验证")
            } else {
                format!("{base} 缺少 API Key")
            },
            models: vec![
                settings.embedding_model.clone(),
                settings.chat_model.clone(),
            ],
            coverage,
        });
    }

    let client = model_client::provider::OllamaClient::new(settings.ollama_base_url.clone());
    match client.health() {
        Ok(models) => Ok(ModelStatus {
            embedding_enabled: settings.embedding_enabled,
            chat_enabled: settings.chat_enabled,
            provider,
            reachable: true,
            detail: format!("已连接，可用模型 {}", models.len()),
            models,
            coverage,
        }),
        Err(error) => Ok(ModelStatus {
            embedding_enabled: settings.embedding_enabled,
            chat_enabled: settings.chat_enabled,
            provider,
            reachable: false,
            detail: format!("未连接：{}", error.message()),
            models: Vec::new(),
            coverage,
        }),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskRequest {
    pub question: String,
    #[serde(default)]
    pub source_ids: Vec<i64>,
}

#[tauri::command]
pub fn ask(state: State<'_, Arc<AppState>>, request: AskRequest) -> Result<rag::Answer> {
    let question = request.question.trim().to_string();
    if question.is_empty() {
        return Err(CoreError::invalid("请输入问题"));
    }
    let settings = state.settings();
    let Some(chat) = model_runtime::build_chat(&settings) else {
        return Err(CoreError::invalid(
            "问答未启用：请先在「模型与问答」中开启并保存",
        ));
    };
    state.answer_cancel.reset();
    let embedder = model_runtime::build_embedder(&settings);
    let conn = state.db.writer()?;
    let retrieval = SearchRequest {
        q: question,
        source_ids: request.source_ids,
        mode: Some(SearchMode::Ask),
        ..Default::default()
    };
    let answer = rag::answer(&conn, &retrieval, chat.as_ref(), embedder.as_deref())?;
    // The provider call is not interruptible without streaming; cancellation is
    // reported to the caller, and the UI drops the late result.
    if state.answer_cancel.is_cancelled() {
        return Err(CoreError::cancelled("回答已取消"));
    }
    Ok(answer)
}

#[tauri::command]
pub fn cancel_answer(state: State<'_, Arc<AppState>>) -> Result<bool> {
    state.answer_cancel.cancel();
    Ok(true)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelTestResult {
    pub reachable: bool,
    pub detail: String,
    pub models: Vec<String>,
    pub embedding_ok: bool,
    pub embedding_dims: Option<usize>,
    pub declared_dims: usize,
    pub chat_ok: bool,
}

#[tauri::command]
pub fn test_model(state: State<'_, Arc<AppState>>) -> Result<ModelTestResult> {
    let settings = state.settings();
    let provider = model_runtime::provider_name(&settings).to_string();

    let mut models: Vec<String> = Vec::new();
    if provider == "ollama" {
        let client = model_client::provider::OllamaClient::new(settings.ollama_base_url.clone());
        match client.health() {
            Ok(list) => models = list,
            Err(error) => {
                return Ok(ModelTestResult {
                    reachable: false,
                    detail: format!("未连接：{}", error.message()),
                    models,
                    embedding_ok: false,
                    embedding_dims: None,
                    declared_dims: settings.embedding_dims(),
                    chat_ok: false,
                })
            }
        }
    } else {
        // OpenAI-compatible endpoints do not expose a uniform model list; the
        // probe calls below are the connectivity test.
        models = vec![
            settings.embedding_model.clone(),
            settings.chat_model.clone(),
        ];
    }

    let mut embedding_ok = false;
    let mut embedding_dims = None;
    if let Some(embedder) = model_runtime::build_embedder(&settings) {
        match embedder.embed(&["连通性测试".to_string()]) {
            Ok(vectors) => {
                embedding_dims = vectors.first().map(|vector| vector.len());
                embedding_ok = embedding_dims == Some(settings.embedding_dims());
            }
            Err(error) => {
                return Ok(ModelTestResult {
                    reachable: true,
                    detail: format!("服务可达，但嵌入失败：{}", error.message()),
                    models,
                    embedding_ok: false,
                    embedding_dims,
                    declared_dims: settings.embedding_dims(),
                    chat_ok: false,
                })
            }
        }
    }

    let mut chat_ok = false;
    if let Some(chat) = model_runtime::build_chat(&settings) {
        chat_ok = chat
            .answer("你只需回答 OK。", "回答 OK")
            .map(|text| !text.trim().is_empty())
            .unwrap_or(false);
    }

    let detail = match (embedding_ok, chat_ok) {
        (true, true) => format!("{provider} 可用：嵌入与对话均通过"),
        (true, false) => format!("{provider} 嵌入可用，对话未通过"),
        (false, true) => format!("{provider} 对话可用，嵌入未通过"),
        (false, false) => format!("{provider} 未启用或未通过探测"),
    };
    Ok(ModelTestResult {
        reachable: true,
        detail,
        models,
        embedding_ok,
        embedding_dims,
        declared_dims: settings.embedding_dims(),
        chat_ok,
    })
}

#[tauri::command]
pub fn build_embeddings(state: State<'_, Arc<AppState>>) -> Result<embed::EmbedReport> {
    let settings = state.settings();
    let Some(embedder) = model_runtime::build_embedder(&settings) else {
        return Err(CoreError::invalid("语义检索未启用"));
    };
    // Cost/throughput guard for verification runs: cap the number of batches
    // sent to a paid endpoint without changing the default behaviour.
    if let Some(batches) = std::env::var("LOCAL_SEARCH_EMBED_MAX_BATCHES")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
    {
        return embed::run_once(&state.db, embedder.as_ref(), batches, &state.cancel);
    }
    embed::drain(
        &state.db,
        embedder.as_ref(),
        std::time::Duration::from_secs(180),
        &state.cancel,
    )
}

#[tauri::command]
pub fn semantic_coverage(state: State<'_, Arc<AppState>>) -> Result<embed::SemanticCoverage> {
    let settings = state.settings();
    let embedder = model_runtime::build_embedder(&settings);
    embed::coverage(&state.db, embedder.as_deref())
}

#[tauri::command]
pub fn show_main_window(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}
