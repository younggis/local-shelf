//! Chunk assembly with back-references.
//!
//! A chunk is the unit stored in `chunks` and indexed for FTS. Units are the
//! natural structure a parser can produce (paragraph, table row group, PDF page,
//! slide, OCR line), each carrying a locator the UI can jump back to.

use search_core::db::content::ChunkInput;

pub const MAX_CHUNK_CHARS: usize = 1200;
pub const MAX_CHUNK_CHARS_SMALL: usize = 600;

/// Split one long unit into overlapping slices so no chunk exceeds the budget.
fn split_long(text: &str, max_chars: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return vec![text.to_string()];
    }
    let overlap = (max_chars / 8).max(40);
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let end = (start + max_chars).min(chars.len());
        out.push(chars[start..end].iter().collect());
        if end == chars.len() {
            break;
        }
        start = end.saturating_sub(overlap);
    }
    out
}

/// Group structural units into chunks of at most `max_chars`, preserving the
/// locator of the first unit in each chunk.
pub fn chunk_units(
    units: Vec<(String, serde_json::Value)>,
    kind: &str,
    lang: Option<&str>,
    max_chars: usize,
) -> Vec<ChunkInput> {
    let mut out: Vec<ChunkInput> = Vec::new();
    let mut buffer = String::new();
    let mut buffer_locator: Option<serde_json::Value> = None;

    let flush = |buffer: &mut String,
                 locator: &mut Option<serde_json::Value>,
                 out: &mut Vec<ChunkInput>| {
        let text = buffer.trim();
        if text.is_empty() {
            buffer.clear();
            *locator = None;
            return;
        }
        for piece in split_long(text, max_chars) {
            out.push(ChunkInput {
                text: piece.trim().to_string(),
                locator: locator.clone().unwrap_or(serde_json::json!({})),
                kind: kind.to_string(),
                lang: lang.map(|value| value.to_string()),
            });
        }
        buffer.clear();
        *locator = None;
    };

    for (text, locator) in units {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let projected = buffer.chars().count() + trimmed.chars().count() + 1;
        if projected > max_chars && !buffer.is_empty() {
            flush(&mut buffer, &mut buffer_locator, &mut out);
        }
        if buffer_locator.is_none() {
            buffer_locator = Some(locator);
        }
        if !buffer.is_empty() {
            buffer.push('\n');
        }
        buffer.push_str(trimmed);
    }
    flush(&mut buffer, &mut buffer_locator, &mut out);
    out
}

/// Normalize whitespace inside a single line without destroying CJK spacing.
pub fn clean_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut last_space = false;
    for ch in line.chars() {
        if ch == '\u{3000}' || ch == '\t' {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        out.push(ch);
        last_space = false;
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_units_without_exceeding_budget() {
        let units: Vec<(String, serde_json::Value)> = (0..50)
            .map(|index| {
                (
                    format!("第{index}段：这是一段用来测试分块的正文内容。"),
                    serde_json::json!({ "paragraph": index }),
                )
            })
            .collect();
        let chunks = chunk_units(units, "text", Some("zh"), 200);
        assert!(!chunks.is_empty());
        for chunk in &chunks {
            assert!(chunk.text.chars().count() <= 200);
            assert!(!chunk.text.is_empty());
        }
        assert_eq!(chunks[0].locator["paragraph"], 0);
    }

    #[test]
    fn long_single_unit_is_split_with_overlap() {
        let text = "报".repeat(3000);
        let chunks = chunk_units(
            vec![(text, serde_json::json!({"page": 1}))],
            "pdf",
            None,
            1000,
        );
        assert!(chunks.len() >= 3);
        assert!(chunks
            .iter()
            .all(|chunk| chunk.text.chars().count() <= 1000));
        assert!(chunks.iter().all(|chunk| chunk.locator["page"] == 1));
    }

    #[test]
    fn empty_input_produces_no_chunks() {
        assert!(chunk_units(Vec::new(), "text", None, 500).is_empty());
        assert!(chunk_units(
            vec![("   ".into(), serde_json::json!({}))],
            "text",
            None,
            500
        )
        .is_empty());
    }

    #[test]
    fn cleans_tabs_and_wide_spaces() {
        assert_eq!(clean_line("报价单\t\t金额\u{3000}12"), "报价单 金额 12");
    }
}
