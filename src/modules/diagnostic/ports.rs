//! Framework-agnostic persistence port (`DiagnosticStore`) for workspace ledger & reconciliation
//! integrity checks (`FIN-502`).

use std::future::Future;

use rust_decimal::Decimal;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{domain::diagnostic::CheckFinding, pkg::error::AppResult};

/// SQL-inspected structural and operational findings across workspace tables.
#[derive(Debug, Clone, Default)]
pub struct LedgerDiagnosticSnapshot {
    pub chk01_balance_drift: CheckFinding,
    pub chk02_split_sum_mismatch: CheckFinding,
    pub chk03_invalid_transfers: CheckFinding,
    pub chk04_reimbursement_overpay: CheckFinding,
    pub chk05_overallocated_envelopes: CheckFinding,
    pub chk06_expired_staged_batches: CheckFinding,
    pub chk07_uncategorized_inbox: CheckFinding,
    pub chk08_unmatched_reconciliations: CheckFinding,
    pub chk09_negative_liquid_accounts: CheckFinding,
    pub chk10_credit_limit_exceeded: CheckFinding,
    pub chk14_pending_transactions: CheckFinding,
    pub chk15_future_dated_transactions: CheckFinding,
    pub chk17_unsettled_reimbursements: CheckFinding,
    pub chk18_stale_or_errored_tickers: CheckFinding,
    pub chk21_never_reconciled_accounts: CheckFinding,
    pub chk22_uncommitted_staged_batches: CheckFinding,
    pub current_month_income: Decimal,
}

pub trait DiagnosticStore: Send + Sync + Clone + 'static {
    fn inspect_workspace_health(
        &self,
        workspace_id: Uuid,
        today_wib: Date,
        month_start: Date,
        month_end: Date,
        now_utc: OffsetDateTime,
    ) -> impl Future<Output = AppResult<LedgerDiagnosticSnapshot>> + Send;
}
