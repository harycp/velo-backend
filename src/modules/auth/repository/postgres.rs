//! PostgreSQL implementation of `AuthStore`.
//! Strictly persistence only: parameterized SQLx queries, atomic multi-table registration via `TxManager`,
//! and explicit Postgres error-code mapping (`23505` -> `DuplicateEmail`).

use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    domain::auth::{ClientPlatform, User},
    modules::auth::ports::{
        AuthStore, NewRegistrationBundle, NewSessionRecord, SessionLookupRecord, UserAuthRecord,
        STANDARD_CATEGORY_SEEDS,
    },
    pkg::{
        database::{map_sqlx_error, TxManager},
        error::{AppError, AppResult, ErrorReason},
    },
};

const PG_UNIQUE_VIOLATION: &str = "23505";

#[derive(Clone)]
pub struct PostgresAuthRepository {
    db_pool: PgPool,
    tx_manager: TxManager,
}

impl PostgresAuthRepository {
    #[must_use]
    pub fn new(db_pool: PgPool, tx_manager: TxManager) -> Self {
        Self {
            db_pool,
            tx_manager,
        }
    }
}

#[derive(FromRow)]
struct UserRow {
    id: Uuid,
    email: String,
    full_name: String,
    avatar_public_id: Option<String>,
    email_verified_at: Option<OffsetDateTime>,
    is_active: bool,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

impl From<UserRow> for User {
    fn from(row: UserRow) -> Self {
        Self {
            id: row.id,
            email: row.email,
            full_name: row.full_name,
            avatar_public_id: row.avatar_public_id,
            email_verified_at: row.email_verified_at,
            is_active: row.is_active,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

#[derive(FromRow)]
struct UserAuthRow {
    id: Uuid,
    email: String,
    full_name: String,
    password_hash: Option<String>,
    avatar_public_id: Option<String>,
    email_verified_at: Option<OffsetDateTime>,
    is_active: bool,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
    default_workspace_id: Uuid,
}

impl From<UserAuthRow> for UserAuthRecord {
    fn from(r: UserAuthRow) -> Self {
        Self {
            user: User {
                id: r.id,
                email: r.email,
                full_name: r.full_name,
                avatar_public_id: r.avatar_public_id,
                email_verified_at: r.email_verified_at,
                is_active: r.is_active,
                created_at: r.created_at,
                updated_at: r.updated_at,
            },
            password_hash: r.password_hash,
            default_workspace_id: r.default_workspace_id,
        }
    }
}

#[derive(FromRow)]
struct SessionLookupRow {
    session_id: Uuid,
    user_id: Uuid,
    email: String,
    full_name: String,
    avatar_public_id: Option<String>,
    email_verified_at: Option<OffsetDateTime>,
    is_active: bool,
    user_created_at: OffsetDateTime,
    user_updated_at: OffsetDateTime,
    client_platform: String,
    expires_at: OffsetDateTime,
    revoked_at: Option<OffsetDateTime>,
    default_workspace_id: Uuid,
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    if let sqlx::Error::Database(db_err) = err {
        return db_err.code().as_deref() == Some(PG_UNIQUE_VIOLATION);
    }
    false
}

async fn insert_session_row(conn: &mut PgConnection, sess: &NewSessionRecord) -> AppResult<()> {
    sqlx::query(
        r#"
        INSERT INTO user_sessions (id, user_id, refresh_token_hash, client_platform, user_agent, ip_address, expires_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        "#,
    )
    .bind(sess.id)
    .bind(sess.user_id)
    .bind(&sess.refresh_token_hash)
    .bind(sess.client_platform.as_str())
    .bind(&sess.user_agent)
    .bind(&sess.ip_address)
    .bind(sess.expires_at)
    .execute(conn)
    .await
    .map_err(map_sqlx_error)?;
    Ok(())
}

impl PostgresAuthRepository {
    async fn fetch_user_auth_by(
        &self,
        where_predicate: &'static str,
        value: &str,
    ) -> AppResult<Option<UserAuthRecord>> {
        let query = format!(
            "SELECT u.id, u.email, u.full_name, u.password_hash, u.avatar_public_id, \
                    u.email_verified_at, u.is_active, u.created_at, u.updated_at, \
                    wm.workspace_id AS default_workspace_id \
             FROM users u \
             INNER JOIN workspace_members wm \
                 ON wm.user_id = u.id AND wm.is_default = TRUE \
             WHERE {where_predicate} \
             LIMIT 1"
        );
        let row = sqlx::query_as::<_, UserAuthRow>(&query)
            .bind(value)
            .fetch_optional(&self.db_pool)
            .await
            .map_err(map_sqlx_error)?;

        Ok(row.map(UserAuthRecord::from))
    }
}

impl AuthStore for PostgresAuthRepository {
    async fn register_user_with_default_workspace(
        &self,
        bundle: NewRegistrationBundle,
    ) -> AppResult<User> {
        let mut tx = self.tx_manager.begin().await?;

        // 1. Insert user account (supports password registration and Google OAuth registration)
        let user_row = sqlx::query_as::<_, UserRow>(
            r#"
            INSERT INTO users (id, email, full_name, password_hash, google_subject_id, email_verified_at)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id, email, full_name, avatar_public_id, email_verified_at, is_active, created_at, updated_at
            "#,
        )
        .bind(bundle.user_id)
        .bind(&bundle.email)
        .bind(&bundle.full_name)
        .bind(&bundle.password_hash)
        .bind(&bundle.google_subject_id)
        .bind(bundle.email_verified_at)
        .fetch_one(tx.conn())
        .await
        .map_err(|err| {
            if is_unique_violation(&err) {
                AppError::conflict(
                    ErrorReason::DuplicateEmail,
                    "Email sudah terdaftar, silakan login atau gunakan email lain",
                )
            } else {
                map_sqlx_error(err)
            }
        })?;

        // 2. Provision default personal workspace + OWNER membership + Sheet-09 settings
        sqlx::query(
            r#"
            INSERT INTO workspaces (id, name, workspace_kind, base_currency, timezone, created_by)
            VALUES ($1, $2, 'PERSONAL', $3, $4, $5)
            "#,
        )
        .bind(bundle.workspace_id)
        .bind(&bundle.workspace_name)
        .bind(&bundle.base_currency)
        .bind(&bundle.timezone)
        .bind(bundle.user_id)
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        sqlx::query(
            r#"
            INSERT INTO workspace_members (workspace_id, user_id, role, is_default)
            VALUES ($1, $2, 'OWNER', TRUE)
            "#,
        )
        .bind(bundle.workspace_id)
        .bind(bundle.user_id)
        .execute(tx.conn())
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
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        // 3. Bulk-seed 19 standard categories + 1 protected Uncategorized bucket in a single UNNEST query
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
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        // 4. Persist initial authentication session
        insert_session_row(tx.conn(), &bundle.initial_session).await?;

        tx.commit().await?;
        Ok(User::from(user_row))
    }

    async fn find_user_by_email(&self, email_lower: &str) -> AppResult<Option<UserAuthRecord>> {
        self.fetch_user_auth_by("LOWER(u.email) = $1", email_lower)
            .await
    }

    async fn find_user_by_id(&self, user_id: Uuid) -> AppResult<Option<User>> {
        let row = sqlx::query_as::<_, UserRow>(
            r#"
            SELECT id, email, full_name, avatar_public_id, email_verified_at, is_active, created_at, updated_at
            FROM users
            WHERE id = $1
            "#,
        )
        .bind(user_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(row.map(User::from))
    }

    async fn create_session(&self, session: NewSessionRecord) -> AppResult<()> {
        let mut conn = self.db_pool.acquire().await.map_err(map_sqlx_error)?;
        insert_session_row(&mut conn, &session).await
    }

    async fn find_session_by_refresh_hash(
        &self,
        refresh_token_hash: &str,
    ) -> AppResult<Option<SessionLookupRecord>> {
        let row = sqlx::query_as::<_, SessionLookupRow>(
            r#"
            SELECT
                s.id AS session_id,
                u.id AS user_id,
                u.email,
                u.full_name,
                u.avatar_public_id,
                u.email_verified_at,
                u.is_active,
                u.created_at AS user_created_at,
                u.updated_at AS user_updated_at,
                s.client_platform,
                s.expires_at,
                s.revoked_at,
                wm.workspace_id AS default_workspace_id
            FROM user_sessions s
            INNER JOIN users u ON u.id = s.user_id
            INNER JOIN workspace_members wm ON wm.user_id = u.id AND wm.is_default = TRUE
            WHERE s.refresh_token_hash = $1
            LIMIT 1
            "#,
        )
        .bind(refresh_token_hash)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        match row {
            None => Ok(None),
            Some(r) => {
                let platform = ClientPlatform::parse(&r.client_platform).ok_or_else(|| {
                    AppError::internal(format!("Unknown stored platform: {}", r.client_platform))
                })?;
                Ok(Some(SessionLookupRecord {
                    session_id: r.session_id,
                    user: User {
                        id: r.user_id,
                        email: r.email,
                        full_name: r.full_name,
                        avatar_public_id: r.avatar_public_id,
                        email_verified_at: r.email_verified_at,
                        is_active: r.is_active,
                        created_at: r.user_created_at,
                        updated_at: r.user_updated_at,
                    },
                    client_platform: platform,
                    expires_at: r.expires_at,
                    revoked_at: r.revoked_at,
                    default_workspace_id: r.default_workspace_id,
                }))
            }
        }
    }

    async fn rotate_session(
        &self,
        old_session_id: Uuid,
        new_session: NewSessionRecord,
    ) -> AppResult<()> {
        let mut tx = self.tx_manager.begin().await?;

        sqlx::query(
            "UPDATE user_sessions SET revoked_at = NOW() WHERE id = $1 AND revoked_at IS NULL",
        )
        .bind(old_session_id)
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        insert_session_row(tx.conn(), &new_session).await?;

        tx.commit().await
    }

    async fn revoke_session(&self, user_id: Uuid, session_id: Uuid) -> AppResult<()> {
        sqlx::query(
            "UPDATE user_sessions SET revoked_at = NOW() WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL",
        )
        .bind(session_id)
        .bind(user_id)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn revoke_all_user_sessions(&self, user_id: Uuid) -> AppResult<()> {
        sqlx::query(
            "UPDATE user_sessions SET revoked_at = NOW() WHERE user_id = $1 AND revoked_at IS NULL",
        )
        .bind(user_id)
        .execute(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn find_user_by_google_subject(
        &self,
        google_subject_id: &str,
    ) -> AppResult<Option<UserAuthRecord>> {
        self.fetch_user_auth_by("u.google_subject_id = $1", google_subject_id)
            .await
    }

    async fn link_google_subject(
        &self,
        user_id: Uuid,
        google_subject_id: &str,
        mark_verified: bool,
    ) -> AppResult<User> {
        let row = sqlx::query_as::<_, UserRow>(
            r#"
            UPDATE users
            SET google_subject_id = $2,
                email_verified_at = CASE WHEN $3 AND email_verified_at IS NULL THEN NOW() ELSE email_verified_at END,
                updated_at = NOW()
            WHERE id = $1
            RETURNING id, email, full_name, avatar_public_id, email_verified_at, is_active, created_at, updated_at
            "#,
        )
        .bind(user_id)
        .bind(google_subject_id)
        .bind(mark_verified)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(User::from(row))
    }

    async fn mark_email_verified(&self, user_id: Uuid) -> AppResult<User> {
        let row = sqlx::query_as::<_, UserRow>(
            r#"
            UPDATE users
            SET email_verified_at = COALESCE(email_verified_at, NOW()),
                updated_at = NOW()
            WHERE id = $1
            RETURNING id, email, full_name, avatar_public_id, email_verified_at, is_active, created_at, updated_at
            "#,
        )
        .bind(user_id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(User::from(row))
    }

    async fn update_password_and_revoke_all_sessions(
        &self,
        user_id: Uuid,
        new_password_hash: &str,
    ) -> AppResult<()> {
        let mut tx = self.tx_manager.begin().await?;

        sqlx::query("UPDATE users SET password_hash = $2, updated_at = NOW() WHERE id = $1")
            .bind(user_id)
            .bind(new_password_hash)
            .execute(tx.conn())
            .await
            .map_err(map_sqlx_error)?;

        sqlx::query(
            "UPDATE user_sessions SET revoked_at = NOW() WHERE user_id = $1 AND revoked_at IS NULL",
        )
        .bind(user_id)
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_error)?;

        tx.commit().await
    }
}
