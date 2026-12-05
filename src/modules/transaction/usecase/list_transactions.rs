//! High-speed Ledger Search, Batch Split Hydration (Zero N+1), and Pure Micro-Interest Rollup.

use std::collections::{BTreeMap, HashMap};

use time::Month;
use uuid::Uuid;

use super::TransactionUsecase;
use crate::{
    domain::{
        common::{PaginationQuery, WorkspaceAuthCtx},
        transaction::{
            ListTransactionsQuery, Transaction, TransactionListItem, TransactionSplit,
            TransactionType,
        },
    },
    modules::transaction::ports::{TransactionListFilter, TransactionStore},
    pkg::{
        error::{AppError, AppResult, ErrorReason},
        response::PaginationMeta,
        time::calendar::calendar_month_bounds,
    },
};

/// Pure deterministic micro-interest rollup: merges daily `is_micro_interest = true` `INCOME` rows
/// grouped by `(account_id, year, month)` into 1 rolled-up summary row per account/month without
/// altering total income or ending account balances.
#[must_use]
pub fn collapse_micro_interest_items(items: Vec<TransactionListItem>) -> Vec<TransactionListItem> {
    let mut regular = Vec::with_capacity(items.len());
    let mut groups: BTreeMap<(Uuid, i32, u8), Vec<Transaction>> = BTreeMap::new();

    for item in items {
        let tx = &item.transaction;
        if tx.is_micro_interest
            && tx.tx_type == TransactionType::Income
            && tx.status.affects_balance()
            && !tx.is_split
        {
            let key = (
                tx.account_id,
                tx.transaction_date.year(),
                u8::from(tx.transaction_date.month()),
            );
            groups.entry(key).or_default().push(item.transaction);
        } else {
            regular.push(item);
        }
    }

    for ((_acc_id, _year, _month), mut bucket) in groups {
        if bucket.len() == 1 {
            if let Some(single) = bucket.into_iter().next() {
                regular.push(TransactionListItem::from_single(single, Vec::new()));
            }
            continue;
        }

        // Sort newest-first so representative row carries the latest interest date & timestamp
        bucket.sort_by(|a, b| {
            b.transaction_date
                .cmp(&a.transaction_date)
                .then_with(|| b.created_at.cmp(&a.created_at))
                .then_with(|| b.id.cmp(&a.id))
        });

        let count = u32::try_from(bucket.len()).unwrap_or(u32::MAX);
        let rolled_ids: Vec<Uuid> = bucket.iter().map(|t| t.id).collect();
        let total_amount = bucket
            .iter()
            .fold(rust_decimal::Decimal::ZERO, |acc, t| acc + t.amount);

        if let Some(mut rep) = bucket.into_iter().next() {
            let month_name = format_month_id(rep.transaction_date.month());
            rep.amount = total_amount;
            rep.description = format!(
                "Bunga Tabungan Harian ({count} hari — {month_name} {})",
                rep.transaction_date.year()
            );
            regular.push(TransactionListItem {
                transaction: rep,
                splits: Vec::new(),
                is_rolled_up_micro_interest: true,
                rolled_up_count: count,
                rolled_up_transaction_ids: rolled_ids,
            });
        }
    }

    regular.sort_by(|a, b| {
        b.transaction
            .transaction_date
            .cmp(&a.transaction.transaction_date)
            .then_with(|| b.transaction.created_at.cmp(&a.transaction.created_at))
            .then_with(|| b.transaction.id.cmp(&a.transaction.id))
    });
    regular
}

const fn format_month_id(month: Month) -> &'static str {
    match month {
        Month::January => "Jan",
        Month::February => "Feb",
        Month::March => "Mar",
        Month::April => "Apr",
        Month::May => "Mei",
        Month::June => "Jun",
        Month::July => "Jul",
        Month::August => "Agu",
        Month::September => "Sep",
        Month::October => "Okt",
        Month::November => "Nov",
        Month::December => "Des",
    }
}

