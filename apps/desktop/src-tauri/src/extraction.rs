//! Extraction service: the packaged build talks to one long-lived
//! `extract-worker` sidecar process; development and tests fall back to the
//! in-process engine.
//!
//! A worker crash can therefore never take the desktop application down. Every
//! request has a hard timeout enforced by the parent: the worker is killed and
//! re-spawned, and the file is retried in-process so a single bad file cannot
//! stall the queue.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use extract_worker::engine::EngineConfig;
use extract_worker::Engine;
use search_core::ingest::{ExtractBudget, ExtractOutcome, Extractor};

use crate::paths::AppPaths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractionMode {
    Sidecar,
    InProcess,
}

/// One long-lived worker process with a reader thread for response lines.
struct WorkerSession {
    child: Child,
    stdin: ChildStdin,
    responses: mpsc::Receiver<String>,
    next_id: u64,
}

impl WorkerSession {
    fn spawn(exe: &Path, pdfium: &Option<PathBuf>, ocr: &Option<PathBuf>) -> Option<Self> {
        let mut command = Command::new(exe);
        command.arg(pdfium.as_deref().unwrap_or(Path::new("")));
        if let Some(dir) = ocr {
            command.arg(dir);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdout = child.stdout.take()?;
        let (tx, responses) = mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take()?;
        Some(Self {
            child,
            stdin,
            responses,
            next_id: 1,
        })
    }

    fn request(
        &mut self,
        path: &Path,
        ext: &str,
        budget: &ExtractBudget,
        timeout: Duration,
    ) -> Option<ExtractOutcome> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = serde_json::json!({
            "id": id,
            "method": "extract",
            "path": path.to_string_lossy(),
            "ext": ext,
            "budget": {
                "maxBytes": budget.max_bytes,
                "maxChunks": budget.max_chunks,
                "deadlineSecs": budget.deadline.as_secs(),
            },
        });
        writeln!(self.stdin, "{payload}").ok()?;
        self.stdin.flush().ok()?;
        let line = self.responses.recv_timeout(timeout).ok()?;
        let value: serde_json::Value = serde_json::from_str(&line).ok()?;
        if value["ok"].as_bool() != Some(true) || value["id"].as_u64() != Some(id) {
            return None;
        }
        serde_json::from_value(value["result"].clone()).ok()
    }
}

impl Drop for WorkerSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct ExtractionService {
    mode: ExtractionMode,
    engine: Engine,
    worker: Option<PathBuf>,
    pdfium_dir: Option<PathBuf>,
    ocr_dir: Option<PathBuf>,
    /// Idle worker processes, one per extraction lane. A lane checks one out for
    /// the duration of a request and returns it, so OCR and parsing run in
    /// parallel without sharing a pipe.
    idle: Mutex<Vec<WorkerSession>>,
    timeout: Duration,
}

impl ExtractionService {
    pub fn new(paths: &AppPaths) -> Self {
        let engine = Engine::new(EngineConfig {
            pdfium_dir: paths.pdfium_dir(),
            ocr_models_dir: paths.ocr_dir.clone(),
        });
        let worker = paths.worker_exe.clone();
        let mode = if worker.is_some() {
            ExtractionMode::Sidecar
        } else {
            ExtractionMode::InProcess
        };
        Self {
            mode,
            engine,
            worker,
            pdfium_dir: paths.pdfium_dir(),
            ocr_dir: paths.ocr_dir.clone(),
            idle: Mutex::new(Vec::new()),
            timeout: Duration::from_secs(150),
        }
    }

    pub fn mode(&self) -> ExtractionMode {
        self.mode
    }

    /// Availability of the native components, for the status page.
    pub fn status_snapshot(&self) -> extract_worker::EngineStatus {
        self.engine.status()
    }

    fn spawn_session(&self) -> Option<WorkerSession> {
        let exe = self.worker.as_ref()?;
        WorkerSession::spawn(exe, &self.pdfium_dir, &self.ocr_dir)
    }

    fn request_worker(
        &self,
        path: &Path,
        ext: &str,
        budget: &ExtractBudget,
    ) -> Option<ExtractOutcome> {
        let pooled = self.idle.lock().ok().and_then(|mut idle| idle.pop());
        let mut session = pooled.or_else(|| self.spawn_session())?;
        if let Some(outcome) = session.request(path, ext, budget, self.timeout) {
            if let Ok(mut idle) = self.idle.lock() {
                if idle.len() < 4 {
                    idle.push(session);
                }
            }
            return Some(outcome);
        }
        // The worker died or timed out; dropping the session kills the process.
        tracing::warn!(path = %path.display(), "extraction worker failed; restarting");
        let mut fresh = self.spawn_session()?;
        let outcome = fresh.request(path, ext, budget, self.timeout);
        if outcome.is_some() {
            if let Ok(mut idle) = self.idle.lock() {
                if idle.len() < 4 {
                    idle.push(fresh);
                }
            }
        }
        outcome
    }
}

impl Extractor for ExtractionService {
    fn extract(&self, path: &Path, ext: &str, budget: &ExtractBudget) -> ExtractOutcome {
        if self.mode == ExtractionMode::Sidecar {
            if let Some(outcome) = self.request_worker(path, ext, budget) {
                return outcome;
            }
            tracing::warn!(
                path = %path.display(),
                "sidecar extraction unavailable; using the in-process engine"
            );
        }
        self.engine.extract(path, ext, budget)
    }

    fn ocr_ready(&self) -> bool {
        self.engine.ocr_ready()
    }

    fn pdf_ready(&self) -> bool {
        self.engine.pdf_ready()
    }
}
