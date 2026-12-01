//! Path identity rules.
//!
//! Windows paths are case-insensitive in practice, but the database must keep a
//! reversible key plus the original display text. We never rely on the key for
//! opening files: the display path is what gets handed to the shell.

use std::path::{Path, PathBuf};

/// Normalized identity key for a path.
///
/// * forward slashes become backslashes
/// * the whole key is lowercased (Windows volume semantics)
/// * trailing separators are removed, except for drive/UNC roots
/// * `\\?\` prefixes are preserved so long paths round-trip
pub fn path_key(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('/', "\\");
    let lowered = raw.to_lowercase();

    let is_root = lowered.len() == 3 && lowered.as_bytes()[1] == b':' && lowered.ends_with('\\')
        || lowered.starts_with("\\\\")
            && lowered.matches('\\').count() <= 3
            && lowered.ends_with('\\');
    if is_root {
        return lowered;
    }
    let trimmed = lowered.trim_end_matches('\\');
    if trimmed.is_empty() {
        lowered
    } else {
        trimmed.to_string()
    }
}

/// True when `candidate` is `root` or lives underneath it.
pub fn is_within(candidate: &str, root: &str) -> bool {
    if candidate == root {
        return true;
    }
    let mut boundary = root.to_string();
    if !boundary.ends_with('\\') {
        boundary.push('\\');
    }
    candidate.starts_with(&boundary)
}

/// Strip the `\\?\` extended prefix for display while keeping the raw path for
/// file I/O. Long paths still work through the original `Path`.
pub fn clean_display(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    }
}

/// Path key derived from the cleaned display text.
///
/// Scanning walks `display_path`, so the keys of visited files are derived from
/// the cleaned path. Source roots must use the same normalization or containment
/// checks fail for paths that were passed in with a `\\?\` prefix (for example a
/// folder picked through the file dialog).
pub fn key_for_display(path: &Path) -> String {
    path_key(Path::new(&clean_display(path)))
}

/// Lowercase extension without the dot.
pub fn ext_lower(path: &Path) -> String {
    path.extension()
        .map(|value| value.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Parent display path, or the path itself for a root.
pub fn parent_display(path: &Path) -> String {
    path.parent()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string())
}

/// Truncate a path for compact display while keeping the file name.
pub fn short_display(path: &str, max_chars: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= max_chars {
        return path.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let tail: String = chars[chars.len() - keep..].iter().collect();
    format!("…{tail}")
}

/// Resolve a `~`-less absolute path for storage; returns the input unchanged
/// when it is already absolute.
pub fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_case_and_separators() {
        assert_eq!(
            path_key(Path::new(r"C:\Users\Young\Documents\")),
            r"c:\users\young\documents"
        );
        assert_eq!(
            path_key(Path::new("C:/Users/Young/Reports")),
            r"c:\users\young\reports"
        );
    }

    #[test]
    fn keeps_drive_root() {
        assert_eq!(path_key(Path::new(r"C:\")), r"c:\");
        assert_eq!(path_key(Path::new(r"D:/")), r"d:\");
    }

    #[test]
    fn keeps_long_path_prefix() {
        let key = path_key(Path::new(r"\\?\C:\very\long\path"));
        assert!(key.starts_with(r"\\?\c:\"));
    }

    #[test]
    fn containment_respects_segment_boundaries() {
        assert!(is_within(r"c:\docs\a.txt", r"c:\docs"));
        assert!(is_within(r"c:\docs", r"c:\docs"));
        assert!(!is_within(r"c:\docs2\a.txt", r"c:\docs"));
        assert!(!is_within(r"d:\docs\a.txt", r"c:\docs"));
    }

    #[test]
    fn extension_is_lowercased() {
        assert_eq!(ext_lower(Path::new("Report.PDF")), "pdf");
        assert_eq!(ext_lower(Path::new("noext")), "");
    }

    #[test]
    fn short_display_keeps_tail() {
        let out = short_display(r"C:\a\b\c\报价单.xlsx", 12);
        assert!(out.starts_with('…'));
        assert!(out.ends_with("报价单.xlsx"));
    }
}
