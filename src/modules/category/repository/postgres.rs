//! PostgreSQL implementation of `CategoryStore`.
//! Strictly parameterized SQLx queries; every workspace entity locks `WHERE workspace_id = $1`.

use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    domain::{
        category::{BudgetGroup, CategorizationRule, Category, CategoryKind, RuleDirection},
        common::{GlobalMerchantRule, MerchantMatchOperator},
    },
    modules::category::ports::{
        CategoryStore, NewCategoryRecord, NewRuleRecord, UpdateCategoryPatch, UpdateRulePatch,
    },
    pkg::{
        database::map_sqlx_error,
        error::{AppError, AppResult, ErrorReason},
    },
};

const PG_UNIQUE_VIOLATION: &str = "23505";

#[derive(Clone)]
pub struct PostgresCategoryRepository {
    db_pool: PgPool,
}

impl PostgresCategoryRepository {
    #[must_use]
    pub const fn new(db_pool: PgPool) -> Self {
        Self { db_pool }
    }
}

#[derive(FromRow)]
struct CategoryRow {
    id: Uuid,
    workspace_id: Uuid,
    parent_id: Option<Uuid>,
    slug: Option<String>,
    name: String,
    kind: String,
    budget_group: Option<String>,
    is_system_default: bool,
    is_uncategorized_bucket: bool,
    icon_slug: Option<String>,
    color_hex: Option<String>,
    sort_order: i16,
    archived_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct CategorizationRuleRow {
    id: Uuid,
    workspace_id: Uuid,
    priority: i16,
    match_operator: String,
    pattern_upper: String,
    direction: String,
    canonical_merchant_name: Option<String>,
    target_category_id: Uuid,
    is_active: bool,
    created_by: Uuid,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct GlobalMerchantRow {
    id: Uuid,
    priority: i16,
    match_operator: String,
    pattern_upper: String,
    direction: String,
    canonical_merchant_name: String,
    suggested_tx_type: String,
    suggested_category_slug: String,
    is_micro_interest: bool,
}

fn parse_operator(raw: &str) -> AppResult<MerchantMatchOperator> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "EXACT" => Ok(MerchantMatchOperator::Exact),
        "STARTS_WITH" => Ok(MerchantMatchOperator::StartsWith),
        "CONTAINS" => Ok(MerchantMatchOperator::Contains),
        _ => Err(AppError::internal(format!(
            "Unknown match_operator in DB: {raw}"
        ))),
    }
}

