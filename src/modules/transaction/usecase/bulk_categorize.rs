//! Bulk triage for `Uncategorized` inbox transactions in a single SQL statement,
//! with optional atomic upsert of a workspace `categorization_rules` entry.

use std::collections::BTreeSet;

use uuid::Uuid;

use super::TransactionUsecase;
use crate::{
    domain::{
        category::{CategoryKind, RuleDirection},
        common::{MerchantMatchOperator, WorkspaceAuthCtx},
        transaction::{BulkCategorizeRequest, BulkCategorizeResponse},
    },
    modules::transaction::ports::{LearnedRuleUpsertSpec, TransactionStore},
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        security::rbac::require_writer,
    },
};

const MAX_BULK_TRIAGE_IDS: usize = 200;

impl<R: TransactionStore> TransactionUsecase<R> {
    pub async fn bulk_categorize(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: BulkCategorizeRequest,
    ) -> AppResult<BulkCategorizeResponse> {
        // 1. Enforce writer RBAC permission and validate batch size bounds (1..=200 unique IDs)
        require_writer(ctx)?;
        let unique_ids: Vec<Uuid> = req
            .transaction_ids
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if unique_ids.is_empty() || unique_ids.len() > MAX_BULK_TRIAGE_IDS {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "transactionIds harus berisi antara 1 sampai 200 transaksi",
            ));
        }

        // 2. Verify target category exists and is active inside ctx.workspace_id
        let target_cat = self
            .repo
            .find_category_kind(ctx.workspace_id, req.category_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(
                    ErrorReason::NotFound,
                    "Kategori tujuan tidak ditemukan pada workspace ini",
                )
            })?;

        // 3. Optionally build a workspace-learned categorization rule when `createRule = true`
        let learned_rule = if req.create_rule.unwrap_or(false) {
            let raw_pattern = req.rule_pattern.unwrap_or_default();
            if raw_pattern.trim().is_empty() {
                return Err(AppError::bad_request(
                    ErrorReason::ValidationError,
                    "rulePattern wajib diisi saat createRule bernilai true",
                ));
            }
            let default_dir = match target_cat.kind {
                CategoryKind::Income => RuleDirection::Incoming,
                CategoryKind::Expense => RuleDirection::Outgoing,
            };
            Some(LearnedRuleUpsertSpec {
                id: Uuid::now_v7(),
                priority: req.rule_priority.unwrap_or(100),
                match_operator: req.rule_operator.unwrap_or(MerchantMatchOperator::Contains),
                pattern_upper: raw_pattern.to_ascii_uppercase(),
                direction: req.rule_direction.unwrap_or(default_dir),
                canonical_merchant_name: Self::trim_optional(req.canonical_merchant_name),
                target_category_id: target_cat.id,
                created_by: ctx.user_id,
            })
        } else {
            None
        };

        // 4. Execute single-SQL bulk UPDATE (`WHERE workspace_id = $1 AND id = ANY($2)`) + optional rule upsert atomically
        let (updated_count, created_rule_id) = self
            .repo
            .bulk_categorize_atomic(
                ctx.workspace_id,
                &unique_ids,
                target_cat.id,
                target_cat.kind,
                learned_rule,
            )
            .await?;

        Ok(BulkCategorizeResponse {
            updated_count,
            created_rule_id,
        })
    }
}
