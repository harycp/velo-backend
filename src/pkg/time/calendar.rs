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
