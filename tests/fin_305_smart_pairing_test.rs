use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

use lopdf::{
    content::{Content, Operation},
    dictionary, Document, Object, Stream,
};
use rust_decimal::Decimal;
use time::{Date, Month, OffsetDateTime};
use uuid::Uuid;
use velo_backend::{
    domain::{
        account::{Account, AccountType},
        category::{BudgetGroup, CategorizationRule, Category, CategoryKind},
        common::{
            GlobalMerchantRule, Institution, InstitutionKind, MerchantMatchOperator,
            WorkspaceAuthCtx, WorkspaceRole,
        },
        statement_import::{
            CommitBatchResponse, ExistingTransactionCandidate, ImportBatch, ImportBatchStatus,
            ImportStagingRow, StagingMatchKind, StagingResolutionAction,
        },
        transaction::TransactionType,
        workspace::{UntrackedCashEwalletMode, WorkspaceSettings},
    },
    modules::{
        statement_import::{
            ports::{
                CommitBatchPlan, ImportLockProvider, StagingRowUpdateRecord, StatementImportStore,
            },
            usecase::{upload_statement::UploadStatementInput, StatementImportUsecase},
        },
        transaction::ports::IdempotencySpec,
    },
    pkg::{
        error::{
            code::ResponseCode,
            payload::{AppError, AppResult},
            reason::ErrorReason,
        },
        parser::StatementParserRegistry,
    },
};

fn date(year: i32, month: Month, day: u8) -> Date {
    Date::from_calendar_date(year, month, day).expect("valid date")
}

fn text_at(ops: &mut Vec<Operation>, x: f32, y: f32, text: &str) {
    ops.push(Operation::new("BT", vec![]));
    ops.push(Operation::new("Tf", vec!["F1".into(), 9.into()]));
    ops.push(Operation::new(
        "Tm",
        vec![
            1.into(),
            0.into(),
            0.into(),
            1.into(),
            Object::Real(f64::from(x)),
            Object::Real(f64::from(y)),
        ],
    ));
    ops.push(Operation::new("Tj", vec![Object::string_literal(text)]));
    ops.push(Operation::new("ET", vec![]));
}

fn build_pdf(pages: Vec<Vec<(f32, f32, &str)>>) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let res_id = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font_id } });
    let mut kids = Vec::new();
    for page in pages {
        let mut ops = Vec::new();
        for (x, y, t) in page {
            text_at(&mut ops, x, y, t);
        }
        let cid = doc.add_object(Stream::new(
            dictionary! {},
            Content { operations: ops }.encode().unwrap(),
        ));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => cid,
            "Resources" => res_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        kids.push(pid.into());
    }
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids.clone(),
            "Count" => i64::try_from(kids.len()).unwrap(),
        }),
    );
    let cat_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", cat_id);
    doc.compress();
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

