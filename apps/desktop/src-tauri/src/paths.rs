//! Filesystem locations used by the desktop application.
//!
//! Everything lives under the current user's local app data directory. The
//! bundled native libraries are resolved from the installed resource directory
//! (or the repository during development) and never from the working directory.

use std::path::PathBuf;

use tauri::{AppHandle, Manager};

use search_core::error::{CoreError, Result};

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub native_dir: PathBuf,
    pub resource_dir: PathBuf,
    pub worker_exe: Option<PathBuf>,
    pub ocr_dir: Option<PathBuf>,
    pub log_path: PathBuf,
}

fn dev_resources() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../resources")
}

fn pick_native_dir(app: &AppHandle) -> (PathBuf, PathBuf) {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(resource) = app.path().resource_dir() {
        candidates.push(resource);
    }
    candidates.push(dev_resources());

    for candidate in &candidates {
        let native = candidate.join("native");
        if native.join("pdfium.dll").exists() {
            return (candidate.clone(), native);
        }
    }
    let fallback = candidates.first().cloned().unwrap_or_else(dev_resources);
    let native = fallback.join("native");
    (fallback, native)
}

fn pick_worker(app: &AppHandle) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("extract-worker.exe"));
        }
    }
    if let Ok(resource) = app.path().resource_dir() {
        candidates.push(resource.join("extract-worker.exe"));
        candidates.push(
            resource
                .join("binaries")
                .join("extract-worker-x86_64-pc-windows-msvc.exe"),
        );
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("binaries/extract-worker-x86_64-pc-windows-msvc.exe"),
    );
    candidates.into_iter().find(|path| path.exists())
}

impl AppPaths {
    pub fn resolve(app: &AppHandle) -> Result<Self> {
        let data_dir = app.path().app_local_data_dir().map_err(|error| {
            CoreError::unavailable("cannot resolve the app data directory")
                .with_detail(error.to_string())
        })?;
        std::fs::create_dir_all(&data_dir)?;
        let db_path = data_dir.join("index.db");
        let (resource_dir, native_dir) = pick_native_dir(app);
        let worker_exe = pick_worker(app);
        let ocr_dir = {
            let candidate = resource_dir.join("ocr");
            if candidate.join("det.onnx").exists() {
                Some(candidate)
            } else {
                None
            }
        };
        Ok(Self {
            log_path: data_dir.join("desktop.log"),
            data_dir,
            db_path,
            native_dir,
            resource_dir,
            worker_exe,
            ocr_dir,
        })
    }

    pub fn pdfium_dir(&self) -> Option<PathBuf> {
        if self.native_dir.join("pdfium.dll").exists() {
            Some(self.native_dir.clone())
        } else {
            None
        }
    }

    pub fn describe(&self) -> serde_json::Value {
        serde_json::json!({
            "dataDir": self.data_dir.display().to_string(),
            "dbPath": self.db_path.display().to_string(),
            "nativeDir": self.native_dir.display().to_string(),
            "resourceDir": self.resource_dir.display().to_string(),
            "worker": self.worker_exe.as_ref().map(|p| p.display().to_string()),
            "ocrDir": self.ocr_dir.as_ref().map(|p| p.display().to_string()),
        })
    }
}
