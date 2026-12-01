//! Chinese-aware text analysis for FTS5.
//!
//! SQLite's `unicode61` tokenizer treats a run of Han characters as one token,
//! so `报价单` would never match a query for `报价`. We therefore store a
//! *derived token stream*: every Han run is expanded into overlapping bigrams
//! (a controlled double-character index), latin/number runs stay as words, and
//! long Han queries additionally use the `trigram` tokenizer for exact
//! substrings. Raw text is kept in `chunks.text` for snippets, never in the FTS
//! tables.

use serde::Serialize;
use unicode_normalization::UnicodeNormalization;

/// NFKC-normalize and lowercase so full-width digits/letters compare equal.
pub fn normalize(text: &str) -> String {
    text.nfkc().collect::<String>().to_lowercase()
}

/// Han ideographs, kana and Hangul are treated as "CJK" for segmentation.
pub fn is_cjk(ch: char) -> bool {
    matches!(ch as u32,
        0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xF900..=0xFAFF
        | 0x20000..=0x2FA1F
        | 0x3040..=0x30FF
        | 0xAC00..=0xD7AF)
}

fn is_number_separator(ch: char) -> bool {
    matches!(ch, ',' | '.' | '-' | '/' | '_')
}

fn flush_cjk(out: &mut Vec<String>, run: &[char]) {
    match run.len() {
        0 => {}
        1 => out.push(run[0].to_string()),
        len => {
            for pair in run.windows(2) {
                out.push(format!("{}{}", pair[0], pair[1]));
            }
            // Keep a marker for the full run so exact names can outrank bigrams.
            if len >= 3 {
                let whole: String = run.iter().collect();
                out.push(whole);
            }
        }
    }
}

fn digits_only(run: &str) -> Option<String> {
    let digits: String = run.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 2 && digits.len() != run.len() {
        Some(digits)
    } else {
        None
    }
}

fn flush_word(out: &mut Vec<String>, run: &str) {
    let trimmed = run.trim_matches(|c: char| is_number_separator(c));
    if trimmed.is_empty() {
        return;
    }
    out.push(trimmed.to_string());
    if let Some(digits) = digits_only(run) {
        if digits != trimmed {
            out.push(digits);
        }
    }
}

/// Produce the token stream stored in the FTS index.
pub fn tokenize_index(text: &str) -> Vec<String> {
    let normalized = normalize(text);
    let mut out: Vec<String> = Vec::new();
    let mut cjk: Vec<char> = Vec::new();
    let mut word = String::new();
    let chars: Vec<char> = normalized.chars().collect();

    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if is_cjk(ch) {
            flush_word(&mut out, &word);
            word.clear();
            cjk.push(ch);
        } else if ch.is_alphanumeric() {
            flush_cjk(&mut out, &cjk);
            cjk.clear();
            word.push(ch);
        } else if is_number_separator(ch)
            && index > 0
            && index + 1 < chars.len()
            && chars[index - 1].is_ascii_digit()
            && chars[index + 1].is_ascii_digit()
        {
            // Keep `12,000`, `2024-01`, `A/1` inside one token; the FTS tokenizer
            // splits on the separator and the digits-only variant covers both.
            word.push(ch);
        } else {
            flush_word(&mut out, &word);
            word.clear();
            flush_cjk(&mut out, &cjk);
            cjk.clear();
        }
        index += 1;
    }
    flush_word(&mut out, &word);
    flush_cjk(&mut out, &cjk);
    out.dedup();
    out
}

/// Join tokens with spaces for a `unicode61` FTS column.
pub fn index_body(text: &str) -> String {
    tokenize_index(text).join(" ")
}

