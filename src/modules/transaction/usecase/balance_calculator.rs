//! Pure, deterministic ledger balance delta calculator.
//! Uses `BTreeMap<Uuid, Decimal>` so every row-lock list (`lock_account_ids_sorted`) and balance
//! delta vector is strictly ordered by ascending `account_id`, eliminating PostgreSQL deadlocks
//! when concurrent bidirectional transfers (`A -> B` and `B -> A`) execute simultaneously.

use std::collections::{BTreeMap, BTreeSet};

use rust_decimal::Decimal;
use uuid::Uuid;

use crate::{
    domain::transaction::{AdjustmentDirection, Transaction, TransactionStatus, TransactionType},
    modules::transaction::ports::{AccountDelta, BalanceMutationPlan},
};

#[derive(Debug, Clone, Copy)]
pub struct BalanceSpec {
    pub tx_type: TransactionType,
    pub status: TransactionStatus,
    pub account_id: Uuid,
    pub destination_account_id: Option<Uuid>,
    pub amount: Decimal,
    pub fee_amount: Decimal,
    pub adjustment_direction: Option<AdjustmentDirection>,
}

impl From<&Transaction> for BalanceSpec {
    fn from(tx: &Transaction) -> Self {
        Self {
            tx_type: tx.tx_type,
            status: tx.status,
            account_id: tx.account_id,
            destination_account_id: tx.destination_account_id,
            amount: tx.amount,
            fee_amount: tx.fee_amount,
            adjustment_direction: tx.adjustment_direction,
        }
    }
}

/// Computes the signed per-account balance effect of a single transaction state.
/// Non-completed (`PENDING`, `VOIDED`) transactions have zero balance effect.
#[must_use]
pub fn compute_signed_effects(spec: &BalanceSpec) -> BTreeMap<Uuid, Decimal> {
    let mut effects = BTreeMap::new();
    if !spec.status.affects_balance() {
        return effects;
    }

    match spec.tx_type {
        TransactionType::Income | TransactionType::Refund => {
            effects.insert(spec.account_id, spec.amount);
        }
        TransactionType::Expense => {
            effects.insert(spec.account_id, -spec.amount);
        }
        TransactionType::Transfer => {
            // Source account pays principal + transfer fee; destination receives principal
            effects.insert(spec.account_id, -(spec.amount + spec.fee_amount));
            if let Some(dst_id) = spec.destination_account_id {
                *effects.entry(dst_id).or_insert(Decimal::ZERO) += spec.amount;
            }
        }
        TransactionType::BalanceAdjustment => {
            let signed = match spec.adjustment_direction {
                Some(AdjustmentDirection::Inflow) => spec.amount,
                Some(AdjustmentDirection::Outflow) => -spec.amount,
                None => Decimal::ZERO,
            };
            if !signed.is_zero() {
                effects.insert(spec.account_id, signed);
            }
        }
    }

    effects
}

fn collect_touched_accounts(specs: &[&BalanceSpec]) -> Vec<Uuid> {
    let mut set = BTreeSet::new();
    for spec in specs {
        set.insert(spec.account_id);
        if let Some(dst_id) = spec.destination_account_id {
            set.insert(dst_id);
        }
    }
    set.into_iter().collect()
}

fn to_sorted_deltas(map: BTreeMap<Uuid, Decimal>) -> Vec<AccountDelta> {
    map.into_iter()
        .filter(|(_, delta)| !delta.is_zero())
        .map(|(account_id, delta)| AccountDelta { account_id, delta })
        .collect()
}

/// Builds a deadlock-free lock + balance update plan for creating a new transaction.
#[must_use]
pub fn plan_create(spec: &BalanceSpec) -> BalanceMutationPlan {
    BalanceMutationPlan {
        lock_account_ids_sorted: collect_touched_accounts(&[spec]),
        deltas: to_sorted_deltas(compute_signed_effects(spec)),
    }
}

/// Builds a deadlock-free lock + net balance delta plan for editing an existing transaction.
/// Reverses `old_spec` effects and applies `new_spec` effects atomically in a single net pass.
#[must_use]
pub fn plan_update(old_spec: &BalanceSpec, new_spec: &BalanceSpec) -> BalanceMutationPlan {
    let old_effects = compute_signed_effects(old_spec);
    let new_effects = compute_signed_effects(new_spec);

    let mut net: BTreeMap<Uuid, Decimal> = new_effects;
    for (account_id, old_delta) in old_effects {
        *net.entry(account_id).or_insert(Decimal::ZERO) -= old_delta;
    }

    BalanceMutationPlan {
        lock_account_ids_sorted: collect_touched_accounts(&[old_spec, new_spec]),
        deltas: to_sorted_deltas(net),
    }
}

/// Builds a deadlock-free lock + reverse balance delta plan for soft-deleting a transaction.
#[must_use]
pub fn plan_delete(old_spec: &BalanceSpec) -> BalanceMutationPlan {
    let reversed = compute_signed_effects(old_spec)
        .into_iter()
        .map(|(account_id, delta)| (account_id, -delta))
        .collect();

    BalanceMutationPlan {
        lock_account_ids_sorted: collect_touched_accounts(&[old_spec]),
        deltas: to_sorted_deltas(reversed),
    }
}
