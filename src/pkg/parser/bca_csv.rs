//! BCA KlikBCA / myBCA CSV Statement Parser (`FIN-303`).
//!
//! Supports both UTF-8 (with or without BOM) and Windows-1252 encoded CSV exports decoded by
//! [`crate::pkg::parser::pdf_extractor::extract_statement`], both comma `,` and semicolon `;`
//! delimiters, 5-column (`Tanggal,Keterangan,Cabang,Jumlah,Saldo`) and 6-column
//! (`Tanggal,Keterangan,Cabang,Jumlah,Tipe,Saldo`) layouts, leading Excel quote escapes
//! (`'17/10/2026`, `'5776733829`), sparse `Saldo` cells, and KlikBCA/myBCA summary footers.

use rust_decimal::Decimal;
use time::Date;

use crate::{
    domain::{
        account::normalize_account_number,
        statement_import::{
            ParsedStatement, ParsedStatementRow, StatementDirection, StatementFileFormat,
        },
    },
    pkg::{
        error::payload::AppResult,
        parser::{
            bca_pdf::{analyze_bca_description, parse_bca_period},
            common::{
                collapse_whitespace, format_err, parse_dd_mm, parse_dd_mm_yyyy, parse_en_us_amount,
                require_parsed, resolve_date_in_period,
            },
            pdf_extractor::ExtractedStatement,
            StatementParser,
        },
    },
};

#[derive(Debug, Default, Clone, Copy)]
pub struct BcaCsvParser;

