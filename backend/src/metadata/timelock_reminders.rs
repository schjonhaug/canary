//! Timelock reminder state: per-wallet settings, the reminders already sent
//! (one row per coin, spending path and stage) and their delivery log.

use crate::metadata::pool::MetadataDb;
use crate::metadata::types::NotificationLogParams;
use anyhow::{Context, Result};
use bdk_wallet::rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::collections::HashSet;

/// Lead times, in days, used when a wallet has no saved settings.
pub const DEFAULT_TIMELOCK_REMINDER_LEAD_DAYS: [u16; 2] = [30, 7];

/// Longest lead time a wallet may ask for.
pub const MAX_TIMELOCK_REMINDER_LEAD_DAYS: u16 = 365;

/// Most lead times a wallet may keep at once.
pub const MAX_TIMELOCK_REMINDER_LEAD_TIMES: usize = 5;

/// A wallet's timelock reminder settings.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TimelockReminderSettings {
    /// Whether reminders are sent for this wallet at all.
    pub enabled: bool,
    /// Days before an opening to remind, largest first. The opening itself is
    /// always announced while reminders are enabled.
    pub lead_days: Vec<u16>,
}

impl Default for TimelockReminderSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            lead_days: DEFAULT_TIMELOCK_REMINDER_LEAD_DAYS.to_vec(),
        }
    }
}

impl TimelockReminderSettings {
    /// Settings with lead times deduplicated and sorted from largest to
    /// smallest, or `None` when a lead time is outside 1 to
    /// [`MAX_TIMELOCK_REMINDER_LEAD_DAYS`] days or there are more than
    /// [`MAX_TIMELOCK_REMINDER_LEAD_TIMES`].
    pub fn normalized(enabled: bool, lead_days: &[u16]) -> Option<Self> {
        let mut lead_days = lead_days.to_vec();
        if lead_days
            .iter()
            .any(|days| *days == 0 || *days > MAX_TIMELOCK_REMINDER_LEAD_DAYS)
        {
            return None;
        }
        lead_days.sort_unstable_by(|a, b| b.cmp(a));
        lead_days.dedup();
        if lead_days.len() > MAX_TIMELOCK_REMINDER_LEAD_TIMES {
            return None;
        }
        Some(Self { enabled, lead_days })
    }
}

/// Coin status of one timelocked spending path after the latest sync.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TimelockPathStatus {
    pub path_id: String,
    /// Coins this path can already spend.
    pub coins_open: usize,
    /// Coins still waiting for this path to open.
    pub coins_waiting: usize,
    /// Unconfirmed coins, whose relative timelock has not started.
    pub coins_unconfirmed: usize,
    /// First block that can spend the waiting coin closest to its opening,
    /// when the timelock it waits for counts blocks.
    pub next_opening_height: Option<u32>,
    /// The time the chain's median time past has to reach for that coin, when
    /// the timelock it waits for is time-based.
    pub next_opening_unix: Option<u64>,
}

/// One reminder for one coin and spending path. `stage_days` is the lead time
/// in days, or 0 for the opening itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TimelockReminderKey {
    pub outpoint: String,
    pub path_id: String,
    pub stage_days: u16,
}

