//! End-to-end pipeline evidence for the first milestone:
//! discover → register → scan → enqueue → extract → search → open.
//!
//! The fixture mirrors the plan's cross-application scenario with synthetic
//! files, and asserts the invariant that a permission-constrained or
//! interrupted walk never produces deletions.

use std::path::{Path, PathBuf};
use std::time::Duration;

use search_core::db::{self, Database};
use search_core::discover::{self, load_rules};
use search_core::ingest::{ExtractBudget, ExtractOutcome, Extractor};
use search_core::model::{SearchRequest, SourceState};
use search_core::platform::{CancelFlag, KnownFolderInfo, Platform, StdFsPlatform, WalkControl};
use search_core::{scan, search};

const RULES: &str = include_str!("../../../resources/source-rules/source-rules.json");

/// A deterministic extractor for text files; everything else is "unsupported"
/// so the test also proves that name-only indexing keeps working.
struct TextExtractor;

impl Extractor for TextExtractor {
    fn extract(&self, path: &Path, ext: &str, _budget: &ExtractBudget) -> ExtractOutcome {
        match ext {
            "txt" | "md" | "csv" => {
                let Ok(bytes) = std::fs::read(path) else {
                    return ExtractOutcome::failed(ext, "read_failed", "cannot read fixture");
                };
                let text = String::from_utf8_lossy(&bytes).to_string();
                let mut chunks = Vec::new();
                for (index, line) in text.lines().enumerate() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    chunks.push(db::content::ChunkInput {
                        text: line.to_string(),
                        locator: serde_json::json!({ "line": index + 1 }),
                        kind: "text".to_string(),
                        lang: Some("zh".to_string()),
                    });
                }
                ExtractOutcome::ok(ext, chunks)
            }
            _ => ExtractOutcome::unsupported(ext, "fixture extractor handles text only"),
        }
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("Documents")).expect("documents");
        std::fs::create_dir_all(root.join("Downloads")).expect("downloads");
        std::fs::create_dir_all(root.join("Pictures")).expect("pictures");
        std::fs::create_dir_all(root.join("Desktop")).expect("desktop");
        // WeChat 4.x shaped account with a quoted spreadsheet.
        let wechat = root
            .join("Documents")
            .join("xwechat_files")
            .join("wxid_quote")
            .join("msg")
            .join("file");
        std::fs::create_dir_all(&wechat).expect("wechat");
        std::fs::write(wechat.join("报价单.xlsx"), b"fake-xlsx").expect("xlsx");
        // Feishu PDF that landed in the shared download folder.
        std::fs::write(
            root.join("Downloads").join("飞书报价单.pdf"),
            b"%PDF-1.4 fixture",
        )
        .expect("pdf");
        // QQ screenshot holding the same keyword.
        std::fs::write(
            root.join("Pictures").join("报价单截图.png"),
            b"\x89PNG\r\n\x1a\nfixture",
        )
        .expect("png");
        // Contract text whose body mentions the quote.
        std::fs::write(
            root.join("Documents").join("合同.txt"),
            "甲方与乙方签订采购合同，报价单见附件。".as_bytes(),
        )
        .expect("contract");
        Self { _dir: dir, root }
    }

    fn platform(&self) -> StdFsPlatform {
        StdFsPlatform {
            known_folders: vec![
                KnownFolderInfo {
                    id: "Desktop".into(),
                    label: "桌面".into(),
                    path: self.root.join("Desktop"),
                },
                KnownFolderInfo {
                    id: "Documents".into(),
                    label: "文档".into(),
                    path: self.root.join("Documents"),
                },
                KnownFolderInfo {
                    id: "Downloads".into(),
                    label: "下载".into(),
                    path: self.root.join("Downloads"),
                },
                KnownFolderInfo {
                    id: "Pictures".into(),
                    label: "图片".into(),
                    path: self.root.join("Pictures"),
                },
            ],
            installed_apps: vec![search_core::platform::InstalledApp {
                id: "wechat".into(),
                display_name: "微信".into(),
                version: Some("4.0".into()),
            }],
            max_depth: 32,
        }
    }
}

fn setup() -> (Fixture, Database) {
    let fixture = Fixture::new();
    let db = Database::open(fixture.root.join("index.db")).expect("db");
    (fixture, db)
}

