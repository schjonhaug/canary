mod common;

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode},
};
use canary::auth::AuthService;
use common::{LOCAL_FRONTEND_URL, TEST_SELF_HOSTED_JWT_SECRET, TestApp, body_to_json, test_config};
use serde_json::json;
use std::net::SocketAddr;
use tempfile::tempdir;
use tower::ServiceExt;

async fn create_test_app() -> TestApp {
    let temp_dir = tempdir().unwrap();
    let config = test_config(
        temp_dir.path(),
        Some(LOCAL_FRONTEND_URL),
        Some(TEST_SELF_HOSTED_JWT_SECRET),
    );
    TestApp::new(temp_dir, config, false).await
}

fn extract_auth_cookie(set_cookie: &str) -> &str {
    set_cookie.split(';').next().unwrap()
}

#[tokio::test]
async fn test_login_rejects_cross_site_origin() {
    let test_app = create_test_app().await;

    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("origin", "https://attacker.example")
        .body(Body::from(
            json!({
                "email": "admin@local",
                "password": "test-self-hosted-password"
            })
            .to_string(),
        ))
        .unwrap();

    let response = test_app.router.oneshot(login_request).await.unwrap();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "invalid_request_origin");
}

#[tokio::test]
async fn test_self_hosted_same_origin_metadata_allows_stale_configured_origin() {
    let test_app = create_test_app().await;
    let public_origin = "https://canary.node.local:54984";

    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("origin", public_origin)
        .header("sec-fetch-site", "same-origin")
        .body(Body::from(
            json!({
                "email": "admin@local",
                "password": "test-self-hosted-password"
            })
            .to_string(),
        ))
        .unwrap();

    let login_response = test_app
        .router
        .clone()
        .oneshot(login_request)
        .await
        .unwrap();
    assert_eq!(login_response.status(), StatusCode::OK);

    let auth_cookie = extract_auth_cookie(
        login_response
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap(),
    )
    .to_string();

    let logout_request = Request::builder()
        .uri("/api/auth/logout")
        .method("POST")
        .header("cookie", auth_cookie)
        .header("origin", public_origin)
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .unwrap();

    let logout_response = test_app.router.oneshot(logout_request).await.unwrap();
    assert_eq!(logout_response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_self_hosted_http_public_origin_allows_login_mutation_and_logout() {
    let test_app = create_test_app().await;
    let public_origin = "http://192.168.1.50:3005";

    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("origin", public_origin)
        .header("x-canary-public-origin", public_origin)
        .body(Body::from(
            json!({
                "email": "admin@local",
                "password": "test-self-hosted-password"
            })
            .to_string(),
        ))
        .unwrap();

    let login_response = test_app
        .router
        .clone()
        .oneshot(login_request)
        .await
        .unwrap();
    assert_eq!(login_response.status(), StatusCode::OK);
    let cookie_header = login_response.headers()["set-cookie"].to_str().unwrap();
    assert!(
        !cookie_header
            .split("; ")
            .any(|attribute| attribute == "Secure")
    );
    let auth_cookie = extract_auth_cookie(
        login_response
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap(),
    )
    .to_string();

    let mutation_request = Request::builder()
        .uri("/api/user/preferences")
        .method("PUT")
        .header("content-type", "application/json")
        .header("cookie", auth_cookie.clone())
        .header("origin", public_origin)
        .header("x-canary-public-origin", public_origin)
        .body(Body::from(
            json!({ "preferred_language": "nb" }).to_string(),
        ))
        .unwrap();
    let mutation_response = test_app
        .router
        .clone()
        .oneshot(mutation_request)
        .await
        .unwrap();
    assert_eq!(mutation_response.status(), StatusCode::OK);

    let logout_request = Request::builder()
        .uri("/api/auth/logout")
        .method("POST")
        .header("cookie", auth_cookie)
        .header("origin", public_origin)
        .header("x-canary-public-origin", public_origin)
        .body(Body::empty())
        .unwrap();
    let logout_response = test_app.router.oneshot(logout_request).await.unwrap();
    assert_eq!(logout_response.status(), StatusCode::OK);
    let cookie_header = logout_response.headers()["set-cookie"].to_str().unwrap();
    assert!(
        !cookie_header
            .split("; ")
            .any(|attribute| attribute == "Secure")
    );
}

#[tokio::test]
async fn test_self_hosted_http_public_origin_accepts_matching_referer() {
    let test_app = create_test_app().await;
    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("referer", "http://192.168.1.50:3005/sign-in")
        .header("x-canary-public-origin", "http://192.168.1.50:3005")
        .body(Body::from(
            json!({
                "email": "admin@local",
                "password": "test-self-hosted-password"
            })
            .to_string(),
        ))
        .unwrap();

    let response = test_app.router.oneshot(login_request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_self_hosted_http_public_origin_rejects_untrusted_provenance() {
    let cases = [
        (
            "mismatched target",
            Some("http://192.168.1.50:3005"),
            None,
            Some("http://umbrel.local:3005"),
            None,
        ),
        (
            "missing target",
            Some("http://192.168.1.50:3005"),
            None,
            None,
            None,
        ),
        (
            "non-http target",
            Some("http://192.168.1.50:3005"),
            None,
            Some("ftp://192.168.1.50:3005"),
            None,
        ),
        (
            "target with path",
            Some("http://192.168.1.50:3005"),
            None,
            Some("http://192.168.1.50:3005/sign-in"),
            None,
        ),
        (
            "same-site metadata",
            Some("http://192.168.1.50:3005"),
            None,
            Some("http://192.168.1.50:3005"),
            Some("same-site"),
        ),
        (
            "cross-site metadata",
            Some("http://192.168.1.50:3005"),
            None,
            Some("http://192.168.1.50:3005"),
            Some("cross-site"),
        ),
        (
            "malformed origin",
            Some("http://192.168.1.50:3005/path"),
            None,
            Some("http://192.168.1.50:3005"),
            None,
        ),
        (
            "malformed referer",
            None,
            Some("not a URL"),
            Some("http://192.168.1.50:3005"),
            None,
        ),
    ];

    for (name, origin, referer, public_origin, sec_fetch_site) in cases {
        let test_app = create_test_app().await;
        let mut builder = Request::builder()
            .uri("/api/auth/login")
            .method("POST")
            .header("content-type", "application/json");
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        if let Some(referer) = referer {
            builder = builder.header("referer", referer);
        }
        if let Some(public_origin) = public_origin {
            builder = builder.header("x-canary-public-origin", public_origin);
        }
        if let Some(sec_fetch_site) = sec_fetch_site {
            builder = builder.header("sec-fetch-site", sec_fetch_site);
        }
        let request = builder
            .body(Body::from(
                json!({
                    "email": "admin@local",
                    "password": "test-self-hosted-password"
                })
                .to_string(),
            ))
            .unwrap();

        let response = test_app.router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{name}");
        let body = body_to_json(response.into_body()).await;
        assert_eq!(body["error_code"], "invalid_request_origin", "{name}");
    }
}

#[tokio::test]
async fn test_self_hosted_http_public_origin_rejects_multiple_target_headers() {
    let test_app = create_test_app().await;
    let mut request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("origin", "http://192.168.1.50:3005")
        .body(Body::from(
            json!({
                "email": "admin@local",
                "password": "test-self-hosted-password"
            })
            .to_string(),
        ))
        .unwrap();
    request.headers_mut().append(
        "x-canary-public-origin",
        "http://192.168.1.50:3005".parse().unwrap(),
    );
    request.headers_mut().append(
        "x-canary-public-origin",
        "http://192.168.1.50:3005".parse().unwrap(),
    );

    let response = test_app.router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "invalid_request_origin");
}

#[tokio::test]
async fn test_self_hosted_http_public_origin_rejects_multiple_origin_headers() {
    let test_app = create_test_app().await;
    let mut request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("x-canary-public-origin", "http://192.168.1.50:3005")
        .body(Body::from(
            json!({
                "email": "admin@local",
                "password": "test-self-hosted-password"
            })
            .to_string(),
        ))
        .unwrap();
    request
        .headers_mut()
        .append("origin", "http://192.168.1.50:3005".parse().unwrap());
    request
        .headers_mut()
        .append("origin", "http://192.168.1.50:3005".parse().unwrap());

    let response = test_app.router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "invalid_request_origin");
}

#[tokio::test]
async fn test_login_after_failed_attempt_handles_unblocked_ip_rate_limit() {
    let test_app = create_test_app().await;
    let client_address = SocketAddr::from(([192, 0, 2, 10], 4242));

    let failed_login = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("origin", "http://localhost:3001")
        .extension(ConnectInfo(client_address))
        .body(Body::from(
            json!({
                "email": "admin@local",
                "password": "wrong-password"
            })
            .to_string(),
        ))
        .unwrap();
    let failed_response = test_app.router.clone().oneshot(failed_login).await.unwrap();
    assert_eq!(failed_response.status(), StatusCode::BAD_REQUEST);
    let failed_body = body_to_json(failed_response.into_body()).await;
    assert_eq!(failed_body["error_code"], "invalid_self_hosted_password");

    let successful_login = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("origin", "http://localhost:3001")
        .extension(ConnectInfo(client_address))
        .body(Body::from(
            json!({
                "email": "admin@local",
                "password": "test-self-hosted-password"
            })
            .to_string(),
        ))
        .unwrap();
    let successful_response = test_app.router.oneshot(successful_login).await.unwrap();
    assert_eq!(successful_response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_self_hosted_rejects_non_same_origin_metadata_for_stale_origin() {
    let test_app = create_test_app().await;

    for sec_fetch_site in ["same-site", "cross-site"] {
        let login_request = Request::builder()
            .uri("/api/auth/login")
            .method("POST")
            .header("content-type", "application/json")
            .header("origin", "https://canary.node.local:54984")
            .header("sec-fetch-site", sec_fetch_site)
            .body(Body::from(
                json!({
                    "email": "admin@local",
                    "password": "test-self-hosted-password"
                })
                .to_string(),
            ))
            .unwrap();

        let response = test_app
            .router
            .clone()
            .oneshot(login_request)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{sec_fetch_site}");
        let body = body_to_json(response.into_body()).await;
        assert_eq!(body["error_code"], "invalid_request_origin");
    }
}

#[tokio::test]
async fn test_cookie_authenticated_request_requires_browser_provenance() {
    let test_app = create_test_app().await;
    let request = Request::builder()
        .uri("/api/auth/logout")
        .method("POST")
        .header("cookie", "auth_token=any-token")
        .body(Body::empty())
        .unwrap();

    let response = test_app.router.oneshot(request).await.unwrap();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "missing_request_origin");
}

#[tokio::test]
async fn test_accepts_valid_bearer_token_with_session() {
    let test_app = create_test_app().await;

    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "email": "admin@local",
                "password": "test-self-hosted-password"
            })
            .to_string(),
        ))
        .unwrap();

    let login_response = test_app
        .router
        .clone()
        .oneshot(login_request)
        .await
        .unwrap();
    assert_eq!(login_response.status(), StatusCode::OK);

    let body = body_to_json(login_response.into_body()).await;
    let token = body["token"].as_str().unwrap();

    let me_request = Request::builder()
        .uri("/api/auth/me")
        .method("GET")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();

    let me_response = test_app.router.clone().oneshot(me_request).await.unwrap();
    assert_eq!(me_response.status(), StatusCode::OK);

    // Non-browser bearer clients remain compatible without Origin or Fetch
    // Metadata headers, including for unsafe methods.
    let logout_request = Request::builder()
        .uri("/api/auth/logout")
        .method("POST")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let logout_response = test_app.router.oneshot(logout_request).await.unwrap();
    assert_eq!(logout_response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_rejects_invalid_jwt() {
    let test_app = create_test_app().await;

    let me_request = Request::builder()
        .uri("/api/auth/me")
        .method("GET")
        .header("authorization", "Bearer invalid.jwt.token")
        .body(Body::empty())
        .unwrap();

    let me_response = test_app.router.oneshot(me_request).await.unwrap();
    assert_eq!(me_response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_cookie_auth_ignores_malformed_authorization_header() {
    let test_app = create_test_app().await;

    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "email": "admin@local",
                "password": "test-self-hosted-password"
            })
            .to_string(),
        ))
        .unwrap();

    let login_response = test_app
        .router
        .clone()
        .oneshot(login_request)
        .await
        .unwrap();
    assert_eq!(login_response.status(), StatusCode::OK);

    let auth_cookie = extract_auth_cookie(
        login_response
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap(),
    )
    .to_string();

    let me_request = Request::builder()
        .uri("/api/auth/me")
        .method("GET")
        .header("cookie", auth_cookie)
        .header("authorization", "bad")
        .body(Body::empty())
        .unwrap();

    let me_response = test_app.router.oneshot(me_request).await.unwrap();
    assert_eq!(me_response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_self_hosted_rejects_jwt_without_session() {
    let test_app = create_test_app().await;

    let token = AuthService::new(TEST_SELF_HOSTED_JWT_SECRET.to_string())
        .generate_token("foss-user", "admin@local", true)
        .unwrap();

    let request = Request::builder()
        .uri("/api/wallets")
        .method("GET")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();

    let response = test_app.router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_self_hosted_login_me_logout_invalidates_session() {
    let test_app = create_test_app().await;

    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("origin", "http://localhost:3001")
        .body(Body::from(
            json!({
                "email": "admin@local",
                "password": "test-self-hosted-password"
            })
            .to_string(),
        ))
        .unwrap();

    let login_response = test_app
        .router
        .clone()
        .oneshot(login_request)
        .await
        .unwrap();
    assert_eq!(login_response.status(), StatusCode::OK);

    let auth_cookie = extract_auth_cookie(
        login_response
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap(),
    )
    .to_string();

    let body = body_to_json(login_response.into_body()).await;
    assert_eq!(body["user"]["email"], "admin@local");
    let bearer_token = body["token"].as_str().unwrap().to_string();

    let me_request = Request::builder()
        .uri("/api/auth/me")
        .method("GET")
        .header("cookie", auth_cookie.clone())
        .body(Body::empty())
        .unwrap();

    let me_response = test_app.router.clone().oneshot(me_request).await.unwrap();
    assert_eq!(me_response.status(), StatusCode::OK);

    let logout_request = Request::builder()
        .uri("/api/auth/logout")
        .method("POST")
        .header("cookie", auth_cookie.clone())
        .header("origin", "http://localhost:3001")
        .body(Body::empty())
        .unwrap();

    let logout_response = test_app
        .router
        .clone()
        .oneshot(logout_request)
        .await
        .unwrap();
    assert_eq!(logout_response.status(), StatusCode::OK);

    let me_after_logout_request = Request::builder()
        .uri("/api/auth/me")
        .method("GET")
        .header("cookie", auth_cookie)
        .body(Body::empty())
        .unwrap();

    let me_after_logout_response = test_app
        .router
        .clone()
        .oneshot(me_after_logout_request)
        .await
        .unwrap();
    assert_eq!(me_after_logout_response.status(), StatusCode::UNAUTHORIZED);

    let me_after_logout_bearer_request = Request::builder()
        .uri("/api/auth/me")
        .method("GET")
        .header("authorization", format!("Bearer {bearer_token}"))
        .body(Body::empty())
        .unwrap();

    let me_after_logout_bearer_response = test_app
        .router
        .clone()
        .oneshot(me_after_logout_bearer_request)
        .await
        .unwrap();
    assert_eq!(
        me_after_logout_bearer_response.status(),
        StatusCode::UNAUTHORIZED
    );
}
fn find_set_cookie(response: &axum::response::Response, name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|cookie| cookie.starts_with(&prefix))
        .map(str::to_string)
}

async fn post_login(
    router: &axum::Router,
    email: &str,
    password: &str,
    client_address: SocketAddr,
    cookie: Option<&str>,
) -> axum::response::Response {
    let mut builder = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("origin", "http://localhost:3001")
        .extension(ConnectInfo(client_address));
    if let Some(cookie) = cookie {
        builder = builder.header("cookie", cookie);
    }
    let request = builder
        .body(Body::from(
            json!({ "email": email, "password": password }).to_string(),
        ))
        .unwrap();
    router.clone().oneshot(request).await.unwrap()
}

#[tokio::test]
async fn recognized_login_device_bypasses_ip_lockout_and_keeps_own_device_limit() {
    let test_app = create_test_app().await;
    let shared_ip = SocketAddr::from(([192, 0, 2, 10], 4242));
    let clean_ip = SocketAddr::from(([192, 0, 2, 30], 4242));

    let initial_login = post_login(
        &test_app.router,
        "admin@local",
        "test-self-hosted-password",
        shared_ip,
        None,
    )
    .await;
    assert_eq!(initial_login.status(), StatusCode::OK);
    let auth_set_cookie = find_set_cookie(&initial_login, "auth_token").unwrap();
    let device_set_cookie = find_set_cookie(&initial_login, "login_device").unwrap();
    let device_attributes: Vec<_> = device_set_cookie.split("; ").collect();
    assert!(device_attributes.contains(&"HttpOnly"));
    assert!(device_attributes.contains(&"SameSite=Lax"));
    assert!(device_attributes.contains(&"Path=/api/auth/login"));
    assert!(!device_attributes.contains(&"Secure"));

    let auth_cookie = extract_auth_cookie(&auth_set_cookie).to_string();
    let device_cookie = extract_auth_cookie(&device_set_cookie).to_string();
    let initial_device_id = device_cookie.split('.').nth(1).unwrap().to_string();

    // Logout clears auth_token without clearing login_device.
    let logout_response = test_app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/logout")
                .method("POST")
                .header("cookie", &auth_cookie)
                .header("origin", "http://localhost:3001")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_response.status(), StatusCode::OK);
    assert!(find_set_cookie(&logout_response, "auth_token").is_some());
    assert!(find_set_cookie(&logout_response, "login_device").is_none());

    // Exhaust the IP bucket with unrecognized failed attempts.
    for _ in 0..10 {
        let failed = post_login(
            &test_app.router,
            "admin@local",
            "wrong-password",
            shared_ip,
            None,
        )
        .await;
        assert_eq!(failed.status(), StatusCode::BAD_REQUEST);
    }
    let blocked_failure = post_login(
        &test_app.router,
        "admin@local",
        "wrong-password",
        shared_ip,
        None,
    )
    .await;
    assert_eq!(blocked_failure.status(), StatusCode::TOO_MANY_REQUESTS);

    // Unrecognized clients on the flooded IP are blocked even with the right password.
    let blocked_valid = post_login(
        &test_app.router,
        "admin@local",
        "test-self-hosted-password",
        shared_ip,
        None,
    )
    .await;
    assert_eq!(blocked_valid.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        body_to_json(blocked_valid.into_body()).await["error_code"],
        "endpoint_rate_limit"
    );

    // The recognized device still signs in from the flooded IP and keeps its device ID.
    let recognized_login = post_login(
        &test_app.router,
        "admin@local",
        "test-self-hosted-password",
        shared_ip,
        Some(&device_cookie),
    )
    .await;
    assert_eq!(recognized_login.status(), StatusCode::OK);
    let refreshed_device_cookie = find_set_cookie(&recognized_login, "login_device").unwrap();
    let refreshed_device_id = extract_auth_cookie(&refreshed_device_cookie)
        .split('.')
        .nth(1)
        .unwrap()
        .to_string();
    assert_eq!(refreshed_device_id, initial_device_id);

    // The recognized device enforces its own 10-failure limit without charging the IP bucket.
    for _ in 0..10 {
        let failed = post_login(
            &test_app.router,
            "admin@local",
            "wrong-password",
            clean_ip,
            Some(&device_cookie),
        )
        .await;
        assert_eq!(failed.status(), StatusCode::BAD_REQUEST);
    }
    let device_blocked = post_login(
        &test_app.router,
        "admin@local",
        "wrong-password",
        clean_ip,
        Some(&device_cookie),
    )
    .await;
    assert_eq!(device_blocked.status(), StatusCode::TOO_MANY_REQUESTS);

    let device_blocked_valid = post_login(
        &test_app.router,
        "admin@local",
        "test-self-hosted-password",
        clean_ip,
        Some(&device_cookie),
    )
    .await;
    assert_eq!(device_blocked_valid.status(), StatusCode::TOO_MANY_REQUESTS);

    // An unrecognized client on clean_ip was not charged by the recognized device's failures.
    let clean_ip_login = post_login(
        &test_app.router,
        "admin@local",
        "test-self-hosted-password",
        clean_ip,
        None,
    )
    .await;
    assert_eq!(clean_ip_login.status(), StatusCode::OK);
}

