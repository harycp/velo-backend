//! BCA Rekening Tahapan PDF e-Statement Parser (`FIN-303`).
//!
//! Built from forensic analysis of authentic BCA `REKENING TAHAPAN` PDFs:
//! - Parses `en_US` amounts (`7,840,800.00` -> `Decimal`) and detects `OUTGOING` via trailing `DB`
//!   marker in `MUTASI` (absent = `INCOMING`).
//! - Preserves BCA's sparse `SALDO` layout (`None` on mid-day rows, `Some(saldo)` on the last
//!   transaction of each date) so [`crate::pkg::parser::checksum::verify`] reconstructs every
//!   intermediate `computed_end_balance` and validates each end-of-day checkpoint.
//! - Extracts true event date from `TANGGAL :DD/MM` inside `KETERANGAN` (`transaction_date` vs
//!   `posted_date`), bank switching codes (`SWITCHING CR DR 535`, `BIF TRANSFER DR 002`),
//!   Virtual Accounts (`12208/SHOPEEPAY`, `22222/TRAVELOKA`), refund codes (`RFNDVA`,
//!   `RFNDVA/ADMIN`), and `PAYROLL`.
//! - Extracts all 4 last-page footer checksums: `SALDO AWAL`, `MUTASI CR` (+ CR count),
//!   `MUTASI DB` (+ DB count), and `SALDO AKHIR`.

use rust_decimal::Decimal;
use time::{Date, Month};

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
            common::{
                collapse_whitespace, format_err, last_day_of_month, matches_statement_markers,
                parse_dd_mm, parse_en_us_amount, parse_month_name, require_parsed,
                resolve_date_in_period,
            },
            pdf_extractor::{
                ExtractedPdf, ExtractedPdfPage, ExtractedStatement, PositionedTextSpan,
            },
            StatementParser,
        },
    },
};

#[derive(Debug, Clone, Copy)]
struct BcaColumns {
    ket_left_x_min: Decimal,
    ket_right_x_min: Decimal,
    cbg_x_min: Decimal,
    mutasi_x_min: Decimal,
    saldo_x_min: Decimal,
    header_y: Decimal,
}

impl BcaColumns {
    fn from_page(page: &ExtractedPdfPage) -> Option<Self> {
        let header_y = page
            .spans
            .iter()
            .find(|s| s.text.eq_ignore_ascii_case("TANGGAL") && s.x < Decimal::from(80))?
            .y;

        let same_header_band = |s: &&PositionedTextSpan| (s.y - header_y).abs() <= Decimal::from(4);

        let cbg_x = page
            .spans
            .iter()
            .filter(same_header_band)
            .find(|s| s.text.eq_ignore_ascii_case("CBG"))
            .map_or(Decimal::from(308), |s| s.x);
        let mutasi_x = page
            .spans
            .iter()
            .filter(same_header_band)
            .find(|s| s.text.eq_ignore_ascii_case("MUTASI"))
            .map_or(Decimal::from(380), |s| s.x);
        let saldo_x = page
            .spans
            .iter()
            .filter(same_header_band)
            .find(|s| s.text.eq_ignore_ascii_case("SALDO"))
            .map_or(Decimal::from(500), |s| s.x);

        Some(Self {
            ket_left_x_min: Decimal::from(75),
            ket_right_x_min: Decimal::from(185),
            cbg_x_min: cbg_x - Decimal::from(12),
            mutasi_x_min: mutasi_x - Decimal::from(15),
            saldo_x_min: saldo_x - Decimal::from(20),
            header_y,
        })
    }
}

#[derive(Debug)]
struct BcaHeaderMeta {
    account_number: Option<String>,
    holder_name: Option<String>,
    period_start: Date,
    period_end: Date,
}

#[derive(Debug)]
struct BcaFooterSummary {
    starting_balance: Decimal,
    total_incoming: Decimal,
    incoming_count: Option<usize>,
    total_outgoing: Decimal,
    outgoing_count: Option<usize>,
    ending_balance: Decimal,
}

