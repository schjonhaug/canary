//! Timelock reminders on a regtest chain.
//!
//! A vault wallet can be spent by two keys at any time, or by one key once a
//! timelock has passed.
//!
//! * With a 5,000-block timelock (about 35 days), mining moves the chain
//!   towards the opening: Canary must remind once 30 days before, once 7
//!   days before and once when the path opens, and never twice for the same
//!   stage.
//! * With a timelock at a fixed time, the path must open when the chain's
//!   median time past gets above that time, whatever the latest block's own
//!   time or the server's clock say.
//! * With a path that is already open when the wallet is added, before any
//!   contact exists, the opening must still be announced to a contact added
//!   afterwards, once.
//!
//! The harness runs no notification dispatcher, so the scenarios record each
//! published reminder as delivered themselves, as the dispatcher does when a
//! provider accepts it.

use canary::metadata::{
    ProviderType, TimelockReminderNotification, TimelockReminderStage, TransactionNotification,
};
use canary::wallet::WalletCreationService;
use miniscript::bitcoin::Network;
use miniscript::{Descriptor, DescriptorPublicKey};
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

mod common;
use common::docker_environment::IsolatedTestEnvironment;

/// Blocks until the recovery path opens for a coin.
const RECOVERY_DELAY: u32 = 5000;
/// Blocks in a day at the 10-minute average Canary estimates with.
const BLOCKS_PER_DAY: u32 = 144;
const VAULT_DEPOSIT_SATS: i64 = 50_000_000;

const ALICE: &str = "[805c684b/84h/1h/0h]tpubDDDa5znrsZrYc3yVHe1iGrmsdrfSELKXK9AkkJL9LNQB2FwTbgtZBdVEunSv5qdLADWyTDXcA5scsjGBjPGsrWmxHuanS6nH5iRh3uZ4Uj5";
const BOB: &str = "[aeea3541/84h/1h/0h]tpubDDCjkgMuodinFyfhacZPTzffAKtCbuZejpkSMJB673c9ZSsVrq5FnL5rhjFjyCDva5Pka7sn9UDe7xmzpRCNnKNqXbteTnPzLRVNcsvCcpk";

/// A vault that Alice and Bob spend together at any time, and Bob alone once
/// `timelock` has passed.
///
/// Alice's and Bob's account keys from the harness, on derivation branches
/// their own wallets don't use. Bob's recovery key sits on another branch than
/// his cosigning key, since a descriptor may not repeat a key.
fn vault_descriptor(timelock: &str) -> String {
    let descriptor = format!(
        "wsh(or_d(multi(2,{ALICE}/<2;3>/*,{BOB}/<2;3>/*),and_v(v:pk({BOB}/<4;5>/*),{timelock})))"
    );
    // Display adds the checksum that wallet creation expects.
    Descriptor::<DescriptorPublicKey>::from_str(&descriptor)
        .expect("valid vault descriptor")
        .to_string()
}

/// The vault's first receive address.
fn vault_address(descriptor: &str) -> String {
    let descriptor = Descriptor::<DescriptorPublicKey>::from_str(descriptor).expect("descriptor");
    let receive = descriptor
        .into_single_descriptors()
        .expect("multipath descriptor")
        .remove(0);
    receive
        .at_derivation_index(0)
        .expect("derivable")
        .address(Network::Regtest)
        .expect("address")
        .to_string()
}

/// Adds the vault wallet with one contact to remind.
async fn add_vault(env: &IsolatedTestEnvironment, descriptor: &str) -> String {
    let vault = add_vault_without_contacts(env, descriptor).await;
    add_contact(env, &vault).await;
    vault
}

/// Gives the vault a contact with a webhook, which gets timelock reminders by
/// default.
async fn add_contact(env: &IsolatedTestEnvironment, checksum: &str) {
    env.metadata_db
        .insert_contact_with_notification_methods(
            checksum,
            "Owner",
            vec![(
                ProviderType::Webhook,
                "https://hooks.example.invalid/canary".to_string(),
            )],
        )
        .await
        .expect("add a contact");
}

