use time::Date;

use super::NetWorthUsecase;
use crate::{
    domain::{
        common::WorkspaceAuthCtx,
        net_worth::{
            build_net_worth_trend, compute_mom_delta, GetNetWorthQuery, NetWorthSummaryResponse,
        },
    },
    modules::net_worth::ports::NetWorthStore,
    pkg::{
        error::AppResult,
        time::calendar::{format_period_month, previous_period_month, today_wib},
    },
};

impl<R: NetWorthStore> NetWorthUsecase<R> {
    pub async fn get_net_worth(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: GetNetWorthQuery,
    ) -> AppResult<NetWorthSummaryResponse> {
        self.get_net_worth_as_of(ctx, query, today_wib()).await
    }

    pub async fn get_net_worth_as_of(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: GetNetWorthQuery,
        as_of: Date,
    ) -> AppResult<NetWorthSummaryResponse> {
        // 1. Resolve current WIB YYYY-MM period and compute live Real-Time Net Worth breakdown.
        let year = as_of.year();
        let month = u8::from(as_of.month());
        let current_month = format_period_month(year, month);
        let (_, _, prev_month) = previous_period_month(year, month)?;

        let (breakdown, manual_assets, liabilities) = self
            .compute_live_workspace_position(ctx.workspace_id)
            .await?;

        // 2. Load recent monthly snapshots (chronological ascending) to build MoM growth trend.
        let trend_limit = query.trend_months.unwrap_or(12).clamp(1, 60);
        let mut snapshots = self
            .repo
            .list_recent_snapshots(ctx.workspace_id, trend_limit)
            .await?;
        snapshots.sort_by(|a, b| a.snapshot_month.cmp(&b.snapshot_month));
        let trend = build_net_worth_trend(&snapshots);

        // 3. Compare live Net Worth against previous calendar month's snapshot (or latest prior snapshot).
        let prior_snapshot = snapshots
            .iter()
            .find(|s| s.snapshot_month == prev_month)
            .or_else(|| {
                snapshots
                    .iter()
                    .rev()
                    .find(|s| s.snapshot_month.as_str() < current_month.as_str())
            });

        let (mom_change_amount, mom_change_percent) = match prior_snapshot {
            Some(prev) => {
                let (amt, pct) = compute_mom_delta(breakdown.net_worth, prev.net_worth);
                (Some(amt), pct)
            }
            None => (None, None),
        };

        Ok(NetWorthSummaryResponse {
            current_month,
            breakdown,
            mom_change_amount,
            mom_change_percent,
            manual_assets,
            liabilities,
            trend,
        })
    }
}
