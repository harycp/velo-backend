//! PostgreSQL persistence implementation for `WorkspaceStore` and `WorkspaceMembershipResolver`.
//! Every query is strictly parameterized and scoped to active (`archived_at IS NULL`) workspaces.

use rust_decimal::Decimal;
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    domain::{
        common::WorkspaceRole,
        workspace::{
            UntrackedCashEwalletMode, Workspace, WorkspaceKind, WorkspaceMember, WorkspaceSettings,
            WorkspaceSummaryResponse,
        },
    },
    modules::{
        auth::ports::STANDARD_CATEGORY_SEEDS,
        workspace::ports::{
            InvitedUserIdentity, NewWorkspaceBundle, UpdateWorkspacePatch, WorkspaceStore,
        },
    },
    pkg::{
        database::{map_sqlx_error, TxManager},
        error::{AppError, AppResult, ErrorReason},
        middleware::workspace_guard::{ResolvedWorkspaceMembership, WorkspaceMembershipResolver},
    },
};

const PG_UNIQUE_VIOLATION: &str = "23505";

#[derive(Clone)]
pub struct PostgresWorkspaceRepository {
    db_pool: PgPool,
    tx_manager: TxManager,
}

impl PostgresWorkspaceRepository {
    #[must_use]
    pub const fn new(db_pool: PgPool, tx_manager: TxManager) -> Self {
        Self {
            db_pool,
            tx_manager,
        }
    }
}

#[derive(FromRow)]
struct MembershipRow {
    workspace_id: Uuid,
    role: String,
    base_currency: String,
}

#[derive(FromRow)]
struct WorkspaceSummaryRow {
    id: Uuid,
    name: String,
    workspace_kind: String,
    base_currency: String,
    timezone: String,
    role: String,
    is_default: bool,
}