fn found_sources(db: &Database) -> Vec<search_core::model::Source> {
    let conn = db.writer().expect("writer");
    search_core::db::sources::list(&conn, false).expect("sources")
}

/// Portable platform with a fixed drive list, for discovery tests.
struct DrivesPlatform {
    inner: StdFsPlatform,
    drives: Vec<String>,
}

impl Platform for DrivesPlatform {
    fn known_folders(&self) -> Vec<KnownFolderInfo> {
        self.inner.known_folders()
    }

    fn installed_apps(&self) -> Vec<search_core::platform::InstalledApp> {
        self.inner.installed_apps()
    }

    fn drives(&self) -> Vec<String> {
        self.drives.clone()
    }

    fn file_meta(&self, path: &Path) -> search_core::Result<search_core::model::FileMeta> {
        self.inner.file_meta(path)
    }

    fn walk_root(
        &self,
        root: &Path,
        cancel: &CancelFlag,
        visitor: &mut dyn FnMut(search_core::model::FileMeta) -> search_core::Result<WalkControl>,
    ) -> search_core::platform::WalkSummary {
        self.inner.walk_root(root, cancel, visitor)
    }

    fn path_exists(&self, path: &Path) -> bool {
        self.inner.path_exists(path)
    }

    fn is_readable_dir(&self, path: &Path) -> bool {
        self.inner.is_readable_dir(path)
    }

    fn open_file(&self, path: &Path) -> search_core::Result<()> {
        self.inner.open_file(path)
    }

    fn reveal_file(&self, path: &Path) -> search_core::Result<()> {
        self.inner.reveal_file(path)
    }
}

#[test]
fn auto_drive_sources_skip_missing_drives_and_disable_ocr() {
    let dir = tempfile::tempdir().expect("tempdir");
    let platform = DrivesPlatform {
        inner: StdFsPlatform::default(),
        drives: vec![
            dir.path().display().to_string(),
            "Z:\\definitely-missing\\".to_string(),
        ],
    };
    let sources = search_core::discover::auto_drive_sources(&platform);
    assert_eq!(sources.len(), 1, "missing drives must be skipped");
    assert_eq!(sources[0].rule_id, "windows.volume");
    assert_eq!(sources[0].kind, search_core::model::SourceKind::Volume);
    assert!(sources[0].whole_drive);
    assert!(!sources[0].ocr_images, "images stay name-only by default");
}

fn run_scan(db: &Database, platform: &dyn Platform) -> scan::ScanOutcome {
    let request = search_core::model::ScanRequest::all(search_core::model::ScanTrigger::FirstRun);
    let cancel = CancelFlag::new();
    let mut progress = |_progress: scan::ScanProgress| {};
    scan::run(db, platform, &request, &cancel, &mut progress).expect("scan")
}

fn query(db: &Database, text: &str) -> search_core::model::SearchPage {
    let conn = db.reader().expect("reader");
    search::search(&conn, &SearchRequest::new(text)).expect("search")
}

