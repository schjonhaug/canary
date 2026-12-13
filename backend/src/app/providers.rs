//! Registration of the notification providers.

use crate::config::AppConfig;
use crate::metadata::MetadataDb;
use crate::nostr_provider::{NostrProvider, ensure_nostr_sender_keys};
use crate::notifications::NotificationManager;
use crate::ntfy_provider::{NtfyAuth, NtfyProvider};
use crate::telegram_provider::TelegramProvider;
use crate::webhook_provider::WebhookProvider;
use std::sync::Arc;
use tracing::{error, info};

/// Builds a [`NotificationManager`] with every enabled and configured
/// provider: ntfy, webhooks, Telegram and Nostr.
///
/// Contacts stored by older versions may still hold SMS or email methods. No
/// provider is registered for those, so dispatch skips them.
pub async fn build_notification_manager(
    config: &AppConfig,
    metadata_db: &MetadataDb,
) -> NotificationManager {
    let mut manager = NotificationManager::new();
    register_providers(&mut manager, config, metadata_db).await;
    manager
}

async fn register_providers(
    manager: &mut NotificationManager,
    config: &AppConfig,
    metadata_db: &MetadataDb,
) {
    info!("Registering ntfy notification provider");
    manager.register_provider(Arc::new(NtfyProvider::with_trusted_auth(
        &config.ntfy_server_url(),
        NtfyAuth::None,
    )));

    info!("Registering webhook notification provider");
    manager.register_provider(Arc::new(WebhookProvider::new()));

    info!("Registering Telegram notification provider");
    manager.register_provider(Arc::new(TelegramProvider::new(metadata_db.clone(), config)));

    match ensure_nostr_sender_keys(metadata_db).await {
        Ok(nostr_keys) => {
            info!("Registering Nostr DM notification provider");
            if let Some(addr) = config.nostr_socks_proxy() {
                info!(".onion inbox relays via SOCKS {addr} (CANARY_NOSTR_SOCKS_PROXY)");
            }
            manager.register_provider(Arc::new(
                NostrProvider::with_metadata_db(nostr_keys, Some(metadata_db.clone()))
                    .with_onion_socks_proxy(config.nostr_socks_proxy()),
            ));
        }
        Err(e) => error!(
            "Failed to initialize Nostr notification provider; Nostr contacts will not receive \
             notifications until key initialization succeeds: {e}"
        ),
    }
}
