//! Delivers transaction and balance alert events to each wallet's contacts.

use crate::admin_notifications::AdminNotifications;
use crate::api::NotificationManagerState;
use crate::config::AppConfig;
use crate::metadata::{
    Contact, Language, NotificationDeliveryStatus, NotificationLogParams, NotificationMethod,
    TransactionNotification, WalletMetadata, WalletStatus,
};
use crate::notification_failure_tracker::NotificationFailureTracker;
use crate::notifications::{
    NotificationProvider, NotificationResult, contact_allows_notification, notification_log_type,
};
use crate::ntfy_provider::{NtfyAuth, NtfyProvider};
use crate::wallet::WalletManager;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::broadcast::{self, error::RecvError};
use tracing::{debug, error, info, warn};

/// Consumes notification events and fans them out to every registered
/// provider, logging each delivery and alerting admins when a paid provider
/// (SMS or email) keeps failing.
pub struct NotificationDispatcher {
    manager: NotificationManagerState,
    wallet_manager: Arc<WalletManager>,
    config: AppConfig,
    sms_failures: NotificationFailureTracker,
    email_failures: NotificationFailureTracker,
}

/// Tally of one event's deliveries, for the summary log line.
#[derive(Default)]
struct DeliverySummary {
    sent_by_provider: BTreeMap<String, usize>,
    failed: usize,
}

impl NotificationDispatcher {
    pub fn new(
        manager: NotificationManagerState,
        wallet_manager: Arc<WalletManager>,
        config: AppConfig,
    ) -> Self {
        Self {
            manager,
            wallet_manager,
            config,
            sms_failures: NotificationFailureTracker::new("twilio"),
            email_failures: NotificationFailureTracker::new("email"),
        }
    }

