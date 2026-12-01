//! Offline Chinese OCR: PP-OCRv4 detection + recognition through ONNX Runtime.
//!
//! Pipeline: image → DB text-detection probability map → connected components →
//! box expansion → per-box CTC recognition → reading-order lines. Everything runs
//! on the local CPU with models loaded from an explicit directory; nothing is
//! sent over the network.
//!
//! The models are optional: without the model pack images are indexed by file
//! name only and the status page reports why.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use image::{imageops::FilterType, RgbImage};
use ndarray::Array4;
use ort::session::Session;
use ort::value::Tensor;

use search_core::db::content::ChunkInput;
use search_core::ingest::{ExtractBudget, ExtractOutcome, ExtractStatus};

/// Longest side fed to the detection model.
const DET_LIMIT_SIDE: f32 = 960.0;
/// Binarization threshold for the probability map.
const DET_THRESHOLD: f32 = 0.3;
/// Expansion factor that grows DB's shrunken kernels back to glyph size.
const UNCLIP_RATIO: f32 = 1.6;
const REC_HEIGHT: u32 = 48;
const REC_MAX_WIDTH: u32 = 1600;
const MIN_BOX_SIDE: f32 = 5.0;
const MIN_BOX_AREA: u32 = 12;
const CHUNK_CHARS: usize = 800;
/// Images whose short side is below this are treated as icons/avatars.
const MIN_OCR_SIDE: u32 = 48;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrStatus {
    pub ready: bool,
    pub detail: String,
    pub models_dir: Option<String>,
    pub languages: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct OcrLine {
    pub text: String,
    pub confidence: f32,
    /// Normalized box: x, y, width, height in 0..1.
    pub box_norm: (f32, f32, f32, f32),
}

#[derive(Debug, Clone, Copy)]
struct DetBox {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl DetBox {
    fn width(&self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }
    fn height(&self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }
    fn center_y(&self) -> f32 {
        (self.y0 + self.y1) * 0.5
    }
}

#[derive(Default)]
struct State {
    loaded: bool,
    error: Option<String>,
    det: Option<Session>,
    rec: Option<Session>,
    det_output: String,
    rec_output: String,
    keys: Vec<String>,
}

pub struct OcrEngine {
    models_dir: Option<PathBuf>,
    detail: String,
    state: Mutex<State>,
}

/// ONNX Runtime is a process-global environment; create it exactly once.
fn environment() -> Result<&'static ort::environment::Environment, String> {
    static ENV: OnceLock<ort::environment::Environment> = OnceLock::new();
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let built = ort::init()
        .with_name("localsearch-ocr")
        .build()
        .map_err(|error| format!("无法初始化 ONNX Runtime: {error}"))?;
    let _ = ENV.set(built);
    ENV.get()
        .ok_or_else(|| "ONNX Runtime environment unavailable".to_string())
}

impl OcrEngine {
    pub fn new(models_dir: Option<PathBuf>) -> Self {
        let Some(dir) = models_dir else {
            return Self {
                models_dir: None,
                detail: "未配置 OCR 模型目录".to_string(),
                state: Mutex::new(State::default()),
            };
        };
        let required = ["det.onnx", "rec.onnx", "keys.txt"];
        let missing: Vec<&str> = required
            .iter()
            .filter(|name| !dir.join(name).exists())
            .copied()
            .collect();
        let detail = if missing.is_empty() {
            format!("模型目录 {}", dir.display())
        } else {
            format!("缺少模型文件：{}", missing.join(", "))
        };
        Self {
            models_dir: Some(dir),
            detail,
            state: Mutex::new(State::default()),
        }
    }

    pub fn status(&self) -> OcrStatus {
        let files_present = self.models_dir.as_ref().is_some_and(|dir| {
            dir.join("det.onnx").exists()
                && dir.join("rec.onnx").exists()
                && dir.join("keys.txt").exists()
        });
        let runtime_error = self.state.lock().ok().and_then(|state| state.error.clone());
        OcrStatus {
            ready: files_present && runtime_error.is_none(),
            detail: runtime_error.unwrap_or_else(|| self.detail.clone()),
            models_dir: self
                .models_dir
                .as_ref()
                .map(|path| path.display().to_string()),
            languages: if files_present {
                vec!["ch".to_string(), "en".to_string()]
            } else {
                Vec::new()
            },
        }
    }

    pub fn ready(&self) -> bool {
        self.status().ready
    }

    fn ensure_loaded(&self) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "OCR 状态锁不可用".to_string())?;
        if state.loaded {
            return Ok(());
        }
        if let Some(error) = &state.error {
            return Err(error.clone());
        }
        let Some(dir) = &self.models_dir else {
            state.error = Some("未配置 OCR 模型目录".to_string());
            return Err("未配置 OCR 模型目录".to_string());
        };
        let env = match environment() {
            Ok(env) => env,
            Err(error) => {
                state.error = Some(error.clone());
                return Err(error);
            }
        };

        let det = Session::builder(env)
            .map_err(|error| format!("det session builder: {error}"))?
            .with_intra_threads(2)
            .map_err(|error| format!("det threads: {error}"))?
            .commit_from_file(dir.join("det.onnx"))
            .map_err(|error| format!("无法加载 det.onnx: {error}"))?;
        let rec = Session::builder(env)
            .map_err(|error| format!("rec session builder: {error}"))?
            .with_intra_threads(2)
            .map_err(|error| format!("rec threads: {error}"))?
            .commit_from_file(dir.join("rec.onnx"))
            .map_err(|error| format!("无法加载 rec.onnx: {error}"))?;

        let keys_text = std::fs::read_to_string(dir.join("keys.txt"))
            .map_err(|error| format!("无法读取 keys.txt: {error}"))?;
        let keys: Vec<String> = keys_text
            .lines()
            .map(|line| line.trim_end_matches('\r').to_string())
            .filter(|line| !line.is_empty())
            .collect();
        if keys.is_empty() {
            state.error = Some("OCR 字典为空".to_string());
            return Err("OCR 字典为空".to_string());
        }

        state.det_output = det
            .outputs()
            .first()
            .map(|outlet| outlet.name().to_string())
            .unwrap_or_default();
        state.rec_output = rec
            .outputs()
            .first()
            .map(|outlet| outlet.name().to_string())
            .unwrap_or_default();
        state.det = Some(det);
        state.rec = Some(rec);
        state.keys = keys;
        state.loaded = true;
        Ok(())
    }

    /// Detect and recognize all text in an RGB image.
    pub fn recognize_image(
        &self,
        image: &RgbImage,
        budget: &ExtractBudget,
    ) -> Result<Vec<OcrLine>, String> {
        self.ensure_loaded()?;
        let pixels = image.width() as u64 * image.height() as u64;
        if pixels > budget.max_image_pixels {
            return Err(format!(
                "image too large: {pixels} pixels exceeds {}",
                budget.max_image_pixels
            ));
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| "OCR 状态锁不可用".to_string())?;
        let boxes = detect(&mut state, image)?;
        if boxes.is_empty() {
            return Ok(Vec::new());
        }

        let width = image.width().max(1) as f32;
        let height = image.height().max(1) as f32;
        let mut lines: Vec<OcrLine> = Vec::new();
        for rect in boxes {
            if let Ok((text, confidence)) = recognize_box(&mut state, image, &rect) {
                let text = text.trim().to_string();
                if text.is_empty() {
                    continue;
                }
                lines.push(OcrLine {
                    text,
                    confidence,
                    box_norm: (
                        rect.x0 / width,
                        rect.y0 / height,
                        rect.width() / width,
                        rect.height() / height,
                    ),
                });
            }
        }
        Ok(order_lines(lines))
    }

    /// Recognize a file on disk (PNG/JPEG/WebP/BMP/TIFF/GIF first frame).
    pub fn recognize(&self, path: &Path, budget: &ExtractBudget) -> ExtractOutcome {
        if !self.status().ready {
            let mut outcome = ExtractOutcome::unsupported(
                "image",
                format!("OCR 不可用：{}", self.status().detail),
            );
            outcome.error_code = Some("ocr_unavailable".into());
            return outcome;
        }
        // Header-only dimension check: avatars, icons and tiny thumbnails are
        // noise for OCR and would otherwise dominate a full-disk first index.
        match image::image_dimensions(path) {
            Ok((width, height)) if width.min(height) < MIN_OCR_SIDE => {
                let mut outcome = ExtractOutcome::ok("image", Vec::new());
                outcome.detail = Some(format!(
                    "图片过小（{width}x{height}），跳过 OCR，仅索引文件名"
                ));
                return outcome;
            }
            Ok(_) => {}
            Err(error) => {
                return ExtractOutcome::failed("image", "corrupt_image", error.to_string());
            }
        }
        let image = match image::open(path) {
            Ok(image) => image.to_rgb8(),
            Err(error) => {
                return ExtractOutcome::failed("image", "corrupt_image", error.to_string());
            }
        };
        match self.recognize_image(&image, budget) {
            Ok(lines) if lines.is_empty() => {
                let mut outcome = ExtractOutcome::ok("image", Vec::new());
                outcome.detail = Some("OCR 未检测到文字".into());
                outcome
            }
            Ok(lines) => {
                let chunks = lines_to_chunks(&lines);
                let mut outcome = ExtractOutcome::ok("image", chunks);
                outcome.detail = Some(format!("ocr_lines={}", lines.len()));
                outcome
            }
            Err(error) if error.starts_with("image too large") => {
                let mut outcome = ExtractOutcome::failed("image", "image_too_large", error);
                outcome.status = ExtractStatus::Partial;
                outcome
            }
            Err(error) => ExtractOutcome::failed("image", "ocr_failed", error),
        }
    }
}

