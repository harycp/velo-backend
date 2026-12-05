//! Thin HTTP transport adapter for Custom Auth endpoints (Dual-Transport: HttpOnly Cookie for Web, JSON Bearer for Desktop/Android).
//! Zero SQL, zero Redis, zero business logic.

use axum::{
    extract::State,
    http::{
        header::{COOKIE, SET_COOKIE, USER_AGENT},
        HeaderMap, HeaderValue,
    },
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};

use crate::{
    domain::auth::{
        ForgotPasswordRequest, GoogleLoginRequest, LoginRequest, RefreshTokenRequest,
        RegisterRequest, ResetPasswordRequest, UserProfileResponse, VerifyEmailOtpRequest,
    },
    modules::auth::usecase::{AuthSessionOutcome, AuthStore, AuthUsecase, ClientMeta},
    pkg::{
        constants::{REFRESH_COOKIE_NAME, REFRESH_TOKEN_TTL_SECS},
        error::AppResult,
        mailer::Mailer,
        middleware::{
            auth_guard::{auth_guard_middleware, AuthGuardState, AuthUser},
            correlation_id::CorrelationId,
        },
        response::ApiResponse,
        security::google::GoogleTokenVerifier,
        validator::ValidatedJson,
    },
};

pub fn routes<R: AuthStore, M: Mailer, G: GoogleTokenVerifier>(
    usecase: AuthUsecase<R, M, G>,
    auth_guard: AuthGuardState,
) -> Router {
    let public_routes = Router::new()
        .route("/api/v1/auth/register", post(register::<R, M, G>))
        .route("/api/v1/auth/login", post(login::<R, M, G>))
        .route("/api/v1/auth/google", post(google_login::<R, M, G>))
        .route("/api/v1/auth/refresh", post(refresh_session::<R, M, G>))
        .route(
            "/api/v1/auth/forgot-password",
            post(forgot_password::<R, M, G>),
        )
        .route(
            "/api/v1/auth/reset-password",
            post(reset_password::<R, M, G>),
        );

    let protected_routes = Router::new()
        .route("/api/v1/auth/logout", post(logout::<R, M, G>))
        .route("/api/v1/auth/me", get(get_me::<R, M, G>))
        .route(
            "/api/v1/auth/verify-email/send",
            post(send_email_verification_otp::<R, M, G>),
        )
        .route(
            "/api/v1/auth/verify-email/confirm",
            post(confirm_email_verification::<R, M, G>),
        )
        .route_layer(middleware::from_fn_with_state(
            auth_guard,
            auth_guard_middleware,
        ));

    public_routes.merge(protected_routes).with_state(usecase)
}

fn extract_client_meta(headers: &HeaderMap) -> ClientMeta {
    let user_agent = headers
        .get(USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(250).collect());
    ClientMeta {
        user_agent,
        ip_address: None,
    }
}

fn extract_refresh_cookie(headers: &HeaderMap) -> Option<String> {
    let cookie_header = headers.get(COOKIE)?.to_str().ok()?;
    for pair in cookie_header.split(';') {
        let mut parts = pair.trim().splitn(2, '=');
        let key = parts.next()?.trim();
        let val = parts.next()?.trim();
        if key == REFRESH_COOKIE_NAME && !val.is_empty() {
            return Some(val.to_string());
        }
    }
    None
}

fn build_refresh_cookie(token: &str, secure: bool) -> Option<HeaderValue> {
    let secure_attr = if secure { "; Secure" } else { "" };
    let cookie = format!(
        "{REFRESH_COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path=/api/v1/auth; Max-Age={REFRESH_TOKEN_TTL_SECS}{secure_attr}"
    );
    HeaderValue::from_str(&cookie).ok()
}

fn build_clear_cookie(secure: bool) -> Option<HeaderValue> {
    let secure_attr = if secure { "; Secure" } else { "" };
    let cookie = format!(
        "{REFRESH_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/api/v1/auth; Max-Age=0{secure_attr}"
    );
    HeaderValue::from_str(&cookie).ok()
}

fn attach_session_cookie(
    mut resp: Response,
    outcome: &AuthSessionOutcome,
    secure: bool,
) -> Response {
    if let Some(ref raw_token) = outcome.cookie_refresh_token {
        if let Some(val) = build_refresh_cookie(raw_token, secure) {
            resp.headers_mut().append(SET_COOKIE, val);
        }
    }
    resp
}

fn ok_session_response(
    outcome: AuthSessionOutcome,
    message: &'static str,
    corr_id: &CorrelationId,
    secure_cookies: bool,
) -> Response {
    let resp = ApiResponse::ok(outcome.response.clone(), message, corr_id.as_str()).into_response();
    attach_session_cookie(resp, &outcome, secure_cookies)
}

async fn register<R: AuthStore, M: Mailer, G: GoogleTokenVerifier>(
    corr_id: CorrelationId,
    headers: HeaderMap,
    State(usecase): State<AuthUsecase<R, M, G>>,
    ValidatedJson(req): ValidatedJson<RegisterRequest>,
) -> AppResult<Response> {
    let outcome = usecase.register(req, extract_client_meta(&headers)).await?;
    let resp = ApiResponse::created(
        outcome.response.clone(),
        "Registrasi berhasil dan workspace pribadi telah disiapkan",
        corr_id.as_str(),
    )
    .into_response();
    Ok(attach_session_cookie(
        resp,
        &outcome,
        usecase.secure_cookies(),
    ))
}

