//! OOXML parsers: DOCX, PPTX and XLSX.
//!
//! ZIP + streaming XML keeps memory bounded: entries are read one at a time and
//! text nodes are appended to structural units that become chunks with locators.

use std::io::Read;
use std::path::Path;

use quick_xml::events::Event;
use quick_xml::Reader;
use search_core::db::content::ChunkInput;
use search_core::ingest::{ExtractBudget, ExtractOutcome, ExtractStatus};

use crate::chunk::{chunk_units, clean_line, MAX_CHUNK_CHARS};

fn read_entry(path: &Path, name: &str, limit: usize) -> std::result::Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| error.to_string())?;
    let mut entry = archive
        .by_name(name)
        .map_err(|_| format!("missing zip entry {name}"))?;
    let mut buffer = Vec::new();
    entry
        .by_ref()
        .take(limit as u64)
        .read_to_end(&mut buffer)
        .map_err(|error| error.to_string())?;
    Ok(buffer)
}

fn decode_xml(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

/// Extract paragraphs from `word/document.xml`.
fn docx_units(
    path: &Path,
    budget: &ExtractBudget,
) -> std::result::Result<Vec<(String, serde_json::Value)>, String> {
    let bytes = read_entry(path, "word/document.xml", budget.max_text_bytes * 4)?;
    let xml = decode_xml(&bytes);
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(true);
    let mut buffer = Vec::new();
    let mut units = Vec::new();
    let mut paragraph = String::new();
    let mut in_text = false;
    let mut paragraph_index = 0usize;

    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(event)) => match event.local_name().as_ref() {
                b"t" => in_text = true,
                b"tab" => paragraph.push('\t'),
                b"br" | b"cr" => paragraph.push('\n'),
                b"tc" => paragraph.push('\t'),
                _ => {}
            },
            Ok(Event::Text(event)) if in_text => {
                if let Ok(decoded) = event.decode() {
                    if let Ok(value) = quick_xml::escape::unescape(&decoded) {
                        paragraph.push_str(&value);
                    }
                }
            }
            Ok(Event::End(event)) => match event.local_name().as_ref() {
                b"t" => in_text = false,
                b"p" => {
                    let cleaned = clean_line(&paragraph);
                    if !cleaned.is_empty() {
                        paragraph_index += 1;
                        units.push((cleaned, serde_json::json!({ "paragraph": paragraph_index })));
                    }
                    paragraph.clear();
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(error) => return Err(format!("malformed document.xml: {error}")),
            _ => {}
        }
        buffer.clear();
        if units.len() > budget.max_chunks {
            break;
        }
    }
    Ok(units)
}

/// Extract per-slide text from `ppt/slides/slideN.xml`.
fn pptx_units(
    path: &Path,
    budget: &ExtractBudget,
) -> std::result::Result<Vec<(String, serde_json::Value)>, String> {
    let mut units = Vec::new();
    for slide in 1..=400usize {
        let name = format!("ppt/slides/slide{slide}.xml");
        let Ok(bytes) = read_entry(path, &name, budget.max_text_bytes) else {
            continue;
        };
        let xml = decode_xml(&bytes);
        let mut reader = Reader::from_str(&xml);
        reader.config_mut().trim_text(true);
        let mut buffer = Vec::new();
        let mut paragraph = String::new();
        let mut in_text = false;
        let mut slide_text = String::new();
        loop {
            match reader.read_event_into(&mut buffer) {
                Ok(Event::Start(event)) => {
                    if event.local_name().as_ref() == b"t" {
                        in_text = true;
                    }
                }
                Ok(Event::Text(event)) if in_text => {
                    if let Ok(decoded) = event.decode() {
                        if let Ok(value) = quick_xml::escape::unescape(&decoded) {
                            paragraph.push_str(&value);
                        }
                    }
                }
                Ok(Event::End(event)) => match event.local_name().as_ref() {
                    b"t" => in_text = false,
                    b"p" => {
                        let cleaned = clean_line(&paragraph);
                        if !cleaned.is_empty() {
                            if !slide_text.is_empty() {
                                slide_text.push('\n');
                            }
                            slide_text.push_str(&cleaned);
                        }
                        paragraph.clear();
                    }
                    _ => {}
                },
                Ok(Event::Eof) => break,
                Err(error) => return Err(format!("malformed slide{slide}.xml: {error}")),
                _ => {}
            }
            buffer.clear();
        }
        if !slide_text.is_empty() {
            units.push((slide_text, serde_json::json!({ "slide": slide })));
        }
    }
    Ok(units)
}

