//! Smart 3-Layer Statement Pairing & Adaptive Routing Engine (`FIN-305`).
//!
//! Pure deterministic reconciliation logic (zero DB, zero HTTP, zero LLM calls):
//! 1. **Exact Dedup**: Existing `dedup_fingerprint` on the same account -> `EXACT_DUPLICATE` + `SKIP`.
//! 2. **Fee Pairing**: Adjacent `Fee` row (e.g. `Rp 1.000` right beneath `GoPay Top Up`) folds into
//!    parent row's `fee_amount` and marks the fee line `FEE_ATTACHED` + `SKIP`.
//! 3. **Direct Cross-Bank Self-Transfer (`±2 days`)**: Matches opposite-direction transfers of the
//!    exact same amount across two accounts of the same Workspace using switching bank codes
//!    (`535`, `014`, `008`, `542`), account numbers, or holder names -> `CROSS_BANK_SELF_TRANSFER` +
//!    `MERGE_TRANSFER` pointing to `linked_existing_tx_id`.
//! 4. **E-Wallet Transit Bridge (`<= 24 hours` / `<= 1 day`)**: Detects `Bank A -> E-Wallet VA
//!    (12208/SHOPEEPAY, 70001/GOPAY, ...)` paired with equal-amount inflow from that e-wallet on
//!    `Bank B` in either upload order -> `TRANSIT_BRIDGE_TRANSFER` + `MERGE_TRANSFER`.
//! 5. **Refund Candidate & Adaptive Cash/Top-Up Routing**: Flags `REFUND`/`RFNDVA`, routes cash
//!    withdrawals & e-wallet top-ups to `TRANSFER` when an active `CASH`/`EWALLET` account exists,
//!    or adaptively to `EXPENSE` according to `workspace_settings.untracked_cash_ewallet_mode`.
//! 6. **Deterministic Rule Engine**: Classifies remaining rows via workspace rules -> global
//!    Indonesian merchant dictionary -> `Belum Dikategorikan` (`needs_review = true`).

use std::collections::{HashMap, HashSet};

use rust_decimal::Decimal;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    domain::{
        account::{Account, AccountType},
        category::{CategorizationRule, Category, RuleDirection},
        common::{GlobalMerchantRule, Institution},
        statement_import::{
            ExistingTransactionCandidate, ImportStagingRow, StagingMatchKind,
            StagingResolutionAction, StatementDirection, VerifiedStatement, VerifiedStatementRow,
        },
        transaction::TransactionType,
        workspace::{UntrackedCashEwalletMode, WorkspaceSettings},
    },
    modules::category::usecase::evaluate_rules::evaluate_description,
};

/// Maximum calendar-day separation allowed for Direct Cross-Bank Self-Transfer pairing (`±2 days`).
const CROSS_BANK_MAX_DAY_GAP: i64 = 2;

/// Maximum calendar-day separation allowed for E-Wallet Transit Bridge pairing (`<= 24 hours` / `<= 1 day`).
const TRANSIT_BRIDGE_MAX_DAY_GAP: i64 = 1;

/// Read-only context bundle supplied to [`build_staging_rows`].
pub struct PairingContext<'a> {
    pub workspace_id: Uuid,
    pub batch_id: Uuid,
    pub target_account_id: Option<Uuid>,
    pub statement: &'a VerifiedStatement,
    pub workspace_accounts: &'a [Account],
    pub institutions: &'a [Institution],
    pub settings: &'a WorkspaceSettings,
    pub categories: &'a [Category],
    pub workspace_rules: &'a [CategorizationRule],
    pub global_rules: &'a [GlobalMerchantRule],
    pub existing_fingerprints: &'a HashSet<String>,
    pub pairing_candidates: &'a [ExistingTransactionCandidate],
    pub now: OffsetDateTime,
}

