//! Which timelocked spending path a transaction input was spent through.
//!
//! The witness of a spend shows which branch of the wallet's script was
//! taken. rust-miniscript's interpreter replays it against the coin's script
//! and reports every signature and timelock the spend satisfied. A spend
//! that satisfied an `older()` or `after()` went through a timelocked path:
//! a recovery or inheritance path, or a multisig that has decayed. The
//! timelocks it satisfied and the keys that signed are then matched with the
//! wallet's spending paths (see [`super::spending_paths`]) to name the path.
//!
//! Signatures are not verified. The wallet already relies on its server for
//! the transactions it reports, and a forged witness could at most name
//! another path of the wallet's own descriptor.

use super::spending_paths::{PathRequirements, SpendingPathError, Timelock, path_requirements};
use crate::metadata::TimelockSpendPath;
use miniscript::bitcoin::secp256k1::{Secp256k1, VerifyOnly, XOnlyPublicKey};
use miniscript::bitcoin::{ScriptBuf, TxIn, absolute};
use miniscript::descriptor::DescriptorPublicKey;
use miniscript::interpreter::{Error as InterpreterError, KeySigPair, SatisfiedConstraint};
use miniscript::policy::semantic::Policy;
use miniscript::{Descriptor, ForEachKey, Interpreter};
use std::str::FromStr;

/// The timelocked spending paths of one keychain descriptor, for telling
/// which of them a spend went through.
pub(crate) struct TimelockedPaths {
    descriptor: Descriptor<DescriptorPublicKey>,
    /// Empty when the policy has too many conditions to list. A spend that
    /// satisfied a timelock is then still recognised, without its path.
    paths: Vec<PathRequirements>,
    secp: Secp256k1<VerifyOnly>,
}

impl TimelockedPaths {
    /// Reads a keychain descriptor. `None` when it has no timelocked path,
    /// or cannot be analysed.
    pub(crate) fn new(descriptor: &str) -> Option<Self> {
        let descriptor = Descriptor::<DescriptorPublicKey>::from_str(descriptor.trim()).ok()?;
        let paths = match path_requirements(&descriptor) {
            Ok(paths) => {
                let timelocked: Vec<PathRequirements> = paths
                    .into_iter()
                    .filter(|requirements| requirements.path.is_timelocked())
                    .collect();
                if timelocked.is_empty() {
                    return None;
                }
                timelocked
            }
            // Only timelocks make a policy expand into many conditions, so a
            // policy that is too complex to list has them.
            Err(SpendingPathError::TooComplex) => Vec::new(),
            Err(_) => return None,
        };
        Some(Self {
            descriptor,
            paths,
            secp: Secp256k1::verification_only(),
        })
    }

    /// The timelocked path that `input` spent a coin of this descriptor
    /// through, or `None` when the spend satisfied no timelock.
    ///
    /// `script_pubkey` is the script of the coin and `derivation_index` its
    /// index in the keychain; `lock_time` is the spending transaction's.
    ///
    /// The path is the listed one that waits for the satisfied timelocks and
    /// is signed by exactly the keys that signed. When that does not single
    /// out one path, the result carries the satisfied timelocks alone.
    ///
    /// A witness that satisfies a timelock it did not need still counts: the
    /// timelock had passed, and the spend relied on it being checked.
    ///
    /// # Errors
    ///
    /// Returns the interpreter's error when the input does not spend
    /// `script_pubkey` in a way miniscript can follow.
    pub(crate) fn path_used(
        &self,
        derivation_index: u32,
        script_pubkey: &ScriptBuf,
        input: &TxIn,
        lock_time: absolute::LockTime,
    ) -> Result<Option<TimelockSpendPath>, InterpreterError> {
        let satisfied = Satisfied::read(script_pubkey, input, lock_time)?;
        let timelocks = satisfied.timelocks();
        if timelocks.is_empty() {
            return Ok(None);
        }

        let signers = self.signers(derivation_index, &satisfied.keys);
        let mut candidates = self.paths.iter().filter(|candidate| {
            candidate.path.timelocks == timelocks && is_signed_by(candidate, &signers)
        });
        let matched = match (candidates.next(), candidates.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        };
        Ok(Some(TimelockSpendPath {
            path_id: matched.map(|found| found.path.id.clone()),
            signers: matched.map(|found| found.path.signers.clone()),
            timelocks,
        }))
    }

