//! User-scoped `MetadataDb` methods, split by responsibility.
//!
//! Every submodule adds an `impl MetadataDb` block. Only `preferences` also
//! defines public types, re-exported below.

mod accounts;
mod lockout;
mod ntfy;
mod preferences;
mod rate_limit;
mod seed;
mod sessions;
pub use preferences::{NtfyCredentials, PreferenceChanges};