/// Transform verified statement rows into reconciled `ImportStagingRow` records ready for preview
/// and atomic `UNNEST` commit.
#[must_use]
pub fn build_staging_rows(ctx: &PairingContext<'_>) -> Vec<ImportStagingRow> {
    let inst_lookup = build_institution_lookup(ctx.institutions);
    let current_inst_upper = ctx
        .statement
        .statement
        .institution_code
        .to_ascii_uppercase();
    let current_switching = inst_lookup.code_to_switching.get(&current_inst_upper);
    let current_acct_num = ctx.statement.statement.account_number.as_deref();
    let current_holder_upper = ctx
        .statement
        .statement
        .holder_name
        .as_deref()
        .map(|s| s.trim().to_ascii_uppercase());

    let mut used_candidates: HashSet<Uuid> = HashSet::new();
    let mut staging_rows: Vec<ImportStagingRow> = Vec::with_capacity(ctx.statement.rows.len());

    for verified_row in &ctx.statement.rows {
        let row = &verified_row.row;
        let row_index = i32::try_from(row.row_index).unwrap_or(i32::MAX);

        // Step A: Fold adjacent fee row (`Fee Rp 1.000` right beneath transfer/top-up) into parent.
        if is_adjacent_fee_row(verified_row, staging_rows.last()) {
            if let Some(parent) = staging_rows.last_mut() {
                parent.fee_amount += row.amount;
            }
            staging_rows.push(make_staging_row(
                ctx,
                verified_row,
                row_index,
                RowClassification {
                    match_kind: StagingMatchKind::FeeAttached,
                    linked_existing_tx_id: None,
                    proposed_tx_type: TransactionType::Expense,
                    proposed_destination_account_id: None,
                    proposed_category_id: None,
                    needs_review: false,
                    resolution_action: StagingResolutionAction::Skip,
                    is_micro_interest: false,
                },
            ));
            continue;
        }

        // Step B (Layer 1): Exact Dedup against committed ledger fingerprints.
        if ctx
            .existing_fingerprints
            .contains(&verified_row.dedup_fingerprint)
        {
            let default_type = default_tx_type(row.direction);
            staging_rows.push(make_staging_row(
                ctx,
                verified_row,
                row_index,
                RowClassification {
                    match_kind: StagingMatchKind::ExactDuplicate,
                    linked_existing_tx_id: None,
                    proposed_tx_type: default_type,
                    proposed_destination_account_id: None,
                    proposed_category_id: None,
                    needs_review: false,
                    resolution_action: StagingResolutionAction::Skip,
                    is_micro_interest: row.is_micro_interest,
                },
            ));
            continue;
        }

        // Pre-detect whether this row routes through an e-wallet (`12208/SHOPEEPAY`, `GoPay`, etc.).
        let row_wallet = detect_ewallet_code_for_row(verified_row, &inst_lookup);

        // Step C (Layer 2A): Direct Cross-Bank Self-Transfer (`±2 days`, non-ewallet direct legs).
        if row_wallet.is_none() {
            if let Some(cand) = find_direct_cross_bank_match(
                verified_row,
                ctx.target_account_id,
                &current_inst_upper,
                current_switching.map(String::as_str),
                current_acct_num,
                current_holder_upper.as_deref(),
                ctx.pairing_candidates,
                &inst_lookup,
                &used_candidates,
            ) {
                used_candidates.insert(cand.id);
                staging_rows.push(make_staging_row(
                    ctx,
                    verified_row,
                    row_index,
                    RowClassification {
                        match_kind: StagingMatchKind::CrossBankSelfTransfer,
                        linked_existing_tx_id: Some(cand.id),
                        proposed_tx_type: TransactionType::Transfer,
                        proposed_destination_account_id: Some(cand.account_id),
                        proposed_category_id: None,
                        needs_review: false,
                        resolution_action: StagingResolutionAction::MergeTransfer,
                        is_micro_interest: false,
                    },
                ));
                continue;
            }
        }

        // Step D (Layer 2B): E-Wallet Transit Bridge (`<= 24 hours` / `<= 1 day`, both upload orders).
        if let Some(wallet_code) = row_wallet.as_deref() {
            if let Some(cand) = find_transit_bridge_match(
                verified_row,
                wallet_code,
                ctx.target_account_id,
                ctx.pairing_candidates,
                &inst_lookup,
                &used_candidates,
            ) {
                used_candidates.insert(cand.id);
                staging_rows.push(make_staging_row(
                    ctx,
                    verified_row,
                    row_index,
                    RowClassification {
                        match_kind: StagingMatchKind::TransitBridgeTransfer,
                        linked_existing_tx_id: Some(cand.id),
                        proposed_tx_type: TransactionType::Transfer,
                        proposed_destination_account_id: Some(cand.account_id),
                        proposed_category_id: None,
                        needs_review: false,
                        resolution_action: StagingResolutionAction::MergeTransfer,
                        is_micro_interest: false,
                    },
                ));
                continue;
            }
        }

        // Step E (Layer 3A): Refund Candidate (`Refund - Shopee`, `RFNDVA`, `RFNDVA/ADMIN`).
        if is_refund_candidate(verified_row) {
            let eval = evaluate_row_with_rules(verified_row, ctx);
            staging_rows.push(make_staging_row(
                ctx,
                verified_row,
                row_index,
                RowClassification {
                    match_kind: StagingMatchKind::RefundCandidate,
                    linked_existing_tx_id: None,
                    proposed_tx_type: TransactionType::Refund,
                    proposed_destination_account_id: None,
                    proposed_category_id: eval.category_id,
                    needs_review: true,
                    resolution_action: StagingResolutionAction::Import,
                    is_micro_interest: false,
                },
            ));
            continue;
        }

        // Step F (Layer 3B): Adaptive Cash Withdrawal & E-Wallet Top-Up Routing.
        if let Some(adaptive) =
            classify_adaptive_cash_or_topup(verified_row, row_wallet.as_deref(), ctx)
        {
            staging_rows.push(make_staging_row(ctx, verified_row, row_index, adaptive));
            continue;
        }

        // Step G (Layer 3C): Standard Entry classified via Deterministic Rule Engine.
        let eval = evaluate_row_with_rules(verified_row, ctx);
        let proposed_tx_type = eval
            .suggested_tx_type
            .as_deref()
            .and_then(TransactionType::parse)
            .filter(|t| *t != TransactionType::Transfer)
            .unwrap_or_else(|| default_tx_type(row.direction));

        staging_rows.push(make_staging_row(
            ctx,
            verified_row,
            row_index,
            RowClassification {
                match_kind: StagingMatchKind::NewEntry,
                linked_existing_tx_id: None,
                proposed_tx_type,
                proposed_destination_account_id: None,
                proposed_category_id: eval.category_id,
                needs_review: eval.needs_category_review,
                resolution_action: StagingResolutionAction::Import,
                is_micro_interest: row.is_micro_interest || eval.is_micro_interest,
            },
        ));
    }

    staging_rows
}

