//! Shared deterministic parsing utilities for Indonesian bank statements (amounts, bilingual
//! month names, statement period date resolution, and coordinate line grouping).
//! Zero floating-point arithmetic, zero panics.

use rust_decimal::Decimal;
use time::{Date, Month};

use crate::{
    domain::statement_import::{ParsedStatementRow, StatementDirection, StatementFileFormat},
    pkg::{
        error::{
            payload::{AppError, AppResult},
            reason::ErrorReason,
        },
        parser::pdf_extractor::{
            ExtractedPdf, ExtractedPdfPage, ExtractedStatement, PositionedTextSpan,
        },
    },
};

/// Parse Indonesian/English full or 3-letter month name (`JAN`..`DES`/`DEC`, `OKTOBER`, `MEI`, etc.).
#[must_use]
pub fn parse_month_name(raw: &str) -> Option<Month> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "JAN" | "JANUARI" | "JANUARY" => Some(Month::January),
        "FEB" | "FEBRUARI" | "FEBRUARY" => Some(Month::February),
        "MAR" | "MARET" | "MARCH" => Some(Month::March),
        "APR" | "APRIL" => Some(Month::April),
        "MEI" | "MAY" => Some(Month::May),
        "JUN" | "JUNI" | "JUNE" => Some(Month::June),
        "JUL" | "JULI" | "JULY" => Some(Month::July),
        "AGU" | "AGUSTUS" | "AUG" | "AUGUST" => Some(Month::August),
        "SEP" | "SEPT" | "SEPTEMBER" => Some(Month::September),
        "OKT" | "OKTOBER" | "OCT" | "OCTOBER" => Some(Month::October),
        "NOV" | "NOP" | "NOVEMBER" | "NOPEMBER" => Some(Month::November),
        "DES" | "DESEMBER" | "DEC" | "DECEMBER" => Some(Month::December),
        _ => None,
    }
}

fn validate_thousands_grouping(int_part: &str, sep: char) -> bool {
    if !int_part.contains(sep) {
        return int_part.chars().all(|c| c.is_ascii_digit());
    }
    let mut groups = int_part.split(sep);
    let Some(first) = groups.next() else {
        return false;
    };
    if first.is_empty() || first.len() > 3 || !first.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    groups.all(|group| group.len() == 3 && group.chars().all(|c| c.is_ascii_digit()))
}

/// Shared deterministic format + uppercase marker probe used by all `StatementParser::can_parse`
/// implementations (matches if `format` matches, at least one `brand_any` marker is present, and
/// at least one `structure_any` marker is present).
#[must_use]
pub fn matches_statement_markers(
    extracted: &ExtractedStatement,
    expected_format: StatementFileFormat,
    brand_any: &[&str],
    structure_any: &[&str],
) -> bool {
    if extracted.file_format != expected_format {
        return false;
    }
    let upper = extracted.full_text().to_ascii_uppercase();
    brand_any.iter().any(|m| upper.contains(m)) && structure_any.iter().any(|m| upper.contains(m))
}

fn parse_grouped_amount(raw: &str, thousands_sep: char, decimal_sep: char) -> Option<Decimal> {
    let trimmed = raw.trim().trim_start_matches("Rp").trim();
    if trimmed.is_empty()
        || !trimmed.chars().all(|c| {
            c.is_ascii_digit() || c == thousands_sep || c == decimal_sep || matches!(c, '+' | '-')
        })
    {
        return None;
    }

    let unsigned = trimmed.trim_start_matches(['+', '-']);
    let mut parts = unsigned.split(decimal_sep);
    let int_part = parts.next()?;
    let frac_part = parts.next();
    if parts.next().is_some()
        || int_part.is_empty()
        || !validate_thousands_grouping(int_part, thousands_sep)
    {
        return None;
    }

    if let Some(frac) = frac_part {
        if frac.is_empty() || frac.len() > 4 || !frac.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
    }

    let mut normalized = trimmed.replace(thousands_sep, "");
    if decimal_sep != '.' {
        normalized = normalized.replace(decimal_sep, ".");
    }
    normalized.parse::<Decimal>().ok()
}