/// Sanitized SeaBank PDF containing the exact cross-bank transfer (Rp 208.000), all 3 ShopeePay
/// transit legs (+218.000, +600.000, +5.820.000), Refund - Shopee (+52.515), GoPay Top-Up + Fee
/// (-20.000 + -1.000), Cash Withdrawal (-100.000), Spotify subscription (-29.900), and Interest (+474).
fn build_seabank_pairing_pdf() -> Vec<u8> {
    // Start: 1.000.000
    // In:  474 + 218.000 + 600.000 + 52.515 + 5.820.000 = 6.690.989
    // Out: 100.000 + 208.000 + 29.900 + 20.000 + 1.000  = 358.900
    // End: 1.000.000 + 6.690.989 - 358.900 = 7.332.089
    let p1 = vec![
        (455.9, 801.6, "BANK STATEMENT"),
        (413.55, 787.6, "S/N S01-PAIRING-001"),
        (40.0, 723.78, "BUDI SANTOSO"),
        (40.0, 704.75, "SEABANK ACCOUNT: 901234567890"),
        (229.75, 590.7, "ACCOUNT SUMMARY"),
        (232.75, 574.25, "01 OCT 2026 to 31 OCT 2026"),
        (48.5, 512.75, "SAVINGS"),
        (200.3, 512.75, "1.000.000"),
        (302.75, 512.75, "358.900"),
        (405.2, 512.75, "6.690.989"),
        (504.67, 512.75, "7.332.089"),
        (48.5, 450.0, "DATE"),
        (147.95, 450.0, "TRANSACTION"),
        (285.52, 450.0, "OUTGOING"),
        (388.83, 450.0, "INCOMING"),
        (474.55, 450.0, "END BALANCE"),
        // #1: 01 OCT Interest +474 -> 1.000.474
        (48.5, 415.0, "01 OCT"),
        (147.95, 421.0, "Savings Interest"),
        (147.95, 409.0, "Interest"),
        (430.15, 415.0, "474"),
        (504.67, 415.0, "1.000.474"),
        // #2: 02 OCT Indomaret Cash Withdrawal -100.000 -> 900.474
        (48.5, 370.0, "02 OCT"),
        (147.95, 376.0, "Indomaret"),
        (147.95, 364.0, "Cash Withdrawal"),
        (310.17, 370.0, "100.000"),
        (504.67, 370.0, "900.474"),
        // #3: 16 OCT Self-Transfer to BCA 5770001234 -208.000 -> 692.474
        (48.5, 320.0, "16 OCT"),
        (147.95, 332.0, "BUDI SANTOSO"),
        (147.95, 320.0, "BCA 5770001234"),
        (147.95, 308.0, "Transfer"),
        (310.17, 320.0, "208.000"),
        (504.67, 320.0, "692.474"),
        // #4: 21 OCT ShopeePay Transit #1 +218.000 -> 910.474
        (48.5, 270.0, "21 OCT"),
        (147.95, 276.0, "ShopeePay"),
        (147.95, 264.0, "Transfer"),
        (412.63, 270.0, "218.000"),
        (504.67, 270.0, "910.474"),
        // #5: 22 OCT ShopeePay Transit #2 +600.000 -> 1.510.474
        (48.5, 225.0, "22 OCT"),
        (147.95, 231.0, "ShopeePay"),
        (147.95, 219.0, "Transfer"),
        (412.63, 225.0, "600.000"),
        (504.67, 225.0, "1.510.474"),
        // #6: 22 OCT Refund - Shopee +52.515 -> 1.562.989
        (48.5, 180.0, "22 OCT"),
        (147.95, 186.0, "Refund - Shopee"),
        (147.95, 174.0, "Payment"),
        (417.67, 180.0, "52.515"),
        (504.67, 180.0, "1.562.989"),
        // #7: 28 OCT ShopeePay Transit #3 +5.820.000 -> 7.382.989
        (48.5, 135.0, "28 OCT"),
        (147.95, 141.0, "ShopeePay"),
        (147.95, 129.0, "Transfer"),
        (405.2, 135.0, "5.820.000"),
        (504.67, 135.0, "7.382.989"),
    ];
    let p2 = vec![
        (455.9, 801.6, "BANK STATEMENT"),
        (48.5, 726.33, "DATE"),
        (147.95, 726.33, "TRANSACTION"),
        (285.52, 726.33, "OUTGOING"),
        (388.83, 726.33, "INCOMING"),
        (474.55, 726.33, "END BALANCE"),
        // #8: 28 OCT ShopeePay / Payment / Spotify -29.900 -> 7.353.089
        (48.5, 680.0, "28 OCT"),
        (147.95, 692.0, "ShopeePay"),
        (147.95, 680.0, "Payment"),
        (147.95, 668.0, "Spotify"),
        (315.23, 680.0, "29.900"),
        (504.67, 680.0, "7.353.089"),
        // #9: 29 OCT GoPay Top Up -20.000 -> 7.333.089
        (48.5, 625.0, "29 OCT"),
        (147.95, 637.0, "GOPAY Bxxx Sxxxxxx"),
        (147.95, 625.0, "GoPay 081200009999"),
        (147.95, 613.0, "Top Up - eWallet"),
        (315.23, 625.0, "20.000"),
        (504.67, 625.0, "7.333.089"),
        // #10: 29 OCT Adjacent Fee -1.000 -> 7.332.089
        (48.5, 575.0, "29 OCT"),
        (147.95, 581.0, "Fee"),
        (147.95, 569.0, "Top Up - eWallet"),
        (320.27, 575.0, "1.000"),
        (504.67, 575.0, "7.332.089"),
    ];
    build_pdf(vec![p1, p2])
}

