//! Comprehensive verification suite for FIN-501 Executive Dashboard, Safe-to-Spend & 8 Financial Ratios:
//! - All 8 Financial Ratios (`RAT_01`..`RAT_08`) safely return `NO_DATA` on zero denominators (zero panics)
//! - Exact `0–100` composite health score (`Good = 1.0`, `Warning = 0.5`, `Poor = 0.0`)
//! - Safe-to-Spend & Daily Safe Allowance (`Liquid Cash - Virtual Envelopes - Unpaid Bills - Remaining Needs Budget`)
//! - Parallel `tokio::try_join!` execution returning deterministic 5 KPIs, 12m charts, and auto-insights
//! - Live PostgreSQL FIN-501 E2E (gated by `TEST_DATABASE_URL`)

use std::{
    collections::HashMap,
    num::NonZeroU32,
    sync::{Arc, Mutex},
};

use axum::{
    body::{to_bytes, Body},
    http::{
        header::{AUTHORIZATION, CONTENT_TYPE},
        Method, Request, StatusCode,
    },
};
use rust_decimal::Decimal;
use secrecy::SecretString;
use serde_json::{json, Value};
use time::{Date, Month, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;
use velo_backend::{
    build_app_router_with_infra,
    config::{
        AppConfig, AppEnv, DatabaseConfig, GoogleOAuthConfig, MailerConfig, MailerProvider,
        RedisConfig,
    },
    domain::{
        account::{Account, AccountType},
        analytics::{
            compute_safe_to_spend, evaluate_financial_ratios, AnalyticsPeriodQuery,
            FinancialRatiosInput, RatioGrade,
        },
        bill::{BillFrequency, RecurringBill},
        budget::MonthlyBudget,
        category::{BudgetGroup, Category, CategoryKind},
        common::{WorkspaceAuthCtx, WorkspaceRole},
        goal::{SavingsGoal, SavingsGoalStatus},
        investment::{
            AssetClass, InvestmentAsset, InvestmentTransaction, MarketTickerQuote, PricingMode,
        },
        net_worth::{Liability, LiabilityType, ManualAsset, NetWorthSnapshot},
        workspace::WorkspaceSettings,
    },
    modules::{
        analytics::{
            handler::http::routes as analytics_routes,
            ports::{AnalyticsStore, MonthlyCashflowRow},
            usecase::AnalyticsUsecase,
        },
        bill::{
            ports::{BillExpenseSample, BillStore, NewBillRecord, UpdateBillPatch},
            usecase::BillUsecase,
        },
        budget::ports::CategoryNetSpendRow,
        goal::{
            ports::{GoalAllocationRecord, GoalStore, NewGoalRecord, UpdateGoalPatch},
            usecase::GoalUsecase,
        },
        investment::{
            ports::{
                InvestmentStore, NewInvestmentAssetRecord, RecordTradeCommand,
                UpdateInvestmentAssetPatch,
            },
            usecase::InvestmentUsecase,
        },
        net_worth::{
            ports::{
                NetWorthStore, NewLiabilityRecord, NewManualAssetRecord, UpdateLiabilityPatch,
                UpdateManualAssetPatch, UpsertNetWorthSnapshotRecord,
            },
            usecase::NetWorthUsecase,
        },
    },
    pkg::{
        cache::HybridCache,
        constants::HEADER_WORKSPACE_ID,
        database::{
            postgres::{connect_pool, run_migrations},
            TxManager,
        },
        error::{AppError, AppResult},
        mailer::{console::ConsoleMailer, AppMailer},
        middleware::{
            auth_guard::AuthGuardState,
            workspace_guard::{
                ResolvedWorkspaceMembership, WorkspaceGuardState, WorkspaceMembershipResolver,
            },
        },
        security::{google::GoogleHttpVerifier, jwt::issue_access_token},
    },
    AppInfra,
};

#[derive(Default)]
struct MockExecState {
    memberships: HashMap<(Uuid, Uuid), ResolvedWorkspaceMembership>,
    categories: Vec<Category>,
    budgets: Vec<MonthlyBudget>,
    cat_spends: Vec<CategoryNetSpendRow>,
    cashflows: Vec<MonthlyCashflowRow>,
    accounts: Vec<Account>,
    bills: Vec<RecurringBill>,
    goals: Vec<SavingsGoal>,
    allocations: Vec<GoalAllocationRecord>,
    investments: Vec<InvestmentAsset>,
    liabilities: Vec<Liability>,
    snapshots: Vec<NetWorthSnapshot>,
}

#[derive(Clone, Default)]
struct MockExecStore {
    inner: Arc<Mutex<MockExecState>>,
}

impl WorkspaceMembershipResolver for MockExecStore {
    async fn resolve_membership(
        &self,
        user_id: Uuid,
        workspace_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .memberships
            .get(&(user_id, workspace_id))
            .cloned())
    }

    async fn resolve_default_membership(
        &self,
        user_id: Uuid,
    ) -> AppResult<Option<ResolvedWorkspaceMembership>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .memberships
            .iter()
            .find(|((uid, _), _)| *uid == user_id)
            .map(|(_, m)| m.clone()))
    }
}

