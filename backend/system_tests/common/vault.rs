//! A vault wallet for the timelock scenarios: two keys spend it together at
//! any time, and one key alone once a timelock has passed.

#![allow(
    dead_code,
    reason = "each system test binary uses a different subset of the shared harness"
)]
use super::docker_environment::IsolatedTestEnvironment;
use canary::metadata::ProviderType;
use canary::wallet::WalletCreationService;
use miniscript::bitcoin::Network;
use miniscript::{Descriptor, DescriptorPublicKey};
use std::str::FromStr;
use std::time::Duration;

/// Alice's and Bob's account keys, as the harness's own wallets use them.
pub const ALICE: &str = "[805c684b/84h/1h/0h]tpubDDDa5znrsZrYc3yVHe1iGrmsdrfSELKXK9AkkJL9LNQB2FwTbgtZBdVEunSv5qdLADWyTDXcA5scsjGBjPGsrWmxHuanS6nH5iRh3uZ4Uj5";
pub const BOB: &str = "[aeea3541/84h/1h/0h]tpubDDCjkgMuodinFyfhacZPTzffAKtCbuZejpkSMJB673c9ZSsVrq5FnL5rhjFjyCDva5Pka7sn9UDe7xmzpRCNnKNqXbteTnPzLRVNcsvCcpk";

/// A vault that Alice and Bob spend together at any time, and Bob alone once
/// `timelock` has passed.
///
/// Alice's and Bob's account keys from the harness, on derivation branches
/// their own wallets don't use. Bob's recovery key sits on another branch than
/// his cosigning key, since a descriptor may not repeat a key.
pub fn vault_descriptor(timelock: &str) -> String {
    let descriptor = format!(
        "wsh(or_d(multi(2,{ALICE}/<2;3>/*,{BOB}/<2;3>/*),and_v(v:pk({BOB}/<4;5>/*),{timelock})))"
    );
    // Display adds the checksum that wallet creation expects.
    Descriptor::<DescriptorPublicKey>::from_str(&descriptor)
        .expect("valid vault descriptor")
        .to_string()
}

/// The vault's first receive address.
pub fn vault_address(descriptor: &str) -> String {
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

/// Adds the vault wallet with one contact to notify.
pub async fn add_vault(env: &IsolatedTestEnvironment, descriptor: &str) -> String {
    let vault = add_vault_without_contacts(env, descriptor).await;
    add_contact(env, &vault).await;
    vault
}

/// Gives the vault a contact with a webhook, which gets timelock reminders
/// and timelocked spend alerts by default.
pub async fn add_contact(env: &IsolatedTestEnvironment, checksum: &str) {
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

/// Adds the vault wallet and waits for its history import.
pub async fn add_vault_without_contacts(env: &IsolatedTestEnvironment, descriptor: &str) -> String {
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