/// Sanitized BCA PDF matching the SeaBank period:
/// - 17/10 +208,000.00 SWITCHING CR DR 535 (direct self-transfer with 1-day book delta!)
/// - 17/10 (TANGGAL :16/10) -216,551.00 12208/SHOPEEPAY (unmatched e-wallet top-up -> adaptive EXPENSE!)
/// - 21/10 +215,480.00 RFNDVA + +1,500.00 RFNDVA/ADMIN (2 refund candidates)
/// - 21/10 -218,000.00 12208/SHOPEEPAY (Transit Bridge #1!)
/// - 22/10 -600,000.00 12208/SHOPEEPAY (Transit Bridge #2!)
/// - 28/10 +7,840,800.00 PAYROLL
/// - 28/10 -5,820,000.00 12208/SHOPEEPAY (Transit Bridge #3!)
/// - 28/10 -2,000,000.00 TARIKAN ATM (adaptive cash withdrawal!)
fn build_bca_pairing_pdf() -> Vec<u8> {
    // Start: 1,000,000.00
    // In (4 CR): 208,000 + 215,480 + 1,500 + 7,840,800 = 8,265,780.00
    // Out (5 DB): 216,551 + 218,000 + 600,000 + 5,820,000 + 2,000,000 = 8,854,551.00
    // End: 1,000,000 + 8,265,780 - 8,854,551 = 411,229.00
    let p1 = vec![
        (202.48, 795.79, "REKENING TAHAPAN"),
        (31.0, 754.43, "BUDI SANTOSO"),
        (324.38, 755.43, "NO. REKENING"),
        (416.83, 755.43, ":"),
        (435.32, 755.43, "5770001234"),
        (324.38, 723.18, "PERIODE"),
        (416.83, 723.18, ":"),
        (435.32, 723.18, "OKTOBER 2026"),
        (33.09, 596.72, "TANGGAL"),
        (163.88, 596.72, "KETERANGAN"),
        (308.0, 596.72, "CBG"),
        (380.28, 596.72, "MUTASI"),
        (500.54, 596.72, "SALDO"),
        (44.44, 575.0, "01/10"),
        (88.74, 575.0, "SALDO AWAL"),
        (534.67, 575.0, "1,000,000.00"),
        // #1: 17/10 +208,000.00 SWITCHING CR DR 535 (sparse)
        (45.01, 550.0, "17/10"),
        (88.74, 550.0, "SWITCHING CR"),
        (194.26, 550.0, "DR 535"),
        (194.26, 538.0, "BUDI SANTOSO"),
        (394.25, 550.0, "208,000.00"),
        // #2: 17/10 (TANGGAL :16/10) -216,551.00 12208/SHOPEEPAY -> 991,449.00
        (45.01, 510.0, "17/10"),
        (88.74, 510.0, "TRSF E-BANKING DB"),
        (88.74, 498.0, "TANGGAL :16/10"),
        (194.26, 510.0, "1610/FTFVA/WS95271"),
        (194.26, 498.0, "12208/SHOPEEPAY"),
        (399.49, 510.0, "216,551.00"),
        (441.96, 510.0, "DB"),
        (535.85, 510.0, "991,449.00"),
        // #3: 21/10 +215,480.00 RFNDVA (sparse)
        (44.73, 465.0, "21/10"),
        (88.74, 465.0, "KR OTOMATIS"),
        (194.26, 465.0, "2110/RFNDVA"),
        (194.26, 453.0, "22222/TRAVELOKA"),
        (397.15, 465.0, "215,480.00"),
        // #4: 21/10 +1,500.00 RFNDVA/ADMIN (sparse)
        (44.73, 425.0, "21/10"),
        (88.74, 425.0, "KR OTOMATIS"),
        (194.26, 425.0, "RFNDVA/ADMIN"),
        (194.26, 413.0, "22222/TRAVELOKA"),
        (405.61, 425.0, "1,500.00"),
        // #5: 21/10 -218,000.00 12208/SHOPEEPAY -> 990,429.00
        (44.73, 385.0, "21/10"),
        (88.74, 385.0, "TRSF E-BANKING DB"),
        (194.26, 385.0, "2110/FTFVA/WS95271"),
        (194.26, 373.0, "12208/SHOPEEPAY"),
        (396.31, 385.0, "218,000.00"),
        (441.96, 385.0, "DB"),
        (533.78, 385.0, "990,429.00"),
        // #6: 22/10 -600,000.00 12208/SHOPEEPAY -> 390,429.00
        (44.0, 340.0, "22/10"),
        (88.74, 340.0, "TRSF E-BANKING DB"),
        (194.26, 340.0, "2210/FTFVA/WS95271"),
        (194.26, 328.0, "12208/SHOPEEPAY"),
        (393.66, 340.0, "600,000.00"),
        (441.96, 340.0, "DB"),
        (533.78, 340.0, "390,429.00"),
        // #7: 28/10 +7,840,800.00 PAYROLL (sparse)
        (43.99, 295.0, "28/10"),
        (88.74, 295.0, "KR OTOMATIS"),
        (194.26, 295.0, "LLG-MANDIRI"),
        (194.26, 283.0, "PT CONTOH MAJU"),
        (194.26, 271.0, "PAYROLL"),
        (388.7, 295.0, "7,840,800.00"),
        // #8: 28/10 -5,820,000.00 12208/SHOPEEPAY (sparse)
        (43.99, 240.0, "28/10"),
        (88.74, 240.0, "TRSF E-BANKING DB"),
        (194.26, 240.0, "2810/FTFVA/WS95271"),
        (194.26, 228.0, "12208/SHOPEEPAY"),
        (387.87, 240.0, "5,820,000.00"),
        (441.96, 240.0, "DB"),
        // #9: 28/10 -2,000,000.00 TARIKAN ATM -> 411,229.00
        (43.99, 195.0, "28/10"),
        (88.74, 195.0, "TARIKAN ATM"),
        (386.73, 195.0, "2,000,000.00"),
        (441.96, 195.0, "DB"),
        (535.84, 195.0, "411,229.00"),
        // Footer
        (208.5, 140.0, "SALDO AWAL"),
        (265.2, 140.0, ":"),
        (333.87, 140.0, "1,000,000.00"),
        (208.5, 128.0, "MUTASI CR"),
        (265.2, 128.0, ":"),
        (321.7, 128.0, "8,265,780.00"),
        (412.12, 128.0, "4"),
        (208.5, 116.0, "MUTASI DB"),
        (265.2, 116.0, ":"),
        (322.52, 116.0, "8,854,551.00"),
        (412.71, 116.0, "5"),
        (208.5, 104.0, "SALDO AKHIR"),
        (265.2, 104.0, ":"),
        (335.04, 104.0, "411,229.00"),
    ];
    build_pdf(vec![p1])
}

#[derive(Default)]
struct MockStoreState {
    batches: Vec<ImportBatch>,
    staging_rows: Vec<ImportStagingRow>,
    accounts: Vec<Account>,
    institutions: Vec<Institution>,
    settings: Option<WorkspaceSettings>,
    categories: Vec<Category>,
    workspace_rules: Vec<CategorizationRule>,
    global_rules: Vec<GlobalMerchantRule>,
    existing_fingerprints: HashSet<(Uuid, String)>,
    candidates: Vec<ExistingTransactionCandidate>,
}

#[derive(Clone, Default)]
struct MockImportStore {
    state: Arc<Mutex<MockStoreState>>,
}

