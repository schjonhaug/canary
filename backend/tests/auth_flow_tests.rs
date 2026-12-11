mod common;

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode},
};
use canary::{api::AppServices, auth::AuthService, config::OperatingMode};
use common::{
    ADMIN_MFA_SECRETS_FILE, LOCAL_FRONTEND_URL, TEST_JWT_SECRET, TEST_SELF_HOSTED_JWT_SECRET,
    TestApp, body_to_json, test_config,
};
use serde_json::{Value, json};
use std::net::SocketAddr;
use tempfile::tempdir;
use tower::ServiceExt;

async fn create_test_app(mode: OperatingMode) -> TestApp {
    let temp_dir = tempdir().unwrap();
    let jwt_secret = match mode {
        OperatingMode::Cloud => TEST_JWT_SECRET,
        OperatingMode::SelfHosted => TEST_SELF_HOSTED_JWT_SECRET,
    };
    let config = test_config(
        temp_dir.path(),
        mode,
        Some(LOCAL_FRONTEND_URL),
        Some(jwt_secret),
    )
    // The cloud admin MFA test writes its synthetic factor here.
    .with_admin_mfa_secrets_file(temp_dir.path().join(ADMIN_MFA_SECRETS_FILE));
    TestApp::new(temp_dir, config, false).await
}

async fn create_user(
    app_services: &AppServices,
    email: &str,
    password: &str,
    email_verified: bool,
) -> String {
    let password_hash = AuthService::hash_password(password).unwrap();

    app_services
        .metadata_db
        .create_user(
            email,
            &password_hash,
            Some("Test User"),
            email_verified,
            Some("USD"),
            Some("en-US"),
        )
        .await
        .unwrap()
}

async fn demo_token(app: &axum::Router) -> String {
    let request = Request::builder()
        .uri("/api/auth/demo-login")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(json!({}).to_string()))
        .unwrap();

    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split("; ")
            .any(|attribute| attribute == "Secure")
    );

    body_to_json(response.into_body()).await["token"]
        .as_str()
        .unwrap()
        .to_string()
}

fn extract_auth_cookie(set_cookie: &str) -> &str {
    set_cookie.split(';').next().unwrap()
}

