//! Pure domain entities and parser contracts for Zero-Retention Bank Statement Ingestion
//! (`FIN-301` through `FIN-306`). Strictly uses `rust_decimal::Decimal` and ISO-8601 dates,
//! with zero HTTP, database, or PDF library dependencies.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};
use uuid::Uuid;
use validator::Validate;

use crate::domain::{common::iso_date, transaction::TransactionType};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StatementFileFormat {
    Pdf,
    Csv,
}

impl StatementFileFormat {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::Csv => "CSV",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PDF" => Some(Self::Pdf),
            "CSV" => Some(Self::Csv),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StatementDirection {
    Incoming,
    Outgoing,
}

impl StatementDirection {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incoming => "INCOMING",
            Self::Outgoing => "OUTGOING",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "INCOMING" => Some(Self::Incoming),
            "OUTGOING" => Some(Self::Outgoing),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ImportBatchStatus {
    Staged,
    Committed,
    Discarded,
}

impl ImportBatchStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Staged => "STAGED",
            Self::Committed => "COMMITTED",
            Self::Discarded => "DISCARDED",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "STAGED" => Some(Self::Staged),
            "COMMITTED" => Some(Self::Committed),
            "DISCARDED" => Some(Self::Discarded),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StagingMatchKind {
    NewEntry,
    ExactDuplicate,
    CrossBankSelfTransfer,
    TransitBridgeTransfer,
    AdaptiveCashOrTopup,
    RefundCandidate,
    FeeAttached,
}

impl StagingMatchKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NewEntry => "NEW_ENTRY",
            Self::ExactDuplicate => "EXACT_DUPLICATE",
            Self::CrossBankSelfTransfer => "CROSS_BANK_SELF_TRANSFER",
            Self::TransitBridgeTransfer => "TRANSIT_BRIDGE_TRANSFER",
            Self::AdaptiveCashOrTopup => "ADAPTIVE_CASH_OR_TOPUP",
            Self::RefundCandidate => "REFUND_CANDIDATE",
            Self::FeeAttached => "FEE_ATTACHED",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "NEW_ENTRY" => Some(Self::NewEntry),
            "EXACT_DUPLICATE" => Some(Self::ExactDuplicate),
            "CROSS_BANK_SELF_TRANSFER" => Some(Self::CrossBankSelfTransfer),
            "TRANSIT_BRIDGE_TRANSFER" => Some(Self::TransitBridgeTransfer),
            "ADAPTIVE_CASH_OR_TOPUP" => Some(Self::AdaptiveCashOrTopup),
            "REFUND_CANDIDATE" => Some(Self::RefundCandidate),
            "FEE_ATTACHED" => Some(Self::FeeAttached),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StagingResolutionAction {
    Import,
    Skip,
    MergeTransfer,
}

impl StagingResolutionAction {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Import => "IMPORT",
            Self::Skip => "SKIP",
            Self::MergeTransfer => "MERGE_TRANSFER",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "IMPORT" => Some(Self::Import),
            "SKIP" => Some(Self::Skip),
            "MERGE_TRANSFER" => Some(Self::MergeTransfer),
            _ => None,
        }
    }
}

/// Single chronological line item extracted from a bank statement before checksum verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedStatementRow {
    pub row_index: u32,
    #[serde(with = "iso_date")]
    pub transaction_date: Date,
    #[serde(default, with = "iso_date::option")]
    pub posted_date: Option<Date>,
    pub direction: StatementDirection,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    /// Printed end-of-row balance when present on the statement.
    /// `None` on mid-day sparse rows (e.g., BCA prints `SALDO` only on the last row of a date).
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub statement_end_balance: Option<Decimal>,
    pub raw_description: String,
    pub cleaned_description: String,
    pub counterparty_name: Option<String>,
    pub counterparty_bank: Option<String>,
    pub counterparty_account: Option<String>,
    pub sub_type: Option<String>,
    pub notes: Option<String>,
    pub is_micro_interest: bool,
}