impl AnalyticsStore for MockExecStore {
    async fn get_workspace_settings(&self, workspace_id: Uuid) -> AppResult<WorkspaceSettings> {
        Ok(WorkspaceSettings::defaults_for(workspace_id))
    }

    async fn list_workspace_categories(&self, _workspace_id: Uuid) -> AppResult<Vec<Category>> {
        Ok(self.inner.lock().expect("lock").categories.clone())
    }

    async fn list_monthly_budgets(
        &self,
        _workspace_id: Uuid,
        period_month: &str,
    ) -> AppResult<Vec<MonthlyBudget>> {
        Ok(self
            .inner
            .lock()
            .expect("lock")
            .budgets
            .iter()
            .filter(|b| b.period_month == period_month)
            .cloned()
            .collect())
    }

    async fn sum_net_expense_by_category(
        &self,
        _workspace_id: Uuid,
        _date_from: Date,
        _date_to: Date,
    ) -> AppResult<Vec<CategoryNetSpendRow>> {
        Ok(self.inner.lock().expect("lock").cat_spends.clone())
    }

    async fn list_monthly_cashflows(
        &self,
        _workspace_id: Uuid,
        _date_from: Date,
        _date_to: Date,
    ) -> AppResult<Vec<MonthlyCashflowRow>> {
        Ok(self.inner.lock().expect("lock").cashflows.clone())
    }
}

impl BillStore for MockExecStore {
    async fn create_bill(&self, _record: NewBillRecord) -> AppResult<RecurringBill> {
        Err(AppError::internal("unused"))
    }
    async fn list_bills(
        &self,
        _workspace_id: Uuid,
        _include_inactive: bool,
    ) -> AppResult<Vec<RecurringBill>> {
        Ok(self.inner.lock().expect("lock").bills.clone())
    }
    async fn find_bill_by_id(
        &self,
        _workspace_id: Uuid,
        _bill_id: Uuid,
    ) -> AppResult<Option<RecurringBill>> {
        Ok(None)
    }
    async fn update_bill(
        &self,
        _workspace_id: Uuid,
        _bill_id: Uuid,
        _patch: UpdateBillPatch,
    ) -> AppResult<RecurringBill> {
        Err(AppError::internal("unused"))
    }
    async fn deactivate_bill(&self, _workspace_id: Uuid, _bill_id: Uuid) -> AppResult<bool> {
        Ok(false)
    }
    async fn list_completed_expenses_in_range(
        &self,
        _workspace_id: Uuid,
        _date_from: Date,
        _date_to: Date,
    ) -> AppResult<Vec<BillExpenseSample>> {
        Ok(Vec::new())
    }
    async fn verify_expense_category_exists(
        &self,
        _workspace_id: Uuid,
        _category_id: Uuid,
    ) -> AppResult<bool> {
        Ok(true)
    }
    async fn verify_account_exists(
        &self,
        _workspace_id: Uuid,
        _account_id: Uuid,
    ) -> AppResult<bool> {
        Ok(true)
    }
}