impl MockImportStore {
    fn new(ws_id: Uuid, mode: UntrackedCashEwalletMode) -> Self {
        let now = OffsetDateTime::now_utc();
        let cat =
            |slug: &str, name: &str, kind: CategoryKind, bg: Option<BudgetGroup>, uncat: bool| {
                Category {
                    id: Uuid::now_v7(),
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
                }
            };

        let categories = vec![
            cat(
                "dividen_bunga",
                "Dividen & Bunga",
                CategoryKind::Income,
                None,
                false,
            ),
            cat("gaji", "Gaji", CategoryKind::Income, None, false),
            cat(
                "hiburan_langganan",
                "Hiburan & Langganan",
                CategoryKind::Expense,
                Some(BudgetGroup::Wants),
                false,
            ),
            cat(
                "belanja_gaya_hidup",
                "Belanja",
                CategoryKind::Expense,
                Some(BudgetGroup::Wants),
                false,
            ),
            cat(
                "lain_lain",
                "Lain-lain",
                CategoryKind::Expense,
                Some(BudgetGroup::Wants),
                false,
            ),
            cat(
                "uncategorized",
                "Belum Dikategorikan",
                CategoryKind::Expense,
                Some(BudgetGroup::Wants),
                true,
            ),
        ];

        let global_rules = vec![
            GlobalMerchantRule {
                id: Uuid::now_v7(),
                priority: 10,
                match_operator: MerchantMatchOperator::Contains,
                pattern_upper: "SAVINGS INTEREST".to_string(),
                direction: "INCOMING".to_string(),
                canonical_merchant_name: "Bunga Tabungan".to_string(),
                suggested_tx_type: "INCOME".to_string(),
                suggested_category_slug: "dividen_bunga".to_string(),
                is_micro_interest: true,
            },
            GlobalMerchantRule {
                id: Uuid::now_v7(),
                priority: 15,
                match_operator: MerchantMatchOperator::Contains,
                pattern_upper: "PAYROLL".to_string(),
                direction: "INCOMING".to_string(),
                canonical_merchant_name: "Payroll Gaji".to_string(),
                suggested_tx_type: "INCOME".to_string(),
                suggested_category_slug: "gaji".to_string(),
                is_micro_interest: false,
            },
            GlobalMerchantRule {
                id: Uuid::now_v7(),
                priority: 20,
                match_operator: MerchantMatchOperator::Contains,
                pattern_upper: "SPOTIFY".to_string(),
                direction: "OUTGOING".to_string(),
                canonical_merchant_name: "Spotify".to_string(),
                suggested_tx_type: "EXPENSE".to_string(),
                suggested_category_slug: "hiburan_langganan".to_string(),
                is_micro_interest: false,
            },
            GlobalMerchantRule {
                id: Uuid::now_v7(),
                priority: 20,
                match_operator: MerchantMatchOperator::Contains,
                pattern_upper: "RFNDVA".to_string(),
                direction: "INCOMING".to_string(),
                canonical_merchant_name: "Refund VA".to_string(),
                suggested_tx_type: "REFUND".to_string(),
                suggested_category_slug: "belanja_gaya_hidup".to_string(),
                is_micro_interest: false,
            },
            GlobalMerchantRule {
                id: Uuid::now_v7(),
                priority: 20,
                match_operator: MerchantMatchOperator::Contains,
                pattern_upper: "REFUND -".to_string(),
                direction: "INCOMING".to_string(),
                canonical_merchant_name: "Refund Merchant".to_string(),
                suggested_tx_type: "REFUND".to_string(),
                suggested_category_slug: "belanja_gaya_hidup".to_string(),
                is_micro_interest: false,
            },
        ];

        let institutions = vec![
            Institution {
                code: "SEABANK".to_string(),
                name: "SeaBank".to_string(),
                kind: InstitutionKind::DigitalBank,
                switching_bank_code: Some("535".to_string()),
                va_routing_rules: serde_json::json!({"aliases": ["SEABANK", "BKE"]}),
                is_active: true,
            },
            Institution {
                code: "BCA".to_string(),
                name: "BCA".to_string(),
                kind: InstitutionKind::Bank,
                switching_bank_code: Some("014".to_string()),
                va_routing_rules: serde_json::json!({"aliases": ["BCA"]}),
                is_active: true,
            },
            Institution {
                code: "SHOPEEPAY".to_string(),
                name: "ShopeePay".to_string(),
                kind: InstitutionKind::Ewallet,
                switching_bank_code: None,
                va_routing_rules: serde_json::json!({"BCA_VA_PREFIX": ["12208"], "aliases": ["SHOPEEPAY"]}),
                is_active: true,
            },
            Institution {
                code: "GOPAY".to_string(),
                name: "GoPay".to_string(),
                kind: InstitutionKind::Ewallet,
                switching_bank_code: None,
                va_routing_rules: serde_json::json!({"BCA_VA_PREFIX": ["70001"], "aliases": ["GOPAY"]}),
                is_active: true,
            },
        ];

        let mut settings = WorkspaceSettings::defaults_for(ws_id);
        settings.untracked_cash_ewallet_mode = mode;

        Self {
            state: Arc::new(Mutex::new(MockStoreState {
                institutions,
                settings: Some(settings),
                categories,
                global_rules,
                ..MockStoreState::default()
            })),
        }
    }

    fn add_account(&self, acct: Account) {
        self.state.lock().unwrap().accounts.push(acct);
    }

    /// Simulate committing staged rows into the workspace ledger so subsequent statement uploads
    /// can pair against them.
    fn commit_staged_rows_to_ledger(&self, account: &Account, rows: &[ImportStagingRow]) {
        let mut st = self.state.lock().unwrap();
        for r in rows {
            if r.resolution_action == StagingResolutionAction::Skip {
                continue;
            }
            st.existing_fingerprints
                .insert((account.id, r.dedup_fingerprint.clone()));
            st.candidates.push(ExistingTransactionCandidate {
                id: r.id,
                account_id: account.id,
                institution_code: account.institution_code.clone(),
                account_number_clean: account.account_number_clean.clone(),
                account_holder_name: account.account_holder_name.clone(),
                tx_type: r.proposed_tx_type,
                transaction_date: r.transaction_date,
                posted_date: r.posted_date,
                amount: r.amount,
                description: r.cleaned_description.clone(),
                raw_bank_description: Some(r.raw_description.clone()),
            });
        }
    }
}