/// Enriched metadata parsed from BCA `KETERANGAN` lines (shared between `BcaPdfParser` & `BcaCsvParser`).
#[derive(Debug)]
pub(crate) struct BcaDescriptionMeta {
    pub transaction_date: Date,
    pub posted_date: Option<Date>,
    pub raw_description: String,
    pub cleaned_description: String,
    pub counterparty_name: Option<String>,
    pub counterparty_bank: Option<String>,
    pub counterparty_account: Option<String>,
    pub sub_type: Option<String>,
    pub notes: Option<String>,
    pub is_micro_interest: bool,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct BcaPdfParser;

impl StatementParser for BcaPdfParser {
    fn institution_code(&self) -> &'static str {
        "BCA"
    }

    fn file_format(&self) -> StatementFileFormat {
        StatementFileFormat::Pdf
    }

    fn can_parse(&self, extracted: &ExtractedStatement) -> bool {
        matches_statement_markers(
            extracted,
            StatementFileFormat::Pdf,
            &[
                "REKENING TAHAPAN",
                "BCA BERHAK SETIAP SAAT",
                "TAHAPAN XPRESI",
            ],
            &["NO. REKENING"],
        ) && extracted
            .full_text()
            .to_ascii_uppercase()
            .contains("MUTASI")
    }

    fn parse(&self, extracted: &ExtractedStatement) -> AppResult<ParsedStatement> {
        let pdf = require_parsed(extracted.as_pdf(), "Dokumen bukan file PDF BCA yang valid")?;
        let first_page = require_parsed(pdf.pages.first(), "PDF BCA tidak memiliki halaman")?;

        // 1. Extract account number, holder name, and statement month period from Page 1.
        let header = extract_header_meta(first_page)?;

        // 2. Extract 4-point footer checksums (SALDO AWAL, MUTASI CR+count, MUTASI DB+count, SALDO AKHIR).
        let footer = extract_footer_summary(pdf)?;

        // 3. Extract chronological rows across all pages, keeping sparse `SALDO` intact.
        let rows = extract_bca_rows(pdf, &header)?;

        Ok(ParsedStatement {
            institution_code: self.institution_code().to_string(),
            file_format: StatementFileFormat::Pdf,
            serial_number: None,
            account_number: header.account_number,
            holder_name: header.holder_name,
            period_start: header.period_start,
            period_end: header.period_end,
            starting_balance: footer.starting_balance,
            total_incoming: footer.total_incoming,
            total_outgoing: footer.total_outgoing,
            ending_balance: footer.ending_balance,
            expected_incoming_count: footer.incoming_count,
            expected_outgoing_count: footer.outgoing_count,
            rows,
        })
    }
}

fn find_right_value(page: &ExtractedPdfPage, label: &str) -> Option<(Decimal, String)> {
    let label_span = page
        .spans
        .iter()
        .find(|s| s.text.trim().eq_ignore_ascii_case(label))?;

    let value_span = page
        .spans
        .iter()
        .filter(|s| {
            s.x > label_span.x + Decimal::from(30)
                && (s.y - label_span.y).abs() <= Decimal::from(3)
                && s.text.trim() != ":"
        })
        .min_by_key(|s| s.x)?;

    Some((label_span.y, collapse_whitespace(&value_span.text)))
}

fn extract_header_meta(page: &ExtractedPdfPage) -> AppResult<BcaHeaderMeta> {
    let (acct_y, acct_raw) = require_parsed(
        find_right_value(page, "NO. REKENING"),
        "Nomor rekening BCA (NO. REKENING) tidak ditemukan",
    )?;
    let account_number = normalize_account_number(&acct_raw);

    // Holder name sits on the left column at the same vertical band as `NO. REKENING` (`±5pt`).
    let holder_name = page
        .spans
        .iter()
        .filter(|s| {
            s.x < Decimal::from(150)
                && (s.y - acct_y).abs() <= Decimal::from(5)
                && !s.text.to_ascii_uppercase().starts_with("KCP ")
                && !s.text.to_ascii_uppercase().starts_with("KCU ")
        })
        .min_by_key(|s| s.x)
        .map(|s| collapse_whitespace(&s.text));

    let (_, periode_raw) = require_parsed(
        find_right_value(page, "PERIODE"),
        "Periode mutasi BCA (PERIODE) tidak ditemukan",
    )?;
    let (period_start, period_end) = require_parsed(
        parse_bca_period(&periode_raw),
        format!("Format PERIODE BCA tidak dikenali: `{periode_raw}`"),
    )?;

    Ok(BcaHeaderMeta {
        account_number,
        holder_name,
        period_start,
        period_end,
    })
}