struct RowClassification {
    match_kind: StagingMatchKind,
    linked_existing_tx_id: Option<Uuid>,
    proposed_tx_type: TransactionType,
    proposed_destination_account_id: Option<Uuid>,
    proposed_category_id: Option<Uuid>,
    needs_review: bool,
    resolution_action: StagingResolutionAction,
    is_micro_interest: bool,
}

fn make_staging_row(
    ctx: &PairingContext<'_>,
    vr: &VerifiedStatementRow,
    row_index: i32,
    cls: RowClassification,
) -> ImportStagingRow {
    let r = &vr.row;
    ImportStagingRow {
        id: Uuid::now_v7(),
        workspace_id: ctx.workspace_id,
        batch_id: ctx.batch_id,
        row_index,
        transaction_date: r.transaction_date,
        posted_date: r.posted_date,
        direction: r.direction,
        amount: r.amount,
        fee_amount: Decimal::ZERO,
        statement_end_balance: r.statement_end_balance,
        computed_end_balance: vr.computed_end_balance,
        raw_description: r.raw_description.clone(),
        cleaned_description: r.cleaned_description.clone(),
        counterparty_name: r.counterparty_name.clone(),
        counterparty_bank: r.counterparty_bank.clone(),
        counterparty_account: r.counterparty_account.clone(),
        sub_type: r.sub_type.clone(),
        notes: r.notes.clone(),
        is_micro_interest: cls.is_micro_interest,
        dedup_fingerprint: vr.dedup_fingerprint.clone(),
        match_kind: cls.match_kind,
        linked_existing_tx_id: cls.linked_existing_tx_id,
        proposed_tx_type: cls.proposed_tx_type,
        proposed_destination_account_id: cls.proposed_destination_account_id,
        proposed_category_id: cls.proposed_category_id,
        needs_review: cls.needs_review,
        resolution_action: cls.resolution_action,
        save_as_rule: false,
        created_at: ctx.now,
        updated_at: ctx.now,
    }
}

const fn default_tx_type(dir: StatementDirection) -> TransactionType {
    match dir {
        StatementDirection::Incoming => TransactionType::Income,
        StatementDirection::Outgoing => TransactionType::Expense,
    }
}