    /// Runs the dispatcher on its own task until the event channel closes.
    pub fn spawn(self, mut events: broadcast::Receiver<TransactionNotification>) {
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(notification) => self.dispatch(&notification).await,
                    Err(RecvError::Lagged(skipped)) => {
                        error!(
                            "Notification dispatcher fell behind; {skipped} events were dropped"
                        );
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
    }

    async fn dispatch(&self, notification: &TransactionNotification) {
        let wallet_checksum = match notification {
            TransactionNotification::Pending(tx) | TransactionNotification::Confirmed(tx) => {
                &tx.wallet_checksum
            }
            TransactionNotification::BalanceAlert(alert) => &alert.wallet_checksum,
            TransactionNotification::TimelockReminder(reminder) => &reminder.wallet_checksum,
        };
        let metadata_db = &self.wallet_manager.metadata_db;

        let Ok(Some(wallet)) = self
            .wallet_manager
            .get_wallet_by_checksum(wallet_checksum)
            .await
        else {
            return;
        };
        // A sync that was already running when the owner deleted the wallet
        // still publishes its events. The owner deleted the wallet to stop its
        // alerts, so drop them before any contact is notified.
        if wallet.status == WalletStatus::Deleted {
            debug!("Skipped a notification for a deleted wallet");
            return;
        }
        let Ok(contacts) = metadata_db
            .get_contacts_with_notification_methods(wallet_checksum)
            .await
        else {
            return;
        };
        let contacts: Vec<Contact> = contacts
            .into_iter()
            .filter(|contact| contact_allows_notification(contact, notification))
            .collect();
        if contacts.is_empty() {
            return;
        }

        let user_language = metadata_db
            .get_user_preferred_language(&wallet.user_id)
            .await
            .unwrap_or(Language::English);

        let mut summary = DeliverySummary::default();
        for provider in self.manager.list_providers() {
            let provider_name = provider.name.as_str();
            let deliveries = if provider_name == "ntfy" {
                // ntfy is resolved per user: each user may point at their own server.
                self.ntfy_provider_for(&wallet.user_id)
                    .await
                    .send_notification(
                        notification,
                        &wallet.name,
                        &contacts,
                        &user_language,
                        wallet.balance_total,
                    )
                    .await
            } else {
                match self
                    .manager
                    .send_notifications(
                        provider_name,
                        notification,
                        &wallet.name,
                        &contacts,
                        &user_language,
                        wallet.balance_total,
                    )
                    .await
                {
                    Ok(deliveries) => deliveries,
                    Err(_) => continue,
                }
            };

            for (method, result, message) in deliveries {
                self.record_delivery(notification, provider_name, &method, &result, &message)
                    .await;
                if result.success {
                    *summary
                        .sent_by_provider
                        .entry(provider_name.to_string())
                        .or_default() += 1;
                } else {
                    summary.failed += 1;
                    // Targets and provider errors can contain private contact
                    // details, URLs, tokens, or untrusted response bodies.
                    warn!(provider = %provider_name, "Notification delivery failed");
                }
                self.track_provider_health(provider_name, &result).await;
            }
        }

        log_summary(notification, &wallet, &summary);
    }

    /// Builds an ntfy provider for the user's server and credentials.
    ///
    /// Cloud users cannot choose outbound ntfy hosts; this also keeps legacy
    /// stored preferences from becoming SSRF targets.
    async fn ntfy_provider_for(&self, user_id: &str) -> NtfyProvider {
        let metadata_db = &self.wallet_manager.metadata_db;
        let settings = metadata_db
            .user_ntfy_settings(user_id)
            .await
            .unwrap_or_default();
        let user_server_url = settings.server_url.filter(|url| !url.is_empty());

        let server = if self.config.is_cloud_mode() {
            self.config.ntfy_server_url()
        } else {
            user_server_url
                .clone()
                .unwrap_or_else(|| self.config.ntfy_server_url())
        };
        let server = server.trim().trim_end_matches('/').to_string();

        let auth = if self
            .config
            .should_use_ntfy_auth_for_url(&server, user_server_url.as_deref())
        {
            match (settings.access_token, settings.username, settings.password) {
                (Some(token), _, _) => NtfyAuth::AccessToken(token),
                (None, Some(username), Some(password)) => {
                    NtfyAuth::BasicAuth { username, password }
                }
                _ => NtfyAuth::None,
            }
        } else {
            NtfyAuth::None
        };
        let auth = self
            .config
            .with_managed_ntfy_auth(auth, &server, user_server_url.as_deref());

        self.config
            .ntfy_provider(&server, auth, user_server_url.as_deref())
    }

    /// Writes the delivery attempt to the notification log (audit trail).
    async fn record_delivery(
        &self,
        notification: &TransactionNotification,
        provider_name: &str,
        method: &NotificationMethod,
        result: &NotificationResult,
        message: &str,
    ) {
        let Some(method_id) = method.id.as_deref() else {
            return;
        };
        let log_params = NotificationLogParams {
            notification_method_id: method_id,
            provider_name,
            provider_message_id: result.provider_id.as_deref(),
            status: NotificationDeliveryStatus::from_success(result.success),
            error_message: result.error_message.as_deref(),
            message_content: message,
        };
        let metadata_db = &self.wallet_manager.metadata_db;
        let logged = match notification {
            TransactionNotification::Pending(tx) | TransactionNotification::Confirmed(tx) => {
                metadata_db
                    .insert_notification_log_for_transaction(
                        &tx.txid,
                        &tx.wallet_checksum,
                        &log_params,
                        notification_log_type(notification),
                    )
                    .await
            }
            TransactionNotification::BalanceAlert(alert) => {
                metadata_db
                    .insert_notification_log_for_balance_alert(
                        &alert.balance_alert_id,
                        &alert.wallet_checksum,
                        &log_params,
                    )
                    .await
            }
            TransactionNotification::TimelockReminder(reminder) => {
                metadata_db
                    .insert_notification_log_for_timelock_reminder(
                        &reminder.id,
                        &reminder.wallet_checksum,
                        &log_params,
                    )
                    .await
            }
        };
        if let Err(e) = logged {
            error!("Failed to log notification to database: {e}");
        }
    }

    /// Alerts admins when SMS or email delivery keeps failing, and again when
    /// it recovers.
    async fn track_provider_health(&self, provider_name: &str, result: &NotificationResult) {
        let (tracker, display_name) = match provider_name {
            "twilio" => (&self.sms_failures, "SMS (Twilio)"),
            "email" => (&self.email_failures, "Email (Resend)"),
            _ => return,
        };
        let admin = || AdminNotifications::from_config(&self.config);

        if result.success {
            if tracker.record_success() {
                let admin = admin();
                if admin.is_enabled() {
                    admin.notify_provider_recovery(display_name).await;
                }
            }
            return;
        }

        let (should_alert, failures, category) = tracker
            .record_failure(result.error_message.as_deref())
            .await;
        if should_alert {
            let admin = admin();
            if admin.is_enabled() {
                admin
                    .notify_provider_failure(
                        display_name,
                        failures,
                        &category.to_string(),
                        result.error_message.as_deref(),
                        category.suggested_action(),
                    )
                    .await;
            }
            tracker.mark_alert_sent();
        }
    }
}

fn log_summary(
    notification: &TransactionNotification,
    wallet: &WalletMetadata,
    summary: &DeliverySummary,
) {
    let sent: usize = summary.sent_by_provider.values().sum();
    if sent == 0 && summary.failed == 0 {
        return;
    }
    let mut providers: Vec<String> = summary
        .sent_by_provider
        .iter()
        .map(|(provider, count)| format!("{count}×{provider}"))
        .collect();
    if summary.failed > 0 {
        providers.push(format!("{}×failed", summary.failed));
    }
    info!(
        "Sent {sent}/{} notifications for {}: {} ({})",
        sent + summary.failed,
        wallet.name,
        notification_log_type(notification),
        providers.join(", ")
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{NetworkConfig, OperatingMode};
    use crate::metadata::{
        BalanceAlertNotification, BalanceAlertType, EventType, ProviderType,
        TimelockReminderNotification, TimelockReminderStage, Transaction, TransactionStatus,
    };
    use crate::notifications::{NotificationManager, ProviderInfo};
    use async_trait::async_trait;
    use bdk_wallet::bitcoin::Network;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;

    /// Reports every contact method it is given as sent, and counts them.
    #[derive(Default)]
    struct CountingProvider {
        deliveries: AtomicUsize,
    }

    #[async_trait]
    impl NotificationProvider for CountingProvider {
        async fn send_notification(
            &self,
            _notification: &TransactionNotification,
            _wallet_name: &str,
            contacts: &[Contact],
            _user_language: &Language,
            _wallet_balance_sats: Option<i64>,
        ) -> Vec<(NotificationMethod, NotificationResult, String)> {
            contacts
                .iter()
                .flat_map(|contact| &contact.notification_methods)
                .map(|method| {
                    self.deliveries.fetch_add(1, Ordering::SeqCst);
                    let result = NotificationResult {
                        success: true,
                        provider_id: None,
                        error_message: None,
                    };
                    (method.clone(), result, "message".to_string())
                })
                .collect()
        }

        fn provider_info(&self) -> ProviderInfo {
            ProviderInfo {
                name: "counting".to_string(),
                display_name: "Counting".to_string(),
                config_schema: serde_json::json!({}),
            }
        }

        fn name(&self) -> &'static str {
            "counting"
        }
    }

    struct Fixture {
        dispatcher: NotificationDispatcher,
        provider: Arc<CountingProvider>,
        checksum: String,
        _directory: TempDir,
    }

    /// A self-hosted wallet with one contact that has an enabled webhook.
    async fn fixture() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let config = AppConfig::new_for_test(
            NetworkConfig::Regtest,
            Some("tcp://127.0.0.1:1".to_string()),
            "127.0.0.1:3000".to_string(),
            directory.path().to_string_lossy().to_string(),
            OperatingMode::SelfHosted,
            None,
            None,
        );
        let (event_tx, _event_rx) = broadcast::channel(8);
        let wallet_manager = Arc::new(
            WalletManager::new(
                event_tx,
                directory.path().join("wallets"),
                directory.path().join("metadata.sqlite").to_str().unwrap(),
                Network::Regtest,
                "tcp://127.0.0.1:1",
                &config,
            )
            .await,
        );
        let checksum = wallet_manager
            .metadata_db
            .insert_wallet("Cold storage", "descriptor-cold-storage", "foss-user")
            .await
            .unwrap();
        wallet_manager
            .metadata_db
            .insert_contact_with_notification_methods(
                &checksum,
                "Owner",
                vec![(
                    ProviderType::Webhook,
                    "https://hooks.example.invalid/canary".to_string(),
                )],
            )
            .await
            .unwrap();

        let provider = Arc::new(CountingProvider::default());
        let mut manager = NotificationManager::new();
        manager.register_provider(provider.clone());
        Fixture {
            dispatcher: NotificationDispatcher::new(Arc::new(manager), wallet_manager, config),
            provider,
            checksum,
            _directory: directory,
        }
    }