impl StatementParser for BcaCsvParser {
    fn institution_code(&self) -> &'static str {
        "BCA"
    }

    fn file_format(&self) -> StatementFileFormat {
        StatementFileFormat::Csv
    }

    fn can_parse(&self, extracted: &ExtractedStatement) -> bool {
        if extracted.file_format != StatementFileFormat::Csv {
            return false;
        }
        let upper = extracted.full_text().to_ascii_uppercase();
        let has_header = upper.contains("TANGGAL TRANSAKSI")
            || (upper.contains("TANGGAL")
                && upper.contains("KETERANGAN")
                && (upper.contains("JUMLAH") || upper.contains("MUTASI")));
        let has_bca_marker = upper.contains("INFORMASI REKENING")
            || upper.contains("NO. REKENING")
            || upper.contains("SALDO AWAL")
            || upper.contains("CABANG")
            || upper.contains("CBG");
        has_header && has_bca_marker
    }

    fn parse(&self, extracted: &ExtractedStatement) -> AppResult<ParsedStatement> {
        let csv = require_parsed(extracted.as_csv(), "Dokumen bukan file CSV BCA yang valid")?;

        // 1. Locate the transaction table header row and detect delimiter (`,` or `;`).
        let (header_idx, delimiter) = require_parsed(
            find_table_header(&csv.lines),
            "Header kolom CSV BCA (Tanggal/Keterangan/Jumlah/Saldo) tidak ditemukan",
        )?;

        // 2. Parse metadata lines above the table header (`No. rekening`, `Nama`, `Periode`).
        let mut account_number: Option<String> = None;
        let mut holder_name: Option<String> = None;
        let mut period_range: Option<(Date, Date)> = None;

        for line in &csv.lines[..header_idx] {
            let fields = parse_csv_line(line, delimiter);
            let Some(label) = fields.first().map(|s| s.trim().to_ascii_uppercase()) else {
                continue;
            };
            let value = extract_meta_value(&fields);
            if label.contains("NO. REKENING") || label.contains("NO REKENING") {
                if let Some(v) = value {
                    account_number = normalize_account_number(&v);
                }
            } else if label == "NAMA" || label.starts_with("NAMA ") {
                holder_name = value.filter(|v| !v.is_empty());
            } else if label.starts_with("PERIODE") {
                if let Some(v) = value {
                    period_range = parse_csv_period(&v);
                }
            }
        }

        // 3. Parse transaction rows and footer summary lines below the table header.
        struct RawCsvRow {
            book_date: Date,
            description: String,
            direction: StatementDirection,
            amount: Decimal,
            balance: Option<Decimal>,
        }

        let mut raw_rows: Vec<RawCsvRow> = Vec::new();
        let mut footer_starting: Option<Decimal> = None;
        let mut footer_incoming: Option<Decimal> = None;
        let mut footer_outgoing: Option<Decimal> = None;
        let mut footer_ending: Option<Decimal> = None;

        for line in &csv.lines[header_idx + 1..] {
            let fields = parse_csv_line(line, delimiter);
            if fields.is_empty() {
                continue;
            }
            let first_upper = fields[0]
                .trim()
                .trim_start_matches('\'')
                .to_ascii_uppercase();
            if first_upper.is_empty() {
                continue;
            }

            if first_upper.starts_with("SALDO AWAL") {
                footer_starting = extract_last_en_us_amount(&fields);
                continue;
            }
            if first_upper.starts_with("MUTASI KREDIT")
                || first_upper.starts_with("TOTAL KREDIT")
                || first_upper.starts_with("MUTASI CR")
            {
                footer_incoming = extract_last_en_us_amount(&fields);
                continue;
            }
            if first_upper.starts_with("MUTASI DEBET")
                || first_upper.starts_with("MUTASI DEBIT")
                || first_upper.starts_with("TOTAL DEBET")
                || first_upper.starts_with("TOTAL DEBIT")
                || first_upper.starts_with("MUTASI DB")
            {
                footer_outgoing = extract_last_en_us_amount(&fields);
                continue;
            }
            if first_upper.starts_with("SALDO AKHIR") {
                footer_ending = extract_last_en_us_amount(&fields);
                continue;
            }
            // Skip unsettled KlikBCA `PEND` rows (excluded from official `Saldo Akhir`).
            if first_upper == "PEND" {
                continue;
            }

            let book_date = parse_csv_row_date(&first_upper, period_range)?;
            let description = fields.get(1).map_or("", String::as_str).trim().to_string();
            let (direction, amount, balance) = parse_csv_amount_and_balance(&fields)?;

            raw_rows.push(RawCsvRow {
                book_date,
                description,
                direction,
                amount,
                balance,
            });
        }

        // 4. Derive period bounds when header omitted `Periode`.
        let (period_start, period_end) = match period_range {
            Some(pair) => pair,
            None => {
                let first_d = require_parsed(
                    raw_rows.first().map(|r| r.book_date),
                    "Periode dan baris transaksi CSV BCA tidak ditemukan",
                )?;
                let last_d = raw_rows.last().map_or(first_d, |r| r.book_date);
                (first_d.min(last_d), first_d.max(last_d))
            }
        };

        // 5. Enrich descriptions and construct `ParsedStatementRow` entries.
        let mut rows = Vec::with_capacity(raw_rows.len());
        let mut computed_in = Decimal::ZERO;
        let mut computed_out = Decimal::ZERO;

        for (idx, raw_row) in raw_rows.into_iter().enumerate() {
            match raw_row.direction {
                StatementDirection::Incoming => computed_in += raw_row.amount,
                StatementDirection::Outgoing => computed_out += raw_row.amount,
            }
            let row_index = u32::try_from(idx + 1).unwrap_or(u32::MAX);
            let desc_vec = [raw_row.description];
            let meta = analyze_bca_description(
                raw_row.book_date,
                period_start,
                period_end,
                &desc_vec,
                &[],
            );
            rows.push(ParsedStatementRow {
                row_index,
                transaction_date: meta.transaction_date,
                posted_date: meta.posted_date,
                direction: raw_row.direction,
                amount: raw_row.amount,
                statement_end_balance: raw_row.balance,
                raw_description: meta.raw_description,
                cleaned_description: meta.cleaned_description,
                counterparty_name: meta.counterparty_name,
                counterparty_bank: meta.counterparty_bank,
                counterparty_account: meta.counterparty_account,
                sub_type: meta.sub_type,
                notes: meta.notes,
                is_micro_interest: meta.is_micro_interest,
            });
        }

        let starting_balance = require_parsed(
            footer_starting.or_else(|| infer_starting_balance(&rows)),
            "Saldo awal (Saldo Awal) tidak ditemukan pada CSV BCA",
        )?;
        let total_incoming = footer_incoming.unwrap_or(computed_in);
        let total_outgoing = footer_outgoing.unwrap_or(computed_out);
        let ending_balance = require_parsed(
            footer_ending.or_else(|| rows.last().and_then(|r| r.statement_end_balance)),
            "Saldo akhir (Saldo Akhir) tidak ditemukan pada CSV BCA",
        )?;

        Ok(ParsedStatement {
            institution_code: self.institution_code().to_string(),
            file_format: StatementFileFormat::Csv,
            serial_number: None,
            account_number,
            holder_name,
            period_start,
            period_end,
            starting_balance,
            total_incoming,
            total_outgoing,
            ending_balance,
            expected_incoming_count: None,
            expected_outgoing_count: None,
            rows,
        })
    }
}

fn find_table_header(lines: &[String]) -> Option<(usize, char)> {
    for (idx, line) in lines.iter().enumerate() {
        let upper = line.to_ascii_uppercase();
        if upper.contains("TANGGAL")
            && upper.contains("KETERANGAN")
            && (upper.contains("JUMLAH") || upper.contains("MUTASI"))
        {
            let delim = if line.matches(';').count() > line.matches(',').count() {
                ';'
            } else {
                ','
            };
            return Some((idx, delim));
        }
    }
    None
}

