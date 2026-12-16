//! Spending paths of a descriptor wallet and when its timelocked paths open.
//!
//! A descriptor whose policy contains `older()` or `after()` can be spent in
//! more than one way: a normal path that works at any time, and one or more
//! paths that only open once a timelock has passed (a recovery or inheritance
//! path, a decaying multisig). [`spending_paths`] lifts the descriptor to its
//! semantic policy and splits it into those paths. [`path_opening`] tells when
//! a timelocked path opens for one coin.
//!
//! A relative timelock (`older`) counts from the block that confirmed the
//! coin (BIP 68), so each coin has its own opening. An absolute timelock
//! (`after`) opens at the same height or time for every coin. A path that
//! needs both opens for a coin only once both have passed.

use miniscript::bitcoin::hashes::{Hash, sha256};
use miniscript::bitcoin::{absolute, relative};
use miniscript::descriptor::{DescriptorPublicKey, SinglePubKey};
use miniscript::policy::{Liftable, semantic::Policy};
use miniscript::{AbsLockTime, Descriptor, ForEachKey, RelLockTime, Threshold};
use serde::Serialize;
use std::str::FromStr;
use std::sync::Arc;

/// Upper bound on the number of spending conditions a policy may expand to.
///
/// Thresholds that mix keys and timelocks expand combinatorially. Real wallet
/// policies stay far below this; anything above is reported as too complex
/// instead of being shown partially.
const MAX_CONDITIONS: usize = 64;

/// x-only coordinate of the BIP 341 "nothing up my sleeve" point H. A taproot
/// internal key built on it cannot sign, so its key path is not a spending path.
const NUMS_X_ONLY: [u8; 32] = [
    0x50, 0x92, 0x9b, 0x74, 0xc1, 0xa0, 0x49, 0x54, 0xb7, 0x8b, 0x4b, 0x60, 0x35, 0xe9, 0x7a, 0x5e,
    0x07, 0x8a, 0x5a, 0x0f, 0x28, 0xec, 0x96, 0xd5, 0x47, 0xbf, 0xee, 0x9a, 0xce, 0x80, 0x3a, 0xc0,
];

/// Seconds per BIP 68 time unit.
pub(crate) const RELATIVE_TIME_UNIT_SECS: u64 = 512;

/// Average block interval used to turn block heights into estimated dates.
pub(crate) const AVERAGE_BLOCK_SECS: u64 = 600;

/// Why a descriptor's spending paths could not be listed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum SpendingPathError {
    /// The descriptor string did not parse.
    #[error("invalid descriptor: {0}")]
    InvalidDescriptor(String),
    /// The descriptor could not be lifted to a semantic policy.
    #[error("descriptor policy cannot be analysed: {0}")]
    Lift(String),
    /// The policy expands to more conditions than [`MAX_CONDITIONS`].
    #[error("descriptor policy has too many spending conditions to list")]
    TooComplex,
}

/// The timelock that gates a spending path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Timelock {
    /// `older(n)` counted in blocks since the coin confirmed.
    RelativeBlocks { blocks: u16 },
    /// `older(n)` counted in 512-second units since the coin confirmed.
    RelativeTime { units: u16 },
    /// `after(n)` at a block height.
    AbsoluteHeight { height: u32 },
    /// `after(n)` at a UNIX time.
    AbsoluteTime { unix_time: u32 },
}

impl Timelock {
    /// Whether moving the coins resets this timelock.
    ///
    /// Relative timelocks restart with every new confirmation. An absolute
    /// timelock keeps its date, so only a new wallet without it helps.
    pub(crate) fn is_relative(self) -> bool {
        matches!(
            self,
            Timelock::RelativeBlocks { .. } | Timelock::RelativeTime { .. }
        )
    }

    fn from_relative(lock: RelLockTime) -> Self {
        match relative::LockTime::from(lock) {
            relative::LockTime::Blocks(height) => Timelock::RelativeBlocks {
                blocks: height.value(),
            },
            relative::LockTime::Time(time) => Timelock::RelativeTime {
                units: time.value(),
            },
        }
    }

    fn from_absolute(lock: AbsLockTime) -> Self {
        match absolute::LockTime::from(lock) {
            absolute::LockTime::Blocks(height) => Timelock::AbsoluteHeight {
                height: height.to_consensus_u32(),
            },
            absolute::LockTime::Seconds(time) => Timelock::AbsoluteTime {
                unix_time: time.to_consensus_u32(),
            },
        }
    }

