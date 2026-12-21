//! Finds the transactions that spent a wallet's coins through a timelocked
//! spending path, so they are stored and announced apart from ordinary spends.

use crate::metadata::{TimelockSpend, TimelockSpendPath};
use crate::wallet::spent_paths::TimelockedPaths;
use bdk_wallet::bitcoin::Transaction as BitcoinTransaction;
use bdk_wallet::{KeychainKind, PersistedWallet, rusqlite::Connection};
use std::collections::HashMap;
use tracing::warn;

/// The timelocked spending paths of a wallet's keychains, for checking how
/// its coins were spent.
pub(super) struct TimelockSpendDetector {
    paths_by_keychain: HashMap<KeychainKind, TimelockedPaths>,
}

impl TimelockSpendDetector {
    /// Reads the wallet's descriptors. `None` when no keychain has a
    /// timelocked path, as for most wallets: nothing is checked for them.
    pub(super) fn read(wallet: &PersistedWallet<Connection>) -> Option<Self> {
        let paths_by_keychain: HashMap<KeychainKind, TimelockedPaths> = wallet
            .keychains()
            .filter_map(|(keychain, descriptor)| {
                Some((keychain, TimelockedPaths::new(&descriptor.to_string())?))
            })
            .collect();
        (!paths_by_keychain.is_empty()).then_some(Self { paths_by_keychain })
    }

    /// The timelocked paths `transaction` spent the wallet's coins through,
    /// each once. `None` when it spent through none, which is the case for
    /// every transaction on the wallet's normal path and for those that only
    /// pay the wallet.
    ///
    /// An input whose spend cannot be read counts as a timelocked spend with
    /// no path and no timelock. A standard transaction is always readable.
    /// One that is not, such as a signature with a non-standard hash type
    /// that a miner included directly, could otherwise take a recovery path
    /// and be announced as an ordinary spend.
    pub(super) fn timelock_spend(
        &self,
        wallet: &PersistedWallet<Connection>,
        wallet_checksum: &str,
        transaction: &BitcoinTransaction,
    ) -> Option<TimelockSpend> {
        let mut paths: Vec<TimelockSpendPath> = Vec::new();
        for (input_index, input) in transaction.input.iter().enumerate() {
            let Some(coin) = wallet.tx_graph().get_txout(input.previous_output) else {
                continue;
            };
            let Some((keychain, derivation_index)) =
                wallet.derivation_of_spk(coin.script_pubkey.clone())
            else {
                continue;
            };
            let Some(timelocked_paths) = self.paths_by_keychain.get(&keychain) else {
                continue;
            };
            let path = match timelocked_paths.path_used(
                derivation_index,
                &coin.script_pubkey,
                input,
                transaction.lock_time,
            ) {
                Ok(Some(path)) => path,
                Ok(None) => continue,
                Err(error) => {
                    warn!(
                        "[{wallet_checksum}] Could not read how input {input_index} of {} was spent, reporting it as a timelocked spend: {error}",
                        transaction.compute_txid()
                    );
                    TimelockSpendPath::unread()
                }
            };
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        (!paths.is_empty()).then_some(TimelockSpend { paths })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::Timelock;
    use crate::wallet::spending_paths::spending_paths;
    use crate::wallet::spent_paths::fixtures::{
        INDEX, Spend, aged_spend, fingerprint, key, plain_spend,
    };
    use bdk_wallet::bitcoin::hashes::Hash;
    use bdk_wallet::bitcoin::{
        Amount, Network, OutPoint, ScriptBuf, TxIn, TxOut, Txid, Witness, absolute, transaction,
    };
    use bdk_wallet::chain::TxUpdate;
    use bdk_wallet::{Update, Wallet};
    use std::sync::Arc;

    /// Receive descriptor of a vault: the owner spends at any time, a
    /// recovery key once a coin is 144 blocks old.
    fn vault() -> String {
        format!(
            "wsh(or_d(pk({}),and_v(v:pk({}),older(144))))",
            key(1),
            key(2)
        )
    }

    fn change(descriptor: &str) -> String {
        descriptor.replace("/0/*", "/1/*")
    }

    /// A wallet for `descriptor` with two unspent coins at address `INDEX`
    /// of `keychain`.
    fn wallet_with_coins(
        descriptor: &str,
        keychain: KeychainKind,
    ) -> (PersistedWallet<Connection>, [OutPoint; 2]) {
        let mut conn = Connection::open_in_memory().unwrap();
        let mut wallet = Wallet::create(descriptor.to_string(), change(descriptor))
            .network(Network::Regtest)
            .create_wallet(&mut conn)
            .unwrap();
        let coin = TxOut {
            value: Amount::from_sat(50_000),
            script_pubkey: wallet.peek_address(keychain, INDEX).script_pubkey(),
        };
        let funding = BitcoinTransaction {
            version: transaction::Version::TWO,
            lock_time: absolute::LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint::new(Txid::from_byte_array([7; 32]), 0),
                ..TxIn::default()
            }],
            output: vec![coin.clone(), coin],
        };
        let txid = funding.compute_txid();
        let mut tx_update = TxUpdate::default();
        tx_update.txs.push(Arc::new(funding));
        wallet
            .apply_update(Update {
                last_active_indices: [(keychain, INDEX)].into(),
                tx_update,
                chain: None,
            })
            .unwrap();
        (wallet, [OutPoint::new(txid, 0), OutPoint::new(txid, 1)])
    }

