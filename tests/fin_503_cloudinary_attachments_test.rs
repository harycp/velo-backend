//! Comprehensive verification suite for FIN-503 Private Cloudinary Image Attachments:
//! - Strict Zero-Retention PDF rejection (`400 DISALLOWED_ATTACHMENT_FILE_TYPE`)
//! - 2 MiB size ceiling & MIME whitelist (`jpg/jpeg/png/webp`)
//! - Cryptographic SHA-256 direct-upload signing & callback verification
//! - Cross-workspace `public_id` spoofing defense (`400 INVALID_ATTACHMENT_SIGNATURE`)
//! - 15-minute signed private delivery URLs (`type=authenticated`)
//! - Remote Cloudinary `/image/destroy` on deletion + RBAC & `USER_AVATAR` ownership guards
//! - Live PostgreSQL FIN-503 E2E (gated by `TEST_DATABASE_URL`)

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    num::NonZeroU32,
    sync::{Arc, Mutex},
};

use axum::{
    body::{to_bytes, Body},
    extract::State,
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE},
        Method, Request, StatusCode,
    },
    routing::post,
    Form, Router,
};
use secrecy::SecretString;
use serde_json::{json, Value};
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;
use velo_backend::{
    build_app_router_with_storage,
    config::{
        AppConfig, AppEnv, CloudinaryConfig, DatabaseConfig, GoogleOAuthConfig, MailerConfig,
        MailerProvider, RedisConfig,
    },
    domain::{
        attachment::{
            is_valid_workspace_public_id, AllowedImageFormat, Attachment, AttachmentEntityType,
        },
        common::WorkspaceRole,
    },
    modules::attachment::{
        handler::http::routes as attachment_routes,
        ports::{AttachmentStore, NewAttachmentRecord},
        usecase::AttachmentUsecase,
    },
    pkg::{
        cache::HybridCache,
        constants::{
            ATTACHMENT_SIGNED_URL_TTL_SECS, HEADER_WORKSPACE_ID, MAX_ATTACHMENT_IMAGE_BYTES,
        },
        database::{
            postgres::{connect_pool, run_migrations},
            TxManager,
        },
        error::AppResult,
        mailer::{console::ConsoleMailer, AppMailer},
        middleware::{
            auth_guard::AuthGuardState,
            workspace_guard::{
                ResolvedWorkspaceMembership, WorkspaceGuardState, WorkspaceMembershipResolver,
            },
        },
        security::{google::GoogleHttpVerifier, jwt::issue_access_token},
        storage::{
            cloudinary::{compute_cloudinary_sha256_signature, constant_time_eq_hex},
            AttachmentStorage, CloudinaryClient,
        },
    },
    AppInfra,
};

#[derive(Clone, Default)]
struct FakeMembershipResolver {
    members: Arc<Mutex<HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>>>,
}

impl FakeMembershipResolver {
    fn add(&self, user_id: Uuid, workspace_id: Uuid, role: WorkspaceRole) {
        self.members.lock().unwrap().insert(
            (user_id, workspace_id),
            ResolvedWorkspaceMembership {
                workspace_id,
                base_currency: "IDR".to_string(),
                role,
            },
        );
    }
}

impl WorkspaceMembershipResolver for FakeMembershipResolver {
    async fn resolve_membership(
        &self,
        user_id: Uuid,
        workspace_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        Ok(self
            .members
            .lock()
            .unwrap()
            .get(&(user_id, workspace_id))
            .cloned())
    }

    async fn resolve_default_membership(
        &self,
        user_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        Ok(self
            .members
            .lock()
            .unwrap()
            .iter()
            .find(|((uid, _), _)| *uid == user_id)
            .map(|(_, m)| m.clone()))
    }
}

#[derive(Clone, Default)]
struct FakeAttachmentStore {
    valid_entities: Arc<Mutex<HashSet<(Uuid, String, Uuid)>>>,
    attachments: Arc<Mutex<Vec<Attachment>>>,
    avatars: Arc<Mutex<HashMap<Uuid, Option<String>>>>,
}

