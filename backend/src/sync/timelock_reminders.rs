//! Timelock reminders: after each descriptor sync, finds unspent coins whose
//! timelocked spending path reached a new reminder stage and publishes one
//! reminder per wallet covering all of them.
//!
//! Stages are the wallet's lead times in days plus the opening itself. Every
//! absolute timelock is watched; relative timelocks only from 30 days, so short
//! routine delays do not cause reminders. Each coin, path and stage is
//! reminded at most once, and records go away when the coin is spent.

use super::{WalletSyncService, current_unix_timestamp_or};
use crate::metadata::{
    TimelockReminderKey, TimelockReminderNotification, TimelockReminderStage,
    TransactionNotification,
};
use crate::utils::amount::sats_to_i64;
use crate::wallet::spending_paths::{
    AVERAGE_BLOCK_SECS, ChainNow, CoinPosition, Opening, RELATIVE_TIME_UNIT_SECS, SpendingPath,
    Timelock, path_opening, spending_paths,
};
use anyhow::Result;
use bdk_wallet::chain::ChainPosition;
use bdk_wallet::{KeychainKind, PersistedWallet, rusqlite::Connection};
use std::collections::{BTreeMap, HashMap, HashSet};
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

/// The watched timelocked paths of a descriptor, or none when the descriptor
/// has no such path or its policy cannot be listed.
fn watched_paths(descriptor: &str) -> Vec<SpendingPath> {
    match spending_paths(descriptor) {
        Ok(paths) => paths
            .into_iter()
            .filter(|path| path.timelock.is_some_and(is_watched))
            .collect(),
        Err(error) => {
            debug!("Skipping timelock reminders: {error}");
            Vec::new()
        }
    }
}

/// One unspent coin with the watched timelocked paths of its descriptor.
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
    /// recorded together, so a skipped earlier stage never fires later.
    pub keys: Vec<TimelockReminderKey>,
    pub outpoint: String,
    pub amount_sats: i64,
    pub relative: bool,
    pub opening: Opening,
    /// Exact for time-based openings, estimated for block heights.
    pub opens_at_unix: u64,
    pub open: bool,
}

impl ReachedStage {
    /// The stage a reminder for this coin and path would announce.
    fn headline(&self) -> Option<&TimelockReminderKey> {
        self.keys.last()
    }
}

