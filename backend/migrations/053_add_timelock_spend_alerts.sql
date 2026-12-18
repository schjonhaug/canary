-- Migration 053: Alerts for spends through a timelocked spending path
--
-- * transactions.timelock_spend: the timelocked spending paths a transaction
--   spent its wallet's coins through, as JSON:
--   {"paths":[{"path_id":..,"signers":..,"timelocks":[..]}]}. NULL when the
--   transaction used none, and for transactions recorded before this
--   migration.
-- * contacts.notify_timelock_spends: per-contact opt-out, on by default, next
--   to notify_timelock_reminders. A contact with it on is alerted about such
--   a spend whatever its other transaction toggles say.
--
-- Every statement is safe to re-run if the process stops before the
-- migration is recorded.

ALTER TABLE transactions ADD COLUMN timelock_spend TEXT;

ALTER TABLE contacts ADD COLUMN notify_timelock_spends BOOLEAN NOT NULL DEFAULT 1;
