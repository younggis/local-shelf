//! File metadata and directory enumeration on Windows.
//!
//! Metadata reads use attribute-only handles (`FILE_READ_ATTRIBUTES`) and never
//! read file content, so a OneDrive placeholder is measured without being
//! downloaded.

use std::path::{Path, PathBuf};

use search_core::error::{CoreError, ErrorKind, Result};
use search_core::model::FileMeta;
use search_core::platform::{
    CancelFlag, InstalledApp, KnownFolderInfo, Platform, WalkControl, WalkError, WalkSummary,
};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetDriveTypeW, GetFileAttributesW, GetFileInformationByHandle, GetLogicalDrives,
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_OFFLINE,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, INVALID_FILE_ATTRIBUTES, OPEN_EXISTING,
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

use crate::apps::{detect_apps_by_directory, detect_installed_apps};
use crate::known_folders::{resolve_known_folders, to_extended_path, wide};
use crate::shell;

/// Attributes that mean "the bytes are not on this disk yet".
const PLACEHOLDER_ATTRIBUTES: u32 = FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_OFFLINE;

const MAX_DEPTH: usize = 64;

pub struct WindowsPlatform {
    known_folders: Vec<KnownFolderInfo>,
    installed_apps: Vec<InstalledApp>,
    max_depth: usize,
}

impl Default for WindowsPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsPlatform {
    pub fn new() -> Self {
        let known_folders = resolve_known_folders();
        let mut installed_apps = detect_installed_apps();
        for app in detect_apps_by_directory(&known_folders) {
            if !installed_apps.iter().any(|existing| existing.id == app.id) {
                installed_apps.push(app);
            }
        }
        Self {
            known_folders,
            installed_apps,
            max_depth: MAX_DEPTH,
        }
    }

    pub fn known_folders_snapshot(&self) -> &[KnownFolderInfo] {
        &self.known_folders
    }
}

fn attributes(path: &Path) -> u32 {
    let extended = to_extended_path(path);
    unsafe { GetFileAttributesW(extended.as_ptr()) }
}

fn file_identity(path: &Path) -> Option<(String, String)> {
    let extended = to_extended_path(path);
    unsafe {
        let handle: HANDLE = CreateFileW(
            extended.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        let ok = GetFileInformationByHandle(handle, &mut info);
        let _ = CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        Some((
            format!("{:08x}", info.dwVolumeSerialNumber),
            format!("{:08x}{:08x}", info.nFileIndexHigh, info.nFileIndexLow),
        ))
    }
}

pub fn read_file_meta(path: &Path) -> Result<FileMeta> {
    let attrs = attributes(path);
    if attrs == INVALID_FILE_ATTRIBUTES {
        let code = unsafe { GetLastError() };
        let kind = match code {
            2 | 3 => ErrorKind::NotFound,
            5 => ErrorKind::Permission,
            _ => ErrorKind::Unavailable,
        };
        return Err(CoreError::new(kind, "cannot read file attributes")
            .with_detail(format!("{} (win32 error {code})", path.display())));
    }
    let metadata = std::fs::metadata(path)?;
    let mtime_ns = metadata
        .modified()
        .ok()
        .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|value| value.as_nanos() as i64)
        .unwrap_or(0);
    let (volume_id, file_id) = match file_identity(path) {
        Some((volume, file)) => (Some(volume), Some(file)),
        None => (None, None),
    };
    Ok(FileMeta {
        path: path.to_path_buf(),
        display_path: search_core::paths::clean_display(path),
        size: metadata.len() as i64,
        mtime_ns,
        volume_id,
        file_id,
        is_cloud_placeholder: attrs & PLACEHOLDER_ATTRIBUTES != 0,
        is_reparse: attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0,
        read_only: metadata.permissions().readonly(),
    })
}

fn is_hidden_system(attrs: u32) -> bool {
    let mask = FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM;
    attrs & mask == mask
}