/// Parse Indonesian thousands-dot amount format (`6.925.828`, `474`, or `150.000,50`) into `Decimal`.
#[must_use]
pub fn parse_id_amount(raw: &str) -> Option<Decimal> {
    parse_grouped_amount(raw, '.', ',')
}

/// Parse `en_US` comma-thousands + dot-decimal amount format (`7,840,800.00`, `32,551.00`, `14000.00`).
#[must_use]
pub fn parse_en_us_amount(raw: &str) -> Option<Decimal> {
    parse_grouped_amount(raw, ',', '.')
}

/// Parse signed Indonesian currency amounts such as `"+150.000,00"`, `"-150.000,00"`,
/// `"+Rp 1.370.000"`, `"-Rp100.000,00"`, or unsigned `"150.000,00"`.
/// Returns `(explicit_direction, positive_amount)`.
#[must_use]
pub fn parse_signed_id_amount(raw: &str) -> Option<(Option<StatementDirection>, Decimal)> {
    let trimmed = raw.trim();
    let (explicit_dir, rest) = if let Some(after) = trimmed.strip_prefix('+') {
        (Some(StatementDirection::Incoming), after.trim())
    } else if let Some(after) = trimmed.strip_prefix('-') {
        (Some(StatementDirection::Outgoing), after.trim())
    } else {
        (None, trimmed)
    };

    let clean = rest
        .strip_prefix("Rp")
        .or_else(|| rest.strip_prefix("RP"))
        .or_else(|| rest.strip_prefix("IDR"))
        .unwrap_or(rest)
        .trim();

    let value = parse_id_amount(clean)?;
    Some((explicit_dir, value.abs()))
}

/// Parse flexible Indonesian/English date ranges:
/// - `"01 Okt 2026 - 31 Okt 2026"` / `"01 Oct 2026 s/d 31 Oct 2026"` / `"01 OCT 2026 to 31 OCT 2026"`
/// - `"01/10/2026 - 31/10/2026"`
/// - `"OKTOBER 2026"`
#[must_use]
pub fn parse_flexible_period(raw: &str) -> Option<(Date, Date)> {
    let cleaned = raw
        .replace(" s/d ", " - ")
        .replace(" s.d. ", " - ")
        .replace(" to ", " - ")
        .replace(" TO ", " - ")
        .replace('\u{2013}', "-");

    if let Some((left, right)) = cleaned
        .split_once(" - ")
        .or_else(|| cleaned.split_once('-'))
    {
        let l = left.trim();
        let r = right.trim();
        if let (Some(start), Some(end)) = (parse_dd_mon_yyyy(l), parse_dd_mon_yyyy(r)) {
            return Some((start, end));
        }
        if let (Some(start), Some(end)) = (parse_dd_mm_yyyy(l), parse_dd_mm_yyyy(r)) {
            return Some((start, end));
        }
    }

    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() == 2 {
        let month = parse_month_name(parts[0])?;
        let year: i32 = parts[1].parse().ok()?;
        let start = Date::from_calendar_date(year, month, 1).ok()?;
        let end = Date::from_calendar_date(year, month, last_day_of_month(year, month)).ok()?;
        return Some((start, end));
    }

    None
}

/// Find a label-value pair on a PDF page, handling both inline (`"No. Rekening: 13300..."`)
/// and two-column (`"No. Rekening"` at left, `":"` + `"13300..."` to its right on the same Y band).
#[must_use]
pub fn find_label_value_on_page(
    page: &ExtractedPdfPage,
    labels: &[&str],
) -> Option<(Decimal, String)> {
    for label in labels {
        let label_upper = label.to_ascii_uppercase();
        for span in &page.spans {
            let text_upper = span.text.trim().to_ascii_uppercase();
            if !text_upper.starts_with(&label_upper) {
                continue;
            }
            // Case 1: Inline `"Label: Value"` in the same span.
            if let Some((_, rhs)) = span.text.split_once(':') {
                let val = collapse_whitespace(rhs);
                if !val.is_empty() {
                    return Some((span.y, val));
                }
            }
            // Case 2: Value sits to the right on the same horizontal band (`±4pt`).
            if let Some(val_span) = page
                .spans
                .iter()
                .filter(|other| {
                    other.x > span.x + Decimal::from(20)
                        && (other.y - span.y).abs() <= Decimal::from(4)
                        && other.text.trim() != ":"
                })
                .min_by_key(|other| other.x)
            {
                let val = collapse_whitespace(&val_span.text);
                if !val.is_empty() {
                    return Some((span.y, val));
                }
            }
        }
    }
    None
}

