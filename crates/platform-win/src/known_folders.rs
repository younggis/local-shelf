//! Known folder resolution through `SHGetKnownFolderPath`, which follows
//! OneDrive redirection and per-user moved folders automatically.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use search_core::platform::KnownFolderInfo;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_OneDrive, FOLDERID_Pictures,
    SHGetKnownFolderPath,
};

fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Resolve one known folder; returns `None` when the folder is redirected away,
/// unavailable, or the call fails.
fn resolve(rfid: &windows_sys::core::GUID) -> Option<PathBuf> {
    unsafe {
        let mut raw: *mut u16 = std::ptr::null_mut();
        let hr = SHGetKnownFolderPath(rfid, 0, std::ptr::null_mut(), &mut raw);
        if hr < 0 || raw.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(raw, len);
        let value = OsString::from_wide(slice);
        CoTaskMemFree(raw as *const core::ffi::c_void);
        let path = PathBuf::from(value);
        if path.as_os_str().is_empty() {
            None
        } else {
            Some(path)
        }
    }
}

/// Resolve the folders the scanner indexes by default.
pub fn resolve_known_folders() -> Vec<KnownFolderInfo> {
    let candidates: [(&str, &str, &windows_sys::core::GUID); 5] = [
        ("Desktop", "桌面", &FOLDERID_Desktop),
        ("Documents", "文档", &FOLDERID_Documents),
        ("Downloads", "下载", &FOLDERID_Downloads),
        ("Pictures", "图片", &FOLDERID_Pictures),
        ("OneDrive", "OneDrive 同步目录", &FOLDERID_OneDrive),
    ];
    let mut out = Vec::new();
    for (id, label, rfid) in candidates {
        if let Some(path) = resolve(rfid) {
            // OneDrive only counts when a sync root actually exists.
            if id == "OneDrive" && !path.exists() {
                continue;
            }
            out.push(KnownFolderInfo {
                id: id.to_string(),
                label: label.to_string(),
                path,
            });
        }
    }
    out
}

/// Convert a path to the `\\?\` extended form used for long-path APIs.
pub fn to_extended_path(path: &std::path::Path) -> Vec<u16> {
    let raw = path.to_string_lossy().to_string();
    let extended = if raw.starts_with(r"\\?\") {
        raw
    } else if raw.starts_with(r"\\") {
        // UNC paths need the UNC-specific prefix.
        format!(r"\\?\UNC\{}", raw.trim_start_matches('\\'))
    } else {
        format!(r"\\?\{raw}")
    };
    to_wide(&extended)
}

pub fn wide(value: &str) -> Vec<u16> {
    to_wide(value)
}