    fn canonical(self) -> String {
        match self {
            Timelock::RelativeBlocks { blocks } => format!("older_blocks:{blocks}"),
            Timelock::RelativeTime { units } => format!("older_time:{units}"),
            Timelock::AbsoluteHeight { height } => format!("after_height:{height}"),
            Timelock::AbsoluteTime { unix_time } => format!("after_time:{unix_time}"),
        }
    }
}

/// One way to spend from the wallet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct SpendingPath {
    /// Stable identifier: the same descriptor always yields the same ids.
    pub id: String,
    /// Who must sign, with keys shown by master fingerprint, in a notation
    /// that needs no translation: `"2-of-3 (aabbccdd, 11223344, 55667788)"`,
    /// `"aabbccdd + 11223344"` when both must sign.
    pub signers: String,
    /// Master fingerprints of every key on this path.
    pub fingerprints: Vec<String>,
    /// Fewest signatures that satisfy this path, when it needs only keys.
    pub min_signatures: Option<usize>,
    /// Every timelock that must pass before this path can spend: at most one
    /// relative timelock, then at most one absolute timelock. Empty for a
    /// path usable at any time.
    pub timelocks: Vec<Timelock>,
}

impl SpendingPath {
    /// Whether this path only opens after a timelock.
    pub(crate) fn is_timelocked(&self) -> bool {
        !self.timelocks.is_empty()
    }

    /// Whether moving a coin restarts a timelock on this path.
    pub(crate) fn has_relative_timelock(&self) -> bool {
        self.timelocks.iter().any(|timelock| timelock.is_relative())
    }
}

/// Lists the spending paths of a descriptor.
///
/// The result is empty of timelocked paths for descriptors without `older()`
/// or `after()`, so callers can skip those wallets. Paths are ordered: paths
/// usable at any time first, then paths with one timelock from the earliest
/// opening, then paths that need two timelocks.
///
/// # Errors
///
/// Returns [`SpendingPathError`] when the descriptor does not parse, cannot be
/// lifted, or expands to more than [`MAX_CONDITIONS`] conditions.
pub(crate) fn spending_paths(descriptor: &str) -> Result<Vec<SpendingPath>, SpendingPathError> {
    let descriptor = Descriptor::<DescriptorPublicKey>::from_str(descriptor.trim())
        .map_err(|error| SpendingPathError::InvalidDescriptor(error.to_string()))?;
    let policy = lift_spendable(&descriptor)?.normalized();

    let mut paths: Vec<SpendingPath> = Vec::new();
    for condition in expand(&policy)? {
        let path = condition.into_path();
        if !paths.iter().any(|existing| existing.id == path.id) {
            paths.push(path);
        }
    }
    paths.sort_by_key(sort_key);
    Ok(paths)
}

fn sort_key(path: &SpendingPath) -> (u8, u64, String) {
    let (group, value) = match path.timelocks.as_slice() {
        [] => (0, 0),
        [Timelock::RelativeBlocks { blocks }] => (1, u64::from(*blocks) * AVERAGE_BLOCK_SECS),
        [Timelock::RelativeTime { units }] => (1, u64::from(*units) * RELATIVE_TIME_UNIT_SECS),
        [Timelock::AbsoluteHeight { height }] => (2, u64::from(*height)),
        [Timelock::AbsoluteTime { unix_time }] => (3, u64::from(*unix_time)),
        _ => (4, 0),
    };
    (group, value, path.id.clone())
}

/// Lifts the descriptor, leaving out a taproot key path that nobody can sign.
fn lift_spendable(
    descriptor: &Descriptor<DescriptorPublicKey>,
) -> Result<Policy<DescriptorPublicKey>, SpendingPathError> {
    let lift_error = |error: miniscript::Error| SpendingPathError::Lift(error.to_string());
    if let Descriptor::Tr(tr) = descriptor
        && is_unspendable_key(tr.internal_key())
    {
        return match tr.tap_tree() {
            Some(tree) => tree.lift().map_err(lift_error),
            None => Ok(Policy::Unsatisfiable),
        };
    }
    descriptor.lift().map_err(lift_error)
}