/// Locate a table column header X coordinate on `header_y` matching any of `keys` (case-insensitive),
/// falling back to `fallback` if omitted.
#[must_use]
pub fn find_header_col_x(
    page: &ExtractedPdfPage,
    header_y: Decimal,
    keys: &[&str],
    fallback: i64,
) -> Decimal {
    page.spans
        .iter()
        .filter(|s| (s.y - header_y).abs() <= Decimal::from(4))
        .find(|s| {
            let u = s.text.trim().to_ascii_uppercase();
            keys.iter().any(|k| u.contains(k))
        })
        .map_or(Decimal::from(fallback), |s| s.x)
}

/// Collect text spans inside an `(x, y)` bounding box sorted top-to-bottom (`y` desc) then left-to-right.
#[must_use]
pub fn collect_spans_in_box<'a>(
    page: &'a ExtractedPdfPage,
    x_min: Decimal,
    x_max: Decimal,
    y_top: Decimal,
    y_bottom: Decimal,
) -> Vec<&'a PositionedTextSpan> {
    let mut out: Vec<&'a PositionedTextSpan> = page
        .spans
        .iter()
        .filter(|s| s.x >= x_min && s.x < x_max && s.y <= y_top && s.y > y_bottom)
        .collect();
    out.sort_by(|a, b| b.y.cmp(&a.y).then_with(|| a.x.cmp(&b.x)));
    out
}

/// Extract a known Indonesian bank/e-wallet institution hint and optional 6+ digit account number
/// from free-text descriptions (used by Livin' Mandiri and Bank Jago parsers).
#[must_use]
pub fn extract_bank_and_account_hint(raw: &str) -> (Option<String>, Option<String>) {
    let upper = raw.to_ascii_uppercase();
    const KNOWN_BANKS: &[(&str, &str)] = &[
        ("SEABANK", "SEABANK"),
        ("BANK JAGO", "JAGO"),
        ("JAGO", "JAGO"),
        ("MANDIRI", "MANDIRI"),
        ("BCA", "BCA"),
        ("BRI", "BRI"),
        ("BNI", "BNI"),
        ("SHOPEEPAY", "SHOPEEPAY"),
        ("GOPAY", "GOPAY"),
        ("OVO", "OVO"),
        ("DANA", "DANA"),
        ("BSI", "BSI"),
        ("CIMB", "CIMB"),
        ("PERMATA", "PERMATA"),
    ];

    let bank = KNOWN_BANKS
        .iter()
        .find(|(needle, _)| upper.contains(needle))
        .map(|(_, code)| (*code).to_string());

    let account = raw
        .split(|c: char| !c.is_ascii_digit())
        .find(|tok| tok.len() >= 8 && tok.len() <= 18)
        .map(ToString::to_string);

    (bank, account)
}

/// Check if a token resembles a WIB timestamp (`"14:23:15 WIB"`, `"14:23 WIB"`, `"09:15"`).
#[must_use]
pub fn is_wib_time_text(raw: &str) -> bool {
    let upper = raw.trim().to_ascii_uppercase();
    let core = upper.strip_suffix("WIB").unwrap_or(&upper).trim();
    let parts: Vec<&str> = core.split(':').collect();
    matches!(parts.len(), 2 | 3)
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_digit()))
}

