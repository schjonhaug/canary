//! Records and parameter types shared by the metadata database and its callers:
//! users, wallets, contacts, notification methods, transactions, balance alerts and
//! billing, plus small enums such as [`EventType`] and [`Language`].

use super::status::{
    NotificationDeliveryStatus, SubscriptionStatus, TransactionStatus, WalletStatus, WalletType,
};
use crate::subscription::SubscriptionTier;
use crate::wallet::Timelock;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::num::Wrapping;

/// Error type for type conversion failures
#[derive(Debug)]
pub struct ParseError(pub String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for ParseError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitDecision {
    pub allowed: bool,
    pub retry_after_seconds: Option<i64>,
}

#[derive(Debug, Default, Serialize, Deserialize, Clone, Copy, PartialEq)]
pub enum EventType {
    #[serde(rename = "send")]
    #[default]
    Send,
    #[serde(rename = "receive")]
    Receive,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq)]
pub enum Language {
    #[serde(rename = "en-US")]
    English,
    #[serde(rename = "nb")]
    Norwegian,
    #[serde(rename = "es-419")]
    Spanish,
    #[serde(rename = "pt-BR")]
    Portuguese,
    #[serde(rename = "de-DE")]
    German,
    #[serde(rename = "fr-FR")]
    French,
    #[serde(rename = "ja")]
    Japanese,
    #[serde(rename = "da")]
    Danish,
    #[serde(rename = "sv")]
    Swedish,
}

impl Language {
    pub fn as_str(self) -> &'static str {
        match self {
            Language::English => "en-US",
            Language::Norwegian => "nb",
            Language::Spanish => "es-419",
            Language::Portuguese => "pt-BR",
            Language::German => "de-DE",
            Language::French => "fr-FR",
            Language::Japanese => "ja",
            Language::Danish => "da",
            Language::Swedish => "sv",
        }
    }

    /// Returns the Twilio Verify locale code for this language.
    ///
    /// Note: Twilio uses lowercase locale codes (e.g., `pt-br`) while our i18n
    /// system uses standard BCP 47 codes (e.g., `pt-BR`). This method returns
    /// the Twilio-specific format.
    ///
    /// See: <https://www.twilio.com/docs/verify/supported-languages>
    pub fn twilio_locale(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::Norwegian => "nb",
            Language::Spanish => "es",
            Language::Portuguese => "pt-br",
            Language::German => "de",
            Language::French => "fr",
            Language::Japanese => "ja",
            Language::Danish => "da",
            Language::Swedish => "sv",
        }
    }
}