impl StatementImportStore for MockImportStore {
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
        let st = self.state.lock().unwrap();
        Ok(st
            .accounts
            .iter()
            .filter(|a| a.workspace_id == workspace_id)
            .cloned()
            .collect())
    }

    async fn list_institutions(&self) -> AppResult<Vec<Institution>> {
        Ok(self.state.lock().unwrap().institutions.clone())
    }

    async fn get_workspace_settings(&self, _workspace_id: Uuid) -> AppResult<WorkspaceSettings> {
        Ok(self.state.lock().unwrap().settings.clone().unwrap())
    }

    async fn list_workspace_categories(&self, _workspace_id: Uuid) -> AppResult<Vec<Category>> {
        Ok(self.state.lock().unwrap().categories.clone())
    }

    async fn list_workspace_rules(
        &self,
        _workspace_id: Uuid,
    ) -> AppResult<Vec<CategorizationRule>> {
        Ok(self.state.lock().unwrap().workspace_rules.clone())
    }

    async fn list_global_merchant_rules(&self) -> AppResult<Vec<GlobalMerchantRule>> {
        Ok(self.state.lock().unwrap().global_rules.clone())
    }

    async fn find_existing_fingerprints(
        &self,
        _workspace_id: Uuid,
        account_id: Uuid,
        fingerprints: &[String],
    ) -> AppResult<HashSet<String>> {
        let st = self.state.lock().unwrap();
        Ok(fingerprints
            .iter()
            .filter(|fp| {
                st.existing_fingerprints
                    .contains(&(account_id, (*fp).clone()))
            })
            .cloned()
            .collect())
    }

    async fn find_pairing_candidates(
        &self,
        _workspace_id: Uuid,
        date_from: Date,
        date_to: Date,
    ) -> AppResult<Vec<ExistingTransactionCandidate>> {
        let st = self.state.lock().unwrap();
        Ok(st
            .candidates
            .iter()
            .filter(|c| c.transaction_date >= date_from && c.transaction_date <= date_to)
            .cloned()
            .collect())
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
        let st = self.state.lock().unwrap();
        Ok(st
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
        let st = self.state.lock().unwrap();
        Ok(st
            .staging_rows
            .iter()
            .filter(|r| r.workspace_id == workspace_id && r.batch_id == batch_id)
            .cloned()
            .collect())
    }

    async fn update_staging_rows(
        &self,
        _workspace_id: Uuid,
        _batch_id: Uuid,
        _updates: &[StagingRowUpdateRecord],
    ) -> AppResult<()> {
        Ok(())
    }

    async fn discard_staged_batch(&self, _workspace_id: Uuid, _batch_id: Uuid) -> AppResult<bool> {
        Ok(true)
    }

    async fn find_idempotent_commit_replay(
        &self,
        _spec: &IdempotencySpec,
    ) -> AppResult<Option<CommitBatchResponse>> {
        Ok(None)
    }

    async fn commit_batch_atomic(
        &self,
        plan: CommitBatchPlan,
        _idempotency: Option<IdempotencySpec>,
    ) -> AppResult<CommitBatchResponse> {
        Ok(CommitBatchResponse {
            batch_id: plan.batch_id,
            account_id: plan.target_account_id,
            auto_created_account: plan.auto_create_account.is_some(),
            inserted_transactions_count: plan.bulk_inserts.len(),
            merged_transfers_count: plan.merge_transfers.len(),
            skipped_rows_count: plan.skipped_rows_count,
            created_rules_count: plan.learned_rules.len(),
            updated_cached_balance: plan.statement_ending_balance,
            statement_ending_balance: plan.statement_ending_balance,
            balance_discrepancy: Decimal::ZERO,
            reconciliation_id: plan.reconciliation_id,
        })
    }

    async fn delete_expired_staged_batches(&self, _now: OffsetDateTime) -> AppResult<u64> {
        Ok(0)
    }
}

#[derive(Clone, Default)]
struct MockLockProvider {
    active_keys: Arc<Mutex<HashSet<String>>>,
    acquired_count: Arc<Mutex<usize>>,
    released_count: Arc<Mutex<usize>>,
}

impl ImportLockProvider for MockLockProvider {
    type Guard = String;

    async fn acquire_import_lock(&self, lock_key: &str, _ttl_secs: u64) -> AppResult<Self::Guard> {
        let mut keys = self.active_keys.lock().unwrap();
        if !keys.insert(lock_key.to_string()) {
            return Err(AppError::conflict(
                ErrorReason::Conflict,
                "Proses impor sedang berjalan untuk Workspace ini",
            ));
        }
        *self.acquired_count.lock().unwrap() += 1;
        Ok(lock_key.to_string())
    }

    async fn release_import_lock(&self, guard: &Self::Guard) -> AppResult<()> {
        self.active_keys.lock().unwrap().remove(guard);
        *self.released_count.lock().unwrap() += 1;
        Ok(())
    }
}

fn make_account(
    ws_id: Uuid,
    inst: &str,
    acct_type: AccountType,
    name: &str,
    num: Option<&str>,
) -> Account {
    let now = OffsetDateTime::now_utc();
    Account {
        id: Uuid::now_v7(),
        workspace_id: ws_id,
        institution_code: inst.to_string(),
        parent_account_id: None,
        name: name.to_string(),
        account_type: acct_type,
        account_number_clean: num.map(ToString::to_string),
        account_holder_name: Some("BUDI SANTOSO".to_string()),
        opening_balance: Decimal::ZERO,
        opening_balance_date: date(2026, Month::October, 1),
        cached_balance: Decimal::ZERO,
        credit_limit: None,
        notes: None,
        is_active: true,
        deleted_at: None,
        created_at: now,
        updated_at: now,
    }
}