/// Search every PDF page for a summary currency label (e.g. `Saldo Awal`, `Dana Masuk`) and parse
/// its Indonesian formatted amount.
#[must_use]
pub fn find_summary_id_amount(pdf: &ExtractedPdf, labels: &[&str]) -> Option<Decimal> {
    pdf.pages.iter().find_map(|p| {
        find_label_value_on_page(p, labels).and_then(|(_, raw)| {
            parse_signed_id_amount(&raw)
                .map(|(_, amt)| amt)
                .or_else(|| parse_id_amount(&raw))
        })
    })
}

/// Extract `(direction, amount, end_balance)` from a horizontal row aligned with `date_y` using
/// signed Indonesian amounts (`+/- 150.000,00`) and running-balance delta fallback.
pub fn extract_signed_row_amounts(
    page: &ExtractedPdfPage,
    date_y: Decimal,
    amount_x_min: Decimal,
    saldo_x_min: Decimal,
    prev_balance: Decimal,
    row_index: u32,
    bank_label: &str,
) -> AppResult<(StatementDirection, Decimal, Decimal)> {
    let row_band = |s: &&PositionedTextSpan| (s.y - date_y).abs() <= Decimal::from(4);

    let (explicit_dir, amount) = require_parsed(
        page.spans
            .iter()
            .filter(row_band)
            .filter(|s| s.x >= amount_x_min && s.x < saldo_x_min)
            .find_map(|s| parse_signed_id_amount(&s.text)),
        format!("Nominal transaksi {bank_label} tidak ditemukan pada baris #{row_index}"),
    )?;

    let end_balance = require_parsed(
        page.spans
            .iter()
            .filter(row_band)
            .filter(|s| s.x >= saldo_x_min)
            .find_map(|s| parse_signed_id_amount(&s.text).map(|(_, v)| v)),
        format!("Saldo baris #{row_index} {bank_label} tidak ditemukan"),
    )?;

    let direction = match explicit_dir {
        Some(dir) => dir,
        None if end_balance >= prev_balance => StatementDirection::Incoming,
        None => StatementDirection::Outgoing,
    };

    Ok((direction, amount, end_balance))
}

/// Compute `(total_incoming, total_outgoing)` from a slice of parsed rows.
#[must_use]
pub fn sum_row_directions(rows: &[ParsedStatementRow]) -> (Decimal, Decimal) {
    rows.iter()
        .fold((Decimal::ZERO, Decimal::ZERO), |(inc, out), r| {
            match r.direction {
                StatementDirection::Incoming => (inc + r.amount, out),
                StatementDirection::Outgoing => (inc, out + r.amount),
            }
        })
}

/// Classify Indonesian digital/mobile banking transaction descriptions into canonical sub-types
/// (`Interest`, `Cash Withdrawal`, `Top Up - eWallet`, `Transfer`, `Payment`, `Admin Fee`).
#[must_use]
pub fn classify_indonesian_tx_row(
    raw: &str,
    direction: StatementDirection,
) -> (Option<String>, bool) {
    let upper = raw.to_ascii_uppercase();
    if (upper.contains("BUNGA") || upper.contains("INTEREST"))
        && !upper.contains("PAJAK")
        && direction == StatementDirection::Incoming
    {
        return (Some("Interest".to_string()), true);
    }
    if upper.contains("TARIK TUNAI") || upper.contains("TARIKAN ATM") || upper.contains("ATM") {
        return (Some("Cash Withdrawal".to_string()), false);
    }
    if upper.contains("TOP UP") || upper.contains("TOP-UP") || upper.contains("TOPUP") {
        return (Some("Top Up - eWallet".to_string()), false);
    }
    if upper.contains("PINDAH DANA") || upper.contains("TRANSFER") || upper.contains("BI-FAST") {
        return (Some("Transfer".to_string()), false);
    }
    if upper.contains("QRIS") || upper.contains("PEMBAYARAN") {
        return (Some("Payment".to_string()), false);
    }
    if upper.contains("BIAYA ADM") || upper.contains("BIAYA ADMIN") {
        return (Some("Admin Fee".to_string()), false);
    }
    (None, false)
}

/// Return the last valid calendar day of `(year, month)` (handles leap years accurately).
#[must_use]
pub fn last_day_of_month(year: i32, month: Month) -> u8 {
    month.length(year)
}