#[tokio::test]
async fn registration_does_not_issue_an_authenticated_session() {
    // Keep this synthetic registration entirely local, including delivery hooks.
    // Do not mutate process-wide environment while other tests may be running.
    assert!(
        std::env::var_os("RESEND_API_KEY").is_none(),
        "Run registration tests with RESEND_API_KEY unset to disable external email delivery"
    );
    assert!(
        std::env::var_os("ADMIN_NOTIFICATION_TOPIC").is_none(),
        "Run registration tests with ADMIN_NOTIFICATION_TOPIC unset to disable external notifications"
    );
    for mode in [OperatingMode::Cloud, OperatingMode::SelfHosted] {
        let cloud = matches!(mode, OperatingMode::Cloud);
        let app = create_test_app(mode).await;
        let response = app
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/auth/register")
                    .method("POST")
                    .header("content-type", "application/json")
                    .header("origin", "http://localhost:3001")
                    .body(Body::from(
                        json!({
                            "email": "registration@example.com",
                            "password": "correct-horse-battery",
                            "name": "Synthetic Registration",
                            "marketing_emails_opt_in": false
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            if cloud {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            }
        );
        assert!(!response.headers().contains_key("set-cookie"));
        let body = body_to_json(response.into_body()).await;
        assert!(body.get("token").is_none());
        let user = app
            .app_services
            .metadata_db
            .get_user_by_email("registration@example.com")
            .await
            .unwrap();
        assert_eq!(user.is_some(), cloud);
        if let Some(user) = user {
            assert!(!user.email_verified);
        }
        let me = app
            .router
            .oneshot(
                Request::builder()
                    .uri("/api/auth/me")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(me.status(), StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn test_cloud_login_rejects_cross_site_origin() {
    let test_app = create_test_app(OperatingMode::Cloud).await;
    create_user(
        &test_app.app_services,
        "user@example.com",
        "correct-horse-battery",
        true,
    )
    .await;

    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("origin", "https://attacker.example")
        .body(Body::from(
            json!({
                "email": "user@example.com",
                "password": "correct-horse-battery"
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
    let test_app = create_test_app(OperatingMode::SelfHosted).await;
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
    let test_app = create_test_app(OperatingMode::SelfHosted).await;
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
    let test_app = create_test_app(OperatingMode::SelfHosted).await;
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
        let test_app = create_test_app(OperatingMode::SelfHosted).await;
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
    let test_app = create_test_app(OperatingMode::SelfHosted).await;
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
    let test_app = create_test_app(OperatingMode::SelfHosted).await;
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
    let test_app = create_test_app(OperatingMode::SelfHosted).await;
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
    let test_app = create_test_app(OperatingMode::SelfHosted).await;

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
async fn test_cloud_mode_rejects_same_origin_metadata_for_unconfigured_origin() {
    let test_app = create_test_app(OperatingMode::Cloud).await;
    create_user(
        &test_app.app_services,
        "user@example.com",
        "correct-horse-battery",
        true,
    )
    .await;

    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("origin", "https://canary.node.local:54984")
        .header("sec-fetch-site", "same-origin")
        .body(Body::from(
            json!({
                "email": "user@example.com",
                "password": "correct-horse-battery"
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
async fn test_cloud_mode_ignores_matching_public_origin_without_fetch_metadata() {
    let test_app = create_test_app(OperatingMode::Cloud).await;
    let public_origin = "http://192.168.1.50:3005";
    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("origin", public_origin)
        .header("x-canary-public-origin", public_origin)
        .body(Body::from(
            json!({
                "email": "user@example.com",
                "password": "correct-horse-battery"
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
async fn test_cookie_authenticated_request_requires_browser_provenance() {
    let test_app = create_test_app(OperatingMode::Cloud).await;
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
async fn demo_session_cannot_send_or_verify_contact_otp() {
    let test_app = create_test_app(OperatingMode::Cloud).await;
    let token = demo_token(&test_app.router).await;

    for (path, payload) in [
        (
            "/api/wallets/any-wallet/contacts/send-verification",
            json!({
                "name": "Demo Contact",
                "email_address": "contact@example.com"
            }),
        ),
        (
            "/api/wallets/any-wallet/contacts/verify",
            json!({
                "email_address": "contact@example.com",
                "code": "123456"
            }),
        ),
    ] {
        let request = Request::builder()
            .uri(path)
            .method("POST")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(payload.to_string()))
            .unwrap();

        let response = test_app.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");

        let response_body = body_to_json(response.into_body()).await;
        assert_eq!(response_body["error_code"], "demo_read_only");
    }
}

#[tokio::test]
async fn test_login_me_logout_invalidates_session() {
    let test_app = create_test_app(OperatingMode::Cloud).await;
    create_user(
        &test_app.app_services,
        "user@example.com",
        "correct-horse-battery",
        true,
    )
    .await;

    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .header("origin", "http://localhost:3001")
        .body(Body::from(
            json!({
                "email": "user@example.com",
                "password": "correct-horse-battery"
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
        cookie_header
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

    let body = body_to_json(login_response.into_body()).await;
    assert_eq!(body["user"]["email"], "user@example.com");
    assert!(body["token"].as_str().is_some());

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
    let cookie_header = logout_response.headers()["set-cookie"].to_str().unwrap();
    assert!(
        cookie_header
            .split("; ")
            .any(|attribute| attribute == "Secure")
    );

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
}

#[tokio::test]
async fn test_cloud_mode_accepts_valid_bearer_token_with_session() {
    let test_app = create_test_app(OperatingMode::Cloud).await;
    create_user(
        &test_app.app_services,
        "bearer-user@example.com",
        "password123",
        true,
    )
    .await;

    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "email": "bearer-user@example.com",
                "password": "password123"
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
async fn test_login_rejects_invalid_password_and_unverified_email() {
    let test_app = create_test_app(OperatingMode::Cloud).await;
    create_user(
        &test_app.app_services,
        "verified@example.com",
        "password123",
        true,
    )
    .await;
    create_user(
        &test_app.app_services,
        "pending@example.com",
        "password123",
        false,
    )
    .await;

    let invalid_password_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "email": "verified@example.com",
                "password": "wrong-password"
            })
            .to_string(),
        ))
        .unwrap();

    let invalid_password_response = test_app
        .router
        .clone()
        .oneshot(invalid_password_request)
        .await
        .unwrap();
    assert_eq!(invalid_password_response.status(), StatusCode::BAD_REQUEST);

    let invalid_password_body = body_to_json(invalid_password_response.into_body()).await;
    assert_eq!(invalid_password_body["error_code"], "invalid_credentials");

    let unverified_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "email": "pending@example.com",
                "password": "password123"
            })
            .to_string(),
        ))
        .unwrap();

    let unverified_response = test_app.router.oneshot(unverified_request).await.unwrap();
    assert_eq!(unverified_response.status(), StatusCode::FORBIDDEN);

    let unverified_body = body_to_json(unverified_response.into_body()).await;
    assert_eq!(unverified_body["error_code"], "email_not_verified");
}

#[tokio::test]
async fn test_verify_email_endpoint_marks_user_verified() {
    let test_app = create_test_app(OperatingMode::Cloud).await;
    let user_id = create_user(
        &test_app.app_services,
        "verify@example.com",
        "password123",
        false,
    )
    .await;

    let token = "verify-token";
    let token_hash = AuthService::hash_token(token);
    test_app
        .app_services
        .metadata_db
        .create_email_verification_token(&user_id, &token_hash)
        .await
        .unwrap();

    let verify_request = Request::builder()
        .uri(format!("/api/auth/verify-email/{token}"))
        .method("GET")
        .body(Body::empty())
        .unwrap();

    let verify_response = test_app
        .router
        .clone()
        .oneshot(verify_request)
        .await
        .unwrap();
    assert_eq!(verify_response.status(), StatusCode::OK);

    let user = test_app
        .app_services
        .metadata_db
        .get_user_by_email("verify@example.com")
        .await
        .unwrap()
        .unwrap();
    assert!(user.email_verified);
}

#[tokio::test]
async fn test_reset_password_endpoint_updates_password_and_clears_token() {
    let test_app = create_test_app(OperatingMode::Cloud).await;
    let user_id = create_user(
        &test_app.app_services,
        "reset@example.com",
        "old-password",
        true,
    )
    .await;

    let token = "reset-token";
    let token_hash = AuthService::hash_token(token);
    test_app
        .app_services
        .metadata_db
        .create_password_reset_token(&user_id, &token_hash)
        .await
        .unwrap();

    let reset_request = Request::builder()
        .uri(format!("/api/auth/reset-password/{token}"))
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "password": "new-password"
            })
            .to_string(),
        ))
        .unwrap();

    let reset_response = test_app
        .router
        .clone()
        .oneshot(reset_request)
        .await
        .unwrap();
    assert_eq!(reset_response.status(), StatusCode::OK);

    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "email": "reset@example.com",
                "password": "new-password"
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

    let token_lookup = test_app
        .app_services
        .metadata_db
        .verify_password_reset_token(&token_hash)
        .await
        .unwrap();
    assert!(token_lookup.is_none());
}

#[tokio::test]
async fn test_cloud_mode_rejects_invalid_jwt() {
    let test_app = create_test_app(OperatingMode::Cloud).await;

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
    let test_app = create_test_app(OperatingMode::Cloud).await;
    create_user(
        &test_app.app_services,
        "cookie-user@example.com",
        "password123",
        true,
    )
    .await;

    let login_request = Request::builder()
        .uri("/api/auth/login")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "email": "cookie-user@example.com",
                "password": "password123"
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
    let test_app = create_test_app(OperatingMode::SelfHosted).await;

    let token = AuthService::new(TEST_SELF_HOSTED_JWT_SECRET.to_string(), None)
        .generate_token("foss-user", "admin@local", true, false)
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
    let test_app = create_test_app(OperatingMode::SelfHosted).await;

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

async fn sign_in(app: &axum::Router, code: Option<String>) -> (StatusCode, Value) {
    let response = app.clone().oneshot(Request::builder().method("POST").uri("/api/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(json!({"email":"synthetic-admin@example.com", "password":"correct-horse-battery", "mfa_code":code}).to_string())).unwrap()).await.unwrap();
    let status = response.status();
    assert_eq!(
        find_set_cookie(&response, "login_device").is_some(),
        status == StatusCode::OK
    );
    (status, body_to_json(response.into_body()).await)
}
async fn me(app: &axum::Router, token: &str) -> StatusCode {
    app.clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/me")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn cloud_admin_requires_fresh_non_replayed_mfa_and_rejects_old_sessions() {
    use bdk_wallet::rusqlite::{Connection, params};
    use std::os::unix::fs::PermissionsExt;
    let app = create_test_app(OperatingMode::Cloud).await;
    let user_id = create_user(
        &app.app_services,
        "synthetic-admin@example.com",
        "correct-horse-battery",
        true,
    )
    .await;
    let connection = Connection::open(&app.db_path).unwrap();
    connection
        .execute(
            "UPDATE users SET is_admin = 1 WHERE id = ?1",
            params![user_id],
        )
        .unwrap();
    let file = app.temp_dir.path().join(ADMIN_MFA_SECRETS_FILE);
    // RFC 6238 test vector, not an actual enrollment secret.
    let secret = totp_rs::Secret::new(Box::from(*b"12345678901234567890"));
    std::fs::write(&file, json!({&user_id: secret.to_base32()}).to_string()).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let factor = totp_rs::Builder::new().with_secret(secret).build().unwrap();
    let old_token = AuthService::new(TEST_JWT_SECRET.into(), None)
        .generate_token(&user_id, "synthetic-admin@example.com", true, false)
        .unwrap();
    app.app_services
        .metadata_db
        .create_session(
            &user_id,
            &AuthService::hash_token(&old_token),
            chrono::Utc::now() + chrono::Duration::days(7),
        )
        .await
        .unwrap();
    assert_eq!(me(&app.router, &old_token).await, StatusCode::UNAUTHORIZED);
    let (status, body) = sign_in(&app.router, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error_code"], "admin_mfa_required");
    assert_eq!(
        sign_in(&app.router, Some("wrong".into())).await.0,
        StatusCode::UNAUTHORIZED
    );
    let now = u64::try_from(chrono::Utc::now().timestamp()).unwrap();
    let code = factor.generate(now).to_string();
    let (status, body) = sign_in(&app.router, Some(code.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let token = body["token"].as_str().unwrap();
    assert_eq!(me(&app.router, token).await, StatusCode::OK);
    assert_eq!(
        sign_in(&app.router, Some(code)).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sign_in(&app.router, Some(factor.generate(now - 300).to_string()))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    connection
        .execute(
            "UPDATE sessions SET admin_mfa_verified_at = unixepoch() - 901",
            [],
        )
        .unwrap();
    assert_eq!(me(&app.router, token).await, StatusCode::UNAUTHORIZED);
    connection
        .execute(
            "UPDATE sessions SET admin_mfa_verified_at = unixepoch()",
            [],
        )
        .unwrap();
    // Rotating/removing the external enrollment invalidates existing sessions immediately.
    let replacement = totp_rs::Secret::new(Box::from(*b"09876543210987654321"));
    std::fs::write(
        &file,
        json!({&user_id: replacement.to_base32()}).to_string(),
    )
    .unwrap();
    assert_eq!(me(&app.router, token).await, StatusCode::UNAUTHORIZED);
    let next_factor = totp_rs::Builder::new()
        .with_secret(replacement)
        .build()
        .unwrap();
    let (status, replacement_body) =
        sign_in(&app.router, Some(next_factor.generate(now).to_string())).await;
    assert_eq!(status, StatusCode::OK, "{replacement_body}");
    assert_eq!(
        sign_in(&app.router, Some("000000".into())).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    std::fs::write(&file, "{}").unwrap();
    assert_eq!(
        me(&app.router, replacement_body["token"].as_str().unwrap()).await,
        StatusCode::UNAUTHORIZED
    );
    let (one, two) = tokio::join!(
        app.app_services
            .metadata_db
            .consume_admin_mfa_step(&user_id, "synthetic-version", 10),
        app.app_services
            .metadata_db
            .consume_admin_mfa_step(&user_id, "synthetic-version", 10)
    );
    assert_ne!(one.unwrap(), two.unwrap());
    let audit: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM admin_audit_log WHERE operation = 'admin_mfa_login'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(audit, 2);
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
    let test_app = create_test_app(OperatingMode::SelfHosted).await;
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
async fn login_device_cookie_is_account_bound_tamper_resistant_and_excluded_from_demo() {
    let test_app = create_test_app(OperatingMode::Cloud).await;
    create_user(
        &test_app.app_services,
        "attacker@example.com",
        "attacker-password-123",
        true,
    )
    .await;
    create_user(
        &test_app.app_services,
        "victim@example.com",
        "victim-password-123",
        true,
    )
    .await;

    let attacker_ip = SocketAddr::from(([192, 0, 2, 40], 4242));
    let attacker_login = post_login(
        &test_app.router,
        "attacker@example.com",
        "attacker-password-123",
        attacker_ip,
        None,
    )
    .await;
    assert_eq!(attacker_login.status(), StatusCode::OK);
    let attacker_device_set_cookie = find_set_cookie(&attacker_login, "login_device").unwrap();
    let attributes: Vec<_> = attacker_device_set_cookie.split("; ").collect();
    assert!(attributes.contains(&"Secure"));
    assert!(attributes.contains(&"HttpOnly"));
    assert!(attributes.contains(&"SameSite=Lax"));
    assert!(attributes.contains(&"Path=/api/auth/login"));
    let attacker_device_cookie = extract_auth_cookie(&attacker_device_set_cookie).to_string();

    // Attacker's device cookie is bound to attacker@example.com and falls back to IP limiting
    // when used against victim@example.com.
    for _ in 0..10 {
        let failed = post_login(
            &test_app.router,
            "victim@example.com",
            "wrong-password",
            attacker_ip,
            Some(&attacker_device_cookie),
        )
        .await;
        assert_eq!(failed.status(), StatusCode::BAD_REQUEST);
    }
    let blocked = post_login(
        &test_app.router,
        "victim@example.com",
        "wrong-password",
        attacker_ip,
        Some(&attacker_device_cookie),
    )
    .await;
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);

    // A tampered device cookie cannot bypass the blocked IP bucket either.
    let tampered_cookie = format!("{attacker_device_cookie}x");
    let tampered_attempt = post_login(
        &test_app.router,
        "attacker@example.com",
        "attacker-password-123",
        attacker_ip,
        Some(&tampered_cookie),
    )
    .await;
    assert_eq!(tampered_attempt.status(), StatusCode::TOO_MANY_REQUESTS);

    // Password-less demo login never issues a login_device cookie.
    let demo_response = test_app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/demo-login")
                .method("POST")
                .header("content-type", "application/json")
                .body(Body::from(json!({}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(demo_response.status(), StatusCode::OK);
    assert!(find_set_cookie(&demo_response, "auth_token").is_some());
    assert!(find_set_cookie(&demo_response, "login_device").is_none());
}