impl From<&str> for Language {
    fn from(s: &str) -> Self {
        match s {
            "nb" => Language::Norwegian,
            "es-419" => Language::Spanish,
            "pt-BR" => Language::Portuguese,
            "de-DE" => Language::German,
            "fr-FR" => Language::French,
            "ja" => Language::Japanese,
            "da" => Language::Danish,
            "sv" => Language::Swedish,
            // "en-US" and unknown locales fall back to English
            _ => Language::English,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct UserRecord {
    pub id: String, // UUIDv4
    pub email: String,
    pub password_hash: String,
    pub name: Option<String>,
    pub is_admin: bool,
    pub is_demo: bool,
    pub email_verified: bool,
    // Subscription fields
    pub subscription_tier: SubscriptionTier,
    pub trial_ends_at: Option<String>,
    pub subscription_status: SubscriptionStatus,
    pub stripe_customer_id: Option<String>,
    pub stripe_subscription_id: Option<String>,
    pub subscription_started_at: Option<String>,
    pub subscription_ends_at: Option<String>,
    pub created_at: String,
    // User preferences
    pub preferred_fiat_currency: Option<String>,
    pub preferred_language: Option<String>,
}

impl UserRecord {}

/// Convert browser locale to language code for emails and notifications
/// Returns the exact locale code that matches our YAML translation files
pub fn locale_to_language(locale: &str) -> &'static str {
    let lang_code = locale.split(['-', '_']).next().unwrap_or("").to_lowercase();
    match lang_code.as_str() {
        "nb" | "nn" | "no" => "nb",
        "es" => "es-419",
        "pt" => "pt-BR",
        "de" => "de-DE",
        "fr" => "fr-FR",
        "ja" => "ja",
        "da" => "da",
        "sv" => "sv",
        _ => "en-US",
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct TwilioConfig {
    pub id: Option<i64>,
    pub account_sid: String,
    pub auth_token: String,
    pub sender_id: String,
    pub verify_service_sid: Option<String>,
    pub created_at: String,
}

impl EventType {
    pub fn as_str(self) -> &'static str {
        match self {
            EventType::Send => "send",
            EventType::Receive => "receive",
        }
    }
}

impl TryFrom<&str> for EventType {
    type Error = ParseError;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        match s {
            "send" => Ok(EventType::Send),
            "receive" => Ok(EventType::Receive),
            _ => Err(ParseError(format!("Invalid event type: {s}"))),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WalletMetadata {
    pub checksum: String,
    pub name: String,
    pub descriptor: String,
    pub hex_color: String,
    pub created_at: String,
    pub balance_total: Option<i64>,
    pub last_activity: Option<String>,
    pub status: WalletStatus,
    pub contact_count: Option<i64>,
    pub user_id: String,
    pub is_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balance_fiat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fiat_currency: Option<String>,
    pub wallet_type: WalletType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Contact {
    pub id: Option<String>, // UUIDv4
    pub wallet_checksum: String,
    pub name: String,
    pub notification_methods: Vec<NotificationMethod>,
    pub created_at: String,
    pub is_active: bool,
    pub notify_sending: bool,
    pub notify_sent: bool,
    pub notify_receiving: bool,
    pub notify_received: bool,
    pub notify_cpfp: bool,
    pub notify_rbf: bool,
    pub include_wallet_balance_in_tx_notifications: bool,
    /// Whether this contact gets reminders before a timelocked spending path opens.
    pub notify_timelock_reminders: bool,
    /// Whether this contact is alerted when a spend goes through a timelocked
    /// spending path, whatever its other transaction settings say.
    pub notify_timelock_spends: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct NotificationMethod {
    pub id: Option<String>, // UUIDv4
    pub contact_id: String, // UUIDv4
    pub provider_type: ProviderType,
    pub notification_target: String, // provider-specific address, topic, key, or URL
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_target: Option<String>, // formatted version for display
    pub created_at: String,
    pub is_enabled: bool,
    pub content_fields: NotificationContentFields,
}

/// Optional information a single delivery method is allowed to disclose.
/// Generic detected/confirmed activity status is always included separately.
#[derive(Debug, Default, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct NotificationContentFields {
    #[serde(default)]
    pub wallet_name: bool,
    #[serde(default)]
    pub event_type: bool,
    #[serde(default)]
    pub transaction_amount: bool,
    #[serde(default)]
    pub transaction_balance: bool,
    #[serde(default)]
    pub balance_alert_condition: bool,
    #[serde(default)]
    pub balance_alert_threshold: bool,
    #[serde(default)]
    pub balance_alert_balance: bool,
}

impl NotificationContentFields {
    pub const fn minimal() -> Self {
        Self {
            wallet_name: false,
            event_type: false,
            transaction_amount: false,
            transaction_balance: false,
            balance_alert_condition: false,
            balance_alert_threshold: false,
            balance_alert_balance: false,
        }
    }

    pub const fn standard() -> Self {
        Self {
            wallet_name: true,
            event_type: true,
            ..Self::minimal()
        }
    }

    pub const fn detailed(include_transaction_balance: bool) -> Self {
        Self {
            wallet_name: true,
            event_type: true,
            transaction_amount: true,
            transaction_balance: include_transaction_balance,
            balance_alert_condition: true,
            balance_alert_threshold: true,
            balance_alert_balance: true,
        }
    }

    pub const fn from_legacy(
        level: ContentPrivacyLevel,
        include_transaction_balance: bool,
    ) -> Self {
        match level {
            ContentPrivacyLevel::Minimal => Self::minimal(),
            ContentPrivacyLevel::Standard => Self::standard(),
            ContentPrivacyLevel::Detailed => Self::detailed(include_transaction_balance),
        }
    }

    /// Conservative downgrade mirror. Older binaries may omit checked fields,
    /// but must never reveal a field that this method has disabled.
    pub const fn legacy_privacy_level(self) -> ContentPrivacyLevel {
        if self.wallet_name
            && self.event_type
            && self.transaction_amount
            && self.balance_alert_condition
            && self.balance_alert_threshold
            && self.balance_alert_balance
        {
            ContentPrivacyLevel::Detailed
        } else if self.wallet_name && self.event_type {
            ContentPrivacyLevel::Standard
        } else {
            ContentPrivacyLevel::Minimal
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ContentPrivacyLevel {
    Minimal,
    #[default]
    Standard,
    Detailed,
}

impl ContentPrivacyLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Standard => "standard",
            Self::Detailed => "detailed",
        }
    }
}

impl From<&str> for ContentPrivacyLevel {
    fn from(value: &str) -> Self {
        match value {
            "minimal" => Self::Minimal,
            "detailed" => Self::Detailed,
            _ => Self::Standard,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub enum ProviderType {
    #[serde(rename = "sms")]
    Sms,
    #[serde(rename = "ntfy")]
    Ntfy,
    #[serde(rename = "email")]
    Email,
    #[serde(rename = "nostr")]
    Nostr,
    #[serde(rename = "webhook")]
    Webhook,
    #[serde(rename = "telegram")]
    Telegram,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq)]
pub enum BalanceAlertType {
    #[serde(rename = "above")]
    Above,
    #[serde(rename = "below")]
    Below,
    #[serde(rename = "equals")]
    Equals,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct AdminSupportGrant {
    pub id: String,
    pub actor_user_id: String,
    pub target_user_id: String,
    pub reason: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BalanceAlert {
    pub id: String, // UUIDv4
    pub wallet_checksum: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact_id: Option<String>,
    pub threshold_sats: i64,
    pub alert_type: BalanceAlertType,
    pub is_active: bool,
    pub last_triggered_at: Option<u64>, // Unix timestamp
    pub created_at: String,
    // Fiat threshold support (migration 013)
    pub threshold_currency: Option<String>, // e.g., "USD", "EUR", None for BTC
    pub threshold_fiat_amount: Option<f64>, // Fiat amount when currency is set
    // Crossing detection support (migration 013)
    pub last_checked_balance_sats: Option<i64>, // For threshold crossing detection
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BalanceAlertNotification {
    pub id: String, // UUIDv4
    pub balance_alert_id: String,
    pub wallet_checksum: String,
    pub contact_id: Option<String>,
    pub threshold_sats: i64,
    pub current_balance_sats: i64,
    pub alert_type: BalanceAlertType,
    pub notification_sent_at: u64, // Unix timestamp
    pub created_at: String,
    // Fiat threshold snapshot (migration 013)
    pub threshold_currency: Option<String>,
    pub threshold_fiat_amount: Option<f64>,
    pub exchange_rate_snapshot: Option<f64>, // BTC/fiat rate at trigger time
}

/// How far a timelock reminder is from the opening it announces.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum TimelockReminderStage {
    /// The earliest covered path opens in about `days_left` days (at least 1).
    Before { days_left: u16 },
    /// A timelocked path can already spend the covered coins.
    Open,
}

/// One wallet's timelock reminder: a single message covering every coin whose
/// timelocked spending path reached a reminder stage that its recipients have
/// not been told about yet.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct TimelockReminderNotification {
    /// `UUIDv4` identifying this reminder in the delivery log.
    pub id: String,
    pub wallet_checksum: String,
    /// The most advanced stage among the covered coins.
    pub stage: TimelockReminderStage,
    /// Whether the earliest covered timelock is relative, so moving the coins
    /// to a new address in the wallet restarts it.
    pub relative: bool,
    /// Distinct coins covered by this reminder.
    pub coin_count: usize,
    /// Total value of the covered coins.
    pub amount_sats: i64,
    /// UNIX time of the earliest covered opening. For a time-based timelock,
    /// the time the chain's median time past has to reach, which wall clocks
    /// pass about an hour earlier; for a height-based one, an estimate from
    /// 10-minute blocks.
    pub opens_at_unix: u64,
    /// First block that can include a spend, for height-based timelocks.
    pub opens_at_height: Option<u32>,
}

impl ProviderType {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProviderType::Sms => "sms",
            ProviderType::Ntfy => "ntfy",
            ProviderType::Email => "email",
            ProviderType::Nostr => "nostr",
            ProviderType::Webhook => "webhook",
            ProviderType::Telegram => "telegram",
        }
    }
}

impl BalanceAlertType {
    pub fn as_str(self) -> &'static str {
        match self {
            BalanceAlertType::Above => "above",
            BalanceAlertType::Below => "below",
            BalanceAlertType::Equals => "equals",
        }
    }
}

impl From<&str> for ProviderType {
    fn from(s: &str) -> Self {
        match s {
            "sms" => ProviderType::Sms,
            "email" => ProviderType::Email,
            "nostr" => ProviderType::Nostr,
            "webhook" => ProviderType::Webhook,
            "telegram" => ProviderType::Telegram,
            // "ntfy" and unknown providers fall back to ntfy
            _ => ProviderType::Ntfy,
        }
    }
}

impl TryFrom<&str> for BalanceAlertType {
    type Error = ParseError;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        match s {
            "above" => Ok(BalanceAlertType::Above),
            "below" => Ok(BalanceAlertType::Below),
            "equals" => Ok(BalanceAlertType::Equals),
            _ => Err(ParseError(format!("Invalid balance alert type: {s}"))),
        }
    }
}

/// The timelocked spending paths a transaction spent its wallet's coins
/// through: a recovery or inheritance path, or a multisig that has decayed.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct TimelockSpend {
    /// The distinct timelocked paths the inputs were spent through.
    pub paths: Vec<TimelockSpendPath>,
}

/// One timelocked spending path that a transaction input was spent through.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct TimelockSpendPath {
    /// Id of the wallet's spending path, as its spending paths list it.
    /// `None` when the keys that signed do not single out a listed path.
    pub path_id: Option<String>,
    /// Who signs on that path, as the wallet's spending paths show it.
    /// `None` together with `path_id`.
    pub signers: Option<String>,
    /// The timelocks the input satisfied: at most one relative timelock,
    /// then at most one absolute timelock. Empty when the spend could not
    /// be read and counts as a timelocked spend to be safe.
    pub timelocks: Vec<Timelock>,
}

impl TimelockSpendPath {
    /// Stands for an input of a wallet with timelocked paths whose spend
    /// could not be read. It counts as a timelocked spend, so that a spend
    /// built to be unreadable is not announced as an ordinary one.
    pub(crate) fn unread() -> Self {
        Self {
            path_id: None,
            signers: None,
            timelocks: Vec::new(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Transaction {
    pub txid: String, // Bitcoin transaction ID (hash) - primary key
    pub wallet_checksum: String,
    pub transaction_type: EventType,
    pub amount_sats: i64,
    pub fee_sats: Option<i64>, // Transaction fee (for send transactions)
    pub block_height: Option<u32>, // NULL = mempool, >0 = confirmed at this height
    pub first_seen_at: u64,    // Unix timestamp when we first detected this transaction
    pub confirmed_at: Option<u64>, // Unix timestamp when transaction was confirmed
    pub parent_txid: Option<String>,
    // RBF replacement tracking
    pub transaction_status: TransactionStatus,
    pub replaced_by_txid: Option<String>, // Transaction ID that replaced this one (if any)
    pub replaced_at: Option<u64>,         // Unix timestamp when this transaction was replaced
    /// Set when the transaction spent through a timelocked spending path.
    pub timelock_spend: Option<TimelockSpend>,
    pub notification_status: Vec<NotificationStatus>,
}

/// Notification wrapper for transactions
/// Used to indicate why a notification is being sent for a transaction
#[derive(Debug, Clone)]
pub enum TransactionNotification {
    /// New transaction detected in mempool (first notification round)
    Pending(Transaction),
    /// Transaction confirmed in block (second notification round)
    Confirmed(Transaction),
    /// Balance alert triggered (balance threshold crossed)
    BalanceAlert(BalanceAlertNotification),
    /// A timelocked spending path is about to open, or has opened
    TimelockReminder(TimelockReminderNotification),
}

impl TransactionNotification {
    /// The timelocked spending paths this event's transaction spent through.
    ///
    /// When set, the event is an alert of its own for the contacts who ask
    /// for those, at first sight and again at confirmation. A transaction
    /// reported as replaced stays a replacement notice.
    pub fn timelock_spend(&self) -> Option<&TimelockSpend> {
        match self {
            Self::Pending(transaction)
                if transaction.transaction_status == TransactionStatus::Replaced =>
            {
                None
            }
            Self::Pending(transaction) | Self::Confirmed(transaction) => {
                transaction.timelock_spend.as_ref()
            }
            Self::BalanceAlert(_) | Self::TimelockReminder(_) => None,
        }
    }

    /// The same event as an ordinary transaction, for the contacts who do
    /// not ask for timelocked spend alerts. `None` when it is no such alert.
    pub fn without_timelock_spend(&self) -> Option<Self> {
        self.timelock_spend()?;
        let mut ordinary = self.clone();
        if let Self::Pending(transaction) | Self::Confirmed(transaction) = &mut ordinary {
            transaction.timelock_spend = None;
        }
        Some(ordinary)
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct TransactionWithWallet {
    pub txid: String, // Bitcoin transaction ID (hash) - primary key
    pub wallet_checksum: String,
    pub wallet_name: String,
    pub transaction_type: EventType,
    pub amount_sats: i64,
    pub fee_sats: Option<i64>, // Transaction fee (for send transactions)
    pub block_height: Option<u32>, // NULL = mempool, >0 = confirmed at this height
    pub first_seen_at: u64,    // Unix timestamp when we first detected this transaction
    pub confirmed_at: Option<u64>, // Unix timestamp when transaction was confirmed
    pub parent_txid: Option<String>,
    // RBF replacement tracking
    pub transaction_status: TransactionStatus,
    pub replaced_by_txid: Option<String>, // Transaction ID that replaced this one (if any)
    pub replaced_at: Option<u64>,         // Unix timestamp when this transaction was replaced
    pub label: Option<String>,
    /// Set when the transaction spent through a timelocked spending path.
    pub timelock_spend: Option<TimelockSpend>,
    pub notification_status: Vec<NotificationStatus>,
}

impl TransactionWithWallet {
    pub fn detail_sort_timestamp(&self) -> u64 {
        self.confirmed_at.unwrap_or(self.first_seen_at)
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct TransactionCursor {
    pub sort_timestamp: u64,
    pub txid: String,
}

impl TransactionCursor {
    pub fn encode(&self) -> String {
        URL_SAFE_NO_PAD.encode(format!("{}:{}", self.sort_timestamp, self.txid))
    }

    pub fn decode(cursor: &str) -> Result<Self, ParseError> {
        let decoded = URL_SAFE_NO_PAD
            .decode(cursor)
            .map_err(|_| ParseError("Invalid cursor".to_string()))?;
        let decoded =
            String::from_utf8(decoded).map_err(|_| ParseError("Invalid cursor".to_string()))?;
        let (sort_timestamp, txid) = decoded
            .split_once(':')
            .ok_or_else(|| ParseError("Invalid cursor".to_string()))?;
        let sort_timestamp = sort_timestamp
            .parse::<u64>()
            .map_err(|_| ParseError("Invalid cursor".to_string()))?;

        if txid.len() != 64 || !txid.chars().all(|character| character.is_ascii_hexdigit()) {
            return Err(ParseError("Invalid cursor".to_string()));
        }

        Ok(Self {
            sort_timestamp,
            txid: txid.to_string(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct TransactionPageRequest {
    pub limit: usize,
    pub cursor: Option<TransactionCursor>,
    pub since_timestamp: Option<u64>,
    pub include_notifications: bool,
}

#[derive(Debug, Clone)]
pub struct TransactionPage {
    pub transactions: Vec<TransactionWithWallet>,
    pub next_cursor: Option<TransactionCursor>,
    pub has_more: bool,
    pub applied_since_timestamp: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct TransactionSummary {
    pub txid: String, // Bitcoin transaction ID (hash) - primary key
    pub wallet_checksum: String,
    pub wallet_name: String,
    pub transaction_type: EventType,
    pub amount_sats: i64,
    pub fee_sats: Option<i64>, // Transaction fee (for send transactions)
    pub block_height: Option<u32>, // NULL = mempool, >0 = confirmed at this height
    pub first_seen_at: u64,    // Unix timestamp when we first detected this transaction
    pub confirmed_at: Option<u64>, // Unix timestamp when transaction was confirmed
    pub parent_txid: Option<String>,
    pub transaction_status: TransactionStatus,
    pub replaced_by_txid: Option<String>, // Transaction ID that replaced this one (if any)
    pub replaced_at: Option<u64>,         // Unix timestamp when this transaction was replaced
    pub label: Option<String>,
    /// Set when the transaction spent through a timelocked spending path.
    pub timelock_spend: Option<TimelockSpend>,
}

impl From<TransactionWithWallet> for TransactionSummary {
    fn from(value: TransactionWithWallet) -> Self {
        Self {
            txid: value.txid,
            wallet_checksum: value.wallet_checksum,
            wallet_name: value.wallet_name,
            transaction_type: value.transaction_type,
            amount_sats: value.amount_sats,
            fee_sats: value.fee_sats,
            block_height: value.block_height,
            first_seen_at: value.first_seen_at,
            confirmed_at: value.confirmed_at,
            parent_txid: value.parent_txid,
            transaction_status: value.transaction_status,
            replaced_by_txid: value.replaced_by_txid,
            replaced_at: value.replaced_at,
            label: value.label,
            timelock_spend: value.timelock_spend,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct NotificationStatus {
    pub contact_name: String,
    pub provider_name: String,
    pub status: NotificationDeliveryStatus,
    pub error_message: Option<String>,
    pub notification_target: Option<String>, // Phone number, email, or ntfy topic
    pub provider_type: Option<String>,       // 'sms', 'email', 'ntfy'
    pub created_at: String,                  // When the notification was sent
    pub notification_type: String,           // "pending" or "confirmed"
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WalletsListResponse {
    pub timestamp: u64,
    pub wallets: Vec<WalletMetadata>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WalletDetailResponse {
    pub timestamp: u64,
    pub wallet: WalletMetadata,
    pub transactions: Vec<TransactionSummary>,
    pub contacts: Vec<Contact>,
    pub balance_alerts: Vec<BalanceAlert>,
    pub pagination: WalletDetailPagination,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WalletDetailPagination {
    pub page_size: usize,
    pub next_cursor: Option<String>,
    pub has_more: bool,
    pub applied_since_timestamp: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct NonSyncingWalletsSummary {
    pub expired_trials: usize,
    pub cancelled_subscriptions: usize,
    pub expired_subscriptions: usize,
    pub past_due_subscriptions: usize,
    pub inactive_wallets: usize,
    pub total_non_syncing: usize,
}

#[derive(Debug, Clone)]
pub struct TransactionInsert {
    pub txid: String, // Bitcoin transaction ID (hash)
    pub wallet_checksum: String,
    pub transaction_type: EventType,
    pub amount_sats: i64,
    pub fee_sats: Option<i64>, // Transaction fee (for send transactions)
    pub block_height: Option<u32>, // NULL = mempool, >0 = confirmed at this height
    pub first_seen_at: u64,    // Unix timestamp when we first detected this transaction
    pub confirmed_at: Option<u64>, // Unix timestamp when transaction was confirmed
    pub parent_txid: Option<String>,
    // RBF replacement tracking
    pub transaction_status: TransactionStatus,
    pub replaced_by_txid: Option<String>, // Transaction ID that replaced this one (if any)
    pub replaced_at: Option<u64>,         // Unix timestamp when this transaction was replaced
    /// Set when the transaction spent through a timelocked spending path.
    pub timelock_spend: Option<TimelockSpend>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Bip329Label {
    #[serde(rename = "type")]
    pub record_type: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub label: String,
}

impl Default for TransactionInsert {
    fn default() -> Self {
        Self {
            txid: String::new(),
            wallet_checksum: String::new(),
            transaction_type: EventType::Send,
            amount_sats: 0,
            fee_sats: None,
            block_height: None,
            first_seen_at: 0,
            confirmed_at: None,
            parent_txid: None,
            transaction_status: TransactionStatus::Pending,
            replaced_by_txid: None,
            replaced_at: None,
            timelock_spend: None,
        }
    }
}

/// Extract checksum from a Bitcoin descriptor
pub fn extract_checksum(descriptor: &str) -> String {
    if let Some(start) = descriptor.rfind('#') {
        descriptor[start + 1..].to_string()
    } else {
        "Unknown".to_string()
    }
}

/// Convert checksum to hex color using DJB2 hash algorithm
#[expect(
    clippy::many_single_char_names,
    reason = "standard HSL-to-RGB notation"
)]
fn checksum_to_hex_color(checksum: &str) -> String {
    // DJB2 hash algorithm with position weighting for better distribution
    let mut hash = Wrapping(5381u32);
    for (weight, ch) in (1u32..).zip(checksum.chars()) {
        // DJB2: hash = ((hash << 5) + hash) + char
        // Add position weighting to further improve distribution
        hash = ((hash << 5) + hash) + Wrapping(u32::from(ch) * weight);
    }

    // Get hue (0-360 degrees)
    let hue = f64::from(hash.0 % 360);

    // Fixed saturation and lightness for consistent appearance
    let saturation = 70.0; // 70% saturation for vibrant colors
    let lightness = 50.0; // 50% lightness for good contrast

    // Convert HSL to RGB
    let c =
        (1.0_f64 - (2.0_f64 * (lightness / 100.0_f64) - 1.0_f64).abs()) * (saturation / 100.0_f64);
    let x = c * (1.0_f64 - ((hue / 60.0_f64) % 2.0_f64 - 1.0_f64).abs());
    let m = (lightness / 100.0_f64) - c / 2.0_f64;

    let (r, g, b) = if hue < 60.0_f64 {
        (c, x, 0.0_f64)
    } else if hue < 120.0_f64 {
        (x, c, 0.0_f64)
    } else if hue < 180.0_f64 {
        (0.0_f64, c, x)
    } else if hue < 240.0_f64 {
        (0.0_f64, x, c)
    } else if hue < 300.0_f64 {
        (x, 0.0_f64, c)
    } else {
        (c, 0.0_f64, x)
    };

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "HSL-to-RGB channels are within 0.0..=255.0 by construction"
    )]
    let to_channel = |value: f64| ((value + m) * 255.0_f64).round() as u8;
    let (r, g, b) = (to_channel(r), to_channel(g), to_channel(b));

    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Calculate hex color from descriptor
pub fn calculate_wallet_color(descriptor: &str) -> String {
    let checksum = extract_checksum(descriptor);
    checksum_to_hex_color(&checksum)
}

/// Parameters for creating a notification log entry
#[derive(Debug, Clone)]
pub struct NotificationLogParams<'a> {
    pub notification_method_id: &'a str,
    pub provider_name: &'a str,
    pub provider_message_id: Option<&'a str>,
    pub status: NotificationDeliveryStatus,
    pub error_message: Option<&'a str>,
    pub message_content: &'a str,
}

/// Parameters for triggering a balance alert notification
#[derive(Debug, Clone)]
pub struct BalanceAlertTriggerParams {
    pub contact_id: Option<String>,
    pub threshold_sats: i64,
    pub current_balance_sats: i64,
    pub alert_type: BalanceAlertType,
    pub threshold_currency: Option<String>,
    pub threshold_fiat_amount: Option<f64>,
    pub exchange_rate_snapshot: Option<f64>,
}

/// Parameters for updating a user's subscription
#[derive(Debug, Clone)]
pub struct SubscriptionUpdateParams<'a> {
    pub subscription_tier: &'a str,
    pub subscription_status: SubscriptionStatus,
    pub stripe_subscription_id: Option<&'a str>,
    pub subscription_started_at: Option<&'a str>,
    pub subscription_ends_at: Option<&'a str>,
    pub trial_ends_at: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct PendingBillingCheckout {
    pub token: String,
    pub user_id: String,
    pub provider: String,
    pub subscription_tier: String,
    pub billing_period: String,
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtcPayEventApplyResult {
    Applied,
    Duplicate,
    Stale,
    Superseded,
    CheckoutNotFound,
}

#[derive(Debug, Clone)]
pub struct BtcPaySubscriptionEventParams<'a> {
    pub delivery_id: &'a str,
    pub event_type: &'a str,
    pub event_timestamp: i64,
    pub event_priority: i64,
    pub checkout_token: &'a str,
    pub customer_id: &'a str,
    pub plan_id: &'a str,
    pub subscription_tier: &'a str,
    pub subscription_status: SubscriptionStatus,
    pub subscription_started_at: Option<&'a str>,
    pub subscription_ends_at: Option<&'a str>,
}

#[cfg(test)]
mod bip329_tests {
    use super::Bip329Label;

    #[test]
    fn serializes_transaction_labels_using_bip329_fields() {
        let label = Bip329Label {
            record_type: "tx".to_string(),
            reference: "ab".repeat(32),
            label: "rent".to_string(),
        };
        let json = serde_json::to_value(label).unwrap();
        assert_eq!(json["type"], "tx");
        assert_eq!(json["ref"], "ab".repeat(32));
        assert_eq!(json["label"], "rent");
    }
}
