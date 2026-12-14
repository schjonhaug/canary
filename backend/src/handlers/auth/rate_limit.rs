//! Rate limits for login, keyed by recognized login device, client address, or email.

use super::device::DeviceId;
use super::jwt_secret;
use crate::api::AppServicesState;
use crate::config::AppConfig;
use crate::handlers::error::{ApiError, ApiResult, OrInternal};
use anyhow::Context;
use axum::{
    extract::{ConnectInfo, Extension},
    http::HeaderMap,
};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
};

pub(super) const MAX_AUTH_REQUESTS_PER_IP: i64 = 10;
pub(super) const AUTH_IP_RATE_LIMIT_WINDOW_MINUTES: i64 = 15;
pub(super) const MAX_LOGIN_ATTEMPTS_PER_DEVICE: i64 = MAX_AUTH_REQUESTS_PER_IP;
pub(super) const LOGIN_DEVICE_RATE_LIMIT_WINDOW_MINUTES: i64 = AUTH_IP_RATE_LIMIT_WINDOW_MINUTES;
const MAX_FAILED_LOGIN_ATTEMPTS_PER_EMAIL: i64 = 50;
const FAILED_LOGIN_EMAIL_RATE_LIMIT_WINDOW_MINUTES: i64 = 60;

pub(super) fn rate_limited(
    code: &'static str,
    message: &'static str,
    retry_after_seconds: i64,
) -> ApiError {
    ApiError::too_many_requests(
        code,
        message,
        u64::try_from(retry_after_seconds).unwrap_or(0),
    )
}

async fn enforce_scoped_rate_limit(
    app_services: &AppServicesState,
    scope: &str,
    identifier: &str,
    max_attempts: i64,
    window_minutes: i64,
    record_attempt: bool,
) -> ApiResult<()> {
    let decision = if record_attempt {
        app_services
            .metadata_db
            .check_endpoint_rate_limit(scope, identifier, max_attempts, window_minutes)
            .await
            .map(|decision| (!decision.allowed, decision.retry_after_seconds))
    } else {
        app_services
            .metadata_db
            .is_endpoint_rate_limited(scope, identifier)
            .await
            .map(|limited| (limited, None))
    };
    let (limited, retry_after_seconds) = decision
        .with_context(|| format!("Failed to check {scope} rate limit"))
        .or_internal("Failed to validate request rate limit")?;

    if limited {
        Err(rate_limited(
            "endpoint_rate_limit",
            "Too many requests. Please try again later.",
            retry_after_seconds.unwrap_or(window_minutes * 60),
        ))
    } else {
        Ok(())
    }
}

pub(crate) async fn enforce_ip_rate_limit(
    app_services: &AppServicesState,
    config: &AppConfig,
    endpoint: &str,
    address: Option<SocketAddr>,
    max_attempts: i64,
    window_minutes: i64,
    record_attempt: bool,
) -> ApiResult<()> {
    let Some(address) = address else {
        return Ok(());
    };

    // Only an HMAC is stored. Raw client addresses cannot be recovered without the server secret.
    let secret = jwt_secret(config)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .expect("invariant: HMAC accepts keys of any length");
    mac.update(address.ip().to_string().as_bytes());
    let identifier = hex::encode(mac.finalize().into_bytes());
    let scope = format!("{endpoint}_ip");
    enforce_scoped_rate_limit(
        app_services,
        &scope,
        &identifier,
        max_attempts,
        window_minutes,
        record_attempt,
    )
    .await
}

pub(super) async fn enforce_device_rate_limit(
    app_services: &AppServicesState,
    config: &AppConfig,
    device_id: &DeviceId,
    max_attempts: i64,
    window_minutes: i64,
    record_attempt: bool,
) -> ApiResult<()> {
    let secret = jwt_secret(config)?;
    let identifier = device_id.rate_limit_identifier(secret);
    enforce_scoped_rate_limit(
        app_services,
        "login_device",
        &identifier,
        max_attempts,
        window_minutes,
        record_attempt,
    )
    .await
}

pub(super) async fn enforce_failed_login_email_rate_limit(
    app_services: &AppServicesState,
    email: &str,
) -> ApiResult<()> {
    let allowed = app_services
        .metadata_db
        .check_auth_rate_limit(
            "login_email",
            email,
            MAX_FAILED_LOGIN_ATTEMPTS_PER_EMAIL,
            FAILED_LOGIN_EMAIL_RATE_LIMIT_WINDOW_MINUTES,
        )
        .await
        .or_internal("Failed to validate login rate limit")?;
    if allowed {
        Ok(())
    } else {
        Err(rate_limited(
            "invalid_credentials",
            "Invalid credentials",
            FAILED_LOGIN_EMAIL_RATE_LIMIT_WINDOW_MINUTES * 60,
        ))
    }
}

pub(crate) fn client_ip(
    headers: &HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    config: &AppConfig,
) -> Option<SocketAddr> {
    let Extension(ConnectInfo(peer)) = peer?;
    client_ip_from_forwarded_for(headers, peer, config.trusted_proxy_ips())
}

fn client_ip_from_forwarded_for(
    headers: &HeaderMap,
    peer: SocketAddr,
    trusted_proxies: &HashSet<IpAddr>,
) -> Option<SocketAddr> {
    if !trusted_proxies.contains(&peer.ip()) {
        return Some(peer);
    }

    headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .into_iter()
        .flat_map(|value| value.rsplit(','))
        .filter_map(|value| value.trim().parse::<IpAddr>().ok())
        .find(|ip| !trusted_proxies.contains(ip))
        .map(|ip| SocketAddr::new(ip, peer.port()))
        .or(Some(peer))
}

#[cfg(test)]
mod tests {
    use super::client_ip_from_forwarded_for;
    use axum::http::HeaderMap;
    use std::{
        collections::HashSet,
        net::{IpAddr, Ipv4Addr, SocketAddr},
    };

    #[test]
    fn client_ip_ignores_forwarded_headers_from_untrusted_peers() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "203.0.113.10".parse().unwrap());
        let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 3000);

        assert_eq!(
            client_ip_from_forwarded_for(&headers, peer, &HashSet::new()),
            Some(peer)
        );
    }

    #[test]
    fn client_ip_skips_trusted_proxies_from_right_to_left() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            "198.51.100.10, 192.0.2.10, 192.0.2.11".parse().unwrap(),
        );
        let peer = SocketAddr::new("192.0.2.12".parse().unwrap(), 3000);
        let trusted_proxies = HashSet::from([
            "192.0.2.10".parse().unwrap(),
            "192.0.2.11".parse().unwrap(),
            peer.ip(),
        ]);

        assert_eq!(
            client_ip_from_forwarded_for(&headers, peer, &trusted_proxies),
            Some(SocketAddr::new("198.51.100.10".parse().unwrap(), 3000))
        );
    }
}