/// Build metadata from values already returned by the directory enumeration.
///
/// Volume serial and file index are intentionally left empty here: they require
/// opening a handle per file, which is far too slow for the first metadata pass.
/// Identity is resolved on demand by [`read_file_meta`] when a file is parsed.
fn lightweight_meta(path: &Path, attrs: u32, metadata: &std::fs::Metadata) -> FileMeta {
    let mtime_ns = metadata
        .modified()
        .ok()
        .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|value| value.as_nanos() as i64)
        .unwrap_or(0);
    FileMeta {
        path: path.to_path_buf(),
        display_path: search_core::paths::clean_display(path),
        size: metadata.len() as i64,
        mtime_ns,
        volume_id: None,
        file_id: None,
        is_cloud_placeholder: attrs & PLACEHOLDER_ATTRIBUTES != 0,
        is_reparse: attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0,
        read_only: metadata.permissions().readonly(),
    }
}

fn drive_roots() -> Vec<String> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for index in 0..26u32 {
        if mask & (1 << index) == 0 {
            continue;
        }
        let letter = (b'A' + index as u8) as char;
        let root = format!("{letter}:\\");
        let wide_root = wide(&root);
        let drive_type = unsafe { GetDriveTypeW(wide_root.as_ptr()) };
        if drive_type == DRIVE_FIXED {
            out.push(root);
        }
    }
    out
}

impl Platform for WindowsPlatform {
    fn known_folders(&self) -> Vec<KnownFolderInfo> {
        self.known_folders.clone()
    }

    fn installed_apps(&self) -> Vec<InstalledApp> {
        self.installed_apps.clone()
    }

    fn drives(&self) -> Vec<String> {
        drive_roots()
    }

    fn file_meta(&self, path: &Path) -> Result<FileMeta> {
        read_file_meta(path)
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
                message: "source root does not exist".into(),
            });
            return summary;
        }

        let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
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
                        kind: if error.kind() == std::io::ErrorKind::PermissionDenied {
                            ErrorKind::Permission
                        } else {
                            ErrorKind::Unavailable
                        },
                        message: error.to_string(),
                    });
                    continue;
                }
            };

            for entry in entries {
                if cancel.is_cancelled() {
                    summary.cancelled = true;
                    summary.complete = false;
                    break;
                }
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
                let attrs = attributes(&path);
                if attrs == INVALID_FILE_ATTRIBUTES {
                    summary.complete = false;
                    summary.errors.push(WalkError {
                        path: path.to_string_lossy().to_string(),
                        kind: ErrorKind::Permission,
                        message: "attributes unavailable".into(),
                    });
                    continue;
                }
                let is_dir = attrs & 0x10 != 0;

                // Never traverse reparse points: avoids cycles and indexing
                // another volume through a junction without user intent.
                if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    continue;
                }

                if is_dir {
                    if is_hidden_system(attrs) {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().to_lowercase();
                    if search_core::formats::SKIP_DIR_NAMES.contains(&name.as_str())
                        || name.starts_with('.')
                    {
                        continue;
                    }
                    if depth < self.max_depth {
                        stack.push((path, depth + 1));
                    }
                    continue;
                }

                let ext = search_core::paths::ext_lower(&path);
                if search_core::formats::should_skip(&ext) {
                    continue;
                }
                // `DirEntry::metadata` is served from the directory enumeration
                // buffer on Windows (no extra syscall), which keeps a 50k-file
                // first pass inside the metadata budget. Volume/file identity is
                // resolved lazily only when a file actually needs verification.
                match entry.metadata() {
                    Ok(metadata) => {
                        let meta = lightweight_meta(&path, attrs, &metadata);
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
                            kind: ErrorKind::Unavailable,
                            message: error.to_string(),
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
        shell::open_path(path)
    }

    fn reveal_file(&self, path: &Path) -> Result<()> {
        shell::reveal_path(path)
    }

    fn idle_seconds(&self) -> Option<u64> {
        use windows_sys::Win32::System::SystemInformation::GetTickCount;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        unsafe {
            let mut info: LASTINPUTINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<LASTINPUTINFO>() as u32;
            if GetLastInputInfo(&mut info) == 0 {
                return None;
            }
            let now = GetTickCount();
            let elapsed = now.wrapping_sub(info.dwTime);
            Some((elapsed / 1000) as u64)
        }
    }
}
