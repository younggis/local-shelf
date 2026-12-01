//! Installed-application detection.
//!
//! Registry uninstall keys tell us which clients exist and at what version. We
//! only use that for *presence*: no directory is indexed on this evidence alone,
//! the app rule still has to pass its directory signature.

use std::collections::BTreeMap;

use search_core::platform::InstalledApp;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

/// Keyword → application id, ordered most-specific first.
///
/// The first matching keyword wins, so "企业微信" is classified before "微信"
/// and "WPS Office" before the generic "office" entry.
const APP_KEYWORDS: &[(&str, &str)] = &[
    ("企业微信", "wecom"),
    ("wxwork", "wecom"),
    ("wecom", "wecom"),
    ("wechat", "wechat"),
    ("微信", "wechat"),
    ("weixin", "wechat"),
    ("腾讯tim", "qq"),
    ("tim", "qq"),
    ("qq", "qq"),
    ("飞书", "feishu"),
    ("feishu", "feishu"),
    ("lark", "feishu"),
    ("钉钉", "dingtalk"),
    ("dingtalk", "dingtalk"),
    ("百度网盘", "baidunetdisk"),
    ("baidunetdisk", "baidunetdisk"),
    ("夸克", "quark"),
    ("阿里云盘", "aliyundrive"),
    ("腾讯微云", "weiyun"),
    ("wps", "wps"),
    ("microsoft office", "office"),
    ("office", "office"),
    ("obsidian", "obsidian"),
    ("思源", "siyuan"),
];

fn classify(display_name: &str) -> Option<&'static str> {
    let lowered = display_name.to_lowercase();
    APP_KEYWORDS
        .iter()
        .find(|(keyword, _)| lowered.contains(&keyword.to_lowercase()))
        .map(|(_, app_id)| *app_id)
}

fn scan_uninstall_root(root: RegKey, path: &str, found: &mut BTreeMap<String, InstalledApp>) {
    let Ok(uninstall) = root.open_subkey_with_flags(path, KEY_READ) else {
        return;
    };
    for name in uninstall.enum_keys().flatten() {
        let Ok(entry) = uninstall.open_subkey_with_flags(&name, KEY_READ) else {
            continue;
        };
        let display_name: String = match entry.get_value("DisplayName") {
            Ok(value) => value,
            Err(_) => continue,
        };
        let Some(app_id) = classify(&display_name) else {
            continue;
        };
        let version: Option<String> = entry.get_value("DisplayVersion").ok();
        let entry_value = found
            .entry(app_id.to_string())
            .or_insert_with(|| InstalledApp {
                id: app_id.to_string(),
                display_name: display_name.clone(),
                version: None,
            });
        if entry_value.version.is_none() {
            entry_value.version = version;
        }
    }
}

/// Detect clients from uninstall records in all three registry views.
pub fn detect_installed_apps() -> Vec<InstalledApp> {
    let mut found: BTreeMap<String, InstalledApp> = BTreeMap::new();
    let paths = [
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
        r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ];
    for path in paths {
        if let Ok(root) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("", KEY_READ) {
            scan_uninstall_root(root, path, &mut found);
        }
        if let Ok(root) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags("", KEY_READ) {
            scan_uninstall_root(root, path, &mut found);
        }
    }
    found.into_values().collect()
}

/// Directory evidence used as a fallback when an app ships without an uninstall
/// record (common for per-user clients).
pub fn detect_apps_by_directory(
    known: &[search_core::platform::KnownFolderInfo],
) -> Vec<InstalledApp> {
    let documents = known
        .iter()
        .find(|folder| folder.id == "Documents")
        .map(|folder| folder.path.clone());
    let Some(documents) = documents else {
        return Vec::new();
    };
    let probes: &[(&str, &str, &str)] = &[
        ("WeChat Files", "wechat", "微信 3.x"),
        ("xwechat_files", "wechat", "微信 4.x"),
        ("Tencent Files", "qq", "QQ/TIM"),
        ("WXWork", "wecom", "企业微信"),
    ];
    let mut out = Vec::new();
    for (dir, app_id, label) in probes {
        if documents.join(dir).is_dir() {
            out.push(InstalledApp {
                id: app_id.to_string(),
                display_name: format!("{label}（目录证据）"),
                version: None,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_client_names() {
        assert_eq!(classify("WeChat"), Some("wechat"));
        assert_eq!(classify("微信"), Some("wechat"));
        assert_eq!(classify("企业微信"), Some("wecom"));
        assert_eq!(classify("QQ"), Some("qq"));
        assert_eq!(classify("飞书"), Some("feishu"));
        assert_eq!(classify("WPS Office"), Some("wps"));
        assert_eq!(classify("Notepad++"), None);
    }
}
