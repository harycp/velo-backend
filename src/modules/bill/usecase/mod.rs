mod crud_bill;
mod detect_subscriptions;
mod list_upcoming_bills;

pub use crate::modules::bill::ports::BillStore;

#[derive(Clone)]
pub struct BillUsecase<R: BillStore> {
    pub(crate) repo: R,
}

impl<R: BillStore> BillUsecase<R> {
    #[must_use]
    pub const fn new(repo: R) -> Self {
        Self { repo }
    }
}
