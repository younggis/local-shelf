//! Real OCR verification with the bundled PP-OCRv4 models.
//!
//! These tests need the model pack (`scripts/fetch-ocr.ps1`) and the generated
//! fixtures (`scripts/make-fixtures.py`). When either is missing they skip with a
//! clear message instead of failing, so `cargo test` stays useful on a machine
//! without the large model files.

use std::path::PathBuf;

use extract_worker::engine::EngineConfig;
use extract_worker::ocr::OcrEngine;
use extract_worker::Engine;
use search_core::ingest::{ExtractBudget, ExtractStatus, Extractor};

fn repo_path(parts: &[&str]) -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("../..");
    for part in parts {
        path.push(part);
    }
    path
}

fn models_dir() -> PathBuf {
    repo_path(&["resources", "ocr"])
}

fn fixtures_dir() -> PathBuf {
    repo_path(&["tests", "fixtures", "generated", "home"])
}

#[test]
fn ocr_reads_chinese_screenshot() {
    let engine = OcrEngine::new(Some(models_dir()));
    if !engine.ready() {
        eprintln!("skipping: OCR models missing ({})", engine.status().detail);
        return;
    }
    let image = fixtures_dir()
        .join("Pictures")
        .join("QQ")
        .join("报价单截图.png");
    if !image.exists() {
        eprintln!("skipping: fixture missing; run scripts/make-fixtures.py");
        return;
    }

    let outcome = engine.recognize(&image, &ExtractBudget::default());
    assert_eq!(
        outcome.status,
        ExtractStatus::Ok,
        "detail: {:?}",
        outcome.detail
    );
    let text: String = outcome
        .chunks
        .iter()
        .map(|chunk| chunk.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    eprintln!("OCR text:\n{text}");
    assert!(text.contains("报价单"), "expected 报价单 in: {text}");
    assert!(text.contains("000"), "expected the total amount in: {text}");
    assert!(
        outcome.chunks.iter().all(|chunk| chunk.kind == "ocr"),
        "image text must be tagged as OCR"
    );
    let boxes = outcome.chunks[0].locator["boxes"]
        .as_array()
        .expect("box locators");
    assert!(!boxes.is_empty());
}

#[test]
fn scanned_pdf_is_ocrd_page_by_page() {
    let engine = Engine::new(EngineConfig {
        pdfium_dir: Some(repo_path(&["resources", "native"])),
        ocr_models_dir: Some(models_dir()),
    });
    if !engine.pdf_ready() {
        eprintln!("skipping: pdfium missing");
        return;
    }
    if !engine.ocr_ready() {
        eprintln!("skipping: OCR models missing");
        return;
    }
    let pdf = fixtures_dir().join("Downloads").join("飞书报价单.pdf");
    if !pdf.exists() {
        eprintln!("skipping: fixture missing; run scripts/make-fixtures.py");
        return;
    }

    let outcome = engine.extract(&pdf, "pdf", &ExtractBudget::default());
    let text: String = outcome
        .chunks
        .iter()
        .map(|chunk| chunk.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    eprintln!("PDF detail: {:?}\n{text}", outcome.detail);
    assert!(
        matches!(outcome.status, ExtractStatus::Ok | ExtractStatus::Partial),
        "status {:?} detail {:?}",
        outcome.status,
        outcome.detail
    );
    assert!(
        text.contains("报价单"),
        "expected OCR text from the page: {text}"
    );
    assert!(
        outcome.chunks.iter().any(|chunk| chunk.kind == "ocr"),
        "scanned page must produce OCR chunks"
    );
    let page = outcome
        .chunks
        .iter()
        .find(|chunk| chunk.kind == "ocr")
        .and_then(|chunk| chunk.locator.get("page"))
        .and_then(|value| value.as_i64());
    assert_eq!(page, Some(1), "OCR chunk must point back to page 1");
}

#[test]
fn tiny_images_are_skipped_without_running_ocr() {
    let engine = OcrEngine::new(Some(models_dir()));
    if !engine.ready() {
        eprintln!("skipping: OCR models missing");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("avatar.png");
    let image = image::RgbImage::from_pixel(32, 32, image::Rgb([200, 30, 30]));
    image.save(&path).expect("save png");

    let started = std::time::Instant::now();
    let outcome = engine.recognize(&path, &ExtractBudget::default());
    assert_eq!(outcome.status, ExtractStatus::Ok);
    assert!(outcome.chunks.is_empty());
    assert!(
        outcome.detail.as_deref().unwrap_or("").contains("跳过"),
        "detail: {:?}",
        outcome.detail
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "dimension check must not decode or run the model"
    );
}

#[test]
fn image_without_models_is_reported_not_silently_dropped() {
    let engine = OcrEngine::new(None);
    let image = fixtures_dir()
        .join("Pictures")
        .join("QQ")
        .join("报价单截图.png");
    if !image.exists() {
        eprintln!("skipping: fixture missing");
        return;
    }
    let outcome = engine.recognize(&image, &ExtractBudget::default());
    assert_eq!(outcome.status, ExtractStatus::Unsupported);
    assert_eq!(outcome.error_code.as_deref(), Some("ocr_unavailable"));
}
