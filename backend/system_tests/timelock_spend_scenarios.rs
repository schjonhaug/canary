//! Spends through a timelocked path on a regtest chain.
//!
//! A vault wallet can be spent by two keys at any time, or by one key once a
//! coin is ten blocks old. Bitcoin Core signs every spend, from a wallet that
//! holds the private keys of one of the two paths only, so the witnesses
//! Canary reads are not made by its own code.
//!
//! * A spend signed by both owners is an ordinary send. A spend through the
//!   recovery path carries that path when it is first seen in the mempool,
//!   again when it confirms, and on the stored transaction.
//! * A recovery spend that confirmed before the wallet was added keeps its
//!   mark through the history import, which announces nothing.

use canary::metadata::{
    TimelockSpend, TimelockSpendPath, TransactionNotification, TransactionWithWallet,
};
use canary::wallet::Timelock;
use miniscript::bitcoin::bip32::Xpub;
use miniscript::bitcoin::{Amount, Denomination};
use serde_json::{Value, json};
use std::str::FromStr;
use tokio::sync::broadcast;

mod common;
use common::docker_environment::IsolatedTestEnvironment;
use common::vault::{ALICE, BOB, add_vault, vault_address, vault_descriptor};

/// Blocks a coin has to be buried under before the recovery path can spend it.
const RECOVERY_DELAY: u16 = 10;
const FEE_SATS: u64 = 10_000;

/// Alice's and Bob's account keys with their private part, as the harness
/// imports them into its own Bitcoin Core wallets.
const ALICE_SIGNER: &str = "tprv8ZgxMBicQKsPe6D3wxZPHxy7JEMBwjxiimYXSvM8aRaqZmDvU7Jec5c8aSB8rCzFmAP6aEjPhUmiXm2KB7XUzkApX2prmDHcQsUQY5DsxJw/84h/1h/0h";
const BOB_SIGNER: &str = "tprv8ZgxMBicQKsPd3nsWkJrKQgXk22UnGFHFPDWNCeTjvzeY9LjRYdi3RNX1NfkCwj4mD1YTsNPCCtGPTTQkxn14oLKNg6vuVkChn55qa5rC7K/84h/1h/0h";

/// Bitcoin Core wallet that signs with both owners' keys.
const OWNERS: &str = "vault-owners";
/// Bitcoin Core wallet that signs with the recovery key only.
const RECOVERY: &str = "vault-recovery";

/// A confirmed deposit in the vault.
struct Coin {
    txid: String,
    vout: u64,
    sats: u64,
}

fn bitcoin_cli(env: &IsolatedTestEnvironment, args: &[&str]) -> String {
    IsolatedTestEnvironment::bitcoin_cli(&format!("test-bitcoin-{}", env.test_id), args)
        .unwrap_or_else(|error| panic!("bitcoin-cli {args:?}: {error}"))
        .trim()
        .to_string()
}

fn bitcoin_cli_json(env: &IsolatedTestEnvironment, args: &[&str]) -> Value {
    let output = bitcoin_cli(env, args);
    serde_json::from_str(&output).unwrap_or_else(|_| panic!("bitcoin-cli {args:?}: {output}"))
}

fn btc(sats: u64) -> String {
    Amount::from_sat(sats).to_string_in(Denomination::Bitcoin)
}

/// Creates the two Bitcoin Core wallets that can sign for the vault's receive
/// addresses: one through the owners' path, one through the recovery path.
fn add_signers(env: &IsolatedTestEnvironment) {
    let timelock = format!("older({RECOVERY_DELAY})");
    let signers = [
        (
            OWNERS,
            format!(
                "wsh(or_d(multi(2,{ALICE_SIGNER}/2/*,{BOB_SIGNER}/2/*),and_v(v:pk({BOB}/4/*),{timelock})))"
            ),
        ),
        (
            RECOVERY,
            format!(
                "wsh(or_d(multi(2,{ALICE}/2/*,{BOB}/2/*),and_v(v:pk({BOB_SIGNER}/4/*),{timelock})))"
            ),
        ),
    ];
    for (wallet, descriptor) in signers {
        bitcoin_cli(
            env,
            &[
                "-named",
                "createwallet",
                &format!("wallet_name={wallet}"),
                "blank=true",
            ],
        );
        let checksum = bitcoin_cli_json(env, &["getdescriptorinfo", &descriptor])["checksum"]
            .as_str()
            .expect("descriptor checksum")
            .to_string();
        let import = json!([{
            "desc": format!("{descriptor}#{checksum}"),
            "timestamp": "now",
            "range": [0, 20],
        }]);
        let imported = bitcoin_cli_json(
            env,
            &[
                &format!("-rpcwallet={wallet}"),
                "importdescriptors",
                &import.to_string(),
            ],
        );
        assert_eq!(imported[0]["success"], true, "{wallet}: {imported}");
    }
}