impl GoalStore for MockExecStore {
    async fn create_goal(&self, _record: NewGoalRecord) -> AppResult<SavingsGoal> {
        Err(AppError::internal("unused"))
    }
    async fn list_goals(
        &self,
        _workspace_id: Uuid,
        _include_archived: bool,
    ) -> AppResult<Vec<SavingsGoal>> {
        Ok(self.inner.lock().expect("lock").goals.clone())
    }
    async fn find_goal_by_id(
        &self,
        _workspace_id: Uuid,
        _goal_id: Uuid,
    ) -> AppResult<Option<SavingsGoal>> {
        Ok(None)
    }
    async fn has_other_active_emergency_fund(
        &self,
        _workspace_id: Uuid,
        _exclude_goal_id: Option<Uuid>,
    ) -> AppResult<bool> {
        Ok(false)
    }
    async fn update_goal(
        &self,
        _workspace_id: Uuid,
        _goal_id: Uuid,
        _patch: UpdateGoalPatch,
    ) -> AppResult<SavingsGoal> {
        Err(AppError::internal("unused"))
    }
    async fn archive_goal_and_release_allocations(
        &self,
        _workspace_id: Uuid,
        _goal_id: Uuid,
    ) -> AppResult<()> {
        Ok(())
    }
    async fn list_allocations_by_workspace(
        &self,
        _workspace_id: Uuid,
    ) -> AppResult<Vec<GoalAllocationRecord>> {
        Ok(self.inner.lock().expect("lock").allocations.clone())
    }
    async fn list_allocations_for_goal(
        &self,
        _workspace_id: Uuid,
        _goal_id: Uuid,
    ) -> AppResult<Vec<GoalAllocationRecord>> {
        Ok(Vec::new())
    }
    async fn list_workspace_accounts(&self, _workspace_id: Uuid) -> AppResult<Vec<Account>> {
        Ok(self.inner.lock().expect("lock").accounts.clone())
    }
    async fn upsert_allocation_atomic(
        &self,
        _workspace_id: Uuid,
        _goal_id: Uuid,
        _account_id: Uuid,
        _allocated_amount: Decimal,
        _notes: Option<String>,
    ) -> AppResult<()> {
        Ok(())
    }
}

impl InvestmentStore for MockExecStore {
    async fn create_asset(&self, _record: NewInvestmentAssetRecord) -> AppResult<InvestmentAsset> {
        Err(AppError::internal("unused"))
    }
    async fn list_assets(
        &self,
        _workspace_id: Uuid,
        _include_archived: bool,
    ) -> AppResult<Vec<InvestmentAsset>> {
        Ok(self.inner.lock().expect("lock").investments.clone())
    }
    async fn find_asset_by_id(
        &self,
        _workspace_id: Uuid,
        _asset_id: Uuid,
    ) -> AppResult<Option<InvestmentAsset>> {
        Ok(None)
    }
    async fn update_asset(
        &self,
        _workspace_id: Uuid,
        _asset_id: Uuid,
        _patch: UpdateInvestmentAssetPatch,
    ) -> AppResult<InvestmentAsset> {
        Err(AppError::internal("unused"))
    }
    async fn archive_asset(&self, _workspace_id: Uuid, _asset_id: Uuid) -> AppResult<bool> {
        Ok(false)
    }
    async fn list_asset_transactions(
        &self,
        _workspace_id: Uuid,
        _asset_id: Uuid,
    ) -> AppResult<Vec<InvestmentTransaction>> {
        Ok(Vec::new())
    }
    async fn record_trade_atomic(
        &self,
        _cmd: RecordTradeCommand,
    ) -> AppResult<(InvestmentTransaction, InvestmentAsset)> {
        Err(AppError::internal("unused"))
    }
    async fn list_ticker_quotes(&self, _symbols: &[String]) -> AppResult<Vec<MarketTickerQuote>> {
        Ok(Vec::new())
    }
}