#[test]
fn first_run_finds_files_from_three_sources_and_opens_them() {
    let (fixture, db) = setup();
    let platform = fixture.platform();

    let rules = load_rules(RULES).expect("rules load");
    let outcome = discover::discover(&platform, &rules);
    let registered = scan::register_sources(&db, &outcome.sources).expect("register");
    assert!(registered >= 4, "expected known folders plus the app root");

    let wechat_report = outcome
        .reports
        .iter()
        .find(|report| report.rule_id == "wechat.4x.attachments")
        .expect("wechat report");
    assert_eq!(
        wechat_report.status,
        discover::RuleStatus::Matched,
        "directory signature must match the synthetic account layout"
    );

    let scan_outcome = run_scan(&db, &platform);
    assert!(scan_outcome.complete);
    assert!(
        scan_outcome.processed >= 4,
        "processed {}",
        scan_outcome.processed
    );
    assert!(scan_outcome.discovered >= 4);

    let sources = found_sources(&db);
    let wechat = sources
        .iter()
        .find(|source| source.rule_id == "wechat.4x.attachments")
        .expect("wechat source");
    assert!(wechat.display_path.contains("msg"));
    assert_eq!(wechat.confidence.as_str(), "candidate");

    // Name search must already work before any body extraction.
    let page = query(&db, "报价单");
    let names: Vec<String> = page.hits.iter().map(|hit| hit.name.clone()).collect();
    assert!(
        names.contains(&"报价单.xlsx".to_string()),
        "names: {names:?}"
    );
    assert!(
        names.contains(&"飞书报价单.pdf".to_string()),
        "names: {names:?}"
    );
    assert!(
        names.contains(&"报价单截图.png".to_string()),
        "names: {names:?}"
    );

    // Three different软件 sources are attached to the hits.
    let labels: Vec<String> = page
        .hits
        .iter()
        .flat_map(|hit| hit.sources.iter().map(|source| source.label.clone()))
        .collect();
    assert!(labels.iter().any(|label| label.contains("微信 4.x")));
    assert!(labels.iter().any(|label| label == "下载"));
    assert!(labels.iter().any(|label| label == "图片"));

    // Extraction turns the contract text into a body hit.
    let extractor = TextExtractor;
    let budget = ExtractBudget::default();
    let report =
        search_core::jobs::drain_once(&db, &platform, &extractor, 50, &budget).expect("drain");
    assert!(report.extracted >= 1, "report {report:?}");

    let body_page = query(&db, "采购合同");
    assert_eq!(body_page.hits.len(), 1, "hits {:?}", body_page.hits);
    let hit = &body_page.hits[0];
    assert_eq!(hit.name, "合同.txt");
    assert!(hit
        .match_kinds
        .contains(&search_core::model::MatchKind::Body));
    let snippet = hit.snippet.clone().expect("snippet");
    assert!(snippet.contains("采购合同"));
    assert!(hit.locator.is_some());

    // Opening resolves the real file and reports a missing target clearly.
    let conn = db.reader().expect("reader");
    let (display, _state) = search::openable_path(&conn, hit.path_id).expect("openable");
    assert!(Path::new(&display).exists());
    match search::openable_path(&conn, 999_999) {
        Err(error) => assert_eq!(error.kind(), search_core::ErrorKind::NotFound),
        Ok(_) => panic!("unknown path id must not resolve"),
    }
}

#[test]
fn overwrite_replaces_body_without_touching_name_search() {
    let (fixture, db) = setup();
    let platform = fixture.platform();
    let rules = load_rules(RULES).expect("rules");
    scan::register_sources(&db, &discover::discover(&platform, &rules).sources).expect("register");
    run_scan(&db, &platform);

    let extractor = TextExtractor;
    let budget = ExtractBudget::default();
    search_core::jobs::drain_once(&db, &platform, &extractor, 50, &budget).expect("drain");
    assert_eq!(query(&db, "采购合同").hits.len(), 1);

    std::thread::sleep(Duration::from_millis(30));
    std::fs::write(
        fixture.root.join("Documents").join("合同.txt"),
        "乙方与甲方签订租赁协议，附租赁清单。".as_bytes(),
    )
    .expect("overwrite");

    let second = run_scan(&db, &platform);
    assert!(second.complete);
    search_core::jobs::drain_once(&db, &platform, &extractor, 50, &budget).expect("drain");

    assert!(
        query(&db, "采购合同").hits.is_empty(),
        "old body must be withdrawn"
    );
    let fresh = query(&db, "租赁协议");
    assert_eq!(fresh.hits.len(), 1);
    assert_eq!(fresh.hits[0].name, "合同.txt");
    // The name is still searchable even while the body changes.
    assert_eq!(query(&db, "合同").hits.len(), 1);
}

#[test]
fn deletion_requires_a_complete_enumeration() {
    let (fixture, db) = setup();
    let platform = fixture.platform();
    let rules = load_rules(RULES).expect("rules");
    scan::register_sources(&db, &discover::discover(&platform, &rules).sources).expect("register");
    run_scan(&db, &platform);
    assert!(query(&db, "报价单截图")
        .hits
        .iter()
        .any(|hit| hit.name == "报价单截图.png"));

    std::fs::remove_file(fixture.root.join("Pictures").join("报价单截图.png")).expect("remove");
    let second = run_scan(&db, &platform);
    assert!(second.complete);
    assert!(
        query(&db, "报价单截图").hits.is_empty(),
        "deleted file must disappear after a complete scan"
    );

    // A cancelled scan must not delete anything.
    let other = fixture.root.join("Documents").join("合同.txt");
    std::fs::write(&other, "取消测试".as_bytes()).expect("write");
    run_scan(&db, &platform);
    let cancel = CancelFlag::new();
    cancel.cancel();
    let request = search_core::model::ScanRequest::all(search_core::model::ScanTrigger::Manual);
    let mut progress = |_p: scan::ScanProgress| {};
    let cancelled =
        scan::run(&db, &platform, &request, &cancel, &mut progress).expect("cancelled scan");
    assert!(cancelled.cancelled);
    assert_eq!(
        query(&db, "合同").hits.len(),
        1,
        "a cancelled scan must keep existing rows"
    );
}