    /// A transaction that spends each of `coins` the way `spend` does.
    fn spending(coins: &[OutPoint], spend: &Spend) -> BitcoinTransaction {
        BitcoinTransaction {
            version: transaction::Version::TWO,
            lock_time: spend.lock_time,
            input: coins
                .iter()
                .map(|coin| TxIn {
                    previous_output: *coin,
                    ..spend.input.clone()
                })
                .collect(),
            output: vec![TxOut {
                value: Amount::from_sat(40_000),
                script_pubkey: ScriptBuf::new(),
            }],
        }
    }

    /// `spend` with the hash type byte of its signatures set to `hash_type`.
    fn with_hash_type(mut spend: Spend, hash_type: u8) -> Spend {
        let mut items = spend.input.witness.to_vec();
        let (_script, signatures) = items.split_last_mut().unwrap();
        for signature in signatures.iter_mut().filter(|item| !item.is_empty()) {
            *signature.last_mut().unwrap() = hash_type;
        }
        spend.input.witness = Witness::from_slice(&items);
        spend
    }

    /// The vault's recovery path, as its spending paths list it.
    fn recovery_path(descriptor: &str) -> TimelockSpendPath {
        let path = spending_paths(descriptor)
            .unwrap()
            .into_iter()
            .find(|path| !path.timelocks.is_empty())
            .unwrap();
        assert_eq!(path.signers, fingerprint(2));
        TimelockSpendPath {
            path_id: Some(path.id),
            signers: Some(path.signers),
            timelocks: vec![Timelock::RelativeBlocks { blocks: 144 }],
        }
    }

    #[test]
    fn finds_a_recovery_spend_of_the_wallets_coins() {
        let (wallet, coins) = wallet_with_coins(&vault(), KeychainKind::External);
        let detector = TimelockSpendDetector::read(&wallet).unwrap();

        // Both inputs took the same path: it is reported once.
        let recovery = spending(&coins, &aged_spend(&vault(), &[2], 144));
        assert_eq!(
            detector.timelock_spend(&wallet, "vault", &recovery),
            Some(TimelockSpend {
                paths: vec![recovery_path(&vault())],
            })
        );
    }

    #[test]
    fn reads_a_change_coin_with_the_change_descriptor() {
        let (wallet, coins) = wallet_with_coins(&vault(), KeychainKind::Internal);
        let detector = TimelockSpendDetector::read(&wallet).unwrap();

        let recovery = spending(&coins[..1], &aged_spend(&change(&vault()), &[2], 144));
        assert_eq!(
            detector.timelock_spend(&wallet, "vault", &recovery),
            Some(TimelockSpend {
                paths: vec![recovery_path(&change(&vault()))],
            })
        );
    }

    #[test]
    fn ignores_spends_by_the_owner_and_payments_to_the_wallet() {
        let (wallet, coins) = wallet_with_coins(&vault(), KeychainKind::External);
        let detector = TimelockSpendDetector::read(&wallet).unwrap();

        let by_owner = spending(&coins, &plain_spend(&vault(), &[1]));
        assert_eq!(detector.timelock_spend(&wallet, "vault", &by_owner), None);

        // The funding transaction spends a coin the wallet never had.
        let funding = wallet.tx_graph().get_tx(coins[0].txid).unwrap();
        assert_eq!(detector.timelock_spend(&wallet, "vault", &funding), None);
    }

    #[test]
    fn reports_a_spend_it_cannot_read_as_timelocked() {
        let (wallet, coins) = wallet_with_coins(&vault(), KeychainKind::External);
        let detector = TimelockSpendDetector::read(&wallet).unwrap();

        // A recovery spend signed with a hash type outside the standard
        // ones, which consensus accepts and the interpreter does not parse.
        let unreadable = spending(
            &coins,
            &with_hash_type(aged_spend(&vault(), &[2], 144), 0x04),
        );
        assert_eq!(
            detector.timelock_spend(&wallet, "vault", &unreadable),
            Some(TimelockSpend {
                paths: vec![TimelockSpendPath::unread()],
            })
        );

        // The same holds for a spend by the owner: what cannot be read is
        // not assumed to be ordinary.
        let by_owner = spending(&coins, &with_hash_type(plain_spend(&vault(), &[1]), 0x04));
        assert_eq!(
            detector.timelock_spend(&wallet, "vault", &by_owner),
            Some(TimelockSpend {
                paths: vec![TimelockSpendPath::unread()],
            })
        );

        // Next to an input that names its path, both are reported.
        let mut mixed = spending(&coins, &aged_spend(&vault(), &[2], 144));
        mixed.input[1].witness = unreadable.input[1].witness.clone();
        assert_eq!(
            detector.timelock_spend(&wallet, "vault", &mixed),
            Some(TimelockSpend {
                paths: vec![recovery_path(&vault()), TimelockSpendPath::unread()],
            })
        );
    }

    #[test]
    fn checks_nothing_for_a_wallet_without_timelocks() {
        let descriptor = format!("wpkh({})", key(1));
        let (wallet, _) = wallet_with_coins(&descriptor, KeychainKind::External);
        assert!(TimelockSpendDetector::read(&wallet).is_none());
    }
}