impl FakeAttachmentStore {
    fn register_entity(
        &self,
        workspace_id: Uuid,
        entity_type: AttachmentEntityType,
        entity_id: Uuid,
    ) {
        self.valid_entities.lock().unwrap().insert((
            workspace_id,
            entity_type.as_str().to_string(),
            entity_id,
        ));
    }
}

impl AttachmentStore for FakeAttachmentStore {
    async fn verify_entity_belongs_to_workspace(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        entity_type: AttachmentEntityType,
        entity_id: Uuid,
    ) -> AppResult<bool> {
        if entity_type == AttachmentEntityType::UserAvatar {
            return Ok(entity_id == user_id);
        }
        Ok(self.valid_entities.lock().unwrap().contains(&(
            workspace_id,
            entity_type.as_str().to_string(),
            entity_id,
        )))
    }

    async fn create_attachment(&self, record: NewAttachmentRecord) -> AppResult<Attachment> {
        let attachment = Attachment {
            id: record.id,
            workspace_id: record.workspace_id,
            uploaded_by: record.uploaded_by,
            entity_type: record.entity_type,
            entity_id: record.entity_id,
            public_id: record.public_id,
            resource_type: "image".to_string(),
            delivery_type: "authenticated".to_string(),
            file_format: record.file_format,
            byte_size: record.byte_size,
            cloudinary_version: record.cloudinary_version,
            original_filename: record.original_filename,
            created_at: OffsetDateTime::now_utc(),
        };
        self.attachments.lock().unwrap().push(attachment.clone());
        Ok(attachment)
    }

    async fn list_attachments(
        &self,
        workspace_id: Uuid,
        entity_type: AttachmentEntityType,
        entity_id: Uuid,
    ) -> AppResult<Vec<Attachment>> {
        Ok(self
            .attachments
            .lock()
            .unwrap()
            .iter()
            .filter(|a| {
                a.workspace_id == workspace_id
                    && a.entity_type == entity_type
                    && a.entity_id == entity_id
            })
            .cloned()
            .collect())
    }

    async fn find_attachment_by_id(
        &self,
        workspace_id: Uuid,
        attachment_id: Uuid,
    ) -> AppResult<Option<Attachment>> {
        Ok(self
            .attachments
            .lock()
            .unwrap()
            .iter()
            .find(|a| a.workspace_id == workspace_id && a.id == attachment_id)
            .cloned())
    }

    async fn delete_attachment(&self, workspace_id: Uuid, attachment_id: Uuid) -> AppResult<bool> {
        let mut guard = self.attachments.lock().unwrap();
        let before = guard.len();
        guard.retain(|a| !(a.workspace_id == workspace_id && a.id == attachment_id));
        Ok(guard.len() < before)
    }

    async fn update_user_avatar_public_id(
        &self,
        user_id: Uuid,
        avatar_public_id: Option<&str>,
    ) -> AppResult<()> {
        self.avatars
            .lock()
            .unwrap()
            .insert(user_id, avatar_public_id.map(ToOwned::to_owned));
        Ok(())
    }
}

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    token: &str,
    workspace_id: Uuid,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(HEADER_WORKSPACE_ID, workspace_id.to_string());
    let req = match body {
        Some(payload) => {
            builder = builder.header(CONTENT_TYPE, "application/json");
            builder.body(Body::from(payload.to_string())).unwrap()
        }
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    (status, json)
}