/// The reminder stages each coin and path has reached at `now`.
///
/// `lead_days` are the wallet's lead times, largest first. A stage is reached
/// when the opening is at most that many days away; stage 0 is the opening.
/// Unconfirmed coins have not started their relative timelocks and are skipped.
pub(crate) fn reached_stages(
    coins: &[WatchedCoin<'_>],
    lead_days: &[u16],
    now: ChainNow,
) -> Vec<ReachedStage> {
    let mut reached = Vec::new();
    for coin in coins {
        for path in coin.paths {
            let Some(timelock) = path.timelock else {
                continue;
            };
            let opening = path_opening(timelock, coin.position);
            let Some(opens_at_unix) = opening.estimated_unix_time(now) else {
                continue;
            };
            let open = opening.is_open(now);
            let remaining = opens_at_unix.saturating_sub(now.unix_time);
            let key = |stage_days: u16| TimelockReminderKey {
                outpoint: coin.outpoint.clone(),
                path_id: path.id.clone(),
                stage_days,
            };
            let mut keys: Vec<TimelockReminderKey> = lead_days
                .iter()
                .filter(|days| open || remaining <= u64::from(**days) * DAY_SECS)
                .map(|days| key(*days))
                .collect();
            if open {
                keys.push(key(0));
            }
            if keys.is_empty() {
                continue;
            }
            reached.push(ReachedStage {
                keys,
                outpoint: coin.outpoint.clone(),
                amount_sats: coin.amount_sats,
                relative: timelock.is_relative(),
                opening,
                opens_at_unix,
                open,
            });
        }
    }
    reached
}

/// One reminder for the wallet covering `due`, announced at the earliest
/// opening among them. `None` when nothing is due.
pub(crate) fn build_reminder(
    wallet_checksum: &str,
    due: &[&ReachedStage],
    now: ChainNow,
) -> Option<TimelockReminderNotification> {
    let earliest = due.iter().min_by_key(|stage| stage.opens_at_unix)?;
    let stage = if earliest.open {
        TimelockReminderStage::Open
    } else {
        let remaining = earliest.opens_at_unix.saturating_sub(now.unix_time);
        let days_left = remaining.div_ceil(DAY_SECS).max(1);
        TimelockReminderStage::Before {
            days_left: u16::try_from(days_left).unwrap_or(u16::MAX),
        }
    };
    let coins: BTreeMap<&str, i64> = due
        .iter()
        .map(|stage| (stage.outpoint.as_str(), stage.amount_sats))
        .collect();
    Some(TimelockReminderNotification {
        id: uuid::Uuid::new_v4().to_string(),
        wallet_checksum: wallet_checksum.to_string(),
        stage,
        relative: earliest.relative,
        coin_count: coins.len(),
        amount_sats: coins.values().copied().fold(0, i64::saturating_add),
        opens_at_unix: earliest.opens_at_unix,
        opens_at_height: match earliest.opening {
            Opening::Height { height } => Some(height),
            Opening::Time { .. } | Opening::NotStarted => None,
        },
    })
}

impl WalletSyncService {
    /// Publishes the wallet's timelock reminder when coins reached a new
    /// stage, and forgets reminders for spent coins. Returns the reminder.
    pub(crate) async fn check_timelock_reminders(
        &self,
        wallet: &PersistedWallet<Connection>,
        wallet_checksum: &str,
    ) -> Result<Option<TimelockReminderNotification>> {
        let paths_by_keychain: HashMap<KeychainKind, Vec<SpendingPath>> = wallet
            .keychains()
            .map(|(keychain, descriptor)| (keychain, watched_paths(&descriptor.to_string())))
            .filter(|(_, paths)| !paths.is_empty())
            .collect();
        if paths_by_keychain.is_empty() {
            return Ok(None);
        }
        let settings = self
            .metadata_db
            .get_timelock_reminder_settings(wallet_checksum)
            .await?;
        if !settings.enabled {
            return Ok(None);
        }
        let now = ChainNow {
            tip_height: wallet.latest_checkpoint().height(),
            unix_time: current_unix_timestamp_or(0, "timelock reminders"),
        };

        let unspent: Vec<_> = wallet.list_unspent().collect();
        let coins: Vec<WatchedCoin<'_>> = unspent
            .iter()
            .filter_map(|output| {
                let paths = paths_by_keychain.get(&output.keychain)?;
                let position = match output.chain_position {
                    ChainPosition::Confirmed { anchor, .. } => CoinPosition::Confirmed {
                        height: anchor.block_id.height,
                        time: anchor.confirmation_time,
                    },
                    ChainPosition::Unconfirmed { .. } => CoinPosition::Unconfirmed,
                };
                Some(WatchedCoin {
                    outpoint: output.outpoint.to_string(),
                    amount_sats: sats_to_i64(output.txout.value.to_sat()),
                    position,
                    paths,
                })
            })
            .collect();

        let sent = self
            .metadata_db
            .sent_timelock_reminders(wallet_checksum)
            .await?;
        let live: HashSet<String> = unspent
            .iter()
            .map(|output| output.outpoint.to_string())
            .collect();
        if sent.iter().any(|key| !live.contains(&key.outpoint)) {
            self.metadata_db
                .prune_timelock_reminders(wallet_checksum, live.into_iter().collect())
                .await?;
        }

        let reached: Vec<ReachedStage> = reached_stages(&coins, &settings.lead_days, now)
            .into_iter()
            .filter(|stage| stage.headline().is_some_and(|key| !sent.contains(key)))
            .collect();
        let to_claim: Vec<TimelockReminderKey> = reached
            .iter()
            .flat_map(|stage| {
                stage
                    .keys
                    .iter()
                    .filter(|key| !sent.contains(*key))
                    .cloned()
            })
            .collect();
        let claimed: HashSet<TimelockReminderKey> = self
            .metadata_db
            .claim_timelock_reminders(wallet_checksum, to_claim)
            .await?
            .into_iter()
            .collect();
        let due: Vec<&ReachedStage> = reached
            .iter()
            .filter(|stage| stage.headline().is_some_and(|key| claimed.contains(key)))
            .collect();

        let Some(reminder) = build_reminder(wallet_checksum, &due, now) else {
            return Ok(None);
        };
        info!(
            "[{}] Timelock reminder due: {:?} for {} coin(s)",
            wallet_checksum, reminder.stage, reminder.coin_count
        );
        if let Err(e) = self
            .notification_sender
            .send(TransactionNotification::TimelockReminder(reminder.clone()))
        {
            warn!(
                "[{}] Failed to send timelock reminder via broadcast: {}",
                wallet_checksum, e
            );
        }
        Ok(Some(reminder))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn now(tip_height: u32) -> ChainNow {
        ChainNow {
            tip_height,
            unix_time: NOW,
        }
    }

    fn path(id: &str, timelock: Timelock) -> SpendingPath {
        SpendingPath {
            id: id.to_string(),
            signers: "aabbccdd".to_string(),
            fingerprints: vec!["aabbccdd".to_string()],
            min_signatures: Some(1),
            timelock: Some(timelock),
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
            position: CoinPosition::Confirmed { height, time: NOW },
            paths,
        }
    }

    fn stages(reached: &ReachedStage) -> Vec<u16> {
        reached.keys.iter().map(|key| key.stage_days).collect()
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

        assert!(reached_stages(&coins, &[30, 7], now(blocks_before(31))).is_empty());

        let at_30 = reached_stages(&coins, &[30, 7], now(blocks_before(30)));
        assert_eq!(stages(&at_30[0]), vec![30]);
        assert!(!at_30[0].open);

        let at_7 = reached_stages(&coins, &[30, 7], now(blocks_before(7)));
        assert_eq!(stages(&at_7[0]), vec![30, 7]);

        let open = reached_stages(&coins, &[30, 7], now(152_559));
        assert_eq!(stages(&open[0]), vec![30, 7, 0]);
        assert!(open[0].open);
        assert_eq!(open[0].opening, Opening::Height { height: 152_560 });
    }

    #[test]
    fn unconfirmed_coins_have_not_started_their_countdown() {
        let paths = [path("vault", Timelock::RelativeBlocks { blocks: 4_320 })];
        let coins = [WatchedCoin {
            position: CoinPosition::Unconfirmed,
            ..coin("a:0", 1, 0, &paths)
        }];
        assert!(reached_stages(&coins, &[30, 7], now(900_000)).is_empty());
    }

    #[test]
    fn one_reminder_covers_every_due_coin_at_the_earliest_opening() {
        let paths = [path("vault", Timelock::RelativeBlocks { blocks: 4_320 })];
        // Coin a opens in 5 days, coin b in 7 days.
        let tip = 200_000;
        let coins = [
            coin("a:0", 30_000, tip + 1 - 4_320 + 5 * 144, &paths),
            coin("b:1", 20_000, tip + 1 - 4_320 + 7 * 144, &paths),
        ];
        let reached = reached_stages(&coins, &[30, 7], now(tip));
        let due: Vec<&ReachedStage> = reached.iter().collect();
        let reminder = build_reminder("wallet", &due, now(tip)).unwrap();

        assert_eq!(
            reminder.stage,
            TimelockReminderStage::Before { days_left: 5 }
        );
        assert!(reminder.relative);
        assert_eq!(reminder.coin_count, 2);
        assert_eq!(reminder.amount_sats, 50_000);
        assert_eq!(reminder.opens_at_height, Some(tip + 1 + 5 * 144));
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
        let reached = reached_stages(&coins, &[30, 7], now(110_000));
        let due: Vec<&ReachedStage> = reached.iter().collect();
        let reminder = build_reminder("wallet", &due, now(110_000)).unwrap();

        assert_eq!(reminder.stage, TimelockReminderStage::Open);
        assert!(reminder.relative);
        // Both paths cover the same coin, which counts once.
        assert_eq!(reminder.coin_count, 1);
        assert_eq!(reminder.amount_sats, 10_000);
    }

    #[test]
    fn absolute_time_reminders_use_the_exact_date() {
        let opens = NOW + 2 * DAY_SECS + 60;
        let paths = [path(
            "inheritance",
            Timelock::AbsoluteTime {
                unix_time: u32::try_from(opens).unwrap(),
            },
        )];
        let coins = [coin("a:0", 1_000, 1, &paths)];
        let reached = reached_stages(&coins, &[30, 7], now(800_000));
        assert_eq!(stages(&reached[0]), vec![30, 7]);
        let due: Vec<&ReachedStage> = reached.iter().collect();
        let reminder = build_reminder("wallet", &due, now(800_000)).unwrap();
        assert_eq!(
            reminder.stage,
            TimelockReminderStage::Before { days_left: 3 }
        );
        assert!(!reminder.relative);
        assert_eq!(reminder.opens_at_unix, opens);
        assert_eq!(reminder.opens_at_height, None);
    }

    #[test]
    fn nothing_due_builds_no_reminder() {
        assert!(build_reminder("wallet", &[], now(1)).is_none());
    }

    mod with_wallet {
        use super::super::*;
        use crate::config::{AppConfig, NetworkConfig, OperatingMode};
        use crate::metadata::{MetadataDb, TimelockReminderSettings};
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
        use std::sync::Arc;
        use tokio::sync::broadcast;

        const CONFIRMED_AT: u32 = 100;
        /// About 60 days of blocks.
        const DELAY: u32 = 8_640;

        fn xpub(seed: u8) -> String {
            let master = Xpriv::new_master(Network::Testnet, &[seed; 32]).unwrap();
            Xpub::from_priv(&Secp256k1::new(), &master).to_string()
        }

        /// A vault: the owner spends any time, a recovery key after `DELAY` blocks.
        fn vault_descriptor(branch: u8) -> String {
            format!(
                "wsh(or_d(pk({}/{branch}/*),and_v(v:pk({}/{branch}/*),older({DELAY}))))",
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
                    confirmation_time: 1_700_000_000,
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

        struct Fixture {
            service: WalletSyncService,
            metadata_db: MetadataDb,
            wallet: PersistedWallet<Connection>,
            checksum: String,
            events: broadcast::Receiver<TransactionNotification>,
            _directory: tempfile::TempDir,
        }

        async fn fixture() -> Fixture {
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
            let db_path = directory.path().join("metadata.sqlite");
            let metadata_db = MetadataDb::new(db_path.to_str().unwrap(), &config)
                .await
                .unwrap();
            let checksum = metadata_db
                .insert_wallet("Vault", &vault_descriptor(0), "foss-user")
                .await
                .unwrap();
            let (sender, events) = broadcast::channel(8);
            let service = WalletSyncService::new(metadata_db.clone(), sender, config);

            let mut conn = Connection::open_in_memory().unwrap();
            let mut wallet = Wallet::create(vault_descriptor(0), vault_descriptor(1))
                .network(Network::Regtest)
                .create_wallet(&mut conn)
                .unwrap();
            receive_coin(&mut wallet);
            Fixture {
                service,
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

            // 31 days before the opening: nothing yet.
            set_tip(&mut fixture.wallet, opens_at - 1 - 31 * 144);
            let early = fixture
                .service
                .check_timelock_reminders(&fixture.wallet, &fixture.checksum)
                .await
                .unwrap();
            assert!(early.is_none());

            // 7 days before: one reminder, which also covers the 30-day stage.
            set_tip(&mut fixture.wallet, opens_at - 1 - 7 * 144);
            let reminder = fixture
                .service
                .check_timelock_reminders(&fixture.wallet, &fixture.checksum)
                .await
                .unwrap()
                .expect("a reminder 7 days before the opening");
            assert_eq!(
                reminder.stage,
                TimelockReminderStage::Before { days_left: 7 }
            );
            assert!(reminder.relative);
            assert_eq!(reminder.coin_count, 1);
            assert_eq!(reminder.amount_sats, 50_000);
            assert_eq!(reminder.opens_at_height, Some(opens_at));
            let TransactionNotification::TimelockReminder(published) =
                fixture.events.try_recv().unwrap()
            else {
                panic!("expected a timelock reminder");
            };
            assert_eq!(published.id, reminder.id);

            // The next sync sends nothing new.
            let again = fixture
                .service
                .check_timelock_reminders(&fixture.wallet, &fixture.checksum)
                .await
                .unwrap();
            assert!(again.is_none());
            assert!(fixture.events.try_recv().is_err());

            // The opening gets its own reminder.
            set_tip(&mut fixture.wallet, opens_at - 1);
            let open = fixture
                .service
                .check_timelock_reminders(&fixture.wallet, &fixture.checksum)
                .await
                .unwrap()
                .expect("a reminder at the opening");
            assert_eq!(open.stage, TimelockReminderStage::Open);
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
                .check_timelock_reminders(&fixture.wallet, &fixture.checksum)
                .await
                .unwrap();
            assert!(reminder.is_none());
            assert!(fixture.events.try_recv().is_err());
        }
    }
}
