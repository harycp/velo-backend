//! $0 SMTP Mailer adapter (`lettre`) compatible with Brevo Free (300/day) and Gmail App Password.

use std::time::Duration;

use lettre::{
    message::Mailbox, transport::smtp::authentication::Credentials, AsyncSmtpTransport,
    AsyncTransport, Message, Tokio1Executor,
};
use secrecy::{ExposeSecret, SecretString};

use crate::pkg::{
    constants::EXTERNAL_HTTP_TIMEOUT_SECS,
    error::{AppError, AppResult},
    mailer::EmailMessage,
};

const MAIL_DELIVERY_ERR: &str = "Gagal mengirim email verifikasi, silakan coba beberapa saat lagi";

#[derive(Clone)]
pub struct SmtpMailer {
    from_address: String,
    transport: AsyncSmtpTransport<Tokio1Executor>,
}

impl SmtpMailer {
    pub fn new(
        from_address: String,
        host: &str,
        port: u16,
        username: String,
        password: &SecretString,
    ) -> AppResult<Self> {
        let creds = Credentials::new(username, password.expose_secret().to_string());
        let transport = AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host)
            .map_err(|err| AppError::service_unavailable(MAIL_DELIVERY_ERR, err))?
            .port(port)
            .credentials(creds)
            .timeout(Some(Duration::from_secs(EXTERNAL_HTTP_TIMEOUT_SECS)))
            .build();

        Ok(Self {
            from_address,
            transport,
        })
    }

    pub async fn send(&self, msg: &EmailMessage) -> AppResult<()> {
        let from_mailbox: Mailbox = self
            .from_address
            .parse()
            .map_err(|err| AppError::internal(format!("Invalid MAIL_FROM_ADDRESS: {err}")))?;
        let to_mailbox: Mailbox = msg
            .to
            .parse()
            .map_err(|err| AppError::internal(format!("Invalid recipient email: {err}")))?;

        let email = Message::builder()
            .from(from_mailbox)
            .to(to_mailbox)
            .subject(&msg.subject)
            .body(msg.text_body.clone())
            .map_err(|err| AppError::internal(format!("Failed to build SMTP message: {err}")))?;

        self.transport
            .send(email)
            .await
            .map_err(|err| AppError::service_unavailable(MAIL_DELIVERY_ERR, err))?;

        Ok(())
    }
}
