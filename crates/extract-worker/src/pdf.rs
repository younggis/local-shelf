//! PDF text extraction and page rendering through the bundled PDFium library.
//!
//! PDFium must be initialized exactly once per process, so the binding is a
//! process-wide singleton serialized behind a mutex. The library is loaded from
//! an explicit application-private directory (never the working directory) and
//! the page count is bounded by the extraction budget. Pages without a text layer
//! are reported so the engine can render and OCR them.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use pdfium_render::prelude::*;
use search_core::db::content::ChunkInput;
use search_core::ingest::{ExtractBudget, ExtractOutcome, ExtractStatus};

use crate::chunk::{chunk_units, MAX_CHUNK_CHARS};

struct Binding {
    library: Mutex<Pdfium>,
    path: PathBuf,
}

// SAFETY: PDFium bindings are function pointers into one process-wide loaded
// library. Access is serialized by `library`, so two threads never enter PDFium
// concurrently.
unsafe impl Send for Binding {}
unsafe impl Sync for Binding {}

type Bound = std::result::Result<Binding, String>;

static BINDING: OnceLock<Bound> = OnceLock::new();

fn binding_for(dir: &Path) -> Option<&'static Binding> {
    BINDING
        .get_or_init(|| {
            let candidate = Pdfium::pdfium_platform_library_name_at_path(dir);
            match Pdfium::bind_to_library(&candidate) {
                Ok(bindings) => Ok(Binding {
                    library: Mutex::new(Pdfium::new(bindings)),
                    path: candidate,
                }),
                Err(error) => Err(format!("{}: {error}", candidate.display())),
            }
        })
        .as_ref()
        .ok()
}

/// Result of reading the text layer of a PDF.
#[derive(Debug, Clone, Default)]
pub struct PdfTextScan {
    pub page_count: usize,
    pub pages: Vec<(usize, String)>,
    pub empty_pages: Vec<usize>,
    pub truncated: bool,
}

pub struct PdfEngine {
    requested_dir: Option<PathBuf>,
}

impl PdfEngine {
    /// Configure PDFium binding from `library_dir` (folder containing `pdfium.dll`).
    ///
    /// The library is loaded lazily on first use. Because PDFium is process-wide,
    /// the first successfully configured directory wins for the whole process.
    pub fn new(library_dir: Option<PathBuf>) -> Self {
        Self {
            requested_dir: library_dir,
        }
    }

    pub fn ready(&self) -> bool {
        match &self.requested_dir {
            Some(dir) => binding_for(dir).is_some(),
            None => false,
        }
    }

    pub fn status_detail(&self) -> String {
        let Some(dir) = &self.requested_dir else {
            return "not configured".to_string();
        };
        match BINDING.get() {
            Some(Ok(binding)) => format!("loaded {}", binding.path.display()),
            Some(Err(error)) => error.clone(),
            None => {
                if binding_for(dir).is_some() {
                    format!("loaded {}", dir.display())
                } else {
                    "load failed".to_string()
                }
            }
        }
    }

    fn unavailable(&self) -> ExtractOutcome {
        let detail = match &self.requested_dir {
            None => "pdfium not configured".to_string(),
            Some(_) => match BINDING.get() {
                Some(Err(error)) => error.clone(),
                _ => "pdfium not loaded".to_string(),
            },
        };
        ExtractOutcome::failed("pdf", "pdf_unavailable", detail)
    }

    /// Read the text layer, keeping page numbers for locators.
    pub fn scan_text(
        &self,
        path: &Path,
        budget: &ExtractBudget,
    ) -> std::result::Result<PdfTextScan, Box<ExtractOutcome>> {
        let Some(dir) = &self.requested_dir else {
            return Err(Box::new(self.unavailable()));
        };
        let Some(binding) = binding_for(dir) else {
            return Err(Box::new(self.unavailable()));
        };
        let guard = match binding.library.lock() {
            Ok(guard) => guard,
            Err(_) => {
                return Err(Box::new(ExtractOutcome::failed(
                    "pdf",
                    "pdf_engine_poisoned",
                    "pdfium lock",
                )))
            }
        };
        let document = match guard.load_pdf_from_file(path, None) {
            Ok(document) => document,
            Err(error) => {
                let text = error.to_string();
                if text.to_lowercase().contains("password") {
                    return Err(Box::new(ExtractOutcome::unsupported(
                        "pdf",
                        "PDF 已加密，仅索引文件名",
                    )));
                }
                return Err(Box::new(ExtractOutcome::failed("pdf", "corrupt", text)));
            }
        };

        let page_count = document.pages().len() as usize;
        let limit = page_count.min(budget.pdf_page_limit);
        let mut scan = PdfTextScan {
            page_count,
            truncated: page_count > limit,
            ..Default::default()
        };

        for index in 0..limit {
            let Ok(page) = document.pages().get(index as u16) else {
                continue;
            };
            let text = page.text().map(|value| value.all()).unwrap_or_default();
            let trimmed = text.trim();
            if trimmed.chars().count() < 8 {
                scan.empty_pages.push(index + 1);
                continue;
            }
            scan.pages.push((index + 1, trimmed.to_string()));
        }
        Ok(scan)
    }

    /// Render one page to an RGB image for OCR.
    pub fn render_page(
        &self,
        path: &Path,
        page_number: usize,
        target_width: u32,
    ) -> Option<image::RgbImage> {
        let dir = self.requested_dir.as_ref()?;
        let binding = binding_for(dir)?;
        let guard = binding.library.lock().ok()?;
        let document = guard.load_pdf_from_file(path, None).ok()?;
        if page_number == 0 {
            return None;
        }
        let page = document.pages().get((page_number - 1) as u16).ok()?;
        let config = PdfRenderConfig::new().set_target_width(target_width as i32);
        let bitmap = page.render_with_config(&config).ok()?;
        Some(bitmap.as_image().to_rgb8())
    }

    /// Text-only extraction (no OCR); kept for direct tests and diagnostics.
    pub fn extract(&self, path: &Path, budget: &ExtractBudget) -> ExtractOutcome {
        match self.scan_text(path, budget) {
            Ok(scan) => {
                let units: Vec<(String, serde_json::Value)> = scan
                    .pages
                    .iter()
                    .map(|(page, text)| (text.clone(), serde_json::json!({ "page": page })))
                    .collect();
                let chunks: Vec<ChunkInput> =
                    chunk_units(units, "text", Some("zh"), MAX_CHUNK_CHARS);
                let mut outcome = if scan.truncated || !scan.empty_pages.is_empty() {
                    ExtractOutcome {
                        status: ExtractStatus::Partial,
                        chunks,
                        format: "pdf".into(),
                        error_code: Some(if scan.truncated {
                            "page_limit".into()
                        } else {
                            "needs_ocr".into()
                        }),
                        detail: Some(format!(
                            "pages={}, indexed={}, pages_without_text={}",
                            scan.page_count,
                            scan.page_count.min(budget.pdf_page_limit),
                            scan.empty_pages.len()
                        )),
                        extractor_version: search_core::ingest::EXTRACTOR_VERSION.to_string(),
                    }
                } else {
                    ExtractOutcome::ok("pdf", chunks)
                };
                if outcome.detail.is_none() {
                    outcome.detail = Some(format!("pages={}", scan.page_count));
                }
                outcome
            }
            Err(outcome) => *outcome,
        }
    }
}

impl Default for PdfEngine {
    fn default() -> Self {
        Self::new(None)
    }
}