impl Default for OcrEngine {
    fn default() -> Self {
        Self::new(None)
    }
}

/// Group OCR lines into searchable chunks with box locators.
pub fn lines_to_chunks(lines: &[OcrLine]) -> Vec<ChunkInput> {
    let mut chunks = Vec::new();
    let mut buffer = String::new();
    let mut start_line = 0usize;
    let mut boxes: Vec<Vec<f32>> = Vec::new();

    fn flush(
        buffer: &mut String,
        start_line: usize,
        end_line: usize,
        boxes: &mut Vec<Vec<f32>>,
        chunks: &mut Vec<ChunkInput>,
    ) {
        if buffer.trim().is_empty() {
            buffer.clear();
            boxes.clear();
            return;
        }
        chunks.push(ChunkInput {
            text: buffer.trim().to_string(),
            locator: serde_json::json!({
                "kind": "ocr",
                "lines": [start_line + 1, end_line + 1],
                "boxes": boxes.clone(),
            }),
            kind: "ocr".to_string(),
            lang: Some("zh".to_string()),
        });
        buffer.clear();
        boxes.clear();
    }

    for (index, line) in lines.iter().enumerate() {
        if !buffer.is_empty() {
            buffer.push('\n');
        }
        buffer.push_str(&line.text);
        boxes.push(vec![
            line.box_norm.0,
            line.box_norm.1,
            line.box_norm.2,
            line.box_norm.3,
        ]);
        if buffer.chars().count() >= CHUNK_CHARS {
            flush(&mut buffer, start_line, index, &mut boxes, &mut chunks);
            start_line = index + 1;
        }
    }
    if !buffer.trim().is_empty() {
        flush(
            &mut buffer,
            start_line,
            lines.len().saturating_sub(1),
            &mut boxes,
            &mut chunks,
        );
    }
    chunks
}

