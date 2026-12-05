//! Zero-Retention PDF & CSV Statement Gate.
//!
//! Security & resource guarantees:
//! - Strict `<= 10 MiB` payload limit (`PayloadTooLarge`) before parsing.
//! - Magic-byte verification (`%PDF-` for PDF; non-binary printable CSV text with UTF-8 /
//!   Windows-1252 support).
//! - Computes file `SHA-256` directly in RAM; buffers never touch disk or external object storage.
//! - Decrypts password-protected PDFs strictly in RAM using `secrecy::SecretString` (immediately
//!   dropped/zeroized once decrypted) and returns `PdfPasswordRequired` / `InvalidPdfPassword`.
//! - Enforces `<= 100` pages (`StatementPageLimitExceeded`) and per-page decompressed stream caps
//!   to defend against zip-bomb PDFs.
//! - Extracts both page plain text and fixed-point `Decimal` `(x, y)` coordinates with zero
//!   floating-point arithmetic.

use std::collections::BTreeMap;

use lopdf::{
    content::Content, encryption::DecryptionError, Document, Encoding, LoadOptions, Object,
};
use rust_decimal::Decimal;
use secrecy::{ExposeSecret, SecretString};

use crate::{
    domain::statement_import::StatementFileFormat,
    pkg::{
        constants::{
            MAX_PDF_PAGE_DECOMPRESSED_BYTES, MAX_STATEMENT_PDF_PAGES, MAX_STATEMENT_UPLOAD_BYTES,
        },
        error::{
            payload::{AppError, AppResult},
            reason::ErrorReason,
        },
        parser::fingerprint::sha256_hex,
    },
};

const PDF_MAGIC_HEADER: &[u8] = b"%PDF-";

/// Known non-CSV binary file signatures rejected immediately at the magic-byte gate.
const FORBIDDEN_BINARY_SIGNATURES: &[&[u8]] = &[
    b"\x89PNG\r\n\x1a\n", // PNG
    b"\xff\xd8\xff",      // JPEG
    b"GIF8",              // GIF
    b"PK\x03\x04",        // ZIP / XLSX / DOCX
    b"\x7fELF",           // ELF executable
    b"MZ",                // Windows PE executable
    b"\x1f\x8b",          // GZIP
    b"\xd0\xcf\x11\xe0",  // Legacy OLE2 (.xls/.doc)
];

/// Windows-1252 lookup table for bytes `0x80..=0x9F` (rest maps 1:1 to Unicode codepoints).
const WIN1252_C1_MAP: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// Text fragment positioned on a PDF page using exact `Decimal` user-space coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionedTextSpan {
    pub page: u32,
    pub x: Decimal,
    pub y: Decimal,
    pub text: String,
}

/// Extracted single PDF page containing both coordinate-positioned spans and plain text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedPdfPage {
    pub page_number: u32,
    pub spans: Vec<PositionedTextSpan>,
    pub plain_text: String,
}

/// Extracted multi-page PDF statement kept strictly in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedPdf {
    pub page_count: usize,
    pub pages: Vec<ExtractedPdfPage>,
}

/// Decoded CSV statement text (UTF-8 or Windows-1252) kept strictly in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedCsv {
    pub raw_text: String,
    pub lines: Vec<String>,
}

/// Format-specific content returned by the Zero-Retention extraction gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractedContent {
    Pdf(ExtractedPdf),
    Csv(ExtractedCsv),
}

/// Validated, decrypted, in-memory statement artifact passed to `StatementParser` adapters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedStatement {
    pub original_filename: String,
    pub file_sha256: String,
    pub file_format: StatementFileFormat,
    pub content: ExtractedContent,
}

