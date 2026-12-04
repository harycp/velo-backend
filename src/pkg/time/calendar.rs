//! Explicit timezone & standard calendar-month authority (`Asia/Jakarta` / WIB, UTC+7).
//! Never rely on implicit OS container local time (`chrono::Local`) for financial boundaries.

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use chrono_tz::{Asia::Jakarta, Tz};

use crate::pkg::error::{AppError, AppResult, ErrorReason};

/// Returns the current timestamp explicitly anchored to `Asia/Jakarta` (WIB, UTC+7).
#[must_use]
pub fn now_wib() -> DateTime<Tz> {
    Utc::now().with_timezone(&Jakarta)
}

/// Returns today's calendar date in `Asia/Jakarta` (WIB).
#[must_use]
pub fn today_wib() -> NaiveDate {
    now_wib().date_naive()
}

/// Computes the exact inclusive `(first_day, last_day)` for a standard calendar month (`1..=12`),
/// handling 28/29-day February leap years accurately without panics.
pub fn calendar_month_bounds(year: i32, month: u32) -> AppResult<(NaiveDate, NaiveDate)> {
    if !(1970..=2100).contains(&year) || !(1..=12).contains(&month) {
        return Err(AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            format!("Periode kalender {year}-{month:02} tidak valid"),
        ));
    }

    let first_day = NaiveDate::from_ymd_opt(year, month, 1).ok_or_else(|| {
        AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Tanggal awal bulan tidak valid",
        )
    })?;

    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };

    let next_month_first = NaiveDate::from_ymd_opt(next_year, next_month, 1).ok_or_else(|| {
        AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Batas akhir periode kalender tidak valid",
        )
    })?;

    let last_day = next_month_first.pred_opt().ok_or_else(|| {
        AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Gagal menghitung tanggal akhir bulan",
        )
    })?;

    Ok((first_day, last_day))
}

/// Clamps a recurring bill's due day (`1..=31`) to a valid date in the target month
/// (e.g., due day `31` becomes `2028-02-29` in a leap February and `2026-02-28` in a non-leap February).
pub fn resolve_due_date_in_month(year: i32, month: u32, due_day: u32) -> AppResult<NaiveDate> {
    if !(1..=31).contains(&due_day) {
        return Err(AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Tanggal jatuh tempo harus berada di antara 1 sampai 31",
        ));
    }

    let (_, last_day) = calendar_month_bounds(year, month)?;
    let effective_day = due_day.min(last_day.day());

    NaiveDate::from_ymd_opt(year, month, effective_day).ok_or_else(|| {
        AppError::bad_request(
            ErrorReason::InvalidCalendarPeriod,
            "Gagal menentukan tanggal jatuh tempo pada bulan terpilih",
        )
    })
}

/// Returns inclusive remaining days from `today` until the end of `today`'s calendar month (`>= 1`).
pub fn remaining_days_in_current_month(today: NaiveDate) -> AppResult<u32> {
    let (_, last_day) = calendar_month_bounds(today.year(), today.month())?;
    let diff = last_day.signed_duration_since(today).num_days();
    if diff < 0 {
        return Ok(1);
    }
    let inclusive_days = u32::try_from(diff).unwrap_or(0).saturating_add(1);
    Ok(inclusive_days.max(1))
}
