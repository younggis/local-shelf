//! Which file types the indexer attempts to parse, and the queues they use.

/// Formats parsed in-process by the extraction worker.
///
/// Kept deliberately narrow: machine-generated JSON/XML/logs and source code are
/// indexed by name only. Parsing them costs many chunks of noise and dilutes
/// search quality (the plan's matrix lists documents, not build artefacts).
pub const DOCUMENT_EXTS: &[&str] = &[
    "txt", "md", "markdown", "csv", "tsv", "html", "htm", "docx", "docm", "pptx", "pptm", "xlsx",
    "xlsm", "ods", "pdf",
];

/// Image formats handed to OCR.
pub const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif"];

/// Files that are indexed by name only: recognised but not parsed.
pub const METADATA_ONLY_EXTS: &[&str] = &[
    "json", "xml", "log", "yaml", "yml", "ini", "conf", "rs", "py", "js", "ts", "css", "svg",
    "doc", "xls", "ppt", "wps", "et", "dps", "zip", "rar", "7z", "gz", "tar", "exe", "dll", "iso",
    "db", "dat", "lnk", "msg", "eml", "psd", "ai", "dwg", "epub", "mobi", "mp3", "mp4", "mov",
    "avi", "mkv", "wav", "flac",
];

/// Files that are never indexed, even by name, because they are noise.
pub const SKIP_EXTS: &[&str] = &[
    "tmp",
    "temp",
    "crdownload",
    "part",
    "partial",
    "download",
    "lock",
    "~",
    "swp",
    "bak",
    "log1",
    "etilqs",
    "db-wal",
    "db-shm",
];

/// Directories never descended into.
pub const SKIP_DIR_NAMES: &[&str] = &[
    "$recycle.bin",
    "system volume information",
    "$windows.~bt",
    "$windows.~ws",
    "windows",
    "winsxs",
    "node_modules",
    ".git",
    ".svn",
    ".hg",
    "__pycache__",
    "appdata",
    // Program/system locations: help files and resources are not user documents.
    "program files",
    "program files (x86)",
    "programdata",
    "recovery",
    "perflogs",
    // Package and build caches that contain thousands of irrelevant files.
    ".cargo",
    ".gradle",
    ".m2",
    ".nuget",
    "npm-cache",
    ".pnpm-store",
];

pub fn is_image(ext: &str) -> bool {
    IMAGE_EXTS.contains(&ext)
}

pub fn is_document(ext: &str) -> bool {
    DOCUMENT_EXTS.contains(&ext)
}

/// True when the extractor will open the file content.
pub fn is_indexable(ext: &str) -> bool {
    is_document(ext) || is_image(ext)
}

/// True when the name is stored but the content is not parsed.
pub fn is_metadata_only(ext: &str) -> bool {
    METADATA_ONLY_EXTS.contains(&ext)
}

/// True when the file should not even be listed.
pub fn should_skip(ext: &str) -> bool {
    SKIP_EXTS.contains(&ext) || ext.contains('-')
}

/// Queue name used for a given extension.
pub fn queue_for(ext: &str) -> Option<&'static str> {
    if is_image(ext) {
        Some("ocr")
    } else if is_document(ext) {
        Some("document")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_formats() {
        assert!(is_document("docx"));
        assert!(is_image("png"));
        assert!(is_metadata_only("doc"));
        assert!(should_skip("tmp"));
        assert!(!should_skip("pdf"));
        assert_eq!(queue_for("png"), Some("ocr"));
        assert_eq!(queue_for("pdf"), Some("document"));
        assert_eq!(queue_for("zip"), None);
    }
}