impl NetWorthStore for MockExecStore {
    async fn create_manual_asset(&self, _record: NewManualAssetRecord) -> AppResult<ManualAsset> {
        Err(AppError::internal("unused"))
    }
    async fn list_manual_assets(
        &self,
        _workspace_id: Uuid,
        _include_archived: bool,
    ) -> AppResult<Vec<ManualAsset>> {
        Ok(Vec::new())
    }
    async fn find_manual_asset_by_id(
        &self,
        _workspace_id: Uuid,
        _asset_id: Uuid,
    ) -> AppResult<Option<ManualAsset>> {
        Ok(None)
    }
    async fn update_manual_asset(
        &self,
        _workspace_id: Uuid,
        _asset_id: Uuid,
        _patch: UpdateManualAssetPatch,
    ) -> AppResult<ManualAsset> {
        Err(AppError::internal("unused"))
    }
    async fn archive_manual_asset(&self, _workspace_id: Uuid, _asset_id: Uuid) -> AppResult<bool> {
        Ok(false)
    }
    async fn create_liability(&self, _record: NewLiabilityRecord) -> AppResult<Liability> {
        Err(AppError::internal("unused"))
    }
    async fn list_liabilities(
        &self,
        _workspace_id: Uuid,
        _include_archived: bool,
    ) -> AppResult<Vec<Liability>> {
        Ok(self.inner.lock().expect("lock").liabilities.clone())
    }
    async fn find_liability_by_id(
        &self,
        _workspace_id: Uuid,
        _liability_id: Uuid,
    ) -> AppResult<Option<Liability>> {
        Ok(None)
    }
    async fn update_liability(
        &self,
        _workspace_id: Uuid,
        _liability_id: Uuid,
        _patch: UpdateLiabilityPatch,
    ) -> AppResult<Liability> {
        Err(AppError::internal("unused"))
    }
    async fn archive_liability(&self, _workspace_id: Uuid, _liability_id: Uuid) -> AppResult<bool> {
        Ok(false)
    }
    async fn list_workspace_accounts(&self, _workspace_id: Uuid) -> AppResult<Vec<Account>> {
        Ok(self.inner.lock().expect("lock").accounts.clone())
    }
    async fn list_active_investments(
        &self,
        _workspace_id: Uuid,
    ) -> AppResult<Vec<InvestmentAsset>> {
        Ok(self.inner.lock().expect("lock").investments.clone())
    }
    async fn list_ticker_quotes(&self, _symbols: &[String]) -> AppResult<Vec<MarketTickerQuote>> {
        Ok(Vec::new())
    }
    async fn list_recent_snapshots(
        &self,
        _workspace_id: Uuid,
        _limit: u32,
    ) -> AppResult<Vec<NetWorthSnapshot>> {
        Ok(self.inner.lock().expect("lock").snapshots.clone())
    }
    async fn upsert_snapshot(
        &self,
        _record: UpsertNetWorthSnapshotRecord,
    ) -> AppResult<NetWorthSnapshot> {
        Err(AppError::internal("unused"))
    }
    async fn list_active_workspace_ids(&self) -> AppResult<Vec<Uuid>> {
        Ok(Vec::new())
    }
}

