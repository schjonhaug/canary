//! Timelock reminders on a regtest chain.
//!
//! A vault wallet can be spent by two keys at any time, or by one key once a
//! coin is 5,000 blocks old (about 35 days). After a coin arrives, mining
//! moves the chain towards that opening: Canary must remind once 30 days
//! before, once 7 days before and once when the path opens, and never twice
//! for the same stage.

use canary::metadata::{
    TimelockReminderNotification, TimelockReminderStage, TransactionNotification,
};
use canary::wallet::WalletCreationService;
use miniscript::bitcoin::Network;
use miniscript::{Descriptor, DescriptorPublicKey};
use std::str::FromStr;
use std::time::Duration;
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

/// Alice's and Bob's account keys from the harness, on derivation branches
/// their own wallets don't use. Bob's recovery key sits on another branch than
/// his cosigning key, since a descriptor may not repeat a key.
fn vault_descriptor() -> String {
    let descriptor = format!(
        "wsh(or_d(multi(2,{ALICE}/<2;3>/*,{BOB}/<2;3>/*),and_v(v:pk({BOB}/<4;5>/*),older({RECOVERY_DELAY}))))"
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

async fn add_vault(env: &IsolatedTestEnvironment, descriptor: &str) -> String {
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

/// Mines until the chain tip is `height`.
async fn mine_to(env: &IsolatedTestEnvironment, height: u32) {
    let tip = block_height(env);
    assert!(height > tip, "tip {tip} is already at or past {height}");
    env.mine_blocks(height - tip).await.expect("mine blocks");
}

/// Syncs and returns the timelock reminders sent for `checksum`.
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
    reminders
}

fn assert_single_reminder(
    reminders: &[TimelockReminderNotification],
    expected: TimelockReminderStage,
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
    assert!(reminder.relative, "older() is a relative timelock");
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

    let descriptor = vault_descriptor();
    let vault = add_vault(&env, &descriptor).await;
    let address = vault_address(&descriptor);
    eprintln!("Alice sends 0.5 BTC to the vault at {address}");
    IsolatedTestEnvironment::bitcoin_cli(
        &format!("test-bitcoin-{}", env.test_id),
        &["-rpcwallet=alice", "sendtoaddress", &address, "0.5"],
    )
    .expect("fund the vault");
    env.mine_blocks(1).await.expect("confirm the deposit");
    let confirmed_at = block_height(&env);
    let opens_at = confirmed_at + RECOVERY_DELAY;

    // 4,999 blocks (about 34.7 days) to go: nothing yet.
    assert!(
        sync_reminders(&mut env, &mut events, &vault)
            .await
            .is_empty()
    );
    let status = env
        .metadata_db
        .get_timelock_path_status(&vault)
        .await
        .expect("path status")
        .expect("status stored by the sync");
    let recovery = status
        .iter()
        .find(|path| path.coins_waiting == 1)
        .expect("the recovery path waits for the deposit");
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
    assert_single_reminder(&reminders, TimelockReminderStage::Before { days_left: 30 });

    // The same stage is never sent twice.
    assert!(
        sync_reminders(&mut env, &mut events, &vault)
            .await
            .is_empty()
    );

    // 7 days before the opening.
    mine_to(&env, opens_at - 1 - 7 * BLOCKS_PER_DAY).await;
    let reminders = sync_reminders(&mut env, &mut events, &vault).await;
    assert_single_reminder(&reminders, TimelockReminderStage::Before { days_left: 7 });

    // The next block can spend the coin through the recovery path.
    mine_to(&env, opens_at - 1).await;
    let reminders = sync_reminders(&mut env, &mut events, &vault).await;
    assert_single_reminder(&reminders, TimelockReminderStage::Open);

    let status = env
        .metadata_db
        .get_timelock_path_status(&vault)
        .await
        .expect("path status")
        .expect("status stored by the sync");
    assert!(
        status.iter().any(|path| path.coins_open == 1),
        "the recovery path is open for the deposit: {status:?}"
    );
    assert!(
        sync_reminders(&mut env, &mut events, &vault)
            .await
            .is_empty()
    );
}

/// The vault descriptor is checked without Docker.
#[test]
fn vault_descriptor_parses_and_derives_a_regtest_address() {
    let descriptor = vault_descriptor();
    assert!(descriptor.contains("older(5000)"));
    assert!(vault_address(&descriptor).starts_with("bcrt1q"));
}
