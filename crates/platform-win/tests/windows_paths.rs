//! Real-Windows path edge cases: long paths, hard links and duplicate content.
//!
//! These exercise the Win32 platform layer (extended paths, volume file ids) and
//! the content-dedup rules rather than synthetic mocks.

#![cfg(windows)]

use std::path::{Path, PathBuf};

use search_core::db::Database;
use search_core::ingest::{ExtractBudget, ExtractOutcome, Extractor};
use search_core::model::{DiscoveredSource, ScanRequest, ScanTrigger, SearchRequest, SourceKind};
use search_core::platform::{CancelFlag, StdFsPlatform};
use search_core::scan;
use search_core::search;

struct LineExtractor;

impl Extractor for LineExtractor {
    fn extract(&self, path: &Path, ext: &str, _budget: &ExtractBudget) -> ExtractOutcome {
        if ext != "txt" {
            return ExtractOutcome::unsupported(ext, "text only");
        }
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let chunks = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| search_core::db::content::ChunkInput {
                text: line.to_string(),
                locator: serde_json::json!({"line": 1}),
                kind: "text".to_string(),
                lang: Some("zh".to_string()),
            })
            .collect();
        ExtractOutcome::ok("text", chunks)
    }
}

fn extended(path: &Path) -> PathBuf {
    PathBuf::from(format!(r"\\?\{}", path.display()))
}

fn setup(root: &Path) -> Database {
    let db = Database::open(root.join("index.db")).expect("db");
    let platform = StdFsPlatform::default();
    let source =
        DiscoveredSource::new("manual.paths", 1, "路径测试", SourceKind::Manual, root).verified();
    scan::register_sources(&db, &[source]).expect("register");
    let cancel = CancelFlag::new();
    let mut progress = |_p: scan::ScanProgress| {};
    scan::run(
        &db,
        &platform,
        &ScanRequest::all(ScanTrigger::FirstRun),
        &cancel,
        &mut progress,
    )
    .expect("scan");
    search_core::jobs::drain_once(
        &db,
        &platform,
        &LineExtractor,
        100,
        &ExtractBudget::default(),
    )
    .expect("extract");
    db
}

fn query(db: &Database, text: &str) -> search_core::model::SearchPage {
    let conn = db.writer().expect("writer");
    search::search(&conn, &SearchRequest::new(text)).expect("search")
}

#[test]
fn long_paths_beyond_max_path_are_indexed_and_openable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();

    let mut nested = root.join("deep");
    for _ in 0..8 {
        nested.push("a_rather_long_directory_name_segment");
    }
    std::fs::create_dir_all(extended(&nested)).expect("create long dir");
    let long_file = nested.join("深层报价单.txt");
    std::fs::write(extended(&long_file), "长路径内容 报价单".as_bytes()).expect("write long file");
    assert!(
        long_file.to_string_lossy().chars().count() > 260,
        "fixture must exceed MAX_PATH: {}",
        long_file.display()
    );

    let db = setup(&root);
    let page = query(&db, "深层报价单");
    assert_eq!(page.hits.len(), 1, "long path hit: {:?}", page.hits);
    let hit = &page.hits[0];
    assert_eq!(hit.name, "深层报价单.txt");

    let conn = db.writer().expect("writer");
    let (display, _) = search::openable_path(&conn, hit.path_id).expect("openable");
    assert!(
        Path::new(&display).exists(),
        "long path must resolve: {display}"
    );
    assert!(display.chars().count() > 260);
}

#[test]
fn hardlinks_share_extracted_content_but_keep_both_paths() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    std::fs::create_dir_all(root.join("docs")).expect("docs");
    let original = root.join("docs").join("原件.txt");
    let linked = root.join("docs").join("硬链接.txt");
    std::fs::write(&original, "去重内容：同一份正文".as_bytes()).expect("write");
    std::fs::hard_link(&original, &linked).expect("hard link");

    let db = setup(&root);
    let page = query(&db, "去重内容");
    let names: Vec<&str> = page.hits.iter().map(|hit| hit.name.as_str()).collect();
    assert!(names.contains(&"原件.txt"), "names: {names:?}");
    assert!(names.contains(&"硬链接.txt"), "names: {names:?}");

    // Both paths resolve to the same content row, so the body is stored once.
    let conn = db.writer().expect("writer");
    let content_ids: Vec<i64> = page
        .hits
        .iter()
        .filter_map(|hit| {
            conn.query_row(
                "SELECT content_id FROM file_paths WHERE id = ?1",
                [hit.path_id],
                |row| row.get::<_, Option<i64>>(0),
            )
            .ok()
            .flatten()
        })
        .collect();
    assert_eq!(content_ids.len(), 2, "both paths extracted");
    assert_eq!(content_ids[0], content_ids[1], "shared content id expected");
}

#[test]
fn duplicate_content_in_two_directories_is_stored_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    std::fs::create_dir_all(root.join("a")).expect("a");
    std::fs::create_dir_all(root.join("b")).expect("b");
    let same = "完全相同的内容，用于验证跨目录去重。";
    std::fs::write(root.join("a").join("副本一.txt"), same.as_bytes()).expect("a");
    std::fs::write(root.join("b").join("副本二.txt"), same.as_bytes()).expect("b");

    let db = setup(&root);
    let page = query(&db, "跨目录去重");
    assert_eq!(page.hits.len(), 2);
    let conn = db.writer().expect("writer");
    let contents: i64 = conn
        .query_row("SELECT count(*) FROM contents", [], |row| row.get(0))
        .expect("count");
    assert_eq!(contents, 1, "identical bytes must share one content row");
}
