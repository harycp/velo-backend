//! Explicit timezone & standard calendar-month authority (`Asia/Jakarta` / WIB, UTC+07:00).
//! Uses the actively maintained `time` crate (replacing unmaintained `chrono`/`chrono-tz`).

use time::{macros::offset, Date, Month, OffsetDateTime, UtcOffset};

use crate::pkg::error::{AppError, AppResult, ErrorReason};

/// Indonesia Western Standard Time (`Asia/Jakarta` / WIB) is fixed at UTC+07:00 year-round (no DST).
pub const WIB_OFFSET: UtcOffset = offset!(+07:00);

/// Returns the current timestamp explicitly anchored to `Asia/Jakarta` (WIB, UTC+07:00).
#[must_use]
pub fn now_wib() -> OffsetDateTime {
    OffsetDateTime::now_utc().to_offset(WIB_OFFSET)
}

/// Returns today's calendar date in `Asia/Jakarta` (WIB).
#[must_use]
pub fn today_wib() -> Date {
    now_wib().date()
}

/// Formats a `Date` into canonical ISO-8601 `YYYY-MM-DD`.
#[must_use]
pub fn format_iso_date(date: Date) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

/// Computes the exact inclusive `(first_day, last_day)` for a standard calendar month (`1..=12`),
/// handling 28/29-day February leap years accurately without panics.
pub fn calendar_month_bounds(year: i32, month: u8) -> AppResult<(Date, Date)> {
    if !(1970..=2100).contains(&year) {
        return Err(AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            format!("Tahun kalender {year} berada di luar rentang yang didukung (1970..=2100)"),
        ));
    }

    let month_enum = Month::try_from(month).map_err(|_| {
        AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            format!("Bulan kalender {month} tidak valid (gunakan 1..=12)"),
        )
    })?;

    let first_day = Date::from_calendar_date(year, month_enum, 1).map_err(|_| {
        AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Tanggal awal bulan tidak valid",
        )
    })?;

    let last_day_num = month_enum.length(year);
    let last_day = Date::from_calendar_date(year, month_enum, last_day_num).map_err(|_| {
        AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Tanggal akhir bulan tidak valid",
        )
    })?;

    Ok((first_day, last_day))
}

/// Clamps a recurring bill's due day (`1..=31`) to a valid date in the target month
/// (e.g., due day `31` becomes `2028-02-29` in a leap February and `2026-02-28` in a non-leap February).
pub fn resolve_due_date_in_month(year: i32, month: u8, due_day: u8) -> AppResult<Date> {
    if !(1..=31).contains(&due_day) {
        return Err(AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Tanggal jatuh tempo harus berada di antara 1 sampai 31",
        ));
    }

    let (_, last_day) = calendar_month_bounds(year, month)?;
    let effective_day = due_day.min(last_day.day());

    Date::from_calendar_date(year, last_day.month(), effective_day).map_err(|_| {
        AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Gagal menentukan tanggal jatuh tempo pada bulan terpilih",
        )
    })
}

/// Returns inclusive remaining days from `today` until the end of `today`'s calendar month (`>= 1`).
#[must_use]
pub fn remaining_days_in_current_month(today: Date) -> u32 {
    let last_day = today.month().length(today.year());
    let inclusive = last_day.saturating_sub(today.day()).saturating_add(1);
    u32::from(inclusive.max(1))
}

/// Parses canonical `YYYY-MM` period strings into `(year, month, first_day, last_day)`.
pub fn parse_period_month(raw: &str) -> AppResult<(i32, u8, Date, Date)> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() != 7 || bytes[4] != b'-' {
        return Err(AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Format periode bulan harus YYYY-MM (contoh: 2026-10)",
        ));
    }

    let year = trimmed[0..4].parse::<i32>().map_err(|_| {
        AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Tahun pada periode bulan tidak valid",
        )
    })?;
    let month = trimmed[5..7].parse::<u8>().map_err(|_| {
        AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Bulan pada periode bulan tidak valid (gunakan 01..=12)",
        )
    })?;

    let (first_day, last_day) = calendar_month_bounds(year, month)?;
    Ok((year, month, first_day, last_day))
}

/// Formats `(year, month)` into canonical `YYYY-MM`.
#[must_use]
pub fn format_period_month(year: i32, month: u8) -> String {
    format!("{year:04}-{month:02}")
}

/// Computes the immediately preceding calendar month (`2026-01` -> `2025-12`).
pub fn previous_period_month(year: i32, month: u8) -> AppResult<(i32, u8, String)> {
    let (prev_year, prev_month) = if month == 1 {
        (year.saturating_sub(1), 12)
    } else {
        (year, month.saturating_sub(1))
    };
    let _ = calendar_month_bounds(prev_year, prev_month)?;
    Ok((
        prev_year,
        prev_month,
        format_period_month(prev_year, prev_month),
    ))
}

/// Advances a calendar date by `months` months while clamping month-end days cleanly
/// (e.g. `2026-01-31` + 1 month -> `2026-02-28`).
pub fn add_calendar_months(base: Date, months: u32) -> AppResult<Date> {
    let base_total = i64::from(base.year()) * 12 + i64::from(u8::from(base.month()) - 1);
    let target_total = base_total.saturating_add(i64::from(months));
    let target_year = i32::try_from(target_total.div_euclid(12)).map_err(|_| {
        AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Tanggal proyeksi melampaui batas kalender yang didukung",
        )
    })?;
    let target_month = u8::try_from(target_total.rem_euclid(12) + 1).map_err(|_| {
        AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Bulan proyeksi tidak valid",
        )
    })?;
    resolve_due_date_in_month(target_year, target_month, base.day())
}
