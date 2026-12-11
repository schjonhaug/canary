//! Signed login-device tokens that give recognized browsers their own login
//! rate-limit bucket, preventing IP-level floods from locking out known devices.

use super::cookies::extract_login_device_cookies;
use crate::config::AppConfig;
use axum::http::HeaderMap;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use rand::RngExt;
use sha2::Sha256;

const TOKEN_VERSION: &str = "v1";
const MAX_TOKEN_LEN: usize = 256;
const MAX_DEVICE_COOKIES_PER_REQUEST: usize = 8;
const DEVICE_ID_BYTES: usize = 16;
const SIGNATURE_DOMAIN: &[u8] = b"canary:login-device:v1\0";
const RATE_LIMIT_DOMAIN: &[u8] = b"canary:login-device-bucket:v1\0";

/// Lifetime of a signed login-device cookie (180 days), refreshed on each login.
pub(super) const DEVICE_COOKIE_LIFETIME_SECS: i64 = 180 * 24 * 60 * 60;

/// Opaque 128-bit identifier for a browser that has completed a password login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DeviceId(String);

impl DeviceId {
    /// Generates a new random 128-bit lowercase-hex device identifier.
    pub(super) fn generate() -> Self {
        let mut bytes = [0u8; DEVICE_ID_BYTES];
        rand::rng().fill(&mut bytes);
        Self(hex::encode(bytes))
    }

    /// Derives a keyed digest of this device ID for storage in `auth_rate_limits`.
    pub(super) fn rate_limit_identifier(&self, secret: &str) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
            .expect("invariant: HMAC accepts keys of any length");
        mac.update(RATE_LIMIT_DOMAIN);
        mac.update(self.0.as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }
}

/// Signs a login-device token bound to `device_id` and `email`.
pub(super) fn issue_token(secret: &str, device_id: &DeviceId, email: &str) -> String {
    issue_token_at(secret, device_id, email, chrono::Utc::now().timestamp())
}

fn issue_token_at(secret: &str, device_id: &DeviceId, email: &str, now_unix: i64) -> String {
    let exp = now_unix.saturating_add(DEVICE_COOKIE_LIFETIME_SECS);
    let mac = signature_mac(secret, &device_id.0, exp, email);
    let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    format!("{TOKEN_VERSION}.{}.{exp}.{signature}", device_id.0)
}

/// Verifies a login-device token against `secret`, `email`, and the current time.
pub(super) fn verify_token(secret: &str, token: &str, email: &str) -> Option<DeviceId> {
    verify_token_at(secret, token, email, chrono::Utc::now().timestamp())
}

fn verify_token_at(secret: &str, token: &str, email: &str, now_unix: i64) -> Option<DeviceId> {
    if token.len() > MAX_TOKEN_LEN {
        return None;
    }

    let mut parts = token.split('.');
    let version = parts.next()?;
    let device_id = parts.next()?;
    let exp_str = parts.next()?;
    let signature_b64 = parts.next()?;
    if parts.next().is_some() {
        return None;
    }

    if version != TOKEN_VERSION || !is_valid_device_id(device_id) {
        return None;
    }

    let exp: i64 = exp_str.parse().ok()?;
    if exp <= now_unix || exp.to_string() != exp_str {
        return None;
    }

    let signature = URL_SAFE_NO_PAD.decode(signature_b64).ok()?;
    let mac = signature_mac(secret, device_id, exp, email);
    mac.verify_slice(&signature).ok()?;

    Some(DeviceId(device_id.to_string()))
}

/// Returns the verified device ID from request cookies when a valid token bound
/// to `email` is present.
pub(super) fn recognized_device(
    headers: &HeaderMap,
    config: &AppConfig,
    email: &str,
) -> Option<DeviceId> {
    let secret = config.get_jwt_secret().ok()?;
    recognized_device_with_secret(headers, secret, email)
}

fn recognized_device_with_secret(
    headers: &HeaderMap,
    secret: &str,
    email: &str,
) -> Option<DeviceId> {
    extract_login_device_cookies(headers)
        .take(MAX_DEVICE_COOKIES_PER_REQUEST)
        .find_map(|raw| verify_token(secret, raw, email))
}

