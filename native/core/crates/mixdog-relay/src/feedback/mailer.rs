//! The mail transport of the feedback queue (`feedbackMailConfig` and `nodemailerSender` of `lib/feedback.mjs`): mail is
//! configured only when `SMTP_USER` and `SMTP_PASSWORD` are both set, and each feedback becomes one message sent through
//! [`crate::mail`]. A failed send reports the `code` of the [`MailError`](crate::mail::MailError) and nothing else.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use super::service::{FeedbackMail, FeedbackOptions, FeedbackSender, SendFailure};
use crate::mail::{self, Attachment, MailConfig, Message};

const DEFAULT_HOST: &str = "smtp.gmail.com";
const DEFAULT_PORT: u16 = 465;
const DEFAULT_TO: &str = "support@mixdog.ai";

/// The SMTP transport behind the feedback queue.
pub struct Mailer {
    config: MailConfig,
    to: String,
    /// Certificates trusted besides the web roots: the fake servers of the tests.
    #[cfg(any(test, feature = "test-support"))]
    roots: Vec<Vec<u8>>,
}

impl Mailer {
    /// `feedbackMailConfig(env)`: `None` unless `SMTP_USER` (trimmed) and `SMTP_PASSWORD` (as given) are both non-empty. The host is
    /// `SMTP_HOST` or `smtp.gmail.com`, the port `Number(SMTP_PORT) || 465` (a value that is not a port number never connects),
    /// the recipient `FEEDBACK_TO` or `support@mixdog.ai`.
    pub fn from_env(env: &BTreeMap<String, String>) -> Option<Self> {
        let text = |name: &str| env.get(name).map_or("", String::as_str);
        let user = mixdog_js::js_trim(text("SMTP_USER"));
        let pass = text("SMTP_PASSWORD");
        if user.is_empty() || pass.is_empty() {
            return None;
        }
        let host = Some(mixdog_js::js_trim(text("SMTP_HOST"))).filter(|host| !host.is_empty()).unwrap_or(DEFAULT_HOST);
        let number = mixdog_js::string_to_number(text("SMTP_PORT"));
        let port = if number.is_nan() || number == 0.0 {
            DEFAULT_PORT
        } else if number.fract() == 0.0 && (1.0..65536.0).contains(&number) {
            number as u16
        } else {
            0
        };
        let to = Some(mixdog_js::js_trim(text("FEEDBACK_TO"))).filter(|to| !to.is_empty()).unwrap_or(DEFAULT_TO);
        Some(Self::new(MailConfig::new(host, port, user, pass), to.to_owned()))
    }

    pub fn new(config: MailConfig, to: String) -> Self {
        Self {
            config,
            to,
            #[cfg(any(test, feature = "test-support"))]
            roots: Vec::new(),
        }
    }

    /// `options` with the `From` (the SMTP user) and `To` of every mail this transport sends.
    pub fn options(&self, options: FeedbackOptions) -> FeedbackOptions {
        FeedbackOptions { from: self.config.user.clone(), to: self.to.clone(), ..options }
    }

    /// Trusts these DER certificates besides the web roots.
    #[cfg(any(test, feature = "test-support"))]
    pub fn trusting(mut self, roots: Vec<Vec<u8>>) -> Self {
        self.roots = roots;
        self
    }

    async fn deliver(&self, message: &Message) -> Result<(), mail::MailError> {
        #[cfg(any(test, feature = "test-support"))]
        if !self.roots.is_empty() {
            return mail::send_trusting(&self.config, message, &self.roots).await;
        }
        mail::send(&self.config, message).await
    }
}

fn message(mail: FeedbackMail) -> Message {
    Message {
        from: mail.from,
        to: mail.to,
        reply_to: mail.reply_to,
        subject: mail.subject,
        text: mail.text,
        attachments: mail.attachments.into_iter().map(|a| Attachment { filename: a.filename, content: a.content, content_type: a.content_type }).collect(),
        message_id: Some(mail.message_id),
    }
}

impl FeedbackSender for Mailer {
    fn send<'a>(&'a self, mail: FeedbackMail) -> Pin<Box<dyn Future<Output = Result<(), SendFailure>> + Send + 'a>> {
        Box::pin(async move { self.deliver(&message(mail)).await.map_err(|error| SendFailure::with_code(error.code.as_str())) })
    }
}