async fn add_vault_without_contacts(env: &IsolatedTestEnvironment, descriptor: &str) -> String {
    let creation = WalletCreationService::new(
        env.wallet_manager.wallet_dir.clone(),
        env.metadata_db.clone(),
        env.wallet_manager.get_electrum_client().await,
        env.wallet_manager.get_network(),
        env.wallet_manager.clone(),
    );
    let vault = creation
        .create_wallet_non_blocking(
            "Vault",
            descriptor,
            "foss-user",
            true,
            Some("auto"),
            Some("20"),
        )
        .await
        .expect("create vault wallet");

    for _ in 0..60 {
        let ready = env
            .metadata_db
            .get_ready_wallets()
            .await
            .expect("ready wallets");
        if ready.iter().any(|wallet| wallet.checksum == vault.checksum) {
            return vault.checksum;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("vault wallet never became ready");
}

/// Sends 0.5 BTC from Alice to the vault and confirms it.
async fn fund_vault(env: &IsolatedTestEnvironment, descriptor: &str) {
    let address = vault_address(descriptor);
    eprintln!("Alice sends 0.5 BTC to the vault at {address}");
    IsolatedTestEnvironment::bitcoin_cli(
        &format!("test-bitcoin-{}", env.test_id),
        &["-rpcwallet=alice", "sendtoaddress", &address, "0.5"],
    )
    .expect("fund the vault");
    env.mine_blocks(1).await.expect("confirm the deposit");
}

/// A numeric field of bitcoind's `getblockchaininfo`.
fn chain_info(env: &IsolatedTestEnvironment, field: &str) -> u64 {
    let info = IsolatedTestEnvironment::bitcoin_cli(
        &format!("test-bitcoin-{}", env.test_id),
        &["getblockchaininfo"],
    )
    .expect("getblockchaininfo");
    let info: serde_json::Value = serde_json::from_str(&info).expect("chain info is JSON");
    info[field]
        .as_u64()
        .unwrap_or_else(|| panic!("no {field} in {info}"))
}

/// The path that waits for, or can spend, the deposit.
async fn recovery_path_status(
    env: &IsolatedTestEnvironment,
    checksum: &str,
) -> canary::metadata::TimelockPathStatus {
    env.metadata_db
        .get_timelock_path_status(checksum)
        .await
        .expect("path status")
        .expect("status stored by the sync")
        .into_iter()
        .find(|path| path.coins_open + path.coins_waiting == 1)
        .expect("the recovery path covers the deposit")
}

fn block_height(env: &IsolatedTestEnvironment) -> u32 {
    IsolatedTestEnvironment::bitcoin_cli(
        &format!("test-bitcoin-{}", env.test_id),
        &["getblockcount"],
    )
    .expect("getblockcount")
    .trim()
    .parse()
    .expect("block height")
}

/// Mines until the chain tip is `height` and waits for the Electrum server to
/// index it: after thousands of blocks that can take longer than the
/// harness's fixed wait, and a sync would see an older tip.
async fn mine_to(env: &IsolatedTestEnvironment, height: u32) {
    let tip = block_height(env);
    assert!(height > tip, "tip {tip} is already at or past {height}");
    env.mine_blocks(height - tip).await.expect("mine blocks");

    let electrum = env
        .wallet_manager
        .get_electrum_client()
        .await
        .expect("Electrum client");
    for _ in 0..600 {
        if electrum
            .get_current_block_height()
            .await
            .is_ok_and(|indexed| indexed >= height)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("the Electrum server never indexed block {height}");
}

/// Syncs and returns the timelock reminders published for `checksum`, each
/// recorded as delivered to the contacts it was owed to.
async fn sync_reminders(
    env: &mut IsolatedTestEnvironment,
    events: &mut broadcast::Receiver<TransactionNotification>,
    checksum: &str,
) -> Vec<TimelockReminderNotification> {
    env.sync_and_wait_with_retries(3).await.expect("sync");
    let mut reminders = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let TransactionNotification::TimelockReminder(reminder) = event
            && reminder.wallet_checksum == checksum
        {
            reminders.push(reminder);
        }
    }
    for reminder in &reminders {
        let owed = env
            .metadata_db
            .pending_timelock_reminder_methods(&reminder.id)
            .await
            .expect("recipients of the reminder");
        assert!(!owed.is_empty(), "a published reminder has a recipient");
        for method_id in owed {
            env.metadata_db
                .mark_timelock_reminder_delivered(&reminder.id, &method_id)
                .await
                .expect("record the delivery");
        }
    }
    reminders
}

fn assert_single_reminder(
    reminders: &[TimelockReminderNotification],
    expected: TimelockReminderStage,
    relative: bool,
) {
    assert_eq!(
        reminders.len(),
        1,
        "expected one reminder, got {reminders:?}"
    );
    let reminder = &reminders[0];
    assert_eq!(
        format!("{:?}", reminder.stage),
        format!("{expected:?}"),
        "unexpected stage in {reminder:?}"
    );
    assert_eq!(
        reminder.relative, relative,
        "older() is relative, after() is not"
    );
    assert_eq!(reminder.coin_count, 1);
    assert_eq!(reminder.amount_sats, VAULT_DEPOSIT_SATS);
}

/// One coin in a vault: reminders 30 and 7 days before the recovery path
/// opens and when it opens, each sent once.
#[tokio::test]
#[ignore = "requires the Docker regtest environment; run via run-system-tests.sh"]
async fn test_reminds_before_and_when_the_recovery_path_opens() {
    let mut env = IsolatedTestEnvironment::new()
        .await
        .expect("Failed to create test environment");
    let mut events = env.wallet_manager.notification_sender.subscribe();

    let descriptor = vault_descriptor(&format!("older({RECOVERY_DELAY})"));
    let vault = add_vault(&env, &descriptor).await;
    fund_vault(&env, &descriptor).await;
    let confirmed_at = block_height(&env);
    let opens_at = confirmed_at + RECOVERY_DELAY;

    // 4,999 blocks (about 34.7 days) to go: nothing yet.
    assert!(
        sync_reminders(&mut env, &mut events, &vault)
            .await
            .is_empty()
    );
    let recovery = recovery_path_status(&env, &vault).await;
    assert_eq!(recovery.next_opening_height, Some(opens_at));
    assert_eq!(recovery.coins_open, 0);

    // One block before the 30-day mark: still nothing.
    mine_to(&env, opens_at - 1 - 30 * BLOCKS_PER_DAY - 1).await;
    assert!(
        sync_reminders(&mut env, &mut events, &vault)
            .await
            .is_empty()
    );

    // Exactly 30 days before the opening.
    mine_to(&env, opens_at - 1 - 30 * BLOCKS_PER_DAY).await;
    let reminders = sync_reminders(&mut env, &mut events, &vault).await;
    assert_single_reminder(
        &reminders,
        TimelockReminderStage::Before { days_left: 30 },
        true,
    );

    // The same stage is never sent twice.
    assert!(
        sync_reminders(&mut env, &mut events, &vault)
            .await
            .is_empty()
    );

    // 7 days before the opening.
    mine_to(&env, opens_at - 1 - 7 * BLOCKS_PER_DAY).await;
    let reminders = sync_reminders(&mut env, &mut events, &vault).await;
    assert_single_reminder(
        &reminders,
        TimelockReminderStage::Before { days_left: 7 },
        true,
    );

    // The next block can spend the coin through the recovery path.
    mine_to(&env, opens_at - 1).await;
    let reminders = sync_reminders(&mut env, &mut events, &vault).await;
    assert_single_reminder(&reminders, TimelockReminderStage::Open, true);

    assert_eq!(recovery_path_status(&env, &vault).await.coins_open, 1);
    assert!(
        sync_reminders(&mut env, &mut events, &vault)
            .await
            .is_empty()
    );
}

/// A timelock at a fixed time opens when the chain's median time past gets
/// above it: not when a block carries a later time, and not by the server's
/// clock.
#[tokio::test]
#[ignore = "requires the Docker regtest environment; run via run-system-tests.sh"]
async fn test_a_time_lock_opens_on_median_time_past() {
    const HOUR: u64 = 3_600;
    let mut env = IsolatedTestEnvironment::new()
        .await
        .expect("Failed to create test environment");
    let mut events = env.wallet_manager.notification_sender.subscribe();
    let bitcoind = format!("test-bitcoin-{}", env.test_id);

    // Two hours ahead of the chain's clock, which on a fresh regtest chain
    // is about the wall clock.
    let lock_time = chain_info(&env, "mediantime") + 2 * HOUR;
    let descriptor = vault_descriptor(&format!("after({lock_time})"));
    let vault = add_vault(&env, &descriptor).await;
    fund_vault(&env, &descriptor).await;

    // Two hours to go is inside both lead times: one reminder.
    let reminders = sync_reminders(&mut env, &mut events, &vault).await;
    assert_single_reminder(
        &reminders,
        TimelockReminderStage::Before { days_left: 1 },
        false,
    );
    let recovery = recovery_path_status(&env, &vault).await;
    assert_eq!(recovery.coins_open, 0);
    // The median time past has to get above the lock time.
    assert_eq!(recovery.next_opening_unix, Some(lock_time + 1));

    // Blocks stamped an hour past the lock time. After five of them the
    // median of the last eleven is still one of the earlier blocks.
    IsolatedTestEnvironment::bitcoin_cli(
        &bitcoind,
        &["setmocktime", &(lock_time + HOUR).to_string()],
    )
    .expect("setmocktime");
    env.mine_blocks(5).await.expect("mine blocks");
    assert!(chain_info(&env, "time") > lock_time);
    assert!(chain_info(&env, "mediantime") <= lock_time);
    assert!(
        sync_reminders(&mut env, &mut events, &vault)
            .await
            .is_empty(),
        "a later header time alone opens nothing"
    );
    assert_eq!(recovery_path_status(&env, &vault).await.coins_open, 0);

    // The sixth block moves the median above the lock time, while the
    // server's own clock still reads about two hours before it.
    env.mine_blocks(1).await.expect("mine a block");
    assert!(chain_info(&env, "mediantime") > lock_time);
    let wall_clock = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after 1970")
        .as_secs();
    assert!(wall_clock < lock_time);
    let reminders = sync_reminders(&mut env, &mut events, &vault).await;
    assert_single_reminder(&reminders, TimelockReminderStage::Open, false);
    assert_eq!(recovery_path_status(&env, &vault).await.coins_open, 1);
}

/// A wallet added when its recovery path is already open, before any contact
/// is set up: the first sync must not use up the opening alert, and the
/// contact added afterwards gets it once.
#[tokio::test]
#[ignore = "requires the Docker regtest environment; run via run-system-tests.sh"]
async fn test_a_contact_added_after_the_path_opened_gets_the_opening_alert() {
    let mut env = IsolatedTestEnvironment::new()
        .await
        .expect("Failed to create test environment");
    let mut events = env.wallet_manager.notification_sender.subscribe();

    // A timelock at a block height the chain has already reached.
    let descriptor = vault_descriptor(&format!("after({})", block_height(&env)));
    let vault = add_vault_without_contacts(&env, &descriptor).await;
    fund_vault(&env, &descriptor).await;

    // The path is open and nobody is there to be told.
    assert!(
        sync_reminders(&mut env, &mut events, &vault)
            .await
            .is_empty()
    );
    assert_eq!(recovery_path_status(&env, &vault).await.coins_open, 1);
    let recorded = env
        .metadata_db
        .timelock_reminder_deliveries(&vault)
        .await
        .expect("reminder deliveries");
    assert!(recorded.is_empty(), "nothing is used up without a contact");

    // The contact added afterwards is told at the next sync, and only once.
    add_contact(&env, &vault).await;
    let reminders = sync_reminders(&mut env, &mut events, &vault).await;
    assert_single_reminder(&reminders, TimelockReminderStage::Open, false);
    assert!(
        sync_reminders(&mut env, &mut events, &vault)
            .await
            .is_empty()
    );
}

/// The vault descriptor is checked without Docker.
#[test]
fn vault_descriptor_parses_and_derives_a_regtest_address() {
    let descriptor = vault_descriptor(&format!("older({RECOVERY_DELAY})"));
    assert!(descriptor.contains("older(5000)"));
    assert!(vault_address(&descriptor).starts_with("bcrt1q"));
}
