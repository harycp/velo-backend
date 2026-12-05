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

/// 19 standard categories from the Excel Sheet-09 blueprint + 1 protected Uncategorized inbox bucket.
pub const STANDARD_CATEGORY_SEEDS: &[DefaultCategorySeed] = &[
    // 5 Income Categories
    DefaultCategorySeed {
        slug: "gaji",
        name: "Gaji",
        kind: "INCOME",
        budget_group: None,
        is_uncategorized_bucket: false,
        sort_order: 1,
    },
    DefaultCategorySeed {
        slug: "bonus_thr",
        name: "Bonus & THR",
        kind: "INCOME",
        budget_group: None,
        is_uncategorized_bucket: false,
        sort_order: 2,
    },
    DefaultCategorySeed {
        slug: "freelance_usaha",
        name: "Freelance & Usaha",
        kind: "INCOME",
        budget_group: None,
        is_uncategorized_bucket: false,
        sort_order: 3,
    },
    DefaultCategorySeed {
        slug: "dividen_bunga",
        name: "Dividen & Bunga",
        kind: "INCOME",
        budget_group: None,
        is_uncategorized_bucket: false,
        sort_order: 4,
    },
    DefaultCategorySeed {
        slug: "pendapatan_lain",
        name: "Pendapatan Lain",
        kind: "INCOME",
        budget_group: None,
        is_uncategorized_bucket: false,
        sort_order: 5,
    },
    // 8 Needs Expense Categories
    DefaultCategorySeed {
        slug: "makanan_minuman",
        name: "Makanan & Minuman",
        kind: "EXPENSE",
        budget_group: Some("NEEDS"),
        is_uncategorized_bucket: false,
        sort_order: 10,
    },
    DefaultCategorySeed {
        slug: "transportasi",
        name: "Transportasi",
        kind: "EXPENSE",
        budget_group: Some("NEEDS"),
        is_uncategorized_bucket: false,
        sort_order: 11,
    },
    DefaultCategorySeed {
        slug: "tempat_tinggal",
        name: "Tempat Tinggal",
        kind: "EXPENSE",
        budget_group: Some("NEEDS"),
        is_uncategorized_bucket: false,
        sort_order: 12,
    },
    DefaultCategorySeed {
        slug: "tagihan_utilitas",
        name: "Tagihan & Utilitas",
        kind: "EXPENSE",
        budget_group: Some("NEEDS"),
        is_uncategorized_bucket: false,
        sort_order: 13,
    },
    DefaultCategorySeed {
        slug: "kesehatan_kebugaran",
        name: "Kesehatan & Kebugaran",
        kind: "EXPENSE",
        budget_group: Some("NEEDS"),
        is_uncategorized_bucket: false,
        sort_order: 14,
    },
    DefaultCategorySeed {
        slug: "pendidikan",
        name: "Pendidikan",
        kind: "EXPENSE",
        budget_group: Some("NEEDS"),
        is_uncategorized_bucket: false,
        sort_order: 15,
    },
    DefaultCategorySeed {
        slug: "asuransi_proteksi",
        name: "Asuransi & Proteksi",
        kind: "EXPENSE",
        budget_group: Some("NEEDS"),
        is_uncategorized_bucket: false,
        sort_order: 16,
    },
    DefaultCategorySeed {
        slug: "zakat_donasi_sosial",
        name: "Zakat, Donasi & Sosial",
        kind: "EXPENSE",
        budget_group: Some("NEEDS"),
        is_uncategorized_bucket: false,
        sort_order: 17,
    },
    // 1 Debt Service Expense Category
    DefaultCategorySeed {
        slug: "cicilan_utang",
        name: "Cicilan & Utang",
        kind: "EXPENSE",
        budget_group: Some("DEBT_SERVICE"),
        is_uncategorized_bucket: false,
        sort_order: 20,
    },
    // 5 Wants Expense Categories
    DefaultCategorySeed {
        slug: "makan_luar_kafe",
        name: "Makan di Luar & Kafe",
        kind: "EXPENSE",
        budget_group: Some("WANTS"),
        is_uncategorized_bucket: false,
        sort_order: 30,
    },
    DefaultCategorySeed {
        slug: "hiburan_langganan",
        name: "Hiburan & Langganan",
        kind: "EXPENSE",
        budget_group: Some("WANTS"),
        is_uncategorized_bucket: false,
        sort_order: 31,
    },
    DefaultCategorySeed {
        slug: "belanja_gaya_hidup",
        name: "Belanja & Gaya Hidup",
        kind: "EXPENSE",
        budget_group: Some("WANTS"),
        is_uncategorized_bucket: false,
        sort_order: 32,
    },
    DefaultCategorySeed {
        slug: "liburan_perjalanan",
        name: "Liburan & Perjalanan",
        kind: "EXPENSE",
        budget_group: Some("WANTS"),
        is_uncategorized_bucket: false,
        sort_order: 33,
    },
    DefaultCategorySeed {
        slug: "lain_lain",
        name: "Lain-lain",
        kind: "EXPENSE",
        budget_group: Some("WANTS"),
        is_uncategorized_bucket: false,
        sort_order: 34,
    },
    // 1 Protected System Bucket for Flexible Bank Statement Import Staging
    DefaultCategorySeed {
        slug: "uncategorized",
        name: "Belum Dikategorikan",
        kind: "EXPENSE",
        budget_group: Some("WANTS"),
        is_uncategorized_bucket: true,
        sort_order: 99,
    },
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