/// Parse `"OKTOBER 2026"` or `"OCTOBER 2026"` into `(YYYY-MM-01, YYYY-MM-last)`.
pub(crate) fn parse_bca_period(raw: &str) -> Option<(Date, Date)> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() != 2 {
        return None;
    }
    let month = parse_month_name(parts[0])?;
    let year: i32 = parts[1].parse().ok()?;
    let start = Date::from_calendar_date(year, month, 1).ok()?;
    let end = Date::from_calendar_date(year, month, last_day_of_month(year, month)).ok()?;
    Some((start, end))
}

fn extract_footer_summary(pdf: &ExtractedPdf) -> AppResult<BcaFooterSummary> {
    // Search from the last page backwards because BCA prints the 4-line summary footer at the end.
    for page in pdf.pages.iter().rev() {
        let saldo_awal_label = page.spans.iter().find(|s| {
            s.x >= Decimal::from(150) && s.text.trim().eq_ignore_ascii_case("SALDO AWAL")
        });
        let Some(awal_lbl) = saldo_awal_label else {
            continue;
        };

        let read_footer_line = |label: &str| -> Option<(Decimal, Option<usize>)> {
            let lbl = page.spans.iter().find(|s| {
                s.x >= Decimal::from(150)
                    && s.y <= awal_lbl.y + Decimal::from(2)
                    && s.text.trim().eq_ignore_ascii_case(label)
            })?;

            let mut vals: Vec<(Decimal, &str)> = page
                .spans
                .iter()
                .filter(|s| {
                    s.x > lbl.x + Decimal::from(30)
                        && (s.y - lbl.y).abs() <= Decimal::from(3)
                        && s.text.trim() != ":"
                })
                .map(|s| (s.x, s.text.trim()))
                .collect();
            vals.sort_by_key(|(x, _)| *x);

            let amount = parse_en_us_amount(vals.first()?.1)?;
            let count = vals.get(1).and_then(|(_, raw)| raw.parse::<usize>().ok());
            Some((amount, count))
        };

        let (starting_balance, _) = require_parsed(
            read_footer_line("SALDO AWAL"),
            "Nilai SALDO AWAL pada footer BCA tidak ditemukan",
        )?;
        let (total_incoming, incoming_count) = require_parsed(
            read_footer_line("MUTASI CR"),
            "Nilai MUTASI CR pada footer BCA tidak ditemukan",
        )?;
        let (total_outgoing, outgoing_count) = require_parsed(
            read_footer_line("MUTASI DB"),
            "Nilai MUTASI DB pada footer BCA tidak ditemukan",
        )?;
        let (ending_balance, _) = require_parsed(
            read_footer_line("SALDO AKHIR"),
            "Nilai SALDO AKHIR pada footer BCA tidak ditemukan",
        )?;

        return Ok(BcaFooterSummary {
            starting_balance,
            total_incoming,
            incoming_count,
            total_outgoing,
            outgoing_count,
            ending_balance,
        });
    }

    Err(format_err(
        "Ringkasan footer BCA (SALDO AWAL / MUTASI CR / MUTASI DB / SALDO AKHIR) tidak ditemukan",
    ))
}

