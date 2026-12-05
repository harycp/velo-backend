//! Framework-agnostic persistence port (`CategoryStore`) for workspace Categories (50/30/20),
//! User-Learned Categorization Rules, and Global Indonesian Merchant Dictionary lookups.

use std::future::Future;

use uuid::Uuid;

use crate::{
    domain::{
        category::{BudgetGroup, CategorizationRule, Category, CategoryKind, RuleDirection},
        common::{GlobalMerchantRule, MerchantMatchOperator},
    },
    pkg::error::AppResult,
};

#[derive(Debug, Clone)]
pub struct NewCategoryRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub kind: CategoryKind,
    pub budget_group: Option<BudgetGroup>,
    pub icon_slug: Option<String>,
    pub color_hex: Option<String>,
    pub sort_order: i16,
}

#[derive(Debug, Clone)]
pub struct UpdateCategoryPatch {
    pub parent_id: Option<Uuid>,
    pub name: Option<String>,
    pub budget_group: Option<BudgetGroup>,
    pub icon_slug: Option<Option<String>>,
    pub color_hex: Option<Option<String>>,
    pub sort_order: Option<i16>,
}

#[derive(Debug, Clone)]
pub struct NewRuleRecord {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub priority: i16,
    pub match_operator: MerchantMatchOperator,
    pub pattern_upper: String,
    pub direction: RuleDirection,
    pub canonical_merchant_name: Option<String>,
    pub target_category_id: Uuid,
    pub created_by: Uuid,
}

#[derive(Debug, Clone)]
pub struct UpdateRulePatch {
    pub priority: Option<i16>,
    pub match_operator: Option<MerchantMatchOperator>,
    pub pattern_upper: Option<String>,
    pub direction: Option<RuleDirection>,
    pub canonical_merchant_name: Option<Option<String>>,
    pub target_category_id: Option<Uuid>,
    pub is_active: Option<bool>,
}

pub trait CategoryStore: Send + Sync + Clone + 'static {
    fn create_category(
        &self,
        record: NewCategoryRecord,
    ) -> impl Future<Output = AppResult<Category>> + Send;

    fn list_categories(
        &self,
        workspace_id: Uuid,
        kind: Option<CategoryKind>,
        include_archived: bool,
    ) -> impl Future<Output = AppResult<Vec<Category>>> + Send;

    fn find_category_by_id(
        &self,
        workspace_id: Uuid,
        category_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<Category>>> + Send;

    fn update_category(
        &self,
        workspace_id: Uuid,
        category_id: Uuid,
        patch: UpdateCategoryPatch,
    ) -> impl Future<Output = AppResult<Category>> + Send;

    fn count_active_subcategories(
        &self,
        workspace_id: Uuid,
        parent_id: Uuid,
    ) -> impl Future<Output = AppResult<i64>> + Send;

    fn archive_category(
        &self,
        workspace_id: Uuid,
        category_id: Uuid,
    ) -> impl Future<Output = AppResult<()>> + Send;

    fn create_rule(
        &self,
        record: NewRuleRecord,
    ) -> impl Future<Output = AppResult<CategorizationRule>> + Send;

    fn list_rules(
        &self,
        workspace_id: Uuid,
    ) -> impl Future<Output = AppResult<Vec<CategorizationRule>>> + Send;

    fn find_rule_by_id(
        &self,
        workspace_id: Uuid,
        rule_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<CategorizationRule>>> + Send;

    fn update_rule(
        &self,
        workspace_id: Uuid,
        rule_id: Uuid,
        patch: UpdateRulePatch,
    ) -> impl Future<Output = AppResult<CategorizationRule>> + Send;

    fn delete_rule(
        &self,
        workspace_id: Uuid,
        rule_id: Uuid,
    ) -> impl Future<Output = AppResult<()>> + Send;

    fn list_global_merchant_rules(
        &self,
    ) -> impl Future<Output = AppResult<Vec<GlobalMerchantRule>>> + Send;
}
