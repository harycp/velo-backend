use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU32,
    sync::{Arc, Mutex},
    time::Instant,
};

use axum::{
    body::{to_bytes, Body},
    http::{header, Method, Request, StatusCode},
};
use rust_decimal::Decimal;
use secrecy::SecretString;
use serde_json::{json, Value};
use time::{Date, Duration, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;
use velo_backend::{
    build_app_router_with_infra,
    config::{
        AppConfig, AppEnv, DatabaseConfig, GoogleOAuthConfig, MailerConfig, MailerProvider,
        RedisConfig,
    },
    domain::{
        account::Account,
        category::{BudgetGroup, CategorizationRule, Category, CategoryKind},
        common::{GlobalMerchantRule, Institution, InstitutionKind, WorkspaceRole},
        statement_import::{
            CommitBatchResponse, ExistingTransactionCandidate, ImportBatch, ImportBatchStatus,
            ImportStagingRow,
        },
        workspace::WorkspaceSettings,
    },
    modules::{
        statement_import::{
            handler::http::routes as statement_import_routes,
            ports::{
                BulkImportTransactionRow, CommitBatchPlan, ImportLockProvider,
                MergeTransferUpgradeRow, StagingRowUpdateRecord, StatementImportStore,
            },
            repository::PostgresStatementImportRepository,
            usecase::StatementImportUsecase,
        },
        transaction::ports::{IdempotencySpec, LearnedRuleUpsertSpec},
    },
    pkg::{
        cache::HybridCache,
        constants::{HEADER_IDEMPOTENCY_KEY, HEADER_WORKSPACE_ID},
        database::{
            postgres::{connect_pool, run_migrations},
            TxManager,
        },
        error::{
            payload::{AppError, AppResult},
            reason::ErrorReason,
        },
        mailer::{console::ConsoleMailer, AppMailer},
        middleware::{
            auth_guard::AuthGuardState,
            workspace_guard::{
                ResolvedWorkspaceMembership, WorkspaceGuardState, WorkspaceMembershipResolver,
            },
        },
        parser::StatementParserRegistry,
        security::{google::GoogleHttpVerifier, jwt::issue_access_token},
    },
    AppInfra,
};

/// Generate a valid BCA KlikBCA-style CSV containing `row_count` transactions (e.g. 200 rows)
/// with exact running balance and summary footer so every single row passes the Checksum Gate.
fn build_bulk_bca_csv(row_count: usize, account_number: &str, seed_tag: &str) -> Vec<u8> {
    let start_bal = Decimal::from(50_000_000);
    let mut running = start_bal;
    let mut total_in = Decimal::ZERO;
    let mut total_out = Decimal::ZERO;

    let mut out = format!(
        "Informasi Rekening\nNo. rekening,'{account_number}\nNama,BUDI SANTOSO\nPeriode,01/10/2026 - 31/10/2026\n\nTanggal Transaksi,Keterangan,Cabang,Jumlah,Saldo\n"
    );

    for i in 1..=row_count {
        let day = u8::try_from((i % 28) + 1).unwrap_or(1);
        let amt = Decimal::from(10_000 + i64::try_from(i).unwrap_or(1) * 100);
        let (dir_suffix, desc) = if i % 10 == 0 {
            running += amt;
            total_in += amt;
            ("CR", format!("BONUS FREELANCE {seed_tag} #{i}"))
        } else {
            running -= amt;
            total_out += amt;
            ("DB", format!("MERCHANT WARUNG {seed_tag} #{i}"))
        };
        out.push_str(&format!(
            "'{day:02}/10/2026,\"{desc}\",0000,\"{amt}.00 {dir_suffix}\",\"{running}.00\"\n"
        ));
    }

    out.push_str(&format!("Saldo Awal,{start_bal}.00\n"));
    out.push_str(&format!("Mutasi Kredit,{total_in}.00\n"));
    out.push_str(&format!("Mutasi Debet,{total_out}.00\n"));
    out.push_str(&format!("Saldo Akhir,{running}.00\n"));
    out.into_bytes()
}

fn build_multipart_body(
    boundary: &str,
    filename: &str,
    file_bytes: &[u8],
    extra_fields: &[(&str, &str)],
) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, val) in extra_fields {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{val}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(file_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

#[derive(Default)]
struct WorkbenchMockState {
    batches: Vec<ImportBatch>,
    staging_rows: Vec<ImportStagingRow>,
    accounts: Vec<Account>,
    categories: Vec<Category>,
    committed_txs: Vec<BulkImportTransactionRow>,
    merged_upgrades: Vec<MergeTransferUpgradeRow>,
    created_rules: Vec<LearnedRuleUpsertSpec>,
    idempotency: HashMap<(Uuid, String), (String, CommitBatchResponse)>,
    settings: Option<WorkspaceSettings>,
    candidates: Vec<ExistingTransactionCandidate>,
}

#[derive(Clone, Default)]
struct WorkbenchMockStore {
    state: Arc<Mutex<WorkbenchMockState>>,
}

impl WorkbenchMockStore {
    fn new(ws_id: Uuid) -> (Self, Uuid, Uuid, Uuid) {
        let now = OffsetDateTime::now_utc();
        let uncat_id = Uuid::now_v7();
        let food_id = Uuid::now_v7();
        let salary_id = Uuid::now_v7();

        let make_cat = |id: Uuid,
                        slug: &str,
                        name: &str,
                        kind: CategoryKind,
                        bg: Option<BudgetGroup>,
                        uncat: bool| Category {
            id,
            workspace_id: ws_id,
            parent_id: None,
            slug: Some(slug.to_string()),
            name: name.to_string(),
            kind,
            budget_group: bg,
            is_system_default: true,
            is_uncategorized_bucket: uncat,
            icon_slug: None,
            color_hex: None,
            sort_order: 1,
            archived_at: None,
            created_at: now,
            updated_at: now,
        };

        let store = Self {
            state: Arc::new(Mutex::new(WorkbenchMockState {
                categories: vec![
                    make_cat(
                        uncat_id,
                        "uncategorized",
                        "Belum Dikategorikan",
                        CategoryKind::Expense,
                        Some(BudgetGroup::Wants),
                        true,
                    ),
                    make_cat(
                        food_id,
                        "makanan_minuman",
                        "Makanan & Minuman",
                        CategoryKind::Expense,
                        Some(BudgetGroup::Needs),
                        false,
                    ),
                    make_cat(salary_id, "gaji", "Gaji", CategoryKind::Income, None, false),
                ],
                settings: Some(WorkspaceSettings::defaults_for(ws_id)),
                ..WorkbenchMockState::default()
            })),
        };
        (store, uncat_id, food_id, salary_id)
    }
}

impl StatementImportStore for WorkbenchMockStore {
    async fn exists_active_batch_by_sha256(
        &self,
        workspace_id: Uuid,
        file_sha256: &str,
    ) -> AppResult<bool> {
        let st = self.state.lock().unwrap();
        Ok(st.batches.iter().any(|b| {
            b.workspace_id == workspace_id
                && b.file_sha256 == file_sha256
                && b.status != ImportBatchStatus::Discarded
        }))
    }

    async fn exists_active_batch_by_serial(
        &self,
        workspace_id: Uuid,
        institution_code: &str,
        serial_number: &str,
    ) -> AppResult<bool> {
        let st = self.state.lock().unwrap();
        Ok(st.batches.iter().any(|b| {
            b.workspace_id == workspace_id
                && b.institution_code == institution_code
                && b.statement_serial_number.as_deref() == Some(serial_number)
                && b.status != ImportBatchStatus::Discarded
        }))
    }

    async fn list_workspace_accounts(&self, workspace_id: Uuid) -> AppResult<Vec<Account>> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .accounts
            .iter()
            .filter(|a| a.workspace_id == workspace_id)
            .cloned()
            .collect())
    }

    async fn list_institutions(&self) -> AppResult<Vec<Institution>> {
        Ok(vec![Institution {
            code: "BCA".to_string(),
            name: "BCA".to_string(),
            kind: InstitutionKind::Bank,
            switching_bank_code: Some("014".to_string()),
            va_routing_rules: json!({}),
            is_active: true,
        }])
    }

    async fn get_workspace_settings(&self, workspace_id: Uuid) -> AppResult<WorkspaceSettings> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .settings
            .clone()
            .unwrap_or_else(|| WorkspaceSettings::defaults_for(workspace_id)))
    }

    async fn list_workspace_categories(&self, _workspace_id: Uuid) -> AppResult<Vec<Category>> {
        Ok(self.state.lock().unwrap().categories.clone())
    }

    async fn list_workspace_rules(
        &self,
        _workspace_id: Uuid,
    ) -> AppResult<Vec<CategorizationRule>> {
        Ok(vec![])
    }

    async fn list_global_merchant_rules(&self) -> AppResult<Vec<GlobalMerchantRule>> {
        Ok(vec![])
    }

    async fn find_existing_fingerprints(
        &self,
        _workspace_id: Uuid,
        _account_id: Uuid,
        _fingerprints: &[String],
    ) -> AppResult<HashSet<String>> {
        Ok(HashSet::new())
    }

    async fn find_pairing_candidates(
        &self,
        _workspace_id: Uuid,
        _date_from: Date,
        _date_to: Date,
    ) -> AppResult<Vec<ExistingTransactionCandidate>> {
        Ok(self.state.lock().unwrap().candidates.clone())
    }

    async fn save_staged_batch(
        &self,
        batch: &ImportBatch,
        rows: &[ImportStagingRow],
    ) -> AppResult<()> {
        let mut st = self.state.lock().unwrap();
        st.batches.push(batch.clone());
        st.staging_rows.extend(rows.iter().cloned());
        Ok(())
    }

    async fn find_batch_by_id(
        &self,
        workspace_id: Uuid,
        batch_id: Uuid,
    ) -> AppResult<Option<ImportBatch>> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .batches
            .iter()
            .find(|b| b.workspace_id == workspace_id && b.id == batch_id)
            .cloned())
    }

    async fn list_staging_rows(
        &self,
        workspace_id: Uuid,
        batch_id: Uuid,
    ) -> AppResult<Vec<ImportStagingRow>> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .staging_rows
            .iter()
            .filter(|r| r.workspace_id == workspace_id && r.batch_id == batch_id)
            .cloned()
            .collect())
    }

    async fn update_staging_rows(
        &self,
        workspace_id: Uuid,
        batch_id: Uuid,
        updates: &[StagingRowUpdateRecord],
    ) -> AppResult<()> {
        let mut st = self.state.lock().unwrap();
        for u in updates {
            if let Some(row) = st.staging_rows.iter_mut().find(|r| {
                r.workspace_id == workspace_id && r.batch_id == batch_id && r.id == u.row_id
            }) {
                row.proposed_tx_type = u.proposed_tx_type;
                row.proposed_category_id = u.proposed_category_id;
                row.proposed_destination_account_id = u.proposed_destination_account_id;
                row.cleaned_description = u.cleaned_description.clone();
                row.notes = u.notes.clone();
                row.needs_review = u.needs_review;
                row.resolution_action = u.resolution_action;
                row.save_as_rule = u.save_as_rule;
            }
        }
        Ok(())
    }

    async fn discard_staged_batch(&self, workspace_id: Uuid, batch_id: Uuid) -> AppResult<bool> {
        let mut st = self.state.lock().unwrap();
        if let Some(b) = st.batches.iter_mut().find(|b| {
            b.workspace_id == workspace_id
                && b.id == batch_id
                && b.status == ImportBatchStatus::Staged
        }) {
            b.status = ImportBatchStatus::Discarded;
            return Ok(true);
        }
        Ok(false)
    }

    async fn find_idempotent_commit_replay(
        &self,
        spec: &IdempotencySpec,
    ) -> AppResult<Option<CommitBatchResponse>> {
        let st = self.state.lock().unwrap();
        let Some((hash, cached)) = st.idempotency.get(&(spec.user_id, spec.key.clone())) else {
            return Ok(None);
        };
        if hash != &spec.request_hash {
            return Err(AppError::conflict(
                ErrorReason::DuplicateIdempotencyRequest,
                "Idempotency hash mismatch",
            ));
        }
        Ok(Some(cached.clone()))
    }

    async fn commit_batch_atomic(
        &self,
        plan: CommitBatchPlan,
        idempotency: Option<IdempotencySpec>,
    ) -> AppResult<CommitBatchResponse> {
        let mut st = self.state.lock().unwrap();

        if let Some(ref idem) = idempotency {
            if let Some((hash, cached)) = st.idempotency.get(&(idem.user_id, idem.key.clone())) {
                if hash != &idem.request_hash {
                    return Err(AppError::conflict(
                        ErrorReason::DuplicateIdempotencyRequest,
                        "Idempotency hash mismatch",
                    ));
                }
                return Ok(cached.clone());
            }
        }

        let batch = st
            .batches
            .iter_mut()
            .find(|b| b.workspace_id == plan.workspace_id && b.id == plan.batch_id)
            .ok_or_else(|| AppError::not_found(ErrorReason::NotFound, "batch not found"))?;
        if batch.status != ImportBatchStatus::Staged {
            return Err(AppError::conflict(
                ErrorReason::ImportBatchNotStaged,
                "already committed",
            ));
        }
        batch.status = ImportBatchStatus::Committed;
        batch.account_id = Some(plan.target_account_id);
        batch.committed_at = Some(plan.now);

        let auto_created_account = plan.auto_create_account.is_some();
        if let Some(spec) = plan.auto_create_account {
            st.accounts.push(Account {
                id: spec.id,
                workspace_id: plan.workspace_id,
                institution_code: spec.institution_code,
                parent_account_id: None,
                name: spec.name,
                account_type: spec.account_type,
                account_number_clean: spec.account_number_clean,
                account_holder_name: spec.account_holder_name,
                opening_balance: spec.opening_balance,
                opening_balance_date: spec.opening_balance_date,
                cached_balance: spec.opening_balance,
                credit_limit: None,
                notes: None,
                is_active: true,
                deleted_at: None,
                created_at: plan.now,
                updated_at: plan.now,
            });
        }

        for d in &plan.account_deltas {
            if let Some(a) = st.accounts.iter_mut().find(|a| a.id == d.account_id) {
                a.cached_balance += d.delta;
            }
        }
        let updated_cached_balance = st
            .accounts
            .iter()
            .find(|a| a.id == plan.target_account_id)
            .map_or(Decimal::ZERO, |a| a.cached_balance);
        let balance_discrepancy = updated_cached_balance - plan.statement_ending_balance;

        let resp = CommitBatchResponse {
            batch_id: plan.batch_id,
            account_id: plan.target_account_id,
            auto_created_account,
            inserted_transactions_count: plan.bulk_inserts.len(),
            merged_transfers_count: plan.merge_transfers.len(),
            skipped_rows_count: plan.skipped_rows_count,
            created_rules_count: plan.learned_rules.len(),
            updated_cached_balance,
            statement_ending_balance: plan.statement_ending_balance,
            balance_discrepancy,
            reconciliation_id: plan.reconciliation_id,
        };

        st.committed_txs.extend(plan.bulk_inserts);
        st.merged_upgrades.extend(plan.merge_transfers);
        st.created_rules.extend(plan.learned_rules);

        if let Some(idem) = idempotency {
            st.idempotency
                .insert((idem.user_id, idem.key), (idem.request_hash, resp.clone()));
        }

        Ok(resp)
    }

    async fn delete_expired_staged_batches(&self, now: OffsetDateTime) -> AppResult<u64> {
        let mut st = self.state.lock().unwrap();
        let expired_ids: HashSet<Uuid> = st
            .batches
            .iter()
            .filter(|b| b.status == ImportBatchStatus::Staged && b.expires_at <= now)
            .map(|b| b.id)
            .collect();
        st.batches.retain(|b| !expired_ids.contains(&b.id));
        st.staging_rows
            .retain(|r| !expired_ids.contains(&r.batch_id));
        Ok(u64::try_from(expired_ids.len()).unwrap_or(0))
    }
}

