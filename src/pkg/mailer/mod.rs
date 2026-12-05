//! Outbound transactional mailer abstraction supporting $0 SMTP (Brevo/Gmail), Resend, and Dev Console.

pub mod console;
pub mod resend;
pub mod smtp;

use std::future::Future;

use crate::{
    config::{AppEnv, MailerConfig, MailerProvider},
    pkg::{
        error::{AppError, AppResult},
        mailer::{console::ConsoleMailer, resend::ResendMailer, smtp::SmtpMailer},
    },
};

#[derive(Debug, Clone)]
pub struct EmailMessage {
    pub to: String,
    pub subject: String,
    pub text_body: String,
}

pub trait Mailer: Send + Sync + Clone + 'static {
    fn send(&self, msg: EmailMessage) -> impl Future<Output = AppResult<()>> + Send;
}

#[derive(Clone)]
pub enum AppMailer {
    Console(ConsoleMailer),
    Smtp(SmtpMailer),
    Resend(ResendMailer),
}

impl AppMailer {
    pub fn from_config(cfg: &MailerConfig, app_env: AppEnv) -> AppResult<Self> {
        match cfg.provider {
            MailerProvider::Console => {
                if app_env.is_production() {
                    return Err(AppError::internal(
                        "ConsoleMailer cannot be initialized in production",
                    ));
                }
                Ok(Self::Console(ConsoleMailer::new(true)))
            }
            MailerProvider::Smtp => {
                let host = cfg
                    .smtp_host
                    .as_deref()
                    .ok_or_else(|| AppError::internal("Missing SMTP_HOST"))?;
                let user = cfg
                    .smtp_username
                    .clone()
                    .ok_or_else(|| AppError::internal("Missing SMTP_USERNAME"))?;
                let pass = cfg
                    .smtp_password
                    .as_ref()
                    .ok_or_else(|| AppError::internal("Missing SMTP_PASSWORD"))?;
                Ok(Self::Smtp(SmtpMailer::new(
                    cfg.from_address.clone(),
                    host,
                    cfg.smtp_port,
                    user,
                    pass,
                )?))
            }
            MailerProvider::Resend => {
                let key = cfg
                    .resend_api_key
                    .clone()
                    .ok_or_else(|| AppError::internal("Missing RESEND_API_KEY"))?;
                Ok(Self::Resend(ResendMailer::new(
                    cfg.from_address.clone(),
                    key,
                )?))
            }
        }
    }
}

impl Mailer for AppMailer {
    async fn send(&self, msg: EmailMessage) -> AppResult<()> {
        match self {
            Self::Console(m) => m.send_sync(&msg),
            Self::Smtp(m) => m.send(&msg).await,
            Self::Resend(m) => m.send(&msg).await,
        }
    }
}