/// Order boxes into reading order: cluster by row, then left to right.
pub fn order_lines(lines: Vec<OcrLine>) -> Vec<OcrLine> {
    if lines.is_empty() {
        return lines;
    }
    let mut sorted = lines;
    sorted.sort_by(|left, right| {
        left.box_norm
            .1
            .total_cmp(&right.box_norm.1)
            .then_with(|| left.box_norm.0.total_cmp(&right.box_norm.0))
    });

    let mut heights: Vec<f32> = sorted.iter().map(|line| line.box_norm.3).collect();
    heights.sort_by(|a, b| a.total_cmp(b));
    let mut median = heights[heights.len() / 2];
    if median <= 0.0 {
        median = 0.02;
    }

    let mut rows: Vec<(f32, Vec<OcrLine>)> = Vec::new();
    for line in sorted {
        let center = line.box_norm.1 + line.box_norm.3 * 0.5;
        match rows.last_mut() {
            Some((row_center, row)) if (center - *row_center).abs() <= median * 0.7 => {
                row.push(line);
            }
            _ => rows.push((center, vec![line])),
        }
    }

    let mut out = Vec::new();
    for (_, mut row) in rows {
        row.sort_by(|left, right| left.box_norm.0.total_cmp(&right.box_norm.0));
        out.extend(row);
    }
    out
}