async fn json_body(resp: axum::response::Response) -> Value {
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn eight_financial_ratios_zero_denominator_safety_and_composite_scoring() {
    let ws_id = Uuid::now_v7();
    let settings = WorkspaceSettings::defaults_for(ws_id);

    // 1. AC #1: Empty brand-new workspace -> ALL 8 ratios return NO_DATA with zero panics!
    let empty = evaluate_financial_ratios(&FinancialRatiosInput {
        period_month: "2026-10".to_string(),
        settings: settings.clone(),
        monthly_income: Decimal::ZERO,
        monthly_net_expense: Decimal::ZERO,
        rolling_avg_monthly_expense: Decimal::ZERO,
        emergency_fund_allocated: Decimal::ZERO,
        needs_spend: Decimal::ZERO,
        wants_spend: Decimal::ZERO,
        debt_service_spend: Decimal::ZERO,
        monthly_debt_installments: Decimal::ZERO,
        total_assets: Decimal::ZERO,
        total_liabilities: Decimal::ZERO,
        current_net_worth: Decimal::ZERO,
        previous_net_worth: None,
        investment_cost_basis: Decimal::ZERO,
        investment_total_net_return: Decimal::ZERO,
    });
    assert_eq!(empty.ratios.len(), 8);
    assert_eq!(empty.evaluated_ratios_count, 0);
    assert_eq!(empty.composite_score, None);
    assert_eq!(empty.overall_grade, RatioGrade::NoData);
    assert!(empty
        .ratios
        .iter()
        .all(|r| r.grade == RatioGrade::NoData && r.value.is_none()));

    // 2. Healthy financial profile -> 8/8 Good => Composite Score = 100.00!
    let healthy = evaluate_financial_ratios(&FinancialRatiosInput {
        period_month: "2026-10".to_string(),
        settings,
        monthly_income: Decimal::from(20_000_000),
        monthly_net_expense: Decimal::from(12_000_000), // 40% savings rate (>= 20%) -> Good
        rolling_avg_monthly_expense: Decimal::from(10_000_000),
        emergency_fund_allocated: Decimal::from(60_000_000), // 6.00 months (>= 6) -> Good
        needs_spend: Decimal::from(6_000_000),               // + 2M debt = 40% (<= 50%) -> Good
        wants_spend: Decimal::from(4_000_000),               // 20% (<= 30%) -> Good
        debt_service_spend: Decimal::from(2_000_000),        // 10% DSR (<= 30%) -> Good
        monthly_debt_installments: Decimal::from(2_000_000),
        total_assets: Decimal::from(200_000_000),
        total_liabilities: Decimal::from(40_000_000), // 20% DTA (<= 50%) -> Good
        current_net_worth: Decimal::from(160_000_000),
        previous_net_worth: Some(Decimal::from(150_000_000)), // +6.67% MoM (> 0%) -> Good
        investment_cost_basis: Decimal::from(50_000_000),
        investment_total_net_return: Decimal::from(5_000_000), // +10% (>= 5%) -> Good
    });
    assert_eq!(healthy.evaluated_ratios_count, 8);
    assert_eq!(healthy.composite_score, Some(Decimal::new(10000, 2)));
    assert_eq!(healthy.overall_grade, RatioGrade::Good);

    // 3. Safe-to-Spend math verification
    let sts = compute_safe_to_spend(
        Decimal::from(25_000_000),
        Decimal::from(10_000_000),
        Decimal::from(3_000_000),
        Decimal::from(2_000_000),
        10,
    );
    assert_eq!(sts.safe_to_spend, Decimal::from(10_000_000));
    assert_eq!(sts.daily_safe_spend, Decimal::from(1_000_000));
}

#[tokio::test]
async fn parallel_executive_dashboard_http_e2e_kpis_safe_to_spend_charts_and_insights() {
    let ws_id = Uuid::now_v7();
    let user_id = Uuid::now_v7();
    let now = OffsetDateTime::now_utc();
    let secret = SecretString::from("fin501-jwt-secret-key-at-least-32-characters!!");
    let token = issue_access_token(user_id, Uuid::now_v7(), "exec@velo.id", &secret, 900).unwrap();

    let store = MockExecStore::default();
    let food_cat_id = Uuid::now_v7();
    let fun_cat_id = Uuid::now_v7();
    let seabank_id = Uuid::now_v7();
    let ef_goal_id = Uuid::now_v7();

    {
        let mut st = store.inner.lock().expect("lock");
        st.memberships.insert(
            (user_id, ws_id),
            ResolvedWorkspaceMembership {
                workspace_id: ws_id,
                role: WorkspaceRole::Owner,
                base_currency: "IDR".to_string(),
            },
        );
        st.categories.push(Category {
            id: food_cat_id,
            workspace_id: ws_id,
            parent_id: None,
            slug: None,
            name: "Makan Pokok".to_string(),
            kind: CategoryKind::Expense,
            budget_group: Some(BudgetGroup::Needs),
            is_system_default: true,
            is_uncategorized_bucket: false,
            icon_slug: None,
            color_hex: None,
            sort_order: 1,
            archived_at: None,
            created_at: now,
            updated_at: now,
        });
        st.categories.push(Category {
            id: fun_cat_id,
            workspace_id: ws_id,
            parent_id: None,
            slug: None,
            name: "Hiburan".to_string(),
            kind: CategoryKind::Expense,
            budget_group: Some(BudgetGroup::Wants),
            is_system_default: true,
            is_uncategorized_bucket: false,
            icon_slug: None,
            color_hex: None,
            sort_order: 2,
            archived_at: None,
            created_at: now,
            updated_at: now,
        });
        st.budgets.push(MonthlyBudget {
            id: Uuid::now_v7(),
            workspace_id: ws_id,
            category_id: food_cat_id,
            period_month: "2026-10".to_string(),
            planned_amount: Decimal::from(4_000_000),
            notes: None,
            created_by: user_id,
            created_at: now,
            updated_at: now,
        });
        st.cat_spends.push(CategoryNetSpendRow {
            category_id: Some(food_cat_id),
            net_spent: Decimal::from(2_500_000), // Remaining Needs Budget = 1,500,000
        });
        st.cat_spends.push(CategoryNetSpendRow {
            category_id: Some(fun_cat_id),
            net_spent: Decimal::from(1_500_000),
        });
        st.cashflows.push(MonthlyCashflowRow {
            period_month: "2026-09".to_string(),
            total_income: Decimal::from(12_000_000),
            total_net_expense: Decimal::from(5_000_000),
        });
        st.cashflows.push(MonthlyCashflowRow {
            period_month: "2026-10".to_string(),
            total_income: Decimal::from(15_000_000),
            total_net_expense: Decimal::from(4_000_000),
        });
        st.accounts.push(Account {
            id: seabank_id,
            workspace_id: ws_id,
            institution_code: "SEABANK".to_string(),
            parent_account_id: None,
            name: "SeaBank".to_string(),
            account_type: AccountType::Bank,
            account_number_clean: None,
            account_holder_name: None,
            opening_balance: Decimal::from(30_000_000),
            opening_balance_date: Date::from_calendar_date(2026, Month::January, 1).unwrap(),
            cached_balance: Decimal::from(30_000_000),
            credit_limit: None,
            notes: None,
            is_active: true,
            deleted_at: None,
            created_at: now,
            updated_at: now,
        });
        st.goals.push(SavingsGoal {
            id: ef_goal_id,
            workspace_id: ws_id,
            created_by: user_id,
            name: "Dana Darurat".to_string(),
            target_amount: Decimal::from(30_000_000),
            planned_monthly_amount: Decimal::from(3_000_000),
            target_date: None,
            priority: 1,
            is_emergency_fund: true,
            status: SavingsGoalStatus::Active,
            notes: None,
            created_at: now,
            updated_at: now,
        });
        st.allocations.push(GoalAllocationRecord {
            id: Uuid::now_v7(),
            workspace_id: ws_id,
            goal_id: ef_goal_id,
            account_id: seabank_id,
            allocated_amount: Decimal::from(18_000_000),
            notes: None,
            updated_at: now,
        });
        st.bills.push(RecurringBill {
            id: Uuid::now_v7(),
            workspace_id: ws_id,
            created_by: user_id,
            name: "Internet Rumah".to_string(),
            category_id: Some(food_cat_id),
            account_id: Some(seabank_id),
            expected_amount: Decimal::from(500_000),
            frequency: BillFrequency::Monthly,
            due_day: 25,
            due_month: None,
            match_pattern: Some("INTERNET".to_string()),
            auto_pay: false,
            is_active: true,
            notes: None,
            created_at: now,
            updated_at: now,
        });
        st.investments.push(InvestmentAsset {
            id: Uuid::now_v7(),
            workspace_id: ws_id,
            created_by: user_id,
            name: "SBN Ritel".to_string(),
            asset_class: AssetClass::BondSbn,
            pricing_mode: PricingMode::Manual,
            ticker_symbol: None,
            manual_market_price: Some(Decimal::from(10_500_000)),
            total_units: Decimal::ONE,
            total_cost_basis: Decimal::from(10_000_000),
            average_buy_price: Decimal::from(10_000_000),
            realized_pnl: Decimal::ZERO,
            total_dividends: Decimal::from(300_000),
            notes: None,
            archived_at: None,
            created_at: now,
            updated_at: now,
        });
        st.liabilities.push(Liability {
            id: Uuid::now_v7(),
            workspace_id: ws_id,
            created_by: user_id,
            name: "Cicilan Laptop".to_string(),
            liability_type: LiabilityType::PersonalLoan,
            lender_name: None,
            original_principal: Decimal::from(10_000_000),
            remaining_balance: Decimal::from(4_000_000),
            monthly_installment: Decimal::from(1_000_000),
            interest_rate_annual: None,
            due_day: Some(15),
            remaining_tenor_months: Some(4),
            notes: None,
            is_active: true,
            archived_at: None,
            created_at: now,
            updated_at: now,
        });
        st.snapshots.push(NetWorthSnapshot {
            id: Uuid::now_v7(),
            workspace_id: ws_id,
            snapshot_month: "2026-09".to_string(),
            total_liquid_cash: Decimal::from(25_000_000),
            total_investments: Decimal::from(10_000_000),
            total_manual_assets: Decimal::ZERO,
            total_assets: Decimal::from(35_000_000),
            total_credit_liabilities: Decimal::ZERO,
            total_other_liabilities: Decimal::from(5_000_000),
            total_liabilities: Decimal::from(5_000_000),
            net_worth: Decimal::from(30_000_000),
            created_at: now,
            updated_at: now,
        });
    }

    let cache = HybridCache::l1_only();
    let uc = AnalyticsUsecase::new(
        store.clone(),
        BillUsecase::new(store.clone()),
        GoalUsecase::new(store.clone()),
        InvestmentUsecase::new(store.clone(), cache.clone()),
        NetWorthUsecase::new(store.clone(), cache.clone()),
    );

    let ctx = WorkspaceAuthCtx {
        user_id,
        session_id: Uuid::now_v7(),
        workspace_id: ws_id,
        role: WorkspaceRole::Owner,
        base_currency: "IDR".to_string(),
        correlation_id: "corr-501".to_string(),
    };
    let oct_22 = Date::from_calendar_date(2026, Month::October, 22).unwrap(); // 10 days remaining (22..=31)

    // AC #2: Run 8 concurrent `get_dashboard_as_of` executions in parallel and verify identical results!
    let mut handles = Vec::new();
    for _ in 0..8 {
        let u = uc.clone();
        let c = ctx.clone();
        handles.push(tokio::spawn(async move {
            u.get_dashboard_as_of(
                &c,
                AnalyticsPeriodQuery {
                    period_month: Some("2026-10".to_string()),
                },
                oct_22,
            )
            .await
            .unwrap()
        }));
    }

    let first = handles.remove(0).await.unwrap();
    for h in handles {
        let next = h.await.unwrap();
        assert_eq!(first, next);
    }

    // Verify KPIs: Income 15M (+25% vs 12M), Net Expense 4M, Net Cashflow 11M, Net Worth = 30M+10.5M-4M = 36.5M
    assert_eq!(
        first.kpis.monthly_income.current_value,
        Decimal::from(15_000_000)
    );
    assert_eq!(
        first.kpis.monthly_income.delta_percent,
        Some(Decimal::new(2500, 2))
    );
    assert_eq!(
        first.kpis.net_worth.current_value,
        Decimal::from(36_500_000)
    );

    // Safe-to-Spend = 30M cash - 18M virtual goals - 500k unpaid bill - 1.5M remaining Needs = 10,000,000!
    // Daily Safe Spend over 10 remaining days (Oct 22..31) = 1,000,000/day!
    assert_eq!(first.safe_to_spend.safe_to_spend, Decimal::from(10_000_000));
    assert_eq!(first.safe_to_spend.remaining_days_in_month, 10);
    assert_eq!(
        first.safe_to_spend.daily_safe_spend,
        Decimal::from(1_000_000)
    );

    assert_eq!(first.cashflow_12m.len(), 12);
    assert_eq!(first.category_allocation.len(), 2);
    assert_eq!(first.upcoming_bills.len(), 1);
    assert_eq!(
        first.financial_health.composite_score,
        Some(Decimal::new(9375, 2))
    );
    assert!(!first.auto_insights.is_empty());

    // Verify HTTP adapter routes (`/api/v1/analytics/dashboard` & `/api/v1/analytics/ratios`)
    let app = analytics_routes(
        uc,
        AuthGuardState {
            jwt_access_secret: secret,
            cache: cache.clone(),
        },
        WorkspaceGuardState {
            resolver: store,
            cache,
        },
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/analytics/dashboard?periodMonth=2026-10")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let resp_ratios = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/analytics/ratios?periodMonth=2026-10")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, ws_id.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_ratios.status(), StatusCode::OK);
    assert_eq!(
        json_body(resp_ratios).await["data"]["ratios"]
            .as_array()
            .unwrap()
            .len(),
        8
    );
}

