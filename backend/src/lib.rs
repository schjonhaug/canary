//! Canary: a self-hosted backend that watches Bitcoin wallets and tells their
//! owners about incoming and outgoing transactions and balance changes.
//!
//! Wallets are watch-only descriptors, extended public keys or addresses, synced
//! with BDK against Electrum. The crate serves an axum HTTP API, keeps its state
//! in `SQLite` ([`MetadataDb`]) and delivers notifications through ntfy,
//! Telegram, Nostr and webhooks. `backend/ARCHITECTURE.md` in the
//! repository describes the module layout and data flow.

#[macro_use]
extern crate rust_i18n;

// Initialize i18n with locale files from ./locales directory
// Fallback to English (US) if translation is missing
i18n!("locales", fallback = "en-US");

pub mod api;
pub mod app;
pub mod auth;
pub mod config;
pub mod electrum;
mod electrum_history;
pub mod exchange_rates;
pub mod extractors;
pub mod handlers;
pub mod message_formatter;
pub mod metadata;
pub mod migrations;
pub mod models;
pub mod nostr_provider;
pub mod notifications;
pub mod ntfy_provider;
pub mod outbound_target;
mod rate_limit;
pub mod sync;
pub mod telegram_provider;
pub mod test_notification;
pub mod tls;
pub mod utils;
pub mod wallet;
pub mod webhook_provider;
pub mod xpub_converter;

// Re-export commonly used types
pub use config::AppConfig;
pub use electrum::{BlockHeader, ElectrumClient};
pub use message_formatter::MessageFormatter;
pub use metadata::{
    Contact, EventType, Language, MetadataDb, NotificationMethod, NotificationStatus, ProviderType,
    WalletDetailResponse, WalletMetadata, WalletsListResponse,
};
pub use migrations::MigrationRunner;
pub use nostr_provider::NostrProvider;
pub use notifications::{
    NotificationManager, NotificationProvider, NotificationResult, ProviderInfo,
};
pub use ntfy_provider::NtfyProvider;
pub use telegram_provider::TelegramProvider;
pub use utils::{compact_wallet_key_input, parse_multipath_descriptor, strip_key_origin};
pub use wallet::{WalletCreationService, WalletManager};
pub use webhook_provider::WebhookProvider;
pub use xpub_converter::{ScriptType, XpubConverter};

// Test modules
#[cfg(test)]
mod tests;