fn extract_bca_rows(
    pdf: &ExtractedPdf,
    header: &BcaHeaderMeta,
) -> AppResult<Vec<ParsedStatementRow>> {
    let mut rows = Vec::new();
    let mut next_row_index: u32 = 1;

    for page in &pdf.pages {
        let Some(cols) = BcaColumns::from_page(page) else {
            continue;
        };

        // Footer top boundary: either `"SALDO AWAL"` footer block (`x >= 150`) or `"Bersambung..."`.
        let footer_top_y = page
            .spans
            .iter()
            .filter(|s| {
                s.y < cols.header_y
                    && ((s.x >= Decimal::from(150)
                        && s.text.trim().eq_ignore_ascii_case("SALDO AWAL"))
                        || s.text
                            .to_ascii_lowercase()
                            .starts_with("bersambung ke halaman"))
            })
            .map(|s| s.y)
            .max()
            .unwrap_or(Decimal::from(30));

        // 1. Collect all `DD/MM` anchors in the left date column.
        let mut anchors: Vec<(Decimal, u8, Month)> = page
            .spans
            .iter()
            .filter(|s| {
                s.x < cols.ket_left_x_min
                    && s.y < cols.header_y - Decimal::from(5)
                    && s.y > footer_top_y
            })
            .filter_map(|s| parse_dd_mm(&s.text).map(|(d, m)| (s.y, d, m)))
            .collect();
        anchors.sort_by_key(|a| std::cmp::Reverse(a.0));

        for (i, &(date_y, day, month)) in anchors.iter().enumerate() {
            let next_anchor_y = anchors.get(i + 1).map_or(footer_top_y, |&(ny, _, _)| ny);

            let y_top = date_y + Decimal::from(2);
            let y_bottom = next_anchor_y + Decimal::from(2);

            let mut left_spans: Vec<&PositionedTextSpan> = page
                .spans
                .iter()
                .filter(|s| {
                    s.x >= cols.ket_left_x_min
                        && s.x < cols.ket_right_x_min
                        && s.y <= y_top
                        && s.y > y_bottom
                })
                .collect();
            left_spans.sort_by(|a, b| b.y.cmp(&a.y).then_with(|| a.x.cmp(&b.x)));

            // Skip opening balance row (`01/10 | SALDO AWAL | ...`).
            if left_spans
                .first()
                .is_some_and(|s| s.text.trim().eq_ignore_ascii_case("SALDO AWAL"))
            {
                continue;
            }

            let mut right_spans: Vec<&PositionedTextSpan> = page
                .spans
                .iter()
                .filter(|s| {
                    s.x >= cols.ket_right_x_min
                        && s.x < cols.cbg_x_min
                        && s.y <= y_top
                        && s.y > y_bottom
                })
                .collect();
            right_spans.sort_by(|a, b| b.y.cmp(&a.y).then_with(|| a.x.cmp(&b.x)));

            let row_band = |s: &&PositionedTextSpan| (s.y - date_y).abs() <= Decimal::from(3);

            // Extract MUTASI amount + optional `DB` marker.
            let mut mutasi_spans: Vec<&PositionedTextSpan> = page
                .spans
                .iter()
                .filter(row_band)
                .filter(|s| s.x >= cols.mutasi_x_min && s.x < cols.saldo_x_min)
                .collect();
            mutasi_spans.sort_by_key(|s| s.x);

            let amount = require_parsed(
                mutasi_spans
                    .iter()
                    .find_map(|s| parse_en_us_amount(&s.text)),
                format!("Nominal MUTASI BCA tidak ditemukan pada baris #{next_row_index}"),
            )?;

            let is_debit = mutasi_spans
                .iter()
                .any(|s| s.text.trim().eq_ignore_ascii_case("DB"));
            let direction = if is_debit {
                StatementDirection::Outgoing
            } else {
                StatementDirection::Incoming
            };

            // Sparse SALDO: present only on the final transaction of a date (`None` on mid-day rows).
            let statement_end_balance = page
                .spans
                .iter()
                .filter(row_band)
                .filter(|s| s.x >= cols.saldo_x_min)
                .find_map(|s| parse_en_us_amount(&s.text));

            let book_date = require_parsed(
                resolve_date_in_period(day, month, header.period_start, header.period_end),
                format!("Tanggal buku BCA tidak valid pada baris #{next_row_index}"),
            )?;

            let left_lines: Vec<String> = left_spans
                .iter()
                .map(|s| collapse_whitespace(&s.text))
                .filter(|s| !s.is_empty())
                .collect();
            let right_lines: Vec<String> = right_spans
                .iter()
                .map(|s| collapse_whitespace(&s.text))
                .filter(|s| !s.is_empty())
                .collect();

            let desc = analyze_bca_description(
                book_date,
                header.period_start,
                header.period_end,
                &left_lines,
                &right_lines,
            );

            rows.push(ParsedStatementRow {
                row_index: next_row_index,
                transaction_date: desc.transaction_date,
                posted_date: desc.posted_date,
                direction,
                amount,
                statement_end_balance,
                raw_description: desc.raw_description,
                cleaned_description: desc.cleaned_description,
                counterparty_name: desc.counterparty_name,
                counterparty_bank: desc.counterparty_bank,
                counterparty_account: desc.counterparty_account,
                sub_type: desc.sub_type,
                notes: desc.notes,
                is_micro_interest: desc.is_micro_interest,
            });
            next_row_index += 1;
        }
    }

    Ok(rows)
}

