use std::collections::{HashMap, HashSet};

use rust_decimal::Decimal;
use time::{Date, Duration};

use super::BillUsecase;
use crate::domain::bill::{
    matches_bill_pattern, normalize_subscription_merchant, RecurringBill,
    ShadowSubscriptionCandidate, ShadowSubscriptionsResponse,
};
use crate::domain::common::WorkspaceAuthCtx;
use crate::modules::bill::ports::{BillExpenseSample, BillStore};
use crate::pkg::constants::SHADOW_SUBSCRIPTION_LOOKBACK_DAYS;
use crate::pkg::error::AppResult;
use crate::pkg::time::calendar::today_wib;

impl<R: BillStore> BillUsecase<R> {
    pub async fn detect_subscriptions(
        &self,
        ctx: &WorkspaceAuthCtx,
    ) -> AppResult<ShadowSubscriptionsResponse> {
        self.detect_subscriptions_as_of(ctx, today_wib()).await
    }

    pub async fn detect_subscriptions_as_of(
        &self,
        ctx: &WorkspaceAuthCtx,
        as_of: Date,
    ) -> AppResult<ShadowSubscriptionsResponse> {
        // 1. Load active recurring bills and 6-month historical completed EXPENSE transactions.
        let date_from = as_of - Duration::days(SHADOW_SUBSCRIPTION_LOOKBACK_DAYS);
        let active_bills = self.repo.list_bills(ctx.workspace_id, false).await?;
        let history = self
            .repo
            .list_completed_expenses_in_range(ctx.workspace_id, date_from, as_of)
            .await?;

        // 2. Group historical charges by normalized merchant signature.
        let mut grouped: HashMap<String, Vec<&BillExpenseSample>> = HashMap::new();
        for tx in &history {
            let merchant_key = normalize_subscription_merchant(&tx.description);
            if merchant_key.len() < 3 {
                continue;
            }
            grouped.entry(merchant_key).or_default().push(tx);
        }

        // 3. Identify monthly recurring cadence (>= 2 distinct months, ~24..=40 day interval) & price hikes.
        let mut candidates = Vec::new();
        let mut shadow_count: usize = 0;
        let mut price_hike_count: usize = 0;
        let mut estimated_monthly_shadow_spend = Decimal::ZERO;

        for (merchant_key, mut txs) in grouped {
            txs.sort_by_key(|t| t.transaction_date);
            let distinct_months: HashSet<(i32, u8)> = txs
                .iter()
                .map(|t| {
                    (
                        t.transaction_date.year(),
                        u8::from(t.transaction_date.month()),
                    )
                })
                .collect();

            if txs.len() < 2 || distinct_months.len() < 2 {
                continue;
            }

            let Some(avg_interval) = average_positive_interval_days(&txs) else {
                continue;
            };
            if !(24..=40).contains(&avg_interval) {
                continue;
            }

            let Some(&latest) = txs.last() else {
                continue;
            };
            let previous = txs[txs.len() - 2];

            // Require reasonably consistent recurring amount (reject erratic grocery/dining spend > 50% swing).
            if !is_plausible_subscription_amount(previous.amount, latest.amount) {
                continue;
            }

            let sum_amount: Decimal = txs.iter().map(|t| t.amount).sum();
            let average_amount =
                (sum_amount / Decimal::from(u64::try_from(txs.len()).unwrap_or(1))).round_dp(2);
            let price_change_amount = (latest.amount - previous.amount).round_dp(2);
            let price_increased = price_change_amount > Decimal::ZERO;
            let price_change_percent = if previous.amount > Decimal::ZERO {
                ((price_change_amount / previous.amount) * Decimal::from(100)).round_dp(2)
            } else {
                Decimal::ZERO
            };

            let matched_bill_id = find_covering_bill(&active_bills, latest);
            let is_tracked_bill = matched_bill_id.is_some();

            // Surface untracked shadow subscriptions AND tracked bills that experienced a price increase.
            if is_tracked_bill && !price_increased {
                continue;
            }

            if !is_tracked_bill {
                shadow_count = shadow_count.saturating_add(1);
                estimated_monthly_shadow_spend += latest.amount;
            }
            if price_increased {
                price_hike_count = price_hike_count.saturating_add(1);
            }

            candidates.push(ShadowSubscriptionCandidate {
                normalized_merchant: merchant_key,
                sample_description: latest.description.clone(),
                occurrence_count: txs.len(),
                distinct_months: distinct_months.len(),
                average_interval_days: avg_interval,
                latest_amount: latest.amount,
                previous_amount: previous.amount,
                average_amount,
                price_increased,
                price_change_amount,
                price_change_percent,
                last_charged_date: latest.transaction_date,
                is_tracked_bill,
                matched_bill_id,
                category_id: latest.category_id,
            });
        }

        candidates.sort_by(|a, b| {
            a.is_tracked_bill
                .cmp(&b.is_tracked_bill)
                .then_with(|| b.price_increased.cmp(&a.price_increased))
                .then_with(|| b.latest_amount.cmp(&a.latest_amount))
                .then_with(|| a.normalized_merchant.cmp(&b.normalized_merchant))
        });

        Ok(ShadowSubscriptionsResponse {
            as_of_date: as_of,
            lookback_days: SHADOW_SUBSCRIPTION_LOOKBACK_DAYS,
            shadow_count,
            price_hike_count,
            estimated_monthly_shadow_spend: estimated_monthly_shadow_spend.round_dp(2),
            candidates,
        })
    }
}

fn average_positive_interval_days(txs: &[&BillExpenseSample]) -> Option<u32> {
    let mut sum_days: i64 = 0;
    let mut count: i64 = 0;
    for pair in txs.windows(2) {
        let diff = (pair[1].transaction_date - pair[0].transaction_date).whole_days();
        if diff > 0 {
            sum_days += diff;
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    u32::try_from(sum_days / count).ok()
}

fn is_plausible_subscription_amount(previous: Decimal, latest: Decimal) -> bool {
    if previous <= Decimal::ZERO || latest <= Decimal::ZERO {
        return false;
    }
    let diff = (latest - previous).abs();
    // Allow up to 50% adjustment to catch real subscription tier / VAT price hikes while filtering noise.
    diff * Decimal::from(2) <= previous
}

fn find_covering_bill(bills: &[RecurringBill], sample: &BillExpenseSample) -> Option<uuid::Uuid> {
    if let Some(id) = sample.recurring_bill_id {
        if bills.iter().any(|b| b.id == id) {
            return Some(id);
        }
    }
    bills
        .iter()
        .find(|b| {
            matches_bill_pattern(
                b.match_pattern.as_deref(),
                &sample.description,
                sample.raw_bank_description.as_deref(),
            )
        })
        .map(|b| b.id)
}
