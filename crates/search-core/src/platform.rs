//! Platform boundary.
//!
//! `search-core` never calls Win32 directly: the desktop layer injects a
//! `Platform` implementation, which keeps scanning and retrieval testable on any
//! OS and confines unsafe/native code to `platform-win`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::{ErrorKind, Result};
use crate::model::FileMeta;

/// Cooperative cancellation shared between the UI thread and the scanner.
#[derive(Debug, Clone, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn reset(&self) {
        self.0.store(false, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct KnownFolderInfo {
    pub id: String,
    pub label: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstalledApp {
    pub id: String,
    pub display_name: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkError {
    pub path: String,
    pub kind: ErrorKind,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkSummary {
    pub files: u64,
    pub dirs: u64,
    pub errors: Vec<WalkError>,
    /// Content of this root was fully enumerated without failures.
    pub complete: bool,
    pub cancelled: bool,
}

impl WalkSummary {
    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }
}

/// Whether the walker should keep going after a visit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkControl {
    Continue,
    Stop,
}

/// Everything the scanner needs from the operating system.
pub trait Platform: Send + Sync {
    fn known_folders(&self) -> Vec<KnownFolderInfo>;

    fn installed_apps(&self) -> Vec<InstalledApp>;

    /// Fixed local drives, formatted as `D:\`.
    fn drives(&self) -> Vec<String>;

    fn file_meta(&self, path: &Path) -> Result<FileMeta>;

    /// Depth-first enumeration of `root`, skipping excluded names and reparse
    /// points. Errors for individual directories are collected, never fatal.
    fn walk_root(
        &self,
        root: &Path,
        cancel: &CancelFlag,
        visitor: &mut dyn FnMut(FileMeta) -> Result<WalkControl>,
    ) -> WalkSummary;

    fn path_exists(&self, path: &Path) -> bool;

    fn is_readable_dir(&self, path: &Path) -> bool;

    fn open_file(&self, path: &Path) -> Result<()>;

    fn reveal_file(&self, path: &Path) -> Result<()>;

    /// Seconds since the last user input, when the platform can measure it.
    fn idle_seconds(&self) -> Option<u64> {
        None
    }
}

/// Portable walker used by tests and as a fallback on non-Windows hosts.
///
/// It deliberately mirrors the Windows contract: per-directory failures become
/// `WalkError`s and set `complete = false`, never an early abort.
pub struct StdFsPlatform {
    pub known_folders: Vec<KnownFolderInfo>,
    pub installed_apps: Vec<InstalledApp>,
    pub max_depth: usize,
}

impl Default for StdFsPlatform {
    fn default() -> Self {
        Self {
            known_folders: Vec::new(),
            installed_apps: Vec::new(),
            max_depth: 32,
        }
    }
}

impl StdFsPlatform {
    pub fn with_known_folder(mut self, id: &str, label: &str, path: impl Into<PathBuf>) -> Self {
        self.known_folders.push(KnownFolderInfo {
            id: id.to_string(),
            label: label.to_string(),
            path: path.into(),
        });
        self
    }

    pub fn with_app(mut self, id: &str, display_name: &str) -> Self {
        self.installed_apps.push(InstalledApp {
            id: id.to_string(),
            display_name: display_name.to_string(),
            version: None,
        });
        self
    }
}

fn meta_for(path: &Path) -> Result<FileMeta> {
    let meta = std::fs::metadata(path)?;
    let modified = meta.modified()?;
    let mtime_ns = modified
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos() as i64)
        .unwrap_or(0);
    let display_path = path.to_string_lossy().to_string();
    Ok(FileMeta {
        path: path.to_path_buf(),
        display_path,
        size: meta.len() as i64,
        mtime_ns,
        volume_id: None,
        file_id: None,
        is_cloud_placeholder: false,
        is_reparse: meta.file_type().is_symlink(),
        read_only: meta.permissions().readonly(),
    })
}

impl Platform for StdFsPlatform {
    fn known_folders(&self) -> Vec<KnownFolderInfo> {
        self.known_folders.clone()
    }

    fn installed_apps(&self) -> Vec<InstalledApp> {
        self.installed_apps.clone()
    }

    fn drives(&self) -> Vec<String> {
        Vec::new()
    }

    fn file_meta(&self, path: &Path) -> Result<FileMeta> {
        meta_for(path)
    }

    fn walk_root(
        &self,
        root: &Path,
        cancel: &CancelFlag,
        visitor: &mut dyn FnMut(FileMeta) -> Result<WalkControl>,
    ) -> WalkSummary {
        let mut summary = WalkSummary {
            complete: true,
            ..Default::default()
        };
        if !root.exists() {
            summary.complete = false;
            summary.errors.push(WalkError {
                path: root.to_string_lossy().to_string(),
                kind: ErrorKind::NotFound,
                message: "root does not exist".into(),
            });
            return summary;
        }
        let mut stack = vec![(root.to_path_buf(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if cancel.is_cancelled() {
                summary.cancelled = true;
                summary.complete = false;
                break;
            }
            summary.dirs += 1;
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(error) => {
                    summary.complete = false;
                    summary.errors.push(WalkError {
                        path: dir.to_string_lossy().to_string(),
                        kind: ErrorKind::Permission,
                        message: error.to_string(),
                    });
                    continue;
                }
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        summary.complete = false;
                        summary.errors.push(WalkError {
                            path: dir.to_string_lossy().to_string(),
                            kind: ErrorKind::Unavailable,
                            message: error.to_string(),
                        });
                        continue;
                    }
                };
                let path = entry.path();
                let file_type = match entry.file_type() {
                    Ok(value) => value,
                    Err(error) => {
                        summary.complete = false;
                        summary.errors.push(WalkError {
                            path: path.to_string_lossy().to_string(),
                            kind: ErrorKind::Unavailable,
                            message: error.to_string(),
                        });
                        continue;
                    }
                };
                if file_type.is_symlink() {
                    continue;
                }
                if file_type.is_dir() {
                    let name = entry.file_name().to_string_lossy().to_lowercase();
                    if crate::formats::SKIP_DIR_NAMES.contains(&name.as_str())
                        || name.starts_with('.')
                    {
                        continue;
                    }
                    if depth < self.max_depth {
                        stack.push((path, depth + 1));
                    }
                    continue;
                }
                let ext = crate::paths::ext_lower(&path);
                if crate::formats::should_skip(&ext) {
                    continue;
                }
                match meta_for(&path) {
                    Ok(meta) => {
                        summary.files += 1;
                        match visitor(meta) {
                            Ok(WalkControl::Continue) => {}
                            Ok(WalkControl::Stop) => return summary,
                            Err(error) => {
                                summary.complete = false;
                                summary.errors.push(WalkError {
                                    path: path.to_string_lossy().to_string(),
                                    kind: error.kind(),
                                    message: error.message().to_string(),
                                });
                            }
                        }
                    }
                    Err(error) => {
                        summary.complete = false;
                        summary.errors.push(WalkError {
                            path: path.to_string_lossy().to_string(),
                            kind: error.kind(),
                            message: error.message().to_string(),
                        });
                    }
                }
            }
        }
        summary
    }

    fn path_exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn is_readable_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn open_file(&self, path: &Path) -> Result<()> {
        if !path.exists() {
            return Err(crate::error::CoreError::not_found(format!(
                "file no longer exists: {}",
                path.display()
            )));
        }
        Ok(())
    }

    fn reveal_file(&self, path: &Path) -> Result<()> {
        self.open_file(path)
    }
}