/// Analyze BCA `KETERANGAN` lines (works identically for multi-column PDF spans and flat CSV text).
pub(crate) fn analyze_bca_description(
    book_date: Date,
    period_start: Date,
    period_end: Date,
    left_lines: &[String],
    right_lines: &[String],
) -> BcaDescriptionMeta {
    let mut all_tokens: Vec<String> = Vec::with_capacity(left_lines.len() + right_lines.len());
    for l in left_lines.iter().chain(right_lines.iter()) {
        let trimmed = l.trim();
        if !trimmed.is_empty() && trimmed != "-" {
            all_tokens.push(trimmed.to_string());
        }
    }

    let raw_description = collapse_whitespace(&all_tokens.join(" "));
    let upper = raw_description.to_ascii_uppercase();

    // 1. Extract real event date from `TANGGAL :DD/MM` (e.g. `16/10` on book date `17/10`).
    let (transaction_date, posted_date) = match extract_embedded_tanggal(&upper)
        .and_then(|(d, m)| resolve_date_in_period(d, m, period_start, period_end))
    {
        Some(event_date) if event_date != book_date => (event_date, Some(book_date)),
        _ => (book_date, None),
    };

    let primary_left = left_lines
        .first()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut sub_type = primary_left.clone();
    let mut counterparty_bank: Option<String> = None;
    let mut counterparty_name: Option<String> = None;
    let mut counterparty_account: Option<String> = None;
    let mut notes: Option<String> = None;

    // 2. Detect Virtual Account (`12208/SHOPEEPAY`, `22222/TRAVELOKA`, etc.).
    if let Some((va_prefix, va_merchant)) = extract_va_code_and_merchant(&raw_description) {
        counterparty_bank = Some(va_prefix);
        counterparty_name = Some(va_merchant);
        // Trailing customer/VA reference digits (e.g. `5174183150`, `776981432`)
        counterparty_account = right_lines
            .iter()
            .rev()
            .find(|l| l.len() >= 6 && l.chars().all(|c| c.is_ascii_digit()))
            .cloned();
    }

    // 3. Detect Refund VA (`RFNDVA/ADMIN` or `RFNDVA`).
    if upper.contains("RFNDVA/ADMIN") {
        sub_type = Some("RFNDVA/ADMIN".to_string());
    } else if upper.contains("RFNDVA") {
        sub_type = Some("RFNDVA".to_string());
    }

    // 4. Detect Payroll (`PAYROLL`) & LLG bank (`LLG-MANDIRI`).
    if upper.split_whitespace().any(|w| w == "PAYROLL") {
        sub_type = Some("PAYROLL".to_string());
        if let Some(llg) = upper
            .split_whitespace()
            .find(|w| w.starts_with("LLG-") && w.len() > 4)
        {
            counterparty_bank = Some(llg[4..].to_string());
        }
        if counterparty_name.is_none() {
            counterparty_name = extract_payroll_employer(right_lines, &raw_description);
        }
    }

    // 5. Detect Switching (`SWITCHING CR DR 535`) & BI-FAST (`BIF TRANSFER DR 002`).
    if counterparty_bank.is_none() {
        if let Some((bank_code, name)) = extract_switching_or_bifast(right_lines, &raw_description)
        {
            counterparty_bank = Some(bank_code);
            if counterparty_name.is_none() {
                counterparty_name = name;
            }
        }
    }

    // 6. Capture clean counterparty name for regular e-banking transfers (e.g. `AIRPAY INTERNATION`).
    if counterparty_name.is_none() {
        counterparty_name = right_lines
            .last()
            .filter(|l| {
                let t = l.trim();
                t.len() >= 3
                    && !t.starts_with('/')
                    && t.chars().any(|c| c.is_ascii_alphabetic())
                    && !t.contains('/')
            })
            .cloned();
    }

    // Store embedded reference date/notes for RFNDVA when helpful.
    if sub_type.as_deref().is_some_and(|s| s.starts_with("RFNDVA")) {
        notes = Some("Refund Virtual Account".to_string());
    }

    let is_micro_interest = primary_left
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case("BUNGA"))
        || (upper == "BUNGA");

    let cleaned_description = build_bca_cleaned_description(
        sub_type.as_deref(),
        counterparty_bank.as_deref(),
        counterparty_name.as_deref(),
        &raw_description,
    );

    BcaDescriptionMeta {
        transaction_date,
        posted_date,
        raw_description,
        cleaned_description,
        counterparty_name,
        counterparty_bank,
        counterparty_account,
        sub_type,
        notes,
        is_micro_interest,
    }
}

