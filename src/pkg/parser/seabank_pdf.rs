//! SeaBank Indonesia PDF e-Statement Parser (`FIN-302`).
//!
//! Built from forensic analysis of authentic multi-page SeaBank PDF statements:
//! - Extracts `S/N`, account holder name, `SEABANK ACCOUNT` number, period (`DD MON YYYY to DD MON YYYY`),
//!   and the `ACCOUNT SUMMARY` (`STARTING BALANCE`, `TOTAL OUTGOING`, `TOTAL INCOMING`, `ENDING BALANCE`).
//! - Parses Indonesian thousands-dot amounts (`6.925.828` -> `Decimal`) with zero float arithmetic.
//! - Determines `OUTGOING` vs `INCOMING` via column X coordinates **reinforced** by running-balance
//!   delta proof (`prev_balance -/+ amount == end_balance`).
//! - Smartly decomposes multi-line `TRANSACTION` cells into merchant/counterparty name, counterparty
//!   bank & account (`JAGO 108795588359`, `BCA 5776733829`, `GoPay 085174183150`), sub-type
//!   (`Payment`, `Transfer`, `Interest`, `Cash Withdrawal`, `Top Up - eWallet`), trailing notes
//!   (`ShopeePay / Payment / Spotify`), and sub-type-less rows (`Others`).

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
        error::{
            payload::{AppError, AppResult, FieldViolation},
            reason::ErrorReason,
        },
        parser::{
            common::{
                collapse_whitespace, format_err, matches_statement_markers, parse_dd_mon,
                parse_dd_mon_yyyy, parse_id_amount, require_parsed, resolve_date_in_period,
            },
            pdf_extractor::{
                ExtractedPdf, ExtractedPdfPage, ExtractedStatement, PositionedTextSpan,
            },
            StatementParser,
        },
    },
};

/// Known SeaBank transaction sub-type labels printed inside the `TRANSACTION` cell.
const SEABANK_SUB_TYPES: &[&str] = &[
    "Payment",
    "Transfer",
    "Interest",
    "Cash Withdrawal",
    "Top Up - eWallet",
    "Top Up",
    "Direct Debit",
    "Refund",
    "Admin Fee",
    "Tax",
    "Adjustment",
    "Fee",
];

#[derive(Debug, Clone, Copy)]
struct SeaBankColumns {
    tx_x_min: Decimal,
    outgoing_x_min: Decimal,
    incoming_x_min: Decimal,
    end_balance_x_min: Decimal,
    header_y: Decimal,
}

impl SeaBankColumns {
    fn from_page(page: &ExtractedPdfPage) -> Option<Self> {
        let header_y = page
            .spans
            .iter()
            .find(|s| s.text.eq_ignore_ascii_case("DATE") && s.x < Decimal::from(100))?
            .y;

        let same_header_band = |s: &&PositionedTextSpan| (s.y - header_y).abs() <= Decimal::from(4);

        let tx_x = page
            .spans
            .iter()
            .filter(same_header_band)
            .find(|s| s.text.eq_ignore_ascii_case("TRANSACTION"))
            .map_or(Decimal::from(148), |s| s.x);
        let out_x = page
            .spans
            .iter()
            .filter(same_header_band)
            .find(|s| s.text.eq_ignore_ascii_case("OUTGOING"))
            .map_or(Decimal::from(285), |s| s.x);
        let in_x = page
            .spans
            .iter()
            .filter(same_header_band)
            .find(|s| s.text.eq_ignore_ascii_case("INCOMING"))
            .map_or(Decimal::from(388), |s| s.x);
        let end_x = page
            .spans
            .iter()
            .filter(same_header_band)
            .find(|s| s.text.eq_ignore_ascii_case("END BALANCE"))
            .map_or(Decimal::from(474), |s| s.x);

        Some(Self {
            tx_x_min: tx_x - Decimal::from(20),
            outgoing_x_min: out_x - Decimal::from(20),
            incoming_x_min: in_x - Decimal::from(20),
            end_balance_x_min: end_x - Decimal::from(20),
            header_y,
        })
    }
}