fn is_unspendable_key(key: &DescriptorPublicKey) -> bool {
    let x_only = match key {
        DescriptorPublicKey::Single(single) => match single.key {
            SinglePubKey::FullKey(key) => key.inner.x_only_public_key().0.serialize(),
            SinglePubKey::XOnly(key) => key.serialize(),
        },
        DescriptorPublicKey::XPub(xpub) => xpub.xkey.public_key.x_only_public_key().0.serialize(),
        DescriptorPublicKey::MultiXPub(xpub) => {
            xpub.xkey.public_key.x_only_public_key().0.serialize()
        }
    };
    x_only == NUMS_X_ONLY
}

/// A conjunction of key requirements and at most one timelock of each kind.
#[derive(Clone)]
struct Condition {
    parts: Vec<Arc<Policy<DescriptorPublicKey>>>,
    older: Option<RelLockTime>,
    after: Option<AbsLockTime>,
}

impl Condition {
    fn empty() -> Self {
        Self {
            parts: Vec::new(),
            older: None,
            after: None,
        }
    }

    /// Both conditions together, or `None` when their timelocks cannot hold
    /// in one transaction (a height lock and a time lock of the same kind).
    fn and(&self, other: &Condition) -> Option<Condition> {
        let older = match (self.older, other.older) {
            (Some(a), Some(b)) if a.is_height_locked() != b.is_height_locked() => return None,
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let after = match (self.after, other.after) {
            (Some(a), Some(b)) => {
                let (a_lock, b_lock) = (absolute::LockTime::from(a), absolute::LockTime::from(b));
                if a_lock.is_block_height() != b_lock.is_block_height() {
                    return None;
                }
                Some(a.max(b))
            }
            (a, b) => a.or(b),
        };
        let mut parts = self.parts.clone();
        parts.extend(other.parts.iter().cloned());
        Some(Condition {
            parts,
            older,
            after,
        })
    }

    fn into_path(self) -> SpendingPath {
        let signers_policy = match self.parts.len() {
            0 => Policy::Trivial,
            1 => self.parts[0].as_ref().clone(),
            n => Policy::Thresh(
                Threshold::new(n, self.parts.clone())
                    .expect("invariant: an n-of-n threshold over n > 1 parts is valid"),
            ),
        };
        let signers_policy = signers_policy.normalized().sorted();
        // `older()` and `after()` on the same path must both pass, so the
        // path keeps both.
        let timelocks: Vec<Timelock> = self
            .older
            .map(Timelock::from_relative)
            .into_iter()
            .chain(self.after.map(Timelock::from_absolute))
            .collect();

        let mut fingerprints: Vec<String> = Vec::new();
        signers_policy.for_each_key(|key| {
            let fingerprint = key.master_fingerprint().to_string();
            if !fingerprints.contains(&fingerprint) {
                fingerprints.push(fingerprint);
            }
            true
        });

        let canonical = format!(
            "{}|{}|{}",
            self.older
                .map_or_else(String::new, |lock| Timelock::from_relative(lock)
                    .canonical()),
            self.after
                .map_or_else(String::new, |lock| Timelock::from_absolute(lock)
                    .canonical()),
            render(&signers_policy, &key_identity),
        );
        let digest = sha256::Hash::hash(canonical.as_bytes()).to_string();

        SpendingPath {
            id: digest[..16].to_string(),
            signers: render(&signers_policy, &|key: &DescriptorPublicKey| {
                key.master_fingerprint().to_string()
            }),
            fingerprints,
            min_signatures: signers_policy.minimum_n_keys(),
            timelocks,
        }
    }
}

/// A key without its derivation steps, so the receive and change descriptors
/// of a wallet, and its multipath form, give their paths the same ids.
fn key_identity(key: &DescriptorPublicKey) -> String {
    match key {
        DescriptorPublicKey::Single(_) => key.to_string(),
        DescriptorPublicKey::XPub(xpub) => xpub.xkey.to_string(),
        DescriptorPublicKey::MultiXPub(xpub) => xpub.xkey.to_string(),
    }
}

/// Splits a normalized policy into the conditions that satisfy it.
///
/// Sub-policies without timelocks stay whole (a `2 of 3` stays one part), so
/// only branches that differ in their timelocks are split apart.
fn expand(policy: &Policy<DescriptorPublicKey>) -> Result<Vec<Condition>, SpendingPathError> {
    let conditions = match policy {
        Policy::Unsatisfiable => Vec::new(),
        Policy::Trivial => vec![Condition::empty()],
        Policy::Older(lock) => vec![Condition {
            older: Some(*lock),
            ..Condition::empty()
        }],
        Policy::After(lock) => vec![Condition {
            after: Some(*lock),
            ..Condition::empty()
        }],
        Policy::Thresh(thresh) if contains_timelock(policy) => {
            let subs: Vec<Vec<Condition>> = thresh
                .iter()
                .map(|sub| expand(sub))
                .collect::<Result<_, _>>()?;
            expand_threshold(thresh.k(), &subs)?
        }
        other => vec![Condition {
            parts: vec![Arc::new(other.clone())],
            ..Condition::empty()
        }],
    };
    if conditions.len() > MAX_CONDITIONS {
        return Err(SpendingPathError::TooComplex);
    }
    Ok(conditions)
}

fn contains_timelock(policy: &Policy<DescriptorPublicKey>) -> bool {
    !policy.relative_timelocks().is_empty() || !policy.absolute_timelocks().is_empty()
}

/// Every way to satisfy `k` of the sub-policies, each given as its conditions.
fn expand_threshold(
    k: usize,
    subs: &[Vec<Condition>],
) -> Result<Vec<Condition>, SpendingPathError> {
    let mut results = Vec::new();
    let mut chosen = Vec::with_capacity(k);
    choose(k, 0, subs, &mut chosen, &mut results)?;
    Ok(results)
}

fn choose(
    k: usize,
    start: usize,
    subs: &[Vec<Condition>],
    chosen: &mut Vec<usize>,
    results: &mut Vec<Condition>,
) -> Result<(), SpendingPathError> {
    if chosen.len() == k {
        let mut combined = vec![Condition::empty()];
        for &index in chosen.iter() {
            let mut next = Vec::new();
            for left in &combined {
                for right in &subs[index] {
                    if let Some(both) = left.and(right) {
                        next.push(both);
                    }
                }
            }
            if next.len() > MAX_CONDITIONS {
                return Err(SpendingPathError::TooComplex);
            }
            combined = next;
        }
        results.extend(combined);
        if results.len() > MAX_CONDITIONS {
            return Err(SpendingPathError::TooComplex);
        }
        return Ok(());
    }
    for index in start..subs.len() {
        if subs.len() - index < k - chosen.len() {
            break;
        }
        chosen.push(index);
        choose(k, index + 1, subs, chosen, results)?;
        chosen.pop();
    }
    Ok(())
}

/// Renders a timelock-free policy for people: `+` joins requirements that
/// must all be met, and `k-of-n (..)` needs any `k` of the listed items.
fn render(
    policy: &Policy<DescriptorPublicKey>,
    label: &dyn Fn(&DescriptorPublicKey) -> String,
) -> String {
    match policy {
        Policy::Trivial => "anyone".to_string(),
        Policy::Unsatisfiable => "nobody".to_string(),
        Policy::Key(key) => label(key),
        Policy::Sha256(_) | Policy::Hash256(_) | Policy::Ripemd160(_) | Policy::Hash160(_) => {
            "hash preimage".to_string()
        }
        Policy::Older(lock) => Timelock::from_relative(*lock).canonical(),
        Policy::After(lock) => Timelock::from_absolute(*lock).canonical(),
        Policy::Thresh(thresh) => {
            let rendered: Vec<String> = thresh.iter().map(|sub| render(sub, label)).collect();
            if thresh.k() == thresh.n() {
                rendered.join(" + ")
            } else {
                format!("{}-of-{} ({})", thresh.k(), thresh.n(), rendered.join(", "))
            }
        }
    }
}

/// Where a coin sits in the chain, for working out its openings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CoinPosition {
    /// Confirmed in the block at `height`, whose header time is `time`.
    Confirmed { height: u32, time: u64 },
    /// Not confirmed yet: relative timelocks have not started counting.
    Unconfirmed,
}

