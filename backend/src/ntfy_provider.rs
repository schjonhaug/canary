//! ntfy push provider: posts notifications to an ntfy server, with optional token or
//! basic auth, under an outbound address policy.

use crate::message_formatter::MessageFormatter;
use crate::metadata::{
    Contact, EventType, Language, NotificationMethod, ProviderType, TimelockReminderStage,
    TransactionNotification,
};
use crate::notifications::{
    NotificationProvider, NotificationResult, ProviderInfo, notification_methods_for_provider,
};
use crate::outbound_target::{OutboundTargetPolicy, client_for_outbound_url};
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use serde_json::json;

/// Authentication method for ntfy server
#[derive(Clone, Debug)]
pub enum NtfyAuth {
    /// No authentication (public ntfy.sh or open server)
    None,
    /// Bearer token authentication (`Authorization: Bearer <token>`)
    AccessToken(String),
    /// Basic authentication: Authorization: Basic base64(username:password)
    BasicAuth { username: String, password: String },
}

pub struct NtfyProvider {
    server_url: String,
    auth: NtfyAuth,
    policy: OutboundTargetPolicy,
    trusted_client: Option<reqwest::Client>,
}

impl NtfyProvider {
    pub fn new(server_url: &str) -> Self {
        Self::with_auth(server_url, NtfyAuth::None)
    }

    pub fn with_auth(server_url: &str, auth: NtfyAuth) -> Self {
        Self::with_policy(server_url, auth, OutboundTargetPolicy::PublicOnly)
    }

    pub fn with_policy(server_url: &str, auth: NtfyAuth, policy: OutboundTargetPolicy) -> Self {
        Self {
            server_url: server_url.trim().trim_end_matches('/').to_string(),
            auth,
            policy,
            trusted_client: None,
        }
    }

    pub fn with_trusted_auth(server_url: &str, auth: NtfyAuth) -> Self {
        Self {
            server_url: server_url.trim().trim_end_matches('/').to_string(),
            auth,
            policy: OutboundTargetPolicy::PublicOnly,
            trusted_client: Some(
                reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(10))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .expect("failed to build ntfy HTTP client"),
            ),
        }
    }

    /// Revalidate DNS for each delivery and pin the connection to allowed addresses.
    /// Operator defaults retain their explicitly trusted client behavior.
    pub(crate) async fn client_for_url(&self, input: &str) -> Result<reqwest::Client, String> {
        if let Some(client) = &self.trusted_client {
            return Ok(client.clone());
        }
        let url = url::Url::parse(input).map_err(|_| "URL must be an absolute URL".to_string())?;
        client_for_outbound_url(&url, self.policy).await
    }

    /// Build the Authorization header value based on auth method
    fn auth_header(&self) -> Option<String> {
        match &self.auth {
            NtfyAuth::None => None,
            NtfyAuth::AccessToken(token) => Some(format!("Bearer {token}")),
            NtfyAuth::BasicAuth { username, password } => {
                let credentials = format!("{username}:{password}");
                let encoded = BASE64.encode(credentials.as_bytes());
                Some(format!("Basic {encoded}"))
            }
        }
    }
}