fn is_valid_device_id(value: &str) -> bool {
    value.len() == DEVICE_ID_BYTES * 2
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn signature_mac(secret: &str, device_id: &str, exp: i64, email: &str) -> Hmac<Sha256> {
    let canonical_email = email.trim().to_lowercase();
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .expect("invariant: HMAC accepts keys of any length");
    mac.update(SIGNATURE_DOMAIN);
    mac.update(device_id.as_bytes());
    mac.update(b"\0");
    mac.update(exp.to_string().as_bytes());
    mac.update(b"\0");
    mac.update(canonical_email.as_bytes());
    mac
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "test-device-cookie-secret-key-at-least-32-bytes";
    const OTHER_SECRET: &str = "different-device-cookie-secret-key-32-bytes";
    const NOW: i64 = 1_800_000_000;

    #[test]
    fn issued_token_verifies_for_same_email_and_canonical_variants() {
        let device_id = DeviceId::generate();
        let token = issue_token_at(SECRET, &device_id, "admin@local", NOW);

        assert_eq!(
            verify_token_at(SECRET, &token, "admin@local", NOW),
            Some(device_id.clone())
        );
        assert_eq!(
            verify_token_at(SECRET, &token, "  Admin@Local ", NOW),
            Some(device_id)
        );
    }

    #[test]
    fn token_rejects_wrong_email_and_wrong_secret() {
        let device_id = DeviceId::generate();
        let token = issue_token_at(SECRET, &device_id, "alice@example.com", NOW);

        assert_eq!(
            verify_token_at(SECRET, &token, "bob@example.com", NOW),
            None
        );
        assert_eq!(
            verify_token_at(OTHER_SECRET, &token, "alice@example.com", NOW),
            None
        );
    }

    #[test]
    fn token_rejects_expired_and_boundary_timestamps() {
        let device_id = DeviceId::generate();
        let token = issue_token_at(SECRET, &device_id, "admin@local", NOW);
        let exp = NOW + DEVICE_COOKIE_LIFETIME_SECS;

        assert_eq!(
            verify_token_at(SECRET, &token, "admin@local", exp - 1),
            Some(device_id)
        );
        assert_eq!(verify_token_at(SECRET, &token, "admin@local", exp), None);
        assert_eq!(
            verify_token_at(SECRET, &token, "admin@local", exp + 1),
            None
        );
    }

    #[test]
    fn token_rejects_tampered_and_malformed_inputs() {
        let device_id = DeviceId::generate();
        let token = issue_token_at(SECRET, &device_id, "admin@local", NOW);
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 4);

        let wrong_version = format!("v2.{}.{}.{}", parts[1], parts[2], parts[3]);
        let wrong_id = format!(
            "v1.{}.{}.{}",
            "0".repeat(DEVICE_ID_BYTES * 2),
            parts[2],
            parts[3]
        );
        let extended_exp = format!(
            "v1.{}.{}.{}",
            parts[1],
            NOW + DEVICE_COOKIE_LIFETIME_SECS + 60,
            parts[3]
        );
        let non_canonical_exp = format!("v1.{}.+{}.{}", parts[1], parts[2], parts[3]);
        let extra_segment = format!("{token}.extra");
        let oversized = format!("{token}{}", "a".repeat(MAX_TOKEN_LEN));

        for candidate in [
            "",
            "not-a-token",
            &wrong_version,
            &wrong_id,
            &extended_exp,
            &non_canonical_exp,
            &extra_segment,
            &oversized,
        ] {
            assert_eq!(
                verify_token_at(SECRET, candidate, "admin@local", NOW),
                None,
                "expected invalid token: {candidate}"
            );
        }
    }

    #[test]
    fn rate_limit_identifier_is_keyed_and_distinct_per_device() {
        let first = DeviceId::generate();
        let second = DeviceId::generate();
        assert_ne!(first, second);
        assert_eq!(
            first.rate_limit_identifier(SECRET),
            first.rate_limit_identifier(SECRET)
        );
        assert_ne!(
            first.rate_limit_identifier(SECRET),
            second.rate_limit_identifier(SECRET)
        );
        assert_ne!(
            first.rate_limit_identifier(SECRET),
            first.rate_limit_identifier(OTHER_SECRET)
        );
    }

    #[test]
    fn recognized_device_skips_invalid_cookies_up_to_request_cap() {
        let device_id = DeviceId::generate();
        let valid = issue_token(SECRET, &device_id, "admin@local");
        let wrong_secret = issue_token(OTHER_SECRET, &DeviceId::generate(), "admin@local");

        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::COOKIE,
            axum::http::HeaderValue::from_str(&format!(
                "login_device=invalid; login_device={wrong_secret}; login_device={valid}"
            ))
            .unwrap(),
        );
        assert_eq!(
            recognized_device_with_secret(&headers, SECRET, "admin@local"),
            Some(device_id)
        );

        let mut capped_headers = HeaderMap::new();
        let mut cookies =
            vec![format!("login_device={wrong_secret}"); MAX_DEVICE_COOKIES_PER_REQUEST];
        cookies.push(format!("login_device={valid}"));
        capped_headers.insert(
            axum::http::header::COOKIE,
            axum::http::HeaderValue::from_str(&cookies.join("; ")).unwrap(),
        );
        assert_eq!(
            recognized_device_with_secret(&capped_headers, SECRET, "admin@local"),
            None
        );
    }
}
