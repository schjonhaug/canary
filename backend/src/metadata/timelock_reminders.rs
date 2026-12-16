//! Timelock reminder state: per-wallet settings, the reminder outbox (one
//! row per coin, spending path, stage and recipient, pending until a provider
//! reports the delivery) and the delivery log.

use crate::metadata::pool::MetadataDb;
use crate::metadata::types::NotificationLogParams;
use anyhow::{Context, Result};
use bdk_wallet::rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::collections::HashSet;

/// Delay before a reminder that was not delivered is tried again.
const REMINDER_RETRY_BASE_SECS: u64 = 600;

/// Longest delay between two tries of the same reminder.
const REMINDER_RETRY_MAX_SECS: u64 = 86_400;

/// Seconds to wait after try number `attempts` before the next one: 10
/// minutes, doubling with every try, up to a day.
fn retry_delay_secs(attempts: u32) -> u64 {
    let doublings = attempts.saturating_sub(1).min(16);
    (REMINDER_RETRY_BASE_SECS << doublings).min(REMINDER_RETRY_MAX_SECS)
}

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

/// Where the reminder for one coin, path and stage stands for one recipient,
/// a contact's notification method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelockReminderDelivery {
    pub key: TimelockReminderKey,
    pub notification_method_id: String,
    /// Unix time from which an undelivered reminder may be tried again.
    pub retry_after: u64,
    /// Whether a provider reported the delivery.
    pub delivered: bool,
}

impl TimelockReminderDelivery {
    /// Whether the reminder is still owed and may be tried at `now_unix`.
    pub fn is_due(&self, now_unix: u64) -> bool {
        !self.delivered && self.retry_after <= now_unix
    }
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

    /// Every recorded reminder delivery of the wallet, pending or done.
    /// Read-only, so a sync with nothing new to record takes no write lock.
    pub async fn timelock_reminder_deliveries(
        &self,
        wallet_checksum: &str,
    ) -> Result<Vec<TimelockReminderDelivery>> {
        let wallet_checksum = wallet_checksum.to_string();
        self.with_conn(move |conn| {
            let mut select = conn.prepare(
                "SELECT outpoint, path_id, stage_days, notification_method_id, retry_after,
                        delivered_at IS NOT NULL
                 FROM timelock_reminder_deliveries
                 WHERE wallet_checksum = ?1",
            )?;
            let deliveries = select
                .query_map(params![wallet_checksum], |row| {
                    Ok(TimelockReminderDelivery {
                        key: TimelockReminderKey {
                            outpoint: row.get(0)?,
                            path_id: row.get(1)?,
                            stage_days: row.get(2)?,
                        },
                        notification_method_id: row.get(3)?,
                        retry_after: row.get(4)?,
                        delivered: row.get(5)?,
                    })
                })?
                .collect::<Result<_, _>>()?;
            Ok(deliveries)
        })
        .await
    }

