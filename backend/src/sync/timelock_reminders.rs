//! Timelock reminders: after each descriptor sync, records how many unspent
//! coins each timelocked spending path can spend or is waiting for, then finds
//! coins whose path reached a new reminder stage and publishes one reminder
//! per wallet covering all of them.
//!
//! Stages are the wallet's lead times in days plus the opening itself. Every
//! absolute timelock is watched; relative timelocks only from 30 days, so short
//! routine delays do not cause reminders. A path that needs two timelocks
//! opens, and is reminded about, when the later one passes.
//!
//! Reminders are tracked for each recipient, a contact's notification method.
//! Publishing a reminder records it as pending for its recipients; the
//! dispatcher marks it delivered when a provider reports the delivery. An
//! email is only queued by its provider, so that one is marked delivered
//! later, when Resend accepts the email. Until then a later sync publishes
//! the reminder again, with a growing delay between tries, so a failed send
//! is retried and a contact added later still gets the stage its wallet is
//! in. Delivery is at least once: a recipient normally gets each coin, path
//! and stage once, and may get it twice if a delivery is reported after its
//! retry time. Records go away when the coin is spent.
//!
//! Whether a path is open, and how far away its opening is, is measured on
//! the chain's own clock: block heights, and median time past for time-based
//! timelocks, read from Electrum block headers. The server's wall clock only
//! turns a block height into the estimated date shown in a reminder.

use super::{WalletSyncService, current_unix_timestamp_or};
use crate::electrum::ElectrumClient;
use crate::metadata::{
    TimelockPathStatus, TimelockReminderDelivery, TimelockReminderKey,
    TimelockReminderNotification, TimelockReminderStage, TransactionNotification,
};
use crate::notifications::timelock_reminder_recipients;
use crate::utils::amount::sats_to_i64;
use crate::wallet::median_time::{median_time_heights, median_time_past};
use crate::wallet::spending_paths::{
    AVERAGE_BLOCK_SECS, ChainTip, CoinPosition, MedianTimeMissing, Opening, PathOpening,
    RELATIVE_TIME_UNIT_SECS, SpendingPath, Timelock, path_opening, spending_paths,
};
use anyhow::{Context, Result};
use bdk_wallet::chain::ChainPosition;
use bdk_wallet::{KeychainKind, LocalOutput, PersistedWallet, rusqlite::Connection};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use tracing::{debug, info, warn};

const DAY_SECS: u64 = 86_400;

/// Shortest relative timelock that gets reminders. Shorter delays are usually
/// routine steps, such as a decaying multisig, and would only cause noise.
const MIN_WATCHED_RELATIVE_SECS: u64 = 30 * DAY_SECS;

/// Whether a timelock gets reminders: every absolute timelock, and relative
/// timelocks of 30 days or more (4,320 blocks).
pub(crate) fn is_watched(timelock: Timelock) -> bool {
    match timelock {
        Timelock::RelativeBlocks { blocks } => {
            u64::from(blocks) * AVERAGE_BLOCK_SECS >= MIN_WATCHED_RELATIVE_SECS
        }
        Timelock::RelativeTime { units } => {
            u64::from(units) * RELATIVE_TIME_UNIT_SECS >= MIN_WATCHED_RELATIVE_SECS
        }
        Timelock::AbsoluteHeight { .. } | Timelock::AbsoluteTime { .. } => true,
    }
}

/// Whether a spending path gets reminders: any of its timelocks is watched.
pub(crate) fn is_watched_path(path: &SpendingPath) -> bool {
    path.timelocks.iter().copied().any(is_watched)
}

/// The timelocked paths of a descriptor, or none when the descriptor has no
/// such path or its policy cannot be listed.
fn timelocked_paths(descriptor: &str) -> Vec<SpendingPath> {
    match spending_paths(descriptor) {
        Ok(paths) => paths
            .into_iter()
            .filter(SpendingPath::is_timelocked)
            .collect(),
        Err(error) => {
            debug!("Skipping timelock reminders: {error}");
            Vec::new()
        }
    }
}

/// One unspent coin with the timelocked paths of its descriptor.
#[derive(Debug, Clone)]
pub(crate) struct WatchedCoin<'a> {
    pub outpoint: String,
    pub amount_sats: i64,
    pub position: CoinPosition,
    pub paths: &'a [SpendingPath],
}

/// A coin and path that reached at least one reminder stage.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ReachedStage {
    /// Every stage reached so far, the most advanced last. All of them are
    /// recorded together for a recipient, so a skipped earlier stage never
    /// fires later.
    pub keys: Vec<TimelockReminderKey>,
    pub outpoint: String,
    pub amount_sats: i64,
    pub relative: bool,
    /// When the path opens for the coin; open when nothing remains.
    pub opening: PathOpening,
}

impl ReachedStage {
    /// The stage a reminder for this coin and path would announce.
    fn headline(&self) -> Option<&TimelockReminderKey> {
        self.keys.last()
    }
}