/// Detect whether `verified_row` is an adjacent bank transfer/top-up fee line sitting directly
/// beneath its parent outgoing transfer/top-up on the exact same date.
fn is_adjacent_fee_row(
    verified_row: &VerifiedStatementRow,
    prev_staging: Option<&ImportStagingRow>,
) -> bool {
    let Some(prev) = prev_staging else {
        return false;
    };
    let row = &verified_row.row;
    if row.direction != StatementDirection::Outgoing
        || prev.direction != StatementDirection::Outgoing
        || row.transaction_date != prev.transaction_date
        || prev.resolution_action == StagingResolutionAction::Skip
        || row.amount > prev.amount
    {
        return false;
    }

    let clean_upper = row.cleaned_description.trim().to_ascii_uppercase();
    let is_fee_label = clean_upper == "FEE"
        || clean_upper.starts_with("BIAYA TRANSFER")
        || clean_upper.starts_with("BIAYA TOP UP")
        || clean_upper.starts_with("ADMIN FEE");

    let parent_is_transfer_or_topup = prev.sub_type.as_deref().is_some_and(|st| {
        let u = st.to_ascii_uppercase();
        u.contains("TRANSFER") || u.contains("TOP UP")
    });

    is_fee_label && parent_is_transfer_or_topup
}

struct InstitutionLookup {
    code_to_switching: HashMap<String, String>,
    switching_to_code: HashMap<String, String>,
    va_prefix_to_ewallet: Vec<(String, String)>,
    alias_to_ewallet: Vec<(String, String)>,
}

fn build_institution_lookup(institutions: &[Institution]) -> InstitutionLookup {
    let mut code_to_switching = HashMap::new();
    let mut switching_to_code = HashMap::new();
    let mut va_prefix_to_ewallet = Vec::new();
    let mut alias_to_ewallet = Vec::new();

    // Built-in Indonesian baseline fallbacks (augmented/overridden by DB `institutions` rows).
    for (code, sw) in [
        ("SEABANK", "535"),
        ("BCA", "014"),
        ("MANDIRI", "008"),
        ("JAGO", "542"),
        ("BRI", "002"),
        ("BNI", "009"),
        ("BLU", "501"),
        ("BSI", "451"),
        ("CIMB", "022"),
        ("PERMATA", "013"),
    ] {
        code_to_switching.insert(code.to_string(), sw.to_string());
        switching_to_code.insert(sw.to_string(), code.to_string());
    }
    for (prefix, wallet) in [
        ("12208", "SHOPEEPAY"),
        ("893", "SHOPEEPAY"),
        ("70001", "GOPAY"),
        ("60737", "GOPAY"),
        ("39358", "OVO"),
        ("60001", "OVO"),
        ("3901", "DANA"),
        ("89508", "DANA"),
    ] {
        va_prefix_to_ewallet.push((prefix.to_string(), wallet.to_string()));
    }
    for (alias, wallet) in [
        ("SHOPEEPAY", "SHOPEEPAY"),
        ("GOPAY", "GOPAY"),
        ("OVO", "OVO"),
        ("DANA", "DANA"),
    ] {
        alias_to_ewallet.push((alias.to_string(), wallet.to_string()));
    }

    for inst in institutions {
        let code_u = inst.code.trim().to_ascii_uppercase();
        if let Some(sw) = inst.switching_bank_code.as_deref() {
            let sw_clean = sw.trim().to_string();
            code_to_switching.insert(code_u.clone(), sw_clean.clone());
            switching_to_code.insert(sw_clean, code_u.clone());
        }
        if inst.kind == crate::domain::common::InstitutionKind::Ewallet {
            if let Some(obj) = inst.va_routing_rules.as_object() {
                for (k, v) in obj {
                    if let Some(arr) = v.as_array() {
                        for item in arr.iter().filter_map(|x| x.as_str()) {
                            let val_u = item.trim().to_ascii_uppercase();
                            if val_u.is_empty() {
                                continue;
                            }
                            if k.to_ascii_uppercase().contains("VA_PREFIX") {
                                va_prefix_to_ewallet.push((val_u, code_u.clone()));
                            } else if k.eq_ignore_ascii_case("aliases") {
                                alias_to_ewallet.push((val_u, code_u.clone()));
                            }
                        }
                    }
                }
            }
        }
    }

    InstitutionLookup {
        code_to_switching,
        switching_to_code,
        va_prefix_to_ewallet,
        alias_to_ewallet,
    }
}