fn writer_ctx(ws_id: Uuid, role: WorkspaceRole) -> WorkspaceAuthCtx {
    WorkspaceAuthCtx {
        user_id: Uuid::now_v7(),
        session_id: Uuid::now_v7(),
        workspace_id: ws_id,
        role,
        base_currency: "IDR".to_string(),
        correlation_id: "corr-fin-305".to_string(),
    }
}

#[tokio::test]
async fn seabank_then_bca_upload_detects_208k_self_transfer_and_all_3_shopeepay_bridges() {
    let ws_id = Uuid::now_v7();
    let ctx = writer_ctx(ws_id, WorkspaceRole::Owner);
    let store = MockImportStore::new(ws_id, UntrackedCashEwalletMode::Expense);
    let locks = MockLockProvider::default();
    let uc = StatementImportUsecase::new(
        store.clone(),
        locks.clone(),
        Arc::new(StatementParserRegistry::with_default_parsers()),
    );

    // 1. Upload SeaBank PDF FIRST (no account exists yet -> Auto-Create Account proposed!)
    let sb_res = uc
        .upload_statement(
            &ctx,
            UploadStatementInput {
                raw_bytes: build_seabank_pairing_pdf(),
                filename: "seabank_oct.pdf".to_string(),
                pdf_password: None,
                explicit_account_id: None,
            },
        )
        .await
        .expect("seabank upload staged");

    assert_eq!(sb_res.batch.account_id, None);
    let proposed = sb_res
        .proposed_account
        .as_ref()
        .expect("auto-create proposal");
    assert_eq!(proposed.institution_code, "SEABANK");
    assert_eq!(
        proposed.account_number_clean.as_deref(),
        Some("901234567890")
    );
    assert_eq!(proposed.opening_balance, Decimal::from(1_000_000));
    assert_eq!(sb_res.rows.len(), 10);

    // Verify Fee Pairing: Row #9 GoPay Top-Up (20.000) folded Row #10 Fee (1.000)!
    assert_eq!(sb_res.rows[8].amount, Decimal::from(20_000));
    assert_eq!(sb_res.rows[8].fee_amount, Decimal::from(1_000));
    assert_eq!(
        sb_res.rows[8].match_kind,
        StagingMatchKind::AdaptiveCashOrTopup
    );
    assert_eq!(sb_res.rows[8].proposed_tx_type, TransactionType::Expense);
    assert!(!sb_res.rows[8].needs_review);
    assert_eq!(sb_res.rows[9].match_kind, StagingMatchKind::FeeAttached);
    assert_eq!(
        sb_res.rows[9].resolution_action,
        StagingResolutionAction::Skip
    );

    // Verify Cash Withdrawal adaptive mode -> EXPENSE (no active Cash account)
    assert_eq!(
        sb_res.rows[1].match_kind,
        StagingMatchKind::AdaptiveCashOrTopup
    );
    assert_eq!(sb_res.rows[1].proposed_tx_type, TransactionType::Expense);

    // Verify Refund - Shopee -> REFUND_CANDIDATE
    assert_eq!(sb_res.rows[5].match_kind, StagingMatchKind::RefundCandidate);
    assert_eq!(sb_res.rows[5].proposed_tx_type, TransactionType::Refund);
    assert!(sb_res.rows[5].needs_review);

    // Verify ShopeePay Spotify subscription -> NEW_ENTRY categorized to hiburan_langganan (NOT bridge!)
    assert_eq!(sb_res.rows[7].match_kind, StagingMatchKind::NewEntry);
    assert_eq!(sb_res.rows[7].proposed_tx_type, TransactionType::Expense);
    assert!(!sb_res.rows[7].needs_review);

    // Simulate auto-creating SeaBank account & committing its staged rows into ledger
    let seabank_acct = make_account(
        ws_id,
        "SEABANK",
        AccountType::Bank,
        "SeaBank",
        Some("901234567890"),
    );
    store.add_account(seabank_acct.clone());
    store.commit_staged_rows_to_ledger(&seabank_acct, &sb_res.rows);

    let sb_208k_id = sb_res.rows[2].id;
    let sb_218k_id = sb_res.rows[3].id;
    let sb_600k_id = sb_res.rows[4].id;
    let sb_5820k_id = sb_res.rows[6].id;

    // 2. Upload BCA PDF SECOND on the same period -> verify 100% pairing accuracy!
    let bca_acct = make_account(ws_id, "BCA", AccountType::Bank, "BCA", Some("5770001234"));
    store.add_account(bca_acct.clone());

    let bca_res = uc
        .upload_statement(
            &ctx,
            UploadStatementInput {
                raw_bytes: build_bca_pairing_pdf(),
                filename: "bca_oct.pdf".to_string(),
                pdf_password: None,
                explicit_account_id: None,
            },
        )
        .await
        .expect("bca upload staged");

    assert_eq!(bca_res.batch.account_id, Some(bca_acct.id));
    assert!(bca_res.proposed_account.is_none());
    assert_eq!(bca_res.summary.cross_bank_transfer_count, 1);
    assert_eq!(bca_res.summary.transit_bridge_count, 3);
    assert_eq!(bca_res.summary.refund_candidate_count, 2);
    assert_eq!(bca_res.summary.adaptive_cash_or_topup_count, 2);

    // Row #1: 17/10 +208.000 SWITCHING CR DR 535 <-> SeaBank 16 OCT -208.000 (1-day book delta!)
    let r_208k = &bca_res.rows[0];
    assert_eq!(r_208k.match_kind, StagingMatchKind::CrossBankSelfTransfer);
    assert_eq!(r_208k.linked_existing_tx_id, Some(sb_208k_id));
    assert_eq!(r_208k.proposed_tx_type, TransactionType::Transfer);
    assert_eq!(
        r_208k.proposed_destination_account_id,
        Some(seabank_acct.id)
    );
    assert_eq!(
        r_208k.resolution_action,
        StagingResolutionAction::MergeTransfer
    );

    // Row #2: 17/10 (TANGGAL :16/10) -216.551 12208/SHOPEEPAY (no matching SeaBank inflow -> Adaptive EXPENSE!)
    let r_216k = &bca_res.rows[1];
    assert_eq!(r_216k.match_kind, StagingMatchKind::AdaptiveCashOrTopup);
    assert_eq!(r_216k.proposed_tx_type, TransactionType::Expense);
    assert_eq!(r_216k.linked_existing_tx_id, None);

    // Rows #3 & #4: Traveloka RFNDVA + RFNDVA/ADMIN -> RefundCandidate
    assert_eq!(
        bca_res.rows[2].match_kind,
        StagingMatchKind::RefundCandidate
    );
    assert_eq!(
        bca_res.rows[3].match_kind,
        StagingMatchKind::RefundCandidate
    );

    // Row #5: 21/10 -218.000 12208/SHOPEEPAY <-> SeaBank +218.000 (Transit Bridge #1!)
    assert_eq!(
        bca_res.rows[4].match_kind,
        StagingMatchKind::TransitBridgeTransfer
    );
    assert_eq!(bca_res.rows[4].linked_existing_tx_id, Some(sb_218k_id));
    assert_eq!(bca_res.rows[4].proposed_tx_type, TransactionType::Transfer);
    assert_eq!(
        bca_res.rows[4].resolution_action,
        StagingResolutionAction::MergeTransfer
    );

    // Row #6: 22/10 -600.000 12208/SHOPEEPAY <-> SeaBank +600.000 (Transit Bridge #2!)
    assert_eq!(
        bca_res.rows[5].match_kind,
        StagingMatchKind::TransitBridgeTransfer
    );
    assert_eq!(bca_res.rows[5].linked_existing_tx_id, Some(sb_600k_id));

    // Row #8: 28/10 -5.820.000 12208/SHOPEEPAY <-> SeaBank +5.820.000 (Transit Bridge #3!)
    assert_eq!(
        bca_res.rows[7].match_kind,
        StagingMatchKind::TransitBridgeTransfer
    );
    assert_eq!(bca_res.rows[7].linked_existing_tx_id, Some(sb_5820k_id));

    // Row #9: 28/10 -2.000.000 TARIKAN ATM -> Adaptive EXPENSE
    assert_eq!(
        bca_res.rows[8].match_kind,
        StagingMatchKind::AdaptiveCashOrTopup
    );
    assert_eq!(bca_res.rows[8].proposed_tx_type, TransactionType::Expense);

    // Verify distributed lock acquired & released cleanly for both uploads
    assert_eq!(*locks.acquired_count.lock().unwrap(), 2);
    assert_eq!(*locks.released_count.lock().unwrap(), 2);
    assert!(locks.active_keys.lock().unwrap().is_empty());
}

