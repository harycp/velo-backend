//! Bank Jago Pocket History ("Riwayat Transaksi Kantong") PDF Parser (`FIN-304`).
//!
//! Extracts the specific Pocket account number (`Nomor Kantong` / `Pocket Number`), holder name,
//! counterparty `Sumber/Tujuan`, transaction details, signed Indonesian `Jumlah`, and running `Saldo`.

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
            common::{
                classify_indonesian_tx_row, collapse_whitespace, collect_spans_in_box,
                extract_bank_and_account_hint, extract_signed_row_amounts, find_header_col_x,
                find_label_value_on_page, find_summary_id_amount, format_err, is_wib_time_text,
                matches_statement_markers, parse_dd_mon_yyyy, parse_flexible_period,
                require_parsed, sum_row_directions,
            },
            pdf_extractor::{ExtractedPdf, ExtractedPdfPage, ExtractedStatement},
            StatementParser,
        },
    },
};

#[derive(Debug, Clone, Copy)]
struct JagoColumns {
    source_x_min: Decimal,
    details_x_min: Decimal,
    amount_x_min: Decimal,
    saldo_x_min: Decimal,
    header_y: Decimal,
}

impl JagoColumns {
    fn from_page(page: &ExtractedPdfPage) -> Option<Self> {
        let header_y = page
            .spans
            .iter()
            .find(|s| {
                let u = s.text.trim().to_ascii_uppercase();
                (u.starts_with("TANGGAL") || u.starts_with("DATE")) && s.x < Decimal::from(110)
            })?
            .y;

        Some(Self {
            source_x_min: find_header_col_x(page, header_y, &["SUMBER", "SOURCE"], 125)
                - Decimal::from(10),
            details_x_min: find_header_col_x(
                page,
                header_y,
                &["RINCIAN", "DETAIL", "CATATAN"],
                260,
            ) - Decimal::from(10),
            amount_x_min: find_header_col_x(page, header_y, &["JUMLAH", "NOMINAL", "AMOUNT"], 390)
                - Decimal::from(15),
            saldo_x_min: find_header_col_x(page, header_y, &["SALDO", "BALANCE"], 480)
                - Decimal::from(15),
            header_y,
        })
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct JagoPdfParser;

impl StatementParser for JagoPdfParser {
    fn institution_code(&self) -> &'static str {
        "JAGO"
    }

    fn file_format(&self) -> StatementFileFormat {
        StatementFileFormat::Pdf
    }

    fn can_parse(&self, extracted: &ExtractedStatement) -> bool {
        matches_statement_markers(
            extracted,
            StatementFileFormat::Pdf,
            &["PT BANK JAGO", "BANK JAGO", "JAGO.COM", "KANTONG JAGO"],
            &[
                "NOMOR KANTONG",
                "NO. KANTONG",
                "POCKET NUMBER",
                "RIWAYAT TRANSAKSI",
                "SUMBER/TUJUAN",
            ],
        )
    }

    fn parse(&self, extracted: &ExtractedStatement) -> AppResult<ParsedStatement> {
        let pdf = require_parsed(
            extracted.as_pdf(),
            "Dokumen bukan file PDF Bank Jago yang valid",
        )?;
        let first_page = require_parsed(pdf.pages.first(), "PDF Bank Jago tidak memiliki halaman")?;

        let serial_number =
            find_label_value_on_page(first_page, &["No. Referensi", "Statement ID"])
                .map(|(_, v)| v);
        let pocket_number = find_label_value_on_page(
            first_page,
            &[
                "Nomor Kantong",
                "No. Kantong",
                "Pocket Number",
                "Nomor Rekening",
                "No. Rekening",
            ],
        )
        .and_then(|(_, val)| normalize_account_number(&val));
        let holder_name = find_label_value_on_page(
            first_page,
            &["Nama Pemilik", "Pemilik Kantong", "Account Holder", "Nama"],
        )
        .map(|(_, val)| val);

        let (_, period_raw) = require_parsed(
            find_label_value_on_page(first_page, &["Periode", "Period"]),
            "Periode mutasi Kantong Bank Jago tidak ditemukan",
        )?;
        let (period_start, period_end) = require_parsed(
            parse_flexible_period(&period_raw),
            format!("Format periode Bank Jago tidak dikenali: `{period_raw}`"),
        )?;

        let starting_balance = require_parsed(
            find_summary_id_amount(pdf, &["Saldo Awal", "Starting Balance"]),
            "Saldo Awal Kantong Bank Jago tidak ditemukan",
        )?;
        let ending_balance = require_parsed(
            find_summary_id_amount(pdf, &["Saldo Akhir", "Ending Balance"]),
            "Saldo Akhir Kantong Bank Jago tidak ditemukan",
        )?;
        let summary_in =
            find_summary_id_amount(pdf, &["Total Uang Masuk", "Uang Masuk", "Total Incoming"]);
        let summary_out =
            find_summary_id_amount(pdf, &["Total Uang Keluar", "Uang Keluar", "Total Outgoing"]);

        let rows = extract_jago_rows(pdf, starting_balance)?;
        let (sum_in, sum_out) = sum_row_directions(&rows);

        Ok(ParsedStatement {
            institution_code: self.institution_code().to_string(),
            file_format: StatementFileFormat::Pdf,
            serial_number,
            account_number: pocket_number,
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

fn extract_jago_rows(
    pdf: &ExtractedPdf,
    starting_balance: Decimal,
) -> AppResult<Vec<ParsedStatementRow>> {
    let mut rows = Vec::new();
    let mut prev_balance = starting_balance;
    let mut next_row_index: u32 = 1;

    for page in &pdf.pages {
        let Some(cols) = JagoColumns::from_page(page) else {
            continue;
        };

        let footer_top_y = page
            .spans
            .iter()
            .filter(|s| {
                s.y < cols.header_y && {
                    let u = s.text.to_ascii_uppercase();
                    u.starts_with("PT BANK JAGO") || u.starts_with("HALAMAN")
                }
            })
            .map(|s| s.y)
            .max()
            .unwrap_or(Decimal::from(35));

        let mut anchors: Vec<(Decimal, Date)> = page
            .spans
            .iter()
            .filter(|s| {
                s.x < cols.source_x_min
                    && s.y < cols.header_y - Decimal::from(4)
                    && s.y > footer_top_y
            })
            .filter_map(|s| {
                let tokens: Vec<&str> = s.text.split_whitespace().collect();
                if tokens.len() < 3 {
                    return None;
                }
                parse_dd_mon_yyyy(&format!("{} {} {}", tokens[0], tokens[1], tokens[2]))
                    .map(|d| (s.y, d))
            })
            .collect();
        anchors.sort_by_key(|a| std::cmp::Reverse(a.0));

        for (i, &(date_y, tx_date)) in anchors.iter().enumerate() {
            let y_top = date_y + Decimal::from(3);
            let y_bottom = anchors
                .get(i + 1)
                .map_or(footer_top_y, |&(ny, _)| ny + Decimal::from(3));

            let time_note = collect_spans_in_box(
                page,
                Decimal::ZERO,
                cols.source_x_min,
                date_y - Decimal::ONE,
                y_bottom,
            )
            .into_iter()
            .find(|s| is_wib_time_text(&s.text))
            .map(|s| collapse_whitespace(&s.text));

            let source_text = collapse_whitespace(
                &collect_spans_in_box(page, cols.source_x_min, cols.details_x_min, y_top, y_bottom)
                    .iter()
                    .map(|s| s.text.trim())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            let detail_text = collapse_whitespace(
                &collect_spans_in_box(page, cols.details_x_min, cols.amount_x_min, y_top, y_bottom)
                    .iter()
                    .map(|s| s.text.trim())
                    .collect::<Vec<_>>()
                    .join(" "),
            );

            let (direction, amount, end_balance) = extract_signed_row_amounts(
                page,
                date_y,
                cols.amount_x_min,
                cols.saldo_x_min,
                prev_balance,
                next_row_index,
                "Bank Jago",
            )?;

            let raw_description = match (source_text.is_empty(), detail_text.is_empty()) {
                (false, false) => format!("{source_text} | {detail_text}"),
                (false, true) => source_text.clone(),
                (true, false) => detail_text.clone(),
                (true, true) => String::new(),
            };

            let (counterparty_bank, counterparty_account) =
                extract_bank_and_account_hint(&raw_description);
            let (sub_type, is_micro_interest) =
                classify_indonesian_tx_row(&raw_description, direction);
            let counterparty_name =
                (!source_text.is_empty() && !is_micro_interest).then_some(source_text.clone());
            let cleaned_description = if source_text.is_empty() {
                detail_text
            } else {
                source_text
            };

            prev_balance = end_balance;
            rows.push(ParsedStatementRow {
                row_index: next_row_index,
                transaction_date: tx_date,
                posted_date: None,
                direction,
                amount,
                statement_end_balance: Some(end_balance),
                raw_description,
                cleaned_description,
                counterparty_name,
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
        return Err(format_err(
            "Tidak ada baris transaksi yang berhasil dibaca dari PDF Bank Jago",
        ));
    }

    Ok(rows)
}