fn candidate_flow_direction(tx_type: TransactionType) -> Option<StatementDirection> {
    match tx_type {
        TransactionType::Income => Some(StatementDirection::Incoming),
        TransactionType::Expense => Some(StatementDirection::Outgoing),
        TransactionType::Transfer
        | TransactionType::Refund
        | TransactionType::BalanceAdjustment => None,
    }
}

fn min_day_distance(a_tx: Date, a_post: Option<Date>, b_tx: Date, b_post: Option<Date>) -> i64 {
    let a_dates = [Some(a_tx), a_post];
    let b_dates = [Some(b_tx), b_post];
    let mut best = i64::MAX;
    for da in a_dates.into_iter().flatten() {
        for db in b_dates.into_iter().flatten() {
            let gap = (da - db).whole_days().abs();
            if gap < best {
                best = gap;
            }
        }
    }
    best
}

fn resolve_bank_code(raw: &str, lookup: &InstitutionLookup) -> String {
    let upper = raw.trim().to_ascii_uppercase();
    lookup
        .switching_to_code
        .get(&upper)
        .cloned()
        .unwrap_or(upper)
}

fn is_compatible_pairing_candidate(
    vr: &VerifiedStatementRow,
    cand: &ExistingTransactionCandidate,
    target_account_id: Option<Uuid>,
    used: &HashSet<Uuid>,
    max_day_gap: i64,
) -> bool {
    let row = &vr.row;
    if used.contains(&cand.id) || Some(cand.account_id) == target_account_id {
        return false;
    }
    if cand.amount != row.amount {
        return false;
    }
    let Some(cand_dir) = candidate_flow_direction(cand.tx_type) else {
        return false;
    };
    if cand_dir == row.direction {
        return false;
    }
    min_day_distance(
        row.transaction_date,
        row.posted_date,
        cand.transaction_date,
        cand.posted_date,
    ) <= max_day_gap
}

#[allow(clippy::too_many_arguments)]
fn find_direct_cross_bank_match<'a>(
    vr: &VerifiedStatementRow,
    target_account_id: Option<Uuid>,
    current_inst_upper: &str,
    current_switching: Option<&str>,
    current_acct_num: Option<&str>,
    current_holder_upper: Option<&str>,
    candidates: &'a [ExistingTransactionCandidate],
    lookup: &InstitutionLookup,
    used: &HashSet<Uuid>,
) -> Option<&'a ExistingTransactionCandidate> {
    let row = &vr.row;
    let row_raw_upper = row.raw_description.to_ascii_uppercase();
    let row_cp_bank_resolved = row
        .counterparty_bank
        .as_deref()
        .map(|b| resolve_bank_code(b, lookup));

    candidates.iter().find(|cand| {
        if !is_compatible_pairing_candidate(
            vr,
            cand,
            target_account_id,
            used,
            CROSS_BANK_MAX_DAY_GAP,
        ) {
            return false;
        }

        let cand_inst_upper = cand.institution_code.to_ascii_uppercase();
        let cand_raw_upper = cand
            .raw_bank_description
            .as_deref()
            .unwrap_or(&cand.description)
            .to_ascii_uppercase();

        // Skip candidates that clearly belong to an e-wallet transit leg (handled in Layer 2B).
        if detect_ewallet_from_text(&cand_raw_upper, None, Some(&cand.description), lookup)
            .is_some()
        {
            return false;
        }

        // Signal 1: Exact account number cross-reference in either direction.
        let acct_match = matches!(
            (
                row.counterparty_account.as_deref(),
                cand.account_number_clean.as_deref(),
            ),
            (Some(a), Some(b)) if a == b
        ) || current_acct_num
            .is_some_and(|num| !num.is_empty() && cand_raw_upper.contains(num))
            || cand
                .account_number_clean
                .as_deref()
                .is_some_and(|num| !num.is_empty() && row_raw_upper.contains(num));

        // Signal 2: Switching code or institution name cross-reference (`DR 535` <-> `SEABANK`, `BCA 577...`).
        let bank_match = row_cp_bank_resolved.as_deref() == Some(cand_inst_upper.as_str())
            || cand_raw_upper.contains(current_inst_upper)
            || current_switching.is_some_and(|sw| cand_raw_upper.contains(sw));

        // Signal 3: Both legs are transfer-like and explicitly name the workspace holder as counterparty.
        let holder_match = current_holder_upper.is_some_and(|h| {
            !h.is_empty() && row_raw_upper.contains(h) && cand_raw_upper.contains(h)
        });

        let row_is_transfer = is_transfer_like(&row_raw_upper, row.sub_type.as_deref());
        let cand_is_transfer = is_transfer_like(&cand_raw_upper, None);

        acct_match
            || (bank_match && (row_is_transfer || cand_is_transfer))
            || (holder_match && row_is_transfer && cand_is_transfer)
    })
}

