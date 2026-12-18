//! The [`NotificationProvider`] trait and [`NotificationManager`], which sends a
//! notification through every registered provider, plus the rules for which contact
//! methods receive which events.

use crate::metadata::{
    Contact, Language, NotificationMethod, TimelockReminderNotification, TimelockReminderStage,
    TransactionNotification, TransactionStatus,
};
use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationResult {
    pub success: bool,
    pub provider_id: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInfo {
    pub name: String,
    pub display_name: String,
    pub config_schema: serde_json::Value,
}

// `async_trait` because providers are stored as `Arc<dyn NotificationProvider>`, and native `async fn` in traits is not dyn-compatible.
#[async_trait]
pub trait NotificationProvider: Send + Sync {
    async fn send_notification(
        &self,
        notification: &TransactionNotification,
        wallet_name: &str,
        contacts: &[Contact],
        user_language: &Language,
        wallet_balance_sats: Option<i64>,
    ) -> Vec<(NotificationMethod, NotificationResult, String)>;

    fn provider_info(&self) -> ProviderInfo;
    fn name(&self) -> &'static str;

    /// Whether a successful result only means the message was queued for a
    /// background worker, not that the delivering service accepted it.
    ///
    /// A timelock reminder is not recorded as delivered on such a result:
    /// the provider records it itself once the message has been accepted.
    fn queues_messages(&self) -> bool {
        false
    }
}

pub fn notification_methods_for_provider<'a>(
    contacts: &'a [Contact],
    provider_type: &'a crate::metadata::ProviderType,
) -> impl Iterator<Item = (&'a Contact, &'a NotificationMethod)> + 'a {
    contacts.iter().flat_map(move |contact| {
        contact
            .notification_methods
            .iter()
            .filter(move |method| method.is_enabled && &method.provider_type == provider_type)
            .map(move |method| (contact, method))
    })
}

/// Whether a contact is told about an event.
///
/// A spend through a timelocked path is an alert of its own: the contact's
/// transaction settings do not silence it, only its own setting does. The
/// contacts who turned it off get the event as an ordinary transaction (see
/// [`TransactionNotification::without_timelock_spend`]).
pub fn contact_allows_notification(
    contact: &Contact,
    notification: &TransactionNotification,
) -> bool {
    if !contact.is_active {
        return false;
    }
    if notification.timelock_spend().is_some() {
        return contact.notify_timelock_spends;
    }

    match notification {
        TransactionNotification::Pending(tx) => {
            if tx.transaction_status == TransactionStatus::Replaced {
                contact.notify_rbf
            } else if tx.parent_txid.is_some() {
                contact.notify_cpfp
            } else {
                match tx.transaction_type {
                    crate::metadata::EventType::Send => contact.notify_sending,
                    crate::metadata::EventType::Receive => contact.notify_receiving,
                }
            }
        }
        TransactionNotification::Confirmed(tx) => match tx.transaction_type {
            crate::metadata::EventType::Send => contact.notify_sent,
            crate::metadata::EventType::Receive => contact.notify_received,
        },
        TransactionNotification::BalanceAlert(alert) => match alert.contact_id.as_ref() {
            Some(contact_id) => contact.id.as_deref() == Some(contact_id.as_str()),
            // Legacy wallet-level alerts keep their original semantics: send to
            // every active contact until the user deletes or recreates them.
            None => true,
        },
        TransactionNotification::TimelockReminder(_) => contact.notify_timelock_reminders,
    }
}

/// The notification methods a wallet's timelock reminders go to: the enabled
/// methods of the contacts [`contact_allows_notification`] lets them through
/// for. Reminder deliveries are tracked for each of them.
pub fn timelock_reminder_recipients(contacts: &[Contact]) -> Vec<String> {
    contacts
        .iter()
        .filter(|contact| contact.is_active && contact.notify_timelock_reminders)
        .flat_map(|contact| &contact.notification_methods)
        .filter(|method| method.is_enabled)
        .filter_map(|method| method.id.clone())
        .collect()
}

pub fn notification_log_type(notification: &TransactionNotification) -> &'static str {
    match notification {
        TransactionNotification::Pending(tx) => {
            if tx.transaction_status == TransactionStatus::Replaced {
                "rbf"
            } else if tx.parent_txid.is_some() {
                "cpfp"
            } else {
                match tx.transaction_type {
                    crate::metadata::EventType::Send => "sending",
                    crate::metadata::EventType::Receive => "receiving",
                }
            }
        }
        TransactionNotification::Confirmed(tx) => match tx.transaction_type {
            crate::metadata::EventType::Send => "sent",
            crate::metadata::EventType::Receive => "received",
        },
        TransactionNotification::BalanceAlert(_) => "balance_alert",
        TransactionNotification::TimelockReminder(reminder) => timelock_event_name(reminder),
    }
}

/// Event name of a timelock reminder: `timelock_reminder` before the opening,
/// `timelock_open` once a path is open.
pub fn timelock_event_name(reminder: &TimelockReminderNotification) -> &'static str {
    match reminder.stage {
        TimelockReminderStage::Before { .. } => "timelock_reminder",
        TimelockReminderStage::Open => "timelock_open",
    }
}

pub struct NotificationManager {
    providers: HashMap<String, Arc<dyn NotificationProvider>>,
}

impl NotificationManager {
    pub fn new() -> Self {
        Self {
            providers: HashMap::new(),
        }
    }

    pub fn register_provider(&mut self, provider: Arc<dyn NotificationProvider>) {
        let name = provider.name().to_string();
        self.providers.insert(name, provider);
    }

    pub fn list_providers(&self) -> Vec<ProviderInfo> {
        self.providers
            .values()
            .map(|provider| provider.provider_info())
            .collect()
    }

    /// Whether the provider only queues its messages; see
    /// [`NotificationProvider::queues_messages`].
    pub fn queues_messages(&self, provider_name: &str) -> bool {
        self.providers
            .get(provider_name)
            .is_some_and(|provider| provider.queues_messages())
    }

    pub async fn send_notifications(
        &self,
        provider_name: &str,
        notification: &TransactionNotification,
        wallet_name: &str,
        contacts: &[Contact],
        user_language: &Language,
        wallet_balance_sats: Option<i64>,
    ) -> Result<Vec<(NotificationMethod, NotificationResult, String)>> {
        match self.providers.get(provider_name) {
            Some(provider) => {
                let results = provider
                    .send_notification(
                        notification,
                        wallet_name,
                        contacts,
                        user_language,
                        wallet_balance_sats,
                    )
                    .await;
                Ok(results)
            }
            None => Err(anyhow::anyhow!(
                "Notification provider '{provider_name}' not found"
            )),
        }
    }
}

impl Default for NotificationManager {
    fn default() -> Self {
        Self::new()
    }
}