fn detect(state: &mut State, image: &RgbImage) -> Result<Vec<DetBox>, String> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Ok(Vec::new());
    }
    let max_side = width.max(height) as f32;
    let ratio = if max_side > DET_LIMIT_SIDE {
        DET_LIMIT_SIDE / max_side
    } else {
        1.0
    };
    let resized_w = ((((width as f32 * ratio) / 32.0).round() as u32).max(1)) * 32;
    let resized_h = ((((height as f32 * ratio) / 32.0).round() as u32).max(1)) * 32;
    let resized = image::imageops::resize(image, resized_w, resized_h, FilterType::Triangle);

    let mut input = Array4::<f32>::zeros((1, 3, resized_h as usize, resized_w as usize));
    for (x, y, pixel) in resized.enumerate_pixels() {
        let [r, g, b] = pixel.0;
        input[[0, 0, y as usize, x as usize]] = (r as f32 / 255.0 - 0.485) / 0.229;
        input[[0, 1, y as usize, x as usize]] = (g as f32 / 255.0 - 0.456) / 0.224;
        input[[0, 2, y as usize, x as usize]] = (b as f32 / 255.0 - 0.406) / 0.225;
    }

    let tensor = Tensor::from_array(input).map_err(|error| format!("det tensor: {error}"))?;
    let output_name = state.det_output.clone();
    let session = state.det.as_mut().ok_or("det session missing")?;
    let outputs = session
        .run(ort::inputs!["x" => tensor])
        .map_err(|error| format!("det run: {error}"))?;
    let value = outputs.get(&output_name).ok_or("det produced no output")?;
    let view = value
        .try_extract_array::<f32>()
        .map_err(|error| format!("det output: {error}"))?;
    let shape = view.shape();
    if shape.len() != 4 {
        return Err(format!("unexpected det output shape {shape:?}"));
    }
    let map_h = shape[2];
    let map_w = shape[3];

    let mut mask = vec![false; map_h * map_w];
    for y in 0..map_h {
        for x in 0..map_w {
            mask[y * map_w + x] = view[[0, 0, y, x]] > DET_THRESHOLD;
        }
    }

    let scale_x = width as f32 / map_w as f32;
    let scale_y = height as f32 / map_h as f32;
    let mut boxes = Vec::new();
    let mut visited = vec![false; map_h * map_w];
    let mut stack: Vec<usize> = Vec::new();

    for start in 0..mask.len() {
        if !mask[start] || visited[start] {
            continue;
        }
        visited[start] = true;
        stack.push(start);
        let mut min_x = map_w;
        let mut min_y = map_h;
        let mut max_x = 0usize;
        let mut max_y = 0usize;
        let mut area = 0u32;
        while let Some(index) = stack.pop() {
            let x = index % map_w;
            let y = index / map_w;
            area += 1;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let nx = x as i32 + dx;
                    let ny = y as i32 + dy;
                    if nx < 0 || ny < 0 || nx >= map_w as i32 || ny >= map_h as i32 {
                        continue;
                    }
                    let neighbor = ny as usize * map_w + nx as usize;
                    if mask[neighbor] && !visited[neighbor] {
                        visited[neighbor] = true;
                        stack.push(neighbor);
                    }
                }
            }
        }
        if area < MIN_BOX_AREA {
            continue;
        }
        let mut rect = DetBox {
            x0: min_x as f32 * scale_x,
            y0: min_y as f32 * scale_y,
            x1: (max_x + 1) as f32 * scale_x,
            y1: (max_y + 1) as f32 * scale_y,
        };
        if rect.width() < MIN_BOX_SIDE || rect.height() < MIN_BOX_SIDE {
            continue;
        }
        // DB predicts *shrunk* text kernels; unclip expands them back to the
        // glyph extent. offset = area * ratio / perimeter (PaddleOCR formula).
        let area = rect.width() * rect.height();
        let perimeter = 2.0 * (rect.width() + rect.height());
        let offset = if perimeter > 0.0 {
            area * UNCLIP_RATIO / perimeter
        } else {
            0.0
        }
        .min(rect.height() * 1.2);
        rect.x0 = (rect.x0 - offset).max(0.0);
        rect.y0 = (rect.y0 - offset).max(0.0);
        rect.x1 = (rect.x1 + offset).min(width as f32);
        rect.y1 = (rect.y1 + offset).min(height as f32);
        boxes.push(rect);
    }

    boxes.sort_by(|left, right| {
        left.center_y()
            .total_cmp(&right.center_y())
            .then_with(|| left.x0.total_cmp(&right.x0))
    });
    Ok(merge_line_boxes(boxes))
}