/// When one timelock opens for one coin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Opening {
    /// The first block height that can include a spend.
    Height { height: u32 },
    /// The UNIX time from which a spend is valid. For relative time locks
    /// this uses the confirming block's header time; consensus uses median
    /// time past, which is usually about an hour earlier.
    Time { unix_time: u64 },
}

/// When `timelock` opens for a coin at `position`. `None` while the coin is
/// unconfirmed and the timelock is relative: it has not started counting.
pub(crate) fn timelock_opening(timelock: Timelock, position: CoinPosition) -> Option<Opening> {
    match (timelock, position) {
        (Timelock::RelativeBlocks { blocks }, CoinPosition::Confirmed { height, .. }) => {
            Some(Opening::Height {
                height: height.saturating_add(u32::from(blocks)),
            })
        }
        (Timelock::RelativeTime { units }, CoinPosition::Confirmed { time, .. }) => {
            Some(Opening::Time {
                unix_time: time.saturating_add(u64::from(units) * RELATIVE_TIME_UNIT_SECS),
            })
        }
        (Timelock::RelativeBlocks { .. } | Timelock::RelativeTime { .. }, _) => None,
        (Timelock::AbsoluteHeight { height }, _) => Some(Opening::Height {
            height: height.saturating_add(1),
        }),
        (Timelock::AbsoluteTime { unix_time }, _) => Some(Opening::Time {
            unix_time: u64::from(unix_time),
        }),
    }
}