#[tokio::test]
async fn live_postgres_fin_501_dashboard_and_ratios_e2e() {
    let Ok(database_url) = std::env::var("TEST_DATABASE_URL") else {
        return;
    };

    let db_cfg = DatabaseConfig {
        url: SecretString::from(database_url.clone()),
        direct_url: Some(SecretString::from(database_url)),
        max_connections: 5,
        acquire_timeout_secs: 5,
        auto_migrate: false,
    };
    run_migrations(&db_cfg.url)
        .await
        .expect("run migrations for FIN-501 E2E");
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
            "fin-501-e2e-jwt-secret-key-at-least-32-chars!!".to_string(),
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
        db_pool: pool,
        tx_manager,
        cache: HybridCache::l1_only(),
        mailer: AppMailer::Console(ConsoleMailer::new(true)),
        google_verifier: GoogleHttpVerifier::new(None).unwrap(),
    };
    let app = build_app_router_with_infra(&app_cfg, infra);

    let email = format!("fin501_{}@example.com", Uuid::now_v7());
    let reg = json_body(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/auth/register")
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "email": email,
                            "password": "Password123!",
                            "fullName": "FIN 501 Tester",
                            "clientPlatform": "DESKTOP"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let token = reg["data"]["accessToken"].as_str().unwrap().to_string();
    let ws_id = reg["data"]["defaultWorkspaceId"]
        .as_str()
        .unwrap()
        .to_string();

    // Fresh workspace returns NO_DATA on all 8 ratios without division-by-zero
    let dash = json_body(
        app.oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/analytics/dashboard?periodMonth=2026-10")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(HEADER_WORKSPACE_ID, &ws_id)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(dash["data"]["financialHealth"]["overallGrade"], "NO_DATA");
    assert_eq!(dash["data"]["cashflow12m"].as_array().unwrap().len(), 12);
}