/// RFC-4180 compliant single-line CSV parser supporting quoted fields and `""` escaped quotes.
fn parse_csv_line(line: &str, delimiter: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current.push(ch);
            }
        } else if ch == '"' && current.trim().is_empty() {
            current.clear();
            in_quotes = true;
        } else if ch == delimiter {
            fields.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    fields.push(current.trim().to_string());
    fields
}

fn extract_meta_value(fields: &[String]) -> Option<String> {
    fields
        .iter()
        .skip(1)
        .map(|s| s.trim().trim_start_matches('\'').trim())
        .find(|s| !s.is_empty() && *s != ":" && *s != "=")
        .map(collapse_whitespace)
}

fn extract_last_en_us_amount(fields: &[String]) -> Option<Decimal> {
    fields
        .iter()
        .skip(1)
        .rev()
        .find_map(|s| parse_en_us_amount(s.trim().trim_start_matches('\'')))
}

fn parse_csv_period(raw: &str) -> Option<(Date, Date)> {
    // Format A: `"01/10/2026 - 31/10/2026"` or `"01/10/2026 s/d 31/10/2026"`
    let normalized = raw.replace("s/d", "-").replace("to", "-");
    if let Some((left, right)) = normalized.split_once('-') {
        if let (Some(start), Some(end)) = (parse_dd_mm_yyyy(left), parse_dd_mm_yyyy(right)) {
            return Some((start, end));
        }
    }
    // Format B: `"OKTOBER 2026"`
    parse_bca_period(raw)
}

fn parse_csv_row_date(raw: &str, period_range: Option<(Date, Date)>) -> AppResult<Date> {
    if let Some(full) = parse_dd_mm_yyyy(raw) {
        return Ok(full);
    }
    if let (Some((day, month)), Some((start, end))) = (parse_dd_mm(raw), period_range) {
        if let Some(resolved) = resolve_date_in_period(day, month, start, end) {
            return Ok(resolved);
        }
    }
    Err(format_err(format!(
        "Format tanggal baris CSV BCA tidak dikenali: `{raw}`"
    )))
}

fn parse_csv_amount_and_balance(
    fields: &[String],
) -> AppResult<(StatementDirection, Decimal, Option<Decimal>)> {
    // Supported layouts:
    // 5 columns: [Tanggal, Keterangan, Cabang, "14,000.00 DB", "18,551.00"]
    // 6 columns: [Tanggal, Keterangan, Cabang, "14,000.00", "DB", "18,551.00"]
    if fields.len() < 4 {
        return Err(format_err(
            "Jumlah kolom baris CSV BCA kurang dari minimum 4 kolom",
        ));
    }

    let raw_amount_cell = fields[3].trim().trim_start_matches('\'');
    let next_cell = fields
        .get(4)
        .map_or("", String::as_str)
        .trim()
        .trim_start_matches('\'');

    let (direction, amount_str, balance_cell) =
        if next_cell.eq_ignore_ascii_case("DB") || next_cell.eq_ignore_ascii_case("CR") {
            let dir = if next_cell.eq_ignore_ascii_case("DB") {
                StatementDirection::Outgoing
            } else {
                StatementDirection::Incoming
            };
            let bal = fields.get(5).map_or("", String::as_str).trim();
            (dir, raw_amount_cell, bal)
        } else {
            let parts: Vec<&str> = raw_amount_cell.split_whitespace().collect();
            let dir = if parts.iter().any(|p| p.eq_ignore_ascii_case("DB")) {
                StatementDirection::Outgoing
            } else {
                StatementDirection::Incoming
            };
            let amt_tok = parts
                .iter()
                .find(|p| !p.eq_ignore_ascii_case("DB") && !p.eq_ignore_ascii_case("CR"))
                .copied()
                .unwrap_or("");
            (dir, amt_tok, next_cell)
        };

    let amount = require_parsed(
        parse_en_us_amount(amount_str),
        format!("Nominal transaksi CSV BCA tidak valid: `{amount_str}`"),
    )?;

    let clean_bal = balance_cell.trim().trim_start_matches('\'');
    let balance = if clean_bal.is_empty() || clean_bal == "-" {
        None
    } else {
        Some(require_parsed(
            parse_en_us_amount(clean_bal),
            format!("Saldo baris CSV BCA tidak valid: `{clean_bal}`"),
        )?)
    };

    Ok((direction, amount, balance))
}

fn infer_starting_balance(rows: &[ParsedStatementRow]) -> Option<Decimal> {
    let first = rows.first()?;
    let end_bal = first.statement_end_balance?;
    match first.direction {
        StatementDirection::Incoming => Some(end_bal - first.amount),
        StatementDirection::Outgoing => Some(end_bal + first.amount),
    }
}