#[derive(Debug)]
struct SeaBankMetadata {
    serial_number: Option<String>,
    account_number: Option<String>,
    holder_name: Option<String>,
    period_start: Date,
    period_end: Date,
    starting_balance: Decimal,
    total_outgoing: Decimal,
    total_incoming: Decimal,
    ending_balance: Decimal,
}

#[derive(Debug)]
struct ParsedSeaBankCell {
    raw_description: String,
    cleaned_description: String,
    counterparty_name: Option<String>,
    counterparty_bank: Option<String>,
    counterparty_account: Option<String>,
    sub_type: Option<String>,
    notes: Option<String>,
    is_micro_interest: bool,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SeaBankPdfParser;

impl StatementParser for SeaBankPdfParser {
    fn institution_code(&self) -> &'static str {
        "SEABANK"
    }

    fn file_format(&self) -> StatementFileFormat {
        StatementFileFormat::Pdf
    }

    fn can_parse(&self, extracted: &ExtractedStatement) -> bool {
        matches_statement_markers(
            extracted,
            StatementFileFormat::Pdf,
            &[
                "SEABANK ACCOUNT",
                "PT BANK SEABANK INDONESIA",
                "CS@SEABANK.CO.ID",
            ],
            &["ACCOUNT SUMMARY", "SAVINGS - TRANSACTION DETAILS"],
        )
    }

    fn parse(&self, extracted: &ExtractedStatement) -> AppResult<ParsedStatement> {
        let pdf = require_parsed(
            extracted.as_pdf(),
            "Dokumen bukan file PDF SeaBank yang valid",
        )?;
        let first_page = require_parsed(pdf.pages.first(), "PDF SeaBank tidak memiliki halaman")?;

        // 1. Extract statement header, account identity, period range, and ACCOUNT SUMMARY balances.
        let meta = extract_metadata(first_page)?;

        // 2. Walk every page in chronological order to extract & validate all transaction rows.
        let rows = extract_all_rows(pdf, &meta)?;

        Ok(ParsedStatement {
            institution_code: self.institution_code().to_string(),
            file_format: StatementFileFormat::Pdf,
            serial_number: meta.serial_number,
            account_number: meta.account_number,
            holder_name: meta.holder_name,
            period_start: meta.period_start,
            period_end: meta.period_end,
            starting_balance: meta.starting_balance,
            total_incoming: meta.total_incoming,
            total_outgoing: meta.total_outgoing,
            ending_balance: meta.ending_balance,
            expected_incoming_count: None,
            expected_outgoing_count: None,
            rows,
        })
    }
}

fn extract_metadata(page: &ExtractedPdfPage) -> AppResult<SeaBankMetadata> {
    let serial_number = page.spans.iter().find_map(|s| {
        s.text
            .strip_prefix("S/N ")
            .or_else(|| s.text.strip_prefix("S/N:"))
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    });

    let account_span = page
        .spans
        .iter()
        .find(|s| s.text.to_ascii_uppercase().starts_with("SEABANK ACCOUNT"));

    let account_number = account_span.and_then(|s| {
        let after_colon = s.text.split_once(':').map_or(s.text.as_str(), |(_, r)| r);
        normalize_account_number(after_colon)
    });

    // Holder name sits on the left header block (`x < 120`) directly above `SEABANK ACCOUNT:`.
    let holder_name = account_span.and_then(|acct| {
        page.spans
            .iter()
            .filter(|s| {
                s.x < Decimal::from(120)
                    && s.y > acct.y
                    && s.y < Decimal::from(795)
                    && !s.text.to_ascii_uppercase().contains("BANK STATEMENT")
            })
            .min_by_key(|s| s.y - acct.y)
            .map(|s| collapse_whitespace(&s.text))
    });

    // Period range: `"01 OCT 2026 to 31 OCT 2026"`.
    let (period_start, period_end) = require_parsed(
        page.spans
            .iter()
            .find_map(|s| parse_seabank_period(&s.text)),
        "Rentang periode mutasi SeaBank tidak ditemukan pada halaman pertama",
    )?;

    // ACCOUNT SUMMARY row: `"SAVINGS"` followed horizontally by `[starting, outgoing, incoming, ending]`.
    let savings_span = require_parsed(
        page.spans
            .iter()
            .find(|s| s.x < Decimal::from(120) && s.text.trim().eq_ignore_ascii_case("SAVINGS")),
        "Baris ringkasan SAVINGS pada ACCOUNT SUMMARY SeaBank tidak ditemukan",
    )?;

    let mut summary_nums: Vec<(Decimal, Decimal)> = page
        .spans
        .iter()
        .filter(|s| {
            s.x > savings_span.x + Decimal::from(20)
                && (s.y - savings_span.y).abs() <= Decimal::from(4)
        })
        .filter_map(|s| parse_id_amount(&s.text).map(|val| (s.x, val)))
        .collect();
    summary_nums.sort_by_key(|(x, _)| *x);

    if summary_nums.len() < 4 {
        return Err(format_err(
            "Kolom angka ACCOUNT SUMMARY SeaBank tidak lengkap (diharapkan 4 nilai saldo/mutasi)",
        ));
    }

    Ok(SeaBankMetadata {
        serial_number,
        account_number,
        holder_name,
        period_start,
        period_end,
        starting_balance: summary_nums[0].1,
        total_outgoing: summary_nums[1].1,
        total_incoming: summary_nums[2].1,
        ending_balance: summary_nums[3].1,
    })
}

