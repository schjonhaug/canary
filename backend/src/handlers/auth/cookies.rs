//! The `HttpOnly` cookies that carry a browser's session token and
//! recognized login-device token.

use super::device::DEVICE_COOKIE_LIFETIME_SECS;
use axum::http::{HeaderMap, header};

/// Cookie name for storing the JWT token
const AUTH_COOKIE_NAME: &str = "auth_token";
/// Cookie name for identifying a browser that has completed a password login
const LOGIN_DEVICE_COOKIE_NAME: &str = "login_device";
/// Path restricting the login-device cookie to the login endpoint alone
const LOGIN_DEVICE_COOKIE_PATH: &str = "/api/auth/login";

/// Build an `HttpOnly`, SameSite=Lax cookie for authentication.
///
/// The cookie has no `Secure` attribute because node dashboards commonly serve
/// Canary over plain HTTP on the local network. It expires in 7 days, matching
/// the JWT expiration.
///
/// SameSite=Lax allows the cookie on same-site navigation while blocking
/// cross-site POSTs. Cross-origin clients use the Authorization header with
/// the token from the login response instead.
pub(super) fn build_auth_cookie(token: &str) -> String {
    format!(
        "{}={}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}",
        AUTH_COOKIE_NAME,
        token,
        7 * 24 * 60 * 60, // 7 days in seconds
    )
}

/// Build an `HttpOnly` login-device cookie scoped to `/api/auth/login`.
///
/// The cookie has no `Secure` attribute so local HTTP node dashboards work.
pub(super) fn build_login_device_cookie(token: &str) -> String {
    format!(
        "{LOGIN_DEVICE_COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path={LOGIN_DEVICE_COOKIE_PATH}; Max-Age={DEVICE_COOKIE_LIFETIME_SECS}"
    )
}

/// Build a cookie that clears the auth token (for logout)
pub(super) fn build_clear_auth_cookie() -> String {
    format!("{AUTH_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0")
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
    use axum::http::{HeaderMap, HeaderValue, header};

    #[test]
    fn authentication_and_logout_cookies_support_local_http() {
        for cookie in [
            build_auth_cookie("synthetic-token"),
            build_clear_auth_cookie(),
        ] {
            let attributes: Vec<_> = cookie.split("; ").collect();
            assert!(!attributes.contains(&"Secure"));
            assert!(attributes.contains(&"HttpOnly"));
            assert!(attributes.contains(&"SameSite=Lax"));
            assert!(attributes.contains(&"Path=/"));
        }
        assert!(build_clear_auth_cookie().contains("Max-Age=0"));
    }

    #[test]
    fn login_device_cookie_is_scoped_to_login_endpoint_and_supports_local_http() {
        let cookie = build_login_device_cookie("synthetic-device");
        let attributes: Vec<_> = cookie.split("; ").collect();
        assert!(attributes.contains(&"login_device=synthetic-device"));
        assert!(attributes.contains(&"HttpOnly"));
        assert!(attributes.contains(&"SameSite=Lax"));
        assert!(attributes.contains(&"Path=/api/auth/login"));
        assert!(!attributes.contains(&"Secure"));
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
