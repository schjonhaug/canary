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
//!
//! Whether a path is open is decided the way consensus decides it: block
//! timelocks by height, time timelocks by median time past (BIP 113, see
//! [`super::median_time`]), never by a wall clock or a single header time.

use miniscript::bitcoin::hashes::{Hash, sha256};
use miniscript::bitcoin::{absolute, relative};
use miniscript::descriptor::{DescriptorPublicKey, SinglePubKey};
use miniscript::policy::{Liftable, semantic::Policy};
use miniscript::{AbsLockTime, Descriptor, ForEachKey, RelLockTime, Threshold};
use serde::{Deserialize, Serialize};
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Timelock {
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

    /// Whether this timelock is compared with median time past rather than
    /// with a block height.
    pub(crate) fn is_time_based(self) -> bool {
        matches!(
            self,
            Timelock::RelativeTime { .. } | Timelock::AbsoluteTime { .. }
        )
    }

    fn from_relative(lock: RelLockTime) -> Self {
        relative::LockTime::from(lock).into()
    }

    fn from_absolute(lock: AbsLockTime) -> Self {
        absolute::LockTime::from(lock).into()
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

impl From<relative::LockTime> for Timelock {
    fn from(lock: relative::LockTime) -> Self {
        match lock {
            relative::LockTime::Blocks(height) => Timelock::RelativeBlocks {
                blocks: height.value(),
            },
            relative::LockTime::Time(time) => Timelock::RelativeTime {
                units: time.value(),
            },
        }
    }
}

impl From<absolute::LockTime> for Timelock {
    fn from(lock: absolute::LockTime) -> Self {
        match lock {
            absolute::LockTime::Blocks(height) => Timelock::AbsoluteHeight {
                height: height.to_consensus_u32(),
            },
            absolute::LockTime::Seconds(time) => Timelock::AbsoluteTime {
                unix_time: time.to_consensus_u32(),
            },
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
    Ok(path_requirements(&descriptor)?
        .into_iter()
        .map(|requirements| requirements.path)
        .collect())
}

/// A spending path together with the key requirements that satisfy it, for
/// telling which path a spend went through (see [`super::spent_paths`]).
pub(super) struct PathRequirements {
    pub(super) path: SpendingPath,
    /// Requirements free of timelocks that must all be met, over the
    /// descriptor's own keys.
    pub(super) parts: Vec<Arc<Policy<DescriptorPublicKey>>>,
}

/// The spending paths of a parsed descriptor with their key requirements, in
/// the order of [`spending_paths`].
pub(super) fn path_requirements(
    descriptor: &Descriptor<DescriptorPublicKey>,
) -> Result<Vec<PathRequirements>, SpendingPathError> {
    let policy = lift_spendable(descriptor)?.normalized();

    let mut paths: Vec<PathRequirements> = Vec::new();
    for condition in expand(&policy)? {
        let parts = condition.parts.clone();
        let path = condition.into_path();
        if !paths.iter().any(|existing| existing.path.id == path.id) {
            paths.push(PathRequirements { path, parts });
        }
    }
    paths.sort_by_key(|requirements| sort_key(&requirements.path));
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
    /// Confirmed in the block at `height`. `time_baseline` is the median
    /// time past of the block before it, which relative time locks count
    /// from (BIP 68); `None` when it was not looked up.
    Confirmed {
        height: u32,
        time_baseline: Option<u64>,
    },
    /// Not confirmed yet: relative timelocks have not started counting.
    Unconfirmed,
}

/// The chain tip that timelocks are compared with. Wall clocks play no part:
/// they only serve to estimate dates (see [`Opening::estimated_unix_time`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChainTip {
    /// Height of the best block the wallet knows.
    pub height: u32,
    /// Median time past of that block, which decides whether the next block
    /// can include a time-locked spend (BIP 113). `None` when it was not
    /// looked up.
    pub median_time_past: Option<u64>,
}

/// A time-based timelock was evaluated without the median time past it is
/// compared with. Callers look the block times up for wallets that have such
/// a timelock, so nothing is ever guessed from another clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("median time past is needed to evaluate a time-based timelock")]
pub(crate) struct MedianTimeMissing;

/// When one timelock opens for one coin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Opening {
    /// The first block height that can include a spend.
    Height { height: u32 },
    /// The lowest median time past of the chain tip at which the next block
    /// can include a spend. Wall clocks pass this time about an hour before
    /// the chain's median time does.
    MedianTime { unix_time: u64 },
}

/// When `timelock` opens for a coin at `position`, by the consensus rules of
/// BIP 68 and BIP 113. `None` while the coin is unconfirmed and the timelock
/// is relative: it has not started counting.
///
/// # Errors
///
/// Returns [`MedianTimeMissing`] for a relative time lock on a confirmed coin
/// whose `time_baseline` was not looked up.
pub(crate) fn timelock_opening(
    timelock: Timelock,
    position: CoinPosition,
) -> Result<Option<Opening>, MedianTimeMissing> {
    let opening = match (timelock, position) {
        (Timelock::RelativeBlocks { blocks }, CoinPosition::Confirmed { height, .. }) => {
            Opening::Height {
                height: height.saturating_add(u32::from(blocks)),
            }
        }
        (Timelock::RelativeTime { units }, CoinPosition::Confirmed { time_baseline, .. }) => {
            Opening::MedianTime {
                unix_time: time_baseline
                    .ok_or(MedianTimeMissing)?
                    .saturating_add(u64::from(units) * RELATIVE_TIME_UNIT_SECS),
            }
        }
        (Timelock::RelativeBlocks { .. } | Timelock::RelativeTime { .. }, _) => return Ok(None),
        // `after(n)` needs a transaction lock time of at least `n`, and a
        // transaction is final only in a block above its lock time, or one
        // whose previous block has a median time past above it.
        (Timelock::AbsoluteHeight { height }, _) => Opening::Height {
            height: height.saturating_add(1),
        },
        (Timelock::AbsoluteTime { unix_time }, _) => Opening::MedianTime {
            unix_time: u64::from(unix_time).saturating_add(1),
        },
    };
    Ok(Some(opening))
}

impl Opening {
    /// How far away the opening is on the chain's own clock, 0 once the next
    /// block can include a spend: the blocks still to come at
    /// [`AVERAGE_BLOCK_SECS`] each, or how far the tip's median time past is
    /// from the one needed.
    ///
    /// # Errors
    ///
    /// Returns [`MedianTimeMissing`] for a time-based opening when the tip's
    /// median time past was not looked up.
    pub(crate) fn remaining_secs(self, tip: ChainTip) -> Result<u64, MedianTimeMissing> {
        match self {
            Opening::Height { height } => {
                let next_height = tip.height.saturating_add(1);
                Ok(u64::from(height.saturating_sub(next_height)) * AVERAGE_BLOCK_SECS)
            }
            Opening::MedianTime { unix_time } => {
                Ok(unix_time.saturating_sub(tip.median_time_past.ok_or(MedianTimeMissing)?))
            }
        }
    }

    /// A date to show for the opening. A block height is estimated from the
    /// wall clock at one block every [`AVERAGE_BLOCK_SECS`], counting forward
    /// from the block after `tip_height`, or back from it for a height the
    /// chain has already passed; a median time is shown as it is. This
    /// estimate never decides whether a path is open.
    pub(crate) fn estimated_unix_time(self, tip_height: u32, now_unix: u64) -> u64 {
        match self {
            Opening::Height { height } => {
                let next_height = tip_height.saturating_add(1);
                let blocks_left = u64::from(height.saturating_sub(next_height));
                let blocks_ago = u64::from(next_height.saturating_sub(height));
                now_unix
                    .saturating_add(blocks_left * AVERAGE_BLOCK_SECS)
                    .saturating_sub(blocks_ago * AVERAGE_BLOCK_SECS)
            }
            Opening::MedianTime { unix_time } => unix_time,
        }
    }

    /// Whether this opening comes after `other`, which is equally far away:
    /// only openings of the same kind can be told apart.
    fn is_later_than(self, other: Opening) -> bool {
        match (self, other) {
            (Opening::Height { height }, Opening::Height { height: other }) => height > other,
            (Opening::MedianTime { unix_time }, Opening::MedianTime { unix_time: other }) => {
                unix_time > other
            }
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
    /// How far away that opening is on the chain's own clock (see
    /// [`Opening::remaining_secs`]); 0 once every timelock has passed.
    pub remaining_secs: u64,
}

impl PathOpening {
    /// Whether every timelock on the path has passed for the coin, so the
    /// next block can include a spend.
    pub(crate) fn is_open(&self) -> bool {
        self.remaining_secs == 0
    }
}

/// When `path` opens for a coin at `position`: every timelock on the path
/// must have passed. `None` while a relative timelock has not started
/// counting, and for a path without timelocks.
///
/// # Errors
///
/// Returns [`MedianTimeMissing`] when the path has a time-based timelock and
/// `position` or `tip` lacks the median time past it is compared with.
pub(crate) fn path_opening(
    path: &SpendingPath,
    position: CoinPosition,
    tip: ChainTip,
) -> Result<Option<PathOpening>, MedianTimeMissing> {
    let mut last: Option<PathOpening> = None;
    for timelock in &path.timelocks {
        let Some(opening) = timelock_opening(*timelock, position)? else {
            return Ok(None);
        };
        let remaining_secs = opening.remaining_secs(tip)?;
        let is_last = last.is_none_or(|last| {
            remaining_secs > last.remaining_secs
                || (remaining_secs == last.remaining_secs && opening.is_later_than(last.opening))
        });
        if is_last {
            last = Some(PathOpening {
                opening,
                remaining_secs,
            });
        }
    }
    Ok(last)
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

    /// A tip whose median time past was not looked up: enough for timelocks
    /// that count blocks.
    fn tip_at(height: u32) -> ChainTip {
        ChainTip {
            height,
            median_time_past: None,
        }
    }

    fn confirmed_at(height: u32) -> CoinPosition {
        CoinPosition::Confirmed {
            height,
            time_baseline: None,
        }
    }

    fn path_with(timelocks: Vec<Timelock>) -> SpendingPath {
        SpendingPath {
            id: "path".to_string(),
            signers: "aabbccdd".to_string(),
            fingerprints: vec!["aabbccdd".to_string()],
            min_signatures: Some(1),
            timelocks,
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
        let coin = confirmed_at(800_000);

        // `older(4320)` has passed at tip 804,319, `after(900000)` has not.
        for tip in [804_319, 804_320, 899_999] {
            let opening = path_opening(path, coin, tip_at(tip)).unwrap().unwrap();
            assert!(!opening.is_open(), "tip {tip}");
            assert_eq!(opening.opening, Opening::Height { height: 900_001 });
        }
        let opening = path_opening(path, coin, tip_at(900_000)).unwrap().unwrap();
        assert!(opening.is_open());
        assert_eq!(opening.opening, Opening::Height { height: 900_001 });
    }

    #[test]
    fn a_path_with_older_and_after_waits_for_the_relative_one_on_a_late_coin() {
        let path = &spending_paths(BOTH_TIMELOCKS).unwrap()[0];
        // Confirmed after `after(900000)` passed: only `older(4320)` is left.
        let coin = confirmed_at(899_000);

        let waiting = path_opening(path, coin, tip_at(903_318)).unwrap().unwrap();
        assert!(!waiting.is_open());
        assert_eq!(waiting.opening, Opening::Height { height: 903_320 });
        assert_eq!(waiting.remaining_secs, AVERAGE_BLOCK_SECS);
        let open = path_opening(path, coin, tip_at(903_319)).unwrap().unwrap();
        assert!(open.is_open());

        // An unconfirmed coin has not started its relative timelock.
        assert_eq!(
            path_opening(path, CoinPosition::Unconfirmed, tip_at(950_000)),
            Ok(None)
        );
    }

    #[test]
    fn mixed_height_and_time_timelocks_wait_for_the_later_one() {
        let tip = ChainTip {
            height: 800_000,
            median_time_past: Some(1_700_000_000),
        };
        let coin = confirmed_at(799_000);
        let path = |unix_time: u32| {
            path_with(vec![
                Timelock::RelativeBlocks { blocks: 1_144 },
                Timelock::AbsoluteTime { unix_time },
            ])
        };

        // The relative timelock opens at block 800,144, about a day away.
        let time_first = path_opening(&path(1_700_000_600), coin, tip)
            .unwrap()
            .unwrap();
        assert!(!time_first.is_open());
        assert_eq!(time_first.opening, Opening::Height { height: 800_144 });
        assert_eq!(time_first.remaining_secs, 143 * AVERAGE_BLOCK_SECS);

        let time_last = path_opening(&path(1_700_200_000), coin, tip)
            .unwrap()
            .unwrap();
        assert_eq!(
            time_last.opening,
            Opening::MedianTime {
                unix_time: 1_700_200_001
            }
        );
        assert_eq!(time_last.remaining_secs, 200_001);

        // The relative timelock alone is not enough.
        let later = ChainTip {
            height: 800_143,
            ..tip
        };
        let waiting = path_opening(&path(1_700_200_000), coin, later)
            .unwrap()
            .unwrap();
        assert!(!waiting.is_open());
        let open = path_opening(&path(1_699_999_999), coin, later)
            .unwrap()
            .unwrap();
        assert!(open.is_open());
    }

    #[test]
    fn a_path_without_timelocks_has_no_opening() {
        let paths = spending_paths(&format!("wpkh({})", key(1))).unwrap();
        assert_eq!(
            path_opening(&paths[0], confirmed_at(1), tip_at(10)),
            Ok(None)
        );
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
    fn relative_block_openings_count_from_the_confirming_block() {
        assert_eq!(
            timelock_opening(
                Timelock::RelativeBlocks { blocks: 144 },
                confirmed_at(800_000)
            ),
            Ok(Some(Opening::Height { height: 800_144 }))
        );
        for timelock in [
            Timelock::RelativeBlocks { blocks: 144 },
            Timelock::RelativeTime { units: 10 },
        ] {
            assert_eq!(
                timelock_opening(timelock, CoinPosition::Unconfirmed),
                Ok(None)
            );
        }
    }

    #[test]
    fn relative_time_openings_count_from_the_median_time_before_confirmation() {
        // BIP 68: the countdown starts at the median time past of the block
        // before the one that confirmed the coin, not at that block's own
        // header time, which is usually about an hour later.
        let coin = CoinPosition::Confirmed {
            height: 800_000,
            time_baseline: Some(1_700_000_000),
        };
        assert_eq!(
            timelock_opening(Timelock::RelativeTime { units: 10 }, coin),
            Ok(Some(Opening::MedianTime {
                unix_time: 1_700_005_120
            }))
        );
        // Without the baseline nothing is guessed.
        assert_eq!(
            timelock_opening(Timelock::RelativeTime { units: 10 }, confirmed_at(800_000)),
            Err(MedianTimeMissing)
        );
    }

    #[test]
    fn absolute_openings_ignore_confirmation() {
        for position in [CoinPosition::Unconfirmed, confirmed_at(1)] {
            assert_eq!(
                timelock_opening(Timelock::AbsoluteHeight { height: 900_000 }, position),
                Ok(Some(Opening::Height { height: 900_001 }))
            );
            // BIP 113: the median time past must be above the lock time.
            assert_eq!(
                timelock_opening(
                    Timelock::AbsoluteTime {
                        unix_time: 1_800_000_000
                    },
                    position
                ),
                Ok(Some(Opening::MedianTime {
                    unix_time: 1_800_000_001
                }))
            );
        }
    }

    #[test]
    fn height_opening_has_nothing_left_when_the_next_block_reaches_it() {
        let opening = Opening::Height { height: 800_144 };
        assert_eq!(opening.remaining_secs(tip_at(800_142)), Ok(600));
        assert_eq!(opening.remaining_secs(tip_at(800_143)), Ok(0));
        assert_eq!(opening.remaining_secs(tip_at(800_144)), Ok(0));

        // The date shown is an estimate from the wall clock.
        assert_eq!(
            opening.estimated_unix_time(800_142, 1_700_000_000),
            1_700_000_600
        );
        assert_eq!(
            opening.estimated_unix_time(800_143, 1_700_000_000),
            1_700_000_000
        );
        // A height the chain passed 144 blocks ago is dated about a day back.
        assert_eq!(
            opening.estimated_unix_time(800_143 + 144, 1_700_000_000),
            1_700_000_000 - 86_400
        );
    }

    #[test]
    fn absolute_time_opens_when_median_time_past_is_above_the_lock_time() {
        let path = path_with(vec![Timelock::AbsoluteTime {
            unix_time: 1_800_000_000,
        }]);
        let at = |median_time_past: u64| {
            let tip = ChainTip {
                height: 900_000,
                median_time_past: Some(median_time_past),
            };
            path_opening(&path, CoinPosition::Unconfirmed, tip)
                .unwrap()
                .unwrap()
        };

        // The boundary is strict: equal is not enough.
        assert!(!at(1_799_999_999).is_open());
        assert!(!at(1_800_000_000).is_open());
        assert_eq!(at(1_800_000_000).remaining_secs, 1);
        assert!(at(1_800_000_001).is_open());
    }

    #[test]
    fn relative_time_opens_when_median_time_past_reaches_baseline_plus_delay() {
        // 5,063 units of 512 seconds: 30 days and 256 seconds.
        let path = path_with(vec![Timelock::RelativeTime { units: 5_063 }]);
        let delay = 5_063 * RELATIVE_TIME_UNIT_SECS;
        // The coin's block carries a header time an hour after the median
        // time past of the block before it. Only the latter counts.
        let baseline = 1_700_000_000;
        let coin = CoinPosition::Confirmed {
            height: 800_000,
            time_baseline: Some(baseline),
        };
        let at = |median_time_past: u64| {
            let tip = ChainTip {
                height: 804_400,
                median_time_past: Some(median_time_past),
            };
            path_opening(&path, coin, tip).unwrap().unwrap()
        };

        assert!(!at(baseline + delay - 1).is_open());
        assert_eq!(at(baseline + delay - 1).remaining_secs, 1);
        // The boundary is inclusive, unlike an absolute time lock's.
        assert!(at(baseline + delay).is_open());
        assert_eq!(
            at(baseline).opening,
            Opening::MedianTime {
                unix_time: baseline + delay
            }
        );
    }

    #[test]
    fn time_openings_are_never_decided_without_median_time_past() {
        let absolute = path_with(vec![Timelock::AbsoluteTime { unix_time: 1 }]);
        let relative = path_with(vec![Timelock::RelativeTime { units: 1 }]);
        let known_tip = ChainTip {
            height: 900_000,
            median_time_past: Some(1_800_000_000),
        };

        // A lock time long past still needs the tip's median time past.
        assert_eq!(
            path_opening(&absolute, confirmed_at(1), tip_at(900_000)),
            Err(MedianTimeMissing)
        );
        // A relative time lock needs the coin's baseline as well.
        assert_eq!(
            path_opening(&relative, confirmed_at(1), known_tip),
            Err(MedianTimeMissing)
        );
        assert_eq!(
            Opening::MedianTime { unix_time: 1 }.remaining_secs(tip_at(900_000)),
            Err(MedianTimeMissing)
        );
        // A median time is shown as it is, whatever the wall clock says.
        assert_eq!(
            Opening::MedianTime {
                unix_time: 1_800_000_000
            }
            .estimated_unix_time(900_000, 1_900_000_000),
            1_800_000_000
        );
    }

    #[test]
    fn timelock_kinds() {
        let relative_blocks = Timelock::RelativeBlocks { blocks: 1 };
        let relative_time = Timelock::RelativeTime { units: 1 };
        let absolute_height = Timelock::AbsoluteHeight { height: 1 };
        let absolute_time = Timelock::AbsoluteTime { unix_time: 1 };

        assert!(relative_blocks.is_relative() && relative_time.is_relative());
        assert!(!absolute_height.is_relative() && !absolute_time.is_relative());
        assert!(relative_time.is_time_based() && absolute_time.is_time_based());
        assert!(!relative_blocks.is_time_based() && !absolute_height.is_time_based());
    }
}