#[test]
fn disabling_a_source_hides_only_its_own_attribution() {
    let (fixture, db) = setup();
    let platform = fixture.platform();
    let rules = load_rules(RULES).expect("rules");
    scan::register_sources(&db, &discover::discover(&platform, &rules).sources).expect("register");
    run_scan(&db, &platform);
    assert!(query(&db, "报价单")
        .hits
        .iter()
        .any(|hit| hit.name == "报价单.xlsx"));

    // The spreadsheet lives inside 文档 as well as inside the WeChat account, so
    // it carries both attributions. Disabling one source must remove only that
    // attribution and keep the remaining visible path (plan §3.3 / §4.3).
    let sources = found_sources(&db);
    let wechat = sources
        .iter()
        .find(|source| source.rule_id == "wechat.4x.attachments")
        .expect("wechat source")
        .clone();
    let documents = sources
        .iter()
        .find(|source| source.rule_id == "windows.documents")
        .expect("documents source")
        .clone();

    {
        let conn = db.writer().expect("writer");
        search_core::db::sources::set_enabled(&conn, wechat.id, false).expect("disable");
    }
    let page = query(&db, "报价单");
    let xlsx = page
        .hits
        .iter()
        .find(|hit| hit.name == "报价单.xlsx")
        .expect("still visible through 文档");
    assert!(
        xlsx.sources.iter().all(|source| source.id != wechat.id),
        "disabled source must not be attributed"
    );
    assert!(xlsx.sources.iter().any(|source| source.id == documents.id));

    // Disabling every covering source removes the file from results entirely.
    {
        let conn = db.writer().expect("writer");
        search_core::db::sources::set_enabled(&conn, documents.id, false).expect("disable docs");
    }
    let page = query(&db, "报价单");
    assert!(
        !page.hits.iter().any(|hit| hit.name == "报价单.xlsx"),
        "no enabled source covers the file any more: {:?}",
        page.hits
    );

    // Re-enabling restores visibility on the next scan.
    {
        let conn = db.writer().expect("writer");
        search_core::db::sources::set_enabled(&conn, wechat.id, true).expect("enable wechat");
        search_core::db::sources::set_enabled(&conn, documents.id, true).expect("enable docs");
    }
    run_scan(&db, &platform);
    assert!(query(&db, "报价单")
        .hits
        .iter()
        .any(|hit| hit.name == "报价单.xlsx"));
}

#[test]
fn short_query_degrades_to_file_names() {
    let (fixture, db) = setup();
    let platform = fixture.platform();
    let rules = load_rules(RULES).expect("rules");
    scan::register_sources(&db, &discover::discover(&platform, &rules).sources).expect("register");
    run_scan(&db, &platform);

    let page = query(&db, "价");
    assert!(page
        .notices
        .contains(&search_core::model::SearchNotice::NameOnlyShortQuery));
    // Single-character queries never fall back to a whole-index LIKE scan.
    assert!(page.took_ms < 500);
}

#[test]
fn unchanged_rescan_is_idempotent() {
    let (fixture, db) = setup();
    let platform = fixture.platform();
    let rules = load_rules(RULES).expect("rules");
    scan::register_sources(&db, &discover::discover(&platform, &rules).sources).expect("register");
    let first = run_scan(&db, &platform);
    let second = run_scan(&db, &platform);
    assert!(first.processed >= 4);
    assert_eq!(
        second.discovered, 0,
        "an unchanged rescan discovers nothing new"
    );
    assert_eq!(
        query(&db, "报价单").total_hits,
        query(&db, "报价单").total_hits
    );

    let conn = db.writer().expect("writer");
    let counts = search_core::db::content::counts(&conn).expect("counts");
    assert_eq!(counts.0, 4, "four files indexed");
}