    /// The descriptor keys whose key at `derivation_index` is among `keys`.
    fn signers(&self, derivation_index: u32, keys: &[XOnlyPublicKey]) -> Vec<&DescriptorPublicKey> {
        let mut signers = Vec::new();
        self.descriptor.for_each_key(|key| {
            let signed = key
                .clone()
                .at_derivation_index(derivation_index)
                .is_ok_and(|definite| {
                    let derived = definite.derive_public_key(&self.secp);
                    keys.contains(&derived.inner.x_only_public_key().0)
                });
            if signed {
                signers.push(key);
            }
            true
        });
        signers
    }
}

/// What the witness of one input satisfied.
#[derive(Default)]
struct Satisfied {
    /// The keys that signed, by their x-only coordinate so that one
    /// comparison serves ECDSA and taproot scripts. Two keys of one wallet
    /// never differ in parity alone.
    keys: Vec<XOnlyPublicKey>,
    /// The longest relative timelock satisfied.
    older: Option<Timelock>,
    /// The latest absolute timelock satisfied.
    after: Option<Timelock>,
}

impl Satisfied {
    fn read(
        script_pubkey: &ScriptBuf,
        input: &TxIn,
        lock_time: absolute::LockTime,
    ) -> Result<Self, InterpreterError> {
        let interpreter = Interpreter::from_txdata(
            script_pubkey,
            &input.script_sig,
            &input.witness,
            input.sequence,
            lock_time,
        )?;

        let mut satisfied = Self::default();
        for constraint in interpreter.iter_assume_sigs() {
            match constraint? {
                SatisfiedConstraint::PublicKey { key_sig }
                | SatisfiedConstraint::PublicKeyHash { key_sig, .. } => {
                    satisfied.keys.push(match key_sig {
                        KeySigPair::Ecdsa(key, _) => key.inner.x_only_public_key().0,
                        KeySigPair::Schnorr(key, _) => key,
                    });
                }
                SatisfiedConstraint::RelativeTimelock { n } => {
                    satisfied.older = Some(longer(satisfied.older, n.into()));
                }
                SatisfiedConstraint::AbsoluteTimelock { n } => {
                    satisfied.after = Some(longer(satisfied.after, n.into()));
                }
                SatisfiedConstraint::HashLock { .. } => {}
            }
        }
        Ok(satisfied)
    }

    /// The satisfied timelocks in the order a spending path lists them: the
    /// relative one, then the absolute one.
    fn timelocks(&self) -> Vec<Timelock> {
        self.older.into_iter().chain(self.after).collect()
    }
}

/// The longer of two timelocks of one kind. One input cannot satisfy block
/// and time locks of the same kind together, so their amounts compare.
fn longer(current: Option<Timelock>, next: Timelock) -> Timelock {
    let amount = |timelock: Timelock| match timelock {
        Timelock::RelativeBlocks { blocks } => u32::from(blocks),
        Timelock::RelativeTime { units } => u32::from(units),
        Timelock::AbsoluteHeight { height } => height,
        Timelock::AbsoluteTime { unix_time } => unix_time,
    };
    match current {
        Some(current) if amount(current) >= amount(next) => current,
        _ => next,
    }
}

/// Whether `signers` are the keys that sign on `candidate`: they meet each of
/// its key requirements, and each of them is one of its keys. Without the
/// second half, a path that needs fewer keys would also fit a spend of a path
/// that needs more.
fn is_signed_by(candidate: &PathRequirements, signers: &[&DescriptorPublicKey]) -> bool {
    candidate.parts.iter().all(|part| is_met(part, signers))
        && signers.iter().all(|signer| {
            candidate
                .parts
                .iter()
                .any(|part| part.for_any_key(|key| key == *signer))
        })
}