fn is_transfer_like(raw_upper: &str, sub_type: Option<&str>) -> bool {
    sub_type.is_some_and(|s| {
        let u = s.to_ascii_uppercase();
        u.contains("TRANSFER")
            || u.contains("SWITCHING")
            || u.contains("BI-FAST")
            || u.contains("TRSF")
    }) || raw_upper.contains("TRANSFER")
        || raw_upper.contains("SWITCHING")
        || raw_upper.contains("BI-FAST")
        || raw_upper.contains("TRSF E-BANKING")
        || raw_upper.contains("PINDAH DANA")
}

fn detect_ewallet_from_text(
    text_upper: &str,
    cp_bank: Option<&str>,
    cp_name: Option<&str>,
    lookup: &InstitutionLookup,
) -> Option<String> {
    if let Some(bank) = cp_bank {
        let b_up = bank.trim().to_ascii_uppercase();
        if let Some((_, wallet)) = lookup.va_prefix_to_ewallet.iter().find(|(p, _)| *p == b_up) {
            return Some(wallet.clone());
        }
        if let Some((_, wallet)) = lookup
            .alias_to_ewallet
            .iter()
            .find(|(a, _)| b_up.contains(a))
        {
            return Some(wallet.clone());
        }
    }
    if let Some(name) = cp_name {
        let n_up = name.trim().to_ascii_uppercase();
        if let Some((_, wallet)) = lookup
            .alias_to_ewallet
            .iter()
            .find(|(a, _)| n_up.contains(a))
        {
            return Some(wallet.clone());
        }
    }
    for (prefix, wallet) in &lookup.va_prefix_to_ewallet {
        if text_upper.contains(&format!("{prefix}/")) {
            return Some(wallet.clone());
        }
    }
    for (alias, wallet) in &lookup.alias_to_ewallet {
        // Avoid matching pure Shopee marketplace purchases (`Shopee` != `ShopeePay`).
        if text_upper.contains(alias) {
            return Some(wallet.clone());
        }
    }
    None
}

fn detect_ewallet_code_for_row(
    vr: &VerifiedStatementRow,
    lookup: &InstitutionLookup,
) -> Option<String> {
    let r = &vr.row;
    let upper = r.raw_description.to_ascii_uppercase();
    // Do NOT misclassify ShopeePay QRIS/Spotify merchant payments (`Payment` + note) as transit bridges!
    if r.sub_type
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("Payment"))
    {
        return None;
    }
    detect_ewallet_from_text(
        &upper,
        r.counterparty_bank.as_deref(),
        r.counterparty_name.as_deref(),
        lookup,
    )
}

fn find_transit_bridge_match<'a>(
    vr: &VerifiedStatementRow,
    wallet_code: &str,
    target_account_id: Option<Uuid>,
    candidates: &'a [ExistingTransactionCandidate],
    lookup: &InstitutionLookup,
    used: &HashSet<Uuid>,
) -> Option<&'a ExistingTransactionCandidate> {
    candidates.iter().find(|cand| {
        if !is_compatible_pairing_candidate(
            vr,
            cand,
            target_account_id,
            used,
            TRANSIT_BRIDGE_MAX_DAY_GAP,
        ) {
            return false;
        }

        let cand_text = cand
            .raw_bank_description
            .as_deref()
            .unwrap_or(&cand.description)
            .to_ascii_uppercase();
        let cand_wallet =
            detect_ewallet_from_text(&cand_text, None, Some(&cand.description), lookup);
        cand_wallet.as_deref() == Some(wallet_code)
    })
}

