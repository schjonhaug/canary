//! Request DTOs for API endpoints

use crate::metadata::{
    BalanceAlertType, ContentPrivacyLevel, NotificationContentFields, ProviderType,
};
use crate::nostr_provider::NostrDmMode;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub struct CreateWalletRequest {
    /// The name of the wallet
    pub name: String,
    /// The multipath output descriptor for the wallet or extended public key (XPUB)
    pub descriptor: String,
    /// The user's preferred language for notifications (optional)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_language: Option<String>,
    /// Whether this is a fresh wallet with no transaction history (optional)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_fresh_wallet: Option<bool>,
    /// Script type for XPUB wallets (required when `is_fresh_wallet=true` and descriptor is XPUB, optional for advanced settings)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_type: Option<String>,
    /// Stop gap for advanced users (auto, 250, 500, 750, 1000)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_gap: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct UpdateWalletRequest {
    /// The new name for the wallet
    pub name: String,
}

#[derive(Deserialize, Serialize)]
pub struct NotificationMethodRequest {
    /// The provider type (sms or ntfy)
    pub provider_type: ProviderType,
    /// The notification target (phone number or ntfy topic)
    pub notification_target: String,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
    /// Omitted on create defaults to Standard. Omitted on update preserves the
    /// existing method level.
    #[serde(default)]
    pub content_privacy_level: Option<ContentPrivacyLevel>,
    /// Explicit per-method content selection. When present this takes
    /// precedence over the legacy privacy level.
    #[serde(default)]
    pub content_fields: Option<NotificationContentFields>,
}

fn default_true() -> bool {
    true
}

/// A wallet's timelock reminder switch and lead times in days.
#[derive(Debug, Deserialize, Serialize)]
pub struct UpdateTimelockRemindersRequest {
    pub enabled: bool,
    #[serde(default)]
    pub lead_days: Vec<u16>,
}

#[derive(Deserialize, Serialize)]
pub struct CreateContactWithMethodsRequest {
    /// The name of the contact person
    pub name: String,
    /// List of notification methods for this contact
    pub notification_methods: Vec<NotificationMethodRequest>,
    #[serde(default = "default_true")]
    pub notify_sending: bool,
    #[serde(default = "default_true")]
    pub notify_sent: bool,
    #[serde(default = "default_true")]
    pub notify_receiving: bool,
    #[serde(default = "default_true")]
    pub notify_received: bool,
    /// Defaults to true for backwards-compatible API clients that omit the new flag.
    /// The frontend creation flow sends its safer recommended default explicitly.
    #[serde(default = "default_true")]
    pub notify_cpfp: bool,
    /// Defaults to true for backwards-compatible API clients that omit the new flag.
    /// The frontend creation flow sends its safer recommended default explicitly.
    #[serde(default = "default_true")]
    pub notify_rbf: bool,
    #[serde(default)]
    pub include_wallet_balance_in_tx_notifications: bool,
    /// Reminders before a timelocked spending path opens. On unless turned off.
    #[serde(default = "default_true")]
    pub notify_timelock_reminders: bool,
    /// Alerts when a spend goes through a timelocked spending path. On unless
    /// turned off.
    #[serde(default = "default_true")]
    pub notify_timelock_spends: bool,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct SendContactVerificationRequest {
    /// Contact name
    pub name: String,
    /// Phone number to verify (optional)
    pub phone_number: Option<String>,
    /// Email address to verify (optional)
    pub email_address: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct UpdateContactRequest {
    /// Contact name
    pub name: String,
    /// Notification methods for the contact
    pub notification_methods: Vec<NotificationMethodRequest>,
    #[serde(default)]
    pub notify_sending: Option<bool>,
    #[serde(default)]
    pub notify_sent: Option<bool>,
    #[serde(default)]
    pub notify_receiving: Option<bool>,
    #[serde(default)]
    pub notify_received: Option<bool>,
    #[serde(default)]
    pub notify_cpfp: Option<bool>,
    #[serde(default)]
    pub notify_rbf: Option<bool>,
    #[serde(default)]
    pub include_wallet_balance_in_tx_notifications: Option<bool>,
    #[serde(default)]
    pub notify_timelock_reminders: Option<bool>,
    #[serde(default)]
    pub notify_timelock_spends: Option<bool>,
}

#[derive(Deserialize, Serialize)]
pub struct VerifyContactRequest {
    /// Phone number being verified (optional)
    pub phone_number: Option<String>,
    /// Email address being verified (optional)
    pub email_address: Option<String>,
    /// Verification code
    pub code: String,
}

#[derive(Deserialize, Serialize)]
pub struct CreateBalanceAlertRequest {
    /// Contact this threshold belongs to. Required when creating an alert.
    pub contact_id: Option<String>,
    /// Balance threshold in satoshis (Option 1: BTC threshold)
    pub threshold_sats: Option<i64>,
    /// Alert type (above, below, equals)
    pub alert_type: BalanceAlertType,
    /// Fiat currency code (Option 2: Fiat threshold)
    pub threshold_currency: Option<String>, // e.g., "USD", "EUR"
    /// Fiat amount when currency is set
    pub threshold_fiat_amount: Option<f64>,
}

#[derive(Deserialize, Serialize)]
pub struct ContactFormRequest {
    /// The sender's email address
    pub email: String,
    /// The message content
    pub message: String,
}

#[derive(Deserialize, Serialize)]
pub struct CreateCheckoutSessionRequest {
    /// The subscription tier to purchase
    pub tier: String,
    /// Whether to use yearly billing (default is monthly)
    pub is_yearly: Option<bool>,
}

#[derive(Deserialize, Serialize)]
pub struct CreateCustomerPortalRequest {
    /// Return URL after customer portal session
    pub return_url: String,
}

#[derive(Deserialize, Serialize)]
pub struct DemoLoginRequest {
    /// Browser locale for language preference (e.g., "no-NO", "en-US")
    pub browser_locale: Option<String>,
}

#[derive(Deserialize)]
pub struct TestNtfyRequest {
    /// The ntfy topic to send the test notification to
    pub topic: String,
    pub wallet_checksum: Option<String>,
    pub contact_id: Option<String>,
    pub method_id: Option<String>,
}

#[derive(Deserialize)]
pub struct TestWebhookRequest {
    /// The absolute HTTP(S) URL to receive the test payload
    pub url: String,
    pub wallet_checksum: Option<String>,
    pub contact_id: Option<String>,
    pub method_id: Option<String>,
}

#[derive(Deserialize)]
pub struct TestTelegramRequest {
    pub chat_id: String,
    pub wallet_checksum: Option<String>,
    pub contact_id: Option<String>,
    pub method_id: Option<String>,
}

#[derive(Deserialize)]
pub struct TestNostrRequest {
    /// Recipient npub or hex public key to receive the test DM
    pub recipient: String,
    /// Nostr DM format to test. Defaults to the saved instance setting.
    pub dm_mode: Option<NostrDmMode>,
    pub wallet_checksum: Option<String>,
    pub contact_id: Option<String>,
    pub method_id: Option<String>,
}

#[derive(Deserialize)]
pub struct UpdateNostrSettingsRequest {
    pub dm_mode: NostrDmMode,
}

#[derive(Deserialize)]
pub struct UpdateTelegramSettingsRequest {
    pub bot_token: String,
}

#[derive(Deserialize)]
pub struct IntegrityCheckRequest {
    #[serde(default)]
    pub auto_fix: bool,
}
