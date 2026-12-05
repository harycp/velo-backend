pub mod idempotency;
pub mod postgres;
pub mod tx_manager;

pub use tx_manager::{DbTx, TxManager};

use crate::pkg::error::AppError;

const DB_UNAVAILABLE_MESSAGE: &str = "Layanan database sedang tidak tersedia, silakan coba lagi";

/// Maps driver errors at the infrastructure boundary: connectivity problems become 503,
/// everything else becomes a safe 500 (raw SQL detail stays in server logs only).
#[must_use]
pub fn map_sqlx_error(err: sqlx::Error) -> AppError {
    match err {
        sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::Io(_)
        | sqlx::Error::Tls(_) => AppError::service_unavailable(DB_UNAVAILABLE_MESSAGE, err),
        other => AppError::internal(other),
    }
}