/// Merge character-level components into text-line boxes.
///
/// DB detection returns one component per glyph group; CTC recognition is much
/// more accurate on whole lines, so adjacent boxes on the same baseline are
/// unioned before recognition.
fn merge_line_boxes(mut boxes: Vec<DetBox>) -> Vec<DetBox> {
    if boxes.len() < 2 {
        return boxes;
    }
    loop {
        let mut merged = false;
        'outer: for left in 0..boxes.len() {
            for right in (left + 1)..boxes.len() {
                if should_merge(&boxes[left], &boxes[right]) {
                    let a = boxes[left];
                    let b = boxes[right];
                    boxes[left] = DetBox {
                        x0: a.x0.min(b.x0),
                        y0: a.y0.min(b.y0),
                        x1: a.x1.max(b.x1),
                        y1: a.y1.max(b.y1),
                    };
                    boxes.remove(right);
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            break;
        }
    }
    boxes
}

fn should_merge(left: &DetBox, right: &DetBox) -> bool {
    let overlap = (left.y1.min(right.y1) - left.y0.max(right.y0)).max(0.0);
    let min_height = left.height().min(right.height());
    if min_height <= 0.0 || overlap / min_height < 0.5 {
        return false;
    }
    let gap = (right.x0 - left.x1).max(left.x0 - right.x1);
    // Do not merge across wide gaps (separate columns or table cells).
    gap <= min_height * 0.8
}

fn recognize_box(
    state: &mut State,
    image: &RgbImage,
    rect: &DetBox,
) -> Result<(String, f32), String> {
    let (width, height) = image.dimensions();
    let x0 = rect.x0.floor().clamp(0.0, width as f32) as u32;
    let y0 = rect.y0.floor().clamp(0.0, height as f32) as u32;
    let x1 = rect.x1.ceil().clamp(0.0, width as f32) as u32;
    let y1 = rect.y1.ceil().clamp(0.0, height as f32) as u32;
    let crop_w = x1.saturating_sub(x0).max(1);
    let crop_h = y1.saturating_sub(y0).max(1);
    let crop = image::imageops::crop_imm(image, x0, y0, crop_w, crop_h).to_image();

    let target_h = REC_HEIGHT;
    let target_w = ((crop_w as f32) * (target_h as f32) / (crop_h as f32)).round() as u32;
    let target_w = target_w.clamp(8, REC_MAX_WIDTH);
    let resized = image::imageops::resize(&crop, target_w, target_h, FilterType::Triangle);

    let mut input = Array4::<f32>::zeros((1, 3, target_h as usize, target_w as usize));
    for (x, y, pixel) in resized.enumerate_pixels() {
        let [r, g, b] = pixel.0;
        input[[0, 0, y as usize, x as usize]] = (r as f32 / 255.0 - 0.5) / 0.5;
        input[[0, 1, y as usize, x as usize]] = (g as f32 / 255.0 - 0.5) / 0.5;
        input[[0, 2, y as usize, x as usize]] = (b as f32 / 255.0 - 0.5) / 0.5;
    }
    let tensor = Tensor::from_array(input).map_err(|error| format!("rec tensor: {error}"))?;
    let output_name = state.rec_output.clone();
    let session = state.rec.as_mut().ok_or("rec session missing")?;
    let outputs = session
        .run(ort::inputs!["x" => tensor])
        .map_err(|error| format!("rec run: {error}"))?;
    let value = outputs.get(&output_name).ok_or("rec produced no output")?;
    let view = value
        .try_extract_array::<f32>()
        .map_err(|error| format!("rec output: {error}"))?;
    Ok(ctc_decode(&view.to_owned(), &state.keys))
}

/// Greedy CTC decode over a `[1, T, C]` softmax tensor.
fn ctc_decode(view: &ndarray::ArrayD<f32>, keys: &[String]) -> (String, f32) {
    let shape = view.shape();
    if shape.len() != 3 {
        return (String::new(), 0.0);
    }
    let steps = shape[1];
    let classes = shape[2];
    let mut text = String::new();
    let mut previous = usize::MAX;
    let mut confidence_sum = 0.0f32;
    let mut confidence_count = 0usize;

    for step in 0..steps {
        let mut best_index = 0usize;
        let mut best_prob = -1.0f32;
        for class in 0..classes {
            let prob = view[[0, step, class]];
            if prob > best_prob {
                best_prob = prob;
                best_index = class;
            }
        }
        // 0 is blank; 1..=keys.len() are characters; keys.len()+1 is space.
        if best_index != 0 && best_index != previous {
            if best_index - 1 < keys.len() {
                text.push_str(&keys[best_index - 1]);
                confidence_sum += best_prob;
                confidence_count += 1;
            } else if best_index == keys.len() + 1 {
                text.push(' ');
                confidence_sum += best_prob;
                confidence_count += 1;
            }
        }
        previous = best_index;
    }
    let confidence = if confidence_count > 0 {
        confidence_sum / confidence_count as f32
    } else {
        0.0
    };
    (text, confidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctc_collapses_repeats_and_blank() {
        // 4 steps, 5 classes: blank=0, chars at 1..=3, space=4.
        let keys = vec!["报".to_string(), "价".to_string(), "单".to_string()];
        let mut data = vec![0.0f32; 4 * 5];
        data[1] = 0.9;
        data[5 + 1] = 0.8;
        data[10] = 0.95;
        data[15 + 2] = 0.7;
        let array = ndarray::Array3::from_shape_vec((1, 4, 5), data).expect("array");
        let (text, confidence) = ctc_decode(&array.into_dyn(), &keys);
        assert_eq!(text, "报价");
        assert!(confidence > 0.0);
    }

    #[test]
    fn ctc_maps_space_class() {
        let keys = vec!["报".to_string(), "价".to_string()];
        let mut data = vec![0.0f32; 2 * 4];
        data[1] = 0.9;
        data[4 + 3] = 0.9;
        let array = ndarray::Array3::from_shape_vec((1, 2, 4), data).expect("array");
        let (text, _) = ctc_decode(&array.into_dyn(), &keys);
        assert_eq!(text, "报 ");
    }

    #[test]
    fn reading_order_groups_rows_left_to_right() {
        let line = |text: &str, x: f32, y: f32| OcrLine {
            text: text.to_string(),
            confidence: 0.9,
            box_norm: (x, y, 0.2, 0.04),
        };
        let ordered = order_lines(vec![
            line("右", 0.6, 0.10),
            line("左下", 0.1, 0.30),
            line("左", 0.1, 0.10),
        ]);
        let texts: Vec<&str> = ordered.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, vec!["左", "右", "左下"]);
    }

    #[test]
    fn chunks_carry_normalized_boxes() {
        let lines = vec![OcrLine {
            text: "报价单".to_string(),
            confidence: 0.95,
            box_norm: (0.1, 0.2, 0.3, 0.05),
        }];
        let chunks = lines_to_chunks(&lines);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].kind, "ocr");
        assert_eq!(chunks[0].text, "报价单");
        assert!(chunks[0].locator["boxes"].is_array());
    }

    #[test]
    fn status_reports_missing_models() {
        let engine = OcrEngine::new(None);
        assert!(!engine.ready());
        let dir = tempfile::tempdir().expect("tempdir");
        let engine = OcrEngine::new(Some(dir.path().to_path_buf()));
        assert!(!engine.ready());
        assert!(engine.status().detail.contains("缺少"));
    }
}