/// The chain tip and clock an opening is compared against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChainNow {
    /// Height of the best block the wallet knows.
    pub tip_height: u32,
    /// Current UNIX time.
    pub unix_time: u64,
}

impl Opening {
    /// Whether a spend on the path could be mined in the next block.
    pub(crate) fn is_open(self, now: ChainNow) -> bool {
        match self {
            Opening::Height { height } => now.tip_height.saturating_add(1) >= height,
            Opening::Time { unix_time } => now.unix_time >= unix_time,
        }
    }

    /// Estimated UNIX time of the opening, assuming one block every
    /// [`AVERAGE_BLOCK_SECS`] from now.
    pub(crate) fn estimated_unix_time(self, now: ChainNow) -> u64 {
        match self {
            Opening::Height { height } => {
                let next_height = now.tip_height.saturating_add(1);
                let blocks_left = u64::from(height.saturating_sub(next_height));
                now.unix_time
                    .saturating_add(blocks_left * AVERAGE_BLOCK_SECS)
            }
            Opening::Time { unix_time } => unix_time,
        }
    }

    /// Whether this opening comes after `other`, by estimated time and then,
    /// for openings of the same kind, by their exact height or time.
    fn is_after(self, other: Opening, now: ChainNow) -> bool {
        let (own, theirs) = (
            self.estimated_unix_time(now),
            other.estimated_unix_time(now),
        );
        if own != theirs {
            return own > theirs;
        }
        match (self, other) {
            (Opening::Height { height }, Opening::Height { height: other }) => height > other,
            (Opening::Time { unix_time }, Opening::Time { unix_time: other }) => unix_time > other,
            _ => false,
        }
    }
}

/// When a spending path opens for one coin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PathOpening {
    /// The opening of the timelock that passes last: the path can spend the
    /// coin once this one has passed.
    pub opening: Opening,
    /// Whether every timelock on the path has passed for the coin.
    pub open: bool,
}

/// When `path` opens for a coin at `position`: every timelock on the path
/// must have passed. `None` while a relative timelock has not started
/// counting, and for a path without timelocks.
pub(crate) fn path_opening(
    path: &SpendingPath,
    position: CoinPosition,
    now: ChainNow,
) -> Option<PathOpening> {
    let mut last: Option<Opening> = None;
    let mut open = true;
    for timelock in &path.timelocks {
        let opening = timelock_opening(*timelock, position)?;
        open &= opening.is_open(now);
        if last.is_none_or(|last| opening.is_after(last, now)) {
            last = Some(opening);
        }
    }
    last.map(|opening| PathOpening { opening, open })
}

#[cfg(test)]
mod tests {
    use super::*;
    use miniscript::bitcoin::Network;
    use miniscript::bitcoin::bip32::{Xpriv, Xpub};
    use miniscript::bitcoin::secp256k1::Secp256k1;

    /// A test-only extended public key from a fixed seed.
    fn xpub(seed: u8) -> String {
        let secp = Secp256k1::new();
        let master = Xpriv::new_master(Network::Testnet, &[seed; 32]).unwrap();
        Xpub::from_priv(&secp, &master).to_string()
    }

    fn fingerprint(seed: u8) -> String {
        let secp = Secp256k1::new();
        let master = Xpriv::new_master(Network::Testnet, &[seed; 32]).unwrap();
        Xpub::from_priv(&secp, &master).fingerprint().to_string()
    }

