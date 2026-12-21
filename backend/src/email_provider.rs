//! Email notification provider: renders transaction and balance alert
//! notifications as HTML and text and hands them to the background email queue.

use crate::email_queue::{EmailQueue, OnAccepted};
use crate::email_service::BatchEmailRequest;
use crate::message_formatter::{MessageFormatter, TIMELOCK_SPENDING_EVENT, TIMELOCK_SPENT_EVENT};
use crate::metadata::{
    Contact, Language, MetadataDb, NotificationMethod, ProviderType, TransactionNotification,
};
use crate::notifications::{
    NotificationProvider, NotificationResult, ProviderInfo, notification_methods_for_provider,
};
use async_trait::async_trait;
use rust_i18n::t;

/// Delivers notifications through the background email queue.
pub struct EmailProvider {
    /// Whether Resend is configured; delivery itself goes through the queue.
    configured: bool,
    queue: EmailQueue,
    /// Where a timelock reminder is recorded as delivered once Resend has
    /// accepted its email.
    metadata_db: MetadataDb,
}

impl EmailProvider {
    pub fn new(configured: bool, queue: EmailQueue, metadata_db: MetadataDb) -> Self {
        if !configured {
            tracing::warn!("Email provider created but Resend not configured");
        }

        Self {
            configured,
            queue,
            metadata_db,
        }
    }

    /// The work to run once Resend has accepted the email of a timelock
    /// reminder: record the reminder as delivered to that notification method.
    ///
    /// Until then the reminder stays pending. If the email is lost because
    /// the process stops or the worker gives up on it, a later sync publishes
    /// the reminder again. Other notifications keep no delivery state.
    fn record_reminder_when_accepted(
        &self,
        notification: &TransactionNotification,
        method: &NotificationMethod,
    ) -> Option<OnAccepted> {
        let TransactionNotification::TimelockReminder(reminder) = notification else {
            return None;
        };
        let method_id = method.id.clone()?;
        let reminder_id = reminder.id.clone();
        let metadata_db = self.metadata_db.clone();

        Some(Box::pin(async move {
            if let Err(e) = metadata_db
                .mark_timelock_reminder_delivered(&reminder_id, &method_id)
                .await
            {
                // The reminder stays pending and is sent again later.
                tracing::error!("Failed to record a delivered timelock reminder: {e}");
            }
        }))
    }
}

#[async_trait]
impl NotificationProvider for EmailProvider {
    async fn send_notification(
        &self,
        notification: &TransactionNotification,
        wallet_name: &str,
        contacts: &[Contact],
        user_language: &Language,
        wallet_balance_sats: Option<i64>,
    ) -> Vec<(NotificationMethod, NotificationResult, String)> {
        let mut results = Vec::new();

        // If no email service configured, return early
        if !self.configured {
            // Return error for all email methods
            for (_contact, method) in
                notification_methods_for_provider(contacts, &ProviderType::Email)
            {
                let content = MessageFormatter::create_filtered_content(
                    notification,
                    wallet_name,
                    wallet_balance_sats,
                    method.content_fields,
                );
                let message =
                    MessageFormatter::create_localized_filtered_message(&content, *user_language);
                results.push((
                    method.clone(),
                    NotificationResult {
                        success: false,
                        provider_id: Some("email".to_string()),
                        error_message: Some("Resend not configured".to_string()),
                    },
                    message,
                ));
            }
            return results;
        }

        // Collect all email data for batch sending
        let mut batch_data = Vec::new();

        for (_contact, method) in notification_methods_for_provider(contacts, &ProviderType::Email)
        {
            let content = MessageFormatter::create_filtered_content(
                notification,
                wallet_name,
                wallet_balance_sats,
                method.content_fields,
            );
            let message =
                MessageFormatter::create_localized_filtered_message(&content, *user_language);

            let subject =
                MessageFormatter::create_localized_filtered_title(&content, *user_language);

            let emoji = match content.event {
                Some("receiving") => "💸",
                Some("sending") => "📤",
                Some("received" | "sent") => "✅",
                Some("cpfp") => "⚡",
                Some("rbf") => "🔄",
                Some("balance_alert") => "📊",
                Some("timelock_reminder") => "⏳",
                Some("timelock_open") => "🔓",
                Some(TIMELOCK_SPENDING_EVENT | TIMELOCK_SPENT_EVENT) => "⚠️",
                None | Some(_) => "🔔",
            };
            let html_body = Self::build_transaction_html(&subject, emoji, &message, *user_language);
            let text_body = Self::build_transaction_text(&subject, &message, *user_language);

            batch_data.push((
                method.clone(),
                message.clone(),
                BatchEmailRequest {
                    to_email: method.notification_target.clone(),
                    to_name: String::new(),
                    subject,
                    html_body,
                    text_body,
                },
            ));
        }

        // If no emails to send, return empty
        if batch_data.is_empty() {
            return results;
        }

        // Queue emails for background sending (with rate limiting and retries)
        for (method, message, request) in batch_data {
            let on_accepted = self.record_reminder_when_accepted(notification, &method);
            match self.queue.queue(request, on_accepted) {
                Ok(()) => {
                    // Email queued successfully
                    results.push((
                        method,
                        NotificationResult {
                            success: true,
                            provider_id: Some("email".to_string()),
                            error_message: None,
                        },
                        message,
                    ));
                }
                Err(e) => {
                    // Failed to queue email
                    eprintln!("❌ Failed to queue email: {e}");
                    results.push((
                        method,
                        NotificationResult {
                            success: false,
                            provider_id: Some("email".to_string()),
                            error_message: Some(format!("Failed to queue: {e}")),
                        },
                        message,
                    ));
                }
            }
        }

        results
    }

    fn provider_info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "email".to_string(),
            display_name: "Email".to_string(),
            config_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "resend_api_key": {"type": "string"},
                    "from_email": {"type": "string"},
                    "from_name": {"type": "string"}
                }
            }),
        }
    }

    fn name(&self) -> &'static str {
        "email"
    }

    /// A successful result means the email is in the background queue.
    fn queues_messages(&self) -> bool {
        true
    }
}

impl EmailProvider {
    // Helper method to build transaction email HTML
    fn build_transaction_html(
        subject: &str,
        emoji: &str,
        message: &str,
        language: Language,
    ) -> String {
        let locale = language.as_str();
        let footer = t!("common.footer", locale = locale).to_string();

        format!(
            r#"
            <!DOCTYPE html>
            <html>
            <head>
                <meta charset="utf-8">
                <title>{subject}</title>
            </head>
            <body style="font-family: Arial, sans-serif; max-width: 600px; margin: 0 auto; padding: 20px;">
                <div style="background-color: #f9fafb; padding: 20px; border-radius: 8px; margin-bottom: 20px;">
                    <h2 style="color: #1f2937; margin-top: 0;">{emoji} {subject}</h2>
                    <div style="background-color: white; padding: 15px; border-radius: 6px; margin: 20px 0;">
                        <pre style="white-space: pre-wrap; word-wrap: break-word; font-family: 'Courier New', monospace; color: #374151; margin: 0;">{message}</pre>
                    </div>
                </div>

                <div style="text-align: center; color: #6b7280; font-size: 12px; margin-top: 30px;">
                    <p>{footer}</p>
                </div>
            </body>
            </html>
            "#
        )
    }

    // Helper method to build transaction email text
    fn build_transaction_text(subject: &str, message: &str, language: Language) -> String {
        let locale = language.as_str();
        let footer = t!("common.footer", locale = locale).to_string();

        format!("{subject}\n\n{message}\n\n{footer}")
    }
}
