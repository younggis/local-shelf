//! Format detection by extension *and* magic bytes.
//!
//! The extension alone is not trusted: a `.pdf` that is really an OLE container
//! is an encrypted OOXML file, and a renamed `.txt` may still be a PE binary.

use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedFormat {
    PlainText,
    Csv,
    Docx,
    Pptx,
    Xlsx,
    Pdf,
    Image,
    /// OLE container: encrypted OOXML, or a legacy binary Office document.
    OleContainer,
    /// Recognised but unsupported (archives, media, executables).
    Unsupported,
    /// Content does not match any known signature.
    Unknown,
}

pub fn read_head(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    let mut buffer = vec![0u8; limit];
    let read = file.read(&mut buffer)?;
    buffer.truncate(read);
    Ok(buffer)
}

fn is_zip(head: &[u8]) -> bool {
    head.starts_with(b"PK\x03\x04")
        || head.starts_with(b"PK\x05\x06")
        || head.starts_with(b"PK\x07\x08")
}

fn is_ole(head: &[u8]) -> bool {
    head.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1])
}

fn image_signature(head: &[u8]) -> bool {
    head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || head.starts_with(&[0xFF, 0xD8, 0xFF])
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || head.starts_with(b"BM")
        || (head.len() > 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP")
        || head.starts_with(&[0x49, 0x49, 0x2A, 0x00])
        || head.starts_with(&[0x4D, 0x4D, 0x00, 0x2A])
}

/// Inspect a ZIP container's entry names to tell OOXML kinds apart.
fn zip_kind(path: &Path) -> DetectedFormat {
    let Ok(file) = std::fs::File::open(path) else {
        return DetectedFormat::Unknown;
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return DetectedFormat::Unknown;
    };
    let mut has_word = false;
    let mut has_ppt = false;
    let mut has_xl = false;
    for index in 0..archive.len().min(2000) {
        let Ok(entry) = archive.by_index(index) else {
            continue;
        };
        let name = entry.name();
        if name.starts_with("word/") {
            has_word = true;
        } else if name.starts_with("ppt/") {
            has_ppt = true;
        } else if name.starts_with("xl/") {
            has_xl = true;
        }
    }
    match (has_word, has_ppt, has_xl) {
        (true, _, _) => DetectedFormat::Docx,
        (_, true, _) => DetectedFormat::Pptx,
        (_, _, true) => DetectedFormat::Xlsx,
        _ => DetectedFormat::Unsupported,
    }
}

/// Detect the real format of a file.
pub fn detect(path: &Path, ext: &str) -> DetectedFormat {
    let head = read_head(path, 4096).unwrap_or_default();
    if head.is_empty() {
        // Zero-byte files are treated as plain text so they stay searchable by
        // name without an error state.
        return DetectedFormat::PlainText;
    }
    if head.starts_with(b"%PDF") {
        return DetectedFormat::Pdf;
    }
    if is_ole(&head) {
        return DetectedFormat::OleContainer;
    }
    if is_zip(&head) {
        return match ext {
            "docx" | "docm" | "dotx" | "pptx" | "pptm" | "xlsx" | "xlsm" | "ods" => zip_kind(path),
            _ => zip_kind(path),
        };
    }
    if image_signature(&head) {
        return DetectedFormat::Image;
    }
    match ext {
        "csv" | "tsv" => DetectedFormat::Csv,
        "txt" | "md" | "markdown" | "json" | "log" | "xml" | "html" | "htm" | "yaml" | "yml"
        | "ini" | "conf" | "rs" | "py" | "js" | "ts" | "css" => DetectedFormat::PlainText,
        _ => {
            if looks_like_text(&head) {
                DetectedFormat::PlainText
            } else {
                DetectedFormat::Unsupported
            }
        }
    }
}

/// Heuristic: no NUL bytes and few control characters.
pub fn looks_like_text(head: &[u8]) -> bool {
    if head.contains(&0) {
        return false;
    }
    let control = head
        .iter()
        .filter(|byte| **byte < 0x09 && **byte != 0x00)
        .count();
    control * 100 < head.len().max(1) * 5
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(contents: &[u8], name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(name);
        let mut file = std::fs::File::create(&path).expect("create");
        file.write_all(contents).expect("write");
        (dir, path)
    }

    #[test]
    fn detects_pdf_by_signature_even_with_wrong_extension() {
        let (_dir, path) = temp_file(b"%PDF-1.7\n...", "actually.pdf");
        assert_eq!(detect(&path, "txt"), DetectedFormat::Pdf);
    }

    #[test]
    fn detects_ole_container() {
        let (_dir, path) = temp_file(
            &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0, 0],
            "encrypted.docx",
        );
        assert_eq!(detect(&path, "docx"), DetectedFormat::OleContainer);
    }

    #[test]
    fn detects_png() {
        let (_dir, path) = temp_file(
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0],
            "shot.png",
        );
        assert_eq!(detect(&path, "png"), DetectedFormat::Image);
    }

    #[test]
    fn plain_text_is_recognized() {
        let (_dir, path) = temp_file("报价单 2026".as_bytes(), "a.dat");
        assert_eq!(detect(&path, "dat"), DetectedFormat::PlainText);
    }

    #[test]
    fn binary_without_signature_is_unsupported() {
        let (_dir, path) = temp_file(&[0, 1, 2, 3, 0, 0, 7, 8], "blob.bin");
        assert_eq!(detect(&path, "bin"), DetectedFormat::Unsupported);
    }

    #[test]
    fn empty_file_is_plain_text() {
        let (_dir, path) = temp_file(b"", "empty.txt");
        assert_eq!(detect(&path, "txt"), DetectedFormat::PlainText);
    }
}
