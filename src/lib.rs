#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::float_arithmetic
)]

pub mod config;
pub mod domain;
pub mod modules;
pub mod pkg;

use std::sync::Arc;

use axum::{
    extract::DefaultBodyLimit,
    http::{HeaderValue, Method},
    middleware,
    response::IntoResponse,
    Router,
};
use sqlx::PgPool;
use tower_http::{catch_panic::CatchPanicLayer, cors::CorsLayer};

use crate::{
    config::AppConfig,
    modules::{
        account::{
            handler::http::routes as account_routes, repository::PostgresAccountRepository,
            usecase::AccountUsecase,
        },
        analytics::{
            handler::http::routes as analytics_routes, repository::PostgresAnalyticsRepository,
            usecase::AnalyticsUsecase,
        },
        attachment::{
            handler::http::routes as attachment_routes, repository::PostgresAttachmentRepository,
            usecase::AttachmentUsecase,
        },
        auth::{
            handler::http::routes as auth_routes, repository::PostgresAuthRepository,
            usecase::AuthUsecase,
        },
        bill::{
            handler::http::routes as bill_routes, repository::PostgresBillRepository,
            usecase::BillUsecase,
        },
        budget::{
            handler::http::routes as budget_routes, repository::PostgresBudgetRepository,
            usecase::BudgetUsecase,
        },
        category::{
            handler::http::routes as category_routes, repository::PostgresCategoryRepository,
            usecase::CategoryUsecase,
        },
        diagnostic::{
            handler::http::routes as diagnostic_routes, repository::PostgresDiagnosticRepository,
            usecase::DiagnosticUsecase,
        },
        goal::{
            handler::http::routes as goal_routes, repository::PostgresGoalRepository,
            usecase::GoalUsecase,
        },
        investment::{
            handler::http::routes as investment_routes, repository::PostgresInvestmentRepository,
            usecase::InvestmentUsecase,
        },
        net_worth::{
            handler::http::routes as net_worth_routes, repository::PostgresNetWorthRepository,
            usecase::NetWorthUsecase,
        },
        statement_import::{
            handler::http::routes as statement_import_routes, ports::HybridCacheLockProvider,
            repository::PostgresStatementImportRepository, usecase::StatementImportUsecase,
        },
        system::{
            handler::http::{fallback_not_found, routes as system_routes},
            repository::SystemRepository,
            usecase::SystemUsecase,
        },
        transaction::{
            handler::http::routes as transaction_routes, repository::PostgresTransactionRepository,
            usecase::TransactionUsecase,
        },
        workspace::{
            handler::http::routes as workspace_routes, repository::PostgresWorkspaceRepository,
            usecase::WorkspaceUsecase,
        },
    },
    pkg::{
        cache::{HybridCache, UpstashRedis},
        constants::{
            HEADER_CORRELATION_ID, HEADER_IDEMPOTENCY_KEY, HEADER_WORKSPACE_ID, MAX_JSON_BODY_BYTES,
        },
        database::{
            postgres::{connect_pool, connect_pool_lazy, run_migrations},
            TxManager,
        },
        error::{AppError, AppResult},
        mailer::{console::ConsoleMailer, AppMailer},
        middleware::{
            auth_guard::AuthGuardState,
            correlation_id::correlation_id_middleware,
            rate_limiter::{rate_limit_middleware, IpRateLimiter},
            workspace_guard::WorkspaceGuardState,
        },
        parser::StatementParserRegistry,
        security::google::GoogleHttpVerifier,
        storage::CloudinaryClient,
    },
};

/// Shared infrastructure container wired once at process startup and passed to feature modules.
#[derive(Clone)]
pub struct AppInfra {
    pub db_pool: PgPool,
    pub tx_manager: TxManager,
    pub cache: HybridCache,
    pub mailer: AppMailer,
    pub google_verifier: GoogleHttpVerifier,
}

impl AppInfra {
    /// Connects eagerly to PostgreSQL (and Upstash Redis if configured) and optionally applies migrations.
    pub async fn connect(cfg: &AppConfig) -> AppResult<Self> {
        if cfg.database.auto_migrate {
            let migration_url = cfg
                .database
                .direct_url
                .as_ref()
                .unwrap_or(&cfg.database.url);
            run_migrations(migration_url).await?;
        }

        let db_pool = connect_pool(&cfg.database).await?;
        let tx_manager = TxManager::new(db_pool.clone());

        let l2 = match &cfg.redis.url {
            Some(url) => UpstashRedis::connect(url).await?,
            None => UpstashRedis::disabled(),
        };
        let cache = HybridCache::new(l2);
        let mailer = AppMailer::from_config(&cfg.mailer, cfg.app_env)?;
        let google_verifier = GoogleHttpVerifier::new(cfg.google_oauth.client_id.clone())?;

        Ok(Self {
            db_pool,
            tx_manager,
            cache,
            mailer,
            google_verifier,
        })
    }