fn parse_seabank_period(raw: &str) -> Option<(Date, Date)> {
    let lower = raw.to_ascii_lowercase();
    let idx = lower.find(" to ")?;
    let left = raw.get(..idx)?.trim();
    let right = raw.get(idx + 4..)?.trim();
    let start = parse_dd_mon_yyyy(left)?;
    let end = parse_dd_mon_yyyy(right)?;
    Some((start, end))
}

fn extract_all_rows(
    pdf: &ExtractedPdf,
    meta: &SeaBankMetadata,
) -> AppResult<Vec<ParsedStatementRow>> {
    let mut rows = Vec::new();
    let mut prev_balance = meta.starting_balance;
    let mut next_row_index: u32 = 1;

    for page in &pdf.pages {
        let Some(cols) = SeaBankColumns::from_page(page) else {
            continue;
        };

        // Detect top of trailing disclaimer/footer block on last page (`"General"`, `"Terms of Service"`).
        let footer_top_y = page
            .spans
            .iter()
            .filter(|s| {
                s.x < cols.tx_x_min
                    && s.y < cols.header_y
                    && (s.text.eq_ignore_ascii_case("General")
                        || s.text.eq_ignore_ascii_case("Terms of Service"))
            })
            .map(|s| s.y)
            .max()
            .unwrap_or(Decimal::from(58));

        // 1. Collect chronological date anchors (`"DD MON"`) below table header and above footer.
        let mut anchors: Vec<(Decimal, u8, time::Month)> = page
            .spans
            .iter()
            .filter(|s| {
                s.x < cols.tx_x_min && s.y < cols.header_y - Decimal::from(5) && s.y > footer_top_y
            })
            .filter_map(|s| parse_dd_mon(&s.text).map(|(d, m)| (s.y, d, m)))
            .collect();
        // PDF Y grows upward, so chronological top-to-bottom order is descending Y.
        anchors.sort_by_key(|a| std::cmp::Reverse(a.0));

        let two = Decimal::from(2);

        for (i, &(date_y, day, month)) in anchors.iter().enumerate() {
            let tx_date = require_parsed(
                resolve_date_in_period(day, month, meta.period_start, meta.period_end),
                format!("Tanggal transaksi SeaBank tidak valid pada baris #{next_row_index}"),
            )?;

            // Compute vertical ownership band around `date_y` for multi-line `TRANSACTION` cells.
            let upper_y = if i == 0 {
                cols.header_y - Decimal::from(3)
            } else {
                (anchors[i - 1].0 + date_y) / two
            };
            let lower_y = if let Some(&(next_y, _, _)) = anchors.get(i + 1) {
                (date_y + next_y) / two
            } else {
                let cap = date_y - Decimal::from(32);
                if footer_top_y > cap {
                    footer_top_y + Decimal::from(2)
                } else {
                    cap
                }
            };

            // Collect TRANSACTION cell lines sorted top-to-bottom (Y descending, then X ascending).
            let mut tx_spans: Vec<&PositionedTextSpan> = page
                .spans
                .iter()
                .filter(|s| {
                    s.x >= cols.tx_x_min
                        && s.x < cols.outgoing_x_min
                        && s.y <= upper_y
                        && s.y >= lower_y
                })
                .collect();
            tx_spans.sort_by(|a, b| b.y.cmp(&a.y).then_with(|| a.x.cmp(&b.x)));

            let cell_lines = merge_same_line_spans(&tx_spans);
            let parsed_cell = decompose_seabank_cell(&cell_lines);

            // Extract OUTGOING, INCOMING, and END BALANCE spans aligned on `date_y` (±4pt).
            let row_band = |s: &&PositionedTextSpan| (s.y - date_y).abs() <= Decimal::from(4);

            let outgoing_amt = page
                .spans
                .iter()
                .filter(row_band)
                .filter(|s| s.x >= cols.outgoing_x_min && s.x < cols.incoming_x_min)
                .find_map(|s| parse_id_amount(&s.text));

            let incoming_amt = page
                .spans
                .iter()
                .filter(row_band)
                .filter(|s| s.x >= cols.incoming_x_min && s.x < cols.end_balance_x_min)
                .find_map(|s| parse_id_amount(&s.text));

            let end_balance = require_parsed(
                page.spans
                    .iter()
                    .filter(row_band)
                    .filter(|s| s.x >= cols.end_balance_x_min)
                    .find_map(|s| parse_id_amount(&s.text)),
                format!("Saldo akhir baris #{next_row_index} tidak ditemukan pada PDF SeaBank"),
            )?;

            // Dual proof: column X position reinforced by exact balance delta `prev -> end`.
            let (direction, amount) = resolve_direction_with_delta_proof(
                next_row_index,
                outgoing_amt,
                incoming_amt,
                prev_balance,
                end_balance,
            )?;

            prev_balance = end_balance;
            rows.push(ParsedStatementRow {
                row_index: next_row_index,
                transaction_date: tx_date,
                posted_date: None,
                direction,
                amount,
                statement_end_balance: Some(end_balance),
                raw_description: parsed_cell.raw_description,
                cleaned_description: parsed_cell.cleaned_description,
                counterparty_name: parsed_cell.counterparty_name,
                counterparty_bank: parsed_cell.counterparty_bank,
                counterparty_account: parsed_cell.counterparty_account,
                sub_type: parsed_cell.sub_type,
                notes: parsed_cell.notes,
                is_micro_interest: parsed_cell.is_micro_interest,
            });
            next_row_index += 1;
        }
    }

    Ok(rows)
}