fn is_refund_candidate(vr: &VerifiedStatementRow) -> bool {
    let r = &vr.row;
    if r.direction != StatementDirection::Incoming {
        return false;
    }
    let upper = r.raw_description.to_ascii_uppercase();
    r.sub_type.as_deref().is_some_and(|s| {
        s.to_ascii_uppercase().starts_with("RFNDVA") || s.eq_ignore_ascii_case("Refund")
    }) || upper.contains("RFNDVA")
        || upper.contains("REFUND -")
}

fn is_cash_withdrawal(vr: &VerifiedStatementRow) -> bool {
    let r = &vr.row;
    if r.direction != StatementDirection::Outgoing {
        return false;
    }
    let upper = r.raw_description.to_ascii_uppercase();
    r.sub_type.as_deref().is_some_and(|s| {
        let u = s.to_ascii_uppercase();
        u.contains("CASH WITHDRAWAL") || u.contains("TARIK TUNAI")
    }) || upper.contains("TARIKAN ATM")
        || upper.contains("CASH WITHDRAWAL")
        || upper.contains("TARIK TUNAI")
}

fn classify_adaptive_cash_or_topup(
    vr: &VerifiedStatementRow,
    row_wallet: Option<&str>,
    ctx: &PairingContext<'_>,
) -> Option<RowClassification> {
    if vr.row.direction != StatementDirection::Outgoing {
        return None;
    }

    let is_cash = is_cash_withdrawal(vr);
    let is_topup = !is_cash
        && (row_wallet.is_some()
            || vr
                .row
                .sub_type
                .as_deref()
                .is_some_and(|s| s.to_ascii_uppercase().starts_with("TOP UP")));

    if !is_cash && !is_topup {
        return None;
    }

    // Check if the workspace tracks an active destination Cash or matching E-Wallet account.
    let active_dest = if is_cash {
        ctx.workspace_accounts.iter().find(|a| {
            a.is_active
                && a.deleted_at.is_none()
                && a.account_type == AccountType::Cash
                && Some(a.id) != ctx.target_account_id
        })
    } else {
        ctx.workspace_accounts.iter().find(|a| {
            a.is_active
                && a.deleted_at.is_none()
                && a.account_type == AccountType::Ewallet
                && Some(a.id) != ctx.target_account_id
                && row_wallet.is_some_and(|w| a.institution_code.eq_ignore_ascii_case(w))
        })
    };

    if let Some(dest) = active_dest {
        return Some(RowClassification {
            match_kind: StagingMatchKind::AdaptiveCashOrTopup,
            linked_existing_tx_id: None,
            proposed_tx_type: TransactionType::Transfer,
            proposed_destination_account_id: Some(dest.id),
            proposed_category_id: None,
            needs_review: false,
            resolution_action: StagingResolutionAction::Import,
            is_micro_interest: false,
        });
    }

    // No tracked Cash/E-Wallet account -> apply Workspace Adaptive Mode (`EXPENSE` vs `PROMPT_WALLET`).
    let eval = evaluate_row_with_rules(vr, ctx);
    let needs_review = match ctx.settings.untracked_cash_ewallet_mode {
        UntrackedCashEwalletMode::Expense => false,
        UntrackedCashEwalletMode::PromptWallet => true,
    };

    Some(RowClassification {
        match_kind: StagingMatchKind::AdaptiveCashOrTopup,
        linked_existing_tx_id: None,
        proposed_tx_type: TransactionType::Expense,
        proposed_destination_account_id: None,
        proposed_category_id: eval.category_id,
        needs_review,
        resolution_action: StagingResolutionAction::Import,
        is_micro_interest: false,
    })
}

fn evaluate_row_with_rules(
    vr: &VerifiedStatementRow,
    ctx: &PairingContext<'_>,
) -> crate::domain::category::RuleEvaluationResult {
    let dir = match vr.row.direction {
        StatementDirection::Incoming => RuleDirection::Incoming,
        StatementDirection::Outgoing => RuleDirection::Outgoing,
    };
    let combined = if vr.row.cleaned_description == vr.row.raw_description {
        vr.row.raw_description.clone()
    } else {
        format!("{} {}", vr.row.cleaned_description, vr.row.raw_description)
    };
    evaluate_description(
        &combined,
        dir,
        ctx.workspace_rules,
        ctx.global_rules,
        ctx.categories,
    )
}