/// Escape a value as an FTS5 string literal (doubling embedded quotes).
pub fn quote_phrase(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

/// A parsed query, ready to drive SQL.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryPlan {
    pub normalized: String,
    pub terms: Vec<String>,
    /// AND expression for `chunk_fts` / `file_names_fts` (bigram + word tokens).
    pub bigram_expr: Option<String>,
    /// AND expression for the trigram tables (Han terms of length >= 3).
    pub trigram_expr: Option<String>,
    /// Single-character fallback: match file names with a bounded LIKE.
    pub name_like: Option<String>,
    /// True when only file names can be searched.
    pub name_only: bool,
    pub degraded: bool,
}

fn cjk_chars(term: &str) -> Option<Vec<char>> {
    let chars: Vec<char> = term.chars().collect();
    if chars.is_empty() || !chars.iter().all(|c| is_cjk(*c)) {
        return None;
    }
    Some(chars)
}

/// Split a raw query into terms on whitespace and punctuation, keeping numeric
/// separators that sit between digits.
pub fn split_terms(input: &str) -> Vec<String> {
    let normalized = normalize(input);
    let chars: Vec<char> = normalized.chars().collect();
    let mut terms = Vec::new();
    let mut current = String::new();

    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        let keep_separator = is_number_separator(ch)
            && index > 0
            && index + 1 < chars.len()
            && chars[index - 1].is_ascii_digit()
            && chars[index + 1].is_ascii_digit();
        if ch.is_alphanumeric() || is_cjk(ch) || keep_separator {
            current.push(ch);
        } else if !current.is_empty() {
            terms.push(std::mem::take(&mut current));
        }
        index += 1;
    }
    if !current.is_empty() {
        terms.push(current);
    }
    terms.truncate(12);
    terms
}

/// Build the SQL-facing plan for a user query.
pub fn plan_query(input: &str) -> QueryPlan {
    let normalized = normalize(input);
    let terms = split_terms(input);
    let mut bigram: Vec<String> = Vec::new();
    let mut trigram: Vec<String> = Vec::new();
    let mut single: Vec<String> = Vec::new();

    for term in &terms {
        if let Some(chars) = cjk_chars(term) {
            match chars.len() {
                0 => {}
                1 => single.push(term.clone()),
                2 => bigram.push(term.clone()),
                _ => trigram.push(term.clone()),
            }
        } else {
            // Latin words and numeric identifiers: keep the whole token and the
            // separator-stripped digits so `12,000` and `12000` match.
            for token in tokenize_index(term) {
                let token = token.trim_matches(|c: char| is_number_separator(c));
                if token.len() >= 2 {
                    bigram.push(token.to_string());
                }
            }
        }
    }

    bigram.sort();
    bigram.dedup();
    trigram.sort();
    trigram.dedup();

    let bigram_expr = if bigram.is_empty() {
        None
    } else {
        Some(
            bigram
                .iter()
                .map(|token| quote_phrase(token))
                .collect::<Vec<_>>()
                .join(" AND "),
        )
    };
    let trigram_expr = if trigram.is_empty() {
        None
    } else {
        Some(
            trigram
                .iter()
                .map(|token| quote_phrase(token))
                .collect::<Vec<_>>()
                .join(" AND "),
        )
    };

    let has_body_terms = bigram_expr.is_some() || trigram_expr.is_some();
    let name_only = !has_body_terms && !single.is_empty();
    let name_like = if name_only {
        Some(single[0].clone())
    } else {
        None
    };

    QueryPlan {
        normalized,
        terms,
        bigram_expr,
        trigram_expr,
        name_like,
        name_only,
        // A single Han character cannot be served from the bigram body index.
        degraded: name_only,
    }
}