#[async_trait]
impl NotificationProvider for NtfyProvider {
    async fn send_notification(
        &self,
        notification: &TransactionNotification,
        wallet_name: &str,
        contacts: &[Contact],
        user_language: &Language,
        wallet_balance_sats: Option<i64>,
    ) -> Vec<(NotificationMethod, NotificationResult, String)> {
        let mut results = Vec::new();

        for (_contact, method) in notification_methods_for_provider(contacts, &ProviderType::Ntfy) {
            let content = MessageFormatter::create_filtered_content(
                notification,
                wallet_name,
                wallet_balance_sats,
                method.content_fields,
            );
            let message =
                MessageFormatter::create_localized_filtered_message(&content, *user_language);

            // A spend through a timelocked path outranks an ordinary one,
            // also when it is first seen in a block.
            let timelock_spend = notification.timelock_spend().is_some();

            // Extract priority for ntfy headers
            let priority = if content.event.is_none() {
                "default"
            } else {
                match notification {
                    TransactionNotification::Pending(_) | TransactionNotification::Confirmed(_)
                        if timelock_spend =>
                    {
                        "urgent"
                    }
                    TransactionNotification::Pending(_) => "high",
                    TransactionNotification::Confirmed(_) => "default",
                    TransactionNotification::BalanceAlert(_) => "urgent",
                    TransactionNotification::TimelockReminder(reminder) => match reminder.stage {
                        TimelockReminderStage::Before { .. } => "default",
                        TimelockReminderStage::Open => "high",
                    },
                }
            };

            let topic = &method.notification_target;
            let ntfy_url = format!("{}/{}", self.server_url, topic);
            let Ok(client) = self.client_for_url(&ntfy_url).await else {
                results.push((method.clone(), blocked_server_result(), message));
                continue;
            };

            let localized_title =
                MessageFormatter::create_localized_filtered_title(&content, *user_language);

            // Build the request with optional authentication
            let mut request = client
                .post(&ntfy_url)
                .header("Content-Type", "text/plain; charset=utf-8")
                .header("Title", localized_title)
                .header("Priority", priority)
                .header(
                    "Tags",
                    if content.event.is_none() {
                        "bell"
                    } else {
                        match notification {
                            TransactionNotification::Pending(_)
                            | TransactionNotification::Confirmed(_)
                                if timelock_spend =>
                            {
                                "warning"
                            }
                            TransactionNotification::Pending(tx)
                            | TransactionNotification::Confirmed(tx) => {
                                if tx.transaction_type == EventType::Receive {
                                    "money_with_wings"
                                } else {
                                    "arrow_right"
                                }
                            }
                            TransactionNotification::BalanceAlert(_) => "chart_with_upwards_trend",
                            TransactionNotification::TimelockReminder(reminder) => {
                                match reminder.stage {
                                    TimelockReminderStage::Before { .. } => {
                                        "hourglass_flowing_sand"
                                    }
                                    TimelockReminderStage::Open => "unlock",
                                }
                            }
                        }
                    },
                );

            // Add authentication header if configured
            if let Some(auth_value) = self.auth_header() {
                request = request.header("Authorization", auth_value);
            }

            let result = if let Ok(response) = request.body(message.clone()).send().await {
                if response.status().is_success() {
                    NotificationResult {
                        success: true,
                        provider_id: Some(format!("ntfy_{}", chrono::Utc::now().timestamp())),
                        error_message: None,
                    }
                } else {
                    let error = format!(
                        "HTTP {}: {}",
                        response.status(),
                        response.status().canonical_reason().unwrap_or("Unknown")
                    );
                    NotificationResult {
                        success: false,
                        provider_id: None,
                        error_message: Some(error),
                    }
                }
            } else {
                let error = "Request to ntfy server failed".to_string();
                NotificationResult {
                    success: false,
                    provider_id: None,
                    error_message: Some(error),
                }
            };

            results.push((method.clone(), result, message));
        }

        results
    }

    fn provider_info(&self) -> ProviderInfo {
        // Extract the server name for display (e.g., "ntfy.sh" from "https://ntfy.sh")
        let server_display = self
            .server_url
            .trim_start_matches("https://")
            .trim_start_matches("http://");

        ProviderInfo {
            name: "ntfy".to_string(),
            display_name: format!("{server_display} Notifications"),
            config_schema: json!({
                "type": "object",
                "properties": {
                    "topic": {
                        "type": "string",
                        "title": "ntfy Topic",
                        "description": format!("The {} topic name to send notifications to (e.g., 'my-bitcoin-wallet')", server_display)
                    }
                },
                "required": ["topic"]
            }),
        }
    }

    fn name(&self) -> &'static str {
        "ntfy"
    }
}

fn blocked_server_result() -> NotificationResult {
    NotificationResult {
        success: false,
        provider_id: None,
        error_message: Some("ntfy server URL is invalid or not allowed.".to_string()),
    }
}

impl Default for NtfyProvider {
    fn default() -> Self {
        Self::new("https://ntfy.sh")
    }
}
