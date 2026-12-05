//! Idempotent Monthly Net Worth Snapshot Recorder & Periodic Tokio Background Worker (`FIN-405`).
//! Upserts per `(workspace_id, snapshot_month)` so repeated runs stay 100% idempotent.

use std::time::Duration;

use time::Date;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::NetWorthUsecase;
use crate::{
    domain::{
        common::WorkspaceAuthCtx,
        net_worth::{NetWorthSnapshot, RecordSnapshotRequest},
    },
    modules::net_worth::ports::{NetWorthStore, UpsertNetWorthSnapshotRecord},
    pkg::{
        error::AppResult,
        security::rbac::require_writer,
        time::calendar::{format_period_month, parse_period_month, today_wib},
    },
};

impl<R: NetWorthStore> NetWorthUsecase<R> {
    /// Manual on-demand idempotent snapshot trigger (`POST /api/v1/net-worth/snapshots`).
    pub async fn record_snapshot(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: RecordSnapshotRequest,
    ) -> AppResult<NetWorthSnapshot> {
        // 1. Enforce writer RBAC and resolve canonical YYYY-MM period (defaults to current WIB month).
        require_writer(ctx)?;
        let snapshot_month = match req.snapshot_month {
            Some(raw) => {
                let (year, month, _, _) = parse_period_month(&raw)?;
                format_period_month(year, month)
            }
            None => {
                let today = today_wib();
                format_period_month(today.year(), u8::from(today.month()))
            }
        };

        // 2. Capture and idempotently UPSERT this workspace's Net Worth snapshot.
        self.capture_workspace_snapshot(ctx.workspace_id, &snapshot_month)
            .await
    }

    /// Computes live Net Worth for `workspace_id` and performs an idempotent `UPSERT` for `snapshot_month`.
    pub async fn capture_workspace_snapshot(
        &self,
        workspace_id: Uuid,
        snapshot_month: &str,
    ) -> AppResult<NetWorthSnapshot> {
        let (breakdown, _, _) = self.compute_live_workspace_position(workspace_id).await?;

        self.repo
            .upsert_snapshot(UpsertNetWorthSnapshotRecord {
                id: Uuid::now_v7(),
                workspace_id,
                snapshot_month: snapshot_month.to_string(),
                total_liquid_cash: breakdown.total_liquid_cash,
                total_investments: breakdown.total_investments,
                total_manual_assets: breakdown.total_manual_assets,
                total_assets: breakdown.total_assets,
                total_credit_liabilities: breakdown.total_credit_liabilities,
                total_other_liabilities: breakdown.total_other_liabilities,
                total_liabilities: breakdown.total_liabilities,
                net_worth: breakdown.net_worth,
            })
            .await
    }

    /// Background pass capturing/refreshing current WIB month snapshots for all active workspaces.
    /// Fail-Open per workspace so one transient failure never blocks remaining workspaces.
    pub async fn capture_all_active_workspaces(&self, as_of: Date) -> AppResult<usize> {
        let snapshot_month = format_period_month(as_of.year(), u8::from(as_of.month()));
        let workspace_ids = self.repo.list_active_workspace_ids().await?;

        let mut captured: usize = 0;
        for ws_id in workspace_ids {
            match self
                .capture_workspace_snapshot(ws_id, &snapshot_month)
                .await
            {
                Ok(_) => captured = captured.saturating_add(1),
                Err(err) => {
                    tracing::warn!(
                        workspace_id = %ws_id,
                        snapshot_month = %snapshot_month,
                        error = %err,
                        "Failed to capture Net Worth snapshot for workspace (continuing)"
                    );
                }
            }
        }

        Ok(captured)
    }
}

/// Spawns the periodic background worker that keeps each active workspace's monthly Net Worth
/// snapshot up-to-date and automatically seals end-of-month WIB figures.
pub fn spawn_net_worth_snapshot_job<R: NetWorthStore>(
    usecase: NetWorthUsecase<R>,
    interval_secs: u64,
) -> JoinHandle<()> {
    let cadence = Duration::from_secs(interval_secs.max(60));
    tokio::spawn(async move {
        let mut schedule = tokio::time::interval(cadence);
        schedule.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            schedule.tick().await;
            let today = today_wib();
            let month_label = format_period_month(today.year(), u8::from(today.month()));
            match usecase.capture_all_active_workspaces(today).await {
                Ok(count) => {
                    tracing::info!(
                        captured_workspaces = count,
                        month = %month_label,
                        "Completed periodic Net Worth auto-snapshot pass"
                    );
                }
                Err(err) => {
                    tracing::warn!(error = %err, "Periodic Net Worth auto-snapshot pass failed");
                }
            }
        }
    })
}
