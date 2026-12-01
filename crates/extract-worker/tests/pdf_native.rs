//! Native PDFium verification: the bundled DLL is loaded from an explicit
//! application-private directory and extracts real page text.

use std::path::PathBuf;
use std::sync::OnceLock;

use extract_worker::engine::EngineConfig;
use extract_worker::pdf::PdfEngine;
use search_core::ingest::{ExtractBudget, ExtractStatus, Extractor};

fn native_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("resources")
        .join("native")
}

fn engine() -> &'static PdfEngine {
    static ENGINE: OnceLock<PdfEngine> = OnceLock::new();
    ENGINE.get_or_init(|| PdfEngine::new(Some(native_dir())))
}

/// Build a minimal but structurally valid single-page PDF with Helvetica text.
fn build_pdf(text_lines: &[&str]) -> Vec<u8> {
    let mut content = String::from("BT /F1 18 Tf 72 760 Td\n");
    for (index, line) in text_lines.iter().enumerate() {
        if index > 0 {
            content.push_str("0 -28 Td\n");
        }
        let escaped = line
            .replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)");
        content.push_str(&format!("({escaped}) Tj\n"));
    }
    content.push_str("ET\n");

    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}endstream", content.len(), content),
    ];

    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{}\nendobj\n", index + 1, object));
    }
    let xref = out.len();
    out.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF",
        objects.len() + 1
    ));
    out.into_bytes()
}

#[test]
fn bundled_pdfium_loads_and_extracts_page_text() {
    let engine = engine();
    assert!(
        engine.ready(),
        "pdfium must load from {}: {}",
        native_dir().display(),
        engine.status_detail()
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("quotation.pdf");
    std::fs::write(
        &path,
        build_pdf(&["Quotation Report", "Order 12,000 CNY", "Prepared for ACME"]),
    )
    .expect("write pdf");

    let outcome = engine.extract(&path, &ExtractBudget::default());
    assert_eq!(
        outcome.status,
        ExtractStatus::Ok,
        "detail: {:?}",
        outcome.detail
    );
    assert_eq!(outcome.format, "pdf");
    let text: String = outcome
        .chunks
        .iter()
        .map(|chunk| chunk.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("Quotation"), "text: {text}");
    assert!(text.contains("12,000"), "text: {text}");
    assert_eq!(outcome.chunks[0].locator["page"], 1);
}

#[test]
fn scanned_page_without_text_layer_is_flagged_for_ocr() {
    let engine = engine();
    if !engine.ready() {
        eprintln!("skipping: pdfium unavailable");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("scan.pdf");
    // Empty content stream: a page that exists but has no text layer.
    std::fs::write(&path, build_pdf(&[])).expect("write pdf");
    let outcome = engine.extract(&path, &ExtractBudget::default());
    assert_eq!(outcome.status, ExtractStatus::Partial);
    assert_eq!(outcome.error_code.as_deref(), Some("needs_ocr"));
}

#[test]
fn corrupt_pdf_is_a_typed_failure() {
    let engine = engine();
    if !engine.ready() {
        eprintln!("skipping: pdfium unavailable");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("broken.pdf");
    std::fs::write(&path, b"%PDF-1.4 this is not a real pdf").expect("write");
    let outcome = engine.extract(&path, &ExtractBudget::default());
    assert_eq!(outcome.status, ExtractStatus::Failed);
    assert_eq!(outcome.error_code.as_deref(), Some("corrupt"));
}

/// The engine reports readiness from the configured directory, and PDFium is
/// injected rather than resolved through the working directory.
#[test]
fn engine_reports_pdf_readiness() {
    let engine = extract_worker::Engine::new(EngineConfig {
        pdfium_dir: Some(native_dir()),
        ocr_models_dir: None,
    });
    assert!(engine.pdf_ready());
}

#[test]
fn unconfigured_engine_is_not_ready() {
    let engine = extract_worker::Engine::new(EngineConfig::default());
    assert!(!engine.pdf_ready());
}