async fn start_mock_cloudinary_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let destroyed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    async fn destroy_handler(
        State(log): State<Arc<Mutex<Vec<String>>>>,
        Form(params): Form<HashMap<String, String>>,
    ) -> (StatusCode, String) {
        if let Some(pid) = params.get("public_id") {
            log.lock().unwrap().push(pid.clone());
        }
        (StatusCode::OK, r#"{"result":"ok"}"#.to_string())
    }

    let router = Router::new()
        .route("/test-cloud/image/destroy", post(destroy_handler))
        .with_state(destroyed.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    (format!("http://{addr}"), destroyed)
}

#[test]
fn cloudinary_config_and_crypto_signatures_work_deterministically() {
    // 1. All empty -> valid disabled config
    let empty = CloudinaryConfig::from_lookup(|_| None).unwrap();
    assert!(!empty.is_configured());

    // 2. Partial env -> hard startup error
    let partial = CloudinaryConfig::from_lookup(|k| match k {
        "CLOUDINARY_CLOUD_NAME" => Some("demo".to_string()),
        _ => None,
    });
    assert!(partial.is_err());

    // 3. Complete env -> configured
    let full = CloudinaryConfig::from_lookup(|k| match k {
        "CLOUDINARY_CLOUD_NAME" => Some("demo-cloud".to_string()),
        "CLOUDINARY_API_KEY" => Some("123456".to_string()),
        "CLOUDINARY_API_SECRET" => Some("super-secret-key".to_string()),
        _ => None,
    })
    .unwrap();
    assert!(full.is_configured());

    // 4. Deterministic SHA-256 signing, callback verification & 15m delivery URL
    let secret = SecretString::from("super-secret-key".to_string());
    let client = CloudinaryClient::with_endpoints(
        "demo-cloud",
        "123456",
        secret.clone(),
        "https://api.cloudinary.com/v1_1",
        "https://res.cloudinary.com",
    )
    .unwrap();

    let ws_id = Uuid::now_v7();
    let other_ws_id = Uuid::now_v7();
    let folder = AttachmentEntityType::Transaction.cloudinary_folder(ws_id);
    let public_id = format!("{folder}/{}", Uuid::now_v7());
    let now = OffsetDateTime::from_unix_timestamp(1_760_000_000).unwrap();

    let signed = client.sign_direct_upload(&folder, &public_id, now).unwrap();
    assert_eq!(signed.delivery_type, "authenticated");
    assert_eq!(signed.allowed_formats, "jpg,jpeg,png,webp");
    assert_eq!(signed.max_bytes, MAX_ATTACHMENT_IMAGE_BYTES);
    assert_eq!(signed.signature_algorithm, "sha256");
    assert_eq!(signed.signature.len(), 64);

    let mut cb_params = BTreeMap::new();
    cb_params.insert("public_id", public_id.clone());
    cb_params.insert("version", "1760000123".to_string());
    let genuine_sig = compute_cloudinary_sha256_signature(&cb_params, &secret);

    assert!(client
        .verify_callback_signature(&public_id, "1760000123", &genuine_sig)
        .unwrap());
    assert!(!client
        .verify_callback_signature(&public_id, "1760000124", &genuine_sig)
        .unwrap());
    assert!(!constant_time_eq_hex(&genuine_sig, "0".repeat(64).as_str()));

    let (delivery_url, expires_at) = client
        .generate_signed_delivery_url(&public_id, "1760000123", AllowedImageFormat::Webp, now)
        .unwrap();
    assert_eq!(
        (expires_at - now).whole_seconds(),
        ATTACHMENT_SIGNED_URL_TTL_SECS
    );
    assert!(delivery_url.contains("/demo-cloud/image/authenticated/s--"));
    assert!(delivery_url.contains(".webp?exp="));

    // 5. Strict namespace & traversal guards
    assert!(is_valid_workspace_public_id(
        ws_id,
        AttachmentEntityType::Transaction,
        &public_id
    ));
    assert!(!is_valid_workspace_public_id(
        other_ws_id,
        AttachmentEntityType::Transaction,
        &public_id
    ));
    assert!(!is_valid_workspace_public_id(
        ws_id,
        AttachmentEntityType::Transaction,
        &format!("{folder}/../other/file")
    ));
    assert!(!is_valid_workspace_public_id(
        ws_id,
        AttachmentEntityType::ManualAsset,
        &public_id
    ));
}

#[tokio::test]
async fn http_e2e_fin_503_pdf_rejection_spoofing_guard_and_remote_destroy() {
    let (mock_api_base, destroyed_log) = start_mock_cloudinary_server().await;
    let api_secret = SecretString::from("cloudinary-test-secret-0123456789".to_string());
    let cloudinary = CloudinaryClient::with_endpoints(
        "test-cloud",
        "key-999",
        api_secret.clone(),
        mock_api_base,
        "https://res.cloudinary.com",
    )
    .unwrap();

    let ws_id = Uuid::now_v7();
    let other_ws_id = Uuid::now_v7();
    let owner_id = Uuid::now_v7();
    let viewer_id = Uuid::now_v7();
    let tx_id = Uuid::now_v7();

    let store = FakeAttachmentStore::default();
    store.register_entity(ws_id, AttachmentEntityType::Transaction, tx_id);

    let resolver = FakeMembershipResolver::default();
    resolver.add(owner_id, ws_id, WorkspaceRole::Owner);
    resolver.add(viewer_id, ws_id, WorkspaceRole::Viewer);

    let jwt_secret = SecretString::from("fin-503-jwt-secret-at-least-32-chars-long".to_string());
    let cache = HybridCache::l1_only();
    let auth_guard = AuthGuardState {
        jwt_access_secret: jwt_secret.clone(),
        cache: cache.clone(),
    };
    let ws_guard = WorkspaceGuardState { resolver, cache };

    let usecase = AttachmentUsecase::new(store.clone(), cloudinary);
    let app = attachment_routes(usecase, auth_guard, ws_guard);

    let owner_token = issue_access_token(
        owner_id,
        Uuid::now_v7(),
        "owner@velo.test",
        &jwt_secret,
        900,
    )
    .unwrap();
    let viewer_token = issue_access_token(
        viewer_id,
        Uuid::now_v7(),
        "viewer@velo.test",
        &jwt_secret,
        900,
    )
    .unwrap();

    // 1. AC #1: Requesting upload signature for .pdf MUST fail with 400 DISALLOWED_ATTACHMENT_FILE_TYPE
    let (status, pdf_err) = send_json(
        &app,
        Method::POST,
        "/api/v1/attachments/upload-signature",
        &owner_token,
        ws_id,
        Some(json!({
            "entityType": "TRANSACTION",
            "entityId": tx_id,
            "fileExtension": "pdf",
            "contentType": "application/pdf",
            "byteSize": 120000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(pdf_err["status"], "DISALLOWED_ATTACHMENT_FILE_TYPE");

    // MIME spoofing (.jpg extension but application/pdf MIME) also rejected
    let (status, spoof_mime) = send_json(
        &app,
        Method::POST,
        "/api/v1/attachments/upload-signature",
        &owner_token,
        ws_id,
        Some(json!({
            "entityType": "TRANSACTION",
            "entityId": tx_id,
            "fileExtension": "jpg",
            "contentType": "application/pdf",
            "byteSize": 120000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(spoof_mime["status"], "DISALLOWED_ATTACHMENT_FILE_TYPE");

    // Oversized image (> 2 MiB) rejected with 400 VALIDATION_ERROR
    let (status, big_err) = send_json(
        &app,
        Method::POST,
        "/api/v1/attachments/upload-signature",
        &owner_token,
        ws_id,
        Some(json!({
            "entityType": "TRANSACTION",
            "entityId": tx_id,
            "fileExtension": "webp",
            "contentType": "image/webp",
            "byteSize": MAX_ATTACHMENT_IMAGE_BYTES + 1
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(big_err["status"], "VALIDATION_ERROR");

    // VIEWER cannot upload receipts (403 FORBIDDEN)
    let (status, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/attachments/upload-signature",
        &viewer_token,
        ws_id,
        Some(json!({
            "entityType": "TRANSACTION",
            "entityId": tx_id,
            "fileExtension": "webp",
            "contentType": "image/webp",
            "byteSize": 50000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 2. Valid signature request succeeds for .webp receipt
    let (status, sig_resp) = send_json(
        &app,
        Method::POST,
        "/api/v1/attachments/upload-signature",
        &owner_token,
        ws_id,
        Some(json!({
            "entityType": "TRANSACTION",
            "entityId": tx_id,
            "fileExtension": "webp",
            "contentType": "image/webp",
            "byteSize": 450000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let public_id = sig_resp["data"]["publicId"].as_str().unwrap().to_string();
    assert_eq!(
        sig_resp["data"]["folder"],
        format!("workspaces/{ws_id}/receipts")
    );
    assert_eq!(sig_resp["data"]["deliveryType"], "authenticated");
    assert_eq!(sig_resp["data"]["signatureAlgorithm"], "sha256");

    // 3. AC #2: Cross-workspace public_id spoofing rejected EVEN IF signature matches secret!
    let spoofed_public_id = format!("workspaces/{other_ws_id}/receipts/{}", Uuid::now_v7());
    let mut spoof_params = BTreeMap::new();
    spoof_params.insert("public_id", spoofed_public_id.clone());
    spoof_params.insert("version", "1760000500".to_string());
    let spoof_sig = compute_cloudinary_sha256_signature(&spoof_params, &api_secret);

    let (status, spoof_resp) = send_json(
        &app,
        Method::POST,
        "/api/v1/attachments",
        &owner_token,
        ws_id,
        Some(json!({
            "entityType": "TRANSACTION",
            "entityId": tx_id,
            "publicId": spoofed_public_id,
            "cloudinaryVersion": "1760000500",
            "signature": spoof_sig,
            "fileFormat": "webp",
            "byteSize": 450000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(spoof_resp["status"], "INVALID_ATTACHMENT_SIGNATURE");

    // Tampered callback signature on valid public_id also rejected
    let (status, forged_resp) = send_json(
        &app,
        Method::POST,
        "/api/v1/attachments",
        &owner_token,
        ws_id,
        Some(json!({
            "entityType": "TRANSACTION",
            "entityId": tx_id,
            "publicId": public_id,
            "cloudinaryVersion": "1760000500",
            "signature": "a".repeat(64),
            "fileFormat": "webp",
            "byteSize": 450000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(forged_resp["status"], "INVALID_ATTACHMENT_SIGNATURE");

    // 4. Genuine callback signature persists metadata & returns 15-minute signed URL
    let mut valid_params = BTreeMap::new();
    valid_params.insert("public_id", public_id.clone());
    valid_params.insert("version", "1760000500".to_string());
    let valid_sig = compute_cloudinary_sha256_signature(&valid_params, &api_secret);

    let (status, created) = send_json(
        &app,
        Method::POST,
        "/api/v1/attachments",
        &owner_token,
        ws_id,
        Some(json!({
            "entityType": "TRANSACTION",
            "entityId": tx_id,
            "publicId": public_id,
            "cloudinaryVersion": "1760000500",
            "signature": valid_sig,
            "fileFormat": "webp",
            "byteSize": 450000,
            "originalFilename": "struk-kopi.webp"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let attachment_id = created["data"]["id"].as_str().unwrap().to_string();
    assert!(created["data"]["signedUrl"]
        .as_str()
        .unwrap()
        .contains("/test-cloud/image/authenticated/s--"));

    // 5. GET list returns hydrated signed URLs (VIEWER permitted to read)
    let (status, listed) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/attachments?entityType=TRANSACTION&entityId={tx_id}"),
        &viewer_token,
        ws_id,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["data"].as_array().unwrap().len(), 1);
    assert_eq!(listed["data"][0]["id"], attachment_id);

    // 6. USER_AVATAR ownership check: owner cannot modify viewer's avatar
    let (status, _) = send_json(
        &app,
        Method::POST,
        "/api/v1/attachments/upload-signature",
        &owner_token,
        ws_id,
        Some(json!({
            "entityType": "USER_AVATAR",
            "entityId": viewer_id,
            "fileExtension": "png",
            "byteSize": 80000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 7. DELETE destroys asset remotely on mock Cloudinary & removes DB metadata
    let (status, deleted) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/attachments/{attachment_id}"),
        &owner_token,
        ws_id,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["data"]["deleted"], true);
    assert_eq!(destroyed_log.lock().unwrap().as_slice(), &[public_id]);

    let (status, listed_after) = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/attachments?entityType=TRANSACTION&entityId={tx_id}"),
        &owner_token,
        ws_id,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(listed_after["data"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn live_postgres_fin_503_attachments_e2e() {
    let Ok(db_url) = std::env::var("TEST_DATABASE_URL") else {
        return;
    };

    let (mock_api_base, destroyed_log) = start_mock_cloudinary_server().await;
    let api_secret = SecretString::from("live-pg-cloudinary-secret-0123456".to_string());
    let cloudinary = CloudinaryClient::with_endpoints(
        "test-cloud",
        "key-pg",
        api_secret.clone(),
        mock_api_base,
        "https://res.cloudinary.com",
    )
    .unwrap();

    let cfg = AppConfig {
        app_name: "velo-test".to_string(),
        app_env: AppEnv::Development,
        http_host: "127.0.0.1".to_string(),
        http_port: 0,
        cors_allowed_origins: vec!["http://localhost:3000".to_string()],
        rate_limit_per_minute: NonZeroU32::new(600).unwrap(),
        jwt_access_secret: SecretString::from(
            "live-pg-jwt-secret-at-least-32-characters".to_string(),
        ),
        database: DatabaseConfig {
            url: SecretString::from(db_url.clone()),
            direct_url: Some(SecretString::from(db_url.clone())),
            max_connections: 4,
            acquire_timeout_secs: 5,
            auto_migrate: false,
        },
        redis: RedisConfig { url: None },
        mailer: MailerConfig {
            provider: MailerProvider::Console,
            from_address: "Velo <noreply@velo.test>".to_string(),
            smtp_host: None,
            smtp_port: 587,
            smtp_username: None,
            smtp_password: None,
            resend_api_key: None,
        },
        google_oauth: GoogleOAuthConfig { client_id: None },
    };

    run_migrations(&SecretString::from(db_url)).await.unwrap();
    let pool = connect_pool(&cfg.database).await.unwrap();
    let infra = AppInfra {
        db_pool: pool.clone(),
        tx_manager: TxManager::new(pool.clone()),
        cache: HybridCache::l1_only(),
        mailer: AppMailer::Console(ConsoleMailer::new(true)),
        google_verifier: GoogleHttpVerifier::new(None).unwrap(),
    };
    let app = build_app_router_with_storage(&cfg, infra, cloudinary);

    let email = format!("fin503+{}@velo.test", Uuid::now_v7());
    let reg_req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/auth/register")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "fullName": "FIN503 Tester",
                "email": email,
                "password": "Password123!"
            })
            .to_string(),
        ))
        .unwrap();
    let reg_resp = app.clone().oneshot(reg_req).await.unwrap();
    assert_eq!(reg_resp.status(), StatusCode::CREATED);
    let reg_body: Value =
        serde_json::from_slice(&to_bytes(reg_resp.into_body(), usize::MAX).await.unwrap()).unwrap();
    let token = reg_body["data"]["accessToken"]
        .as_str()
        .unwrap()
        .to_string();
    let user_id = Uuid::parse_str(reg_body["data"]["user"]["id"].as_str().unwrap()).unwrap();

    // Resolve default workspace ID
    let ws_req = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/workspaces/current")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let ws_resp = app.clone().oneshot(ws_req).await.unwrap();
    let ws_body: Value =
        serde_json::from_slice(&to_bytes(ws_resp.into_body(), usize::MAX).await.unwrap()).unwrap();
    let ws_id = Uuid::parse_str(ws_body["data"]["id"].as_str().unwrap()).unwrap();

    // Sign -> Confirm -> List -> Delete USER_AVATAR on live Postgres
    let (status, sig) = send_json(
        &app,
        Method::POST,
        "/api/v1/attachments/upload-signature",
        &token,
        ws_id,
        Some(json!({
            "entityType": "USER_AVATAR",
            "entityId": user_id,
            "fileExtension": "png",
            "contentType": "image/png",
            "byteSize": 64000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let public_id = sig["data"]["publicId"].as_str().unwrap().to_string();

    let mut params = BTreeMap::new();
    params.insert("public_id", public_id.clone());
    params.insert("version", "1760000999".to_string());
    let callback_sig = compute_cloudinary_sha256_signature(&params, &api_secret);

    let (status, confirmed) = send_json(
        &app,
        Method::POST,
        "/api/v1/attachments",
        &token,
        ws_id,
        Some(json!({
            "entityType": "USER_AVATAR",
            "entityId": user_id,
            "publicId": public_id,
            "cloudinaryVersion": "1760000999",
            "signature": callback_sig,
            "fileFormat": "png",
            "byteSize": 64000
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let att_id = confirmed["data"]["id"].as_str().unwrap().to_string();

    let (status, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/attachments/{att_id}"),
        &token,
        ws_id,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(destroyed_log.lock().unwrap().as_slice(), &[public_id]);
}
