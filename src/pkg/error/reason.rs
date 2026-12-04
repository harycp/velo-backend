//! Authoritative dictionary of machine-readable status & error reasons (`status` JSON field).
//! Never hardcode raw status strings inside Usecase or Handler layers.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SuccessReason {
    Ok,
    Created,
}

impl SuccessReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Created => "CREATED",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorReason {
    // Generic, Transport & Security Reasons
    BadRequest,
    ValidationError,
    InvalidJsonPayload,
    InvalidCalendarPeriod,
    Unauthorized,
    InvalidCredentials,
    EmailNotVerified,
    InvalidOrExpiredToken,
    InvalidOrExpiredOtp,
    Forbidden,
    WorkspaceAccessDenied,
    InsufficientWorkspaceRole,
    NotFound,
    Conflict,
    DuplicateEmail,
    DuplicateIdempotencyRequest,
    RateLimitExceeded,
    PayloadTooLarge,
    InternalServerError,
    ServiceUnavailable,

    // Account & Category Domain Reasons
    DuplicateAccountName,
    AccountHasActiveTransactions,
    DuplicateCategoryName,
    CategoryKindMismatch,
    ProtectedSystemCategory,

    // Transaction, Split, Refund & Reimbursement Reasons
    InvalidSelfTransferSameAccount,
    MissingTransferDestination,
    UnexpectedTransferDestination,
    SplitAmountSumMismatch,
    ReimbursedExceedsTransactionAmount,
    RefundExceedsOriginalExpense,
    InvalidFutureTransactionDate,

    // Bank Statement Ingestion & Reconciliation Reasons
    UnsupportedStatementFormat,
    PdfPasswordRequired,
    InvalidPdfPassword,
    StatementPageLimitExceeded,
    StatementAlreadyImported,
    StatementAccountMismatch,
    StatementChecksumMismatch,
    RunningBalanceDiscrepancy,
    ImportBatchNotStaged,
    ImportBatchExpired,

    // Budget, Savings Goal, Investment & Attachment Reasons
    DuplicateMonthlyBudgetCategory,
    GoalAllocationExceedsAccountBalance,
    EmergencyFundGoalAlreadyExists,
    InsufficientInvestmentUnits,
    DisallowedAttachmentFileType,
    InvalidAttachmentSignature,
}
