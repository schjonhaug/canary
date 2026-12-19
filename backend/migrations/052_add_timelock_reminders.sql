-- Migration 052: Timelock reminders for wallets with timelocked spending paths
--
-- * contacts.notify_timelock_reminders: per-contact opt-out, on by default,
--   next to the per-contact transaction toggles.
-- * wallet_timelock_reminder_settings: per-wallet switch and lead times in
--   days. A wallet without a row uses the defaults (enabled, 30 and 7 days).
-- * timelock_reminder_deliveries: the reminder outbox. One row per coin,
--   spending path, stage (lead time in days, 0 for the opening itself) and
--   recipient, a contact's notification method. A row is written when the
--   reminder is published and stays pending (delivered_at IS NULL) until a
--   provider reports the delivery, so a failed send is tried again after
--   retry_after and a recipient added later still gets the current stage.
--   Delivery is at least once, and normally once, even across restarts.
-- * timelock_reminder_notification_logs: delivery audit trail, like
--   balance_alert_notification_logs.
-- * wallet_timelock_path_status: coin counts and next opening per timelocked
--   spending path from the latest sync, for the wallet page. Rewritten only
--   when it changes.
--
-- Every statement is safe to re-run if the process stops before the
-- migration is recorded.

ALTER TABLE contacts ADD COLUMN notify_timelock_reminders BOOLEAN NOT NULL DEFAULT 1;

CREATE TABLE IF NOT EXISTS wallet_timelock_reminder_settings (
    wallet_checksum TEXT PRIMARY KEY,
    enabled BOOLEAN NOT NULL DEFAULT 1,
    lead_days TEXT NOT NULL DEFAULT '[30,7]',
    updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
    FOREIGN KEY (wallet_checksum) REFERENCES wallets (checksum) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS timelock_reminder_deliveries (
    wallet_checksum TEXT NOT NULL,
    outpoint TEXT NOT NULL,
    path_id TEXT NOT NULL,
    stage_days INTEGER NOT NULL CHECK (stage_days >= 0),
    notification_method_id TEXT NOT NULL,
    -- The reminder event that last carried this row to the providers.
    reminder_id TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 1 CHECK (attempts >= 1),
    -- Unix time from which an undelivered reminder may be tried again.
    retry_after INTEGER NOT NULL,
    delivered_at DATETIME,
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (wallet_checksum, outpoint, path_id, stage_days, notification_method_id),
    FOREIGN KEY (wallet_checksum) REFERENCES wallets (checksum) ON DELETE CASCADE,
    FOREIGN KEY (notification_method_id) REFERENCES contact_notification_methods (id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_timelock_reminder_deliveries_reminder
    ON timelock_reminder_deliveries (reminder_id);
CREATE INDEX IF NOT EXISTS idx_timelock_reminder_deliveries_method
    ON timelock_reminder_deliveries (notification_method_id);

CREATE TABLE IF NOT EXISTS timelock_reminder_notification_logs (
    id TEXT PRIMARY KEY,
    reminder_id TEXT NOT NULL,
    wallet_checksum TEXT NOT NULL,
    notification_method_id TEXT,
    provider_name TEXT NOT NULL,
    provider_message_id TEXT,
    status TEXT NOT NULL CHECK (status IN ('sent', 'failed', 'delivered')),
    error_message TEXT,
    message_content TEXT NOT NULL,
    contact_name_snapshot TEXT,
    notification_target_snapshot TEXT,
    provider_type_snapshot TEXT,
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
    FOREIGN KEY (wallet_checksum) REFERENCES wallets (checksum) ON DELETE CASCADE,
    FOREIGN KEY (notification_method_id) REFERENCES contact_notification_methods (id) ON DELETE SET NULL
);

CREATE INDEX IF NOT EXISTS idx_timelock_reminder_notification_logs_wallet
    ON timelock_reminder_notification_logs (wallet_checksum);
CREATE INDEX IF NOT EXISTS idx_timelock_reminder_notification_logs_method
    ON timelock_reminder_notification_logs (notification_method_id);
CREATE INDEX IF NOT EXISTS idx_timelock_reminder_notification_logs_created_at
    ON timelock_reminder_notification_logs (created_at);

CREATE TABLE IF NOT EXISTS wallet_timelock_path_status (
    wallet_checksum TEXT PRIMARY KEY,
    paths TEXT NOT NULL,
    updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
    FOREIGN KEY (wallet_checksum) REFERENCES wallets (checksum) ON DELETE CASCADE
);
