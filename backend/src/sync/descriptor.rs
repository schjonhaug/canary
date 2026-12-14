//! Descriptor-wallet sync: the Electrum sync and reconnection flow around BDK's
//! sync, followed by the balance, transaction and balance-alert updates.

use super::{DescriptorWalletSyncResult, WalletSyncService};
use crate::electrum::{ElectrumClient, ElectrumClientManager};
use crate::utils::amount::sats_to_i64;
use anyhow::{Result, anyhow};
use bdk_wallet::{PersistedWallet, rusqlite::Connection};
use std::time::{Duration, Instant};
use tokio::time::sleep;
use tracing::{debug, error, info, warn};

/// Time spent in, and attempts made at, the Electrum part of one descriptor sync.
#[derive(Debug, Default)]
struct ElectrumSyncStats {
    duration: Duration,
    attempts: u32,
}

impl WalletSyncService {
    /// Sync a single wallet using transaction-based approach
    pub(crate) async fn sync_wallet_by_checksum(
        &self,
        wallet: &mut PersistedWallet<Connection>,
        wallet_checksum: &str,
        electrum_manager: Option<&ElectrumClientManager>,
    ) -> Result<DescriptorWalletSyncResult> {
        let sync_start = Instant::now();
        debug!("[{}] Starting descriptor-based sync", wallet_checksum);

        // Perform the actual sync with Electrum. When no client manager is configured,
        // preserve the local transaction reconciliation that follows.
        let (sync_result, electrum) = if let Some(manager) = electrum_manager {
            let stats = self
                .sync_with_electrum(wallet, wallet_checksum, manager)
                .await?;
            (DescriptorWalletSyncResult::Completed, stats)
        } else {
            debug!(
                "[{}] Electrum sync skipped because no client manager is configured; reconciling local wallet state",
                wallet_checksum
            );
            (
                DescriptorWalletSyncResult::SkippedNoClient,
                ElectrumSyncStats::default(),
            )
        };

        // Update last_synced_at timestamp
        let last_synced_start = Instant::now();
        let _ = self
            .metadata_db
            .update_wallet_last_synced(wallet_checksum)
            .await;
        debug!(
            "[{}] Metadata last_synced_at update took {:.2?}",
            wallet_checksum,
            last_synced_start.elapsed()
        );

        // Update wallet balance before transaction processing so notification
        // handlers reload the current balance when formatting messages.
        let balance_update_start = Instant::now();
        let current_balance = wallet.balance().total();
        self.metadata_db
            .update_wallet_balance_by_checksum(
                wallet_checksum,
                sats_to_i64(current_balance.to_sat()),
            )
            .await?;
        debug!(
            "[{}] Wallet balance metadata update took {:.2?}",
            wallet_checksum,
            balance_update_start.elapsed()
        );

        // Process all transactions and detect changes
        let tx_process_start = Instant::now();
        // Get the current client for transaction processing (may be None if disconnected)
        let electrum_client = match electrum_manager {
            Some(manager) => manager.get_client().await,
            None => None,
        };
        let summary = self
            .process_wallet_transactions(wallet, wallet_checksum, electrum_client.as_ref())
            .await?;
        debug!(
            "[{}] Transaction processing took {:.2?}",
            wallet_checksum,
            tx_process_start.elapsed()
        );

        // Check balance alerts on every sync (for both BTC and fiat alerts)
        let balance_alert_start = Instant::now();
        if let Err(e) = self
            .check_balance_alerts(wallet_checksum, sats_to_i64(current_balance.to_sat()))
            .await
            .map(|_| ())
        {
            warn!("[{}] Balance alert checking failed: {}", wallet_checksum, e);
        }
        debug!(
            "[{}] Balance alert checking took {:.2?}",
            wallet_checksum,
            balance_alert_start.elapsed()
        );

        let sync_duration = sync_start.elapsed();
        let has_changes = summary.has_changes();
        if has_changes {
            info!(
                "[{}] Descriptor-based sync complete in {:.2}s (electrum {:.2}s across {} attempt(s)); changes={}, new_transactions={}, confirmations={}, conflicts_marked={}",
                wallet_checksum,
                sync_duration.as_secs_f64(),
                electrum.duration.as_secs_f64(),
                electrum.attempts,
                has_changes,
                summary.new_transactions,
                summary.confirmation_updates,
                summary.conflicts_marked
            );
        } else {
            debug!(
                "[{}] Descriptor-based sync complete in {:.2}s (electrum {:.2}s across {} attempt(s)); changes=false",
                wallet_checksum,
                sync_duration.as_secs_f64(),
                electrum.duration.as_secs_f64(),
                electrum.attempts,
            );
        }

        Ok(sync_result)
    }