/// Regression: a source registered with a `\\?\` extended root must still link
/// the files the walker reports through the cleaned display path. Before the fix
/// every file was linked to nothing and then soft-deleted as "missing".
#[cfg(windows)]
#[test]
fn extended_prefix_source_root_still_links_files() {
    let (fixture, db) = setup();
    let platform = fixture.platform();
    let root = fixture.root.join("Documents");

    let mut source = search_core::model::DiscoveredSource::new(
        "manual.prefixed",
        1,
        "长路径前缀根",
        search_core::model::SourceKind::Manual,
        &root,
    )
    .verified();
    source.root = PathBuf::from(format!(r"\\?\{}", root.display()));
    assert!(source.display_path.starts_with("F:") || !source.display_path.contains(r"\\?\"));

    scan::register_sources(&db, &[source]).expect("register");
    let outcome = run_scan(&db, &platform);
    assert!(outcome.complete);
    // The root is Documents: the contract plus the WeChat spreadsheet.
    assert!(outcome.processed >= 2, "processed {}", outcome.processed);

    // Files must remain visible and stay linked to the manual source.
    let page = query(&db, "报价单");
    assert!(
        !page.hits.is_empty(),
        "files walked via the clean path must still match their source"
    );
    let conn = db.writer().expect("writer");
    let links: i64 = conn
        .query_row(
            "SELECT count(*) FROM file_source_links l
              JOIN sources s ON s.id = l.source_id
             WHERE s.rule_id = 'manual.prefixed' AND l.active = 1",
            [],
            |row| row.get(0),
        )
        .expect("links");
    assert!(links >= 2, "links: {links}");
}

#[test]
fn volume_source_keeps_only_documents_and_images() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    std::fs::create_dir_all(root.join("docs")).expect("docs");
    std::fs::write(
        root.join("docs").join("report.txt"),
        "报价单正文".as_bytes(),
    )
    .expect("txt");
    std::fs::write(root.join("docs").join("setup.exe"), b"MZ").expect("exe");
    std::fs::write(root.join("docs").join("debug.log"), b"noise").expect("log");
    std::fs::write(root.join("docs").join("shot.png"), b"\x89PNG\r\n\x1a\n").expect("png");

    let db = Database::open(root.join("index.db")).expect("db");
    let source = search_core::model::DiscoveredSource::new(
        "manual.volume",
        1,
        "整盘测试",
        search_core::model::SourceKind::Volume,
        &root,
    )
    .verified()
    .volume(false);
    scan::register_sources(&db, &[source]).expect("register");

    let platform = StdFsPlatform::default();
    let outcome = run_scan(&db, &platform);
    assert!(outcome.complete);

    let conn = db.writer().expect("writer");
    let mut stmt = conn
        .prepare("SELECT name, state FROM file_paths WHERE deleted_at IS NULL ORDER BY name")
        .expect("stmt");
    let rows: Vec<(String, String)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("rows")
        .filter_map(|row| row.ok())
        .collect();
    let names: Vec<&str> = rows.iter().map(|(name, _)| name.as_str()).collect();
    assert!(names.contains(&"report.txt"), "{names:?}");
    assert!(names.contains(&"shot.png"), "{names:?}");
    assert!(
        !names
            .iter()
            .any(|name| name.ends_with(".exe") || name.ends_with(".log")),
        "non-document files must not create rows: {names:?}"
    );

    let shot_state = rows
        .iter()
        .find(|(name, _)| name == "shot.png")
        .map(|(_, state)| state.as_str());
    assert_eq!(shot_state, Some("metadata_only"));
    let queued: i64 = conn
        .query_row(
            "SELECT count(*) FROM jobs WHERE state = 'queued'",
            [],
            |row| row.get(0),
        )
        .expect("jobs");
    assert_eq!(queued, 1, "only the text file needs extraction");
}

#[test]
fn volume_source_with_ocr_sends_images_to_the_queue() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    std::fs::write(root.join("shot.png"), b"\x89PNG\r\n\x1a\n").expect("png");

    let db = Database::open(root.join("index.db")).expect("db");
    let source = search_core::model::DiscoveredSource::new(
        "manual.volume",
        1,
        "整盘 OCR",
        search_core::model::SourceKind::Volume,
        &root,
    )
    .verified()
    .volume(true);
    scan::register_sources(&db, &[source]).expect("register");

    let platform = StdFsPlatform::default();
    let outcome = run_scan(&db, &platform);
    assert!(outcome.complete);

    let conn = db.writer().expect("writer");
    let state: String = conn
        .query_row(
            "SELECT state FROM file_paths WHERE name = 'shot.png'",
            [],
            |row| row.get(0),
        )
        .expect("state");
    assert_eq!(state, "pending_extract");
    let queued: i64 = conn
        .query_row(
            "SELECT count(*) FROM jobs WHERE state = 'queued'",
            [],
            |row| row.get(0),
        )
        .expect("jobs");
    assert_eq!(queued, 1);
}

