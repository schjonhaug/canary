-- Migration 052: Drop tables that only the removed hosted (cloud) mode used
--
-- Canary is self-hosted only. Billing, email verification, password reset,
-- contact OTP verification, administrator MFA and support access are gone, so
-- their standalone tables hold nothing a self-hosted install reads. Children
-- are dropped before the tables they reference. The users and sessions tables
-- keep their legacy columns; rebuilding them is not worth the risk.

DROP TABLE IF EXISTS btcpay_subscription_links;
DROP TABLE IF EXISTS pending_billing_checkouts;
DROP TABLE IF EXISTS processed_btcpay_events;

DROP TABLE IF EXISTS stripe_webhook_events;
DROP TABLE IF EXISTS processed_stripe_events;
DROP TABLE IF EXISTS stripe_trial_ending_notifications;

DROP TABLE IF EXISTS email_verification_tokens;
DROP TABLE IF EXISTS password_reset_tokens;

DROP TABLE IF EXISTS otp_attempts;
DROP TABLE IF EXISTS otp_verification_attempts;
DROP TABLE IF EXISTS pending_contact_verifications;

DROP TABLE IF EXISTS admin_mfa_replay;
DROP TABLE IF EXISTS admin_support_grants;