#[tokio::test]
async fn login_device_cookie_is_account_bound_and_tamper_resistant() {
    let test_app = create_test_app().await;
    let client_ip = SocketAddr::from(([192, 0, 2, 40], 4242));

    let admin_login = post_login(
        &test_app.router,
        "admin@local",
        "test-self-hosted-password",
        client_ip,
        None,
    )
    .await;
    assert_eq!(admin_login.status(), StatusCode::OK);
    let device_set_cookie = find_set_cookie(&admin_login, "login_device").unwrap();
    let device_cookie = extract_auth_cookie(&device_set_cookie).to_string();

    // A device cookie bound to admin@local falls back to IP limiting for a different email.
    for _ in 0..10 {
        let failed = post_login(
            &test_app.router,
            "other@local",
            "wrong-password",
            client_ip,
            Some(&device_cookie),
        )
        .await;
        assert_eq!(failed.status(), StatusCode::BAD_REQUEST);
    }
    let blocked = post_login(
        &test_app.router,
        "other@local",
        "wrong-password",
        client_ip,
        Some(&device_cookie),
    )
    .await;
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);

    // A tampered device cookie cannot bypass the blocked IP bucket either.
    let tampered_cookie = format!("{device_cookie}x");
    let tampered_attempt = post_login(
        &test_app.router,
        "admin@local",
        "test-self-hosted-password",
        client_ip,
        Some(&tampered_cookie),
    )
    .await;
    assert_eq!(tampered_attempt.status(), StatusCode::TOO_MANY_REQUESTS);
}
