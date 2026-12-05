use rust_decimal::Decimal;
use uuid::Uuid;

use crate::{
    domain::{
        common::WorkspaceAuthCtx,
        transaction::{
            CreateTransactionRequest, Transaction, TransactionSource, TransactionStatus,
        },
    },
    modules::transaction::{
        ports::{IdempotencySpec, NewTransactionRecord, TransactionMutationData, TransactionStore},
        usecase::{
            balance_calculator::{plan_create, BalanceSpec},
            TransactionUsecase, ValidatedLedgerFields,
        },
    },
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        security::{jwt::sha256_hex, rbac::require_writer},
    },
};

const CREATE_TX_ENDPOINT: &str = "POST /api/v1/transactions";

impl<R: TransactionStore> TransactionUsecase<R> {
    pub async fn create_transaction(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: CreateTransactionRequest,
        idempotency_key: Option<String>,
    ) -> AppResult<Transaction> {
        // 1. Enforce writer RBAC permission (OWNER or EDITOR)
        require_writer(ctx)?;

        // 2. Validate accounting & transfer/category/fee domain invariants
        let status = req.status.unwrap_or(TransactionStatus::Completed);
        let fee_amount = req.fee_amount.unwrap_or(Decimal::ZERO);
        let fields = ValidatedLedgerFields {
            tx_type: req.tx_type,
            account_id: req.account_id,
            destination_account_id: req.destination_account_id,
            category_id: req.category_id,
            amount: req.amount,
            adjustment_direction: req.adjustment_direction,
            fee_amount,
            fee_category_id: req.fee_category_id,
        };
        self.validate_ledger_fields(ctx.workspace_id, &fields)
            .await?;

        // 3. Build deterministic ascending-UUID lock & balance delta plan
        let spec = BalanceSpec {
            tx_type: req.tx_type,
            status,
            account_id: req.account_id,
            destination_account_id: req.destination_account_id,
            amount: req.amount,
            fee_amount,
            adjustment_direction: req.adjustment_direction,
        };
        let plan = plan_create(&spec);

        // 4. Hash canonical request payload if Idempotency-Key header is provided
        let idempotency = match idempotency_key
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
        {
            Some(key) => {
                if key.len() > 128 {
                    return Err(AppError::bad_request(
                        ErrorReason::ValidationError,
                        "Header Idempotency-Key maksimal 128 karakter",
                    ));
                }
                let canonical = serde_json::to_string(&req).map_err(|err| {
                    AppError::internal(format!("Failed to hash idempotent request: {err}"))
                })?;
                Some(IdempotencySpec {
                    user_id: ctx.user_id,
                    key,
                    endpoint: CREATE_TX_ENDPOINT.to_string(),
                    request_hash: sha256_hex(&format!("{}:{canonical}", ctx.workspace_id)),
                })
            }
            None => None,
        };

        // 5. Execute atomic transaction: idempotency claim -> FOR UPDATE locks -> balance deltas -> insert
        let record = NewTransactionRecord {
            id: Uuid::now_v7(),
            workspace_id: ctx.workspace_id,
            created_by: ctx.user_id,
            source_type: TransactionSource::Manual,
            is_split: false,
            is_micro_interest: req.is_micro_interest.unwrap_or(false),
            needs_category_review: req.needs_category_review.unwrap_or(false),
            is_reimbursable: req.is_reimbursable.unwrap_or(false),
            refund_of_transaction_id: None,
            data: TransactionMutationData {
                tx_type: req.tx_type,
                status,
                transaction_date: req.transaction_date,
                posted_date: req.posted_date,
                account_id: req.account_id,
                destination_account_id: req.destination_account_id,
                category_id: req.category_id,
                amount: req.amount,
                adjustment_direction: req.adjustment_direction,
                fee_amount,
                fee_category_id: req.fee_category_id,
                description: req.description.trim().to_string(),
                notes: Self::trim_optional(req.notes),
                payment_method: Self::trim_optional(req.payment_method),
            },
        };

        self.repo
            .create_transaction_atomic(record, plan, idempotency)
            .await
    }
}