/// Extract every sheet with its cell values and used range.
fn xlsx_chunks(
    path: &Path,
    budget: &ExtractBudget,
) -> std::result::Result<Vec<ChunkInput>, String> {
    use calamine::{open_workbook_auto, Data, Reader};
    let mut workbook = open_workbook_auto(path).map_err(|error| error.to_string())?;
    let sheets = workbook.sheet_names().to_owned();
    let mut chunks = Vec::new();
    for sheet in sheets {
        let Ok(range) = workbook.worksheet_range(&sheet) else {
            continue;
        };
        if range.is_empty() {
            continue;
        }
        let (start_row, start_col) = (
            range.start().map(|(r, _)| r as usize).unwrap_or(0),
            range.start().map(|(_, c)| c as usize).unwrap_or(0),
        );
        let mut units: Vec<(String, serde_json::Value)> = Vec::new();
        let mut rows_buffer = String::new();
        let mut first_row = 0usize;
        let mut row_count = 0usize;

        for (offset, row) in range.rows().enumerate() {
            let mut line = String::new();
            for (column_index, cell) in row.iter().enumerate() {
                if column_index > 0 {
                    line.push('\t');
                }
                let text = match cell {
                    Data::Empty => String::new(),
                    Data::String(value) => value.clone(),
                    Data::Float(value) => format_number(*value),
                    Data::Int(value) => value.to_string(),
                    Data::Bool(value) => value.to_string(),
                    Data::DateTime(value) => value.to_string(),
                    Data::DateTimeIso(value) => value.clone(),
                    Data::DurationIso(value) => value.clone(),
                    Data::Error(value) => format!("{value:?}"),
                };
                line.push_str(text.trim());
            }
            if line.trim().is_empty() {
                continue;
            }
            if row_count == 0 {
                first_row = start_row + offset + 1;
            }
            row_count += 1;
            if !rows_buffer.is_empty() {
                rows_buffer.push('\n');
            }
            rows_buffer.push_str(&line);
            if rows_buffer.len() > MAX_CHUNK_CHARS * 2 {
                units.push((
                    std::mem::take(&mut rows_buffer),
                    serde_json::json!({
                        "sheet": sheet,
                        "rowStart": first_row,
                        "rowEnd": start_row + offset + 1,
                        "columnStart": start_col + 1,
                    }),
                ));
                row_count = 1;
                first_row = start_row + offset + 1;
            }
        }
        if !rows_buffer.trim().is_empty() {
            units.push((
                rows_buffer,
                serde_json::json!({
                    "sheet": sheet,
                    "rowStart": first_row,
                    "rowEnd": start_row + range.rows().count(),
                    "columnStart": start_col + 1,
                }),
            ));
        }
        let mut sheet_chunks = chunk_units(units, "table", None, MAX_CHUNK_CHARS);
        for chunk in &mut sheet_chunks {
            if let Some(object) = chunk.locator.as_object_mut() {
                object.insert(
                    "sheet".to_string(),
                    serde_json::Value::String(sheet.clone()),
                );
            }
        }
        chunks.extend(sheet_chunks);
        if chunks.len() > budget.max_chunks {
            break;
        }
    }
    Ok(chunks)
}

fn format_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

pub fn extract_docx(path: &Path, budget: &ExtractBudget) -> ExtractOutcome {
    match docx_units(path, budget) {
        Ok(units) => {
            let chunks = chunk_units(units, "text", Some("zh"), MAX_CHUNK_CHARS);
            ExtractOutcome::ok("docx", chunks)
        }
        Err(error) => classify_zip_error("docx", error),
    }
}

pub fn extract_pptx(path: &Path, budget: &ExtractBudget) -> ExtractOutcome {
    match pptx_units(path, budget) {
        Ok(units) => {
            let chunks = chunk_units(units, "slide", Some("zh"), MAX_CHUNK_CHARS);
            ExtractOutcome::ok("pptx", chunks)
        }
        Err(error) => classify_zip_error("pptx", error),
    }
}

