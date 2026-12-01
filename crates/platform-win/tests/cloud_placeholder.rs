//! Cloud-placeholder behaviour at the attribute level.
//!
//! A real OneDrive Files-On-Demand placeholder cannot be created without a signed
//! in account, so this test sets the same `FILE_ATTRIBUTE_OFFLINE` bit the
//! platform layer treats as "not local". It verifies that such a file is indexed
//! by name only (no content read) and that clearing the attribute schedules a
//! fresh extraction even though size and mtime are unchanged.

#![cfg(windows)]

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use search_core::db::Database;
use search_core::ingest::{ExtractBudget, ExtractOutcome, Extractor};
use search_core::model::{DiscoveredSource, ScanRequest, ScanTrigger, SearchRequest, SourceKind};
use search_core::platform::CancelFlag;
use search_core::{scan, search};
use windows_sys::Win32::Storage::FileSystem::{
    SetFileAttributesW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_OFFLINE,
};

struct LineExtractor;

impl Extractor for LineExtractor {
    fn extract(&self, path: &Path, ext: &str, _budget: &ExtractBudget) -> ExtractOutcome {
        if ext != "txt" {
            return ExtractOutcome::unsupported(ext, "text only");
        }
        let text = std::fs::read_to_string(path).unwrap_or_default();
        ExtractOutcome::ok(
            "text",
            vec![search_core::db::content::ChunkInput {
                text: text.trim().to_string(),
                locator: serde_json::json!({"line": 1}),
                kind: "text".to_string(),
                lang: Some("zh".to_string()),
            }],
        )
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn set_attributes(path: &Path, attributes: u32) {
    let wide = wide(path);
    let ok = unsafe { SetFileAttributesW(wide.as_ptr(), attributes) };
    assert_ne!(ok, 0, "SetFileAttributesW failed for {}", path.display());
}

fn run_scan(db: &Database) {
    // The real Win32 platform is required: the portable test platform does not
    // read cloud attributes.
    let platform = platform_win::WindowsPlatform::new();
    let cancel = CancelFlag::new();
    let mut progress = |_p: scan::ScanProgress| {};
    scan::run(
        db,
        &platform,
        &ScanRequest::all(ScanTrigger::Manual),
        &cancel,
        &mut progress,
    )
    .expect("scan");
    search_core::jobs::drain_once(db, &platform, &LineExtractor, 50, &ExtractBudget::default())
        .expect("extract");
}

#[test]
fn offline_placeholder_is_metadata_only_until_hydrated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    let file: PathBuf = root.join("云端报价单.txt");
    std::fs::write(&file, "占位文件正文不应被读取".as_bytes()).expect("write");

    let db = Database::open(root.join("index.db")).expect("db");
    let source =
        DiscoveredSource::new("manual.cloud", 1, "占位测试", SourceKind::Manual, &root).verified();
    scan::register_sources(&db, &[source]).expect("register");

    // Mark it as "not local" the way Files On-Demand does.
    set_attributes(&file, FILE_ATTRIBUTE_OFFLINE);
    run_scan(&db);

    let conn = db.writer().expect("writer");
    let (state, placeholder, content): (String, i64, Option<i64>) = conn
        .query_row(
            "SELECT state, is_cloud_placeholder, content_id FROM file_paths WHERE name = ?1",
            ["云端报价单.txt"],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("row");
    assert_eq!(state, "metadata_only", "placeholder must not be parsed");
    assert_eq!(placeholder, 1);
    assert!(content.is_none(), "no content row for a placeholder");
    let chunks: i64 = conn
        .query_row("SELECT count(*) FROM chunks", [], |row| row.get(0))
        .expect("chunks");
    assert_eq!(chunks, 0, "placeholder body must not be read");

    // Name search still works while the data is online-only.
    let page = search::search(&conn, &SearchRequest::new("云端报价单")).expect("search");
    assert_eq!(page.hits.len(), 1);
    drop(conn);

    // Hydrate: attribute clears, size and mtime stay the same.
    std::thread::sleep(std::time::Duration::from_millis(20));
    set_attributes(&file, FILE_ATTRIBUTE_NORMAL);
    run_scan(&db);

    let conn = db.writer().expect("writer");
    let (state, placeholder, content): (String, i64, Option<i64>) = conn
        .query_row(
            "SELECT state, is_cloud_placeholder, content_id FROM file_paths WHERE name = ?1",
            ["云端报价单.txt"],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("row");
    assert_eq!(placeholder, 0);
    assert_eq!(state, "extracted", "hydration must trigger extraction");
    assert!(content.is_some());
    let chunks: i64 = conn
        .query_row("SELECT count(*) FROM chunks", [], |row| row.get(0))
        .expect("chunks");
    assert_eq!(chunks, 1, "hydrated content is indexed once");
}