/// Parse `"DD MON YYYY"` (e.g. `"01 OCT 2026"`).
#[must_use]
pub fn parse_dd_mon_yyyy(raw: &str) -> Option<Date> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() != 3 {
        return None;
    }
    let day: u8 = parts[0].parse().ok()?;
    let month = parse_month_name(parts[1])?;
    let year: i32 = parts[2].parse().ok()?;
    Date::from_calendar_date(year, month, day).ok()
}

/// Parse `"DD MON"` (e.g. `"01 OCT"`, `"26 OCT"`) into `(day, Month)`.
#[must_use]
pub fn parse_dd_mon(raw: &str) -> Option<(u8, Month)> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() != 2 {
        return None;
    }
    if parts[0].len() != 2 || !parts[0].chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let day: u8 = parts[0].parse().ok()?;
    if !(1..=31).contains(&day) {
        return None;
    }
    let month = parse_month_name(parts[1])?;
    Some((day, month))
}

/// Parse `"DD/MM"` (e.g. `"17/10"`, `"01/10"`) into `(day, Month)`.
#[must_use]
pub fn parse_dd_mm(raw: &str) -> Option<(u8, Month)> {
    let trimmed = raw.trim().trim_start_matches('\'');
    let (d_str, m_str) = trimmed.split_once('/')?;
    if d_str.len() != 2 || m_str.len() != 2 {
        return None;
    }
    let day: u8 = d_str.parse().ok()?;
    let month_num: u8 = m_str.parse().ok()?;
    let month = Month::try_from(month_num).ok()?;
    if !(1..=31).contains(&day) {
        return None;
    }
    Some((day, month))
}

/// Parse `"DD/MM/YYYY"` (e.g. `"17/10/2026"`).
#[must_use]
pub fn parse_dd_mm_yyyy(raw: &str) -> Option<Date> {
    let trimmed = raw.trim().trim_start_matches('\'');
    let mut parts = trimmed.split('/');
    let day: u8 = parts.next()?.parse().ok()?;
    let month_num: u8 = parts.next()?.parse().ok()?;
    let year: i32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let month = Month::try_from(month_num).ok()?;
    Date::from_calendar_date(year, month, day).ok()
}

/// Resolve a `(day, month)` pair into a full `Date` given a statement period `[period_start, period_end]`.
/// Handles cross-year boundaries (e.g. `Dec 2026 -> Jan 2027`) as well as late-December event dates
/// posted on `01/01` of the new year.
#[must_use]
pub fn resolve_date_in_period(
    day: u8,
    month: Month,
    period_start: Date,
    period_end: Date,
) -> Option<Date> {
    if period_start.year() != period_end.year() {
        if let Ok(d) = Date::from_calendar_date(period_start.year(), month, day) {
            if d >= period_start && d <= period_end {
                return Some(d);
            }
        }
        if let Ok(d) = Date::from_calendar_date(period_end.year(), month, day) {
            if d >= period_start && d <= period_end {
                return Some(d);
            }
        }
    }

    // Handle event dates at the very end of the prior year posted on early January (e.g. 31/12 posted 01/01).
    if period_start.month() == Month::January && month == Month::December {
        if let Ok(d) = Date::from_calendar_date(period_start.year() - 1, month, day) {
            return Some(d);
        }
    }

    Date::from_calendar_date(period_start.year(), month, day).ok()
}

/// Collapse runs of ASCII/Unicode whitespace into single spaces and trim edges.
#[must_use]
pub fn collapse_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Construct a standardized `UnsupportedStatementFormat` parser error.
#[must_use]
pub fn format_err(msg: impl Into<String>) -> AppError {
    AppError::unprocessable(ErrorReason::UnsupportedStatementFormat, msg, None)
}

/// Require an extracted value or return `UnsupportedStatementFormat`.
pub fn require_parsed<T>(value: Option<T>, msg: impl Into<String>) -> AppResult<T> {
    value.ok_or_else(|| format_err(msg))
}