impl<R: TransactionStore> TransactionUsecase<R> {
    pub async fn list_transactions(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: ListTransactionsQuery,
    ) -> AppResult<(Vec<TransactionListItem>, PaginationMeta)> {
        // 1. Resolve calendar month bounds if `year` & `month` are provided, else use explicit date range
        let (date_from, date_to) = match (query.year, query.month) {
            (Some(y), Some(m)) => {
                let (start, end) = calendar_month_bounds(y, m)?;
                (Some(start), Some(end))
            }
            (Some(_), None) | (None, Some(_)) => {
                return Err(AppError::bad_request(
                    ErrorReason::InvalidCalendarPeriod,
                    "Parameter year dan month harus dikirim berpasangan",
                ));
            }
            (None, None) => (query.date_from, query.date_to),
        };

        if let (Some(from), Some(to)) = (date_from, date_to) {
            if from > to {
                return Err(AppError::bad_request(
                    ErrorReason::InvalidCalendarPeriod,
                    "dateFrom tidak boleh lebih besar dari dateTo",
                ));
            }
        }

        let pagination = PaginationQuery {
            page: query.page,
            per_page: query.per_page,
        };
        let page = pagination.normalized_page();
        let per_page = pagination.normalized_per_page();
        let collapse_micro = query.collapse_micro_interest.unwrap_or(false);

        // 2. Query matching transactions (when rollup is active, fetch full window first so daily interest never splits across pages)
        let filter = TransactionListFilter {
            date_from,
            date_to,
            account_id: query.account_id,
            category_id: query.category_id,
            tx_type: query.tx_type,
            status: query.status,
            needs_category_review: query.needs_category_review,
            search_query: query.q,
            limit: (!collapse_micro).then(|| i64::from(per_page)),
            offset: (!collapse_micro).then(|| i64::try_from(pagination.sql_offset()).unwrap_or(0)),
        };
        let (rows, raw_total) = self
            .repo
            .query_transactions(ctx.workspace_id, &filter)
            .await?;

        // 3. Batch-load child splits in ONE single query (strictly zero N+1!)
        let split_parent_ids: Vec<Uuid> =
            rows.iter().filter(|t| t.is_split).map(|t| t.id).collect();
        let mut splits_by_tx: HashMap<Uuid, Vec<TransactionSplit>> = HashMap::new();
        if !split_parent_ids.is_empty() {
            let all_splits = self
                .repo
                .list_splits_by_transaction_ids(ctx.workspace_id, &split_parent_ids)
                .await?;
            for sp in all_splits {
                splits_by_tx.entry(sp.transaction_id).or_default().push(sp);
            }
        }

        let hydrated: Vec<TransactionListItem> = rows
            .into_iter()
            .map(|tx| {
                let sp = splits_by_tx.remove(&tx.id).unwrap_or_default();
                TransactionListItem::from_single(tx, sp)
            })
            .collect();

        // 4. Apply optional Micro-Interest Rollup & finalize exact PaginationMeta
        let (final_items, total_items) = if collapse_micro {
            let rolled = collapse_micro_interest_items(hydrated);
            let total = u64::try_from(rolled.len()).unwrap_or(0);
            let start = usize::try_from(pagination.sql_offset()).unwrap_or(usize::MAX);
            let take = usize::try_from(per_page).unwrap_or(20);
            let paged = rolled.into_iter().skip(start).take(take).collect();
            (paged, total)
        } else {
            (hydrated, raw_total)
        };

        let per_page_u64 = u64::from(per_page);
        let total_pages = if total_items == 0 {
            0
        } else {
            let pages = total_items.div_ceil(per_page_u64);
            u32::try_from(pages).unwrap_or(u32::MAX)
        };

        Ok((
            final_items,
            PaginationMeta {
                page,
                per_page,
                total_items,
                total_pages,
            },
        ))
    }
}