/// Unified bank statement representation emitted by every `StatementParser` adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedStatement {
    pub institution_code: String,
    pub file_format: StatementFileFormat,
    pub serial_number: Option<String>,
    pub account_number: Option<String>,
    pub holder_name: Option<String>,
    #[serde(with = "iso_date")]
    pub period_start: Date,
    #[serde(with = "iso_date")]
    pub period_end: Date,
    #[serde(with = "rust_decimal::serde::str")]
    pub starting_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_incoming: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_outgoing: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ending_balance: Decimal,
    /// Optional footer count of incoming/CR rows for banks that report it (e.g., BCA).
    pub expected_incoming_count: Option<usize>,
    /// Optional footer count of outgoing/DB rows for banks that report it (e.g., BCA).
    pub expected_outgoing_count: Option<usize>,
    pub rows: Vec<ParsedStatementRow>,
}

/// Verified row after passing the Mathematical Checksum Gate, carrying its exact
/// reconstructed running balance and deterministic SHA-256 deduplication fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedStatementRow {
    pub row: ParsedStatementRow,
    #[serde(with = "rust_decimal::serde::str")]
    pub computed_end_balance: Decimal,
    pub dedup_fingerprint: String,
}

/// Statement that passed every mathematical integrity check (`starting + in - out == ending`
/// and running-balance verification per row).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedStatement {
    pub statement: ParsedStatement,
    pub file_sha256: String,
    pub rows: Vec<VerifiedStatementRow>,
}

/// Persisted statement staging batch (`import_batches`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportBatch {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub uploaded_by: Uuid,
    pub account_id: Option<Uuid>,
    pub proposed_account_name: Option<String>,
    pub detected_account_number: Option<String>,
    pub detected_holder_name: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub detected_opening_balance: Option<Decimal>,
    pub institution_code: String,
    pub file_format: StatementFileFormat,
    pub original_filename: String,
    pub file_sha256: String,
    pub statement_serial_number: Option<String>,
    #[serde(with = "iso_date")]
    pub period_start: Date,
    #[serde(with = "iso_date")]
    pub period_end: Date,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_starting_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_total_incoming: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_total_outgoing: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_ending_balance: Decimal,
    pub total_rows: i32,
    pub status: ImportBatchStatus,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub committed_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// Persisted staging line item (`import_staging_rows`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportStagingRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub batch_id: Uuid,
    pub row_index: i32,
    #[serde(with = "iso_date")]
    pub transaction_date: Date,
    #[serde(default, with = "iso_date::option")]
    pub posted_date: Option<Date>,
    pub direction: StatementDirection,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub fee_amount: Decimal,
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub statement_end_balance: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub computed_end_balance: Decimal,
    pub raw_description: String,
    pub cleaned_description: String,
    pub counterparty_name: Option<String>,
    pub counterparty_bank: Option<String>,
    pub counterparty_account: Option<String>,
    pub sub_type: Option<String>,
    pub notes: Option<String>,
    pub is_micro_interest: bool,
    pub dedup_fingerprint: String,
    pub match_kind: StagingMatchKind,
    pub linked_existing_tx_id: Option<Uuid>,
    pub proposed_tx_type: TransactionType,
    pub proposed_destination_account_id: Option<Uuid>,
    pub proposed_category_id: Option<Uuid>,
    pub needs_review: bool,
    pub resolution_action: StagingResolutionAction,
    pub save_as_rule: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// Lightweight projection of an existing workspace ledger transaction used by the smart pairing
/// engine (`FIN-305`) to detect cross-bank self-transfers and e-wallet transit bridges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingTransactionCandidate {
    pub id: Uuid,
    pub account_id: Uuid,
    pub institution_code: String,
    pub account_number_clean: Option<String>,
    pub account_holder_name: Option<String>,
    pub tx_type: TransactionType,
    pub transaction_date: Date,
    pub posted_date: Option<Date>,
    pub amount: Decimal,
    pub description: String,
    pub raw_bank_description: Option<String>,
}

/// Proposal surfaced when an uploaded statement belongs to a bank account not yet registered
/// in the workspace; approved automatically during commit (`FIN-306`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposedAutoAccount {
    pub institution_code: String,
    pub proposed_name: String,
    pub account_number_clean: Option<String>,
    pub holder_name: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub opening_balance: Decimal,
    #[serde(with = "iso_date")]
    pub opening_balance_date: Date,
}