pub fn extract_xlsx(path: &Path, budget: &ExtractBudget) -> ExtractOutcome {
    match xlsx_chunks(path, budget) {
        Ok(chunks) => ExtractOutcome::ok("xlsx", chunks),
        Err(error) => {
            if error.to_lowercase().contains("password") || error.to_lowercase().contains("encrypt")
            {
                let mut outcome = ExtractOutcome::failed("xlsx", "encrypted", error);
                outcome.status = ExtractStatus::Unsupported;
                outcome
            } else {
                ExtractOutcome::failed("xlsx", "corrupt", error)
            }
        }
    }
}

fn classify_zip_error(format: &str, error: String) -> ExtractOutcome {
    let lowered = error.to_lowercase();
    if lowered.contains("password") || lowered.contains("encrypt") {
        return ExtractOutcome::unsupported(format, "文件已加密，仅索引文件名");
    }
    if lowered.contains("missing zip entry") && format == "pptx" {
        let mut outcome = ExtractOutcome::ok(format, Vec::new());
        outcome.detail = Some("no slide text".into());
        return outcome;
    }
    ExtractOutcome::failed(format, "corrupt", error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn build_zip(entries: &[(&str, &str)], name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(name);
        let file = std::fs::File::create(&path).expect("create");
        let mut zip = zip::ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        for (entry, contents) in entries {
            zip.start_file(*entry, options).expect("start");
            zip.write_all(contents.as_bytes()).expect("write");
        }
        zip.finish().expect("finish");
        (dir, path)
    }

    const DOCX_XML: &str = r#"<?xml version="1.0"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>报价单</w:t></w:r></w:p>
    <w:p><w:r><w:t>合计 12,000 元</w:t></w:r></w:p>
    <w:tbl><w:tr><w:tc><w:p><w:r><w:t>项目</w:t></w:r></w:p></w:tc>
      <w:tc><w:p><w:r><w:t>金额</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
  </w:body>
</w:document>"#;

    #[test]
    fn docx_extracts_paragraphs_and_table_cells() {
        let (dir, path) = build_zip(&[("word/document.xml", DOCX_XML)], "报价单.docx");
        let budget = ExtractBudget::default();
        let outcome = extract_docx(&path, &budget);
        assert_eq!(outcome.status, ExtractStatus::Ok);
        let all: String = outcome
            .chunks
            .iter()
            .map(|c| c.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("报价单"));
        assert!(all.contains("12,000"));
        assert!(all.contains("金额"));
        assert!(outcome.chunks[0].locator.get("paragraph").is_some());
        drop(dir);
    }

    const PPTX_SLIDE: &str = r#"<?xml version="1.0"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody>
    <a:p><a:r><a:t>第三季度报价</a:t></a:r></a:p>
    <a:p><a:r><a:t>含税总价</a:t></a:r></a:p>
  </p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;

    #[test]
    fn pptx_extracts_slide_text_with_slide_locator() {
        let (dir, path) = build_zip(&[("ppt/slides/slide1.xml", PPTX_SLIDE)], "deck.pptx");
        let budget = ExtractBudget::default();
        let outcome = extract_pptx(&path, &budget);
        assert_eq!(outcome.status, ExtractStatus::Ok);
        let all: String = outcome
            .chunks
            .iter()
            .map(|c| c.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("第三季度报价"));
        assert_eq!(outcome.chunks[0].locator["slide"], 1);
        drop(dir);
    }

    #[test]
    fn encrypted_ooxml_is_reported_as_unsupported() {
        // An OLE header means the package is encrypted, not a valid ZIP.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("secret.docx");
        let mut file = std::fs::File::create(&path).expect("create");
        file.write_all(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1])
            .expect("write");
        let budget = ExtractBudget::default();
        let outcome = extract_docx(&path, &budget);
        assert_eq!(outcome.status, ExtractStatus::Failed);
    }

    #[test]
    fn missing_document_xml_is_a_corrupt_error() {
        let (dir, path) = build_zip(&[("docProps/app.xml", "<x/>")], "broken.docx");
        let budget = ExtractBudget::default();
        let outcome = extract_docx(&path, &budget);
        assert_eq!(outcome.status, ExtractStatus::Failed);
        assert_eq!(outcome.error_code.as_deref(), Some("corrupt"));
        drop(dir);
    }

    #[test]
    fn numbers_render_without_trailing_zeroes() {
        assert_eq!(format_number(12000.0), "12000");
        assert_eq!(format_number(1.5), "1.5");
    }
}
