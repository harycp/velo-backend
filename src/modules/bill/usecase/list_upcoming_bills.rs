use rust_decimal::Decimal;
use time::Date;

use super::BillUsecase;
use crate::domain::bill::{
    classify_bill_status, matches_bill_pattern, monthly_equivalent_amount, BillFrequency,
    BillMatchedPayment, BillPaymentStatus, BillScheduleItem, BillScheduleResponse,
    BillScheduleSummary, ListBillsQuery, RecurringBill,
};
use crate::domain::common::WorkspaceAuthCtx;
use crate::modules::bill::ports::{BillExpenseSample, BillStore};
use crate::pkg::constants::BILL_DUE_SOON_DAYS;
use crate::pkg::error::AppResult;
use crate::pkg::time::calendar::{
    calendar_month_bounds, format_period_month, resolve_due_date_in_month, today_wib,
};

impl<R: BillStore> BillUsecase<R> {
    pub async fn list_bills(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: ListBillsQuery,
    ) -> AppResult<BillScheduleResponse> {
        self.list_bills_as_of(ctx, query, today_wib()).await
    }

    pub async fn list_bills_as_of(
        &self,
        ctx: &WorkspaceAuthCtx,
        query: ListBillsQuery,
        as_of: Date,
    ) -> AppResult<BillScheduleResponse> {
        // 1. Resolve target calendar month (defaults to current WIB month) and date bounds.
        let year = query.year.unwrap_or_else(|| as_of.year());
        let month = query.month.unwrap_or_else(|| u8::from(as_of.month()));
        let (first_day, last_day) = calendar_month_bounds(year, month)?;
        let period_month = format_period_month(year, month);
        let include_inactive = query.include_inactive.unwrap_or(false);

        // 2. Load workspace recurring bills and completed EXPENSE transactions for this month.
        let bills = self
            .repo
            .list_bills(ctx.workspace_id, include_inactive)
            .await?;
        let month_expenses = self
            .repo
            .list_completed_expenses_in_range(ctx.workspace_id, first_day, last_day)
            .await?;

        // 3. Evaluate clamped due dates, auto-paid matching, WIB Overdue/DueSoon warnings, and totals.
        let mut items = Vec::with_capacity(bills.len());
        let mut active_bills_count: usize = 0;
        let mut due_this_month_count: usize = 0;
        let mut paid_count: usize = 0;
        let mut overdue_count: usize = 0;
        let mut due_soon_count: usize = 0;
        let mut total_monthly_equivalent = Decimal::ZERO;
        let mut total_due_this_month = Decimal::ZERO;
        let mut total_paid_this_month = Decimal::ZERO;

        for bill in bills {
            let monthly_eq = monthly_equivalent_amount(bill.expected_amount, bill.frequency);
            let (due_date_in_period, next_due_date) =
                compute_bill_due_dates(&bill, year, month, as_of)?;

            let matched_payment = if due_date_in_period.is_some() {
                find_matching_payment(&bill, &month_expenses)
            } else {
                None
            };

            let (payment_status, days_until_due) = classify_bill_status(
                due_date_in_period,
                as_of,
                BILL_DUE_SOON_DAYS,
                matched_payment.is_some(),
            );

            let effective_days = if due_date_in_period.is_some() {
                days_until_due
            } else {
                (next_due_date - as_of).whole_days()
            };

            if bill.is_active {
                active_bills_count = active_bills_count.saturating_add(1);
                total_monthly_equivalent += monthly_eq;

                if due_date_in_period.is_some() {
                    due_this_month_count = due_this_month_count.saturating_add(1);
                    total_due_this_month += bill.expected_amount;

                    match payment_status {
                        BillPaymentStatus::Paid => {
                            paid_count = paid_count.saturating_add(1);
                            if let Some(ref mp) = matched_payment {
                                total_paid_this_month += mp.paid_amount;
                            }
                        }
                        BillPaymentStatus::Overdue => {
                            overdue_count = overdue_count.saturating_add(1);
                        }
                        BillPaymentStatus::DueSoon => {
                            due_soon_count = due_soon_count.saturating_add(1);
                        }
                        BillPaymentStatus::Upcoming | BillPaymentStatus::NotDueThisMonth => {}
                    }
                }
            }

            items.push(BillScheduleItem {
                bill,
                monthly_equivalent: monthly_eq,
                due_date_in_period,
                next_due_date,
                days_until_due: effective_days,
                payment_status,
                matched_payment,
            });
        }

        // Sort urgently: OVERDUE -> DUE_SOON -> UPCOMING -> PAID -> NOT_DUE_THIS_MONTH, then earliest due date.
        items.sort_by(|a, b| {
            status_sort_rank(a.payment_status)
                .cmp(&status_sort_rank(b.payment_status))
                .then_with(|| a.next_due_date.cmp(&b.next_due_date))
                .then_with(|| a.bill.name.cmp(&b.bill.name))
        });

        let remaining_due_this_month =
            (total_due_this_month - total_paid_this_month).max(Decimal::ZERO);

        Ok(BillScheduleResponse {
            period_month,
            as_of_date: as_of,
            summary: BillScheduleSummary {
                active_bills_count,
                due_this_month_count,
                paid_count,
                overdue_count,
                due_soon_count,
                total_monthly_equivalent: total_monthly_equivalent.round_dp(2),
                total_due_this_month: total_due_this_month.round_dp(2),
                total_paid_this_month: total_paid_this_month.round_dp(2),
                remaining_due_this_month: remaining_due_this_month.round_dp(2),
            },
            bills: items,
        })
    }
}

