//! Framework-agnostic persistence port (`BillStore`) for Recurring Bills (`FIN-403`).

use std::future::Future;

use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

use crate::{
    domain::bill::{BillFrequency, RecurringBill},
    pkg::error::AppResult,
};

#[derive(Debug, Clone)]
pub struct NewBillRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub name: String,
    pub category_id: Option<Uuid>,
    pub account_id: Option<Uuid>,
    pub expected_amount: Decimal,
    pub frequency: BillFrequency,
    pub due_day: u8,
    pub due_month: Option<u8>,
    pub match_pattern: Option<String>,
    pub auto_pay: bool,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UpdateBillPatch {
    pub name: String,
    pub category_id: Option<Uuid>,
    pub account_id: Option<Uuid>,
    pub expected_amount: Decimal,
    pub frequency: BillFrequency,
    pub due_day: u8,
    pub due_month: Option<u8>,
    pub match_pattern: Option<String>,
    pub auto_pay: bool,
    pub is_active: bool,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BillExpenseSample {
    pub id: Uuid,
    pub transaction_date: Date,
    pub amount: Decimal,
    pub description: String,
    pub raw_bank_description: Option<String>,
    pub category_id: Option<Uuid>,
    pub recurring_bill_id: Option<Uuid>,
}

pub trait BillStore: Send + Sync + Clone + 'static {
    fn create_bill(
        &self,
        record: NewBillRecord,
    ) -> impl Future<Output = AppResult<RecurringBill>> + Send;

    fn list_bills(
        &self,
        workspace_id: Uuid,
        include_inactive: bool,
    ) -> impl Future<Output = AppResult<Vec<RecurringBill>>> + Send;

    fn find_bill_by_id(
        &self,
        workspace_id: Uuid,
        bill_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<RecurringBill>>> + Send;

    fn update_bill(
        &self,
        workspace_id: Uuid,
        bill_id: Uuid,
        patch: UpdateBillPatch,
    ) -> impl Future<Output = AppResult<RecurringBill>> + Send;

    fn deactivate_bill(
        &self,
        workspace_id: Uuid,
        bill_id: Uuid,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn list_completed_expenses_in_range(
        &self,
        workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> impl Future<Output = AppResult<Vec<BillExpenseSample>>> + Send;

    fn verify_expense_category_exists(
        &self,
        workspace_id: Uuid,
        category_id: Uuid,
    ) -> impl Future<Output = AppResult<bool>> + Send;

    fn verify_account_exists(
        &self,
        workspace_id: Uuid,
        account_id: Uuid,
    ) -> impl Future<Output = AppResult<bool>> + Send;
}
