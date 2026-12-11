//! The `HttpOnly` cookies that carry a browser's session token and
//! recognized login-device token.

use super::device::DEVICE_COOKIE_LIFETIME_SECS;
use crate::config::OperatingMode;
use axum::http::{HeaderMap, header};

/// Cookie name for storing the JWT token
const AUTH_COOKIE_NAME: &str = "auth_token";
/// Cookie name for identifying a browser that has completed a password login
const LOGIN_DEVICE_COOKIE_NAME: &str = "login_device";
/// Path restricting the login-device cookie to the login endpoint alone
const LOGIN_DEVICE_COOKIE_PATH: &str = "/api/auth/login";

fn secure_attribute(mode: OperatingMode) -> &'static str {
    if mode == OperatingMode::Cloud {
        "; Secure"
    } else {
        ""
    }
}

/// Build an `HttpOnly`, Secure, SameSite=Lax cookie for authentication
/// Cloud cookies always require HTTPS. Self-hosted mode supports local HTTP.
/// The cookie expires in 7 days, matching the JWT token expiration
///
/// SameSite=Lax is used because:
/// - It allows cookies on same-site navigation (clicking links) while blocking cross-site POST
/// - Works for same-origin deployments (frontend and backend on same domain)
/// - For cross-origin setups, clients should use the Authorization header with the token from login response
pub(super) fn build_auth_cookie(token: &str, mode: OperatingMode) -> String {
    let secure = secure_attribute(mode);
    format!(
        "{}={}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}{}",
        AUTH_COOKIE_NAME,
        token,
        7 * 24 * 60 * 60, // 7 days in seconds
        secure
    )
}

/// Build an `HttpOnly` login-device cookie scoped to `/api/auth/login`.
///
/// Cloud cookies always require HTTPS; self-hosted mode supports local HTTP.
pub(super) fn build_login_device_cookie(token: &str, mode: OperatingMode) -> String {
    let secure = secure_attribute(mode);
    format!(
        "{LOGIN_DEVICE_COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path={LOGIN_DEVICE_COOKIE_PATH}; Max-Age={DEVICE_COOKIE_LIFETIME_SECS}{secure}"
    )
}

/// Build a cookie that clears the auth token (for logout)
pub(super) fn build_clear_auth_cookie(mode: OperatingMode) -> String {
    let secure = secure_attribute(mode);
    format!("{AUTH_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0{secure}")
}

fn extract_cookie_values<'a>(
    headers: &'a HeaderMap,
    name: &'a str,
) -> impl Iterator<Item = &'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|header_value| header_value.to_str().ok())
        .flat_map(|cookie_str| cookie_str.split(';'))
        .filter_map(move |cookie| {
            let (cookie_name, cookie_value) = cookie.trim().split_once('=')?;
            if cookie_name == name && !cookie_value.is_empty() {
                Some(cookie_value)
            } else {
                None
            }
        })
}

/// Extract auth token from cookie header
pub fn extract_token_from_cookies(headers: &HeaderMap) -> Option<String> {
    extract_cookie_values(headers, AUTH_COOKIE_NAME)
        .next()
        .map(str::to_string)
}

/// Extract all non-empty login-device cookie values across `Cookie` headers.
pub(super) fn extract_login_device_cookies(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    extract_cookie_values(headers, LOGIN_DEVICE_COOKIE_NAME)
}

#[cfg(test)]
mod tests {
    use super::{
        build_auth_cookie, build_clear_auth_cookie, build_login_device_cookie,
        extract_login_device_cookies, extract_token_from_cookies,
    };
    use crate::config::OperatingMode;
    use axum::http::{HeaderMap, HeaderValue, header};

    #[test]
    fn cloud_authentication_and_logout_cookies_always_require_https() {
        for cookie in [
            build_auth_cookie("synthetic-token", OperatingMode::Cloud),
            build_clear_auth_cookie(OperatingMode::Cloud),
        ] {
            let attributes: Vec<_> = cookie.split("; ").collect();
            assert!(attributes.contains(&"Secure"));
            assert!(attributes.contains(&"HttpOnly"));
            assert!(attributes.contains(&"SameSite=Lax"));
            assert!(attributes.contains(&"Path=/"));
        }
        assert!(build_clear_auth_cookie(OperatingMode::Cloud).contains("Max-Age=0"));
    }

    #[test]
    fn self_hosted_authentication_and_logout_support_local_http() {
        for cookie in [
            build_auth_cookie("synthetic-token", OperatingMode::SelfHosted),
            build_clear_auth_cookie(OperatingMode::SelfHosted),
        ] {
            assert!(!cookie.split("; ").any(|attribute| attribute == "Secure"));
            assert!(cookie.contains("HttpOnly"));
        }
    }

    #[test]
    fn login_device_cookie_is_scoped_to_login_endpoint_and_matches_mode_security() {
        let cloud_cookie = build_login_device_cookie("synthetic-device", OperatingMode::Cloud);
        let cloud_attributes: Vec<_> = cloud_cookie.split("; ").collect();
        assert!(cloud_attributes.contains(&"login_device=synthetic-device"));
        assert!(cloud_attributes.contains(&"HttpOnly"));
        assert!(cloud_attributes.contains(&"SameSite=Lax"));
        assert!(cloud_attributes.contains(&"Path=/api/auth/login"));
        assert!(cloud_attributes.contains(&"Secure"));

        let self_hosted_cookie =
            build_login_device_cookie("synthetic-device", OperatingMode::SelfHosted);
        let self_hosted_attributes: Vec<_> = self_hosted_cookie.split("; ").collect();
        assert!(self_hosted_attributes.contains(&"login_device=synthetic-device"));
        assert!(self_hosted_attributes.contains(&"HttpOnly"));
        assert!(self_hosted_attributes.contains(&"SameSite=Lax"));
        assert!(self_hosted_attributes.contains(&"Path=/api/auth/login"));
        assert!(!self_hosted_attributes.contains(&"Secure"));
    }

    #[test]
    fn cookie_extraction_handles_multiple_cookies_and_multiple_headers() {
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("login_device=; login_device=first; auth_token=jwt-1"),
        );
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("login_device=second"),
        );

        assert_eq!(
            extract_token_from_cookies(&headers).as_deref(),
            Some("jwt-1")
        );
        let devices: Vec<_> = extract_login_device_cookies(&headers).collect();
        assert_eq!(devices, vec!["first", "second"]);
    }
}
