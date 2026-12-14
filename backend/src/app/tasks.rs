//! Long-running background tasks started by [`super::run`].

use crate::config::AppConfig;
use crate::electrum::ElectrumClientManager;
use crate::metadata::MetadataDb;
use crate::wallet::WalletManager;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{interval, timeout};
use tracing::{error, info, warn};

const BLOCK_HEIGHT_TIMEOUT: Duration = Duration::from_secs(5);
const SESSION_CLEANUP_INTERVAL: Duration = Duration::from_hours(1);

/// Starts wallet synchronization: a single queue that spreads syncs over the
/// configured interval.
pub fn spawn_wallet_sync(config: &AppConfig, wallet_manager: &Arc<WalletManager>) {
    let sync_interval = config.sync_interval();
    info!("Per-wallet sync target: {sync_interval}s");
    let wallet_manager = Arc::clone(wallet_manager);
    tokio::spawn(async move {
        if let Err(e) = wallet_manager
            .run_self_hosted_sync_queue(sync_interval)
            .await
        {
            error!("Sync queue stopped: {e}");
        }
    });
}

/// Keeps the stored chain tip up to date.
///
/// Runs on the same cadence as wallet sync. The first check happens
/// immediately and always stores the server's tip.
pub async fn spawn_block_header_sync(config: &AppConfig, wallet_manager: &Arc<WalletManager>) {
    let Some(electrum) = wallet_manager.get_electrum_manager() else {
        warn!("No Electrum client manager available; block headers will not be tracked");
        return;
    };
    let interval_secs = config.sync_interval();
    let metadata_db = wallet_manager.metadata_db.clone();
    let mut stored_height = metadata_db
        .get_current_block_header()
        .await
        .ok()
        .flatten()
        .map(|header| header.height);

    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(interval_secs));
        let mut force = true;
        loop {
            ticker.tick().await;
            if let Some(height) =
                refresh_block_header(&electrum, &metadata_db, stored_height, force).await
            {
                stored_height = Some(height);
                force = false;
            }
        }
    });
}

/// Fetches the chain tip and stores it when it is newer than `stored_height`
/// (or unconditionally when `force` is set). Returns the stored height.
async fn refresh_block_header(
    electrum: &ElectrumClientManager,
    metadata_db: &MetadataDb,
    stored_height: Option<u32>,
    force: bool,
) -> Option<u32> {
    let client = electrum.client_or_reconnect().await?;

    let height = match timeout(BLOCK_HEIGHT_TIMEOUT, client.get_current_block_height()).await {
        Ok(Ok(height)) => height,
        Ok(Err(e)) => {
            warn!("Electrum error checking block height: {e}");
            electrum.reconnect_after_transport_error(&e).await;
            return None;
        }
        Err(_) => {
            warn!("Timed out checking block height; reconnecting to Electrum");
            electrum
                .mark_disconnected("Block height check timed out")
                .await;
            let _ = electrum.reconnect().await;
            return None;
        }
    };

    if !force && stored_height.is_some_and(|stored| height <= stored) {
        return None;
    }

    match client.get_block_header(height).await {
        Ok(header) => {
            info!("New block header: height={}", header.height);
            if let Err(e) = metadata_db.upsert_current_block_header(&header).await {
                error!("Failed to store block header: {e}");
            }
            Some(header.height)
        }
        Err(e) => {
            warn!("Failed to get block header for height {height}: {e}");
            electrum.reconnect_after_transport_error(&e).await;
            None
        }
    }
}

/// Deletes expired login sessions every hour.
pub fn spawn_session_cleanup(wallet_manager: &Arc<WalletManager>) {
    let metadata_db = wallet_manager.metadata_db.clone();
    tokio::spawn(async move {
        let mut ticker = interval(SESSION_CLEANUP_INTERVAL);
        loop {
            ticker.tick().await;
            match metadata_db.cleanup_expired_sessions().await {
                Ok(0) => {}
                Ok(deleted) => info!("Cleaned up {deleted} expired sessions"),
                Err(e) => error!("Failed to clean up expired sessions: {e}"),
            }
        }
    });
}