fn resolve_direction_with_delta_proof(
    row_index: u32,
    outgoing_amt: Option<Decimal>,
    incoming_amt: Option<Decimal>,
    prev_balance: Decimal,
    end_balance: Decimal,
) -> AppResult<(StatementDirection, Decimal)> {
    let (x_dir, amount) = match (outgoing_amt, incoming_amt) {
        (Some(out_val), None) => (StatementDirection::Outgoing, out_val),
        (None, Some(in_val)) => (StatementDirection::Incoming, in_val),
        _ => {
            return Err(format_err(format!(
                "Kolom nominal OUTGOING/INCOMING ambigu atau kosong pada baris #{row_index}"
            )));
        }
    };

    let delta = end_balance - prev_balance;
    let expected_delta = match x_dir {
        StatementDirection::Incoming => amount,
        StatementDirection::Outgoing => -amount,
    };

    if delta != expected_delta {
        return Err(AppError::unprocessable(
            ErrorReason::StatementChecksumMismatch,
            format!(
                "Arah mutasi kolom X tidak sesuai dengan delta saldo pada baris #{row_index}: delta={delta}, nominal={expected_delta}"
            ),
            Some(vec![FieldViolation::new(
                format!("rows[{row_index}]"),
                format!("Baris #{row_index}: selisih saldo {delta} tidak cocok dengan mutasi {expected_delta}"),
            )]),
        ));
    }

    Ok((x_dir, amount))
}

fn merge_same_line_spans(spans: &[&PositionedTextSpan]) -> Vec<String> {
    let mut lines: Vec<(Decimal, Vec<&str>)> = Vec::new();
    for span in spans {
        let text = span.text.trim();
        if text.is_empty() {
            continue;
        }
        if let Some((last_y, parts)) = lines.last_mut() {
            if (*last_y - span.y).abs() <= Decimal::from(2) {
                parts.push(text);
                continue;
            }
        }
        lines.push((span.y, vec![text]));
    }
    lines
        .into_iter()
        .map(|(_, parts)| collapse_whitespace(&parts.join(" ")))
        .collect()
}

