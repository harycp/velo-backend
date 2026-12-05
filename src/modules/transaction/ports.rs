//! Framework-agnostic persistence port (`TransactionStore`) for Core Ledger mutations.
//! Enforces deadlock-free sorted `account_id` row-locking and atomic `Idempotency-Key` replay.

use std::future::Future;

use rust_decimal::Decimal;
use time::Date;
use uuid::Uuid;

use crate::{
    domain::{
        category::{CategoryKind, RuleDirection},
        common::MerchantMatchOperator,
        transaction::{
            AdjustmentDirection, Transaction, TransactionSource, TransactionSplit,
            TransactionStatus, TransactionType,
        },
    },
    pkg::error::AppResult,
};

/// Single signed balance change to apply to an account inside an atomic transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountDelta {
    pub account_id: Uuid,
    pub delta: Decimal,
}

/// Deterministic, ascending-UUID-ordered row-lock and balance update plan produced by `balance_calculator`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BalanceMutationPlan {
    /// Strictly ascending, deduplicated account IDs to lock via `SELECT ... ORDER BY id ASC FOR UPDATE`.
    pub lock_account_ids_sorted: Vec<Uuid>,
    /// Non-zero signed balance deltas ordered by ascending `account_id`.
    pub deltas: Vec<AccountDelta>,
}

/// Optional `Idempotency-Key` guard passed into `create_transaction_atomic`.
#[derive(Debug, Clone)]
pub struct IdempotencySpec {
    pub user_id: Uuid,
    pub key: String,
    pub endpoint: String,
    pub request_hash: String,
}

/// Shared mutable ledger fields used by both transaction creation and atomic updates.
#[derive(Debug, Clone)]
pub struct TransactionMutationData {
    pub tx_type: TransactionType,
    pub status: TransactionStatus,
    pub transaction_date: Date,
    pub posted_date: Option<Date>,
    pub account_id: Uuid,
    pub destination_account_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub amount: Decimal,
    pub adjustment_direction: Option<AdjustmentDirection>,
    pub fee_amount: Decimal,
    pub fee_category_id: Option<Uuid>,
    pub description: String,
    pub notes: Option<String>,
    pub payment_method: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewTransactionRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub created_by: Uuid,
    pub source_type: TransactionSource,
    pub is_split: bool,
    pub is_micro_interest: bool,
    pub needs_category_review: bool,
    pub is_reimbursable: bool,
    pub refund_of_transaction_id: Option<Uuid>,
    pub data: TransactionMutationData,
}