/// High-level breakdown counters displayed at the top of the Staging Workbench UI.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadStatementSummary {
    pub total_rows: usize,
    pub new_entry_count: usize,
    pub exact_duplicate_count: usize,
    pub cross_bank_transfer_count: usize,
    pub transit_bridge_count: usize,
    pub adaptive_cash_or_topup_count: usize,
    pub refund_candidate_count: usize,
    pub fee_attached_count: usize,
    pub needs_review_count: usize,
}

impl UploadStatementSummary {
    #[must_use]
    pub fn from_rows(rows: &[ImportStagingRow]) -> Self {
        let mut s = Self {
            total_rows: rows.len(),
            ..Self::default()
        };
        for row in rows {
            match row.match_kind {
                StagingMatchKind::NewEntry => s.new_entry_count += 1,
                StagingMatchKind::ExactDuplicate => s.exact_duplicate_count += 1,
                StagingMatchKind::CrossBankSelfTransfer => s.cross_bank_transfer_count += 1,
                StagingMatchKind::TransitBridgeTransfer => s.transit_bridge_count += 1,
                StagingMatchKind::AdaptiveCashOrTopup => s.adaptive_cash_or_topup_count += 1,
                StagingMatchKind::RefundCandidate => s.refund_candidate_count += 1,
                StagingMatchKind::FeeAttached => s.fee_attached_count += 1,
            }
            if row.needs_review {
                s.needs_review_count += 1;
            }
        }
        s
    }
}

/// Response payload returned after Zero-Retention upload, verification, and smart staging.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadStatementResponse {
    pub batch: ImportBatch,
    pub proposed_account: Option<ProposedAutoAccount>,
    pub summary: UploadStatementSummary,
    pub rows: Vec<ImportStagingRow>,
}

/// Optional query filter for `GET /api/v1/imports/{batchId}`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetImportBatchQuery {
    pub needs_review: Option<bool>,
}

/// Single row mutation inside `PATCH /api/v1/imports/{batchId}/rows`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct StagingRowPatchItem {
    pub row_id: Uuid,
    pub proposed_tx_type: Option<TransactionType>,
    pub proposed_category_id: Option<Uuid>,
    pub proposed_destination_account_id: Option<Uuid>,
    #[validate(length(min = 1, max = 255))]
    pub cleaned_description: Option<String>,
    #[validate(length(max = 1000))]
    pub notes: Option<String>,
    pub resolution_action: Option<StagingResolutionAction>,
    pub save_as_rule: Option<bool>,
}

/// Batch update payload for `PATCH /api/v1/imports/{batchId}/rows`.
#[derive(Debug, Clone, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStagingRowsRequest {
    #[validate(length(min = 1, max = 500))]
    #[validate(nested)]
    pub rows: Vec<StagingRowPatchItem>,
}

/// Optional commit configuration for `POST /api/v1/imports/{batchId}/commit`.
#[derive(Debug, Clone, Default, Deserialize, Validate)]
#[serde(rename_all = "camelCase")]
pub struct CommitBatchRequest {
    /// Automatically create the detected bank account when `batch.account_id` is `None` (default `true`).
    pub approve_auto_create_account: Option<bool>,
    /// Optional custom name override for the auto-created bank account.
    #[validate(length(min = 1, max = 100))]
    pub account_name: Option<String>,
    /// Optional explicit existing account override instead of auto-creating.
    pub account_id: Option<Uuid>,
}

/// Result returned after atomic ACID `UNNEST` batch commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitBatchResponse {
    pub batch_id: Uuid,
    pub account_id: Uuid,
    pub auto_created_account: bool,
    pub inserted_transactions_count: usize,
    pub merged_transfers_count: usize,
    pub skipped_rows_count: usize,
    pub created_rules_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub updated_cached_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub statement_ending_balance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub balance_discrepancy: Decimal,
    pub reconciliation_id: Uuid,
}

/// Result returned when cancelling (`DELETE /api/v1/imports/{batchId}`) a staged batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscardBatchResponse {
    pub batch_id: Uuid,
    pub status: ImportBatchStatus,
}