/// Sends `sats` from Alice to the vault.
fn deposit(env: &IsolatedTestEnvironment, address: &str, sats: u64) -> Coin {
    let txid = bitcoin_cli(
        env,
        &["-rpcwallet=alice", "sendtoaddress", address, &btc(sats)],
    );
    let transaction = bitcoin_cli_json(env, &["getrawtransaction", &txid, "true"]);
    let vout = transaction["vout"]
        .as_array()
        .expect("outputs")
        .iter()
        .find(|output| output["scriptPubKey"]["address"] == address)
        .and_then(|output| output["n"].as_u64())
        .expect("the deposit pays the vault");
    Coin { txid, vout, sats }
}

/// Spends `coin` to an address Canary does not watch, signed by the Bitcoin
/// Core wallet `signer`, and returns the transaction id.
///
/// With `sequence`, the input states how many blocks old the coin is, as the
/// recovery path asks.
fn spend(
    env: &IsolatedTestEnvironment,
    signer: &str,
    coin: &Coin,
    sequence: Option<u32>,
) -> String {
    let destination = bitcoin_cli(env, &["-rpcwallet=miner", "getnewaddress"]);
    let mut input = json!({ "txid": coin.txid, "vout": coin.vout });
    if let Some(sequence) = sequence {
        input["sequence"] = json!(sequence);
    }
    let outputs = json!([{ destination: btc(coin.sats - FEE_SATS) }]);
    let unsigned = bitcoin_cli(
        env,
        &[
            "createpsbt",
            &json!([input]).to_string(),
            &outputs.to_string(),
        ],
    );
    let signed = bitcoin_cli_json(
        env,
        &[
            &format!("-rpcwallet={signer}"),
            "walletprocesspsbt",
            &unsigned,
        ],
    );
    let signed = signed["psbt"].as_str().expect("processed PSBT");
    let finalized = bitcoin_cli_json(env, &["finalizepsbt", signed]);
    assert_eq!(
        finalized["complete"], true,
        "{signer} cannot sign this spend alone: {finalized}"
    );
    let transaction = finalized["hex"].as_str().expect("signed transaction");
    bitcoin_cli(env, &["sendrawtransaction", transaction])
}

/// Syncs and returns the transaction events published for the vault.
async fn sync_vault_events(
    env: &mut IsolatedTestEnvironment,
    events: &mut broadcast::Receiver<TransactionNotification>,
    vault: &str,
    confirmations_expected: bool,
) -> Vec<TransactionNotification> {
    if confirmations_expected {
        env.sync_and_wait_with_retries(3).await.expect("sync");
    } else {
        env.sync_and_wait().await.expect("sync");
    }
    let mut published = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let TransactionNotification::Pending(transaction)
        | TransactionNotification::Confirmed(transaction) = &event
            && transaction.wallet_checksum == vault
        {
            published.push(event);
        }
    }
    published
}

/// The one event published for `txid`, and whether it is the confirmation.
fn event_for<'a>(
    events: &'a [TransactionNotification],
    txid: &str,
) -> (&'a TransactionNotification, bool) {
    let mut matching = events.iter().filter_map(|event| match event {
        TransactionNotification::Pending(transaction) if transaction.txid == txid => {
            Some((event, false))
        }
        TransactionNotification::Confirmed(transaction) if transaction.txid == txid => {
            Some((event, true))
        }
        _ => None,
    });
    let found = matching
        .next()
        .unwrap_or_else(|| panic!("no event for {txid} in {events:?}"));
    assert!(
        matching.next().is_none(),
        "more than one event for {txid} in {events:?}"
    );
    found
}

async fn stored_transaction(
    env: &IsolatedTestEnvironment,
    vault: &str,
    txid: &str,
) -> TransactionWithWallet {
    env.get_wallet_transactions(vault)
        .await
        .expect("vault transactions")
        .into_iter()
        .find(|transaction| transaction.txid == txid)
        .unwrap_or_else(|| panic!("{txid} is not stored for the vault"))
}

/// Bob's key as the vault's spending paths show it. Canary drops key origins
/// when a wallet is added, so that is the fingerprint of the account key
/// itself.
fn bob_fingerprint() -> String {
    let (_origin, account_key) = BOB.split_once(']').expect("key origin");
    Xpub::from_str(account_key)
        .expect("account key")
        .fingerprint()
        .to_string()
}

/// What Canary has to report for a spend signed by the recovery key: the
/// vault's one timelocked path, by the id its spending paths list it under.
async fn recovery_spend(env: &IsolatedTestEnvironment, vault: &str) -> TimelockSpend {
    let mut timelocked_paths = env
        .metadata_db
        .get_timelock_path_status(vault)
        .await
        .expect("path status")
        .expect("status stored by the sync");
    assert_eq!(timelocked_paths.len(), 1, "{timelocked_paths:?}");
    TimelockSpend {
        paths: vec![TimelockSpendPath {
            path_id: Some(timelocked_paths.remove(0).path_id),
            signers: Some(bob_fingerprint()),
            timelocks: vec![Timelock::RelativeBlocks {
                blocks: RECOVERY_DELAY,
            }],
        }],
    }
}

