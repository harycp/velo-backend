//! Framework-agnostic persistence port (`AuthStore`) and seeded standard category catalog.
//! Bridges `usecase` and `repository` via Dependency Inversion without coupling either layer.

use std::future::Future;

use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    domain::{
        auth::{ClientPlatform, User},
        workspace::WorkspaceSettings,
    },
    pkg::error::AppResult,
};

#[derive(Debug, Clone)]
pub struct DefaultCategorySeed {
    pub slug: &'static str,
    pub name: &'static str,
    pub kind: &'static str,
    pub budget_group: Option<&'static str>,
    pub is_uncategorized_bucket: bool,
    pub sort_order: i16,
}

impl DefaultCategorySeed {
    #[must_use]
    pub const fn new(
        slug: &'static str,
        name: &'static str,
        kind: &'static str,
        budget_group: Option<&'static str>,
        is_uncategorized_bucket: bool,
        sort_order: i16,
    ) -> Self {
        Self {
            slug,
            name,
            kind,
            budget_group,
            is_uncategorized_bucket,
            sort_order,
        }
    }

    #[must_use]
    pub const fn income(slug: &'static str, name: &'static str, sort_order: i16) -> Self {
        Self::new(slug, name, "INCOME", None, false, sort_order)
    }

    #[must_use]
    pub const fn needs(slug: &'static str, name: &'static str, sort_order: i16) -> Self {
        Self::new(slug, name, "EXPENSE", Some("NEEDS"), false, sort_order)
    }

    #[must_use]
    pub const fn debt(slug: &'static str, name: &'static str, sort_order: i16) -> Self {
        Self::new(
            slug,
            name,
            "EXPENSE",
            Some("DEBT_SERVICE"),
            false,
            sort_order,
        )
    }

    #[must_use]
    pub const fn wants(slug: &'static str, name: &'static str, sort_order: i16) -> Self {
        Self::new(slug, name, "EXPENSE", Some("WANTS"), false, sort_order)
    }

    #[must_use]
    pub const fn uncategorized(slug: &'static str, name: &'static str, sort_order: i16) -> Self {
        Self::new(slug, name, "EXPENSE", Some("WANTS"), true, sort_order)
    }
}

/// 19 standard categories from the Excel Sheet-09 blueprint + 1 protected Uncategorized inbox bucket.
pub const STANDARD_CATEGORY_SEEDS: &[DefaultCategorySeed] = &[
    // 5 Income Categories
    DefaultCategorySeed::income("gaji", "Gaji", 1),
    DefaultCategorySeed::income("bonus_thr", "Bonus & THR", 2),
    DefaultCategorySeed::income("freelance_usaha", "Freelance & Usaha", 3),
    DefaultCategorySeed::income("dividen_bunga", "Dividen & Bunga", 4),
    DefaultCategorySeed::income("pendapatan_lain", "Pendapatan Lain", 5),
    // 8 Needs Expense Categories
    DefaultCategorySeed::needs("makanan_minuman", "Makanan & Minuman", 10),
    DefaultCategorySeed::needs("transportasi", "Transportasi", 11),
    DefaultCategorySeed::needs("tempat_tinggal", "Tempat Tinggal", 12),
    DefaultCategorySeed::needs("tagihan_utilitas", "Tagihan & Utilitas", 13),
    DefaultCategorySeed::needs("kesehatan_kebugaran", "Kesehatan & Kebugaran", 14),
    DefaultCategorySeed::needs("pendidikan", "Pendidikan", 15),
    DefaultCategorySeed::needs("asuransi_proteksi", "Asuransi & Proteksi", 16),
    DefaultCategorySeed::needs("zakat_donasi_sosial", "Zakat, Donasi & Sosial", 17),
    // 1 Debt Service Expense Category
    DefaultCategorySeed::debt("cicilan_utang", "Cicilan & Utang", 20),
    // 5 Wants Expense Categories
    DefaultCategorySeed::wants("makan_luar_kafe", "Makan di Luar & Kafe", 30),
    DefaultCategorySeed::wants("hiburan_langganan", "Hiburan & Langganan", 31),
    DefaultCategorySeed::wants("belanja_gaya_hidup", "Belanja & Gaya Hidup", 32),
    DefaultCategorySeed::wants("liburan_perjalanan", "Liburan & Perjalanan", 33),
    DefaultCategorySeed::wants("lain_lain", "Lain-lain", 34),
    // 1 Protected System Bucket for Flexible Bank Statement Import Staging
    DefaultCategorySeed::uncategorized("uncategorized", "Belum Dikategorikan", 99),
];

