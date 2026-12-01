//! PDFium failure isolation.
//!
//! This lives in its own test binary because PDFium is a process-wide
//! singleton: a process that already loaded it cannot also prove the
//! "library missing" path.

use std::path::PathBuf;

use extract_worker::pdf::PdfEngine;
use search_core::ingest::{ExtractBudget, ExtractStatus};

#[test]
fn missing_library_reports_unavailable_instead_of_panicking() {
    let dir = tempfile::tempdir().expect("tempdir");
    let engine = PdfEngine::new(Some(dir.path().to_path_buf()));
    assert!(!engine.ready(), "an empty directory has no pdfium.dll");

    let path = dir.path().join("x.pdf");
    std::fs::write(&path, b"%PDF-1.4\n%%EOF").expect("write");
    let outcome = engine.extract(&path, &ExtractBudget::default());
    assert_eq!(outcome.status, ExtractStatus::Failed);
    assert_eq!(outcome.error_code.as_deref(), Some("pdf_unavailable"));
    assert!(!engine.status_detail().is_empty());
}

#[test]
fn no_directory_configured_is_unavailable() {
    let engine = PdfEngine::new(None);
    assert!(!engine.ready());
    let outcome = engine.extract(&PathBuf::from("missing.pdf"), &ExtractBudget::default());
    assert_eq!(outcome.error_code.as_deref(), Some("pdf_unavailable"));
}