    fn key(seed: u8) -> String {
        format!("{}/<0;1>/*", xpub(seed))
    }

    fn timelocked(paths: &[SpendingPath]) -> Vec<&SpendingPath> {
        paths.iter().filter(|path| path.is_timelocked()).collect()
    }

    #[test]
    fn single_key_and_plain_multisig_have_no_timelocked_paths() {
        for descriptor in [
            format!("wpkh({})", key(1)),
            format!("wsh(sortedmulti(2,{},{},{}))", key(1), key(2), key(3)),
            format!("tr({})", key(1)),
        ] {
            let paths = spending_paths(&descriptor).unwrap();
            assert_eq!(paths.len(), 1, "{descriptor}");
            assert!(timelocked(&paths).is_empty(), "{descriptor}");
        }
    }

    #[test]
    fn plain_multisig_lists_its_signers() {
        let descriptor = format!("wsh(sortedmulti(2,{},{},{}))", key(1), key(2), key(3));
        let paths = spending_paths(&descriptor).unwrap();
        assert_eq!(paths[0].min_signatures, Some(2));
        assert_eq!(paths[0].fingerprints.len(), 3);
        assert!(
            paths[0].signers.starts_with("2-of-3 ("),
            "{}",
            paths[0].signers
        );
    }

    #[test]
    fn delayed_cosigner_vault_has_one_recovery_path() {
        // 2 of 3 always, plus either the co-signer C or 26280 blocks.
        let descriptor = format!(
            "wsh(and_v(or_c(pk({c}),v:older(26280)),multi(2,{a},{b},{d})))",
            a = key(1),
            b = key(2),
            c = key(3),
            d = key(4),
        );
        let paths = spending_paths(&descriptor).unwrap();
        assert_eq!(paths.len(), 2);

        let normal = &paths[0];
        assert!(normal.timelocks.is_empty());
        assert_eq!(normal.min_signatures, Some(3));
        assert!(normal.fingerprints.contains(&fingerprint(3)));

        let recovery = &paths[1];
        assert_eq!(
            recovery.timelocks,
            vec![Timelock::RelativeBlocks { blocks: 26280 }]
        );
        assert_eq!(recovery.min_signatures, Some(2));
        assert!(!recovery.fingerprints.contains(&fingerprint(3)));
        assert!(
            recovery.signers.starts_with("2-of-3 ("),
            "{}",
            recovery.signers
        );
    }

    #[test]
    fn liana_style_policy_lists_each_recovery_path_in_order() {
        // Primary key, then a recovery key after ~6 months and an heir after ~12.
        let descriptor = format!(
            "wsh(or_d(pk({primary}),or_i(and_v(v:pkh({recovery}),older(26280)),and_v(v:pkh({heir}),older(52560)))))",
            primary = key(1),
            recovery = key(2),
            heir = key(3),
        );
        let paths = spending_paths(&descriptor).unwrap();
        let locks: Vec<&[Timelock]> = paths.iter().map(|path| &path.timelocks[..]).collect();
        assert_eq!(
            locks,
            vec![
                &[][..],
                &[Timelock::RelativeBlocks { blocks: 26280 }][..],
                &[Timelock::RelativeBlocks { blocks: 52560 }][..],
            ]
        );
        assert_eq!(paths[1].fingerprints, vec![fingerprint(2)]);
        assert_eq!(paths[2].fingerprints, vec![fingerprint(3)]);
    }

    #[test]
    fn taproot_with_unspendable_internal_key_has_no_key_path() {
        let nums = "50929b74c1a04954b78b4b6035e97a5e078a5a0f28ec96d547bfee9ace803ac0";
        let descriptor = format!(
            "tr({nums},{{pk({primary}),and_v(v:pk({recovery}),older(4320))}})",
            primary = key(1),
            recovery = key(2),
        );
        let paths = spending_paths(&descriptor).unwrap();
        assert_eq!(paths.len(), 2);
        assert!(
            paths.iter().all(|path| !path.signers.contains("50929b74")),
            "{paths:?}"
        );
        assert_eq!(
            timelocked(&paths)[0].timelocks,
            vec![Timelock::RelativeBlocks { blocks: 4320 }]
        );
    }