/// How many coins each path in `path_ids` can spend, is waiting for, or has
/// not started counting for, with the opening of the waiting coin that is
/// closest to it.
///
/// # Errors
///
/// Returns [`MedianTimeMissing`] when a time-based timelock is evaluated
/// without the median time past of `tip` or of a coin's baseline.
pub(crate) fn path_statuses(
    coins: &[WatchedCoin<'_>],
    path_ids: &[String],
    tip: ChainTip,
) -> Result<Vec<TimelockPathStatus>, MedianTimeMissing> {
    let mut statuses: Vec<TimelockPathStatus> = path_ids
        .iter()
        .map(|path_id| TimelockPathStatus {
            path_id: path_id.clone(),
            coins_open: 0,
            coins_waiting: 0,
            coins_unconfirmed: 0,
            next_opening_height: None,
            next_opening_unix: None,
        })
        .collect();
    // How far away each path's closest waiting opening is so far.
    let mut closest: HashMap<&str, u64> = HashMap::new();
    for coin in coins {
        for path in coin.paths.iter().filter(|path| path.is_timelocked()) {
            let Some(status) = statuses.iter_mut().find(|status| status.path_id == path.id) else {
                continue;
            };
            let Some(opening) = path_opening(path, coin.position, tip)? else {
                status.coins_unconfirmed += 1;
                continue;
            };
            if opening.is_open() {
                status.coins_open += 1;
                continue;
            }
            status.coins_waiting += 1;
            if closest
                .get(path.id.as_str())
                .is_some_and(|closest| *closest <= opening.remaining_secs)
            {
                continue;
            }
            closest.insert(&path.id, opening.remaining_secs);
            (status.next_opening_height, status.next_opening_unix) = match opening.opening {
                Opening::Height { height } => (Some(height), None),
                Opening::MedianTime { unix_time } => (None, Some(unix_time)),
            };
        }
    }
    Ok(statuses)
}

/// The reminder stages each coin and path has reached at `tip`.
///
/// `lead_days` are the wallet's lead times, largest first. A stage is reached
/// when the opening is at most that many days away on the chain's own clock;
/// stage 0 is the opening. Only watched paths count (see
/// [`is_watched_path`]). Unconfirmed coins have not started their relative
/// timelocks and are skipped.
///
/// # Errors
///
/// Returns [`MedianTimeMissing`] when a time-based timelock is evaluated
/// without the median time past of `tip` or of a coin's baseline.
pub(crate) fn reached_stages(
    coins: &[WatchedCoin<'_>],
    lead_days: &[u16],
    tip: ChainTip,
) -> Result<Vec<ReachedStage>, MedianTimeMissing> {
    let mut reached = Vec::new();
    for coin in coins {
        for path in coin.paths.iter().filter(|path| is_watched_path(path)) {
            let Some(opening) = path_opening(path, coin.position, tip)? else {
                continue;
            };
            let key = |stage_days: u16| TimelockReminderKey {
                outpoint: coin.outpoint.clone(),
                path_id: path.id.clone(),
                stage_days,
            };
            let mut keys: Vec<TimelockReminderKey> = lead_days
                .iter()
                .filter(|days| opening.remaining_secs <= u64::from(**days) * DAY_SECS)
                .map(|days| key(*days))
                .collect();
            if opening.is_open() {
                keys.push(key(0));
            }
            if keys.is_empty() {
                continue;
            }
            reached.push(ReachedStage {
                keys,
                outpoint: coin.outpoint.clone(),
                amount_sats: coin.amount_sats,
                relative: path.has_relative_timelock(),
                opening,
            });
        }
    }
    Ok(reached)
}

/// The reached stages each recipient is owed at `now_unix`, as indexes into
/// `reached`: stages whose reminder it never got and is not waiting to be
/// retried for. Recipients owed the same stages are grouped, so they share
/// one reminder. Open and waiting coins are kept apart, because a reminder
/// says either that a path is open or when it opens.
///
/// This only groups the work: [`MetadataDb::claim_timelock_reminder`] checks
/// again, under the write lock, that each recipient is still owed its stages.
///
/// [`MetadataDb::claim_timelock_reminder`]: crate::metadata::MetadataDb::claim_timelock_reminder
fn owed_stages(
    reached: &[ReachedStage],
    recipients: &[String],
    deliveries: &[TimelockReminderDelivery],
    now_unix: u64,
) -> BTreeMap<Vec<usize>, Vec<String>> {
    let recorded: HashMap<(&str, &TimelockReminderKey), &TimelockReminderDelivery> = deliveries
        .iter()
        .map(|delivery| {
            (
                (delivery.notification_method_id.as_str(), &delivery.key),
                delivery,
            )
        })
        .collect();
    let mut owed: BTreeMap<Vec<usize>, Vec<String>> = BTreeMap::new();
    for method_id in recipients {
        let due: Vec<usize> = reached
            .iter()
            .enumerate()
            .filter(|(_, stage)| {
                stage.headline().is_some_and(|key| {
                    recorded
                        .get(&(method_id.as_str(), key))
                        .is_none_or(|delivery| delivery.is_due(now_unix))
                })
            })
            .map(|(index, _)| index)
            .collect();
        let (open, waiting): (Vec<usize>, Vec<usize>) = due
            .into_iter()
            .partition(|index| reached[*index].opening.is_open());
        for due in [open, waiting] {
            if !due.is_empty() {
                owed.entry(due).or_default().push(method_id.clone());
            }
        }
    }
    owed
}

/// One reminder for the wallet covering `due`, announced at the opening
/// closest among them. `None` when nothing is due.
///
/// `now_unix` is the wall clock. It only dates the opening of a height-based
/// timelock; the stage comes from how far away the opening is on the chain.
pub(crate) fn build_reminder(
    wallet_checksum: &str,
    due: &[&ReachedStage],
    tip_height: u32,
    now_unix: u64,
) -> Option<TimelockReminderNotification> {
    let earliest = due
        .iter()
        .min_by_key(|stage| stage.opening.remaining_secs)?;
    let stage = if earliest.opening.is_open() {
        TimelockReminderStage::Open
    } else {
        let days_left = earliest.opening.remaining_secs.div_ceil(DAY_SECS).max(1);
        TimelockReminderStage::Before {
            days_left: u16::try_from(days_left).unwrap_or(u16::MAX),
        }
    };
    let coins: BTreeMap<&str, i64> = due
        .iter()
        .map(|stage| (stage.outpoint.as_str(), stage.amount_sats))
        .collect();
    let opening = earliest.opening.opening;
    Some(TimelockReminderNotification {
        id: uuid::Uuid::new_v4().to_string(),
        wallet_checksum: wallet_checksum.to_string(),
        stage,
        relative: earliest.relative,
        coin_count: coins.len(),
        amount_sats: coins.values().copied().fold(0, i64::saturating_add),
        opens_at_unix: opening.estimated_unix_time(tip_height, now_unix),
        opens_at_height: match opening {
            Opening::Height { height } => Some(height),
            Opening::MedianTime { .. } => None,
        },
    })
}

/// A wallet's timelocked spending paths and unspent coins, as one sync left
/// them.
pub(crate) struct WalletTimelocks {
    tip_height: u32,
    paths_by_keychain: HashMap<KeychainKind, Vec<SpendingPath>>,
    unspent: Vec<LocalOutput>,
}

impl WalletTimelocks {
    /// Reads the wallet. `None` when it has no timelocked path.
    pub(crate) fn read(wallet: &PersistedWallet<Connection>) -> Option<Self> {
        let paths_by_keychain: HashMap<KeychainKind, Vec<SpendingPath>> = wallet
            .keychains()
            .map(|(keychain, descriptor)| (keychain, timelocked_paths(&descriptor.to_string())))
            .filter(|(_, paths)| !paths.is_empty())
            .collect();
        if paths_by_keychain.is_empty() {
            return None;
        }
        Some(Self {
            tip_height: wallet.latest_checkpoint().height(),
            paths_by_keychain,
            unspent: wallet.list_unspent().collect(),
        })
    }

    /// The block heights whose header times the wallet's time-based
    /// timelocks are compared with, in ascending order: the blocks behind
    /// the tip's median time past, and for relative time locks those behind
    /// the baseline of each confirmed coin. Empty when every timelock counts
    /// blocks.
    pub(crate) fn header_heights(&self) -> Vec<u32> {
        let has_lock = |paths: &[SpendingPath], wanted: fn(&Timelock) -> bool| {
            paths.iter().flat_map(|path| &path.timelocks).any(wanted)
        };
        let mut heights = BTreeSet::new();
        if self
            .paths_by_keychain
            .values()
            .any(|paths| has_lock(paths, |timelock| timelock.is_time_based()))
        {
            heights.extend(median_time_heights(self.tip_height));
        }
        for output in &self.unspent {
            let counts_time = self
                .paths_by_keychain
                .get(&output.keychain)
                .is_some_and(|paths| {
                    has_lock(paths, |timelock| {
                        matches!(timelock, Timelock::RelativeTime { .. })
                    })
                });
            if let (true, Some(height)) = (counts_time, confirmation_height(output)) {
                heights.extend(median_time_heights(baseline_height(height)));
            }
        }
        heights.into_iter().collect()
    }

    /// The chain tip, with its median time past when `header_times` has the
    /// blocks behind it.
    fn tip(&self, header_times: &HashMap<u32, u64>) -> ChainTip {
        ChainTip {
            height: self.tip_height,
            median_time_past: median_time_past(self.tip_height, header_times),
        }
    }

    /// The wallet's coins on timelocked paths, each with the baseline of its
    /// relative time locks when `header_times` has the blocks behind it.
    fn coins(&self, header_times: &HashMap<u32, u64>) -> Vec<WatchedCoin<'_>> {
        self.unspent
            .iter()
            .filter_map(|output| {
                let paths = self.paths_by_keychain.get(&output.keychain)?;
                let position = match confirmation_height(output) {
                    Some(height) => CoinPosition::Confirmed {
                        height,
                        time_baseline: median_time_past(baseline_height(height), header_times),
                    },
                    None => CoinPosition::Unconfirmed,
                };
                Some(WatchedCoin {
                    outpoint: output.outpoint.to_string(),
                    amount_sats: sats_to_i64(output.txout.value.to_sat()),
                    position,
                    paths,
                })
            })
            .collect()
    }

    fn path_ids(&self) -> Vec<String> {
        let mut path_ids: Vec<String> = self
            .paths_by_keychain
            .values()
            .flatten()
            .map(|path| path.id.clone())
            .collect();
        path_ids.sort();
        path_ids.dedup();
        path_ids
    }
}

fn confirmation_height(output: &LocalOutput) -> Option<u32> {
    match output.chain_position {
        ChainPosition::Confirmed { anchor, .. } => Some(anchor.block_id.height),
        ChainPosition::Unconfirmed { .. } => None,
    }
}

/// The block whose median time past a relative time lock counts from, for a
/// coin confirmed at `height`: the block before it (BIP 68).
fn baseline_height(height: u32) -> u32 {
    height.saturating_sub(1)
}

impl WalletSyncService {
    /// Records the coin status of the wallet's timelocked paths, publishes
    /// the timelock reminders its recipients are owed, and forgets reminders
    /// for spent coins. Returns the published reminders: one, unless
    /// recipients are owed different stages or both open and waiting coins.
    ///
    /// Wallets whose timelocks all count blocks need no `electrum` client.
    ///
    /// # Errors
    ///
    /// Fails, leaving the stored status as it was, when the wallet has a
    /// time-based timelock and the block header times it is compared with
    /// cannot be read from Electrum, and on database errors.
    pub(crate) async fn check_timelock_reminders(
        &self,
        wallet: &PersistedWallet<Connection>,
        wallet_checksum: &str,
        electrum: Option<&ElectrumClient>,
    ) -> Result<Vec<TimelockReminderNotification>> {
        let Some(timelocks) = WalletTimelocks::read(wallet) else {
            return Ok(Vec::new());
        };
        let heights = timelocks.header_heights();
        let header_times: HashMap<u32, u64> = if heights.is_empty() {
            HashMap::new()
        } else {
            let times = electrum
                .context("No Electrum connection to read block times for time-based timelocks")?
                .get_block_times(heights.clone())
                .await?;
            heights.into_iter().zip(times).collect()
        };
        let now_unix = current_unix_timestamp_or(0, "timelock reminders");
        self.remind_about_timelocks(wallet_checksum, &timelocks, &header_times, now_unix)
            .await
    }

    /// [`Self::check_timelock_reminders`] for a wallet already read, with the
    /// header times of [`WalletTimelocks::header_heights`] by height and the
    /// wall clock, which only dates height-based openings and paces retries.
    pub(crate) async fn remind_about_timelocks(
        &self,
        wallet_checksum: &str,
        timelocks: &WalletTimelocks,
        header_times: &HashMap<u32, u64>,
        now_unix: u64,
    ) -> Result<Vec<TimelockReminderNotification>> {
        let tip = timelocks.tip(header_times);
        let coins = timelocks.coins(header_times);
        self.metadata_db
            .set_timelock_path_status(
                wallet_checksum,
                &path_statuses(&coins, &timelocks.path_ids(), tip)?,
            )
            .await?;

        let settings = self
            .metadata_db
            .get_timelock_reminder_settings(wallet_checksum)
            .await?;
        if !settings.enabled {
            return Ok(Vec::new());
        }
        let deliveries = self
            .metadata_db
            .timelock_reminder_deliveries(wallet_checksum)
            .await?;
        let live: HashSet<String> = timelocks
            .unspent
            .iter()
            .map(|output| output.outpoint.to_string())
            .collect();
        if deliveries
            .iter()
            .any(|delivery| !live.contains(&delivery.key.outpoint))
        {
            self.metadata_db
                .prune_timelock_reminder_deliveries(wallet_checksum, live.into_iter().collect())
                .await?;
        }

        let reached = reached_stages(&coins, &settings.lead_days, tip)?;
        if reached.is_empty() {
            return Ok(Vec::new());
        }
        // With no recipient nothing is recorded, so a contact added later
        // still gets the stage the wallet is in.
        let contacts = self
            .metadata_db
            .get_contacts_with_notification_methods(wallet_checksum)
            .await?;
        let recipients = timelock_reminder_recipients(&contacts);

        let mut reminders = Vec::new();
        for (due, method_ids) in owed_stages(&reached, &recipients, &deliveries, now_unix) {
            let due: Vec<&ReachedStage> = due.into_iter().map(|index| &reached[index]).collect();
            let Some(reminder) = build_reminder(wallet_checksum, &due, tip.height, now_unix) else {
                continue;
            };
            let stages = due.iter().map(|stage| stage.keys.clone()).collect();
            let claimed = self
                .metadata_db
                .claim_timelock_reminder(
                    wallet_checksum,
                    &reminder.id,
                    method_ids,
                    stages,
                    now_unix,
                )
                .await?;
            if claimed == 0 {
                continue;
            }
            info!(
                "[{}] Timelock reminder due: {:?} for {} coin(s), {} recipient(s)",
                wallet_checksum, reminder.stage, reminder.coin_count, claimed
            );
            if let Err(e) = self
                .notification_sender
                .send(TransactionNotification::TimelockReminder(reminder.clone()))
            {
                warn!(
                    "[{}] Failed to send timelock reminder via broadcast, it stays pending: {}",
                    wallet_checksum, e
                );
                continue;
            }
            reminders.push(reminder);
        }
        Ok(reminders)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The server's wall clock.
    const NOW: u64 = 1_800_000_000;
    /// The chain's median time past, about an hour behind the wall clock.
    const MEDIAN_TIME_PAST: u64 = NOW - 3_600;

    fn tip(height: u32) -> ChainTip {
        ChainTip {
            height,
            median_time_past: Some(MEDIAN_TIME_PAST),
        }
    }

    fn path(id: &str, timelock: Timelock) -> SpendingPath {
        path_with(id, vec![timelock])
    }

    fn path_with(id: &str, timelocks: Vec<Timelock>) -> SpendingPath {
        SpendingPath {
            id: id.to_string(),
            signers: "aabbccdd".to_string(),
            fingerprints: vec!["aabbccdd".to_string()],
            min_signatures: Some(1),
            timelocks,
        }
    }

    fn coin<'a>(
        outpoint: &str,
        sats: i64,
        height: u32,
        paths: &'a [SpendingPath],
    ) -> WatchedCoin<'a> {
        WatchedCoin {
            outpoint: outpoint.to_string(),
            amount_sats: sats,
            position: CoinPosition::Confirmed {
                height,
                time_baseline: None,
            },
            paths,
        }
    }

    fn stages(reached: &ReachedStage) -> Vec<u16> {
        reached.keys.iter().map(|key| key.stage_days).collect()
    }

    fn reached(coins: &[WatchedCoin<'_>], tip: ChainTip) -> Vec<ReachedStage> {
        reached_stages(coins, &[30, 7], tip).unwrap()
    }

    fn reminder(reached: &[ReachedStage], tip: ChainTip) -> TimelockReminderNotification {
        let due: Vec<&ReachedStage> = reached.iter().collect();
        build_reminder("wallet", &due, tip.height, NOW).unwrap()
    }

    #[test]
    fn watches_absolute_timelocks_and_relative_ones_from_30_days() {
        assert!(is_watched(Timelock::RelativeBlocks { blocks: 4_320 }));
        assert!(!is_watched(Timelock::RelativeBlocks { blocks: 4_319 }));
        assert!(!is_watched(Timelock::RelativeBlocks { blocks: 144 }));
        assert!(is_watched(Timelock::RelativeTime { units: 5_063 }));
        assert!(!is_watched(Timelock::RelativeTime { units: 5_062 }));
        assert!(is_watched(Timelock::AbsoluteHeight { height: 900_000 }));
        assert!(is_watched(Timelock::AbsoluteTime {
            unix_time: 1_900_000_000
        }));
    }

    #[test]
    fn stages_are_reached_as_the_opening_gets_closer() {
        // A 52,560-block (about one year) path on a coin confirmed at 100,000
        // opens at block 152,560.
        let paths = [path("vault", Timelock::RelativeBlocks { blocks: 52_560 })];
        let coins = [coin("a:0", 50_000, 100_000, &paths)];
        let blocks_before = |days: u32| 152_560 - 1 - days * 144;

        assert!(reached(&coins, tip(blocks_before(31))).is_empty());

        let at_30 = reached(&coins, tip(blocks_before(30)));
        assert_eq!(stages(&at_30[0]), vec![30]);
        assert!(!at_30[0].opening.is_open());

        let at_7 = reached(&coins, tip(blocks_before(7)));
        assert_eq!(stages(&at_7[0]), vec![30, 7]);

        let open = reached(&coins, tip(152_559));
        assert_eq!(stages(&open[0]), vec![30, 7, 0]);
        assert!(open[0].opening.is_open());
        assert_eq!(open[0].opening.opening, Opening::Height { height: 152_560 });
    }

    #[test]
    fn a_path_with_two_timelocks_follows_the_one_that_passes_last() {
        // Open once a coin is 4,320 blocks old and block 200,000 has passed.
        let paths = [path_with(
            "both",
            vec![
                Timelock::RelativeBlocks { blocks: 4_320 },
                Timelock::AbsoluteHeight { height: 200_000 },
            ],
        )];
        let ids = ["both".to_string()];
        let coins = [coin("a:0", 50_000, 100_000, &paths)];

        // The relative timelock has passed, the absolute one is far away.
        let relative_passed = tip(104_320);
        assert!(reached(&coins, relative_passed).is_empty());
        let status = &path_statuses(&coins, &ids, relative_passed).unwrap()[0];
        assert_eq!((status.coins_open, status.coins_waiting), (0, 1));
        assert_eq!(status.next_opening_height, Some(200_001));

        let a_week_before = reached(&coins, tip(200_000 - 7 * 144));
        assert_eq!(stages(&a_week_before[0]), vec![30, 7]);
        assert!(!a_week_before[0].opening.is_open());
        assert!(a_week_before[0].relative);
        assert_eq!(
            a_week_before[0].opening.opening,
            Opening::Height { height: 200_001 }
        );

        let open = reached(&coins, tip(200_000));
        assert_eq!(stages(&open[0]), vec![30, 7, 0]);
        let status = &path_statuses(&coins, &ids, tip(200_000)).unwrap()[0];
        assert_eq!(status.coins_open, 1);

        // A coin confirmed after block 200,000 waits for its own 4,320 blocks.
        let late = [coin("b:0", 50_000, 250_000, &paths)];
        let status = &path_statuses(&late, &ids, tip(250_010)).unwrap()[0];
        assert_eq!((status.coins_open, status.coins_waiting), (0, 1));
        assert_eq!(status.next_opening_height, Some(254_320));
    }

    #[test]
    fn a_path_is_watched_when_any_of_its_timelocks_is() {
        let short = Timelock::RelativeBlocks { blocks: 144 };
        let absolute = Timelock::AbsoluteHeight { height: 900_000 };
        assert!(!is_watched_path(&path("short", short)));
        assert!(is_watched_path(&path_with("both", vec![short, absolute])));
        assert!(!is_watched_path(&path_with("none", Vec::new())));
    }

    #[test]
    fn unconfirmed_coins_have_not_started_their_countdown() {
        let paths = [path("vault", Timelock::RelativeBlocks { blocks: 4_320 })];
        let coins = [WatchedCoin {
            position: CoinPosition::Unconfirmed,
            ..coin("a:0", 1, 0, &paths)
        }];
        assert!(reached(&coins, tip(900_000)).is_empty());
    }

    #[test]
    fn one_reminder_covers_every_due_coin_at_the_earliest_opening() {
        let paths = [path("vault", Timelock::RelativeBlocks { blocks: 4_320 })];
        // Coin a opens in 5 days, coin b in 7 days.
        let height = 200_000;
        let coins = [
            coin("a:0", 30_000, height + 1 - 4_320 + 5 * 144, &paths),
            coin("b:1", 20_000, height + 1 - 4_320 + 7 * 144, &paths),
        ];
        let reminder = reminder(&reached(&coins, tip(height)), tip(height));

        assert_eq!(
            reminder.stage,
            TimelockReminderStage::Before { days_left: 5 }
        );
        assert!(reminder.relative);
        assert_eq!(reminder.coin_count, 2);
        assert_eq!(reminder.amount_sats, 50_000);
        assert_eq!(reminder.opens_at_height, Some(height + 1 + 5 * 144));
        // The date of a block height is estimated from the wall clock.
        assert_eq!(reminder.opens_at_unix, NOW + 5 * DAY_SECS);
    }

    #[test]
    fn an_open_path_makes_the_reminder_an_opening() {
        let paths = [
            path("recovery", Timelock::RelativeBlocks { blocks: 4_320 }),
            path(
                "inheritance",
                Timelock::AbsoluteTime {
                    unix_time: u32::try_from(NOW + 3 * DAY_SECS).unwrap(),
                },
            ),
        ];
        let coins = [coin("a:0", 10_000, 100_000, &paths)];
        let reminder = reminder(&reached(&coins, tip(110_000)), tip(110_000));

        assert_eq!(reminder.stage, TimelockReminderStage::Open);
        assert!(reminder.relative);
        // Both paths cover the same coin, which counts once.
        assert_eq!(reminder.coin_count, 1);
        assert_eq!(reminder.amount_sats, 10_000);
    }

    #[test]
    fn absolute_time_reminders_count_days_on_median_time_past() {
        // Two days and a minute ahead of the chain's median time past.
        let lock_time = MEDIAN_TIME_PAST + 2 * DAY_SECS + 60;
        let paths = [path(
            "inheritance",
            Timelock::AbsoluteTime {
                unix_time: u32::try_from(lock_time).unwrap(),
            },
        )];
        let coins = [coin("a:0", 1_000, 1, &paths)];
        let reached = reached(&coins, tip(800_000));
        assert_eq!(stages(&reached[0]), vec![30, 7]);
        let reminder = reminder(&reached, tip(800_000));
        assert_eq!(
            reminder.stage,
            TimelockReminderStage::Before { days_left: 3 }
        );
        assert!(!reminder.relative);
        // The median time past has to get above the lock time.
        assert_eq!(reminder.opens_at_unix, lock_time + 1);
        assert_eq!(reminder.opens_at_height, None);
    }

    #[test]
    fn time_locks_open_on_median_time_past_whatever_the_wall_clock_says() {
        let lock_time = 1_800_000_000;
        let paths = [path(
            "inheritance",
            Timelock::AbsoluteTime {
                unix_time: lock_time,
            },
        )];
        let ids = ["inheritance".to_string()];
        let coins = [coin("a:0", 1_000, 1, &paths)];
        let lock_time = u64::from(lock_time);
        let tip_with = |median_time_past: u64| ChainTip {
            height: 900_000,
            median_time_past: Some(median_time_past),
        };

        // A wall clock ten days past the lock time opens nothing: the median
        // time past is at the lock time, not above it.
        let not_yet = tip_with(lock_time);
        let waiting = reached_stages(&coins, &[30, 7], not_yet).unwrap();
        assert_eq!(stages(&waiting[0]), vec![30, 7]);
        let due: Vec<&ReachedStage> = waiting.iter().collect();
        let reminder =
            build_reminder("wallet", &due, not_yet.height, lock_time + 10 * DAY_SECS).unwrap();
        assert_eq!(
            reminder.stage,
            TimelockReminderStage::Before { days_left: 1 }
        );
        let status = &path_statuses(&coins, &ids, not_yet).unwrap()[0];
        assert_eq!((status.coins_open, status.coins_waiting), (0, 1));
        assert_eq!(status.next_opening_unix, Some(lock_time + 1));

        // A wall clock ten days behind delays nothing once the median time
        // past is above the lock time.
        let passed = tip_with(lock_time + 1);
        let open = reached_stages(&coins, &[30, 7], passed).unwrap();
        assert_eq!(stages(&open[0]), vec![30, 7, 0]);
        let due: Vec<&ReachedStage> = open.iter().collect();
        let reminder =
            build_reminder("wallet", &due, passed.height, lock_time - 10 * DAY_SECS).unwrap();
        assert_eq!(reminder.stage, TimelockReminderStage::Open);
        let status = &path_statuses(&coins, &ids, passed).unwrap()[0];
        assert_eq!((status.coins_open, status.coins_waiting), (1, 0));
    }

    #[test]
    fn time_locks_are_not_evaluated_without_median_time_past() {
        let paths = [path("inheritance", Timelock::AbsoluteTime { unix_time: 1 })];
        let coins = [coin("a:0", 1_000, 1, &paths)];
        let unknown = ChainTip {
            height: 900_000,
            median_time_past: None,
        };
        assert_eq!(
            reached_stages(&coins, &[30, 7], unknown),
            Err(MedianTimeMissing)
        );
        assert_eq!(
            path_statuses(&coins, &["inheritance".to_string()], unknown),
            Err(MedianTimeMissing)
        );
    }

    #[test]
    fn recipients_owed_the_same_stages_share_a_reminder() {
        let paths = [path("recovery", Timelock::RelativeBlocks { blocks: 8_640 })];
        // Both coins are inside the 30-day stage.
        let coins = [
            coin("a:0", 50_000, 1_000, &paths),
            coin("b:1", 20_000, 1_100, &paths),
        ];
        let reached = reached(&coins, tip(1_000 + 8_640 - 20 * 144));
        assert_eq!(reached.len(), 2);
        let delivery = |method: &str, outpoint: &str, delivered: bool| TimelockReminderDelivery {
            key: TimelockReminderKey {
                outpoint: outpoint.to_string(),
                path_id: "recovery".to_string(),
                stage_days: 30,
            },
            notification_method_id: method.to_string(),
            retry_after: NOW + 600,
            delivered,
        };
        let recipients = ["new", "got-first", "got-both", "retrying"].map(String::from);
        let deliveries = [
            delivery("got-first", "a:0", true),
            delivery("got-both", "a:0", true),
            delivery("got-both", "b:1", true),
            // Tried for both coins, delivered for neither.
            delivery("retrying", "a:0", false),
            delivery("retrying", "b:1", false),
        ];

        // Just after the try: the recipient waiting for its retry is left alone.
        let owed = owed_stages(&reached, &recipients, &deliveries, NOW);
        assert_eq!(
            owed,
            BTreeMap::from([
                (vec![0, 1], vec!["new".to_string()]),
                (vec![1], vec!["got-first".to_string()]),
            ])
        );

        // At its retry time it is owed both coins again, like the new one.
        let owed = owed_stages(&reached, &recipients, &deliveries, NOW + 600);
        assert_eq!(
            owed[&vec![0, 1]],
            vec!["new".to_string(), "retrying".to_string()]
        );

        // Nobody to tell: nothing is owed.
        assert!(owed_stages(&reached, &[], &deliveries, NOW).is_empty());
    }

    #[test]
    fn open_and_waiting_coins_get_separate_reminders() {
        let paths = [path("recovery", Timelock::RelativeBlocks { blocks: 8_640 })];
        let coins = [
            coin("a:0", 50_000, 1_000, &paths),
            coin("b:1", 20_000, 1_000 + 20 * 144, &paths),
        ];
        // The first coin's path is open, the second's opens in 20 days.
        let reached = reached(&coins, tip(1_000 + 8_640 - 1));
        assert!(reached[0].opening.is_open());
        assert!(!reached[1].opening.is_open());

        // A contact added now is owed both, in two reminders: one says the
        // path is open for one coin, the other when it opens for the second.
        let recipients = ["new".to_string()];
        let owed = owed_stages(&reached, &recipients, &[], NOW);
        assert_eq!(
            owed,
            BTreeMap::from([
                (vec![0], vec!["new".to_string()]),
                (vec![1], vec!["new".to_string()]),
            ])
        );
        let open = build_reminder("wallet", &[&reached[0]], 9_639, NOW).unwrap();
        assert_eq!(open.stage, TimelockReminderStage::Open);
        assert_eq!((open.coin_count, open.amount_sats), (1, 50_000));
        let waiting = build_reminder("wallet", &[&reached[1]], 9_639, NOW).unwrap();
        assert_eq!(
            waiting.stage,
            TimelockReminderStage::Before { days_left: 20 }
        );
        assert_eq!((waiting.coin_count, waiting.amount_sats), (1, 20_000));
    }

    #[test]
    fn nothing_due_builds_no_reminder() {
        assert!(build_reminder("wallet", &[], 1, NOW).is_none());
    }

    #[test]
    fn short_relative_timelocks_get_no_reminders() {
        let paths = [path("decay", Timelock::RelativeBlocks { blocks: 144 })];
        let coins = [coin("a:0", 1_000, 100, &paths)];
        assert!(reached(&coins, tip(900_000)).is_empty());
    }

    #[test]
    fn path_status_counts_open_waiting_and_unconfirmed_coins() {
        let paths = [
            path("decay", Timelock::RelativeBlocks { blocks: 144 }),
            path("vault", Timelock::RelativeBlocks { blocks: 4_320 }),
        ];
        let coins = [
            coin("old:0", 1, 1_000, &paths),
            coin("new:0", 1, 9_000, &paths),
            WatchedCoin {
                position: CoinPosition::Unconfirmed,
                ..coin("mempool:0", 1, 0, &paths)
            },
        ];
        let ids = [
            "decay".to_string(),
            "vault".to_string(),
            "unused".to_string(),
        ];
        let statuses = path_statuses(&coins, &ids, tip(10_000)).unwrap();

        let decay = &statuses[0];
        assert_eq!((decay.coins_open, decay.coins_waiting), (2, 0));
        assert_eq!(decay.coins_unconfirmed, 1);
        assert_eq!(decay.next_opening_height, None);

        let vault = &statuses[1];
        assert_eq!((vault.coins_open, vault.coins_waiting), (1, 1));
        assert_eq!(vault.next_opening_height, Some(9_000 + 4_320));

        let unused = &statuses[2];
        assert_eq!(
            (
                unused.coins_open,
                unused.coins_waiting,
                unused.coins_unconfirmed
            ),
            (0, 0, 0)
        );
    }

    mod with_wallet {
        use super::super::*;
        use crate::app::dispatcher::NotificationDispatcher;
        use crate::config::{AppConfig, NetworkConfig, OperatingMode};
        use crate::email_provider::EmailProvider;
        use crate::email_queue::ManualEmailWorker;
        use crate::metadata::{
            Contact, Language, MetadataDb, NotificationMethod, ProviderType,
            TimelockReminderSettings,
        };
        use crate::notifications::{
            NotificationManager, NotificationProvider, NotificationResult, ProviderInfo,
            notification_methods_for_provider,
        };
        use crate::wallet::WalletManager;
        use async_trait::async_trait;
        use bdk_wallet::Update;
        use bdk_wallet::bitcoin::bip32::{Xpriv, Xpub};
        use bdk_wallet::bitcoin::hashes::Hash;
        use bdk_wallet::bitcoin::secp256k1::Secp256k1;
        use bdk_wallet::bitcoin::{
            Amount, BlockHash, Network, OutPoint, Transaction, TxIn, TxOut, Txid, absolute,
            constants::genesis_block, transaction,
        };
        use bdk_wallet::chain::{BlockId, CheckPoint, ConfirmationBlockTime, TxUpdate};
        use bdk_wallet::{KeychainKind, Wallet};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};
        use tokio::sync::broadcast;

        const CONFIRMED_AT: u32 = 100;
        /// Header time of the block that confirmed the coin.
        const CONFIRMATION_HEADER_TIME: u64 = 1_700_000_000;
        /// About 60 days of blocks.
        const DELAY: u32 = 8_640;
        /// `older()` value for 5,063 units of 512 seconds: 30 days and 256
        /// seconds, counted in time rather than in blocks.
        const TIME_DELAY: u32 = (1 << 22) + 5_063;
        const TIME_DELAY_SECS: u64 = 5_063 * 512;

        fn xpub(seed: u8) -> String {
            let master = Xpriv::new_master(Network::Testnet, &[seed; 32]).unwrap();
            Xpub::from_priv(&Secp256k1::new(), &master).to_string()
        }

        /// A vault: the owner spends any time, a recovery key once `timelock`
        /// has passed.
        fn vault_descriptor(timelock: &str, branch: u8) -> String {
            format!(
                "wsh(or_d(pk({}/{branch}/*),and_v(v:pk({}/{branch}/*),{timelock})))",
                xpub(1),
                xpub(2)
            )
        }

        fn block(height: u32) -> BlockId {
            let hash = if height == 0 {
                genesis_block(Network::Regtest).block_hash()
            } else {
                let mut bytes = [0u8; 32];
                bytes[..4].copy_from_slice(&height.to_le_bytes());
                BlockHash::from_byte_array(bytes)
            };
            BlockId { height, hash }
        }

        /// Extends the wallet's chain to a new tip.
        fn set_tip(wallet: &mut PersistedWallet<Connection>, tip: u32) {
            let chain = wallet.latest_checkpoint().push(block(tip)).unwrap();
            let update = Update {
                chain: Some(chain),
                ..Update::default()
            };
            wallet.apply_update(update).unwrap();
        }

        /// Confirms one 50,000-sat coin to the wallet's first address.
        fn receive_coin(wallet: &mut PersistedWallet<Connection>) {
            let address = wallet.peek_address(KeychainKind::External, 0).address;
            let tx = Transaction {
                version: transaction::Version::TWO,
                lock_time: absolute::LockTime::ZERO,
                input: vec![TxIn {
                    previous_output: OutPoint::new(Txid::from_byte_array([7; 32]), 0),
                    ..TxIn::default()
                }],
                output: vec![TxOut {
                    value: Amount::from_sat(50_000),
                    script_pubkey: address.script_pubkey(),
                }],
            };
            let mut tx_update = TxUpdate::default();
            tx_update.anchors.insert((
                ConfirmationBlockTime {
                    block_id: block(CONFIRMED_AT),
                    confirmation_time: CONFIRMATION_HEADER_TIME,
                },
                tx.compute_txid(),
            ));
            tx_update.txs.push(Arc::new(tx));
            let update = Update {
                last_active_indices: [(KeychainKind::External, 0)].into(),
                tx_update,
                chain: Some(CheckPoint::from_block_ids([block(0), block(CONFIRMED_AT)]).unwrap()),
            };
            wallet.apply_update(update).unwrap();
        }

        /// Header times for the 11 blocks up to `height`, in ascending
        /// order. Their median is `median_time_past`; the block at `height`
        /// itself carries `header_time`.
        fn header_times(height: u32, median_time_past: u64, header_time: u64) -> HashMap<u32, u64> {
            let mut times: HashMap<u32, u64> = median_time_heights(height)
                .zip(median_time_past - 5..)
                .collect();
            times.insert(height, header_time);
            times
        }

        /// The webhook of the contact every [`fixture`] wallet starts with.
        const OWNER_WEBHOOK: &str = "https://hooks.example.invalid/owner";

        /// Stands in for the webhook provider: records the address of every
        /// delivery, and fails every send while `failing` is set.
        #[derive(Default)]
        struct RecordingProvider {
            failing: AtomicBool,
            delivered: Mutex<Vec<String>>,
        }

        #[async_trait]
        impl NotificationProvider for RecordingProvider {
            async fn send_notification(
                &self,
                _notification: &TransactionNotification,
                _wallet_name: &str,
                contacts: &[Contact],
                _user_language: &Language,
                _wallet_balance_sats: Option<i64>,
            ) -> Vec<(NotificationMethod, NotificationResult, String)> {
                let success = !self.failing.load(Ordering::SeqCst);
                notification_methods_for_provider(contacts, &ProviderType::Webhook)
                    .map(|(_, method)| {
                        if success {
                            self.delivered
                                .lock()
                                .unwrap()
                                .push(method.notification_target.clone());
                        }
                        let result = NotificationResult {
                            success,
                            provider_id: None,
                            error_message: (!success).then(|| "unreachable".to_string()),
                        };
                        (method.clone(), result, "message".to_string())
                    })
                    .collect()
            }

            fn provider_info(&self) -> ProviderInfo {
                ProviderInfo {
                    name: "recording".to_string(),
                    display_name: "Recording".to_string(),
                    config_schema: serde_json::json!({}),
                }
            }

            fn name(&self) -> &'static str {
                "recording"
            }
        }

        /// A vault wallet with the sync service that checks its reminders and
        /// the dispatcher that delivers them, as in the running server.
        struct Fixture {
            service: WalletSyncService,
            dispatcher: NotificationDispatcher,
            provider: Arc<RecordingProvider>,
            /// Plays the worker of the real email provider's queue.
            emails: ManualEmailWorker,
            metadata_db: MetadataDb,
            wallet: PersistedWallet<Connection>,
            checksum: String,
            events: broadcast::Receiver<TransactionNotification>,
            _directory: tempfile::TempDir,
        }

        impl Fixture {
            /// Checks reminders with the given block header times and wall clock.
            async fn remind(
                &self,
                header_times: &HashMap<u32, u64>,
                now_unix: u64,
            ) -> Result<Vec<TimelockReminderNotification>> {
                let timelocks = WalletTimelocks::read(&self.wallet).expect("timelocked wallet");
                self.service
                    .remind_about_timelocks(&self.checksum, &timelocks, header_times, now_unix)
                    .await
            }

            /// Adds a contact with one webhook and returns the webhook's address.
            async fn add_contact(&self, name: &str) -> String {
                let webhook = format!("https://hooks.example.invalid/{}", name.to_lowercase());
                self.metadata_db
                    .insert_contact_with_notification_methods(
                        &self.checksum,
                        name,
                        vec![(ProviderType::Webhook, webhook.clone())],
                    )
                    .await
                    .unwrap();
                webhook
            }

            /// Adds a contact with one email address.
            async fn add_email_contact(&self, name: &str) {
                let address = format!("{}@example.invalid", name.to_lowercase());
                self.metadata_db
                    .insert_contact_with_notification_methods(
                        &self.checksum,
                        name,
                        vec![(ProviderType::Email, address)],
                    )
                    .await
                    .unwrap();
            }

            /// Hands every published reminder to the dispatcher and returns
            /// their ids.
            async fn dispatch_published(&mut self) -> Vec<String> {
                let mut ids = Vec::new();
                while let Ok(event) = self.events.try_recv() {
                    self.dispatcher.dispatch(&event).await;
                    if let TransactionNotification::TimelockReminder(reminder) = event {
                        ids.push(reminder.id);
                    }
                }
                ids
            }

            /// The addresses reminders were delivered to since the last call.
            fn delivered(&self) -> Vec<String> {
                std::mem::take(&mut *self.provider.delivered.lock().unwrap())
            }

            /// Rows of the delivery log with the given status.
            fn logged(&self, status: &str) -> i64 {
                let conn = self.metadata_db.pool.get().unwrap();
                conn.query_row(
                    "SELECT COUNT(*) FROM timelock_reminder_notification_logs WHERE status = ?1",
                    [status],
                    |row| row.get(0),
                )
                .unwrap()
            }

            async fn recovery_path_status(&self) -> TimelockPathStatus {
                let status = self
                    .metadata_db
                    .get_timelock_path_status(&self.checksum)
                    .await
                    .unwrap()
                    .expect("status stored by the check");
                assert_eq!(status.len(), 1);
                status[0].clone()
            }
        }

        /// The one reminder a check published.
        fn only(mut reminders: Vec<TimelockReminderNotification>) -> TimelockReminderNotification {
            assert_eq!(reminders.len(), 1, "expected one reminder: {reminders:?}");
            reminders.remove(0)
        }

        /// A vault whose recovery path opens `DELAY` blocks after a coin
        /// confirms, holding one coin, with one contact.
        async fn fixture() -> Fixture {
            fixture_with(&format!("older({DELAY})")).await
        }

        /// A vault with the given timelock on its recovery path, holding one
        /// coin, with one contact.
        async fn fixture_with(timelock: &str) -> Fixture {
            let fixture = fixture_without_contacts(timelock).await;
            assert_eq!(fixture.add_contact("Owner").await, OWNER_WEBHOOK);
            fixture
        }

        async fn fixture_without_contacts(timelock: &str) -> Fixture {
            let directory = tempfile::tempdir().unwrap();
            let config = AppConfig::new_for_test(
                NetworkConfig::Regtest,
                Some("tcp://127.0.0.1:1".to_string()),
                "127.0.0.1:3000".to_string(),
                directory.path().to_string_lossy().to_string(),
                OperatingMode::SelfHosted,
                None,
                None,
            );
            let (sender, events) = broadcast::channel(8);
            let wallet_manager = Arc::new(
                WalletManager::new(
                    sender.clone(),
                    directory.path().join("wallets"),
                    directory.path().join("metadata.sqlite").to_str().unwrap(),
                    Network::Regtest,
                    "tcp://127.0.0.1:1",
                    &config,
                )
                .await,
            );
            let metadata_db = wallet_manager.metadata_db.clone();
            let checksum = metadata_db
                .insert_wallet("Vault", &vault_descriptor(timelock, 0), "foss-user")
                .await
                .unwrap();
            let service = WalletSyncService::new(metadata_db.clone(), sender, config.clone());
            let provider = Arc::new(RecordingProvider::default());
            let (queue, emails) = ManualEmailWorker::new();
            let mut manager = NotificationManager::new();
            manager.register_provider(provider.clone());
            manager.register_provider(Arc::new(EmailProvider::new(
                true,
                queue,
                metadata_db.clone(),
            )));
            let dispatcher = NotificationDispatcher::new(Arc::new(manager), wallet_manager, config);

            let mut conn = Connection::open_in_memory().unwrap();
            let mut wallet =
                Wallet::create(vault_descriptor(timelock, 0), vault_descriptor(timelock, 1))
                    .network(Network::Regtest)
                    .create_wallet(&mut conn)
                    .unwrap();
            receive_coin(&mut wallet);
            Fixture {
                service,
                dispatcher,
                provider,
                emails,
                metadata_db,
                wallet,
                checksum,
                events,
                _directory: directory,
            }
        }

        #[tokio::test]
        async fn reminds_once_per_stage_until_the_path_opens() {
            let mut fixture = fixture().await;
            let opens_at = CONFIRMED_AT + DELAY;

            // 31 days before the opening: nothing yet. A wallet whose
            // timelocks count blocks needs no Electrum client.
            set_tip(&mut fixture.wallet, opens_at - 1 - 31 * 144);
            let early = fixture
                .service
                .check_timelock_reminders(&fixture.wallet, &fixture.checksum, None)
                .await
                .unwrap();
            assert!(early.is_empty());

            // 7 days before: one reminder, which also covers the 30-day stage.
            set_tip(&mut fixture.wallet, opens_at - 1 - 7 * 144);
            let reminder = only(
                fixture
                    .service
                    .check_timelock_reminders(&fixture.wallet, &fixture.checksum, None)
                    .await
                    .unwrap(),
            );
            assert_eq!(
                reminder.stage,
                TimelockReminderStage::Before { days_left: 7 }
            );
            assert!(reminder.relative);
            assert_eq!(reminder.coin_count, 1);
            assert_eq!(reminder.amount_sats, 50_000);
            assert_eq!(reminder.opens_at_height, Some(opens_at));
            let status = fixture.recovery_path_status().await;
            assert_eq!(status.coins_waiting, 1);
            assert_eq!(status.next_opening_height, Some(opens_at));
            assert_eq!(fixture.dispatch_published().await, vec![reminder.id]);
            assert_eq!(fixture.delivered(), vec![OWNER_WEBHOOK]);

            // The next sync sends nothing new.
            let again = fixture
                .service
                .check_timelock_reminders(&fixture.wallet, &fixture.checksum, None)
                .await
                .unwrap();
            assert!(again.is_empty());
            assert!(fixture.events.try_recv().is_err());

            // The opening gets its own reminder.
            set_tip(&mut fixture.wallet, opens_at - 1);
            let open = only(
                fixture
                    .service
                    .check_timelock_reminders(&fixture.wallet, &fixture.checksum, None)
                    .await
                    .unwrap(),
            );
            assert_eq!(open.stage, TimelockReminderStage::Open);
            fixture.dispatch_published().await;
            assert_eq!(fixture.delivered(), vec![OWNER_WEBHOOK]);
        }

        #[tokio::test]
        async fn a_reminder_is_published_again_until_a_provider_delivers_it() {
            let mut fixture = fixture().await;
            set_tip(&mut fixture.wallet, CONFIRMED_AT + DELAY - 1);
            let no_block_times = HashMap::new();
            let now = 1_800_000_000;

            // The first reminder never reaches the dispatcher, as when the
            // server stops right after the sync.
            let lost = only(fixture.remind(&no_block_times, now).await.unwrap());
            assert_eq!(lost.stage, TimelockReminderStage::Open);
            assert!(fixture.events.try_recv().is_ok());

            // It is not published again within ten minutes.
            let soon = fixture.remind(&no_block_times, now + 599).await.unwrap();
            assert!(soon.is_empty());

            // The second try reaches the provider, which is down.
            fixture.provider.failing.store(true, Ordering::SeqCst);
            let failed = only(fixture.remind(&no_block_times, now + 600).await.unwrap());
            assert_eq!(failed.stage, TimelockReminderStage::Open);
            assert_ne!(failed.id, lost.id);
            assert_eq!(fixture.dispatch_published().await, vec![failed.id]);
            assert!(fixture.delivered().is_empty());
            assert_eq!((fixture.logged("failed"), fixture.logged("sent")), (1, 0));

            // The wait doubles after each try.
            let waiting = fixture
                .remind(&no_block_times, now + 600 + 1_199)
                .await
                .unwrap();
            assert!(waiting.is_empty());

            // The provider is back: the third try is delivered.
            fixture.provider.failing.store(false, Ordering::SeqCst);
            let sent = only(
                fixture
                    .remind(&no_block_times, now + 600 + 1_200)
                    .await
                    .unwrap(),
            );
            assert_eq!(sent.stage, TimelockReminderStage::Open);
            fixture.dispatch_published().await;
            assert_eq!(fixture.delivered(), vec![OWNER_WEBHOOK]);
            assert_eq!((fixture.logged("failed"), fixture.logged("sent")), (1, 1));

            // Delivered once, it is not sent again.
            let later = fixture
                .remind(&no_block_times, now + 30 * DAY_SECS)
                .await
                .unwrap();
            assert!(later.is_empty());
            assert!(fixture.events.try_recv().is_err());
        }

        #[tokio::test]
        async fn an_email_reminder_is_published_again_until_resend_accepts_it() {
            let mut fixture = fixture_without_contacts(&format!("older({DELAY})")).await;
            fixture.add_email_contact("Owner").await;
            set_tip(&mut fixture.wallet, CONFIRMED_AT + DELAY - 1);
            let no_block_times = HashMap::new();
            let now = 1_800_000_000;

            // First try: the email is queued, then Resend rejects it until
            // the worker gives up.
            let rejected = only(fixture.remind(&no_block_times, now).await.unwrap());
            assert_eq!(
                fixture.dispatch_published().await,
                vec![rejected.id.clone()]
            );
            assert_eq!(fixture.emails.reject_queued(), 1);

            // Queued is not delivered: the reminder is published again.
            let lost = only(fixture.remind(&no_block_times, now + 600).await.unwrap());
            assert_ne!(lost.id, rejected.id);

            // Second try: the email is queued, and the server stops before
            // the worker sends it.
            fixture.dispatch_published().await;
            assert_eq!(fixture.emails.lose_queued(), 1);

            // Third try: Resend accepts the email.
            let sent = only(
                fixture
                    .remind(&no_block_times, now + 600 + 1_200)
                    .await
                    .unwrap(),
            );
            assert_eq!(sent.stage, TimelockReminderStage::Open);
            fixture.dispatch_published().await;
            assert_eq!(fixture.emails.accept_queued().await, 1);

            // Delivered once, it is not sent again.
            let later = fixture
                .remind(&no_block_times, now + 30 * DAY_SECS)
                .await
                .unwrap();
            assert!(later.is_empty());
            assert!(fixture.events.try_recv().is_err());
            assert_eq!(fixture.emails.accept_queued().await, 0);
        }

        #[tokio::test]
        async fn contacts_added_after_the_first_sync_get_the_stage_the_wallet_is_in() {
            // A wallet imported with its recovery path already open, before
            // any contact is set up.
            let mut fixture = fixture_without_contacts(&format!("older({DELAY})")).await;
            set_tip(&mut fixture.wallet, CONFIRMED_AT + DELAY - 1);
            let no_block_times = HashMap::new();
            let now = 1_800_000_000;

            let first_sync = fixture.remind(&no_block_times, now).await.unwrap();
            assert!(first_sync.is_empty());
            assert!(fixture.events.try_recv().is_err());
            assert_eq!(fixture.recovery_path_status().await.coins_open, 1);
            let recorded = fixture
                .metadata_db
                .timelock_reminder_deliveries(&fixture.checksum)
                .await
                .unwrap();
            assert!(
                recorded.is_empty(),
                "nothing is used up without a recipient"
            );

            // The first contact is told that the path is open.
            let owner = fixture.add_contact("Owner").await;
            let open = only(fixture.remind(&no_block_times, now + 60).await.unwrap());
            assert_eq!(open.stage, TimelockReminderStage::Open);
            fixture.dispatch_published().await;
            assert_eq!(fixture.delivered(), vec![owner]);

            // A contact added later is told too, and the first one only once.
            let heir = fixture.add_contact("Heir").await;
            let open = only(fixture.remind(&no_block_times, now + 120).await.unwrap());
            assert_eq!(open.stage, TimelockReminderStage::Open);
            fixture.dispatch_published().await;
            assert_eq!(fixture.delivered(), vec![heir]);

            let later = fixture
                .remind(&no_block_times, now + 30 * DAY_SECS)
                .await
                .unwrap();
            assert!(later.is_empty());
        }

        #[tokio::test]
        async fn a_contact_who_turned_reminders_off_is_owed_nothing_until_they_are_back_on() {
            let mut fixture = fixture().await;
            set_tip(&mut fixture.wallet, CONFIRMED_AT + DELAY - 1);
            let no_block_times = HashMap::new();
            let now = 1_800_000_000;
            let set_reminders = |on: bool| {
                let conn = fixture.metadata_db.pool.get().unwrap();
                conn.execute("UPDATE contacts SET notify_timelock_reminders = ?1", [on])
                    .unwrap();
            };

            set_reminders(false);
            let off = fixture.remind(&no_block_times, now).await.unwrap();
            assert!(off.is_empty());

            set_reminders(true);
            let on = only(fixture.remind(&no_block_times, now + 60).await.unwrap());
            assert_eq!(on.stage, TimelockReminderStage::Open);
            fixture.dispatch_published().await;
            assert_eq!(fixture.delivered(), vec![OWNER_WEBHOOK]);
        }

        #[tokio::test]
        async fn sends_nothing_when_the_wallet_turned_reminders_off() {
            let mut fixture = fixture().await;
            fixture
                .metadata_db
                .set_timelock_reminder_settings(
                    &fixture.checksum,
                    &TimelockReminderSettings {
                        enabled: false,
                        lead_days: vec![30, 7],
                    },
                )
                .await
                .unwrap();
            set_tip(&mut fixture.wallet, CONFIRMED_AT + DELAY);

            let reminder = fixture
                .service
                .check_timelock_reminders(&fixture.wallet, &fixture.checksum, None)
                .await
                .unwrap();
            assert!(reminder.is_empty());
            assert!(fixture.events.try_recv().is_err());
        }

        #[tokio::test]
        async fn asks_for_block_times_only_where_a_time_lock_needs_them() {
            let tip = 5_000;
            let tip_blocks: Vec<u32> = (tip - 10..=tip).collect();

            // Timelocks that count blocks need none.
            let mut blocks = fixture().await;
            set_tip(&mut blocks.wallet, tip);
            let timelocks = WalletTimelocks::read(&blocks.wallet).unwrap();
            assert!(timelocks.header_heights().is_empty());

            // An absolute time lock is compared with the tip's median time past.
            let mut absolute = fixture_with("after(1800000000)").await;
            set_tip(&mut absolute.wallet, tip);
            let timelocks = WalletTimelocks::read(&absolute.wallet).unwrap();
            assert_eq!(timelocks.header_heights(), tip_blocks);

            // A relative time lock also counts from the median time past of
            // the block before the coin's.
            let mut relative = fixture_with(&format!("older({TIME_DELAY})")).await;
            set_tip(&mut relative.wallet, tip);
            let timelocks = WalletTimelocks::read(&relative.wallet).unwrap();
            let expected: Vec<u32> = (CONFIRMED_AT - 11..CONFIRMED_AT)
                .chain(tip_blocks)
                .collect();
            assert_eq!(timelocks.header_heights(), expected);
        }

        #[tokio::test]
        async fn a_relative_time_lock_opens_on_median_time_past_alone() {
            let mut fixture = fixture_with(&format!("older({TIME_DELAY})")).await;
            let tip = 5_000;
            set_tip(&mut fixture.wallet, tip);
            // The countdown starts at the median time past of the block
            // before the coin's, an hour before the coin's own header time.
            let baseline = CONFIRMATION_HEADER_TIME - 3_600;
            let opens_at = baseline + TIME_DELAY_SECS;
            let times = |tip_median_time_past: u64, tip_header_time: u64| {
                let mut times =
                    header_times(CONFIRMED_AT - 1, baseline, CONFIRMATION_HEADER_TIME - 600);
                times.extend(header_times(tip, tip_median_time_past, tip_header_time));
                times
            };

            // One second short on the chain's clock. The tip's own header
            // time and the wall clock are both well past the opening.
            let early = only(
                fixture
                    .remind(&times(opens_at - 1, opens_at + 3_000), opens_at + 86_400)
                    .await
                    .unwrap(),
            );
            assert_eq!(early.stage, TimelockReminderStage::Before { days_left: 1 });
            assert_eq!(early.opens_at_unix, opens_at);
            assert_eq!(early.opens_at_height, None);
            let status = fixture.recovery_path_status().await;
            assert_eq!((status.coins_open, status.coins_waiting), (0, 1));
            assert_eq!(status.next_opening_unix, Some(opens_at));

            // The chain's clock reaches the opening while the wall clock is
            // ten days behind. Counting from the coin's own header time would
            // still leave an hour to go.
            let open = only(
                fixture
                    .remind(&times(opens_at, opens_at + 3_000), opens_at - 864_000)
                    .await
                    .unwrap(),
            );
            assert_eq!(open.stage, TimelockReminderStage::Open);
            let status = fixture.recovery_path_status().await;
            assert_eq!((status.coins_open, status.coins_waiting), (1, 0));
        }

        #[tokio::test]
        async fn an_absolute_time_lock_opens_when_median_time_past_is_above_it() {
            let lock_time: u64 = 1_800_000_000;
            let mut fixture = fixture_with(&format!("after({lock_time})")).await;
            let tip = 5_000;
            set_tip(&mut fixture.wallet, tip);

            // The tip's header time and the wall clock are past the lock
            // time, the median time past is exactly at it: not open yet.
            let at_lock_time = header_times(tip, lock_time, lock_time + 3_000);
            let early = only(
                fixture
                    .remind(&at_lock_time, lock_time + 86_400)
                    .await
                    .unwrap(),
            );
            assert_eq!(early.stage, TimelockReminderStage::Before { days_left: 1 });
            assert!(!early.relative);
            assert_eq!(fixture.recovery_path_status().await.coins_open, 0);

            let above = header_times(tip, lock_time + 1, lock_time + 3_000);
            let open = only(fixture.remind(&above, lock_time - 864_000).await.unwrap());
            assert_eq!(open.stage, TimelockReminderStage::Open);
            assert_eq!(fixture.recovery_path_status().await.coins_open, 1);
        }

        #[tokio::test]
        async fn a_time_lock_is_left_alone_when_block_times_cannot_be_read() {
            let mut fixture = fixture_with("after(1700000000)").await;
            set_tip(&mut fixture.wallet, 5_000);

            // No Electrum client: nothing is decided from another clock.
            let without_client = fixture
                .service
                .check_timelock_reminders(&fixture.wallet, &fixture.checksum, None)
                .await;
            assert!(without_client.is_err());
            // A header missing from the median is an error too.
            let mut incomplete = header_times(5_000, 1_800_000_000, 1_800_000_000);
            incomplete.remove(&4_995);
            assert!(fixture.remind(&incomplete, 1_800_000_000).await.is_err());

            let status = fixture
                .metadata_db
                .get_timelock_path_status(&fixture.checksum)
                .await
                .unwrap();
            assert_eq!(status, None);
            assert!(fixture.events.try_recv().is_err());
        }
    }
}