fn is_known_sub_type(line: &str) -> bool {
    SEABANK_SUB_TYPES
        .iter()
        .any(|known| line.eq_ignore_ascii_case(known))
}

/// Parse `<BANK_OR_WALLET> <6+ DIGITS>` lines such as `"JAGO 108795588359"`, `"BCA 5776733829"`,
/// or `"GoPay 085174183150"`.
fn parse_counterparty_bank_account(line: &str) -> Option<(String, String)> {
    let mut parts = line.split_whitespace();
    let last = parts.next_back()?;
    let bank_tokens: Vec<&str> = parts.collect();
    if bank_tokens.is_empty() {
        return None;
    }

    if last.len() < 6 || !last.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }

    let bank = bank_tokens.join(" ");
    if !bank.chars().any(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    Some((bank, last.to_string()))
}

fn decompose_seabank_cell(lines: &[String]) -> ParsedSeaBankCell {
    if lines.is_empty() {
        return ParsedSeaBankCell {
            raw_description: String::new(),
            cleaned_description: String::new(),
            counterparty_name: None,
            counterparty_bank: None,
            counterparty_account: None,
            sub_type: None,
            notes: None,
            is_micro_interest: false,
        };
    }

    let raw_description = lines.join(" | ");

    // Locate a known SeaBank sub-type line (usually the last line, or middle line when a 3rd-line
    // note like `"Spotify"` follows `"Payment"`). Search from index 1 onward so 1-line `"Fee"` or
    // `"Others"` isn't stripped of its primary label.
    let sub_type_idx = lines
        .iter()
        .enumerate()
        .skip(1)
        .rev()
        .find(|(_, line)| is_known_sub_type(line))
        .map(|(idx, _)| idx);

    let (before_sub, sub_type, after_sub): (&[String], Option<String>, &[String]) =
        match sub_type_idx {
            Some(idx) => (&lines[..idx], Some(lines[idx].clone()), &lines[idx + 1..]),
            None => (lines, None, &[]),
        };

    let notes = if after_sub.is_empty() {
        None
    } else {
        Some(collapse_whitespace(&after_sub.join(" ")))
    };

    // Detect `<BANK> <ACCOUNT_DIGITS>` on the last line before `sub_type` (e.g. `JAGO 108795588359`,
    // `BCA 5776733829`, `GoPay 085174183150`) when there is at least one merchant/name line above it.
    let mut counterparty_bank = None;
    let mut counterparty_account = None;
    let mut name_lines = before_sub;

    let supports_counterparty_account = sub_type.as_deref().is_some_and(|st| {
        st.eq_ignore_ascii_case("Transfer")
            || st.to_ascii_uppercase().starts_with("TOP UP")
            || st.eq_ignore_ascii_case("Direct Debit")
    });

    if supports_counterparty_account && before_sub.len() >= 2 {
        if let Some((bank, acct)) = before_sub
            .last()
            .and_then(|l| parse_counterparty_bank_account(l))
        {
            counterparty_bank = Some(bank);
            counterparty_account = Some(acct);
            name_lines = &before_sub[..before_sub.len() - 1];
        }
    }

    let primary_name = collapse_whitespace(&name_lines.join(" "));
    let is_micro_interest = sub_type
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("Interest"))
        || primary_name.eq_ignore_ascii_case("Savings Interest");

    let cleaned_description = match (&notes, primary_name.is_empty()) {
        (Some(note), false) => format!("{primary_name} - {note}"),
        (Some(note), true) => note.clone(),
        (None, false) => primary_name.clone(),
        (None, true) => sub_type.clone().unwrap_or_default(),
    };

    let counterparty_name = if primary_name.is_empty()
        || primary_name.eq_ignore_ascii_case("Others")
        || primary_name.eq_ignore_ascii_case("Fee")
        || is_micro_interest
    {
        None
    } else {
        Some(primary_name)
    };

    ParsedSeaBankCell {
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