    #[test]
    fn taproot_key_path_with_a_real_key_stays_a_normal_path() {
        let descriptor = format!(
            "tr({internal},and_v(v:pk({recovery}),after(900000)))",
            internal = key(1),
            recovery = key(2),
        );
        let paths = spending_paths(&descriptor).unwrap();
        assert!(paths[0].timelocks.is_empty());
        assert_eq!(paths[0].fingerprints, vec![fingerprint(1)]);
        assert_eq!(
            paths[1].timelocks,
            vec![Timelock::AbsoluteHeight { height: 900_000 }]
        );
    }

    /// A key that needs both `older()` and `after()`.
    const BOTH_TIMELOCKS: &str = "wsh(and_v(v:pk(0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798),and_v(v:older(4320),after(900000))))";

    fn chain_at(tip_height: u32) -> ChainNow {
        ChainNow {
            tip_height,
            unix_time: 1_700_000_000,
        }
    }

    #[test]
    fn a_path_with_older_and_after_keeps_both_timelocks() {
        let paths = spending_paths(BOTH_TIMELOCKS).unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(
            paths[0].timelocks,
            vec![
                Timelock::RelativeBlocks { blocks: 4320 },
                Timelock::AbsoluteHeight { height: 900_000 },
            ]
        );
        assert!(paths[0].has_relative_timelock());
    }

    #[test]
    fn a_path_with_older_and_after_opens_when_both_have_passed() {
        let path = &spending_paths(BOTH_TIMELOCKS).unwrap()[0];
        let coin = CoinPosition::Confirmed {
            height: 800_000,
            time: 1_600_000_000,
        };

        // `older(4320)` has passed at tip 804,319, `after(900000)` has not.
        for tip in [804_319, 804_320, 899_999] {
            let opening = path_opening(path, coin, chain_at(tip)).unwrap();
            assert!(!opening.open, "tip {tip}");
            assert_eq!(opening.opening, Opening::Height { height: 900_001 });
        }
        let opening = path_opening(path, coin, chain_at(900_000)).unwrap();
        assert!(opening.open);
        assert_eq!(opening.opening, Opening::Height { height: 900_001 });
    }

    #[test]
    fn a_path_with_older_and_after_waits_for_the_relative_one_on_a_late_coin() {
        let path = &spending_paths(BOTH_TIMELOCKS).unwrap()[0];
        // Confirmed after `after(900000)` passed: only `older(4320)` is left.
        let coin = CoinPosition::Confirmed {
            height: 899_000,
            time: 1_600_000_000,
        };

        let waiting = path_opening(path, coin, chain_at(903_318)).unwrap();
        assert!(!waiting.open);
        assert_eq!(waiting.opening, Opening::Height { height: 903_320 });
        assert!(path_opening(path, coin, chain_at(903_319)).unwrap().open);

        // An unconfirmed coin has not started its relative timelock.
        assert_eq!(
            path_opening(path, CoinPosition::Unconfirmed, chain_at(950_000)),
            None
        );
    }

    #[test]
    fn mixed_height_and_time_timelocks_wait_for_the_later_one() {
        let now = ChainNow {
            tip_height: 800_000,
            unix_time: 1_700_000_000,
        };
        let coin = CoinPosition::Confirmed {
            height: 799_000,
            time: 1_690_000_000,
        };
        let path = |unix_time: u32| SpendingPath {
            id: "path".to_string(),
            signers: "aabbccdd".to_string(),
            fingerprints: vec!["aabbccdd".to_string()],
            min_signatures: Some(1),
            timelocks: vec![
                Timelock::RelativeBlocks { blocks: 1_144 },
                Timelock::AbsoluteTime { unix_time },
            ],
        };

        // The relative timelock opens at block 800,144, about a day away.
        let time_first = path_opening(&path(1_700_000_600), coin, now).unwrap();
        assert!(!time_first.open);
        assert_eq!(time_first.opening, Opening::Height { height: 800_144 });

        let time_last = path_opening(&path(1_700_200_000), coin, now).unwrap();
        assert_eq!(
            time_last.opening,
            Opening::Time {
                unix_time: 1_700_200_000
            }
        );

        // The relative timelock alone is not enough.
        let later = ChainNow {
            tip_height: 800_143,
            ..now
        };
        assert!(
            !path_opening(&path(1_700_200_000), coin, later)
                .unwrap()
                .open
        );
        assert!(
            path_opening(&path(1_700_000_000), coin, later)
                .unwrap()
                .open
        );
    }