fn map_category_row(row: CategoryRow) -> AppResult<Category> {
    let kind = CategoryKind::parse(&row.kind)
        .ok_or_else(|| AppError::internal(format!("Unknown category kind in DB: {}", row.kind)))?;
    let budget_group = row
        .budget_group
        .as_deref()
        .map(|g| {
            BudgetGroup::parse(g)
                .ok_or_else(|| AppError::internal(format!("Unknown budget_group in DB: {g}")))
        })
        .transpose()?;

    Ok(Category {
        id: row.id,
        workspace_id: row.workspace_id,
        parent_id: row.parent_id,
        slug: row.slug,
        name: row.name,
        kind,
        budget_group,
        is_system_default: row.is_system_default,
        is_uncategorized_bucket: row.is_uncategorized_bucket,
        icon_slug: row.icon_slug,
        color_hex: row.color_hex,
        sort_order: row.sort_order,
        archived_at: row.archived_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

fn map_rule_row(row: CategorizationRuleRow) -> AppResult<CategorizationRule> {
    let match_operator = parse_operator(&row.match_operator)?;
    let direction = RuleDirection::parse(&row.direction).ok_or_else(|| {
        AppError::internal(format!("Unknown rule direction in DB: {}", row.direction))
    })?;
    Ok(CategorizationRule {
        id: row.id,
        workspace_id: row.workspace_id,
        priority: row.priority,
        match_operator,
        pattern_upper: row.pattern_upper,
        direction,
        canonical_merchant_name: row.canonical_merchant_name,
        target_category_id: row.target_category_id,
        is_active: row.is_active,
        created_by: row.created_by,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

fn map_global_row(row: GlobalMerchantRow) -> AppResult<GlobalMerchantRule> {
    Ok(GlobalMerchantRule {
        id: row.id,
        priority: row.priority,
        match_operator: parse_operator(&row.match_operator)?,
        pattern_upper: row.pattern_upper,
        direction: row.direction,
        canonical_merchant_name: row.canonical_merchant_name,
        suggested_tx_type: row.suggested_tx_type,
        suggested_category_slug: row.suggested_category_slug,
        is_micro_interest: row.is_micro_interest,
    })
}

fn map_unique_err(err: sqlx::Error, reason: ErrorReason, message: &'static str) -> AppError {
    if let sqlx::Error::Database(ref db_err) = err {
        if db_err.code().as_deref() == Some(PG_UNIQUE_VIOLATION) {
            return AppError::conflict(reason, message);
        }
    }
    map_sqlx_error(err)
}

fn operator_str(op: MerchantMatchOperator) -> &'static str {
    match op {
        MerchantMatchOperator::Exact => "EXACT",
        MerchantMatchOperator::StartsWith => "STARTS_WITH",
        MerchantMatchOperator::Contains => "CONTAINS",
    }
}

impl CategoryStore for PostgresCategoryRepository {
    async fn create_category(&self, record: NewCategoryRecord) -> AppResult<Category> {
        let row = sqlx::query_as::<_, CategoryRow>(
            r#"
            INSERT INTO categories (
                id, workspace_id, parent_id, name, kind, budget_group,
                icon_slug, color_hex, sort_order
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            RETURNING
                id, workspace_id, parent_id, slug, name, kind, budget_group,
                is_system_default, is_uncategorized_bucket, icon_slug, color_hex,
                sort_order, archived_at, created_at, updated_at
            "#,
        )
        .bind(record.id)
        .bind(record.workspace_id)
        .bind(record.parent_id)
        .bind(&record.name)
        .bind(record.kind.as_str())
        .bind(record.budget_group.map(BudgetGroup::as_str))
        .bind(&record.icon_slug)
        .bind(&record.color_hex)
        .bind(record.sort_order)
        .fetch_one(&self.db_pool)
        .await
        .map_err(|err| {
            map_unique_err(
                err,
                ErrorReason::DuplicateCategoryName,
                "Nama kategori sudah digunakan untuk jenis yang sama di workspace ini",
            )
        })?;

        map_category_row(row)
    }

    async fn list_categories(
        &self,
        workspace_id: Uuid,
        kind: Option<CategoryKind>,
        include_archived: bool,
    ) -> AppResult<Vec<Category>> {
        let rows = sqlx::query_as::<_, CategoryRow>(
            r#"
            SELECT
                id, workspace_id, parent_id, slug, name, kind, budget_group,
                is_system_default, is_uncategorized_bucket, icon_slug, color_hex,
                sort_order, archived_at, created_at, updated_at
            FROM categories
            WHERE workspace_id = $1
              AND ($2 OR archived_at IS NULL)
              AND ($3::varchar IS NULL OR kind = $3)
            ORDER BY kind ASC, parent_id NULLS FIRST, sort_order ASC, name ASC
            "#,
        )
        .bind(workspace_id)
        .bind(include_archived)
        .bind(kind.map(CategoryKind::as_str))
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_category_row).collect()
    }

    async fn find_category_by_id(
        &self,
        workspace_id: Uuid,
        category_id: Uuid,
    ) -> AppResult<Option<Category>> {
        let row = sqlx::query_as::<_, CategoryRow>(
            r#"
            SELECT
                id, workspace_id, parent_id, slug, name, kind, budget_group,
                is_system_default, is_uncategorized_bucket, icon_slug, color_hex,
                sort_order, archived_at, created_at, updated_at
            FROM categories
            WHERE workspace_id = $1 AND id = $2 AND archived_at IS NULL
            "#,
        )
        .bind(workspace_id)
        .bind(category_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_category_row).transpose()
    }

    async fn update_category(
        &self,
        workspace_id: Uuid,
        category_id: Uuid,
        patch: UpdateCategoryPatch,
    ) -> AppResult<Category> {
        let (upd_icon, icon_val) = match patch.icon_slug {
            Some(inner) => (true, inner),
            None => (false, None),
        };
        let (upd_color, color_val) = match patch.color_hex {
            Some(inner) => (true, inner),
            None => (false, None),
        };

        let row = sqlx::query_as::<_, CategoryRow>(
            r#"
            UPDATE categories
            SET parent_id = COALESCE($3, parent_id),
                name = COALESCE($4, name),
                budget_group = COALESCE($5, budget_group),
                icon_slug = CASE WHEN $6 THEN $7 ELSE icon_slug END,
                color_hex = CASE WHEN $8 THEN $9 ELSE color_hex END,
                sort_order = COALESCE($10, sort_order),
                updated_at = NOW()
            WHERE workspace_id = $1 AND id = $2 AND archived_at IS NULL
            RETURNING
                id, workspace_id, parent_id, slug, name, kind, budget_group,
                is_system_default, is_uncategorized_bucket, icon_slug, color_hex,
                sort_order, archived_at, created_at, updated_at
            "#,
        )
        .bind(workspace_id)
        .bind(category_id)
        .bind(patch.parent_id)
        .bind(patch.name)
        .bind(patch.budget_group.map(BudgetGroup::as_str))
        .bind(upd_icon)
        .bind(icon_val)
        .bind(upd_color)
        .bind(color_val)
        .bind(patch.sort_order)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|err| {
            map_unique_err(
                err,
                ErrorReason::DuplicateCategoryName,
                "Nama kategori sudah digunakan untuk jenis yang sama di workspace ini",
            )
        })?
        .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Kategori tidak ditemukan"))?;

        map_category_row(row)
    }

    async fn count_active_subcategories(
        &self,
        workspace_id: Uuid,
        parent_id: Uuid,
    ) -> AppResult<i64> {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM categories WHERE workspace_id = $1 AND parent_id = $2 AND archived_at IS NULL",
        )
        .bind(workspace_id)
        .bind(parent_id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)
    }

    async fn archive_category(&self, workspace_id: Uuid, category_id: Uuid) -> AppResult<()> {
        let res = sqlx::query(
            "UPDATE categories SET archived_at = NOW(), updated_at = NOW() WHERE workspace_id = $1 AND id = $2 AND archived_at IS NULL",
        )
        .bind(workspace_id)
        .bind(category_id)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        if res.rows_affected() == 0 {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Kategori tidak ditemukan",
            ));
        }
        Ok(())
    }

    async fn create_rule(&self, record: NewRuleRecord) -> AppResult<CategorizationRule> {
        let row = sqlx::query_as::<_, CategorizationRuleRow>(
            r#"
            INSERT INTO categorization_rules (
                id, workspace_id, priority, match_operator, pattern_upper,
                direction, canonical_merchant_name, target_category_id, created_by
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            RETURNING
                id, workspace_id, priority, match_operator, pattern_upper,
                direction, canonical_merchant_name, target_category_id,
                is_active, created_by, created_at, updated_at
            "#,
        )
        .bind(record.id)
        .bind(record.workspace_id)
        .bind(record.priority)
        .bind(operator_str(record.match_operator))
        .bind(&record.pattern_upper)
        .bind(record.direction.as_str())
        .bind(&record.canonical_merchant_name)
        .bind(record.target_category_id)
        .bind(record.created_by)
        .fetch_one(&self.db_pool)
        .await
        .map_err(|err| {
            map_unique_err(
                err,
                ErrorReason::Conflict,
                "Aturan kategorisasi dengan pola, operator, dan arah yang sama sudah aktif",
            )
        })?;

        map_rule_row(row)
    }

    async fn list_rules(&self, workspace_id: Uuid) -> AppResult<Vec<CategorizationRule>> {
        let rows = sqlx::query_as::<_, CategorizationRuleRow>(
            r#"
            SELECT
                id, workspace_id, priority, match_operator, pattern_upper,
                direction, canonical_merchant_name, target_category_id,
                is_active, created_by, created_at, updated_at
            FROM categorization_rules
            WHERE workspace_id = $1
            ORDER BY priority ASC, id ASC
            "#,
        )
        .bind(workspace_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_rule_row).collect()
    }

    async fn find_rule_by_id(
        &self,
        workspace_id: Uuid,
        rule_id: Uuid,
    ) -> AppResult<Option<CategorizationRule>> {
        let row = sqlx::query_as::<_, CategorizationRuleRow>(
            r#"
            SELECT
                id, workspace_id, priority, match_operator, pattern_upper,
                direction, canonical_merchant_name, target_category_id,
                is_active, created_by, created_at, updated_at
            FROM categorization_rules
            WHERE workspace_id = $1 AND id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(rule_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_rule_row).transpose()
    }

    async fn update_rule(
        &self,
        workspace_id: Uuid,
        rule_id: Uuid,
        patch: UpdateRulePatch,
    ) -> AppResult<CategorizationRule> {
        let (upd_merchant, merchant_val) = match patch.canonical_merchant_name {
            Some(inner) => (true, inner),
            None => (false, None),
        };

        let row = sqlx::query_as::<_, CategorizationRuleRow>(
            r#"
            UPDATE categorization_rules
            SET priority = COALESCE($3, priority),
                match_operator = COALESCE($4, match_operator),
                pattern_upper = COALESCE($5, pattern_upper),
                direction = COALESCE($6, direction),
                canonical_merchant_name = CASE WHEN $7 THEN $8 ELSE canonical_merchant_name END,
                target_category_id = COALESCE($9, target_category_id),
                is_active = COALESCE($10, is_active),
                updated_at = NOW()
            WHERE workspace_id = $1 AND id = $2
            RETURNING
                id, workspace_id, priority, match_operator, pattern_upper,
                direction, canonical_merchant_name, target_category_id,
                is_active, created_by, created_at, updated_at
            "#,
        )
        .bind(workspace_id)
        .bind(rule_id)
        .bind(patch.priority)
        .bind(patch.match_operator.map(operator_str))
        .bind(patch.pattern_upper)
        .bind(patch.direction.map(RuleDirection::as_str))
        .bind(upd_merchant)
        .bind(merchant_val)
        .bind(patch.target_category_id)
        .bind(patch.is_active)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|err| {
            map_unique_err(
                err,
                ErrorReason::Conflict,
                "Aturan kategorisasi dengan pola, operator, dan arah yang sama sudah aktif",
            )
        })?
        .ok_or_else(|| {
            AppError::not_found(ErrorReason::NotFound, "Aturan kategorisasi tidak ditemukan")
        })?;

        map_rule_row(row)
    }

    async fn delete_rule(&self, workspace_id: Uuid, rule_id: Uuid) -> AppResult<()> {
        let res =
            sqlx::query("DELETE FROM categorization_rules WHERE workspace_id = $1 AND id = $2")
                .bind(workspace_id)
                .bind(rule_id)
                .execute(&self.db_pool)
                .await
                .map_err(map_sqlx_error)?;

        if res.rows_affected() == 0 {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Aturan kategorisasi tidak ditemukan",
            ));
        }
        Ok(())
    }

    async fn list_global_merchant_rules(&self) -> AppResult<Vec<GlobalMerchantRule>> {
        let rows = sqlx::query_as::<_, GlobalMerchantRow>(
            r#"
            SELECT
                id, priority, match_operator, pattern_upper, direction,
                canonical_merchant_name, suggested_tx_type, suggested_category_slug,
                is_micro_interest
            FROM global_merchant_dictionary
            WHERE is_active = TRUE
            ORDER BY priority ASC, id ASC
            "#,
        )
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_global_row).collect()
    }
}