/// Whether the keys in `signers` meet a key requirement of a spending path.
fn is_met(policy: &Policy<DescriptorPublicKey>, signers: &[&DescriptorPublicKey]) -> bool {
    match policy {
        Policy::Key(key) => signers.contains(&key),
        // A preimage belongs to no key: the keys and timelocks decide.
        Policy::Trivial
        | Policy::Sha256(_)
        | Policy::Hash256(_)
        | Policy::Ripemd160(_)
        | Policy::Hash160(_) => true,
        Policy::Thresh(threshold) => {
            threshold.iter().filter(|sub| is_met(sub, signers)).count() >= threshold.k()
        }
        // Timelocks are matched apart from the key requirements, which never
        // hold one.
        Policy::Unsatisfiable | Policy::Older(_) | Policy::After(_) => false,
    }
}

/// Keys and spends for tests: coins of a descriptor, spent by chosen keys
/// with placeholder signatures.
#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;
    use miniscript::Satisfier;
    use miniscript::bitcoin::bip32::{Xpriv, Xpub};
    use miniscript::bitcoin::secp256k1::{self, Secp256k1};
    use miniscript::bitcoin::taproot::TapLeafHash;
    use miniscript::bitcoin::{
        EcdsaSighashType, Network, OutPoint, PublicKey, Sequence, TapSighashType, Witness, ecdsa,
        relative, taproot,
    };

    /// The address index of the coins that [`spend`] spends.
    pub(crate) const INDEX: u32 = 7;

    /// A test-only extended public key from a fixed seed.
    fn xpub(seed: u8) -> Xpub {
        let secp = Secp256k1::new();
        let master = Xpriv::new_master(Network::Testnet, &[seed; 32]).unwrap();
        Xpub::from_priv(&secp, &master)
    }

    /// A keychain key, as BDK holds it for the receive addresses.
    pub(crate) fn key(seed: u8) -> String {
        format!("{}/0/*", xpub(seed))
    }

    pub(crate) fn fingerprint(seed: u8) -> String {
        xpub(seed).fingerprint().to_string()
    }

    /// The keys that the `seeds` hold in `descriptor`, derived at `INDEX`.
    fn derived_keys(descriptor: &Descriptor<DescriptorPublicKey>, seeds: &[u8]) -> Vec<PublicKey> {
        let secp = Secp256k1::new();
        let holders: Vec<_> = seeds.iter().map(|seed| xpub(*seed).fingerprint()).collect();
        let mut keys = Vec::new();
        descriptor.for_each_key(|key| {
            if holders.contains(&key.master_fingerprint()) {
                let derived = key.clone().at_derivation_index(INDEX).unwrap();
                keys.push(derived.derive_public_key(&secp));
            }
            true
        });
        keys
    }

    /// Signs for a set of keys with placeholder signatures, which the path
    /// detection reads but does not verify.
    struct Signer {
        keys: Vec<PublicKey>,
        sequence: Sequence,
        lock_time: absolute::LockTime,
        /// A relative timelock the witness does not use, though it has
        /// passed.
        unused: Option<relative::LockTime>,
    }

    impl Signer {
        fn schnorr_signature(&self, key: &PublicKey) -> Option<taproot::Signature> {
            self.keys.contains(key).then(|| taproot::Signature {
                signature: secp256k1::schnorr::Signature::from_slice(&[1; 64]).unwrap(),
                sighash_type: TapSighashType::Default,
            })
        }
    }

    impl Satisfier<PublicKey> for Signer {
        fn lookup_ecdsa_sig(&self, key: &PublicKey) -> Option<ecdsa::Signature> {
            self.keys.contains(key).then(|| ecdsa::Signature {
                signature: secp256k1::ecdsa::Signature::from_compact(&[1; 64]).unwrap(),
                sighash_type: EcdsaSighashType::All,
            })
        }

        fn lookup_tap_key_spend_sig(&self, key: &PublicKey) -> Option<taproot::Signature> {
            self.schnorr_signature(key)
        }

        fn lookup_tap_leaf_script_sig(
            &self,
            key: &PublicKey,
            _: &TapLeafHash,
        ) -> Option<taproot::Signature> {
            self.schnorr_signature(key)
        }

        fn check_older(&self, n: relative::LockTime) -> bool {
            self.unused != Some(n)
                && <Sequence as Satisfier<PublicKey>>::check_older(&self.sequence, n)
        }

        fn check_after(&self, n: absolute::LockTime) -> bool {
            <absolute::LockTime as Satisfier<PublicKey>>::check_after(&self.lock_time, n)
        }
    }

    /// A spend of the coin at `INDEX` of `descriptor`, signed by the keys of
    /// `seeds`.
    pub(crate) struct Spend {
        pub(crate) script_pubkey: ScriptBuf,
        pub(crate) input: TxIn,
        pub(crate) lock_time: absolute::LockTime,
    }

    pub(crate) fn spend(
        descriptor: &str,
        seeds: &[u8],
        sequence: Sequence,
        lock_time: absolute::LockTime,
    ) -> Spend {
        spend_leaving(descriptor, seeds, sequence, lock_time, None)
    }

    fn spend_leaving(
        descriptor: &str,
        seeds: &[u8],
        sequence: Sequence,
        lock_time: absolute::LockTime,
        unused: Option<relative::LockTime>,
    ) -> Spend {
        let secp = Secp256k1::new();
        let descriptor = Descriptor::<DescriptorPublicKey>::from_str(descriptor).unwrap();
        let derived = descriptor.derived_descriptor(&secp, INDEX).unwrap();
        let mut input = TxIn {
            previous_output: OutPoint::null(),
            script_sig: ScriptBuf::new(),
            sequence,
            witness: Witness::new(),
        };
        let signer = Signer {
            keys: derived_keys(&descriptor, seeds),
            sequence,
            lock_time,
            unused,
        };
        derived.satisfy(&mut input, signer).unwrap();
        Spend {
            script_pubkey: derived.script_pubkey(),
            input,
            lock_time,
        }
    }

    /// A spend that sets no timelock, as a wallet's normal path does.
    pub(crate) fn plain_spend(descriptor: &str, seeds: &[u8]) -> Spend {
        spend(
            descriptor,
            seeds,
            Sequence::ENABLE_RBF_NO_LOCKTIME,
            absolute::LockTime::ZERO,
        )
    }

    pub(crate) fn aged_spend(descriptor: &str, seeds: &[u8], blocks: u16) -> Spend {
        spend(
            descriptor,
            seeds,
            Sequence::from_height(blocks),
            absolute::LockTime::ZERO,
        )
    }

    /// A spend of a coin `blocks` old whose witness does not use the
    /// timelock of `unused` blocks.
    pub(crate) fn aged_spend_leaving(
        descriptor: &str,
        seeds: &[u8],
        blocks: u16,
        unused: u16,
    ) -> Spend {
        spend_leaving(
            descriptor,
            seeds,
            Sequence::from_height(blocks),
            absolute::LockTime::ZERO,
            Some(relative::LockTime::from_height(unused)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::spending_paths::{SpendingPath, spending_paths};
    use super::fixtures::{
        INDEX, Spend, aged_spend, aged_spend_leaving, fingerprint, key, plain_spend, spend,
    };
    use super::*;
    use miniscript::bitcoin::Sequence;

    /// x-only coordinate of the BIP 341 point nobody can sign for.
    const NUMS: &str = "50929b74c1a04954b78b4b6035e97a5e078a5a0f28ec96d547bfee9ace803ac0";

    fn path_used(descriptor: &str, spend: &Spend) -> Option<TimelockSpendPath> {
        TimelockedPaths::new(descriptor)
            .expect("the descriptor has a timelocked path")
            .path_used(INDEX, &spend.script_pubkey, &spend.input, spend.lock_time)
            .unwrap()
    }

    /// The wallet's listed path that waits for exactly `timelocks` and is
    /// signed by `signers`.
    fn listed_path(descriptor: &str, timelocks: &[Timelock], signers: &str) -> SpendingPath {
        spending_paths(descriptor)
            .unwrap()
            .into_iter()
            .find(|path| path.timelocks == timelocks && path.signers == signers)
            .expect("the path is listed")
    }

    fn named(path: &SpendingPath) -> TimelockSpendPath {
        TimelockSpendPath {
            path_id: Some(path.id.clone()),
            signers: Some(path.signers.clone()),
            timelocks: path.timelocks.clone(),
        }
    }

    /// Primary key, a recovery key after 144 blocks and an heir after 1008.
    fn recovery_policy() -> String {
        format!(
            "or_d(pk({primary}),or_i(and_v(v:pkh({recovery}),older(144)),and_v(v:pkh({heir}),older(1008))))",
            primary = key(1),
            recovery = key(2),
            heir = key(3),
        )
    }

    #[test]
    fn descriptors_without_timelocks_are_not_watched() {
        for descriptor in [
            format!("wpkh({})", key(1)),
            format!("wsh(sortedmulti(2,{},{},{}))", key(1), key(2), key(3)),
            format!("tr({})", key(1)),
            "not a descriptor".to_string(),
        ] {
            assert!(TimelockedPaths::new(&descriptor).is_none(), "{descriptor}");
        }
    }

    #[test]
    fn a_primary_key_spend_uses_no_timelocked_path() {
        let descriptor = format!("wsh({})", recovery_policy());
        assert_eq!(
            path_used(&descriptor, &plain_spend(&descriptor, &[1])),
            None
        );
    }

    #[test]
    fn a_primary_key_spend_of_an_aged_coin_uses_no_timelocked_path() {
        // The sequence number would allow the recovery path, but the
        // witness takes the primary one.
        let descriptor = format!("wsh({})", recovery_policy());
        assert_eq!(
            path_used(&descriptor, &aged_spend(&descriptor, &[1], 2000)),
            None
        );
    }

    #[test]
    fn a_recovery_spend_names_its_path() {
        let descriptor = format!("wsh({})", recovery_policy());

        let recovery = listed_path(
            &descriptor,
            &[Timelock::RelativeBlocks { blocks: 144 }],
            &fingerprint(2),
        );
        assert_eq!(
            path_used(&descriptor, &aged_spend(&descriptor, &[2], 144)),
            Some(named(&recovery))
        );

        let heir = listed_path(
            &descriptor,
            &[Timelock::RelativeBlocks { blocks: 1008 }],
            &fingerprint(3),
        );
        assert_eq!(
            path_used(&descriptor, &aged_spend(&descriptor, &[3], 1008)),
            Some(named(&heir))
        );
    }

    #[test]
    fn a_recovery_spend_is_found_in_nested_segwit() {
        let descriptor = format!("sh(wsh({}))", recovery_policy());
        let recovery = listed_path(
            &descriptor,
            &[Timelock::RelativeBlocks { blocks: 144 }],
            &fingerprint(2),
        );
        let spend = aged_spend(&descriptor, &[2], 144);
        assert!(!spend.input.script_sig.is_empty());
        assert_eq!(path_used(&descriptor, &spend), Some(named(&recovery)));
        assert_eq!(
            path_used(&descriptor, &plain_spend(&descriptor, &[1])),
            None
        );
    }

    #[test]
    fn a_taproot_script_path_spend_names_its_path() {
        let descriptor = format!(
            "tr({primary},and_v(v:pk({recovery}),older(144)))",
            primary = key(1),
            recovery = key(2),
        );
        let recovery = listed_path(
            &descriptor,
            &[Timelock::RelativeBlocks { blocks: 144 }],
            &fingerprint(2),
        );
        assert_eq!(
            path_used(&descriptor, &aged_spend(&descriptor, &[2], 144)),
            Some(named(&recovery))
        );
    }

    #[test]
    fn a_taproot_key_path_spend_uses_no_timelocked_path() {
        let descriptor = format!(
            "tr({primary},and_v(v:pk({recovery}),older(144)))",
            primary = key(1),
            recovery = key(2),
        );
        let spend = plain_spend(&descriptor, &[1]);
        assert_eq!(spend.input.witness.len(), 1);
        assert_eq!(path_used(&descriptor, &spend), None);
    }

    #[test]
    fn taproot_leaves_are_told_apart() {
        // No key path: the primary key and the recovery key each have a leaf.
        let descriptor = format!(
            "tr({NUMS},{{pk({primary}),and_v(v:pk({recovery}),older(144))}})",
            primary = key(1),
            recovery = key(2),
        );
        assert_eq!(
            path_used(&descriptor, &plain_spend(&descriptor, &[1])),
            None
        );

        let recovery = listed_path(
            &descriptor,
            &[Timelock::RelativeBlocks { blocks: 144 }],
            &fingerprint(2),
        );
        assert_eq!(
            path_used(&descriptor, &aged_spend(&descriptor, &[2], 144)),
            Some(named(&recovery))
        );
    }

    #[test]
    fn a_decayed_multisig_spend_names_the_keys_that_signed() {
        // 3 of 3 that becomes 2 of 3 after 4320 blocks.
        let descriptor = format!(
            "wsh(thresh(3,pk({a}),s:pk({b}),s:pk({c}),sln:older(4320)))",
            a = key(1),
            b = key(2),
            c = key(3),
        );
        assert_eq!(
            path_used(&descriptor, &plain_spend(&descriptor, &[1, 2, 3])),
            None
        );

        let decayed = path_used(&descriptor, &aged_spend(&descriptor, &[1, 3], 4320))
            .expect("the spend satisfied the timelock");
        assert_eq!(
            decayed.timelocks,
            vec![Timelock::RelativeBlocks { blocks: 4320 }]
        );
        let listed = spending_paths(&descriptor)
            .unwrap()
            .into_iter()
            .find(|path| Some(&path.id) == decayed.path_id.as_ref())
            .expect("the path is listed");
        let mut signed = listed.fingerprints.clone();
        signed.sort();
        let mut expected = vec![fingerprint(1), fingerprint(3)];
        expected.sort();
        assert_eq!(signed, expected);
        assert_eq!(decayed.signers, Some(listed.signers));
    }

    #[test]
    fn paths_that_share_a_timelock_are_told_apart_by_who_signed() {
        // 3 of 3 that loses one signature after 1000 blocks and another
        // after 2000: one key alone and two keys together both wait for
        // 2000 blocks.
        let descriptor = format!(
            "wsh(thresh(3,pk({a}),s:pk({b}),s:pk({c}),sln:older(1000),sln:older(2000)))",
            a = key(1),
            b = key(2),
            c = key(3),
        );
        let after_2000 = [Timelock::RelativeBlocks { blocks: 2000 }];

        for pair in [[1, 2], [1, 3], [2, 3]] {
            // Two keys sign and only the longer timelock is used.
            let used = path_used(
                &descriptor,
                &aged_spend_leaving(&descriptor, &pair, 2000, 1000),
            )
            .expect("the spend satisfied a timelock");
            assert_eq!(used.timelocks, after_2000);
            let listed = spending_paths(&descriptor)
                .unwrap()
                .into_iter()
                .find(|path| Some(&path.id) == used.path_id.as_ref())
                .expect("the path is listed");
            let mut signed = listed.fingerprints.clone();
            signed.sort();
            let mut expected = pair.map(fingerprint).to_vec();
            expected.sort();
            assert_eq!(signed, expected, "keys {pair:?}");
        }

        // One key with both timelocks is the path of that key alone.
        let alone = listed_path(&descriptor, &after_2000, &fingerprint(2));
        assert_eq!(
            path_used(&descriptor, &aged_spend(&descriptor, &[2], 2000)),
            Some(named(&alone))
        );
    }

    #[test]
    fn a_path_with_older_and_after_reports_both_timelocks() {
        let descriptor = format!(
            "wsh(or_d(pk({primary}),and_v(v:pkh({recovery}),and_v(v:older(144),after(900000)))))",
            primary = key(1),
            recovery = key(2),
        );
        let timelocks = [
            Timelock::RelativeBlocks { blocks: 144 },
            Timelock::AbsoluteHeight { height: 900_000 },
        ];
        let recovery = listed_path(&descriptor, &timelocks, &fingerprint(2));
        let spend = spend(
            &descriptor,
            &[2],
            Sequence::from_height(144),
            absolute::LockTime::from_height(900_000).unwrap(),
        );
        assert_eq!(path_used(&descriptor, &spend), Some(named(&recovery)));
    }

    #[test]
    fn a_time_based_timelock_is_reported_in_its_own_unit() {
        let descriptor = format!(
            "wsh(or_d(pk({primary}),and_v(v:pkh({recovery}),older(4194484))))",
            primary = key(1),
            recovery = key(2),
        );
        // 4194484 is 180 units of 512 seconds.
        let recovery = listed_path(
            &descriptor,
            &[Timelock::RelativeTime { units: 180 }],
            &fingerprint(2),
        );
        let spend = spend(
            &descriptor,
            &[2],
            Sequence::from_512_second_intervals(180),
            absolute::LockTime::ZERO,
        );
        assert_eq!(path_used(&descriptor, &spend), Some(named(&recovery)));
    }

    #[test]
    fn a_wallet_locked_until_a_height_reports_every_spend() {
        let descriptor = format!("wsh(and_v(v:pk({}),after(900000)))", key(1));
        let only = listed_path(
            &descriptor,
            &[Timelock::AbsoluteHeight { height: 900_000 }],
            &fingerprint(1),
        );
        let spend = spend(
            &descriptor,
            &[1],
            Sequence::ENABLE_LOCKTIME_NO_RBF,
            absolute::LockTime::from_height(900_123).unwrap(),
        );
        assert_eq!(path_used(&descriptor, &spend), Some(named(&only)));
    }

    #[test]
    fn unknown_signers_leave_the_timelocks_without_a_path() {
        let descriptor = format!("wsh({})", recovery_policy());
        let spend = aged_spend(&descriptor, &[2], 144);
        // Looked up at another index, the keys in the witness are not the
        // descriptor's.
        let used = TimelockedPaths::new(&descriptor)
            .unwrap()
            .path_used(
                INDEX + 1,
                &spend.script_pubkey,
                &spend.input,
                spend.lock_time,
            )
            .unwrap();
        assert_eq!(
            used,
            Some(TimelockSpendPath {
                path_id: None,
                signers: None,
                timelocks: vec![Timelock::RelativeBlocks { blocks: 144 }],
            })
        );
    }

    #[test]
    fn a_policy_too_complex_to_list_still_reports_the_timelock() {
        // One key always signs, with any 4 of 8 conditions: 70 ways.
        let descriptor = format!(
            "wsh(and_v(v:pk({always}),thresh(4,pk({a}),s:pk({b}),s:pk({c}),s:pk({d}),sln:older(10),sln:older(20),sln:older(30),sln:older(40))))",
            always = key(5),
            a = key(1),
            b = key(2),
            c = key(3),
            d = key(4),
        );
        assert_eq!(
            spending_paths(&descriptor),
            Err(SpendingPathError::TooComplex)
        );
        assert_eq!(
            path_used(&descriptor, &plain_spend(&descriptor, &[5, 1, 2, 3, 4])),
            None
        );
        assert_eq!(
            path_used(&descriptor, &aged_spend(&descriptor, &[5, 1, 2], 20)),
            Some(TimelockSpendPath {
                path_id: None,
                signers: None,
                timelocks: vec![Timelock::RelativeBlocks { blocks: 20 }],
            })
        );
    }

    #[test]
    fn a_witness_for_another_script_is_an_error() {
        let descriptor = format!("wsh({})", recovery_policy());
        let spend = aged_spend(&descriptor, &[2], 144);
        let other_script = plain_spend(&format!("wsh(pk({}))", key(4)), &[4]).script_pubkey;
        let used = TimelockedPaths::new(&descriptor).unwrap().path_used(
            INDEX,
            &other_script,
            &spend.input,
            spend.lock_time,
        );
        assert!(used.is_err());
    }
}
