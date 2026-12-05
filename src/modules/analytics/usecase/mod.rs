mod get_dashboard;
mod get_financial_ratios;

use time::Date;

pub use crate::modules::analytics::ports::AnalyticsStore;
use crate::{
    modules::{
        bill::{ports::BillStore, usecase::BillUsecase},
        goal::{ports::GoalStore, usecase::GoalUsecase},
        investment::{ports::InvestmentStore, usecase::InvestmentUsecase},
        net_worth::{ports::NetWorthStore, usecase::NetWorthUsecase},
    },
    pkg::{
        error::AppResult,
        time::calendar::{calendar_month_bounds, format_period_month, parse_period_month},
    },
};

#[derive(Clone)]
pub struct AnalyticsUsecase<
    A: AnalyticsStore,
    B: BillStore,
    G: GoalStore,
    I: InvestmentStore,
    N: NetWorthStore,
> {
    pub(crate) repo: A,
    pub(crate) bill_uc: BillUsecase<B>,
    pub(crate) goal_uc: GoalUsecase<G>,
    pub(crate) investment_uc: InvestmentUsecase<I>,
    pub(crate) net_worth_uc: NetWorthUsecase<N>,
}

impl<A, B, G, I, N> AnalyticsUsecase<A, B, G, I, N>
where
    A: AnalyticsStore,
    B: BillStore,
    G: GoalStore,
    I: InvestmentStore,
    N: NetWorthStore,
{
    #[must_use]
    pub const fn new(
        repo: A,
        bill_uc: BillUsecase<B>,
        goal_uc: GoalUsecase<G>,
        investment_uc: InvestmentUsecase<I>,
        net_worth_uc: NetWorthUsecase<N>,
    ) -> Self {
        Self {
            repo,
            bill_uc,
            goal_uc,
            investment_uc,
            net_worth_uc,
        }
    }
}

pub(crate) struct Resolved12mWindow {
    pub year: i32,
    pub month: u8,
    pub period_month: String,
    pub period_start: Date,
    pub period_end: Date,
    pub window_start: Date,
    pub months_12: Vec<String>,
}

/// Resolves target `YYYY-MM` period (defaulting to `as_of`'s calendar month) plus the 12-month
/// rolling window start date (`11` months prior, 1st day of month) and ordered `YYYY-MM` labels.
pub(crate) fn resolve_12m_window(
    period_opt: Option<&str>,
    as_of: Date,
) -> AppResult<Resolved12mWindow> {
    let (year, month, period_start, period_end) = match period_opt {
        Some(raw) if !raw.trim().is_empty() => parse_period_month(raw)?,
        _ => {
            let y = as_of.year();
            let m = u8::from(as_of.month());
            let (s, e) = calendar_month_bounds(y, m)?;
            (y, m, s, e)
        }
    };
    let period_month = format_period_month(year, month);

    let end_total = i64::from(year) * 12 + i64::from(month - 1);
    let start_total = end_total - 11;
    let start_year = i32::try_from(start_total.div_euclid(12)).unwrap_or(year - 1);
    let start_month = u8::try_from(start_total.rem_euclid(12) + 1).unwrap_or(month);
    let (window_start, _) = calendar_month_bounds(start_year, start_month)?;

    let mut months_12 = Vec::with_capacity(12);
    for step in 0..12_i64 {
        let cur = start_total + step;
        let y = i32::try_from(cur.div_euclid(12)).unwrap_or(year);
        let m = u8::try_from(cur.rem_euclid(12) + 1).unwrap_or(month);
        months_12.push(format_period_month(y, m));
    }

    Ok(Resolved12mWindow {
        year,
        month,
        period_month,
        period_start,
        period_end,
        window_start,
        months_12,
    })
}