    fn incoming_transaction(checksum: &str) -> TransactionNotification {
        TransactionNotification::Pending(Transaction {
            txid: "a".repeat(64),
            wallet_checksum: checksum.to_string(),
            transaction_type: EventType::Receive,
            amount_sats: 50_000,
            fee_sats: None,
            block_height: None,
            first_seen_at: 1_700_000_000,
            confirmed_at: None,
            transaction_status: TransactionStatus::Pending,
            replaced_by_txid: None,
            replaced_at: None,
            parent_txid: None,
            notification_status: vec![],
        })
    }

    fn balance_alert(checksum: &str) -> TransactionNotification {
        TransactionNotification::BalanceAlert(BalanceAlertNotification {
            id: "alert-notification".to_string(),
            balance_alert_id: "alert".to_string(),
            wallet_checksum: checksum.to_string(),
            contact_id: None,
            threshold_sats: 100_000,
            current_balance_sats: 150_000,
            alert_type: BalanceAlertType::Above,
            notification_sent_at: 1_700_000_000,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            threshold_currency: None,
            threshold_fiat_amount: None,
            exchange_rate_snapshot: None,
        })
    }

    fn timelock_reminder(checksum: &str) -> TransactionNotification {
        TransactionNotification::TimelockReminder(TimelockReminderNotification {
            id: "reminder".to_string(),
            wallet_checksum: checksum.to_string(),
            stage: TimelockReminderStage::Before { days_left: 30 },
            relative: true,
            coin_count: 1,
            amount_sats: 50_000,
            opens_at_unix: 1_819_756_800,
            opens_at_height: Some(912_345),
        })
    }

