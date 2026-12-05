pub mod pairing_engine;
pub mod upload_statement;

use std::sync::Arc;

use crate::{
    modules::statement_import::ports::{ImportLockProvider, StatementImportStore},
    pkg::parser::StatementParserRegistry,
};

pub struct StatementImportUsecase<R, L> {
    pub(crate) repo: R,
    pub(crate) locks: L,
    pub(crate) parser_registry: Arc<StatementParserRegistry>,
}

impl<R: StatementImportStore, L: ImportLockProvider> StatementImportUsecase<R, L> {
    #[must_use]
    pub fn new(repo: R, locks: L, parser_registry: Arc<StatementParserRegistry>) -> Self {
        Self {
            repo,
            locks,
            parser_registry,
        }
    }
}