    /// Records that reminder `reminder_id` is about to be published for
    /// `notification_method_ids`, and returns how many of them it was
    /// recorded for. Only those are sent the reminder.
    ///
    /// `stages` holds, for each coin and path the reminder covers, the keys
    /// of every stage reached so far with the announced one last. A
    /// recipient is recorded only when each announced stage is new to it or
    /// still undelivered with its retry time reached at `now_unix`, so two
    /// syncs that race cannot both send. Rows stay pending, with the next
    /// retry time, until [`Self::mark_timelock_reminder_delivered`].
    pub async fn claim_timelock_reminder(
        &self,
        wallet_checksum: &str,
        reminder_id: &str,
        notification_method_ids: Vec<String>,
        stages: Vec<Vec<TimelockReminderKey>>,
        now_unix: u64,
    ) -> Result<usize> {
        let wallet_checksum = wallet_checksum.to_string();
        let reminder_id = reminder_id.to_string();
        self.with_conn(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut claimed = 0;
            {
                let mut select = tx.prepare(
                    "SELECT attempts, retry_after, delivered_at IS NOT NULL
                     FROM timelock_reminder_deliveries
                     WHERE wallet_checksum = ?1 AND outpoint = ?2 AND path_id = ?3
                       AND stage_days = ?4 AND notification_method_id = ?5",
                )?;
                let mut upsert = tx.prepare(
                    "INSERT INTO timelock_reminder_deliveries
                         (wallet_checksum, outpoint, path_id, stage_days,
                          notification_method_id, reminder_id, attempts, retry_after)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT (wallet_checksum, outpoint, path_id, stage_days,
                                  notification_method_id)
                     DO UPDATE SET
                         reminder_id = excluded.reminder_id,
                         attempts = excluded.attempts,
                         retry_after = excluded.retry_after
                     WHERE delivered_at IS NULL",
                )?;
                for method_id in &notification_method_ids {
                    // Each stage with its try number, unless a stage the
                    // reminder announces is delivered or waiting for its retry.
                    let mut tries: Vec<(&[TimelockReminderKey], u32)> = Vec::new();
                    let mut owed = true;
                    for keys in &stages {
                        let Some(announced) = keys.last() else {
                            continue;
                        };
                        let stored: Option<(u32, u64, bool)> = select
                            .query_row(
                                params![
                                    wallet_checksum,
                                    announced.outpoint,
                                    announced.path_id,
                                    announced.stage_days,
                                    method_id
                                ],
                                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                            )
                            .optional()?;
                        match stored {
                            None => tries.push((keys, 1)),
                            Some((attempts, retry_after, false)) if retry_after <= now_unix => {
                                tries.push((keys, attempts.saturating_add(1)));
                            }
                            Some(_) => {
                                owed = false;
                                break;
                            }
                        }
                    }
                    if !owed || tries.is_empty() {
                        continue;
                    }
                    for (keys, attempt) in tries {
                        let retry_after = now_unix.saturating_add(retry_delay_secs(attempt));
                        for key in keys {
                            upsert.execute(params![
                                wallet_checksum,
                                key.outpoint,
                                key.path_id,
                                key.stage_days,
                                method_id,
                                reminder_id,
                                attempt,
                                retry_after
                            ])?;
                        }
                    }
                    claimed += 1;
                }
            }
            tx.commit()?;
            Ok(claimed)
        })
        .await
    }

    /// The notification methods reminder `reminder_id` is still owed to.
    pub async fn pending_timelock_reminder_methods(
        &self,
        reminder_id: &str,
    ) -> Result<HashSet<String>> {
        let reminder_id = reminder_id.to_string();
        self.with_conn(move |conn| {
            let mut select = conn.prepare(
                "SELECT DISTINCT notification_method_id FROM timelock_reminder_deliveries
                 WHERE reminder_id = ?1 AND delivered_at IS NULL",
            )?;
            let methods = select
                .query_map(params![reminder_id], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            Ok(methods)
        })
        .await
    }

    /// Records that a provider delivered reminder `reminder_id` to a
    /// notification method, so it is not sent to that method again. Returns
    /// how many stages this completed: none when the reminder was published
    /// again in the meantime, in which case the newer one is delivered too.
    pub async fn mark_timelock_reminder_delivered(
        &self,
        reminder_id: &str,
        notification_method_id: &str,
    ) -> Result<usize> {
        let reminder_id = reminder_id.to_string();
        let notification_method_id = notification_method_id.to_string();
        self.with_conn(move |conn| {
            let completed = conn.execute(
                "UPDATE timelock_reminder_deliveries SET delivered_at = CURRENT_TIMESTAMP
                 WHERE reminder_id = ?1 AND notification_method_id = ?2
                   AND delivered_at IS NULL",
                params![reminder_id, notification_method_id],
            )?;
            Ok(completed)
        })
        .await
    }

    /// Forgets reminder deliveries for coins that are no longer in
    /// `live_outpoints`, so the table only tracks unspent coins. Returns how
    /// many rows went.
    pub async fn prune_timelock_reminder_deliveries(
        &self,
        wallet_checksum: &str,
        live_outpoints: Vec<String>,
    ) -> Result<usize> {
        let wallet_checksum = wallet_checksum.to_string();
        self.with_conn(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let stored: Vec<String> = {
                let mut select = tx.prepare(
                    "SELECT DISTINCT outpoint FROM timelock_reminder_deliveries
                     WHERE wallet_checksum = ?1",
                )?;
                select
                    .query_map(params![wallet_checksum], |row| row.get(0))?
                    .collect::<Result<_, _>>()?
            };
            let live: HashSet<String> = live_outpoints.into_iter().collect();
            let mut removed = 0;
            for outpoint in stored.iter().filter(|outpoint| !live.contains(*outpoint)) {
                removed += tx.execute(
                    "DELETE FROM timelock_reminder_deliveries
                     WHERE wallet_checksum = ?1 AND outpoint = ?2",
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
    use crate::metadata::ProviderType;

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

    /// A wallet with one contact that has two notification methods.
    async fn wallet_with_two_methods(db: &MetadataDb) -> (String, Vec<String>) {
        let wallet = db
            .insert_wallet("Vault", "descriptor-vault", "foss-user")
            .await
            .unwrap();
        let contact_id = db
            .insert_contact_with_notification_methods(
                &wallet,
                "Owner",
                vec![
                    (
                        ProviderType::Webhook,
                        "https://hooks.example.invalid/first".to_string(),
                    ),
                    (
                        ProviderType::Webhook,
                        "https://hooks.example.invalid/second".to_string(),
                    ),
                ],
            )
            .await
            .unwrap();
        let contact = db
            .get_single_contact_with_methods(&contact_id, &wallet)
            .await
            .unwrap()
            .unwrap();
        let methods = contact
            .notification_methods
            .into_iter()
            .filter_map(|method| method.id)
            .collect();
        (wallet, methods)
    }

    #[test]
    fn retries_wait_longer_each_time_up_to_a_day() {
        assert_eq!(retry_delay_secs(1), 600);
        assert_eq!(retry_delay_secs(2), 1_200);
        assert_eq!(retry_delay_secs(3), 2_400);
        assert_eq!(retry_delay_secs(8), 76_800);
        assert_eq!(retry_delay_secs(9), 86_400);
        assert_eq!(retry_delay_secs(u32::MAX), 86_400);
    }

    #[tokio::test]
    async fn a_claimed_reminder_stays_pending_until_it_is_delivered() {
        let directory = tempfile::tempdir().unwrap();
        let db = test_db(&directory).await;
        let (wallet, methods) = wallet_with_two_methods(&db).await;
        let now = 1_800_000_000;
        // Seven days before: the 30-day stage is recorded with it.
        let stages = vec![vec![reminder("a:0", 30), reminder("a:0", 7)]];

        let claimed = db
            .claim_timelock_reminder(&wallet, "first", methods.clone(), stages.clone(), now)
            .await
            .unwrap();
        assert_eq!(claimed, 2);
        assert_eq!(
            db.pending_timelock_reminder_methods("first").await.unwrap(),
            methods.iter().cloned().collect::<HashSet<_>>()
        );

        // Claimed a moment ago: a second sync must not send it again.
        let raced = db
            .claim_timelock_reminder(&wallet, "raced", methods.clone(), stages.clone(), now + 599)
            .await
            .unwrap();
        assert_eq!(raced, 0);

        // One recipient got it. Ten minutes on, only the other is tried again.
        let completed = db
            .mark_timelock_reminder_delivered("first", &methods[0])
            .await
            .unwrap();
        assert_eq!(completed, 2);
        let retried = db
            .claim_timelock_reminder(
                &wallet,
                "second",
                methods.clone(),
                stages.clone(),
                now + 600,
            )
            .await
            .unwrap();
        assert_eq!(retried, 1);
        assert_eq!(
            db.pending_timelock_reminder_methods("second")
                .await
                .unwrap(),
            HashSet::from([methods[1].clone()])
        );
        assert!(
            db.pending_timelock_reminder_methods("first")
                .await
                .unwrap()
                .is_empty()
        );

        // The second try waits twice as long as the first.
        let deliveries = db.timelock_reminder_deliveries(&wallet).await.unwrap();
        assert_eq!(deliveries.len(), 4);
        for delivery in &deliveries {
            if delivery.notification_method_id == methods[0] {
                assert!(delivery.delivered);
                assert!(!delivery.is_due(u64::MAX));
            } else {
                assert_eq!(delivery.retry_after, now + 600 + 1_200);
                assert!(!delivery.is_due(now + 1_799));
                assert!(delivery.is_due(now + 1_800));
            }
        }

        // A delivery reported for a reminder that was claimed again since
        // completes nothing.
        let stale = db
            .mark_timelock_reminder_delivered("first", &methods[1])
            .await
            .unwrap();
        assert_eq!(stale, 0);
    }

    #[tokio::test]
    async fn a_reminder_is_claimed_for_all_of_its_stages_or_not_at_all() {
        let directory = tempfile::tempdir().unwrap();
        let db = test_db(&directory).await;
        let (wallet, methods) = wallet_with_two_methods(&db).await;
        let recipient = vec![methods[0].clone()];
        let now = 1_800_000_000;

        db.claim_timelock_reminder(
            &wallet,
            "first",
            recipient.clone(),
            vec![vec![reminder("a:0", 30)]],
            now,
        )
        .await
        .unwrap();
        db.mark_timelock_reminder_delivered("first", &methods[0])
            .await
            .unwrap();

        // The reminder would announce a stage this recipient already got.
        let both = vec![vec![reminder("a:0", 30)], vec![reminder("b:1", 30)]];
        let claimed = db
            .claim_timelock_reminder(&wallet, "both", recipient.clone(), both, now)
            .await
            .unwrap();
        assert_eq!(claimed, 0);
        assert_eq!(
            db.timelock_reminder_deliveries(&wallet)
                .await
                .unwrap()
                .len(),
            1
        );

        // The next stage of the same coin is new. The delivered earlier
        // stage it carries along is left as it is.
        let next = vec![vec![reminder("a:0", 30), reminder("a:0", 7)]];
        let claimed = db
            .claim_timelock_reminder(&wallet, "next", recipient, next, now)
            .await
            .unwrap();
        assert_eq!(claimed, 1);
        let completed = db
            .mark_timelock_reminder_delivered("next", &methods[0])
            .await
            .unwrap();
        assert_eq!(completed, 1);
    }

    #[tokio::test]
    async fn deliveries_go_away_with_their_coin_and_their_notification_method() {
        let directory = tempfile::tempdir().unwrap();
        let db = test_db(&directory).await;
        let (wallet, methods) = wallet_with_two_methods(&db).await;
        let stages = vec![vec![reminder("a:0", 30)], vec![reminder("b:1", 30)]];
        db.claim_timelock_reminder(&wallet, "first", methods.clone(), stages, 1_800_000_000)
            .await
            .unwrap();
        assert_eq!(
            db.timelock_reminder_deliveries(&wallet)
                .await
                .unwrap()
                .len(),
            4
        );

        // Coin b:1 was spent.
        let removed = db
            .prune_timelock_reminder_deliveries(&wallet, vec!["a:0".to_string()])
            .await
            .unwrap();
        assert_eq!(removed, 2);

        // Removing a notification method removes what it was owed.
        let conn = db.pool.get().unwrap();
        conn.execute(
            "DELETE FROM contact_notification_methods WHERE id = ?1",
            params![methods[0]],
        )
        .unwrap();
        drop(conn);
        let left = db.timelock_reminder_deliveries(&wallet).await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].notification_method_id, methods[1]);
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