    fn timelock_reminder_log_rows(dispatcher: &NotificationDispatcher) -> i64 {
        let conn = dispatcher.wallet_manager.metadata_db.pool.get().unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM timelock_reminder_notification_logs WHERE reminder_id = 'reminder'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn notification_log_rows(dispatcher: &NotificationDispatcher) -> i64 {
        let conn = dispatcher.wallet_manager.metadata_db.pool.get().unwrap();
        conn.query_row(
            "SELECT (SELECT COUNT(*) FROM notification_logs)
                  + (SELECT COUNT(*) FROM balance_alert_notification_logs)
                  + (SELECT COUNT(*) FROM timelock_reminder_notification_logs)",
            [],
            |row| row.get(0),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn notifies_contacts_of_a_live_wallet() {
        let fixture = fixture().await;

        for event in [
            incoming_transaction(&fixture.checksum),
            balance_alert(&fixture.checksum),
            timelock_reminder(&fixture.checksum),
        ] {
            fixture.dispatcher.dispatch(&event).await;
        }

        assert_eq!(fixture.provider.deliveries.load(Ordering::SeqCst), 3);
        assert_eq!(timelock_reminder_log_rows(&fixture.dispatcher), 1);
    }

    #[tokio::test]
    async fn skips_timelock_reminders_for_contacts_who_turned_them_off() {
        let fixture = fixture().await;
        let conn = fixture
            .dispatcher
            .wallet_manager
            .metadata_db
            .pool
            .get()
            .unwrap();
        conn.execute("UPDATE contacts SET notify_timelock_reminders = 0", [])
            .unwrap();
        drop(conn);

        fixture
            .dispatcher
            .dispatch(&timelock_reminder(&fixture.checksum))
            .await;

        assert_eq!(fixture.provider.deliveries.load(Ordering::SeqCst), 0);
        assert_eq!(timelock_reminder_log_rows(&fixture.dispatcher), 0);
    }

    #[tokio::test]
    async fn skips_events_for_a_soft_deleted_wallet() {
        let fixture = fixture().await;
        fixture
            .dispatcher
            .wallet_manager
            .metadata_db
            .mark_wallet_as_deleted(&fixture.checksum)
            .await
            .unwrap();

        for event in [
            incoming_transaction(&fixture.checksum),
            balance_alert(&fixture.checksum),
            timelock_reminder(&fixture.checksum),
        ] {
            fixture.dispatcher.dispatch(&event).await;
        }

        assert_eq!(fixture.provider.deliveries.load(Ordering::SeqCst), 0);
        assert_eq!(notification_log_rows(&fixture.dispatcher), 0);
    }
}