impl ExtractedStatement {
    /// Returns concatenated searchable text across all pages/lines for fast `can_parse` checks.
    #[must_use]
    pub fn full_text(&self) -> String {
        match &self.content {
            ExtractedContent::Pdf(pdf) => pdf
                .pages
                .iter()
                .map(|p| p.plain_text.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            ExtractedContent::Csv(csv) => csv.raw_text.clone(),
        }
    }

    #[must_use]
    pub fn as_pdf(&self) -> Option<&ExtractedPdf> {
        match &self.content {
            ExtractedContent::Pdf(pdf) => Some(pdf),
            ExtractedContent::Csv(_) => None,
        }
    }

    #[must_use]
    pub fn as_csv(&self) -> Option<&ExtractedCsv> {
        match &self.content {
            ExtractedContent::Csv(csv) => Some(csv),
            ExtractedContent::Pdf(_) => None,
        }
    }
}

/// Execute the complete Zero-Retention validation, SHA-256 hashing, in-RAM decryption, page
/// limiting, and text/coordinate extraction pipeline.
pub fn extract_statement(
    raw_bytes: &[u8],
    filename: &str,
    pdf_password: Option<SecretString>,
) -> AppResult<ExtractedStatement> {
    // 1. Enforce empty and 10 MiB hard payload limit before touching any parser.
    if raw_bytes.is_empty() {
        return Err(AppError::unprocessable(
            ErrorReason::UnsupportedStatementFormat,
            "File mutasi kosong dan tidak dapat diproses",
            None,
        ));
    }

    if raw_bytes.len() > MAX_STATEMENT_UPLOAD_BYTES {
        return Err(AppError::payload_too_large(format!(
            "Ukuran file mutasi melebihi batas maksimum {} MB",
            MAX_STATEMENT_UPLOAD_BYTES / (1024 * 1024)
        )));
    }

    // 2. Compute deterministic file SHA-256 in memory for duplicate upload protection.
    let file_sha256 = sha256_hex(raw_bytes);
    let clean_filename = filename.trim().to_string();

    // 3. Sniff magic bytes: `%PDF-` routes to PDF extractor; printable delimited text routes to CSV.
    if raw_bytes.starts_with(PDF_MAGIC_HEADER) {
        let pdf = extract_pdf_in_memory(raw_bytes, pdf_password)?;
        return Ok(ExtractedStatement {
            original_filename: clean_filename,
            file_sha256,
            file_format: StatementFileFormat::Pdf,
            content: ExtractedContent::Pdf(pdf),
        });
    }

    // Drop any supplied PDF password immediately when input is not a PDF.
    drop(pdf_password);

    let csv = extract_csv_in_memory(raw_bytes)?;
    Ok(ExtractedStatement {
        original_filename: clean_filename,
        file_sha256,
        file_format: StatementFileFormat::Csv,
        content: ExtractedContent::Csv(csv),
    })
}

fn extract_pdf_in_memory(
    raw_bytes: &[u8],
    pdf_password: Option<SecretString>,
) -> AppResult<ExtractedPdf> {
    // 1. Load (and decrypt if encrypted) strictly in memory. `SecretString` is dropped/zeroized
    //    immediately after constructing `LoadOptions` and completing the load.
    let doc = load_pdf_in_memory(raw_bytes, pdf_password)?;

    // 2. Enforce page count gate (`1..=100` pages) before decoding content streams.
    let pages_map = doc.get_pages();
    if pages_map.is_empty() {
        return Err(AppError::unprocessable(
            ErrorReason::UnsupportedStatementFormat,
            "File PDF tidak memiliki halaman yang dapat dibaca",
            None,
        ));
    }

    if pages_map.len() > MAX_STATEMENT_PDF_PAGES {
        return Err(AppError::unprocessable(
            ErrorReason::StatementPageLimitExceeded,
            format!(
                "File PDF memiliki {} halaman, melebihi batas maksimum {MAX_STATEMENT_PDF_PAGES} halaman",
                pages_map.len()
            ),
            None,
        ));
    }

    // 3. Extract coordinate-positioned spans and plain text for every page with decompression caps.
    let mut pages = Vec::with_capacity(pages_map.len());
    for (page_number, page_id) in pages_map {
        let page = extract_single_pdf_page(&doc, page_number, page_id)?;
        pages.push(page);
    }

    Ok(ExtractedPdf {
        page_count: pages.len(),
        pages,
    })
}

fn load_pdf_in_memory(raw_bytes: &[u8], pdf_password: Option<SecretString>) -> AppResult<Document> {
    match pdf_password {
        Some(secret) => {
            let options = LoadOptions::with_password(secret.expose_secret());
            drop(secret);
            match Document::load_mem_with_options(raw_bytes, options) {
                Ok(doc) if !doc.is_encrypted() => Ok(doc),
                Ok(_)
                | Err(lopdf::Error::InvalidPassword)
                | Err(lopdf::Error::Decryption(
                    DecryptionError::IncorrectPassword | DecryptionError::Padding,
                )) => Err(AppError::unprocessable(
                    ErrorReason::InvalidPdfPassword,
                    "Password PDF tidak cocok, silakan periksa kembali",
                    None,
                )),
                Err(_) => Err(AppError::unprocessable(
                    ErrorReason::UnsupportedStatementFormat,
                    "Struktur file PDF rusak atau skema enkripsi tidak didukung",
                    None,
                )),
            }
        }
        None => {
            // `lopdf` automatically unlocks owner-locked PDFs with an empty user password during
            // `load_mem`. If `doc.is_encrypted()` remains true, a user password is required.
            let doc = Document::load_mem(raw_bytes).map_err(|_| {
                AppError::unprocessable(
                    ErrorReason::UnsupportedStatementFormat,
                    "Struktur file PDF rusak atau tidak dapat dibaca",
                    None,
                )
            })?;
            if doc.is_encrypted() {
                return Err(AppError::unprocessable(
                    ErrorReason::PdfPasswordRequired,
                    "File PDF ini dilindungi password. Masukkan password PDF untuk melanjutkan",
                    None,
                ));
            }
            Ok(doc)
        }
    }
}

/// 2D affine matrix `[a, b, c, d, e, f]` represented strictly with fixed-point `Decimal`
/// to avoid floating-point arithmetic across PDF coordinate transforms.
#[derive(Debug, Clone, Copy)]
struct DecimalMatrix {
    a: Decimal,
    b: Decimal,
    c: Decimal,
    d: Decimal,
    e: Decimal,
    f: Decimal,
}

impl DecimalMatrix {
    const fn identity() -> Self {
        Self {
            a: Decimal::ONE,
            b: Decimal::ZERO,
            c: Decimal::ZERO,
            d: Decimal::ONE,
            e: Decimal::ZERO,
            f: Decimal::ZERO,
        }
    }

