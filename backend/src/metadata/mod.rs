//! The metadata database: users, wallets, contacts, transactions, alerts and
//! billing state in `SQLite`, reached through [`MetadataDb`]. Each submodule adds
//! the `MetadataDb` methods for one area.

mod alert;
mod contact;
mod db;
mod integrity;
mod pool;
mod status;
mod support;
mod timelock_reminders;
mod transaction;
mod types;
mod user;
mod wallet;

pub use alert::CreateBalanceAlertInput;
pub use contact::ContactNotificationSettings;
pub use db::StripeEventClaim;
pub use pool::MetadataDb;
pub use status::{
    NotificationDeliveryStatus, SubscriptionStatus, TransactionStatus, UnknownValueError,
    WalletStatus, WalletType,
};
pub use timelock_reminders::{
    DEFAULT_TIMELOCK_REMINDER_LEAD_DAYS, MAX_TIMELOCK_REMINDER_LEAD_DAYS,
    MAX_TIMELOCK_REMINDER_LEAD_TIMES, TimelockPathStatus, TimelockReminderDelivery,
    TimelockReminderKey, TimelockReminderSettings,
};
pub use types::*;
pub use user::{NtfyCredentials, PreferenceChanges};