impl MetadataDb {
    /// The wallet's reminder settings, or the defaults when none are saved.
    pub async fn get_timelock_reminder_settings(
        &self,
        wallet_checksum: &str,
    ) -> Result<TimelockReminderSettings> {
        let wallet_checksum = wallet_checksum.to_string();
        self.with_conn(move |conn| {
            let row: Option<(bool, String)> = conn
                .query_row(
                    "SELECT enabled, lead_days FROM wallet_timelock_reminder_settings
                     WHERE wallet_checksum = ?1",
                    params![wallet_checksum],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((enabled, lead_days)) = row else {
                return Ok(TimelockReminderSettings::default());
            };
            let lead_days: Vec<u16> = serde_json::from_str(&lead_days)
                .context("Stored timelock reminder lead days are not a JSON list")?;
            Ok(TimelockReminderSettings { enabled, lead_days })
        })
        .await
    }

    /// Saves the wallet's reminder settings. Callers pass settings built with
    /// [`TimelockReminderSettings::normalized`].
    pub async fn set_timelock_reminder_settings(
        &self,
        wallet_checksum: &str,
        settings: &TimelockReminderSettings,
    ) -> Result<()> {
        let wallet_checksum = wallet_checksum.to_string();
        let enabled = settings.enabled;
        let lead_days = serde_json::to_string(&settings.lead_days)?;
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO wallet_timelock_reminder_settings (wallet_checksum, enabled, lead_days)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (wallet_checksum) DO UPDATE SET
                     enabled = excluded.enabled,
                     lead_days = excluded.lead_days,
                     updated_at = CURRENT_TIMESTAMP",
                params![wallet_checksum, enabled, lead_days],
            )?;
            Ok(())
        })
        .await
    }

    /// Stores the wallet's per-path coin status, writing only when it differs
    /// from the stored one. Returns whether it wrote.
    pub async fn set_timelock_path_status(
        &self,
        wallet_checksum: &str,
        paths: &[TimelockPathStatus],
    ) -> Result<bool> {
        let wallet_checksum = wallet_checksum.to_string();
        let paths = serde_json::to_string(paths)?;
        self.with_conn(move |conn| {
            let stored: Option<String> = conn
                .query_row(
                    "SELECT paths FROM wallet_timelock_path_status WHERE wallet_checksum = ?1",
                    params![wallet_checksum],
                    |row| row.get(0),
                )
                .optional()?;
            if stored.as_deref() == Some(paths.as_str()) {
                return Ok(false);
            }
            conn.execute(
                "INSERT INTO wallet_timelock_path_status (wallet_checksum, paths)
                 VALUES (?1, ?2)
                 ON CONFLICT (wallet_checksum) DO UPDATE SET
                     paths = excluded.paths,
                     updated_at = CURRENT_TIMESTAMP",
                params![wallet_checksum, paths],
            )?;
            Ok(true)
        })
        .await
    }

    /// The wallet's per-path coin status from its latest sync, or `None`
    /// before the first sync that found timelocked paths.
    pub async fn get_timelock_path_status(
        &self,
        wallet_checksum: &str,
    ) -> Result<Option<Vec<TimelockPathStatus>>> {
        let wallet_checksum = wallet_checksum.to_string();
        self.with_conn(move |conn| {
            let stored: Option<String> = conn
                .query_row(
                    "SELECT paths FROM wallet_timelock_path_status WHERE wallet_checksum = ?1",
                    params![wallet_checksum],
                    |row| row.get(0),
                )
                .optional()?;
            stored
                .map(|paths| {
                    serde_json::from_str(&paths)
                        .context("Stored timelock path status is not valid JSON")
                })
                .transpose()
        })
        .await
    }

    /// The reminders already recorded as sent for the wallet. Read-only, so a
    /// sync with nothing new to record takes no write lock.
    pub async fn sent_timelock_reminders(
        &self,
        wallet_checksum: &str,
    ) -> Result<HashSet<TimelockReminderKey>> {
        let wallet_checksum = wallet_checksum.to_string();
        self.with_conn(move |conn| {
            let mut select = conn.prepare(
                "SELECT outpoint, path_id, stage_days FROM timelock_reminders_sent
                 WHERE wallet_checksum = ?1",
            )?;
            let keys = select
                .query_map(params![wallet_checksum], |row| {
                    Ok(TimelockReminderKey {
                        outpoint: row.get(0)?,
                        path_id: row.get(1)?,
                        stage_days: row.get(2)?,
                    })
                })?
                .collect::<Result<_, _>>()?;
            Ok(keys)
        })
        .await
    }

    /// Records `reminders` as sent and returns the ones that were not recorded
    /// before, in one transaction. Only the returned reminders may be
    /// delivered, so a reminder is sent at most once even if two syncs race or
    /// the process restarts.
    pub async fn claim_timelock_reminders(
        &self,
        wallet_checksum: &str,
        reminders: Vec<TimelockReminderKey>,
    ) -> Result<Vec<TimelockReminderKey>> {
        if reminders.is_empty() {
            return Ok(Vec::new());
        }
        let wallet_checksum = wallet_checksum.to_string();
        self.with_conn(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut claimed = Vec::new();
            {
                let mut insert = tx.prepare(
                    "INSERT OR IGNORE INTO timelock_reminders_sent
                         (wallet_checksum, outpoint, path_id, stage_days)
                     VALUES (?1, ?2, ?3, ?4)",
                )?;
                for reminder in reminders {
                    let inserted = insert.execute(params![
                        wallet_checksum,
                        reminder.outpoint,
                        reminder.path_id,
                        reminder.stage_days
                    ])?;
                    if inserted == 1 {
                        claimed.push(reminder);
                    }
                }
            }
            tx.commit()?;
            Ok(claimed)
        })
        .await
    }

    /// Forgets sent reminders for coins that are no longer in `live_outpoints`,
    /// so the table only tracks unspent coins. Returns how many rows went.
    pub async fn prune_timelock_reminders(
        &self,
        wallet_checksum: &str,
        live_outpoints: Vec<String>,
    ) -> Result<usize> {
        let wallet_checksum = wallet_checksum.to_string();
        self.with_conn(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let stored: Vec<String> = {
                let mut select = tx.prepare(
                    "SELECT DISTINCT outpoint FROM timelock_reminders_sent WHERE wallet_checksum = ?1",
                )?;
                select
                    .query_map(params![wallet_checksum], |row| row.get(0))?
                    .collect::<Result<_, _>>()?
            };
            let live: HashSet<String> = live_outpoints.into_iter().collect();
            let mut removed = 0;
            for outpoint in stored.iter().filter(|outpoint| !live.contains(*outpoint)) {
                removed += tx.execute(
                    "DELETE FROM timelock_reminders_sent WHERE wallet_checksum = ?1 AND outpoint = ?2",
                    params![wallet_checksum, outpoint],
                )?;
            }
            tx.commit()?;
            Ok(removed)
        })
        .await
    }

    /// Writes one delivery attempt of a timelock reminder to the audit log.
    pub async fn insert_notification_log_for_timelock_reminder(
        &self,
        reminder_id: &str,
        wallet_checksum: &str,
        params: &NotificationLogParams<'_>,
    ) -> Result<String> {
        let reminder_id = reminder_id.to_string();
        let wallet_checksum = wallet_checksum.to_string();
        let notification_method_id = params.notification_method_id.to_string();
        let provider_name = params.provider_name.to_string();
        let provider_message_id = params
            .provider_message_id
            .map(std::string::ToString::to_string);
        let status = params.status;
        let error_message = params.error_message.map(std::string::ToString::to_string);
        let message_content = params.message_content.to_string();

        self.with_conn(move |conn| {
            let log_id = uuid::Uuid::new_v4().to_string();
            let (contact_name, notification_target, provider_type) = conn
                .query_row(
                    "SELECT c.name, cnm.notification_target, cnm.provider_type
                     FROM contact_notification_methods cnm
                     JOIN contacts c ON cnm.contact_id = c.id
                     WHERE cnm.id = ?1",
                    params![&notification_method_id],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()?
                .unwrap_or_else(|| {
                    (
                        "Unknown Contact".to_string(),
                        "Unknown Target".to_string(),
                        "unknown".to_string(),
                    )
                });
            let notification_target = crate::webhook_provider::redact_notification_target(
                &provider_type,
                &notification_target,
            );
            conn.execute(
                "INSERT INTO timelock_reminder_notification_logs
                     (id, reminder_id, wallet_checksum, notification_method_id, provider_name,
                      provider_message_id, status, error_message, message_content,
                      contact_name_snapshot, notification_target_snapshot, provider_type_snapshot)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    log_id,
                    reminder_id,
                    wallet_checksum,
                    notification_method_id,
                    provider_name,
                    provider_message_id,
                    status,
                    error_message,
                    message_content,
                    contact_name,
                    notification_target,
                    provider_type,
                ],
            )?;
            Ok(log_id)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppConfig, NetworkConfig, OperatingMode};

    async fn test_db(directory: &tempfile::TempDir) -> MetadataDb {
        let config = AppConfig::new_for_test(
            NetworkConfig::Regtest,
            None,
            "127.0.0.1:3000".to_string(),
            directory.path().to_string_lossy().to_string(),
            OperatingMode::SelfHosted,
            None,
            None,
        );
        MetadataDb::new(
            directory.path().join("metadata.sqlite").to_str().unwrap(),
            &config,
        )
        .await
        .unwrap()
    }

    fn reminder(outpoint: &str, stage_days: u16) -> TimelockReminderKey {
        TimelockReminderKey {
            outpoint: outpoint.to_string(),
            path_id: "path-1".to_string(),
            stage_days,
        }
    }

    #[test]
    fn settings_are_normalized_and_bounded() {
        assert_eq!(
            TimelockReminderSettings::normalized(true, &[7, 30, 7]),
            Some(TimelockReminderSettings {
                enabled: true,
                lead_days: vec![30, 7],
            })
        );
        assert_eq!(TimelockReminderSettings::normalized(true, &[0]), None);
        assert_eq!(TimelockReminderSettings::normalized(true, &[366]), None);
        assert_eq!(
            TimelockReminderSettings::normalized(true, &[1, 2, 3, 4, 5, 6]),
            None
        );
        assert_eq!(
            TimelockReminderSettings::normalized(false, &[]),
            Some(TimelockReminderSettings {
                enabled: false,
                lead_days: vec![],
            })
        );
    }

    #[tokio::test]
    async fn settings_default_until_saved() {
        let directory = tempfile::tempdir().unwrap();
        let db = test_db(&directory).await;
        let wallet = db
            .insert_wallet("Vault", "descriptor-vault", "foss-user")
            .await
            .unwrap();

        assert_eq!(
            db.get_timelock_reminder_settings(&wallet).await.unwrap(),
            TimelockReminderSettings::default()
        );

        let custom = TimelockReminderSettings::normalized(true, &[60, 14]).unwrap();
        db.set_timelock_reminder_settings(&wallet, &custom)
            .await
            .unwrap();
        assert_eq!(
            db.get_timelock_reminder_settings(&wallet).await.unwrap(),
            custom
        );
    }

    #[tokio::test]
    async fn each_reminder_is_claimed_once_and_pruned_with_its_coin() {
        let directory = tempfile::tempdir().unwrap();
        let db = test_db(&directory).await;
        let wallet = db
            .insert_wallet("Vault", "descriptor-vault", "foss-user")
            .await
            .unwrap();

        let first = db
            .claim_timelock_reminders(&wallet, vec![reminder("a:0", 30), reminder("b:1", 30)])
            .await
            .unwrap();
        assert_eq!(first.len(), 2);

        let again = db
            .claim_timelock_reminders(&wallet, vec![reminder("a:0", 30), reminder("a:0", 7)])
            .await
            .unwrap();
        assert_eq!(again, vec![reminder("a:0", 7)]);
        let sent = db.sent_timelock_reminders(&wallet).await.unwrap();
        assert_eq!(
            sent,
            HashSet::from([reminder("a:0", 30), reminder("a:0", 7), reminder("b:1", 30)])
        );

        let removed = db
            .prune_timelock_reminders(&wallet, vec!["a:0".to_string()])
            .await
            .unwrap();
        assert_eq!(removed, 1);
        let reclaimed = db
            .claim_timelock_reminders(&wallet, vec![reminder("b:1", 30)])
            .await
            .unwrap();
        assert_eq!(reclaimed.len(), 1);
    }

    #[tokio::test]
    async fn path_status_is_written_only_when_it_changes() {
        let directory = tempfile::tempdir().unwrap();
        let db = test_db(&directory).await;
        let wallet = db
            .insert_wallet("Vault", "descriptor-vault", "foss-user")
            .await
            .unwrap();
        assert_eq!(db.get_timelock_path_status(&wallet).await.unwrap(), None);

        let mut status = vec![TimelockPathStatus {
            path_id: "0123456789abcdef".to_string(),
            coins_open: 0,
            coins_waiting: 2,
            coins_unconfirmed: 1,
            next_opening_height: Some(912_345),
            next_opening_unix: None,
        }];
        assert!(db.set_timelock_path_status(&wallet, &status).await.unwrap());
        assert!(!db.set_timelock_path_status(&wallet, &status).await.unwrap());

        status[0].coins_open = 1;
        assert!(db.set_timelock_path_status(&wallet, &status).await.unwrap());
        assert_eq!(
            db.get_timelock_path_status(&wallet).await.unwrap(),
            Some(status)
        );
    }

    #[tokio::test]
    async fn contacts_get_timelock_reminders_by_default() {
        let directory = tempfile::tempdir().unwrap();
        let db = test_db(&directory).await;
        let wallet = db
            .insert_wallet("Vault", "descriptor-vault", "foss-user")
            .await
            .unwrap();
        let contact_id = db
            .insert_contact_with_notification_methods(&wallet, "Owner", vec![])
            .await
            .unwrap();
        let contact = db
            .get_single_contact_with_methods(&contact_id, &wallet)
            .await
            .unwrap()
            .unwrap();
        assert!(contact.notify_timelock_reminders);
    }
}
