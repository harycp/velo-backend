//! Shared deterministic parsing utilities for Indonesian bank statements (amounts, bilingual
//! month names, statement period date resolution, and coordinate line grouping).
//! Zero floating-point arithmetic, zero panics.

use rust_decimal::Decimal;
use time::{Date, Month};

use crate::{
    domain::statement_import::StatementFileFormat,
    pkg::{
        error::{
            payload::{AppError, AppResult},
            reason::ErrorReason,
        },
        parser::pdf_extractor::ExtractedStatement,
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
