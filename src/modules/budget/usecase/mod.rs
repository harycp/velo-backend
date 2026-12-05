mod copy_previous_month;
mod get_budget_summary;
mod upsert_budgets;

pub use crate::modules::budget::ports::BudgetStore;

#[derive(Clone)]
pub struct BudgetUsecase<R: BudgetStore> {
    pub(crate) repo: R,
}

impl<R: BudgetStore> BudgetUsecase<R> {
    #[must_use]
    pub const fn new(repo: R) -> Self {
        Self { repo }
    }
}
