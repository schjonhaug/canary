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
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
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

    /// Sends one event to the contacts of its wallet through every provider.
    ///
    /// A spend through a timelocked path reaches the contacts who ask for
    /// those alerts as an alert, and the others as the ordinary transaction
    /// it also is (see [`audiences`]).
    pub(crate) async fn dispatch(&self, notification: &TransactionNotification) {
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
        for (notification, contacts) in audiences(notification, contacts) {
            self.deliver(&notification, &wallet, contacts).await;
        }
    }

    /// Sends one event to `contacts` through every provider.
    ///
    /// A timelock reminder goes only to the notification methods it is still
    /// owed to, and each delivery a provider reports is recorded so that
    /// method is not reminded of the same stage again. Whatever fails stays
    /// pending for a later sync to publish again, and so does a reminder
    /// that a provider has only queued: that provider records the delivery
    /// itself once its message is accepted.
    async fn deliver(
        &self,
        notification: &TransactionNotification,
        wallet: &WalletMetadata,
        contacts: Vec<Contact>,
    ) {
        let metadata_db = &self.wallet_manager.metadata_db;
        let contacts = match notification {
            TransactionNotification::TimelockReminder(reminder) => {
                let Ok(owed) = metadata_db
                    .pending_timelock_reminder_methods(&reminder.id)
                    .await
                else {
                    return;
                };
                with_only_methods(contacts, &owed)
            }
            _ => contacts,
        };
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
            let only_queued = self.manager.queues_messages(provider_name);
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
                    if !only_queued {
                        self.complete_timelock_reminder(notification, &method).await;
                    }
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

        log_summary(notification, wallet, &summary);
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

    /// Records that a provider accepted a timelock reminder for a
    /// notification method, so it is not sent there again. Other events keep
    /// no delivery state.
    ///
    /// Not for a provider that only queues its messages, such as email: its
    /// success is not yet a delivery.
    async fn complete_timelock_reminder(
        &self,
        notification: &TransactionNotification,
        method: &NotificationMethod,
    ) {
        let TransactionNotification::TimelockReminder(reminder) = notification else {
            return;
        };
        let Some(method_id) = method.id.as_deref() else {
            return;
        };
        if let Err(e) = self
            .wallet_manager
            .metadata_db
            .mark_timelock_reminder_delivered(&reminder.id, method_id)
            .await
        {
            // The reminder stays pending and is sent again later.
            error!("Failed to record a delivered timelock reminder: {e}");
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

/// The contacts an event goes to, with the form of the event each group
/// gets.
///
/// A spend through a timelocked path is an alert for the contacts who ask
/// for those alerts. The other contacts get it as the ordinary transaction
/// it also is, under their transaction settings, so no contact hears about
/// one transaction twice in a round.
fn audiences(
    notification: &TransactionNotification,
    contacts: Vec<Contact>,
) -> Vec<(Cow<'_, TransactionNotification>, Vec<Contact>)> {
    let (allowed, others): (Vec<Contact>, Vec<Contact>) = contacts
        .into_iter()
        .partition(|contact| contact_allows_notification(contact, notification));
    let mut audiences = vec![(Cow::Borrowed(notification), allowed)];
    if let Some(ordinary) = notification.without_timelock_spend() {
        let others: Vec<Contact> = others
            .into_iter()
            .filter(|contact| contact_allows_notification(contact, &ordinary))
            .collect();
        audiences.push((Cow::Owned(ordinary), others));
    }
    audiences
}

/// The contacts with only their notification methods in `method_ids`,
/// without the contacts that have none of them.
fn with_only_methods(contacts: Vec<Contact>, method_ids: &HashSet<String>) -> Vec<Contact> {
    contacts
        .into_iter()
        .filter_map(|mut contact| {
            contact
                .notification_methods
                .retain(|method| method.id.as_ref().is_some_and(|id| method_ids.contains(id)));
            (!contact.notification_methods.is_empty()).then_some(contact)
        })
        .collect()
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
    use crate::email_provider::EmailProvider;
    use crate::email_queue::ManualEmailWorker;
    use crate::metadata::{
        BalanceAlertNotification, BalanceAlertType, EventType, ProviderType, TimelockReminderKey,
        TimelockReminderNotification, TimelockReminderStage, TimelockSpend, TimelockSpendPath,
        Transaction, TransactionInsert, TransactionStatus,
    };
    use crate::notifications::{NotificationManager, ProviderInfo, timelock_reminder_recipients};
    use crate::wallet::Timelock;
    use async_trait::async_trait;
    use bdk_wallet::bitcoin::Network;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;

    /// Reports every contact method it is given as sent, and counts them.
    #[derive(Default)]
    struct CountingProvider {
        deliveries: AtomicUsize,
        /// Each contact a delivery went to, and whether it was told of a
        /// spend through a timelocked path.
        told: Mutex<Vec<(String, bool)>>,
    }

    #[async_trait]
    impl NotificationProvider for CountingProvider {
        async fn send_notification(
            &self,
            notification: &TransactionNotification,
            _wallet_name: &str,
            contacts: &[Contact],
            _user_language: &Language,
            _wallet_balance_sats: Option<i64>,
        ) -> Vec<(NotificationMethod, NotificationResult, String)> {
            let alert = notification.timelock_spend().is_some();
            contacts
                .iter()
                .flat_map(|contact| {
                    contact
                        .notification_methods
                        .iter()
                        .map(move |method| (contact, method))
                })
                .map(|(contact, method)| {
                    self.deliveries.fetch_add(1, Ordering::SeqCst);
                    self.told
                        .lock()
                        .unwrap()
                        .push((contact.name.clone(), alert));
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
        /// Plays the worker of the email queue in an [`email_fixture`].
        emails: ManualEmailWorker,
        checksum: String,
        directory: TempDir,
    }

    /// A self-hosted wallet with one contact that has an enabled webhook.
    async fn fixture() -> Fixture {
        fixture_with(
            ProviderType::Webhook,
            "https://hooks.example.invalid/canary",
        )
        .await
    }

    /// A wallet with one contact that has an email address, served by the
    /// real email provider. Its queue has no worker: the test plays it, and
    /// so decides whether Resend accepts what was queued.
    async fn email_fixture() -> Fixture {
        fixture_with(ProviderType::Email, "owner@example.invalid").await
    }

    async fn fixture_with(provider_type: ProviderType, target: &str) -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let by_email = provider_type == ProviderType::Email;
        let (dispatcher, provider, emails) = start(&directory, by_email).await;
        let metadata_db = &dispatcher.wallet_manager.metadata_db;
        let checksum = metadata_db
            .insert_wallet("Cold storage", "descriptor-cold-storage", "foss-user")
            .await
            .unwrap();
        metadata_db
            .insert_contact_with_notification_methods(
                &checksum,
                "Owner",
                vec![(provider_type, target.to_string())],
            )
            .await
            .unwrap();

        Fixture {
            dispatcher,
            provider,
            emails,
            checksum,
            directory,
        }
    }

    /// Stops the app and starts it again on the same database. Whatever was
    /// only in memory, such as the email queue, is gone.
    async fn restart(fixture: Fixture) -> Fixture {
        let Fixture {
            dispatcher,
            emails,
            checksum,
            directory,
            ..
        } = fixture;
        drop((dispatcher, emails));

        let (dispatcher, provider, emails) = start(&directory, true).await;
        Fixture {
            dispatcher,
            provider,
            emails,
            checksum,
            directory,
        }
    }

    /// Starts a dispatcher on the database in `directory`. Its only provider
    /// is the counting one or, with `by_email`, the real email provider.
    async fn start(
        directory: &TempDir,
        by_email: bool,
    ) -> (
        NotificationDispatcher,
        Arc<CountingProvider>,
        ManualEmailWorker,
    ) {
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

        let provider = Arc::new(CountingProvider::default());
        let (queue, emails) = ManualEmailWorker::new();
        let mut manager = NotificationManager::new();
        if by_email {
            manager.register_provider(Arc::new(EmailProvider::new(
                true,
                queue,
                wallet_manager.metadata_db.clone(),
            )));
        } else {
            manager.register_provider(provider.clone());
        }
        let dispatcher = NotificationDispatcher::new(Arc::new(manager), wallet_manager, config);
        (dispatcher, provider, emails)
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
            timelock_spend: None,
            parent_txid: None,
            notification_status: vec![],
        })
    }

    /// A send seen in the mempool that spends through a timelocked path.
    fn timelocked_spend(checksum: &str) -> TransactionNotification {
        TransactionNotification::Pending(Transaction {
            txid: "c".repeat(64),
            wallet_checksum: checksum.to_string(),
            transaction_type: EventType::Send,
            amount_sats: 50_000,
            fee_sats: Some(300),
            block_height: None,
            first_seen_at: 1_700_000_000,
            confirmed_at: None,
            transaction_status: TransactionStatus::Pending,
            replaced_by_txid: None,
            replaced_at: None,
            timelock_spend: Some(TimelockSpend {
                paths: vec![TimelockSpendPath {
                    path_id: None,
                    signers: None,
                    timelocks: vec![Timelock::RelativeBlocks { blocks: 4_320 }],
                }],
            }),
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

    /// Records the reminder as owed to `method_ids`, as the sync does before
    /// it publishes one.
    async fn claim_timelock_reminder(fixture: &Fixture, method_ids: Vec<String>) {
        let stage = TimelockReminderKey {
            outpoint: format!("{}:0", "b".repeat(64)),
            path_id: "0123456789abcdef".to_string(),
            stage_days: 30,
        };
        let claimed = fixture
            .dispatcher
            .wallet_manager
            .metadata_db
            .claim_timelock_reminder(
                &fixture.checksum,
                "reminder",
                method_ids.clone(),
                vec![vec![stage]],
                1_800_000_000,
            )
            .await
            .unwrap();
        assert_eq!(claimed, method_ids.len());
    }

    /// The wallet's notification methods that get timelock reminders.
    async fn reminder_recipients(fixture: &Fixture) -> Vec<String> {
        let contacts = fixture
            .dispatcher
            .wallet_manager
            .metadata_db
            .get_contacts_with_notification_methods(&fixture.checksum)
            .await
            .unwrap();
        timelock_reminder_recipients(&contacts)
    }

    /// The notification methods the reminder is still owed to.
    async fn still_owed(fixture: &Fixture) -> Vec<String> {
        let mut owed: Vec<String> = fixture
            .dispatcher
            .wallet_manager
            .metadata_db
            .pending_timelock_reminder_methods("reminder")
            .await
            .unwrap()
            .into_iter()
            .collect();
        owed.sort();
        owed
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
        claim_timelock_reminder(&fixture, reminder_recipients(&fixture).await).await;

        for event in [
            incoming_transaction(&fixture.checksum),
            balance_alert(&fixture.checksum),
            timelock_reminder(&fixture.checksum),
        ] {
            fixture.dispatcher.dispatch(&event).await;
        }

        assert_eq!(fixture.provider.deliveries.load(Ordering::SeqCst), 3);
        assert_eq!(timelock_reminder_log_rows(&fixture.dispatcher), 1);
        assert!(still_owed(&fixture).await.is_empty());
    }

    #[tokio::test]
    async fn sends_a_timelock_reminder_only_to_the_methods_it_is_owed_to() {
        let fixture = fixture().await;
        let owner = reminder_recipients(&fixture).await;
        fixture
            .dispatcher
            .wallet_manager
            .metadata_db
            .insert_contact_with_notification_methods(
                &fixture.checksum,
                "Heir",
                vec![(
                    ProviderType::Webhook,
                    "https://hooks.example.invalid/heir".to_string(),
                )],
            )
            .await
            .unwrap();
        assert_eq!(reminder_recipients(&fixture).await.len(), 2);

        // A reminder that was not recorded for anyone goes nowhere.
        fixture
            .dispatcher
            .dispatch(&timelock_reminder(&fixture.checksum))
            .await;
        assert_eq!(fixture.provider.deliveries.load(Ordering::SeqCst), 0);

        // Recorded for the owner only, it reaches the owner only.
        claim_timelock_reminder(&fixture, owner.clone()).await;
        assert_eq!(still_owed(&fixture).await, owner);
        fixture
            .dispatcher
            .dispatch(&timelock_reminder(&fixture.checksum))
            .await;
        assert_eq!(fixture.provider.deliveries.load(Ordering::SeqCst), 1);
        assert!(still_owed(&fixture).await.is_empty());

        // Delivered, it is not sent again if the event arrives twice.
        fixture
            .dispatcher
            .dispatch(&timelock_reminder(&fixture.checksum))
            .await;
        assert_eq!(fixture.provider.deliveries.load(Ordering::SeqCst), 1);
        assert_eq!(timelock_reminder_log_rows(&fixture.dispatcher), 1);
    }

    #[tokio::test]
    async fn keeps_an_email_reminder_owed_until_resend_accepts_it() {
        let mut fixture = email_fixture().await;
        let recipients = reminder_recipients(&fixture).await;
        assert_eq!(recipients.len(), 1);
        claim_timelock_reminder(&fixture, recipients.clone()).await;

        // In the queue, the email is not delivered yet.
        fixture
            .dispatcher
            .dispatch(&timelock_reminder(&fixture.checksum))
            .await;
        assert_eq!(still_owed(&fixture).await, recipients);

        // Accepted by Resend, it is.
        assert_eq!(fixture.emails.accept_queued().await, 1);
        assert!(still_owed(&fixture).await.is_empty());

        // Delivered, it is not queued again if the event arrives twice.
        fixture
            .dispatcher
            .dispatch(&timelock_reminder(&fixture.checksum))
            .await;
        assert_eq!(fixture.emails.accept_queued().await, 0);
        assert_eq!(timelock_reminder_log_rows(&fixture.dispatcher), 1);
    }

    #[tokio::test]
    async fn sends_an_email_reminder_again_when_the_queued_email_was_never_accepted() {
        let mut fixture = email_fixture().await;
        let recipients = reminder_recipients(&fixture).await;
        claim_timelock_reminder(&fixture, recipients.clone()).await;

        // The email is queued, then Resend rejects it until the worker gives up.
        fixture
            .dispatcher
            .dispatch(&timelock_reminder(&fixture.checksum))
            .await;
        assert_eq!(fixture.emails.reject_queued(), 1);
        assert_eq!(still_owed(&fixture).await, recipients);

        // Still owed, the reminder goes out when a later sync publishes it again.
        fixture
            .dispatcher
            .dispatch(&timelock_reminder(&fixture.checksum))
            .await;
        assert_eq!(fixture.emails.accept_queued().await, 1);
        assert!(still_owed(&fixture).await.is_empty());
    }

    #[tokio::test]
    async fn sends_an_email_reminder_again_when_a_restart_emptied_the_queue() {
        let fixture = email_fixture().await;
        let recipients = reminder_recipients(&fixture).await;
        claim_timelock_reminder(&fixture, recipients.clone()).await;

        // The email is queued, and the process stops before the worker sends it.
        fixture
            .dispatcher
            .dispatch(&timelock_reminder(&fixture.checksum))
            .await;
        let mut fixture = restart(fixture).await;
        assert_eq!(still_owed(&fixture).await, recipients);

        // Still owed, the reminder goes out when a later sync publishes it again.
        fixture
            .dispatcher
            .dispatch(&timelock_reminder(&fixture.checksum))
            .await;
        assert_eq!(fixture.emails.accept_queued().await, 1);
        assert!(still_owed(&fixture).await.is_empty());
    }

    #[tokio::test]
    async fn completes_no_reminder_for_other_emails() {
        let mut fixture = email_fixture().await;
        let recipients = reminder_recipients(&fixture).await;
        claim_timelock_reminder(&fixture, recipients.clone()).await;

        // A transaction email that Resend accepts says nothing about the reminder.
        fixture
            .dispatcher
            .dispatch(&incoming_transaction(&fixture.checksum))
            .await;
        assert_eq!(fixture.emails.accept_queued().await, 1);
        assert_eq!(still_owed(&fixture).await, recipients);
    }

    #[tokio::test]
    async fn skips_timelock_reminders_for_contacts_who_turned_them_off() {
        let fixture = fixture().await;
        let recipients = reminder_recipients(&fixture).await;
        claim_timelock_reminder(&fixture, recipients.clone()).await;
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
        assert_eq!(still_owed(&fixture).await, recipients);
    }

    #[tokio::test]
    async fn sends_a_timelocked_spend_as_an_alert_or_as_the_send_it_also_is() {
        // "Owner" keeps every notification on.
        let fixture = fixture().await;
        let metadata_db = &fixture.dispatcher.wallet_manager.metadata_db;
        for (name, setting) in [
            // Wants the alert and no other transaction notice.
            ("Heir", "notify_sending = 0"),
            // Wants sends, without the alert.
            ("Bookkeeper", "notify_timelock_spends = 0"),
            // Wants neither.
            ("Away", "notify_sending = 0, notify_timelock_spends = 0"),
        ] {
            metadata_db
                .insert_contact_with_notification_methods(
                    &fixture.checksum,
                    name,
                    vec![(
                        ProviderType::Webhook,
                        format!("https://hooks.example.invalid/{name}"),
                    )],
                )
                .await
                .unwrap();
            let conn = metadata_db.pool.get().unwrap();
            let updated = conn
                .execute(
                    &format!("UPDATE contacts SET {setting} WHERE name = ?1"),
                    [name],
                )
                .unwrap();
            assert_eq!(updated, 1);
        }

        // The sync stores a transaction before it announces it.
        metadata_db
            .insert_transaction(&TransactionInsert {
                txid: "c".repeat(64),
                wallet_checksum: fixture.checksum.clone(),
                transaction_type: EventType::Send,
                amount_sats: 50_000,
                first_seen_at: 1_700_000_000,
                ..TransactionInsert::default()
            })
            .await
            .unwrap();

        fixture
            .dispatcher
            .dispatch(&timelocked_spend(&fixture.checksum))
            .await;

        let mut told = fixture.provider.told.lock().unwrap().clone();
        told.sort();
        assert_eq!(
            told,
            [
                ("Bookkeeper".to_string(), false),
                ("Heir".to_string(), true),
                ("Owner".to_string(), true),
            ]
        );

        // Either way it is logged as the send it is.
        let conn = metadata_db.pool.get().unwrap();
        let logged: Vec<String> = conn
            .prepare("SELECT notification_type FROM notification_logs")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(logged, ["sending"; 3]);
    }

    #[tokio::test]
    async fn skips_events_for_a_soft_deleted_wallet() {
        let fixture = fixture().await;
        claim_timelock_reminder(&fixture, reminder_recipients(&fixture).await).await;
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