#[derive(Clone, Default)]
struct NoopLocks;

impl ImportLockProvider for NoopLocks {
    type Guard = ();

    async fn acquire_import_lock(&self, _lock_key: &str, _ttl_secs: u64) -> AppResult<()> {
        Ok(())
    }

    async fn release_import_lock(&self, _guard: &()) -> AppResult<()> {
        Ok(())
    }
}

#[derive(Clone)]
struct StaticWorkspaceResolver {
    ws_id: Uuid,
    role: WorkspaceRole,
}

impl WorkspaceMembershipResolver for StaticWorkspaceResolver {
    async fn resolve_membership(
        &self,
        _user_id: Uuid,
        workspace_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        if workspace_id == self.ws_id {
            Ok(Some(ResolvedWorkspaceMembership {
                workspace_id,
                role: self.role,
                base_currency: "IDR".to_string(),
            }))
        } else {
            Ok(None)
        }
    }

    async fn resolve_default_membership(
        &self,
        _user_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        Ok(Some(ResolvedWorkspaceMembership {
            workspace_id: self.ws_id,
            role: self.role,
            base_currency: "IDR".to_string(),
        }))
    }
}

async fn json_body(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn workbench_http_e2e_200_rows_auto_account_patch_commit_recommit_and_cleanup() {
    let ws_id = Uuid::now_v7();
    let user_id = Uuid::now_v7();
    let secret = SecretString::from("test-secret-key-for-fin-306-at-least-32-chars".to_string());
    let token =
        issue_access_token(user_id, Uuid::now_v7(), "budi@example.com", &secret, 900).unwrap();

    let (store, uncat_id, food_id, salary_id) = WorkbenchMockStore::new(ws_id);
    let uc = StatementImportUsecase::new(
        store.clone(),
        NoopLocks,
        Arc::new(StatementParserRegistry::with_default_parsers()),
    );
    let app = statement_import_routes(
        uc.clone(),
        AuthGuardState {
            jwt_access_secret: secret,
            cache: HybridCache::l1_only(),
        },
        WorkspaceGuardState {
            resolver: StaticWorkspaceResolver {
                ws_id,
                role: WorkspaceRole::Owner,
            },
            cache: HybridCache::l1_only(),
        },
    );

    // 1. POST /api/v1/imports/upload with a 200-row BCA CSV via real multipart/form-data
    let csv_200 = build_bulk_bca_csv(200, "5770009999", "BULK");
    let boundary = "----VeloBoundaryFin306";
    let mp_body = build_multipart_body(boundary, "bca_200.csv", &csv_200, &[]);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/imports/upload")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(mp_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let upload_json = json_body(resp).await;
    let batch_id = Uuid::parse_str(upload_json["data"]["batch"]["id"].as_str().unwrap()).unwrap();
    let row0_id = Uuid::parse_str(upload_json["data"]["rows"][0]["id"].as_str().unwrap()).unwrap();
    assert_eq!(upload_json["data"]["summary"]["totalRows"], 200);
    assert_eq!(
        upload_json["data"]["proposedAccount"]["institutionCode"],
        "BCA"
    );

    // 2. GET /api/v1/imports/{batch_id}?needsReview=true filters rows while keeping total summary
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/api/v1/imports/{batch_id}?needsReview=true"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let get_json = json_body(resp).await;
    assert_eq!(get_json["data"]["summary"]["totalRows"], 200);
    assert_eq!(get_json["data"]["rows"].as_array().unwrap().len(), 200);

    // 3. PATCH /api/v1/imports/{batch_id}/rows: reject INCOME category on EXPENSE row (422)
    let bad_patch = json!({
        "rows": [{ "rowId": row0_id, "proposedCategoryId": salary_id }]
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/v1/imports/{batch_id}/rows"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(bad_patch.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(json_body(resp).await["status"], "CATEGORY_KIND_MISMATCH");

    // 4. PATCH /api/v1/imports/{batch_id}/rows: valid category + saveAsRule = true
    let good_patch = json!({
        "rows": [{
            "rowId": row0_id,
            "proposedCategoryId": food_id,
            "cleanedDescription": "Warung Langganan",
            "saveAsRule": true
        }]
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/v1/imports/{batch_id}/rows"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(good_patch.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let patched_json = json_body(resp).await;
    assert_eq!(patched_json["data"]["rows"][0]["needsReview"], false);
    assert_eq!(patched_json["data"]["rows"][0]["saveAsRule"], true);

    // 5. POST /api/v1/imports/{batch_id}/commit (200 rows + Auto-Create Account + Learned Rule)
    let commit_body = json!({
        "approveAutoCreateAccount": true,
        "accountName": "BCA Utama Auto"
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/imports/{batch_id}/commit"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(HEADER_IDEMPOTENCY_KEY, "idem-commit-200")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(commit_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let commit_json = json_body(resp).await;
    assert_eq!(commit_json["data"]["autoCreatedAccount"], true);
    assert_eq!(commit_json["data"]["insertedTransactionsCount"], 200);
    assert_eq!(commit_json["data"]["createdRulesCount"], 1);
    assert_eq!(commit_json["data"]["balanceDiscrepancy"], "0.00");

    // Verify row #2 fell back to protected `Belum Dikategorikan` bucket
    {
        let st = store.state.lock().unwrap();
        assert_eq!(st.committed_txs.len(), 200);
        assert_eq!(st.committed_txs[0].category_id, Some(food_id));
        assert_eq!(st.committed_txs[1].category_id, Some(uncat_id));
        assert!(st.committed_txs[1].needs_category_review);
        assert_eq!(st.created_rules.len(), 1);
    }

    // 5b. Re-committing with the EXACT SAME Idempotency-Key replays 200 OK cleanly!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/imports/{batch_id}/commit"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(HEADER_IDEMPOTENCY_KEY, "idem-commit-200")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(commit_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        json_body(resp).await["data"]["insertedTransactionsCount"],
        200
    );

    // 5c. Same Idempotency-Key with DIFFERENT payload returns 409 DUPLICATE_IDEMPOTENCY_REQUEST
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/imports/{batch_id}/commit"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(HEADER_IDEMPOTENCY_KEY, "idem-commit-200")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "accountName": "Different Name" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(resp).await["status"],
        "DUPLICATE_IDEMPOTENCY_REQUEST"
    );

    // 6. Re-committing the SAME batchId WITHOUT the original Idempotency-Key -> 409 IMPORT_BATCH_NOT_STAGED
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/imports/{batch_id}/commit"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(commit_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert_eq!(json_body(resp).await["status"], "IMPORT_BATCH_NOT_STAGED");

    // 7. Discarding a COMMITTED batch -> 409 IMPORT_BATCH_NOT_STAGED
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v1/imports/{batch_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert_eq!(json_body(resp).await["status"], "IMPORT_BATCH_NOT_STAGED");

    // 8. Upload a second CSV, discard it, then verify expiry cleanup sweeps expired STAGED batches
    let csv_2 = build_bulk_bca_csv(2, "5770001111", "DISCARD");
    let mp_2 = build_multipart_body(boundary, "bca_discard.csv", &csv_2, &[]);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/imports/upload")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(mp_2))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let batch2_id = Uuid::parse_str(
        json_body(resp).await["data"]["batch"]["id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v1/imports/{batch2_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["data"]["status"], "DISCARDED");

    // Stage a third batch, simulate 49 hours elapsed -> commit rejected (`IMPORT_BATCH_EXPIRED`) & cleanup removes it!
    let csv_3 = build_bulk_bca_csv(2, "5770002222", "EXPIRED");
    let mp_3 = build_multipart_body(boundary, "bca_expired.csv", &csv_3, &[]);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/imports/upload")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(mp_3))
                .unwrap(),
        )
        .await
        .unwrap();
    let batch3_id = Uuid::parse_str(
        json_body(resp).await["data"]["batch"]["id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();

    // Force expires_at into the past
    {
        let mut st = store.state.lock().unwrap();
        if let Some(b) = st.batches.iter_mut().find(|b| b.id == batch3_id) {
            b.expires_at = OffsetDateTime::now_utc() - Duration::hours(1);
        }
    }

    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/imports/{batch3_id}/commit"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(json_body(resp).await["status"], "IMPORT_BATCH_EXPIRED");

    let cleaned = uc
        .cleanup_expired_batches(OffsetDateTime::now_utc())
        .await
        .unwrap();
    assert_eq!(cleaned, 1);
    assert!(store
        .find_batch_by_id(ws_id, batch3_id)
        .await
        .unwrap()
        .is_none());
    // Committed batch #1 must never be deleted by cleanup!
    assert!(store
        .find_batch_by_id(ws_id, batch_id)
        .await
        .unwrap()
        .is_some());
}

#[tokio::test]
async fn live_postgres_fin_306_200_rows_unnest_commit_recommit_and_cleanup_e2e() {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        return;
    };

    let db_cfg = DatabaseConfig {
        url: SecretString::from(database_url.clone()),
        direct_url: Some(SecretString::from(database_url.clone())),
        max_connections: 5,
        acquire_timeout_secs: 5,
        auto_migrate: false,
    };
    run_migrations(&db_cfg.url)
        .await
        .expect("run migrations for FIN-306 E2E");
    let pool = connect_pool(&db_cfg).await.expect("connect test postgres");
    let tx_manager = TxManager::new(pool.clone());

    let app_cfg = AppConfig {
        app_name: "velo-backend-test".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 8080,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(600).unwrap(),
        jwt_access_secret: SecretString::from(
            "fin-306-e2e-jwt-secret-key-at-least-32-chars!!".to_string(),
        ),
        database: db_cfg,
        redis: RedisConfig { url: None },
        mailer: MailerConfig {
            provider: MailerProvider::Console,
            from_address: "test@velo.local".to_string(),
            smtp_host: None,
            smtp_port: 587,
            smtp_username: None,
            smtp_password: None,
            resend_api_key: None,
        },
        google_oauth: GoogleOAuthConfig { client_id: None },
    };

    let infra = AppInfra {
        db_pool: pool.clone(),
        tx_manager: tx_manager.clone(),
        cache: HybridCache::l1_only(),
        mailer: AppMailer::Console(ConsoleMailer::new(true)),
        google_verifier: GoogleHttpVerifier::new(None).unwrap(),
    };

    let app = build_app_router_with_infra(&app_cfg, infra);

    // 1. Register user via HTTP (auto-provisions default workspace + 20 standard categories)
    let email = format!("fin306_{}@example.com", Uuid::now_v7());
    let reg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/register")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "email": email,
                        "password": "Password123!",
                        "fullName": "FIN 306 Tester",
                        "clientPlatform": "DESKTOP"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reg_resp.status(), StatusCode::CREATED);
    let reg_json = json_body(reg_resp).await;
    let access_token = reg_json["data"]["accessToken"]
        .as_str()
        .unwrap()
        .to_string();
    let ws_id = reg_json["data"]["defaultWorkspaceId"]
        .as_str()
        .unwrap()
        .to_string();

    // Fetch an expense category ID (`makanan_minuman`) for PATCH + saveAsRule test
    let cats_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/categories")
                .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let cats_json = json_body(cats_resp).await;
    let food_cat_id = cats_json["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["slug"] == "makanan_minuman")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 2. Upload 200-row BCA CSV via real multipart/form-data
    let csv_200 = build_bulk_bca_csv(200, "5770098765", "PG200");
    let boundary = "----PgBoundaryFin306";
    let mp = build_multipart_body(boundary, "bca_200_pg.csv", &csv_200, &[]);

    let upload_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/imports/upload")
                .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(mp))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upload_resp.status(), StatusCode::CREATED);
    let upload_json = json_body(upload_resp).await;
    let batch_id = upload_json["data"]["batch"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let row0_id = upload_json["data"]["rows"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(upload_json["data"]["summary"]["totalRows"], 200);

    // 3. PATCH row #1 with category + saveAsRule = true
    let patch_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/v1/imports/{batch_id}/rows"))
                .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "rows": [{
                            "rowId": row0_id,
                            "proposedCategoryId": food_cat_id,
                            "saveAsRule": true
                        }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patch_resp.status(), StatusCode::OK);

    // 4. POST /api/v1/imports/{batch_id}/commit (200-row single-SQL UNNEST + Auto-Create Account)
    let started = Instant::now();
    let commit_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/imports/{batch_id}/commit"))
                .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(HEADER_IDEMPOTENCY_KEY, "pg-commit-200-key")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "approveAutoCreateAccount": true,
                        "accountName": "BCA Auto E2E"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let elapsed_ms = started.elapsed().as_millis();
    assert_eq!(commit_resp.status(), StatusCode::OK);
    let commit_json = json_body(commit_resp).await;
    assert_eq!(commit_json["data"]["autoCreatedAccount"], true);
    assert_eq!(commit_json["data"]["insertedTransactionsCount"], 200);
    assert_eq!(commit_json["data"]["createdRulesCount"], 1);
    assert_eq!(commit_json["data"]["balanceDiscrepancy"], "0.0000");
    assert!(
        elapsed_ms < 2_000,
        "200-row UNNEST commit should complete swiftly (took {elapsed_ms} ms)"
    );

    // 5. Idempotency replay with same key returns exact same payload (200 OK)
    let replay_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/imports/{batch_id}/commit"))
                .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(HEADER_IDEMPOTENCY_KEY, "pg-commit-200-key")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "approveAutoCreateAccount": true,
                        "accountName": "BCA Auto E2E"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay_resp.status(), StatusCode::OK);

    // 6. Re-commit WITHOUT idempotency key rejected with 409 IMPORT_BATCH_NOT_STAGED
    let dup_commit_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v1/imports/{batch_id}/commit"))
                .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dup_commit_resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(dup_commit_resp).await["status"],
        "IMPORT_BATCH_NOT_STAGED"
    );

    // 7. Verify cleanup job sweeps expired STAGED batches in Postgres
    let repo = PostgresStatementImportRepository::new(pool.clone(), tx_manager);
    let csv_exp = build_bulk_bca_csv(2, "5770099111", "PGEXP");
    let mp_exp = build_multipart_body(boundary, "exp.csv", &csv_exp, &[]);
    let exp_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/imports/upload")
                .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(mp_exp))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exp_resp.status(), StatusCode::CREATED);
    let exp_batch_id = Uuid::parse_str(
        json_body(exp_resp).await["data"]["batch"]["id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();

    sqlx::query("UPDATE import_batches SET expires_at = NOW() - INTERVAL '1 hour' WHERE id = $1")
        .bind(exp_batch_id)
        .execute(&pool)
        .await
        .unwrap();

    let deleted = repo
        .delete_expired_staged_batches(OffsetDateTime::now_utc())
        .await
        .unwrap();
    assert!(deleted >= 1);

    // Cleanup test user & workspace
    let ws_uuid = Uuid::parse_str(&ws_id).unwrap();
    sqlx::query("DELETE FROM workspaces WHERE id = $1")
        .bind(ws_uuid)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(&email)
        .execute(&pool)
        .await
        .unwrap();
}