fn compute_bill_due_dates(
    bill: &RecurringBill,
    year: i32,
    month: u8,
    as_of: Date,
) -> AppResult<(Option<Date>, Date)> {
    match bill.frequency {
        BillFrequency::Monthly => {
            let due = resolve_due_date_in_month(year, month, bill.due_day)?;
            Ok((Some(due), due))
        }
        BillFrequency::Yearly => {
            let target_month = bill.due_month.unwrap_or(1);
            if target_month == month {
                let due = resolve_due_date_in_month(year, month, bill.due_day)?;
                Ok((Some(due), due))
            } else {
                let candidate_this_year =
                    resolve_due_date_in_month(year, target_month, bill.due_day)?;
                let next_due = if candidate_this_year >= as_of && target_month > month {
                    candidate_this_year
                } else {
                    resolve_due_date_in_month(year.saturating_add(1), target_month, bill.due_day)?
                };
                Ok((None, next_due))
            }
        }
    }
}

fn find_matching_payment(
    bill: &RecurringBill,
    expenses: &[BillExpenseSample],
) -> Option<BillMatchedPayment> {
    // 1. Highest priority: explicit FK link `transactions.recurring_bill_id = bill.id`.
    let matched = expenses
        .iter()
        .find(|tx| tx.recurring_bill_id == Some(bill.id))
        .or_else(|| {
            // 2. Secondary match: case-insensitive `match_pattern` against description or raw bank text.
            expenses.iter().find(|tx| {
                matches_bill_pattern(
                    bill.match_pattern.as_deref(),
                    &tx.description,
                    tx.raw_bank_description.as_deref(),
                )
            })
        })?;

    Some(BillMatchedPayment {
        transaction_id: matched.id,
        paid_date: matched.transaction_date,
        paid_amount: matched.amount,
        description: matched.description.clone(),
    })
}

const fn status_sort_rank(status: BillPaymentStatus) -> u8 {
    match status {
        BillPaymentStatus::Overdue => 0,
        BillPaymentStatus::DueSoon => 1,
        BillPaymentStatus::Upcoming => 2,
        BillPaymentStatus::Paid => 3,
        BillPaymentStatus::NotDueThisMonth => 4,
    }
}