/// Build a short excerpt around the first matched needle.
pub fn make_snippet(text: &str, needles: &[String], max_chars: usize) -> String {
    if text.is_empty() {
        return String::new();
    }

    // Byte offsets must come from the original string: NFKC normalization can
    // change byte lengths, so it is only used for an ASCII-safe fallback.
    let find = |needle: &str| -> Option<(usize, usize)> {
        if needle.is_empty() {
            return None;
        }
        if let Some(pos) = text.find(needle) {
            return Some((pos, needle.len()));
        }
        if needle.is_ascii() {
            let lower = text.to_ascii_lowercase();
            let lowered = needle.to_ascii_lowercase();
            if let Some(pos) = lower.find(&lowered) {
                return Some((pos, lowered.len()));
            }
        }
        None
    };

    let mut hit: Option<(usize, usize)> = None;
    for needle in needles {
        if let Some((pos, len)) = find(needle) {
            match hit {
                Some((start, _)) if start <= pos => {}
                _ => hit = Some((pos, len)),
            }
        }
    }

    let chars: Vec<char> = text.chars().collect();
    let (char_start, char_len) = match hit {
        Some((byte_pos, byte_len)) => {
            let start = text[..byte_pos].chars().count();
            let len = text[byte_pos..byte_pos + byte_len].chars().count();
            (start, len)
        }
        None => (0, 0),
    };

    if chars.len() <= max_chars {
        return text.trim().to_string();
    }
    // Keep the rendered window inside the budget, with room for two ellipses.
    let budget = max_chars.max(8);
    let context = budget / 4;
    let mut start = char_start.saturating_sub(context);
    let mut end = (start + budget).min(chars.len());
    if end < char_start + char_len {
        end = (char_start + char_len).min(chars.len());
        start = end.saturating_sub(budget);
    }
    let mut snippet: String = chars[start..end].iter().collect();
    snippet = snippet.trim().to_string();
    if start > 0 {
        snippet.insert(0, '…');
    }
    if end < chars.len() {
        snippet.push('…');
    }
    snippet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_runs_become_overlapping_bigrams() {
        let tokens = tokenize_index("报价单");
        assert!(tokens.contains(&"报价".to_string()));
        assert!(tokens.contains(&"价单".to_string()));
        assert!(tokens.contains(&"报价单".to_string()));
    }

    #[test]
    fn latin_words_stay_whole() {
        let tokens = tokenize_index("Quotation Report.txt");
        assert_eq!(
            tokens,
            vec![
                "quotation".to_string(),
                "report".to_string(),
                "txt".to_string()
            ]
        );
    }

    #[test]
    fn numbers_with_separators_keep_both_forms() {
        let tokens = tokenize_index("订单 12,000 元");
        assert!(tokens.contains(&"12,000".to_string()));
        assert!(tokens.contains(&"12000".to_string()));
    }

    #[test]
    fn fullwidth_input_is_normalized() {
        let plan = plan_query("１２３４５");
        assert_eq!(plan.bigram_expr.as_deref(), Some("\"12345\""));
    }

    #[test]
    fn two_char_query_uses_bigram_index() {
        let plan = plan_query("报价");
        assert_eq!(plan.bigram_expr.as_deref(), Some("\"报价\""));
        assert!(plan.trigram_expr.is_none());
        assert!(!plan.degraded);
    }

    #[test]
    fn long_query_uses_trigram() {
        let plan = plan_query("报价单");
        assert_eq!(plan.trigram_expr.as_deref(), Some("\"报价单\""));
        assert!(plan.bigram_expr.is_none());
    }

    #[test]
    fn single_char_degrades_to_names() {
        let plan = plan_query("价");
        assert!(plan.name_only);
        assert!(plan.degraded);
        assert_eq!(plan.name_like.as_deref(), Some("价"));
    }

    #[test]
    fn quoted_input_cannot_break_out_of_the_expression() {
        let plan = plan_query("报价\" OR 1=1 --");
        let expr = plan.trigram_expr.clone().unwrap_or_default();
        assert!(!expr.contains("OR 1=1\""));
        // Every closing quote must be doubled inside the literal.
        assert_eq!(quote_phrase("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn snippet_centres_on_the_match() {
        let text =
            "这是一份很长的合同文件，其中包含报价单三个字，后面还有很多其他内容需要展示出来。";
        let snippet = make_snippet(text, &["报价单".to_string()], 20);
        assert!(snippet.contains("报价单"));
        assert!(snippet.chars().count() <= 22);
    }
}