#[derive(Debug, Clone, Default)]
pub struct TransactionListFilter {
    pub date_from: Option<Date>,
    pub date_to: Option<Date>,
    pub account_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub tx_type: Option<TransactionType>,
    pub status: Option<TransactionStatus>,
    pub needs_category_review: Option<bool>,
    pub search_query: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct LearnedRuleUpsertSpec {
    pub id: Uuid,
    pub priority: i16,
    pub match_operator: MerchantMatchOperator,
    pub pattern_upper: String,
    pub direction: RuleDirection,
    pub canonical_merchant_name: Option<String>,
    pub target_category_id: Uuid,
    pub created_by: Uuid,
}

#[derive(Debug, Clone)]
pub struct NewSplitItemRecord {
    pub id: Uuid,
    pub category_id: Uuid,
    pub amount: Decimal,
    pub notes: Option<String>,
    pub is_reimbursable: bool,
}

#[derive(Debug, Clone)]
pub struct CategoryLookup {
    pub id: Uuid,
    pub kind: CategoryKind,
}

pub trait TransactionStore: Send + Sync + Clone + 'static {
    fn find_category_kind(
        &self,
        workspace_id: Uuid,
        category_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<CategoryLookup>>> + Send;

    fn find_transaction_by_id(
        &self,
        workspace_id: Uuid,
        transaction_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<Transaction>>> + Send;

    /// Atomically checks optional `Idempotency-Key`, locks `plan.lock_account_ids_sorted` in ascending
    /// UUID order (`FOR UPDATE`), applies `plan.deltas`, inserts the transaction, and commits.
    fn create_transaction_atomic(
        &self,
        record: NewTransactionRecord,
        plan: BalanceMutationPlan,
        idempotency: Option<IdempotencySpec>,
    ) -> impl Future<Output = AppResult<Transaction>> + Send;

    /// Atomically locks all old & new touched accounts in ascending UUID order (`FOR UPDATE`),
    /// verifies the transaction is still active, applies net `plan.deltas`, updates the row, and commits.
    fn update_transaction_atomic(
        &self,
        workspace_id: Uuid,
        transaction_id: Uuid,
        updated: TransactionMutationData,
        plan: BalanceMutationPlan,
    ) -> impl Future<Output = AppResult<Transaction>> + Send;

    /// Atomically locks touched accounts in ascending UUID order (`FOR UPDATE`), reverses the
    /// transaction's balance effect, soft-deletes (`deleted_at = NOW()`), and commits.
    fn soft_delete_transaction_atomic(
        &self,
        workspace_id: Uuid,
        transaction_id: Uuid,
        plan: BalanceMutationPlan,
    ) -> impl Future<Output = AppResult<()>> + Send;

    /// Returns cumulative active `REFUND` amount already linked to `original_tx_id`.
    fn sum_linked_refunds(
        &self,
        workspace_id: Uuid,
        original_tx_id: Uuid,
    ) -> impl Future<Output = AppResult<Decimal>> + Send;

    /// Atomically locks target account (`FOR UPDATE`), applies balance delta, inserts the parent
    /// split transaction, and bulk-inserts all child `transaction_splits` rows.
    fn create_split_transaction_atomic(
        &self,
        record: NewTransactionRecord,
        splits: Vec<NewSplitItemRecord>,
        plan: BalanceMutationPlan,
    ) -> impl Future<Output = AppResult<(Transaction, Vec<TransactionSplit>)>> + Send;

    fn list_splits_for_transaction(
        &self,
        workspace_id: Uuid,
        transaction_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<TransactionSplit>>> + Send;

    /// Atomically locks receiving account (`FOR UPDATE`), credits `settlement_amount`, records a
    /// Contra-Expense `REFUND` settlement transaction, and increments `reimbursed_amount` on `original_tx_id`.
    fn settle_reimbursement_atomic(
        &self,
        original_tx_id: Uuid,
        settlement_record: NewTransactionRecord,
        settlement_amount: Decimal,
        plan: BalanceMutationPlan,
    ) -> impl Future<Output = AppResult<(Transaction, Transaction)>> + Send;

    /// Filtered ledger search with optional SQL pagination (returns `(rows, total_matching_rows)`).
    fn query_transactions(
        &self,
        workspace_id: Uuid,
        filter: &TransactionListFilter,
    ) -> impl Future<Output = AppResult<(Vec<Transaction>, u64)>> + Send;

    /// Single-query batch loader for child split lines (`WHERE workspace_id = $1 AND transaction_id = ANY($2)`).
    fn list_splits_by_transaction_ids(
        &self,
        workspace_id: Uuid,
        transaction_ids: &[Uuid],
    ) -> impl Future<Output = AppResult<Vec<TransactionSplit>>> + Send;

    /// Single-SQL bulk category triage (`WHERE workspace_id = $1 AND id = ANY($2::uuid[])`) with optional
    /// atomic upsert into `categorization_rules`.
    fn bulk_categorize_atomic(
        &self,
        workspace_id: Uuid,
        tx_ids: &[Uuid],
        category_id: Uuid,
        category_kind: CategoryKind,
        learned_rule: Option<LearnedRuleUpsertSpec>,
    ) -> impl Future<Output = AppResult<(u64, Option<Uuid>)>> + Send;
}
