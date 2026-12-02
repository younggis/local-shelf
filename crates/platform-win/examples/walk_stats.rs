//! Count document and image files under a root with the production walker.
//!
//! ```text
//! cargo run -p platform-win --example walk_stats -- --root C:\ --seconds 240
//! ```
//!
//! Used to size a whole-drive source: how many candidate doc/image files exist,
//! how long enumeration takes, and which extensions dominate.

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use platform_win::WindowsPlatform;
use search_core::formats::{DOCUMENT_EXTS, IMAGE_EXTS};
use search_core::platform::{CancelFlag, Platform, WalkControl};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut root = None;
    let mut seconds = 240u64;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => root = args.next(),
            "--seconds" => seconds = args.next().and_then(|v| v.parse().ok()).unwrap_or(240),
            other => return Err(format!("unknown argument: {other}").into()),
        }
    }
    let root = root.ok_or("--root is required")?;

    let platform = WindowsPlatform::new();
    let cancel = CancelFlag::new();
    let started = Instant::now();
    let budget = std::time::Duration::from_secs(seconds);

    let mut total = 0u64;
    let mut docs = 0u64;
    let mut images = 0u64;
    let mut by_ext: HashMap<String, u64> = HashMap::new();
    let mut sample: Vec<String> = Vec::new();

    let summary = platform.walk_root(Path::new(&root), &cancel, &mut |meta| {
        total += 1;
        if total % 2048 == 0 && started.elapsed() > budget {
            cancel.cancel();
            return Ok(WalkControl::Stop);
        }
        let ext = meta.ext();
        if DOCUMENT_EXTS.contains(&ext.as_str()) {
            docs += 1;
            *by_ext.entry(ext).or_default() += 1;
            if sample.len() < 5 {
                sample.push(meta.display_path.clone());
            }
        } else if IMAGE_EXTS.contains(&ext.as_str()) {
            images += 1;
            *by_ext.entry(ext).or_default() += 1;
        }
        Ok(WalkControl::Continue)
    });

    let elapsed = started.elapsed().as_secs_f64();
    println!(
        "root={root} walked_files={total} dirs={} errors={} cancelled={} complete={}",
        summary.dirs,
        summary.errors.len(),
        summary.cancelled,
        summary.complete
    );
    println!(
        "documents={docs} images={images} doc_image_total={} elapsed={elapsed:.1}s rate={:.0}/s",
        docs + images,
        total as f64 / elapsed.max(0.001)
    );
    let mut top: Vec<(String, u64)> = by_ext.into_iter().collect();
    top.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let top: Vec<String> = top
        .into_iter()
        .take(12)
        .map(|(ext, count)| format!("{ext}:{count}"))
        .collect();
    println!("top_ext={}", top.join(" "));
    for path in sample {
        println!("sample={path}");
    }
    Ok(())
}
