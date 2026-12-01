//! Plain text, Markdown, CSV and other line-oriented formats.
//!
//! Encoding order: BOM (UTF-8/UTF-16), strict UTF-8, then GB18030 as the bounded
//! Chinese fallback. Text is capped by the extraction budget.

use std::path::Path;

use encoding_rs::{GB18030, UTF_16BE, UTF_16LE};
use search_core::db::content::ChunkInput;
use search_core::ingest::{ExtractBudget, ExtractOutcome};

use crate::chunk::{chunk_units, clean_line, MAX_CHUNK_CHARS};

#[derive(Debug, Clone)]
pub struct Decoded {
    pub text: String,
    pub encoding: &'static str,
    pub truncated: bool,
}

/// Decode bytes with an explicit, documented order of fallbacks.
pub fn decode_bytes(bytes: &[u8], max_text_bytes: usize) -> Decoded {
    let truncated = bytes.len() > max_text_bytes;
    let bytes = if truncated {
        &bytes[..max_text_bytes]
    } else {
        bytes
    };

    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let (text, _, _) = encoding_rs::UTF_8.decode(&bytes[3..]);
        return Decoded {
            text: text.into_owned(),
            encoding: "utf-8-bom",
            truncated,
        };
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (text, _, _) = UTF_16LE.decode(&bytes[2..]);
        return Decoded {
            text: text.into_owned(),
            encoding: "utf-16le",
            truncated,
        };
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (text, _, _) = UTF_16BE.decode(&bytes[2..]);
        return Decoded {
            text: text.into_owned(),
            encoding: "utf-16be",
            truncated,
        };
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Decoded {
            text: text.to_string(),
            encoding: "utf-8",
            truncated,
        };
    }
    let (text, _, had_errors) = GB18030.decode(bytes);
    Decoded {
        text: text.into_owned(),
        encoding: if had_errors {
            "gb18030-lossy"
        } else {
            "gb18030"
        },
        truncated,
    }
}

fn read_bounded(path: &Path, budget: &ExtractBudget) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    // Do not read a 100 MB log into memory only to truncate it: the decoded text
    // budget bounds this, with headroom for UTF-16 and a BOM.
    let limit = budget
        .max_bytes
        .min((budget.max_text_bytes as u64).saturating_mul(4));
    let mut buffer = Vec::new();
    file.take(limit).read_to_end(&mut buffer)?;
    Ok(buffer)
}

/// Split CSV text into logical rows, honouring quoted fields.
pub fn split_csv_rows(text: &str) -> Vec<String> {
    let mut rows = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    // Escaped quote inside a quoted field.
                    current.push('"');
                    current.push('"');
                    chars.next();
                } else {
                    in_quotes = !in_quotes;
                    // Keep the delimiter so a comma inside a value stays
                    // unambiguous in the indexed text.
                    current.push('"');
                }
            }
            '\r' => {}
            '\n' if !in_quotes => {
                if !current.trim().is_empty() {
                    rows.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        rows.push(current);
    }
    rows
}