/// Two coins in a vault whose recovery path is open: the owners spend one,
/// the recovery key the other. Only the second is a timelocked spend, in the
/// mempool, at confirmation and in the stored history.
#[tokio::test]
#[ignore = "requires the Docker regtest environment; run via run-system-tests.sh"]
async fn test_a_recovery_spend_is_told_apart_from_an_owner_spend() {
    let mut env = IsolatedTestEnvironment::new()
        .await
        .expect("Failed to create test environment");
    let mut events = env.wallet_manager.notification_sender.subscribe();
    add_signers(&env);

    let descriptor = vault_descriptor(&format!("older({RECOVERY_DELAY})"));
    let vault = add_vault(&env, &descriptor).await;
    let address = vault_address(&descriptor);
    let owners_coin = deposit(&env, &address, 50_000_000);
    let recovery_coin = deposit(&env, &address, 30_000_000);
    // The block that confirms the deposits and nine more: the next block can
    // spend them through the recovery path.
    env.mine_blocks(RECOVERY_DELAY.into())
        .await
        .expect("mine blocks");
    let deposits = sync_vault_events(&mut env, &mut events, &vault, true).await;
    assert!(
        deposits
            .iter()
            .all(|event| event.timelock_spend().is_none()),
        "a deposit spends nothing: {deposits:?}"
    );
    let recovery_spend = recovery_spend(&env, &vault).await;

    eprintln!("Both owners spend the first coin");
    let owners_txid = spend(&env, OWNERS, &owners_coin, None);
    let seen = sync_vault_events(&mut env, &mut events, &vault, false).await;
    let (event, confirmed) = event_for(&seen, &owners_txid);
    assert!(!confirmed);
    assert_eq!(event.timelock_spend(), None);

    eprintln!("The recovery key spends the second coin");
    let recovery_txid = spend(&env, RECOVERY, &recovery_coin, Some(RECOVERY_DELAY.into()));
    let seen = sync_vault_events(&mut env, &mut events, &vault, false).await;
    let (event, confirmed) = event_for(&seen, &recovery_txid);
    assert!(!confirmed);
    assert_eq!(event.timelock_spend(), Some(&recovery_spend));
    assert_eq!(
        stored_transaction(&env, &vault, &recovery_txid)
            .await
            .timelock_spend,
        Some(recovery_spend.clone())
    );

    eprintln!("Both spends confirm");
    env.mine_blocks(1).await.expect("mine a block");
    let seen = sync_vault_events(&mut env, &mut events, &vault, true).await;
    let (event, confirmed) = event_for(&seen, &owners_txid);
    assert!(confirmed);
    assert_eq!(event.timelock_spend(), None);
    let (event, confirmed) = event_for(&seen, &recovery_txid);
    assert!(confirmed);
    assert_eq!(event.timelock_spend(), Some(&recovery_spend));

    let stored = stored_transaction(&env, &vault, &owners_txid).await;
    assert!(stored.block_height.is_some());
    assert_eq!(stored.timelock_spend, None);
    let stored = stored_transaction(&env, &vault, &recovery_txid).await;
    assert!(stored.block_height.is_some());
    assert_eq!(stored.timelock_spend, Some(recovery_spend));
}

/// A vault added after its coin was spent through the recovery path: the
/// history import marks the old spend, and nobody is alerted about it.
#[tokio::test]
#[ignore = "requires the Docker regtest environment; run via run-system-tests.sh"]
async fn test_a_recovery_spend_from_before_the_wallet_was_added_is_marked_silently() {
    let mut env = IsolatedTestEnvironment::new()
        .await
        .expect("Failed to create test environment");
    add_signers(&env);

    let descriptor = vault_descriptor(&format!("older({RECOVERY_DELAY})"));
    let coin = deposit(&env, &vault_address(&descriptor), 50_000_000);
    env.mine_blocks(RECOVERY_DELAY.into())
        .await
        .expect("mine blocks");
    let recovery_txid = spend(&env, RECOVERY, &coin, Some(RECOVERY_DELAY.into()));
    env.mine_blocks(1).await.expect("mine a block");

    let mut events = env.wallet_manager.notification_sender.subscribe();
    let vault = add_vault(&env, &descriptor).await;
    let seen = sync_vault_events(&mut env, &mut events, &vault, true).await;
    assert!(seen.is_empty(), "history is imported silently: {seen:?}");

    let stored = stored_transaction(&env, &vault, &recovery_txid).await;
    assert!(stored.block_height.is_some());
    assert_eq!(
        stored.timelock_spend,
        Some(recovery_spend(&env, &vault).await)
    );
}