    /// Builds lazy infrastructure handles without opening sockets (ideal for pure HTTP router tests).
    pub fn lazy_for_tests(cfg: &AppConfig) -> AppResult<Self> {
        let db_pool = connect_pool_lazy(&cfg.database)?;
        let tx_manager = TxManager::new(db_pool.clone());
        let google_verifier = GoogleHttpVerifier::new(cfg.google_oauth.client_id.clone())?;
        Ok(Self {
            db_pool,
            tx_manager,
            cache: HybridCache::l1_only(),
            mailer: AppMailer::Console(ConsoleMailer::new(true)),
            google_verifier,
        })
    }
}

/// Constructs the complete Axum HTTP router using explicit shared infrastructure handles.
pub fn build_app_router_with_infra(cfg: &AppConfig, infra: AppInfra) -> Router {
    build_app_router_with_storage(cfg, infra, CloudinaryClient::from_env_or_disabled())
}

/// Constructs the complete Axum HTTP router with an explicit Cloudinary storage client.
pub fn build_app_router_with_storage(
    cfg: &AppConfig,
    infra: AppInfra,
    cloudinary: CloudinaryClient,
) -> Router {
    let system_repo = SystemRepository::new(infra.db_pool.clone(), infra.cache.clone());
    let system_usecase =
        SystemUsecase::new(cfg.app_name.clone(), cfg.app_env.as_str(), system_repo);

    let auth_repo = PostgresAuthRepository::new(infra.db_pool.clone(), infra.tx_manager.clone());
    let auth_usecase = AuthUsecase::new(
        auth_repo,
        infra.cache.clone(),
        infra.mailer,
        infra.google_verifier,
        cfg.jwt_access_secret.clone(),
        cfg.app_env.is_production(),
    );
    let auth_guard = AuthGuardState {
        jwt_access_secret: cfg.jwt_access_secret.clone(),
        cache: infra.cache.clone(),
    };

    let workspace_repo =
        PostgresWorkspaceRepository::new(infra.db_pool.clone(), infra.tx_manager.clone());
    let workspace_usecase = WorkspaceUsecase::new(workspace_repo.clone(), infra.cache.clone());
    let workspace_guard = WorkspaceGuardState {
        resolver: workspace_repo,
        cache: infra.cache.clone(),
    };

    let account_repo = PostgresAccountRepository::new(infra.db_pool.clone());
    let account_usecase = AccountUsecase::new(account_repo);

    let category_repo = PostgresCategoryRepository::new(infra.db_pool.clone());
    let category_usecase = CategoryUsecase::new(category_repo);

    let transaction_repo =
        PostgresTransactionRepository::new(infra.db_pool.clone(), infra.tx_manager.clone());
    let transaction_usecase = TransactionUsecase::new(transaction_repo);

    let import_repo =
        PostgresStatementImportRepository::new(infra.db_pool.clone(), infra.tx_manager.clone());
    let import_locks = HybridCacheLockProvider::new(infra.cache.clone());
    let import_usecase = StatementImportUsecase::new(
        import_repo,
        import_locks,
        Arc::new(StatementParserRegistry::with_default_parsers()),
    );

    let budget_repo =
        PostgresBudgetRepository::new(infra.db_pool.clone(), infra.tx_manager.clone());
    let budget_usecase = BudgetUsecase::new(budget_repo);

    let goal_repo = PostgresGoalRepository::new(infra.db_pool.clone(), infra.tx_manager.clone());
    let goal_usecase = GoalUsecase::new(goal_repo);

    let bill_repo = PostgresBillRepository::new(infra.db_pool.clone());
    let bill_usecase = BillUsecase::new(bill_repo);

    let investment_repo =
        PostgresInvestmentRepository::new(infra.db_pool.clone(), infra.tx_manager.clone());
    let investment_usecase = InvestmentUsecase::new(investment_repo, infra.cache.clone());

    let net_worth_repo =
        PostgresNetWorthRepository::new(infra.db_pool.clone(), infra.tx_manager.clone());
    let net_worth_usecase = NetWorthUsecase::new(net_worth_repo, infra.cache);

    let analytics_repo =
        PostgresAnalyticsRepository::new(infra.db_pool.clone(), infra.tx_manager.clone());
    let analytics_usecase = AnalyticsUsecase::new(
        analytics_repo,
        bill_usecase.clone(),
        goal_usecase.clone(),
        investment_usecase.clone(),
        net_worth_usecase.clone(),
    );

    let diagnostic_repo = PostgresDiagnosticRepository::new(infra.db_pool.clone());
    let diagnostic_usecase = DiagnosticUsecase::new(
        diagnostic_repo,
        budget_usecase.clone(),
        bill_usecase.clone(),
        goal_usecase.clone(),
    );

    let attachment_repo = PostgresAttachmentRepository::new(infra.db_pool);
    let attachment_usecase = AttachmentUsecase::new(attachment_repo, cloudinary);

    let rate_limiter = IpRateLimiter::per_minute(cfg.rate_limit_per_minute);

    let allowed_origins = cfg
        .cors_allowed_origins
        .iter()
        .filter_map(|origin| HeaderValue::from_str(origin).ok())
        .collect::<Vec<_>>();

    let cors_layer = CorsLayer::new()
        .allow_origin(allowed_origins)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            axum::http::header::AUTHORIZATION,
            axum::http::header::CONTENT_TYPE,
            axum::http::header::ACCEPT,
            axum::http::HeaderName::from_static(HEADER_CORRELATION_ID),
            axum::http::HeaderName::from_static(HEADER_WORKSPACE_ID),
            axum::http::HeaderName::from_static(HEADER_IDEMPOTENCY_KEY),
        ])
        .expose_headers([axum::http::HeaderName::from_static(HEADER_CORRELATION_ID)])
        .allow_credentials(true);

    let panic_layer = CatchPanicLayer::custom(|_| {
        AppError::internal("Caught unexpected panic inside HTTP worker").into_response()
    });

    Router::new()
        .merge(system_routes(system_usecase))
        .merge(auth_routes(auth_usecase, auth_guard.clone()))
        .merge(workspace_routes(
            workspace_usecase,
            auth_guard.clone(),
            workspace_guard.clone(),
        ))
        .merge(account_routes(
            account_usecase,
            auth_guard.clone(),
            workspace_guard.clone(),
        ))
        .merge(category_routes(
            category_usecase,
            auth_guard.clone(),
            workspace_guard.clone(),
        ))
        .merge(transaction_routes(
            transaction_usecase,
            auth_guard.clone(),
            workspace_guard.clone(),
        ))
        .merge(statement_import_routes(
            import_usecase,
            auth_guard.clone(),
            workspace_guard.clone(),
        ))
        .merge(budget_routes(
            budget_usecase,
            auth_guard.clone(),
            workspace_guard.clone(),
        ))
        .merge(goal_routes(
            goal_usecase,
            auth_guard.clone(),
            workspace_guard.clone(),
        ))
        .merge(bill_routes(
            bill_usecase,
            auth_guard.clone(),
            workspace_guard.clone(),
        ))
        .merge(investment_routes(
            investment_usecase,
            auth_guard.clone(),
            workspace_guard.clone(),
        ))
        .merge(net_worth_routes(
            net_worth_usecase,
            auth_guard.clone(),
            workspace_guard.clone(),
        ))
        .merge(analytics_routes(
            analytics_usecase,
            auth_guard.clone(),
            workspace_guard.clone(),
        ))
        .merge(diagnostic_routes(
            diagnostic_usecase,
            auth_guard.clone(),
            workspace_guard.clone(),
        ))
        .merge(attachment_routes(
            attachment_usecase,
            auth_guard,
            workspace_guard,
        ))
        .fallback(fallback_not_found)
        .layer(DefaultBodyLimit::max(MAX_JSON_BODY_BYTES))
        .layer(middleware::from_fn_with_state(
            rate_limiter,
            rate_limit_middleware,
        ))
        .layer(cors_layer)
        .layer(panic_layer)
        .layer(middleware::from_fn(correlation_id_middleware))
}

/// Convenience builder for unit/router tests that do not require live external sockets.
pub fn build_app_router(cfg: &AppConfig) -> AppResult<Router> {
    let infra = AppInfra::lazy_for_tests(cfg)?;
    Ok(build_app_router_with_infra(cfg, infra))
}