#[derive(FromRow)]
struct WorkspaceRow {
    id: Uuid,
    name: String,
    workspace_kind: String,
    base_currency: String,
    timezone: String,
    created_by: Uuid,
    archived_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

#[derive(FromRow)]
struct WorkspaceMemberRow {
    workspace_id: Uuid,
    user_id: Uuid,
    email: String,
    full_name: String,
    role: String,
    is_default: bool,
    joined_at: OffsetDateTime,
}

#[derive(FromRow)]
struct WorkspaceSettingsRow {
    workspace_id: Uuid,
    untracked_cash_ewallet_mode: String,
    target_savings_rate: Decimal,
    target_emergency_fund_months: i16,
    max_dsr_ratio: Decimal,
    budget_warning_threshold: Decimal,
    avg_expense_window_months: i16,
    max_needs_ratio: Decimal,
    max_wants_ratio: Decimal,
    max_debt_to_asset_ratio: Decimal,
}

#[derive(FromRow)]
struct InvitedUserRow {
    id: Uuid,
    email: String,
    full_name: String,
    is_active: bool,
}

fn parse_role(raw: &str) -> AppResult<WorkspaceRole> {
    WorkspaceRole::parse(raw)
        .ok_or_else(|| AppError::internal(format!("Unknown workspace role in DB: {raw}")))
}

fn parse_workspace_kind(raw: &str) -> AppResult<WorkspaceKind> {
    WorkspaceKind::parse(raw)
        .ok_or_else(|| AppError::internal(format!("Unknown workspace kind in DB: {raw}")))
}

fn parse_untracked_mode(raw: &str) -> AppResult<UntrackedCashEwalletMode> {
    UntrackedCashEwalletMode::parse(raw)
        .ok_or_else(|| AppError::internal(format!("Unknown untracked cash mode in DB: {raw}")))
}

fn map_membership_row(row: MembershipRow) -> AppResult<ResolvedWorkspaceMembership> {
    Ok(ResolvedWorkspaceMembership {
        workspace_id: row.workspace_id,
        role: parse_role(&row.role)?,
        base_currency: row.base_currency.trim().to_string(),
    })
}

fn map_summary_row(row: WorkspaceSummaryRow) -> AppResult<WorkspaceSummaryResponse> {
    Ok(WorkspaceSummaryResponse {
        id: row.id,
        name: row.name,
        workspace_kind: parse_workspace_kind(&row.workspace_kind)?,
        base_currency: row.base_currency.trim().to_string(),
        timezone: row.timezone,
        role: parse_role(&row.role)?,
        is_default: row.is_default,
    })
}

fn map_workspace_row(row: WorkspaceRow) -> AppResult<Workspace> {
    Ok(Workspace {
        id: row.id,
        name: row.name,
        workspace_kind: parse_workspace_kind(&row.workspace_kind)?,
        base_currency: row.base_currency.trim().to_string(),
        timezone: row.timezone,
        created_by: row.created_by,
        archived_at: row.archived_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

fn map_member_row(row: WorkspaceMemberRow) -> AppResult<WorkspaceMember> {
    Ok(WorkspaceMember {
        workspace_id: row.workspace_id,
        user_id: row.user_id,
        email: row.email,
        full_name: row.full_name,
        role: parse_role(&row.role)?,
        is_default: row.is_default,
        joined_at: row.joined_at,
    })
}

fn map_settings_row(row: WorkspaceSettingsRow) -> AppResult<WorkspaceSettings> {
    let ef_months = u8::try_from(row.target_emergency_fund_months).unwrap_or(6);
    let avg_months = u8::try_from(row.avg_expense_window_months).unwrap_or(3);
    Ok(WorkspaceSettings {
        workspace_id: row.workspace_id,
        untracked_cash_ewallet_mode: parse_untracked_mode(&row.untracked_cash_ewallet_mode)?,
        target_savings_rate: row.target_savings_rate,
        target_emergency_fund_months: ef_months,
        max_dsr_ratio: row.max_dsr_ratio,
        budget_warning_threshold: row.budget_warning_threshold,
        avg_expense_window_months: avg_months,
        max_needs_ratio: row.max_needs_ratio,
        max_wants_ratio: row.max_wants_ratio,
        max_debt_to_asset_ratio: row.max_debt_to_asset_ratio,
    })
}

/// Atomically provisions a workspace, its OWNER membership, default `workspace_settings`,
/// and all 20 standard categories inside an existing PostgreSQL transaction.
/// Shared by both `auth` registration and `workspace` creation to keep provisioning single-source.
pub async fn provision_workspace_in_tx(
    conn: &mut PgConnection,
    bundle: &NewWorkspaceBundle,
) -> AppResult<()> {
    sqlx::query(
        r#"
        INSERT INTO workspaces (id, name, workspace_kind, base_currency, timezone, created_by)
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
    )
    .bind(bundle.workspace_id)
    .bind(&bundle.name)
    .bind(bundle.workspace_kind.as_str())
    .bind(&bundle.base_currency)
    .bind(&bundle.timezone)
    .bind(bundle.owner_user_id)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    sqlx::query(
        r#"
        INSERT INTO workspace_members (workspace_id, user_id, role, is_default)
        VALUES ($1, $2, 'OWNER', $3)
        "#,
    )
    .bind(bundle.workspace_id)
    .bind(bundle.owner_user_id)
    .bind(bundle.is_default)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    let s = &bundle.default_settings;
    sqlx::query(
        r#"
        INSERT INTO workspace_settings (
            workspace_id, untracked_cash_ewallet_mode, target_savings_rate,
            target_emergency_fund_months, max_dsr_ratio, budget_warning_threshold,
            avg_expense_window_months, max_needs_ratio, max_wants_ratio, max_debt_to_asset_ratio
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        "#,
    )
    .bind(bundle.workspace_id)
    .bind(s.untracked_cash_ewallet_mode.as_str())
    .bind(s.target_savings_rate)
    .bind(i16::from(s.target_emergency_fund_months))
    .bind(s.max_dsr_ratio)
    .bind(s.budget_warning_threshold)
    .bind(i16::from(s.avg_expense_window_months))
    .bind(s.max_needs_ratio)
    .bind(s.max_wants_ratio)
    .bind(s.max_debt_to_asset_ratio)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    let count = STANDARD_CATEGORY_SEEDS.len();
    let mut ids = Vec::with_capacity(count);
    let mut slugs = Vec::with_capacity(count);
    let mut names = Vec::with_capacity(count);
    let mut kinds = Vec::with_capacity(count);
    let mut groups: Vec<Option<String>> = Vec::with_capacity(count);
    let mut uncat_flags = Vec::with_capacity(count);
    let mut orders = Vec::with_capacity(count);

    for seed in STANDARD_CATEGORY_SEEDS {
        ids.push(Uuid::now_v7());
        slugs.push(seed.slug.to_string());
        names.push(seed.name.to_string());
        kinds.push(seed.kind.to_string());
        groups.push(seed.budget_group.map(ToString::to_string));
        uncat_flags.push(seed.is_uncategorized_bucket);
        orders.push(seed.sort_order);
    }

    sqlx::query(
        r#"
        INSERT INTO categories (
            id, workspace_id, slug, name, kind, budget_group,
            is_system_default, is_uncategorized_bucket, sort_order
        )
        SELECT id, $1, slug, name, kind, budget_group, TRUE, is_uncat, sort_order
        FROM UNNEST(
            $2::uuid[], $3::varchar[], $4::varchar[], $5::varchar[],
            $6::varchar[], $7::boolean[], $8::smallint[]
        ) AS t(id, slug, name, kind, budget_group, is_uncat, sort_order)
        "#,
    )
    .bind(bundle.workspace_id)
    .bind(&ids)
    .bind(&slugs)
    .bind(&names)
    .bind(&kinds)
    .bind(&groups)
    .bind(&uncat_flags)
    .bind(&orders)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    Ok(())
}

impl WorkspaceMembershipResolver for PostgresWorkspaceRepository {
    async fn resolve_membership(
        &self,
        user_id: Uuid,
        workspace_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        let row = sqlx::query_as::<_, MembershipRow>(
            r#"
            SELECT wm.workspace_id, wm.role, w.base_currency
            FROM workspace_members wm
            INNER JOIN workspaces w ON w.id = wm.workspace_id
            WHERE wm.user_id = $1 AND wm.workspace_id = $2 AND w.archived_at IS NULL
            LIMIT 1
            "#,
        )
        .bind(user_id)
        .bind(workspace_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_membership_row).transpose()
    }

    async fn resolve_default_membership(
        &self,
        user_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        let row = sqlx::query_as::<_, MembershipRow>(
            r#"
            SELECT wm.workspace_id, wm.role, w.base_currency
            FROM workspace_members wm
            INNER JOIN workspaces w ON w.id = wm.workspace_id
            WHERE wm.user_id = $1 AND wm.is_default = TRUE AND w.archived_at IS NULL
            LIMIT 1
            "#,
        )
        .bind(user_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_membership_row).transpose()
    }
}

impl WorkspaceStore for PostgresWorkspaceRepository {
    async fn create_workspace_with_defaults(
        &self,
        bundle: NewWorkspaceBundle,
    ) -> AppResult<WorkspaceSummaryResponse> {
        let mut tx = self.tx_manager.begin().await?;
        provision_workspace_in_tx(tx.conn(), &bundle).await?;
        tx.commit().await?;

        Ok(WorkspaceSummaryResponse {
            id: bundle.workspace_id,
            name: bundle.name,
            workspace_kind: bundle.workspace_kind,
            base_currency: bundle.base_currency,
            timezone: bundle.timezone,
            role: WorkspaceRole::Owner,
            is_default: bundle.is_default,
        })
    }

    async fn list_user_workspaces(
        &self,
        user_id: Uuid,
    ) -> AppResult<Vec<WorkspaceSummaryResponse>> {
        let rows = sqlx::query_as::<_, WorkspaceSummaryRow>(
            r#"
            SELECT w.id, w.name, w.workspace_kind, w.base_currency, w.timezone, wm.role, wm.is_default
            FROM workspace_members wm
            INNER JOIN workspaces w ON w.id = wm.workspace_id
            WHERE wm.user_id = $1 AND w.archived_at IS NULL
            ORDER BY wm.is_default DESC, w.created_at ASC
            "#,
        )
        .bind(user_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_summary_row).collect()
    }

    async fn find_workspace_by_id(&self, workspace_id: Uuid) -> AppResult<Option<Workspace>> {
        let row = sqlx::query_as::<_, WorkspaceRow>(
            r#"
            SELECT id, name, workspace_kind, base_currency, timezone, created_by, archived_at, created_at, updated_at
            FROM workspaces
            WHERE id = $1 AND archived_at IS NULL
            "#,
        )
        .bind(workspace_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_workspace_row).transpose()
    }

    async fn update_workspace(
        &self,
        workspace_id: Uuid,
        patch: UpdateWorkspacePatch,
    ) -> AppResult<Workspace> {
        let row = sqlx::query_as::<_, WorkspaceRow>(
            r#"
            UPDATE workspaces
            SET name = COALESCE($2, name),
                workspace_kind = COALESCE($3, workspace_kind),
                timezone = COALESCE($4, timezone),
                updated_at = NOW()
            WHERE id = $1 AND archived_at IS NULL
            RETURNING id, name, workspace_kind, base_currency, timezone, created_by, archived_at, created_at, updated_at
            "#,
        )
        .bind(workspace_id)
        .bind(patch.name)
        .bind(patch.workspace_kind.map(WorkspaceKind::as_str))
        .bind(patch.timezone)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?
        .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "Workspace tidak ditemukan"))?;

        map_workspace_row(row)
    }

    async fn is_default_workspace_for_any_member(&self, workspace_id: Uuid) -> AppResult<bool> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM workspace_members WHERE workspace_id = $1 AND is_default = TRUE)",
        )
        .bind(workspace_id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(exists)
    }

    async fn archive_workspace(&self, workspace_id: Uuid) -> AppResult<()> {
        sqlx::query(
            "UPDATE workspaces SET archived_at = NOW(), updated_at = NOW() WHERE id = $1 AND archived_at IS NULL",
        )
        .bind(workspace_id)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get_settings(&self, workspace_id: Uuid) -> AppResult<Option<WorkspaceSettings>> {
        let row = sqlx::query_as::<_, WorkspaceSettingsRow>(
            r#"
            SELECT
                workspace_id, untracked_cash_ewallet_mode, target_savings_rate,
                target_emergency_fund_months, max_dsr_ratio, budget_warning_threshold,
                avg_expense_window_months, max_needs_ratio, max_wants_ratio, max_debt_to_asset_ratio
            FROM workspace_settings
            WHERE workspace_id = $1
            "#,
        )
        .bind(workspace_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_settings_row).transpose()
    }

    async fn upsert_settings(&self, settings: &WorkspaceSettings) -> AppResult<WorkspaceSettings> {
        let row = sqlx::query_as::<_, WorkspaceSettingsRow>(
            r#"
            INSERT INTO workspace_settings (
                workspace_id, untracked_cash_ewallet_mode, target_savings_rate,
                target_emergency_fund_months, max_dsr_ratio, budget_warning_threshold,
                avg_expense_window_months, max_needs_ratio, max_wants_ratio, max_debt_to_asset_ratio
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            ON CONFLICT (workspace_id) DO UPDATE SET
                untracked_cash_ewallet_mode = EXCLUDED.untracked_cash_ewallet_mode,
                target_savings_rate = EXCLUDED.target_savings_rate,
                target_emergency_fund_months = EXCLUDED.target_emergency_fund_months,
                max_dsr_ratio = EXCLUDED.max_dsr_ratio,
                budget_warning_threshold = EXCLUDED.budget_warning_threshold,
                avg_expense_window_months = EXCLUDED.avg_expense_window_months,
                max_needs_ratio = EXCLUDED.max_needs_ratio,
                max_wants_ratio = EXCLUDED.max_wants_ratio,
                max_debt_to_asset_ratio = EXCLUDED.max_debt_to_asset_ratio,
                updated_at = NOW()
            RETURNING
                workspace_id, untracked_cash_ewallet_mode, target_savings_rate,
                target_emergency_fund_months, max_dsr_ratio, budget_warning_threshold,
                avg_expense_window_months, max_needs_ratio, max_wants_ratio, max_debt_to_asset_ratio
            "#,
        )
        .bind(settings.workspace_id)
        .bind(settings.untracked_cash_ewallet_mode.as_str())
        .bind(settings.target_savings_rate)
        .bind(i16::from(settings.target_emergency_fund_months))
        .bind(settings.max_dsr_ratio)
        .bind(settings.budget_warning_threshold)
        .bind(i16::from(settings.avg_expense_window_months))
        .bind(settings.max_needs_ratio)
        .bind(settings.max_wants_ratio)
        .bind(settings.max_debt_to_asset_ratio)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        map_settings_row(row)
    }

    async fn list_members(&self, workspace_id: Uuid) -> AppResult<Vec<WorkspaceMember>> {
        let rows = sqlx::query_as::<_, WorkspaceMemberRow>(
            r#"
            SELECT wm.workspace_id, wm.user_id, u.email, u.full_name, wm.role, wm.is_default, wm.joined_at
            FROM workspace_members wm
            INNER JOIN users u ON u.id = wm.user_id
            WHERE wm.workspace_id = $1
            ORDER BY wm.joined_at ASC
            "#,
        )
        .bind(workspace_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(map_member_row).collect()
    }

    async fn find_member(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
    ) -> AppResult<Option<WorkspaceMember>> {
        let row = sqlx::query_as::<_, WorkspaceMemberRow>(
            r#"
            SELECT wm.workspace_id, wm.user_id, u.email, u.full_name, wm.role, wm.is_default, wm.joined_at
            FROM workspace_members wm
            INNER JOIN users u ON u.id = wm.user_id
            WHERE wm.workspace_id = $1 AND wm.user_id = $2
            "#,
        )
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        row.map(map_member_row).transpose()
    }

    async fn count_owners(&self, workspace_id: Uuid) -> AppResult<i64> {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM workspace_members WHERE workspace_id = $1 AND role = 'OWNER'",
        )
        .bind(workspace_id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)
    }

    async fn find_user_by_email(
        &self,
        email_lower: &str,
    ) -> AppResult<Option<InvitedUserIdentity>> {
        let row = sqlx::query_as::<_, InvitedUserRow>(
            "SELECT id, email, full_name, is_active FROM users WHERE LOWER(email) = $1 LIMIT 1",
        )
        .bind(email_lower)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(row.map(|r| InvitedUserIdentity {
            user_id: r.id,
            email: r.email,
            full_name: r.full_name,
            is_active: r.is_active,
        }))
    }

    async fn add_member(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        role: WorkspaceRole,
    ) -> AppResult<WorkspaceMember> {
        let insert_res = sqlx::query(
            "INSERT INTO workspace_members (workspace_id, user_id, role, is_default) VALUES ($1, $2, $3, FALSE)",
        )
        .bind(workspace_id)
        .bind(user_id)
        .bind(role.as_str())
        .execute(&self.db_pool)
        .await;

        if let Err(err) = insert_res {
            if let sqlx::Error::Database(ref db_err) = err {
                if db_err.code().as_deref() == Some(PG_UNIQUE_VIOLATION) {
                    return Err(AppError::conflict(
                        ErrorReason::Conflict,
                        "Pengguna sudah menjadi anggota workspace ini",
                    ));
                }
            }
            return Err(map_sqlx_error(err));
        }

        self.find_member(workspace_id, user_id)
            .await?
            .ok_or_else(|| AppError::internal("Newly added workspace member not found"))
    }

    async fn update_member_role(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        role: WorkspaceRole,
    ) -> AppResult<WorkspaceMember> {
        let res = sqlx::query(
            "UPDATE workspace_members SET role = $3 WHERE workspace_id = $1 AND user_id = $2",
        )
        .bind(workspace_id)
        .bind(user_id)
        .bind(role.as_str())
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        if res.rows_affected() == 0 {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Anggota workspace tidak ditemukan",
            ));
        }

        self.find_member(workspace_id, user_id)
            .await?
            .ok_or_else(|| AppError::internal("Updated workspace member not found"))
    }

    async fn remove_member(&self, workspace_id: Uuid, user_id: Uuid) -> AppResult<()> {
        let res =
            sqlx::query("DELETE FROM workspace_members WHERE workspace_id = $1 AND user_id = $2")
                .bind(workspace_id)
                .bind(user_id)
                .execute(&self.db_pool)
                .await
                .map_err(map_sqlx_error)?;

        if res.rows_affected() == 0 {
            return Err(AppError::not_found(
                ErrorReason::NotFound,
                "Anggota workspace tidak ditemukan",
            ));
        }
        Ok(())
    }
}