async fn login<R: AuthStore, M: Mailer, G: GoogleTokenVerifier>(
    corr_id: CorrelationId,
    headers: HeaderMap,
    State(usecase): State<AuthUsecase<R, M, G>>,
    ValidatedJson(req): ValidatedJson<LoginRequest>,
) -> AppResult<Response> {
    let outcome = usecase.login(req, extract_client_meta(&headers)).await?;
    Ok(ok_session_response(
        outcome,
        "Login berhasil",
        &corr_id,
        usecase.secure_cookies(),
    ))
}

async fn google_login<R: AuthStore, M: Mailer, G: GoogleTokenVerifier>(
    corr_id: CorrelationId,
    headers: HeaderMap,
    State(usecase): State<AuthUsecase<R, M, G>>,
    ValidatedJson(req): ValidatedJson<GoogleLoginRequest>,
) -> AppResult<Response> {
    let outcome = usecase
        .login_with_google(req, extract_client_meta(&headers))
        .await?;
    Ok(ok_session_response(
        outcome,
        "Login Google berhasil",
        &corr_id,
        usecase.secure_cookies(),
    ))
}

async fn refresh_session<R: AuthStore, M: Mailer, G: GoogleTokenVerifier>(
    corr_id: CorrelationId,
    headers: HeaderMap,
    State(usecase): State<AuthUsecase<R, M, G>>,
    ValidatedJson(req): ValidatedJson<RefreshTokenRequest>,
) -> AppResult<Response> {
    let raw_token = if req.client_platform.uses_http_only_cookie() {
        extract_refresh_cookie(&headers)
    } else {
        req.refresh_token
    };

    let outcome = usecase
        .refresh_session(
            raw_token,
            req.client_platform,
            extract_client_meta(&headers),
        )
        .await?;
    Ok(ok_session_response(
        outcome,
        "Sesi berhasil diperbarui",
        &corr_id,
        usecase.secure_cookies(),
    ))
}

async fn logout<R: AuthStore, M: Mailer, G: GoogleTokenVerifier>(
    corr_id: CorrelationId,
    AuthUser(auth_user): AuthUser,
    State(usecase): State<AuthUsecase<R, M, G>>,
) -> AppResult<Response> {
    usecase.logout(&auth_user).await?;
    let mut resp = ApiResponse::ok(
        serde_json::json!({ "loggedOut": true }),
        "Logout berhasil",
        corr_id.as_str(),
    )
    .into_response();
    if let Some(clear_val) = build_clear_cookie(usecase.secure_cookies()) {
        resp.headers_mut().append(SET_COOKIE, clear_val);
    }
    Ok(resp)
}

async fn get_me<R: AuthStore, M: Mailer, G: GoogleTokenVerifier>(
    corr_id: CorrelationId,
    AuthUser(auth_user): AuthUser,
    State(usecase): State<AuthUsecase<R, M, G>>,
) -> AppResult<ApiResponse<UserProfileResponse>> {
    let profile = usecase.get_me(&auth_user).await?;
    Ok(ApiResponse::ok(
        profile,
        "Profil pengguna berhasil diambil",
        corr_id.as_str(),
    ))
}

async fn send_email_verification_otp<R: AuthStore, M: Mailer, G: GoogleTokenVerifier>(
    corr_id: CorrelationId,
    AuthUser(auth_user): AuthUser,
    State(usecase): State<AuthUsecase<R, M, G>>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.send_email_verification_otp(&auth_user).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "sent": true }),
        "Kode verifikasi email telah dikirim",
        corr_id.as_str(),
    ))
}

async fn confirm_email_verification<R: AuthStore, M: Mailer, G: GoogleTokenVerifier>(
    corr_id: CorrelationId,
    AuthUser(auth_user): AuthUser,
    State(usecase): State<AuthUsecase<R, M, G>>,
    ValidatedJson(req): ValidatedJson<VerifyEmailOtpRequest>,
) -> AppResult<ApiResponse<UserProfileResponse>> {
    let profile = usecase.confirm_email_verification(&auth_user, req).await?;
    Ok(ApiResponse::ok(
        profile,
        "Email Anda berhasil diverifikasi",
        corr_id.as_str(),
    ))
}

async fn forgot_password<R: AuthStore, M: Mailer, G: GoogleTokenVerifier>(
    corr_id: CorrelationId,
    State(usecase): State<AuthUsecase<R, M, G>>,
    ValidatedJson(req): ValidatedJson<ForgotPasswordRequest>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.forgot_password(req).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "accepted": true }),
        "Jika email terdaftar, kode reset password telah dikirim",
        corr_id.as_str(),
    ))
}

async fn reset_password<R: AuthStore, M: Mailer, G: GoogleTokenVerifier>(
    corr_id: CorrelationId,
    State(usecase): State<AuthUsecase<R, M, G>>,
    ValidatedJson(req): ValidatedJson<ResetPasswordRequest>,
) -> AppResult<ApiResponse<serde_json::Value>> {
    usecase.reset_password(req).await?;
    Ok(ApiResponse::ok(
        serde_json::json!({ "reset": true }),
        "Password berhasil diperbarui dan seluruh sesi sebelumnya telah dicabut",
        corr_id.as_str(),
    ))
}
