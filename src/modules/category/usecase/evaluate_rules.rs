//! Pure deterministic, ReDoS-free categorization rule evaluation engine (sub-millisecond in RAM).
//! Evaluation priority:
//!   1. Workspace User-Learned Rules (ordered by priority ASC, EXACT -> STARTS_WITH -> CONTAINS, id ASC)
//!   2. Global Indonesian Merchant Dictionary (ordered by priority ASC, EXACT -> STARTS_WITH -> CONTAINS, id ASC)
//!   3. Fallback to workspace's protected `Belum Dikategorikan` bucket (`needs_category_review = true`)

use crate::{
    domain::{
        category::{
            CategorizationRule, Category, EvaluateRuleRequest, RuleDirection, RuleEvaluationResult,
            RuleMatchSource,
        },
        common::{GlobalMerchantRule, MerchantMatchOperator, WorkspaceAuthCtx},
    },
    modules::category::{ports::CategoryStore, usecase::CategoryUsecase},
    pkg::error::AppResult,
};

const fn operator_specificity_rank(op: MerchantMatchOperator) -> u8 {
    match op {
        MerchantMatchOperator::Exact => 0,
        MerchantMatchOperator::StartsWith => 1,
        MerchantMatchOperator::Contains => 2,
    }
}

/// Normalizes a bank statement description by trimming and collapsing whitespace into uppercase.
#[must_use]
pub fn normalize_haystack_upper(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase()
}

/// Pure, zero-I/O deterministic rule evaluation function reusable by both HTTP preview and
/// Epic 3 bank statement ingestion (`FIN-305`/`FIN-306`).
#[must_use]
pub fn evaluate_description(
    raw_description: &str,
    tx_direction: RuleDirection,
    workspace_rules: &[CategorizationRule],
    global_rules: &[GlobalMerchantRule],
    workspace_categories: &[Category],
) -> RuleEvaluationResult {
    let haystack_upper = normalize_haystack_upper(raw_description);

    // 1. Evaluate active workspace user-learned rules first (priority ASC -> EXACT -> STARTS_WITH -> CONTAINS)
    let mut ordered_ws_rules: Vec<&CategorizationRule> = workspace_rules
        .iter()
        .filter(|r| r.is_active && r.direction.matches(tx_direction))
        .collect();
    ordered_ws_rules.sort_by_key(|r| {
        (
            r.priority,
            operator_specificity_rank(r.match_operator),
            r.id,
        )
    });

    for rule in ordered_ws_rules {
        if rule
            .match_operator
            .matches(&haystack_upper, &rule.pattern_upper)
        {
            if let Some(cat) = workspace_categories
                .iter()
                .find(|c| c.id == rule.target_category_id && c.archived_at.is_none())
            {
                return RuleEvaluationResult {
                    matched: true,
                    source: RuleMatchSource::WorkspaceRule,
                    category_id: Some(cat.id),
                    category_slug: cat.slug.clone(),
                    category_name: Some(cat.name.clone()),
                    canonical_merchant_name: rule.canonical_merchant_name.clone(),
                    suggested_tx_type: Some(cat.kind.as_str().to_string()),
                    is_micro_interest: false,
                    needs_category_review: false,
                    matched_rule_id: Some(rule.id),
                };
            }
        }
    }

    // 2. Fall through to global Indonesian merchant dictionary (priority ASC -> operator rank -> id)
    let mut ordered_global: Vec<&GlobalMerchantRule> = global_rules
        .iter()
        .filter(|r| {
            RuleDirection::parse(&r.direction)
                .unwrap_or(RuleDirection::Any)
                .matches(tx_direction)
        })
        .collect();
    ordered_global.sort_by_key(|r| {
        (
            r.priority,
            operator_specificity_rank(r.match_operator),
            r.id,
        )
    });

    for rule in ordered_global {
        if rule
            .match_operator
            .matches(&haystack_upper, &rule.pattern_upper)
        {
            let resolved_cat = workspace_categories.iter().find(|c| {
                c.archived_at.is_none()
                    && c.slug.as_deref() == Some(rule.suggested_category_slug.as_str())
            });
            return RuleEvaluationResult {
                matched: true,
                source: RuleMatchSource::GlobalMerchantDictionary,
                category_id: resolved_cat.map(|c| c.id),
                category_slug: Some(rule.suggested_category_slug.clone()),
                category_name: resolved_cat.map(|c| c.name.clone()),
                canonical_merchant_name: Some(rule.canonical_merchant_name.clone()),
                suggested_tx_type: Some(rule.suggested_tx_type.clone()),
                is_micro_interest: rule.is_micro_interest,
                needs_category_review: resolved_cat.is_none(),
                matched_rule_id: Some(rule.id),
            };
        }
    }

    // 3. Unmatched: route to protected `Belum Dikategorikan` inbox bucket with `needs_category_review = true`
    let uncat = workspace_categories
        .iter()
        .find(|c| c.is_uncategorized_bucket && c.archived_at.is_none());

    RuleEvaluationResult {
        matched: false,
        source: RuleMatchSource::FallbackUncategorized,
        category_id: uncat.map(|c| c.id),
        category_slug: uncat.and_then(|c| c.slug.clone()),
        category_name: uncat.map(|c| c.name.clone()),
        canonical_merchant_name: None,
        suggested_tx_type: None,
        is_micro_interest: false,
        needs_category_review: true,
        matched_rule_id: None,
    }
}

impl<R: CategoryStore> CategoryUsecase<R> {
    pub async fn evaluate_rule_preview(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: EvaluateRuleRequest,
    ) -> AppResult<RuleEvaluationResult> {
        // 1. Load workspace rules, active categories, and global Indonesian merchant dictionary
        let ws_rules = self.repo.list_rules(ctx.workspace_id).await?;
        let categories = self
            .repo
            .list_categories(ctx.workspace_id, None, false)
            .await?;
        let global_rules = self.repo.list_global_merchant_rules().await?;

        // 2. Run pure deterministic in-memory evaluation (0 LLM calls, sub-millisecond)
        Ok(evaluate_description(
            &req.description,
            req.direction,
            &ws_rules,
            &global_rules,
            &categories,
        ))
    }
}