    fn multiply(self, rhs: Self) -> Self {
        Self {
            a: self.a * rhs.a + self.b * rhs.c,
            b: self.a * rhs.b + self.b * rhs.d,
            c: self.c * rhs.a + self.d * rhs.c,
            d: self.c * rhs.b + self.d * rhs.d,
            e: self.e * rhs.a + self.f * rhs.c + rhs.e,
            f: self.e * rhs.b + self.f * rhs.d + rhs.f,
        }
    }

    fn translate(tx: Decimal, ty: Decimal) -> Self {
        Self {
            a: Decimal::ONE,
            b: Decimal::ZERO,
            c: Decimal::ZERO,
            d: Decimal::ONE,
            e: tx,
            f: ty,
        }
    }
}

fn pdf_number_to_decimal(obj: &Object) -> Option<Decimal> {
    match obj {
        Object::Integer(i) => Some(Decimal::from(*i)),
        Object::Real(r) => Decimal::try_from(*r).ok(),
        _ => None,
    }
}

fn operands_to_matrix(operands: &[Object]) -> Option<DecimalMatrix> {
    if operands.len() < 6 {
        return None;
    }
    Some(DecimalMatrix {
        a: pdf_number_to_decimal(operands.first()?)?,
        b: pdf_number_to_decimal(operands.get(1)?)?,
        c: pdf_number_to_decimal(operands.get(2)?)?,
        d: pdf_number_to_decimal(operands.get(3)?)?,
        e: pdf_number_to_decimal(operands.get(4)?)?,
        f: pdf_number_to_decimal(operands.get(5)?)?,
    })
}

fn decode_pdf_text_operands(encoding: Option<&Encoding<'_>>, operands: &[Object]) -> String {
    let mut out = String::new();
    for operand in operands {
        match operand {
            Object::String(bytes, _) => {
                if let Some(enc) = encoding {
                    if let Ok(decoded) = Document::decode_text(enc, bytes) {
                        out.push_str(&decoded);
                        continue;
                    }
                }
                out.push_str(&decode_win1252_lossy(bytes));
            }
            Object::Array(arr) => {
                out.push_str(&decode_pdf_text_operands(encoding, arr));
            }
            Object::Integer(kern) if *kern < -120 => {
                out.push(' ');
            }
            _ => {}
        }
    }
    out
}

fn extract_single_pdf_page(
    doc: &Document,
    page_number: u32,
    page_id: lopdf::ObjectId,
) -> AppResult<ExtractedPdfPage> {
    let content_bytes = doc
        .get_page_content_with_limit(page_id, MAX_PDF_PAGE_DECOMPRESSED_BYTES)
        .map_err(|_| {
            AppError::unprocessable(
                ErrorReason::UnsupportedStatementFormat,
                format!("Konten halaman PDF #{page_number} melebihi batas atau rusak"),
                None,
            )
        })?;

    let fonts = doc.get_page_fonts(page_id).unwrap_or_default();
    let mut encodings: BTreeMap<Vec<u8>, Encoding<'_>> = BTreeMap::new();
    for (name, font_dict) in fonts {
        if let Ok(enc) =
            font_dict.get_font_encoding_with_limit(doc, MAX_PDF_PAGE_DECOMPRESSED_BYTES)
        {
            encodings.insert(name, enc);
        }
    }

    let content = Content::decode(&content_bytes).map_err(|_| {
        AppError::unprocessable(
            ErrorReason::UnsupportedStatementFormat,
            format!("Stream konten halaman PDF #{page_number} tidak valid"),
            None,
        )
    })?;

    let mut spans = Vec::new();
    let mut ctm_stack: Vec<DecimalMatrix> = Vec::new();
    let mut ctm = DecimalMatrix::identity();
    let mut text_matrix = DecimalMatrix::identity();
    let mut line_matrix = DecimalMatrix::identity();
    let mut text_leading = Decimal::ZERO;
    let mut current_encoding: Option<&Encoding<'_>> = None;

    for op in &content.operations {
        match op.operator.as_ref() {
            "q" => ctm_stack.push(ctm),
            "Q" => {
                if let Some(prev) = ctm_stack.pop() {
                    ctm = prev;
                }
            }
            "cm" => {
                if let Some(m) = operands_to_matrix(&op.operands) {
                    ctm = m.multiply(ctm);
                }
            }
            "BT" => {
                text_matrix = DecimalMatrix::identity();
                line_matrix = DecimalMatrix::identity();
            }
            "Tf" => {
                if let Some(Ok(font_name)) = op.operands.first().map(Object::as_name) {
                    current_encoding = encodings.get(font_name);
                }
            }
            "TL" => {
                if let Some(leading) = op.operands.first().and_then(pdf_number_to_decimal) {
                    text_leading = leading;
                }
            }
            "Tm" => {
                if let Some(m) = operands_to_matrix(&op.operands) {
                    text_matrix = m;
                    line_matrix = m;
                }
            }
            "Td" | "TD" => {
                if let (Some(tx), Some(ty)) = (
                    op.operands.first().and_then(pdf_number_to_decimal),
                    op.operands.get(1).and_then(pdf_number_to_decimal),
                ) {
                    if op.operator == "TD" {
                        text_leading = -ty;
                    }
                    line_matrix = DecimalMatrix::translate(tx, ty).multiply(line_matrix);
                    text_matrix = line_matrix;
                }
            }
            "T*" => {
                line_matrix =
                    DecimalMatrix::translate(Decimal::ZERO, -text_leading).multiply(line_matrix);
                text_matrix = line_matrix;
            }
            "Tj" | "TJ" | "'" | "\"" => {
                if op.operator == "'" || op.operator == "\"" {
                    line_matrix = DecimalMatrix::translate(Decimal::ZERO, -text_leading)
                        .multiply(line_matrix);
                    text_matrix = line_matrix;
                }
                let text_operands = if op.operator == "\"" && op.operands.len() >= 3 {
                    &op.operands[2..]
                } else {
                    &op.operands[..]
                };
                let decoded = decode_pdf_text_operands(current_encoding, text_operands);
                let trimmed = decoded.trim();
                if !trimmed.is_empty() {
                    let effective = text_matrix.multiply(ctm);
                    spans.push(PositionedTextSpan {
                        page: page_number,
                        x: effective.e.round_dp(2),
                        y: effective.f.round_dp(2),
                        text: trimmed.to_string(),
                    });
                }
            }
            _ => {}
        }
    }

    let plain_text = if spans.is_empty() {
        doc.extract_text_with_limit(&[page_number], MAX_PDF_PAGE_DECOMPRESSED_BYTES)
            .unwrap_or_default()
    } else {
        spans
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };

    Ok(ExtractedPdfPage {
        page_number,
        spans,
        plain_text,
    })
}

fn extract_csv_in_memory(raw_bytes: &[u8]) -> AppResult<ExtractedCsv> {
    // 1. Reject known binary signatures and NUL bytes immediately.
    if FORBIDDEN_BINARY_SIGNATURES
        .iter()
        .any(|sig| raw_bytes.starts_with(sig))
        || raw_bytes.contains(&0x00)
    {
        return Err(AppError::unprocessable(
            ErrorReason::UnsupportedStatementFormat,
            "Format file tidak didukung. Unggah file mutasi PDF atau CSV bank yang valid",
            None,
        ));
    }

    // 2. Decode UTF-8 (stripping optional UTF-8 BOM) or fall back to Windows-1252 (KlikBCA/myBCA).
    let stripped = raw_bytes
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(raw_bytes);
    let raw_text = match std::str::from_utf8(stripped) {
        Ok(utf8) => utf8.to_string(),
        Err(_) => decode_win1252_lossy(stripped),
    };

    // 3. Verify printable CSV text structure (reject binary gibberish disguised as .csv).
    let has_control_garbage = raw_text
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'));
    let has_delimiter = raw_text.contains(',') || raw_text.contains(';');
    let lines: Vec<String> = raw_text
        .lines()
        .map(|line| line.trim_end_matches('\r').to_string())
        .filter(|line| !line.trim().is_empty())
        .collect();

    if has_control_garbage || !has_delimiter || lines.is_empty() {
        return Err(AppError::unprocessable(
            ErrorReason::UnsupportedStatementFormat,
            "File tidak dikenali sebagai mutasi PDF maupun CSV yang valid",
            None,
        ));
    }

    Ok(ExtractedCsv { raw_text, lines })
}

fn decode_win1252_lossy(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        let ch = if (0x80..=0x9F).contains(&b) {
            WIN1252_C1_MAP[usize::from(b - 0x80)]
        } else {
            char::from(b)
        };
        out.push(ch);
    }
    out
}