pub fn extract_text(path: &Path, budget: &ExtractBudget, is_csv: bool) -> ExtractOutcome {
    let bytes = match read_bounded(path, budget) {
        Ok(bytes) => bytes,
        Err(error) => {
            return ExtractOutcome::failed(
                if is_csv { "csv" } else { "text" },
                "read_failed",
                error.to_string(),
            )
        }
    };
    let decoded = decode_bytes(&bytes, budget.max_text_bytes);
    if decoded.text.is_empty() {
        return ExtractOutcome::ok(if is_csv { "csv" } else { "text" }, Vec::new());
    }

    let mut chunks: Vec<ChunkInput> = Vec::new();
    if is_csv {
        let rows = split_csv_rows(&decoded.text);
        if rows.is_empty() {
            return ExtractOutcome::ok("csv", chunks);
        }
        let header = rows.first().cloned().unwrap_or_default();
        let body = &rows[1..];
        let batch = 40usize;
        for (index, window) in body.chunks(batch).enumerate() {
            let start = index * batch + 2;
            let end = start + window.len() - 1;
            let mut text = String::new();
            text.push_str(&header);
            text.push('\n');
            for row in window {
                text.push_str(row);
                text.push('\n');
            }
            chunks.push(ChunkInput {
                text: text.trim_end().to_string(),
                locator: serde_json::json!({ "rows": [start, end], "header": 1 }),
                kind: "table".to_string(),
                lang: None,
            });
        }
        if body.is_empty() {
            chunks.push(ChunkInput {
                text: header,
                locator: serde_json::json!({ "rows": [1, 1], "header": 1 }),
                kind: "table".to_string(),
                lang: None,
            });
        }
    } else {
        let mut units: Vec<(String, serde_json::Value)> = Vec::new();
        for (index, line) in decoded.text.lines().enumerate() {
            let cleaned = clean_line(line);
            if cleaned.is_empty() {
                continue;
            }
            units.push((cleaned, serde_json::json!({ "line": index + 1 })));
        }
        chunks = chunk_units(units, "text", Some("zh"), MAX_CHUNK_CHARS);
    }

    let mut outcome = ExtractOutcome::ok(if is_csv { "csv" } else { "text" }, chunks);
    if decoded.truncated {
        outcome.status = search_core::ingest::ExtractStatus::Partial;
        outcome.error_code = Some("truncated".into());
        outcome.detail = Some(format!(
            "encoding={}, truncated at budget",
            decoded.encoding
        ));
    } else {
        outcome.detail = Some(format!("encoding={}", decoded.encoding));
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_file(contents: &[u8], name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(name);
        let mut file = std::fs::File::create(&path).expect("create");
        file.write_all(contents).expect("write");
        (dir, path)
    }

    #[test]
    fn decodes_utf8_bom() {
        let bytes = b"\xEF\xBB\xBF\xE6\x8A\xA5\xE4\xBB\xB7\xE5\x8D\x95";
        let decoded = decode_bytes(bytes, 1024);
        assert_eq!(decoded.text, "报价单");
        assert_eq!(decoded.encoding, "utf-8-bom");
    }

    #[test]
    fn decodes_utf16le_bom() {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "报价单".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let decoded = decode_bytes(&bytes, 1024);
        assert_eq!(decoded.text, "报价单");
        assert_eq!(decoded.encoding, "utf-16le");
    }

    #[test]
    fn decodes_gb18030_fallback() {
        let (bytes, _, _) = GB18030.encode("报价单合同");
        let decoded = decode_bytes(&bytes, 1024);
        assert!(decoded.text.contains("报价单"));
        assert!(decoded.encoding.starts_with("gb18030"));
    }

    #[test]
    fn splits_csv_rows_with_quotes() {
        let text = "名称,金额\n\"报价,单\",12000\n合同,5000";
        let rows = split_csv_rows(text);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], "名称,金额");
        assert_eq!(rows[1], "\"报价,单\",12000");
        assert_eq!(rows[2], "合同,5000");
    }

    #[test]
    fn extracts_text_with_line_locators() {
        let (dir, path) = write_file("第一行\n第二行\n第三行".as_bytes(), "a.txt");
        let budget = ExtractBudget::default();
        let outcome = extract_text(&path, &budget, false);
        assert_eq!(outcome.status, search_core::ingest::ExtractStatus::Ok);
        assert_eq!(outcome.chunks.len(), 1);
        assert!(outcome.chunks[0].text.contains("第二行"));
        assert_eq!(outcome.chunks[0].locator["line"], 1);
        drop(dir);
    }

    #[test]
    fn csv_keeps_header_in_every_chunk() {
        let mut text = String::from("名称,金额\n");
        for index in 0..120 {
            text.push_str(&format!("项目{index},{}000\n", index));
        }
        let (dir, path) = write_file(text.as_bytes(), "a.csv");
        let budget = ExtractBudget::default();
        let outcome = extract_text(&path, &budget, true);
        assert!(outcome.chunks.len() >= 3);
        for chunk in &outcome.chunks {
            assert!(chunk.text.starts_with("名称,金额"));
        }
        assert_eq!(outcome.chunks[0].kind, "table");
        drop(dir);
    }
}