    /// Runs BDK's Electrum sync for `wallet`, reconnecting if the client is
    /// unavailable or the connection fails.
    async fn sync_with_electrum(
        &self,
        wallet: &mut PersistedWallet<Connection>,
        wallet_checksum: &str,
        manager: &ElectrumClientManager,
    ) -> Result<ElectrumSyncStats> {
        let client = match Self::client_or_reconnect(manager, wallet_checksum).await {
            Ok(client) => client,
            Err(error) => {
                error!(
                    "[{}] Failed to sync with Electrum: {}",
                    wallet_checksum, error
                );
                return Err(error);
            }
        };

        let attempt_start = Instant::now();
        let result = client.sync_wallet(wallet).await;
        let attempt_elapsed = attempt_start.elapsed();
        let stats = ElectrumSyncStats {
            duration: attempt_elapsed,
            attempts: 1,
        };

        match result {
            Ok(()) => {
                debug!(
                    "[{}] Electrum sync attempt 1 succeeded in {:.2?}",
                    wallet_checksum, attempt_elapsed
                );
                Ok(stats)
            }
            Err(e) => {
                let error_message = e.to_string();
                let error_type = e.kind();

                warn!(
                    "[{}] Electrum sync attempt 1 failed in {:.2?} ({}): {}",
                    wallet_checksum, attempt_elapsed, error_type, error_message
                );

                if error_type.requires_reconnect() {
                    warn!(
                        "[{}] {} error detected, triggering reconnection",
                        wallet_checksum, error_type
                    );
                    manager.mark_disconnected(&error_message).await;
                    Self::reconnect_after_sync_error(manager, wallet_checksum).await;
                }

                error!(
                    "[{}] Failed to sync with Electrum: {}",
                    wallet_checksum, error_message
                );
                Err(e.into())
            }
        }
    }

    /// Returns the manager's current client, reconnecting first when there is
    /// none. The error says why this attempt has no client.
    async fn client_or_reconnect(
        manager: &ElectrumClientManager,
        wallet_checksum: &str,
    ) -> Result<ElectrumClient> {
        if let Some(c) = manager.get_client().await {
            return Ok(c);
        }

        warn!(
            "[{}] No Electrum client available, triggering reconnection",
            wallet_checksum
        );
        match manager.reconnect().await {
            Ok(true) => {
                info!("[{}] Reconnection successful", wallet_checksum);
                if let Some(c) = manager.get_client().await {
                    Ok(c)
                } else {
                    error!(
                        "[{}] Client still unavailable after reconnection",
                        wallet_checksum
                    );
                    Err(anyhow!("Electrum client unavailable after reconnection"))
                }
            }
            Ok(false) => {
                debug!(
                    "[{}] Reconnection in progress by another task, waiting...",
                    wallet_checksum
                );
                sleep(Duration::from_secs(2)).await;
                Err(anyhow!(
                    "Electrum client unavailable while reconnection is in progress"
                ))
            }
            Err(e) => {
                error!("[{}] Reconnection failed: {}", wallet_checksum, e);
                Err(anyhow!("Electrum reconnection failed: {e}"))
            }
        }
    }

    /// Reconnects after a sync error that left the connection unusable, so the
    /// next sync gets a fresh client.
    async fn reconnect_after_sync_error(manager: &ElectrumClientManager, wallet_checksum: &str) {
        match manager.reconnect().await {
            Ok(true) => {
                info!("[{}] Reconnection successful", wallet_checksum);
            }
            Ok(false) => {
                debug!(
                    "[{}] Reconnection already in progress by another task",
                    wallet_checksum
                );
            }
            Err(reconnect_err) => {
                error!(
                    "[{}] Reconnection failed: {}",
                    wallet_checksum, reconnect_err
                );
            }
        }
    }
}
