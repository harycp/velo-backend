//! Unit-of-Work boundary for usecases.
//! Usecases open, commit, or roll back a `DbTx` without ever importing the database driver;
//! repositories borrow the underlying connection through `DbTx::conn`.

use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use crate::pkg::{database::map_sqlx_error, error::AppResult};

#[derive(Clone)]
pub struct TxManager {
    pool: PgPool,
}

/// An open database transaction. Dropping it without `commit` rolls back automatically,
/// so an early `?` return in a usecase can never leave a half-written financial mutation.
pub struct DbTx {
    inner: Transaction<'static, Postgres>,
}

impl TxManager {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn begin(&self) -> AppResult<DbTx> {
        let inner = self.pool.begin().await.map_err(map_sqlx_error)?;
        Ok(DbTx { inner })
    }
}

impl DbTx {
    pub async fn commit(self) -> AppResult<()> {
        self.inner.commit().await.map_err(map_sqlx_error)
    }

    pub async fn rollback(self) -> AppResult<()> {
        self.inner.rollback().await.map_err(map_sqlx_error)
    }

    /// Connection handle for repository queries only. Usecases cannot use it without importing
    /// the driver, which the architecture boundary test forbids.
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.inner
    }
}
