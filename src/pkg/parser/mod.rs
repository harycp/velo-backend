//! Pluggable Multi-Bank Statement Parser Framework (`FIN-301`).
//!
//! Pipeline:
//! `raw_bytes + Option<SecretString>`
//!   -> [`pdf_extractor::extract_statement`] (10 MiB limit, magic bytes, SHA-256, in-RAM decrypt &
//!      zeroize, `<= 100` pages, Decimal coordinates)
//!   -> [`StatementParser`] dispatch (`can_parse` + `parse`)
//!   -> [`checksum::verify`] (Mathematical Checksum Gate + deterministic SHA-256 fingerprints)
//!   -> [`VerifiedStatement`]

pub mod bca_csv;
pub mod bca_pdf;
pub mod checksum;
pub mod common;
pub mod fingerprint;
pub mod jago_pdf;
pub mod mandiri_pdf;
pub mod pdf_extractor;
pub mod seabank_pdf;

use secrecy::SecretString;

use crate::{
    domain::statement_import::{ParsedStatement, StatementFileFormat, VerifiedStatement},
    pkg::{
        error::{
            payload::{AppError, AppResult},
            reason::ErrorReason,
        },
        parser::pdf_extractor::ExtractedStatement,
    },
};

/// Contract implemented by every bank statement adapter (`SeaBankPdfParser`, `BcaPdfParser`,
/// `BcaCsvParser`, `MandiriPdfParser`, `JagoPdfParser`).
pub trait StatementParser: Send + Sync {
    /// Canonical institution code (matches `institutions.code`, e.g., `"SEABANK"`, `"BCA"`).
    fn institution_code(&self) -> &'static str;

    /// File format handled by this adapter (`Pdf` or `Csv`).
    fn file_format(&self) -> StatementFileFormat;

    /// Deterministic probe checking whether this adapter owns the extracted statement.
    fn can_parse(&self, extracted: &ExtractedStatement) -> bool;

    /// Parse extracted pages/lines into the unified `ParsedStatement` structure.
    fn parse(&self, extracted: &ExtractedStatement) -> AppResult<ParsedStatement>;
}

/// Ordered registry of bank statement parsers that executes the full Zero-Retention ingestion
/// and Mathematical Checksum Gate.
#[derive(Default)]
pub struct StatementParserRegistry {
    parsers: Vec<Box<dyn StatementParser>>,
}

impl StatementParserRegistry {
    #[must_use]
    pub fn new(parsers: Vec<Box<dyn StatementParser>>) -> Self {
        Self { parsers }
    }

    /// Build a registry pre-loaded with all built-in Indonesian bank statement adapters.
    #[must_use]
    pub fn with_default_parsers() -> Self {
        Self::new(vec![
            Box::new(seabank_pdf::SeaBankPdfParser),
            Box::new(bca_pdf::BcaPdfParser),
            Box::new(bca_csv::BcaCsvParser),
            Box::new(mandiri_pdf::MandiriPdfParser),
            Box::new(jago_pdf::JagoPdfParser),
        ])
    }

    pub fn register(&mut self, parser: Box<dyn StatementParser>) {
        self.parsers.push(parser);
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.parsers.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.parsers.is_empty()
    }

    /// Execute the end-to-end Zero-Retention extraction, parser dispatch, and Mathematical
    /// Checksum verification strictly in memory.
    pub fn parse_and_verify(
        &self,
        raw_bytes: &[u8],
        filename: &str,
        pdf_password: Option<SecretString>,
    ) -> AppResult<VerifiedStatement> {
        // 1. Validate size, magic bytes, SHA-256, in-RAM decryption, and page limit.
        let extracted = pdf_extractor::extract_statement(raw_bytes, filename, pdf_password)?;

        // 2. Match against registered bank statement adapters by format + signature.
        let parser = self
            .parsers
            .iter()
            .find(|p| p.file_format() == extracted.file_format && p.can_parse(&extracted))
            .ok_or_else(|| {
                AppError::unprocessable(
                    ErrorReason::UnsupportedStatementFormat,
                    "Format mutasi bank ini belum dikenali atau belum didukung",
                    None,
                )
            })?;

        // 3. Parse into unified `ParsedStatement`.
        let parsed = parser.parse(&extracted)?;

        // 4. Enforce Mathematical Checksum Gate and generate deterministic fingerprints.
        checksum::verify(parsed, extracted.file_sha256)
    }
}
