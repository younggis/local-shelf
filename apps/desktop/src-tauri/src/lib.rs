//! Desktop shell: window, tray, scheduler wiring and the Tauri IPC surface.

mod commands;
mod extraction;
mod maintenance;
mod model_runtime;
mod paths;
mod state;

use std::io::Write;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WindowEvent};

use search_core::db::{self, Database};
use search_core::discover;
use search_core::ingest::Extractor;
use search_core::model::{ScanRequest, ScanTrigger};
use search_core::scan;

use crate::extraction::ExtractionService;
use crate::paths::AppPaths;
use crate::state::AppState;

const RULES_JSON: &str = include_str!("../../../../resources/source-rules/source-rules.json");

struct LogSink(Arc<Mutex<std::fs::File>>);

impl Write for LogSink {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut file) = self.0.lock() {
            let _ = file.write_all(buffer);
        }
        std::io::stderr().write(buffer)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Ok(mut file) = self.0.lock() {
            let _ = file.flush();
        }
        std::io::stderr().flush()
    }
}

fn init_logging(path: &std::path::Path) {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
        .map(|file| LogSink(Arc::new(Mutex::new(file))));
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        "localsearch_desktop_lib=info,search_core=info,extract_worker=info".into()
    });
    match file {
        Some(sink) => {
            let shared = sink.0.clone();
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(move || LogSink(shared.clone()))
                .try_init();
        }
        None => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(std::io::stderr)
                .try_init();
        }
    }
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "打开主窗口", true, None::<&str>)?;
    let scan = MenuItem::with_id(app, "scan", "立即更新", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "完全退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &scan, &separator, &quit])?;

    let mut builder = TrayIconBuilder::with_id("main-tray")
        .tooltip("本地资料搜索")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => commands::show_main_window(app.clone()),
            "scan" => {
                let state = app.state::<Arc<AppState>>().inner().clone();
                maintenance::spawn_pipeline(
                    app.clone(),
                    state,
                    ScanRequest::all(ScanTrigger::Manual),
                );
            }
            "quit" => {
                let state = app.state::<Arc<AppState>>();
                state.quitting.store(true, Ordering::SeqCst);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                commands::show_main_window(app.clone());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

fn build_state(app: &AppHandle) -> Result<Arc<AppState>, Box<dyn std::error::Error>> {
    let paths = AppPaths::resolve(app)?;
    init_logging(&paths.log_path);
    tracing::info!(
        data_dir = %paths.data_dir.display(),
        worker = ?paths.worker_exe,
        "starting local search"
    );

    let db = Arc::new(Database::open(&paths.db_path)?);
    let storage = db.self_check()?;
    if !storage.fts5 || !storage.trigram {
        return Err(format!(
            "SQLite build is missing FTS5/trigram support: {}",
            storage.sqlite_version
        )
        .into());
    }
    let recovered = scan::recover(&db)?;
    if recovered > 0 {
        tracing::warn!(recovered, "recovered interrupted extraction jobs");
    }

    let settings = {
        let conn = db.writer()?;
        let loaded = db::settings::load(&conn)?;
        // Persist defaults on first run so the stored configuration is explicit
        // and can be inspected/supported without reading the binary.
        if db::settings::get_raw(&conn, "app.settings")?.is_none() {
            db::settings::save(&conn, &loaded)?;
        }
        loaded
    };
    let rules = discover::load_rules(RULES_JSON)?;
    let platform = Arc::new(platform_win::WindowsPlatform::new());
    let extractor = Arc::new(ExtractionService::new(&paths));
    tracing::info!(
        mode = ?extractor.mode(),
        pdf_ready = extractor.pdf_ready(),
        ocr_ready = extractor.ocr_ready(),
        "extraction services resolved"
    );

    Ok(Arc::new(AppState::new(
        db, platform, extractor, settings, paths, rules, storage,
    )))
}

/// Start the application.
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            commands::show_main_window(app.clone());
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .setup(|app| {
            let state = build_state(app.handle())?;
            app.manage(state.clone());

            // Record discovery results before the window asks for them.
            match maintenance::refresh_sources(&state) {
                Ok(sources) => tracing::info!(count = sources.len(), "sources registered"),
                Err(error) => tracing::error!(%error, "source discovery failed"),
            }

            setup_tray(app.handle())?;
            maintenance::spawn_scheduler(app.handle().clone(), state.clone());
            maintenance::initial_scan_if_needed(app.handle().clone(), state.clone());

            let settings = state.settings();
            if settings.run_on_startup {
                use tauri_plugin_autostart::ManagerExt;
                if let Err(error) = app.autolaunch().enable() {
                    tracing::warn!(%error, "cannot enable autostart");
                }
            }

            // A background autostart launch keeps the window hidden.
            let background = std::env::args().any(|arg| arg == "--background");
            if background {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                let state = app.state::<Arc<AppState>>();
                if state.quitting.load(Ordering::SeqCst) {
                    return;
                }
                if state.settings().keep_in_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_bootstrap,
            commands::search_documents,
            commands::list_sources,
            commands::set_source_enabled,
            commands::add_source,
            commands::remove_source,
            commands::set_source_ocr,
            commands::chat_status,
            commands::import_chat,
            commands::search_chat,
            commands::remove_chat_source,
            commands::reveal_chat_source,
            commands::set_chat_import,
            commands::get_data_dir,
            commands::move_index_dir,
            commands::request_scan,
            commands::cancel_scan,
            commands::get_runtime_status,
            commands::get_index_status,
            commands::open_file,
            commands::reveal_file,
            commands::get_settings,
            commands::set_settings,
            commands::rebuild_index,
            commands::clear_index,
            commands::get_rule_reports,
            commands::refresh_rules,
            commands::set_autostart,
            commands::get_model_status,
            commands::test_model,
            commands::ask,
            commands::cancel_answer,
            commands::build_embeddings,
            commands::semantic_coverage,
            commands::show_main_window,
        ]);

    builder
        .run(tauri::generate_context!())
        .expect("error while running the local search application");
}

/// Emit a small heartbeat used by the UI to prove the IPC loop is alive.
pub fn emit_heartbeat(app: &AppHandle) {
    let _ = app.emit("app://heartbeat", serde_json::json!({ "ts": db::now() }));
    std::thread::sleep(Duration::from_secs(1));
}
