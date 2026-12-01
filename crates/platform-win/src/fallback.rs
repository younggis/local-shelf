//! Non-Windows fallback so the workspace still builds and unit tests can run on
//! CI hosts without Windows. Every native capability reports "unsupported".

use std::path::Path;

use search_core::error::{CoreError, Result};
use search_core::model::FileMeta;
use search_core::platform::{
    CancelFlag, InstalledApp, KnownFolderInfo, Platform, WalkControl, WalkSummary,
};

pub struct WindowsPlatform;

impl WindowsPlatform {
    pub fn new() -> Self {
        Self
    }
}

impl Default for WindowsPlatform {
    fn default() -> Self {
        Self
    }
}

impl Platform for WindowsPlatform {
    fn known_folders(&self) -> Vec<KnownFolderInfo> {
        Vec::new()
    }

    fn installed_apps(&self) -> Vec<InstalledApp> {
        Vec::new()
    }

    fn drives(&self) -> Vec<String> {
        Vec::new()
    }

    fn file_meta(&self, path: &Path) -> Result<FileMeta> {
        Err(CoreError::unsupported(format!(
            "Windows platform layer is unavailable: {}",
            path.display()
        )))
    }

    fn walk_root(
        &self,
        _root: &Path,
        _cancel: &CancelFlag,
        _visitor: &mut dyn FnMut(FileMeta) -> Result<WalkControl>,
    ) -> WalkSummary {
        WalkSummary {
            complete: false,
            ..Default::default()
        }
    }

    fn path_exists(&self, _path: &Path) -> bool {
        false
    }

    fn is_readable_dir(&self, _path: &Path) -> bool {
        false
    }

    fn open_file(&self, _path: &Path) -> Result<()> {
        Err(CoreError::unsupported("opening files requires Windows"))
    }

    fn reveal_file(&self, _path: &Path) -> Result<()> {
        Err(CoreError::unsupported("revealing files requires Windows"))
    }

    fn idle_seconds(&self) -> Option<u64> {
        None
    }
}
