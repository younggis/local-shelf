//! OCR probe: print detected line boxes and recognized text for one image.
//!
//! Usage: cargo run -p extract-worker --example ocr_probe -- <image> [models_dir]

use std::path::PathBuf;

use extract_worker::ocr::OcrEngine;
use search_core::ingest::ExtractBudget;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let image_path = args.next().ok_or("image path required")?;
    let models = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("resources/ocr"));

    let engine = OcrEngine::new(Some(models));
    let status = engine.status();
    println!(
        "ocr status: ready={} detail={}",
        status.ready, status.detail
    );
    if !status.ready {
        return Err("OCR models are not ready".into());
    }

    let image = image::open(&image_path)?.to_rgb8();
    println!("image: {}x{}", image.width(), image.height());
    let lines = engine.recognize_image(&image, &ExtractBudget::default())?;
    for line in &lines {
        let (x, y, w, h) = line.box_norm;
        println!(
            "box=({:.3},{:.3},{:.3},{:.3}) conf={:.3} text={}",
            x, y, w, h, line.confidence, line.text
        );
    }
    Ok(())
}