#[tokio::test]
async fn reverse_upload_order_adaptive_tracked_wallets_prompt_mode_and_exact_dedup() {
    let ws_id = Uuid::now_v7();
    let ctx = writer_ctx(ws_id, WorkspaceRole::Editor);
    let store = MockImportStore::new(ws_id, UntrackedCashEwalletMode::PromptWallet);
    let locks = MockLockProvider::default();
    let uc = StatementImportUsecase::new(
        store.clone(),
        locks,
        Arc::new(StatementParserRegistry::with_default_parsers()),
    );

    let bca_acct = make_account(ws_id, "BCA", AccountType::Bank, "BCA", Some("5770001234"));
    let sb_acct = make_account(
        ws_id,
        "SEABANK",
        AccountType::Bank,
        "SeaBank",
        Some("901234567890"),
    );
    store.add_account(bca_acct.clone());
    store.add_account(sb_acct.clone());

    // 1. Upload BCA FIRST in PromptWallet mode (no Cash/EWallet accounts yet -> needs_review = true!)
    let bca_res = uc
        .upload_statement(
            &ctx,
            UploadStatementInput {
                raw_bytes: build_bca_pairing_pdf(),
                filename: "bca_first.pdf".to_string(),
                pdf_password: None,
                explicit_account_id: None,
            },
        )
        .await
        .expect("bca first");
    assert!(
        bca_res.rows[8].needs_review,
        "PromptWallet mode flags ATM withdrawal for review"
    );
    store.commit_staged_rows_to_ledger(&bca_acct, &bca_res.rows);

    // 2. Now activate CASH & GOPAY accounts and upload SeaBank SECOND -> reverse pairing + tracked transfers!
    let cash_acct = make_account(ws_id, "CASH", AccountType::Cash, "Dompet Tunai", None);
    let gopay_acct = make_account(ws_id, "GOPAY", AccountType::Ewallet, "GoPay", None);
    store.add_account(cash_acct.clone());
    store.add_account(gopay_acct.clone());

    // Pre-seed exact fingerprint of SeaBank row #1 (Interest) to test Exact Dedup!
    let sb_bytes = build_seabank_pairing_pdf();
    let pre_parsed = StatementParserRegistry::with_default_parsers()
        .parse_and_verify(&sb_bytes, "sb.pdf", None)
        .unwrap();
    store
        .state
        .lock()
        .unwrap()
        .existing_fingerprints
        .insert((sb_acct.id, pre_parsed.rows[0].dedup_fingerprint.clone()));

    let sb_res = uc
        .upload_statement(
            &ctx,
            UploadStatementInput {
                raw_bytes: sb_bytes,
                filename: "seabank_second.pdf".to_string(),
                pdf_password: None,
                explicit_account_id: Some(sb_acct.id),
            },
        )
        .await
        .expect("seabank second");

    // Exact dedup on Row #1
    assert_eq!(sb_res.rows[0].match_kind, StagingMatchKind::ExactDuplicate);
    assert_eq!(
        sb_res.rows[0].resolution_action,
        StagingResolutionAction::Skip
    );

    // Active Cash account -> Indomaret Cash Withdrawal routes to TRANSFER -> cash_acct!
    assert_eq!(
        sb_res.rows[1].match_kind,
        StagingMatchKind::AdaptiveCashOrTopup
    );
    assert_eq!(sb_res.rows[1].proposed_tx_type, TransactionType::Transfer);
    assert_eq!(
        sb_res.rows[1].proposed_destination_account_id,
        Some(cash_acct.id)
    );

    // Reverse order: SeaBank 16 OCT -208k pairs with BCA 17/10 +208k!
    assert_eq!(
        sb_res.rows[2].match_kind,
        StagingMatchKind::CrossBankSelfTransfer
    );
    assert_eq!(
        sb_res.rows[2].linked_existing_tx_id,
        Some(bca_res.rows[0].id)
    );

    // Reverse order: all 3 SeaBank ShopeePay inflows (+218k, +600k, +5.82jt) pair with BCA VA outflows!
    assert_eq!(
        sb_res.rows[3].match_kind,
        StagingMatchKind::TransitBridgeTransfer
    );
    assert_eq!(
        sb_res.rows[4].match_kind,
        StagingMatchKind::TransitBridgeTransfer
    );
    assert_eq!(
        sb_res.rows[6].match_kind,
        StagingMatchKind::TransitBridgeTransfer
    );

    // Active GoPay account -> GoPay Top-Up routes to TRANSFER -> gopay_acct (with fee_amount = 1.000)!
    assert_eq!(sb_res.rows[8].proposed_tx_type, TransactionType::Transfer);
    assert_eq!(
        sb_res.rows[8].proposed_destination_account_id,
        Some(gopay_acct.id)
    );
    assert_eq!(sb_res.rows[8].fee_amount, Decimal::from(1_000));
}

