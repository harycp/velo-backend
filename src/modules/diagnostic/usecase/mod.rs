mod run_health_checks;

pub use crate::modules::diagnostic::ports::DiagnosticStore;
use crate::modules::{
    bill::{ports::BillStore, usecase::BillUsecase},
    budget::{ports::BudgetStore, usecase::BudgetUsecase},
    goal::{ports::GoalStore, usecase::GoalUsecase},
};

#[derive(Clone)]
pub struct DiagnosticUsecase<D: DiagnosticStore, B: BudgetStore, L: BillStore, G: GoalStore> {
    pub(crate) repo: D,
    pub(crate) budget_uc: BudgetUsecase<B>,
    pub(crate) bill_uc: BillUsecase<L>,
    pub(crate) goal_uc: GoalUsecase<G>,
}

impl<D, B, L, G> DiagnosticUsecase<D, B, L, G>
where
    D: DiagnosticStore,
    B: BudgetStore,
    L: BillStore,
    G: GoalStore,
{
    #[must_use]
    pub const fn new(
        repo: D,
        budget_uc: BudgetUsecase<B>,
        bill_uc: BillUsecase<L>,
        goal_uc: GoalUsecase<G>,
    ) -> Self {
        Self {
            repo,
            budget_uc,
            bill_uc,
            goal_uc,
        }
    }
}