    #[test]
    fn a_path_without_timelocks_has_no_opening() {
        let paths = spending_paths(&format!("wpkh({})", key(1))).unwrap();
        let coin = CoinPosition::Confirmed { height: 1, time: 1 };
        assert_eq!(path_opening(&paths[0], coin, chain_at(10)), None);
    }

    #[test]
    fn path_ids_are_stable_and_distinct() {
        let descriptor = format!(
            "wsh(or_d(pk({}),and_v(v:pkh({}),older(144))))",
            key(1),
            key(2)
        );
        let first = spending_paths(&descriptor).unwrap();
        let second = spending_paths(&descriptor).unwrap();
        assert_eq!(first, second);
        assert_ne!(first[0].id, first[1].id);
        assert_eq!(first[0].id.len(), 16);
    }

    #[test]
    fn receive_change_and_multipath_descriptors_share_path_ids() {
        let with_branch = |branch: &str| {
            spending_paths(&format!(
                "wsh(or_d(pk({}/{branch}),and_v(v:pkh({}/{branch}),older(144))))",
                xpub(1),
                xpub(2)
            ))
            .unwrap()
        };
        let receive = with_branch("0/*");
        assert_eq!(receive, with_branch("1/*"));
        assert_eq!(receive, with_branch("<0;1>/*"));
    }

    #[test]
    fn invalid_descriptor_is_reported() {
        assert!(matches!(
            spending_paths("wsh(not a descriptor)"),
            Err(SpendingPathError::InvalidDescriptor(_))
        ));
    }

    #[test]
    fn relative_openings_count_from_confirmation() {
        let confirmed = CoinPosition::Confirmed {
            height: 800_000,
            time: 1_700_000_000,
        };
        assert_eq!(
            timelock_opening(Timelock::RelativeBlocks { blocks: 144 }, confirmed),
            Some(Opening::Height { height: 800_144 })
        );
        assert_eq!(
            timelock_opening(Timelock::RelativeTime { units: 10 }, confirmed),
            Some(Opening::Time {
                unix_time: 1_700_005_120
            })
        );
        assert_eq!(
            timelock_opening(
                Timelock::RelativeBlocks { blocks: 144 },
                CoinPosition::Unconfirmed
            ),
            None
        );
    }

    #[test]
    fn absolute_openings_ignore_confirmation() {
        for position in [
            CoinPosition::Unconfirmed,
            CoinPosition::Confirmed { height: 1, time: 1 },
        ] {
            assert_eq!(
                timelock_opening(Timelock::AbsoluteHeight { height: 900_000 }, position),
                Some(Opening::Height { height: 900_001 })
            );
            assert_eq!(
                timelock_opening(
                    Timelock::AbsoluteTime {
                        unix_time: 1_800_000_000
                    },
                    position
                ),
                Some(Opening::Time {
                    unix_time: 1_800_000_000
                })
            );
        }
    }

    #[test]
    fn height_opening_is_open_when_the_next_block_reaches_it() {
        let opening = Opening::Height { height: 800_144 };
        let before = ChainNow {
            tip_height: 800_142,
            unix_time: 1_700_000_000,
        };
        let at = ChainNow {
            tip_height: 800_143,
            ..before
        };
        assert!(!opening.is_open(before));
        assert!(opening.is_open(at));
        assert_eq!(opening.estimated_unix_time(before), 1_700_000_600);
        assert_eq!(opening.estimated_unix_time(at), 1_700_000_000);
    }

    #[test]
    fn time_opening_is_open_from_its_time() {
        let now = ChainNow {
            tip_height: 1,
            unix_time: 1_700_000_000,
        };
        assert!(
            Opening::Time {
                unix_time: 1_700_000_000
            }
            .is_open(now)
        );
        assert!(
            !Opening::Time {
                unix_time: 1_700_000_001
            }
            .is_open(now)
        );
    }

    #[test]
    fn relative_and_absolute_kinds() {
        assert!(Timelock::RelativeBlocks { blocks: 1 }.is_relative());
        assert!(Timelock::RelativeTime { units: 1 }.is_relative());
        assert!(!Timelock::AbsoluteHeight { height: 1 }.is_relative());
        assert!(!Timelock::AbsoluteTime { unix_time: 1 }.is_relative());
    }
}
