//! Standalone extraction worker (sidecar).
//!
//! Usage: `extract-worker.exe [pdfium_dir] [ocr_models_dir]`
//! Reads NDJSON requests from stdin and writes NDJSON responses to stdout.
//! Logs go to stderr so the protocol stream stays clean.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use extract_worker::engine::EngineConfig;
use extract_worker::protocol::{BudgetRequest, WorkerRequest, WorkerResponse};
use extract_worker::Engine;
use search_core::ingest::ExtractBudget;

fn budget_from(request: &Option<BudgetRequest>) -> ExtractBudget {
    let mut budget = ExtractBudget::default();
    if let Some(request) = request {
        if let Some(max_bytes) = request.max_bytes {
            budget.max_bytes = max_bytes;
        }
        if let Some(max_chunks) = request.max_chunks {
            budget.max_chunks = max_chunks;
        }
        if let Some(deadline) = request.deadline_secs {
            budget.deadline = std::time::Duration::from_secs(deadline);
        }
    }
    budget
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "extract_worker=info".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let mut args = std::env::args().skip(1);
    let pdfium_dir = args.next().map(PathBuf::from).or_else(|| {
        std::env::var("LOCAL_SEARCH_PDFIUM_DIR")
            .ok()
            .map(PathBuf::from)
    });
    let ocr_dir = args.next().map(PathBuf::from).or_else(|| {
        std::env::var("LOCAL_SEARCH_OCR_DIR")
            .ok()
            .map(PathBuf::from)
    });

    let engine = Engine::new(EngineConfig {
        pdfium_dir,
        ocr_models_dir: ocr_dir,
    });
    let status = engine.status();
    tracing::info!(
        pdf_ready = status.pdf_ready,
        ocr_ready = status.ocr.ready,
        "extraction worker started"
    );

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let request: WorkerRequest = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(error) => {
                let response = WorkerResponse::error(0, "bad_request", error.to_string());
                let _ = writeln!(
                    stdout,
                    "{}",
                    serde_json::to_string(&response).unwrap_or_default()
                );
                let _ = stdout.flush();
                continue;
            }
        };

        let response = match request.method.as_str() {
            "ping" => {
                let mut response = WorkerResponse::ok(request.id);
                response.status = Some(engine.status());
                response
            }
            "extract" => {
                let Some(path) = request.path.clone() else {
                    let response =
                        WorkerResponse::error(request.id, "invalid_request", "path required");
                    let _ = writeln!(
                        stdout,
                        "{}",
                        serde_json::to_string(&response).unwrap_or_default()
                    );
                    let _ = stdout.flush();
                    continue;
                };
                let ext = request.ext.clone().unwrap_or_default();
                let budget = budget_from(&request.budget);
                let outcome = <Engine as search_core::ingest::Extractor>::extract(
                    &engine,
                    std::path::Path::new(&path),
                    &ext,
                    &budget,
                );
                let mut response = WorkerResponse::ok(request.id);
                response.result = Some(outcome);
                response
            }
            other => WorkerResponse::error(request.id, "unknown_method", other),
        };

        match serde_json::to_string(&response) {
            Ok(json) => {
                let _ = writeln!(stdout, "{json}");
                let _ = stdout.flush();
            }
            Err(error) => {
                let fallback =
                    WorkerResponse::error(request.id, "serialize_failed", error.to_string());
                let _ = writeln!(
                    stdout,
                    "{}",
                    serde_json::to_string(&fallback).unwrap_or_default()
                );
                let _ = stdout.flush();
            }
        }
    }
}
