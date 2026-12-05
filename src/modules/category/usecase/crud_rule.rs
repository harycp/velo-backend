use uuid::Uuid;

use crate::{
    domain::{
        category::{CategorizationRule, CreateRuleRequest, RuleDirection, UpdateRuleRequest},
        common::WorkspaceAuthCtx,
    },
    modules::category::{
        ports::{CategoryStore, NewRuleRecord, UpdateRulePatch},
        usecase::CategoryUsecase,
    },
    pkg::error::{AppError, AppResult, ErrorReason},
};

impl<R: CategoryStore> CategoryUsecase<R> {
    fn normalize_rule_pattern(raw: &str) -> AppResult<String> {
        if raw.trim().is_empty() {
            return Err(AppError::bad_request(
                ErrorReason::ValidationError,
                "Pola pencocokan aturan tidak boleh kosong",
            ));
        }
        // Preserve intentional trailing/leading delimiter spaces (e.g. "IDM ", "FMI ") while uppercasing
        Ok(raw.to_ascii_uppercase())
    }

    pub async fn create_rule(
        &self,
        ctx: &WorkspaceAuthCtx,
        req: CreateRuleRequest,
    ) -> AppResult<CategorizationRule> {
        // 1. Enforce writer role and verify target category belongs to ctx.workspace_id
        Self::require_writer(ctx)?;
        let _target = self
            .repo
            .find_category_by_id(ctx.workspace_id, req.target_category_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(
                    ErrorReason::NotFound,
                    "Kategori tujuan aturan tidak ditemukan pada workspace ini",
                )
            })?;

        // 2. Normalize pattern to uppercase (ReDoS-free plain string matching) and persist rule
        let pattern_upper = Self::normalize_rule_pattern(&req.pattern)?;
        let record = NewRuleRecord {
            id: Uuid::now_v7(),
            workspace_id: ctx.workspace_id,
            priority: req.priority.unwrap_or(100),
            match_operator: req.match_operator,
            pattern_upper,
            direction: req.direction.unwrap_or(RuleDirection::Any),
            canonical_merchant_name: Self::trim_optional(req.canonical_merchant_name),
            target_category_id: req.target_category_id,
            created_by: ctx.user_id,
        };
        self.repo.create_rule(record).await
    }

    pub async fn list_rules(&self, ctx: &WorkspaceAuthCtx) -> AppResult<Vec<CategorizationRule>> {
        // 1. Return workspace categorization rules ordered by priority ASC
        self.repo.list_rules(ctx.workspace_id).await
    }

    pub async fn update_rule(
        &self,
        ctx: &WorkspaceAuthCtx,
        rule_id: Uuid,
        req: UpdateRuleRequest,
    ) -> AppResult<CategorizationRule> {
        // 1. Enforce writer role and verify rule exists in ctx.workspace_id
        Self::require_writer(ctx)?;
        let _existing = self
            .repo
            .find_rule_by_id(ctx.workspace_id, rule_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found(ErrorReason::NotFound, "Aturan kategorisasi tidak ditemukan")
            })?;

        // 2. Validate optional target category and pattern
        if let Some(target_id) = req.target_category_id {
            let _ = self
                .repo
                .find_category_by_id(ctx.workspace_id, target_id)
                .await?
                .ok_or_else(|| {
                    AppError::not_found(
                        ErrorReason::NotFound,
                        "Kategori tujuan aturan tidak ditemukan pada workspace ini",
                    )
                })?;
        }
        let pattern_upper = match req.pattern {
            Some(ref raw) => Some(Self::normalize_rule_pattern(raw)?),
            None => None,
        };

        let patch = UpdateRulePatch {
            priority: req.priority,
            match_operator: req.match_operator,
            pattern_upper,
            direction: req.direction,
            canonical_merchant_name: req
                .canonical_merchant_name
                .map(|v| Self::trim_optional(Some(v))),
            target_category_id: req.target_category_id,
            is_active: req.is_active,
        };
        self.repo
            .update_rule(ctx.workspace_id, rule_id, patch)
            .await
    }

    pub async fn delete_rule(&self, ctx: &WorkspaceAuthCtx, rule_id: Uuid) -> AppResult<()> {
        // 1. Enforce writer role and delete workspace rule
        Self::require_writer(ctx)?;
        self.repo.delete_rule(ctx.workspace_id, rule_id).await
    }
}