fn extract_embedded_tanggal(upper: &str) -> Option<(u8, Month)> {
    let idx = upper.find("TANGGAL")?;
    let rest = upper.get(idx + 7..)?.trim_start();
    let after_colon = rest.strip_prefix(':')?.trim_start();
    let token = after_colon.split_whitespace().next()?;
    parse_dd_mm(token)
}

fn extract_va_code_and_merchant(raw: &str) -> Option<(String, String)> {
    for token in raw.split_whitespace() {
        let Some((left, raw_right)) = token.split_once('/') else {
            continue;
        };
        let right = raw_right.trim_end_matches([',', ';', '.']);
        // BCA VA format: 4–6 digit company code + `/` + alphabetic merchant label (`12208/SHOPEEPAY`).
        // Explicitly excludes date/code prefixes like `1610/FTFVA/WS95271` or `2110/RFNDVA`.
        if (4..=6).contains(&left.len())
            && left.chars().all(|c| c.is_ascii_digit())
            && !right.is_empty()
            && !right.contains('/')
            && !matches!(
                right.to_ascii_uppercase().as_str(),
                "FTFVA" | "FTSCY" | "RFNDVA" | "ADMIN"
            )
            && right.chars().any(|c| c.is_ascii_alphabetic())
        {
            return Some((left.to_string(), right.to_string()));
        }
    }
    None
}

fn extract_payroll_employer(right_lines: &[String], raw: &str) -> Option<String> {
    if !right_lines.is_empty() {
        return right_lines
            .iter()
            .find(|l| {
                let u = l.to_ascii_uppercase();
                !u.starts_with("LLG-")
                    && u != "PAYROLL"
                    && u.chars().any(|c| c.is_ascii_alphabetic())
            })
            .cloned();
    }
    // Flat CSV fallback: text between `LLG-<BANK>` and `PAYROLL`.
    let upper = raw.to_ascii_uppercase();
    let p_idx = upper.find("PAYROLL")?;
    let before = raw[..p_idx].trim();
    let cleaned = before
        .split_whitespace()
        .skip_while(|w| {
            let wu = w.to_ascii_uppercase();
            wu == "KR" || wu == "OTOMATIS" || wu.starts_with("LLG-")
        })
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn extract_switching_or_bifast(
    right_lines: &[String],
    raw: &str,
) -> Option<(String, Option<String>)> {
    let words: Vec<&str> = raw.split_whitespace().collect();
    for (idx, &w) in words.iter().enumerate() {
        let wu = w.to_ascii_uppercase();
        if matches!(wu.as_str(), "DR" | "KE") {
            if let Some(&code) = words.get(idx + 1) {
                if code.len() == 3 && code.chars().all(|c| c.is_ascii_digit()) {
                    // Prefer structured PDF right_lines when available; fall back to trailing CSV words.
                    let name = if !right_lines.is_empty() {
                        right_lines
                            .iter()
                            .find(|l| {
                                let t = l.trim();
                                let tu = t.to_ascii_uppercase();
                                !tu.starts_with("DR ")
                                    && !tu.starts_with("KE ")
                                    && !tu.starts_with("BIF TRANSFER")
                                    && !t.starts_with('/')
                                    && t != code
                                    && t.chars().any(|c| c.is_ascii_alphabetic())
                            })
                            .cloned()
                    } else {
                        let tail: Vec<&str> = words
                            .get(idx + 2..)?
                            .iter()
                            .copied()
                            .take_while(|t| !t.starts_with('/'))
                            .collect();
                        if tail.is_empty() {
                            None
                        } else {
                            Some(tail.join(" "))
                        }
                    };
                    return Some((code.to_string(), name));
                }
            }
        }
    }
    None
}

fn build_bca_cleaned_description(
    sub_type: Option<&str>,
    bank: Option<&str>,
    name: Option<&str>,
    raw: &str,
) -> String {
    match (sub_type, bank, name) {
        (Some(st), Some(b), Some(n)) => format!("{st} {b}/{n}"),
        (Some(st), None, Some(n)) => format!("{st} - {n}"),
        (Some(st), Some(b), None) => format!("{st} {b}"),
        (Some(st), None, None) if raw.eq_ignore_ascii_case(st) => st.to_string(),
        _ => raw.chars().take(255).collect(),
    }
}