#[tokio::test]
async fn upload_guards_enforce_rbac_duplicate_file_lock_contention_and_account_mismatch() {
    let ws_id = Uuid::now_v7();
    let owner_ctx = writer_ctx(ws_id, WorkspaceRole::Owner);
    let viewer_ctx = writer_ctx(ws_id, WorkspaceRole::Viewer);
    let store = MockImportStore::new(ws_id, UntrackedCashEwalletMode::Expense);
    let locks = MockLockProvider::default();
    let uc = StatementImportUsecase::new(
        store.clone(),
        locks.clone(),
        Arc::new(StatementParserRegistry::with_default_parsers()),
    );

    let sb_bytes = build_seabank_pairing_pdf();

    // 1. VIEWER blocked (403 InsufficientWorkspaceRole)
    let err = uc
        .upload_statement(
            &viewer_ctx,
            UploadStatementInput {
                raw_bytes: sb_bytes.clone(),
                filename: "seabank.pdf".to_string(),
                pdf_password: None,
                explicit_account_id: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ResponseCode::Forbidden);
    assert_eq!(err.reason, ErrorReason::InsufficientWorkspaceRole);

    // 2. Active distributed lock contention returns 409 Conflict
    let held_guard = locks
        .acquire_import_lock(&format!("lock:import:{ws_id}"), 30)
        .await
        .unwrap();
    let err_locked = uc
        .upload_statement(
            &owner_ctx,
            UploadStatementInput {
                raw_bytes: sb_bytes.clone(),
                filename: "seabank.pdf".to_string(),
                pdf_password: None,
                explicit_account_id: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err_locked.code, ResponseCode::Conflict);
    locks.release_import_lock(&held_guard).await.unwrap();

    // 3. Explicit account mismatch (BCA account passed for SeaBank PDF) -> 422 StatementAccountMismatch
    let bca_acct = make_account(ws_id, "BCA", AccountType::Bank, "BCA", Some("5770001234"));
    store.add_account(bca_acct.clone());
    let err_mismatch = uc
        .upload_statement(
            &owner_ctx,
            UploadStatementInput {
                raw_bytes: sb_bytes.clone(),
                filename: "seabank.pdf".to_string(),
                pdf_password: None,
                explicit_account_id: Some(bca_acct.id),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err_mismatch.code, ResponseCode::UnprocessableEntity);
    assert_eq!(err_mismatch.reason, ErrorReason::StatementAccountMismatch);
    // Lock must be released even when staging errors!
    assert!(locks.active_keys.lock().unwrap().is_empty());

    // 4. First valid upload succeeds, duplicate upload rejected with 409 StatementAlreadyImported
    uc.upload_statement(
        &owner_ctx,
        UploadStatementInput {
            raw_bytes: sb_bytes.clone(),
            filename: "seabank.pdf".to_string(),
            pdf_password: None,
            explicit_account_id: None,
        },
    )
    .await
    .expect("first upload succeeds");

    let err_dup = uc
        .upload_statement(
            &owner_ctx,
            UploadStatementInput {
                raw_bytes: sb_bytes,
                filename: "seabank_dup.pdf".to_string(),
                pdf_password: None,
                explicit_account_id: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err_dup.code, ResponseCode::Conflict);
    assert_eq!(err_dup.reason, ErrorReason::StatementAlreadyImported);
    assert!(locks.active_keys.lock().unwrap().is_empty());
}