#[test]
fn untracked_directories_are_not_enumerated() {
    // A directory outside every source must never be indexed.
    let (fixture, db) = setup();
    let platform = fixture.platform();
    let outside = fixture.root.join("Outside");
    std::fs::create_dir_all(&outside).expect("outside");
    std::fs::write(outside.join("机密报价单.txt"), b"x").expect("file");

    let rules = load_rules(RULES).expect("rules");
    scan::register_sources(&db, &discover::discover(&platform, &rules).sources).expect("register");
    run_scan(&db, &platform);
    assert!(query(&db, "机密报价单").hits.is_empty());
}

#[test]
fn scan_records_states_for_every_source() {
    let (fixture, db) = setup();
    let platform = fixture.platform();
    let rules = load_rules(RULES).expect("rules");
    scan::register_sources(&db, &discover::discover(&platform, &rules).sources).expect("register");
    run_scan(&db, &platform);
    for source in found_sources(&db) {
        assert_eq!(
            source.state,
            SourceState::Online,
            "source {} should be online",
            source.label
        );
        assert!(source.last_success_scan.is_some());
        assert!(source.file_count >= 0);
    }
}

#[test]
fn failed_walk_marks_sources_partial_and_keeps_rows() {
    // A platform whose walk fails must not delete indexed rows, and every
    // affected source must report partial availability.
    struct FailingPlatform(StdFsPlatform);
    impl Platform for FailingPlatform {
        fn known_folders(&self) -> Vec<KnownFolderInfo> {
            self.0.known_folders()
        }
        fn installed_apps(&self) -> Vec<search_core::platform::InstalledApp> {
            self.0.installed_apps()
        }
        fn drives(&self) -> Vec<String> {
            Vec::new()
        }
        fn file_meta(&self, path: &Path) -> search_core::Result<search_core::model::FileMeta> {
            self.0.file_meta(path)
        }
        fn walk_root(
            &self,
            _root: &Path,
            _cancel: &CancelFlag,
            _visitor: &mut dyn FnMut(
                search_core::model::FileMeta,
            )
                -> search_core::Result<search_core::platform::WalkControl>,
        ) -> search_core::platform::WalkSummary {
            search_core::platform::WalkSummary {
                complete: false,
                errors: vec![search_core::platform::WalkError {
                    path: "x".into(),
                    kind: search_core::ErrorKind::Permission,
                    message: "denied".into(),
                }],
                ..Default::default()
            }
        }
        fn path_exists(&self, path: &Path) -> bool {
            self.0.path_exists(path)
        }
        fn is_readable_dir(&self, path: &Path) -> bool {
            self.0.is_readable_dir(path)
        }
        fn open_file(&self, path: &Path) -> search_core::Result<()> {
            self.0.open_file(path)
        }
        fn reveal_file(&self, path: &Path) -> search_core::Result<()> {
            self.0.reveal_file(path)
        }
    }

    let (fixture, db) = setup();
    let platform = fixture.platform();
    let rules = load_rules(RULES).expect("rules");
    scan::register_sources(&db, &discover::discover(&platform, &rules).sources).expect("register");
    run_scan(&db, &platform);

    let failing = FailingPlatform(platform);
    let outcome = run_scan(&db, &failing);
    assert!(outcome.error_count >= 1, "walk failures must be counted");
    // A failed walk keeps sources partial and does not delete indexed rows.
    let sources = found_sources(&db);
    assert!(sources
        .iter()
        .any(|source| source.state == SourceState::Partial));
    assert!(
        query(&db, "报价单").total_hits >= 3,
        "rows observed before the failure stay visible"
    );
}
