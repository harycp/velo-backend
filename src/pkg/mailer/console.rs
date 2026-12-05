//! Development-only console mailer. Strictly refuses to log OTP secrets in production.

use crate::pkg::{
    error::{AppError, AppResult},
    mailer::EmailMessage,
};

#[derive(Debug, Clone)]
pub struct ConsoleMailer {
    allow_logging: bool,
}

impl ConsoleMailer {
    #[must_use]
    pub const fn new(allow_logging: bool) -> Self {
        Self { allow_logging }
    }

    pub fn send_sync(&self, msg: &EmailMessage) -> AppResult<()> {
        if !self.allow_logging {
            return Err(AppError::internal(
                "ConsoleMailer invoked while production secret logging guard is active",
            ));
        }

        tracing::info!(
            to = %msg.to,
            subject = %msg.subject,
            body = %msg.text_body,
            "[DEV CONSOLE MAILER] Outbound email printed locally (never active in production)"
        );
        Ok(())
    }
}
