//! Livin' by Mandiri e-Statement PDF Parser (`FIN-304`).
//!
//! Password-protected Livin' Mandiri PDFs (typically `DDMMYYYY` birth date) are decrypted strictly
//! in RAM by [`crate::pkg::parser::pdf_extractor::extract_statement`] (`SecretString` zeroized
//! immediately; missing password -> `ErrorReason::PdfPasswordRequired`, wrong password ->
//! `ErrorReason::InvalidPdfPassword`).

use rust_decimal::Decimal;
use time::Date;

use crate::{
    domain::{
        account::normalize_account_number,
        statement_import::{ParsedStatement, ParsedStatementRow, StatementFileFormat},
    },
    pkg::{
        error::payload::AppResult,
        parser::{
            common,
            pdf_extractor::{ExtractedPdf, ExtractedPdfPage, ExtractedStatement},
            StatementParser,
        },
    },
};

#[derive(Debug, Clone, Copy)]
struct MandiriColumns {
    desc_x_min: Decimal,
    nominal_x_min: Decimal,
    saldo_x_min: Decimal,
    header_y: Decimal,
}

impl MandiriColumns {
    fn from_page(page: &ExtractedPdfPage) -> Option<Self> {
        let header_y = page
            .spans
            .iter()
            .find(|s| {
                s.text.trim().to_ascii_uppercase().starts_with("TANGGAL")
                    && s.x < Decimal::from(120)
            })?
            .y;

        Some(Self {
            desc_x_min: common::find_header_col_x(page, header_y, &["KETERANGAN", "RINCIAN"], 130)
                - Decimal::from(12),
            nominal_x_min: common::find_header_col_x(
                page,
                header_y,
                &["NOMINAL", "JUMLAH", "MUTASI"],
                350,
            ) - Decimal::from(18),
            saldo_x_min: common::find_header_col_x(page, header_y, &["SALDO"], 460)
                - Decimal::from(18),
            header_y,
        })
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct MandiriPdfParser;

impl StatementParser for MandiriPdfParser {
    fn institution_code(&self) -> &'static str {
        "MANDIRI"
    }

    fn file_format(&self) -> StatementFileFormat {
        StatementFileFormat::Pdf
    }

    fn can_parse(&self, extracted: &ExtractedStatement) -> bool {
        common::matches_statement_markers(
            extracted,
            StatementFileFormat::Pdf,
            &[
                "LIVIN' BY MANDIRI",
                "LIVIN BY MANDIRI",
                "PT BANK MANDIRI",
                "E-STATEMENT MANDIRI",
            ],
            &["NO. REKENING", "NOMOR REKENING", "SALDO AWAL", "MUTASI"],
        )
    }

    fn parse(&self, extracted: &ExtractedStatement) -> AppResult<ParsedStatement> {
        let pdf = common::require_parsed(
            extracted.as_pdf(),
            "Dokumen bukan file PDF Livin' Mandiri yang valid",
        )?;
        let first_page = common::require_parsed(
            pdf.pages.first(),
            "PDF Livin' Mandiri tidak memiliki halaman",
        )?;

        let account_number = common::find_label_value_on_page(
            first_page,
            &["No. Rekening", "Nomor Rekening", "Account Number"],
        )
        .and_then(|(_, val)| normalize_account_number(&val));
        let holder_name =
            common::find_label_value_on_page(first_page, &["Nama Pemilik", "Nama", "Name"])
                .map(|(_, val)| val);

        let (_, period_raw) = common::require_parsed(
            common::find_label_value_on_page(first_page, &["Periode", "Period"]),
            "Periode mutasi Livin' Mandiri tidak ditemukan",
        )?;
        let (period_start, period_end) = common::require_parsed(
            common::parse_flexible_period(&period_raw),
            format!("Format periode Livin' Mandiri tidak dikenali: `{period_raw}`"),
        )?;

        let starting_balance = common::require_parsed(
            common::find_summary_id_amount(pdf, &["Saldo Awal", "Opening Balance"]),
            "Saldo Awal Livin' Mandiri tidak ditemukan",
        )?;
        let ending_balance = common::require_parsed(
            common::find_summary_id_amount(pdf, &["Saldo Akhir", "Closing Balance"]),
            "Saldo Akhir Livin' Mandiri tidak ditemukan",
        )?;
        let summary_in =
            common::find_summary_id_amount(pdf, &["Dana Masuk", "Total Kredit", "Mutasi Kredit"]);
        let summary_out =
            common::find_summary_id_amount(pdf, &["Dana Keluar", "Total Debit", "Mutasi Debit"]);

        let rows = extract_mandiri_rows(pdf, starting_balance)?;
        let (sum_in, sum_out) = common::sum_row_directions(&rows);

        Ok(ParsedStatement {
            institution_code: self.institution_code().to_string(),
            file_format: StatementFileFormat::Pdf,
            serial_number: None,
            account_number,
            holder_name,
            period_start,
            period_end,
            starting_balance,
            total_incoming: summary_in.unwrap_or(sum_in),
            total_outgoing: summary_out.unwrap_or(sum_out),
            ending_balance,
            expected_incoming_count: None,
            expected_outgoing_count: None,
            rows,
        })
    }
}

fn extract_mandiri_rows(
    pdf: &ExtractedPdf,
    starting_balance: Decimal,
) -> AppResult<Vec<ParsedStatementRow>> {
    let mut rows = Vec::new();
    let mut prev_balance = starting_balance;
    let mut next_row_index: u32 = 1;

    for page in &pdf.pages {
        let Some(cols) = MandiriColumns::from_page(page) else {
            continue;
        };

        let footer_top_y = page
            .spans
            .iter()
            .filter(|s| {
                s.y < cols.header_y && {
                    let u = s.text.to_ascii_uppercase();
                    u.starts_with("PT BANK MANDIRI")
                        || u.starts_with("CATATAN")
                        || u.starts_with("HALAMAN")
                }
            })
            .map(|s| s.y)
            .max()
            .unwrap_or(Decimal::from(35));

        let mut anchors: Vec<(Decimal, Date, Option<String>)> = page
            .spans
            .iter()
            .filter(|s| {
                s.x < cols.desc_x_min
                    && s.y < cols.header_y - Decimal::from(4)
                    && s.y > footer_top_y
            })
            .filter_map(|s| parse_mandiri_date_span(&s.text).map(|(d, t)| (s.y, d, t)))
            .collect();
        anchors.sort_by_key(|a| std::cmp::Reverse(a.0));

        for (i, (date_y, tx_date, inline_time)) in anchors.iter().enumerate() {
            let y_top = *date_y + Decimal::from(3);
            let y_bottom = anchors
                .get(i + 1)
                .map_or(footer_top_y, |(ny, _, _)| *ny + Decimal::from(3));

            let time_note = inline_time.clone().or_else(|| {
                common::collect_spans_in_box(
                    page,
                    Decimal::ZERO,
                    cols.desc_x_min,
                    *date_y - Decimal::ONE,
                    y_bottom,
                )
                .into_iter()
                .find(|s| common::is_wib_time_text(&s.text))
                .map(|s| common::collapse_whitespace(&s.text))
            });

            let desc_spans = common::collect_spans_in_box(
                page,
                cols.desc_x_min,
                cols.nominal_x_min,
                y_top,
                y_bottom,
            );
            let raw_description = common::collapse_whitespace(
                &desc_spans
                    .iter()
                    .map(|s| s.text.trim())
                    .collect::<Vec<_>>()
                    .join(" "),
            );

            let (direction, amount, end_balance) = common::extract_signed_row_amounts(
                page,
                *date_y,
                cols.nominal_x_min,
                cols.saldo_x_min,
                prev_balance,
                next_row_index,
                "Livin' Mandiri",
            )?;

            let (sub_type, is_micro_interest) =
                common::classify_indonesian_tx_row(&raw_description, direction);
            let (counterparty_bank, counterparty_account) =
                common::extract_bank_and_account_hint(&raw_description);

            prev_balance = end_balance;
            rows.push(ParsedStatementRow {
                row_index: next_row_index,
                transaction_date: *tx_date,
                posted_date: None,
                direction,
                amount,
                statement_end_balance: Some(end_balance),
                cleaned_description: raw_description.clone(),
                raw_description,
                counterparty_name: None,
                counterparty_bank,
                counterparty_account,
                sub_type,
                notes: time_note,
                is_micro_interest,
            });
            next_row_index += 1;
        }
    }

    if rows.is_empty() {
        return Err(common::format_err(
            "Tidak ada baris transaksi yang berhasil dibaca dari PDF Livin' Mandiri",
        ));
    }

    Ok(rows)
}

fn parse_mandiri_date_span(raw: &str) -> Option<(Date, Option<String>)> {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    if tokens.len() < 3 {
        return None;
    }
    let date = common::parse_dd_mon_yyyy(&format!("{} {} {}", tokens[0], tokens[1], tokens[2]))?;
    let trailing = (tokens.len() > 3)
        .then(|| tokens[3..].join(" "))
        .filter(|rest| common::is_wib_time_text(rest));
    Some((date, trailing))
}