#[derive(Debug, Clone)]
pub struct ClientMeta {
    pub user_agent: Option<String>,
    pub ip_address: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewSessionRecord {
    pub id: Uuid,
    pub user_id: Uuid,
    pub refresh_token_hash: String,
    pub client_platform: ClientPlatform,
    pub user_agent: Option<String>,
    pub ip_address: Option<String>,
    pub expires_at: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub struct NewRegistrationBundle {
    pub user_id: Uuid,
    pub email: String,
    pub full_name: String,
    pub password_hash: Option<String>,
    pub google_subject_id: Option<String>,
    pub email_verified_at: Option<OffsetDateTime>,
    pub workspace_id: Uuid,
    pub workspace_name: String,
    pub base_currency: String,
    pub timezone: String,
    pub default_settings: WorkspaceSettings,
    pub initial_session: NewSessionRecord,
}

#[derive(Debug, Clone)]
pub struct UserAuthRecord {
    pub user: User,
    pub password_hash: Option<String>,
    pub default_workspace_id: Uuid,
}

#[derive(Debug, Clone)]
pub struct SessionLookupRecord {
    pub session_id: Uuid,
    pub user: User,
    pub client_platform: ClientPlatform,
    pub expires_at: OffsetDateTime,
    pub revoked_at: Option<OffsetDateTime>,
    pub default_workspace_id: Uuid,
}

pub trait AuthStore: Send + Sync + Clone + 'static {
    fn register_user_with_default_workspace(
        &self,
        bundle: NewRegistrationBundle,
    ) -> impl Future<Output = AppResult<User>> + Send;

    fn find_user_by_email(
        &self,
        email_lower: &str,
    ) -> impl Future<Output = AppResult<Option<UserAuthRecord>>> + Send;

    fn find_user_by_id(
        &self,
        user_id: Uuid,
    ) -> impl Future<Output = AppResult<Option<User>>> + Send;

    fn create_session(
        &self,
        session: NewSessionRecord,
    ) -> impl Future<Output = AppResult<()>> + Send;

    fn find_session_by_refresh_hash(
        &self,
        refresh_token_hash: &str,
    ) -> impl Future<Output = AppResult<Option<SessionLookupRecord>>> + Send;

    fn rotate_session(
        &self,
        old_session_id: Uuid,
        new_session: NewSessionRecord,
    ) -> impl Future<Output = AppResult<()>> + Send;

    fn revoke_session(
        &self,
        user_id: Uuid,
        session_id: Uuid,
    ) -> impl Future<Output = AppResult<()>> + Send;

    fn revoke_all_user_sessions(&self, user_id: Uuid)
        -> impl Future<Output = AppResult<()>> + Send;

    fn find_user_by_google_subject(
        &self,
        google_subject_id: &str,
    ) -> impl Future<Output = AppResult<Option<UserAuthRecord>>> + Send;

    fn link_google_subject(
        &self,
        user_id: Uuid,
        google_subject_id: &str,
        mark_verified: bool,
    ) -> impl Future<Output = AppResult<User>> + Send;

    fn mark_email_verified(&self, user_id: Uuid) -> impl Future<Output = AppResult<User>> + Send;

    fn update_password_and_revoke_all_sessions(
        &self,
        user_id: Uuid,
        new_password_hash: &str,
    ) -> impl Future<Output = AppResult<()>> + Send;
}
