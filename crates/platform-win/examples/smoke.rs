//! Real-Windows end-to-end smoke test.
//!
//! Exercises the actual Win32 platform layer: known-folder discovery, registry
//! app detection, metadata reading, the scanner, the extraction worker engine and
//! search — then optionally opens the first hit with the shell.
//!
//! Usage:
//!   cargo run -p platform-win --example smoke -- --root <dir> --data <dir> --query 报价单
//!   cargo run -p platform-win --example smoke -- ... --open
//!
//! Exit code is 0 only when the scan completed and at least one hit was found.

use std::path::PathBuf;
use std::sync::Arc;

use extract_worker::engine::EngineConfig;
use extract_worker::Engine;
use search_core::db::{self, Database};
use search_core::discover::{self, load_rules};
use search_core::ingest::ExtractBudget;
use search_core::jobs;
use search_core::model::{DiscoveredSource, ScanRequest, ScanTrigger, SearchRequest, SourceKind};
use search_core::platform::{CancelFlag, Platform};
use search_core::scan;
use search_core::search;

const RULES: &str = include_str!("../../../resources/source-rules/source-rules.json");

struct Args {
    root: PathBuf,
    data: PathBuf,
    query: String,
    open: bool,
    keep_data: bool,
    metadata_only: bool,
    /// Register the root as a whole-volume source (documents and images only).
    volume: bool,
    /// OCR images under a volume source (default off).
    ocr: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut root = None;
    let mut data = None;
    let mut query = "报价单".to_string();
    let mut open = false;
    let mut keep_data = false;
    let mut metadata_only = false;
    let mut volume = false;
    let mut ocr = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => root = args.next().map(PathBuf::from),
            "--data" => data = args.next().map(PathBuf::from),
            "--query" => query = args.next().unwrap_or(query),
            "--open" => open = true,
            "--keep-data" => keep_data = true,
            "--metadata-only" => metadata_only = true,
            "--volume" => volume = true,
            "--ocr" => ocr = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Args {
        root: root.ok_or("--root is required")?,
        data: data.ok_or("--data is required")?,
        query,
        open,
        keep_data,
        metadata_only,
        volume,
        ocr,
    })
}

fn main() {
    if let Err(error) = run() {
        eprintln!("SMOKE FAILED: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let root = std::fs::canonicalize(&args.root).map_err(|error| format!("root: {error}"))?;
    std::fs::create_dir_all(&args.data).map_err(|error| format!("data dir: {error}"))?;

    let platform = Arc::new(platform_win::WindowsPlatform::new());
    println!("known folders:");
    for folder in platform.known_folders() {
        println!("  {} = {}", folder.label, folder.path.display());
    }
    let apps = platform.installed_apps();
    println!(
        "installed apps: {:?}",
        apps.iter().map(|a| &a.id).collect::<Vec<_>>()
    );

    let rules = load_rules(RULES).map_err(|error| error.to_string())?;
    let discovery = discover::discover(platform.as_ref(), &rules);
    println!("\ndiscovered sources: {}", discovery.sources.len());
    for source in discovery.sources.iter().take(12) {
        println!(
            "  [{}] {} -> {}",
            source.confidence.as_str(),
            source.label,
            source.display_path
        );
    }
    let matched = discovery
        .reports
        .iter()
        .filter(|report| matches!(report.status, discover::RuleStatus::Matched))
        .count();
    println!(
        "rule reports: {} matched / {} total",
        matched,
        discovery.reports.len()
    );

    let db = Database::open(args.data.join("index.db")).map_err(|error| error.to_string())?;
    let check = db.self_check().map_err(|error| error.to_string())?;
    println!(
        "\nsqlite {} fts5={} trigram={} wal={}",
        check.sqlite_version, check.fts5, check.trigram, check.wal
    );

    // Register the fixture root as a manual source so the run is deterministic.
    let fixture = if args.volume {
        DiscoveredSource::new("manual.smoke", 1, "整盘冒烟", SourceKind::Volume, &root)
            .verified()
            .with_evidence("smoke harness volume")
            .volume(args.ocr)
    } else {
        DiscoveredSource::new("manual.smoke", 1, "冒烟测试目录", SourceKind::Manual, &root)
            .verified()
            .with_evidence("smoke harness")
    };
    scan::register_sources(&db, &[fixture]).map_err(|error| error.to_string())?;

    let cancel = CancelFlag::new();
    let mut progress = |_snapshot: scan::ScanProgress| {};
    let outcome = scan::run(
        &db,
        platform.as_ref(),
        &ScanRequest::all(ScanTrigger::FirstRun),
        &cancel,
        &mut progress,
    )
    .map_err(|error| error.to_string())?;
    println!(
        "\nscan #{} state={:?} processed={} discovered={} errors={} complete={} queued={} in {} ms",
        outcome.scan_id,
        outcome.state,
        outcome.processed,
        outcome.discovered,
        outcome.error_count,
        outcome.complete,
        outcome.queued_jobs,
        outcome.duration_ms
    );

    let native = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../resources/native");
    let ocr_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../resources/ocr");
    let engine = Engine::new(EngineConfig {
        pdfium_dir: if native.join("pdfium.dll").exists() {
            Some(native)
        } else {
            None
        },
        ocr_models_dir: if ocr_dir.join("det.onnx").exists() {
            Some(ocr_dir)
        } else {
            None
        },
    });
    let status = engine.status();
    println!(
        "engine: pdf_ready={} ocr_ready={} ocr_detail={}",
        status.pdf_ready, status.ocr.ready, status.ocr.detail
    );

    let budget = ExtractBudget::default();
    let mut extracted = 0i64;
    let mut failed = 0i64;
    if !args.metadata_only {
        loop {
            let report = jobs::drain_once(&db, platform.as_ref(), &engine, 25, &budget)
                .map_err(|error| error.to_string())?;
            extracted += report.extracted;
            failed += report.failed;
            if report.processed == 0 {
                break;
            }
        }
        println!("extraction: extracted={extracted} failed={failed}");
    }

    let handler = db.writer().map_err(|error| error.to_string())?;
    let page = search::search(&handler, &SearchRequest::new(args.query.clone()))
        .map_err(|error| error.to_string())?;
    println!(
        "\nquery {:?}: {} hits ({} ms, scanned_rows={}, notices={:?})",
        args.query, page.total_hits, page.took_ms, page.scanned_rows, page.notices
    );
    for hit in page.hits.iter().take(10) {
        println!(
            "  [{}] {} <- {} | kinds={:?} state={}",
            hit.ext, hit.name, hit.display_path, hit.match_kinds, hit.index_state
        );
        if let Some(snippet) = &hit.snippet {
            println!("      {}", snippet.replace('\n', " "));
        }
    }

    if page.hits.is_empty() {
        return Err(format!("no hits for {:?}", args.query));
    }

    if args.open {
        let first = &page.hits[0];
        let (display, _) =
            search::openable_path(&handler, first.path_id).map_err(|error| error.to_string())?;
        platform
            .open_file(std::path::Path::new(&display))
            .map_err(|error| format!("open_file: {error}"))?;
        println!("\nopened: {display}");
    }

    drop(handler);
    let (files, contents, chunks) = {
        let conn = db.writer().map_err(|error| error.to_string())?;
        db::content::counts(&conn).map_err(|error| error.to_string())?
    };
    println!("\nindex: files={files} contents={contents} chunks={chunks}");

    if !args.keep_data {
        drop(db);
        let _ = std::fs::remove_dir_all(&args.data);
    }
    println!("SMOKE OK");
    Ok(())
}
