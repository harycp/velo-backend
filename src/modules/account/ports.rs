//! Framework-agnostic persistence port (`AccountStore`) for Accounts, Multi-Pocket Hierarchy,
//! and Manual Balance Reconciliations. Every workspace-owned method enforces explicit `workspace_id`.

use std::future::Future;

use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

use crate::{
    domain::account::{Account, AccountReconciliation, AccountType},
    pkg::error::AppResult,
};

#[derive(Debug, Clone)]
pub struct NewAccountRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub institution_code: String,
    pub parent_account_id: Option<Uuid>,
    pub name: String,
    pub account_type: AccountType,
    pub account_number_clean: Option<String>,
    pub account_holder_name: Option<String>,
    pub opening_balance: Decimal,
    pub opening_balance_date: Date,
    pub cached_balance: Decimal,
    pub credit_limit: Option<Decimal>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UpdateAccountPatch {
    pub name: Option<String>,
    pub institution_code: Option<String>,
    pub parent_account_id: Option<Uuid>,
    pub account_number_clean: Option<Option<String>>,
    pub account_holder_name: Option<Option<String>>,
    pub credit_limit: Option<Decimal>,
    pub notes: Option<Option<String>>,
    pub is_active: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct NewReconciliationRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub account_id: Uuid,
    pub reconciled_by: Uuid,
    pub statement_date: Date,
    pub statement_balance: Decimal,
    pub ledger_balance: Decimal,
    pub discrepancy_amount: Decimal,
    pub notes: Option<String>,
}

pub trait AccountStore: Send + Sync + Clone + 'static {
    fn institution_exists(
        &self,
        institution_code: &str,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn create_account(
        &self,
        record: NewAccountRecord,
    ) -> impl Future<Output = AppResult<Account>> + Send;

    fn list_accounts(
        &self,
        workspace_id: Uuid,
        include_inactive: bool,
        account_type: Option<AccountType>,
    ) -> impl Future<Output = AppResult<Vec<Account>>> + Send;

    fn find_account_by_id(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<Account>>> + Send;

    fn update_account(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
        patch: UpdateAccountPatch,
    ) -> impl Future<Output = AppResult<Account>> + Send;

    fn count_active_child_pockets(
        &self,
        workspace_id: Uuid,
        parent_account_id: Uuid,
    ) -> impl Future<Output = AppResult<i64>> + Send;

    fn archive_account(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
    ) -> impl Future<Output = AppResult<()>> + Send;

    fn create_reconciliation(
        &self,
        record: NewReconciliationRecord,
    ) -> impl Future<Output = AppResult<AccountReconciliation>> + Send;

    fn list_reconciliations(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<AccountReconciliation>>> + Send;
}
