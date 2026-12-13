//! The metadata database: users, wallets, contacts, transactions and alerts
//! in `SQLite`, reached through [`MetadataDb`]. Each submodule adds
//! the `MetadataDb` methods for one area.

mod alert;
mod contact;
mod db;
mod integrity;
mod pool;
mod status;
mod transaction;
mod types;
mod user;
mod wallet;

pub use alert::CreateBalanceAlertInput;
pub use contact::ContactNotificationSettings;
pub use pool::MetadataDb;
pub use status::{
    NotificationDeliveryStatus, TransactionStatus, UnknownValueError, WalletStatus, WalletType,
};
pub use types::*;
pub use user::{NtfyCredentials, PreferenceChanges};
