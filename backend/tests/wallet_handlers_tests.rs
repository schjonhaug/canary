//! Integration tests for wallet HTTP handlers
//!
//! Tests use self-hosted mode with an authenticated built-in admin user.
//! Run with: cargo test --test `wallet_handlers_tests`

mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode, header::AUTHORIZATION},
};
use bdk_wallet::rusqlite::Connection;
use canary::{
    WalletDetailResponse, WalletMetadata, WalletsListResponse,
    api::AppServices,
    config::OperatingMode,
    metadata::{
        EventType, TimelockSpend, TimelockSpendPath, TransactionCursor, TransactionInsert,
        TransactionStatus, WalletStatus,
    },
    wallet::Timelock,
};
use common::{
    SELF_HOSTED_ADMIN_EMAIL, SELF_HOSTED_USER_ID, TEST_SELF_HOSTED_JWT_SECRET, TestApp,
    VALID_TESTNET_DESCRIPTOR, body_to_json, create_self_hosted_admin_session,
    create_session_for_user, test_config, test_token,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tempfile::{TempDir, tempdir};
use tower::ServiceExt;

// Valid testnet XPUB (same key, no descriptor wrapper)
const VALID_TESTNET_XPUB: &str = "tpubDDDa5znrsZrYc3yVHe1iGrmsdrfSELKXK9AkkJL9LNQB2FwTbgtZBdVEunSv5qdLADWyTDXcA5scsjGBjPGsrWmxHuanS6nH5iRh3uZ4Uj5";

// Mainnet XPUB for network mismatch test
const MAINNET_XPUB: &str = "zpub6rFR7y4Q2AijBEqTUquhVz398htDFrtymD9xYYfG1m4wAcvPhXNfE3EfH1r1ADqtfSdVCToUG868RvUUkgDKf31mGDtKsAYz2oz2AGutZYs";

/// Builds a self-hosted app with a session for the built-in admin.
/// The returned `TempDir` owns the database and must outlive the test.
async fn create_test_app() -> (axum::Router, TempDir) {
    let (router, temp_dir, _app_services) = create_test_app_with_services().await;
    (router, temp_dir)
}

async fn create_test_app_with_services() -> (axum::Router, TempDir, Arc<AppServices>) {
    let temp_dir = tempdir().unwrap();
    let config = test_config(
        temp_dir.path(),
        OperatingMode::SelfHosted,
        None,
        Some(TEST_SELF_HOSTED_JWT_SECRET),
    );
    let test_app = TestApp::new(temp_dir, config, true).await;
    create_self_hosted_admin_session(&test_app.app_services, TEST_SELF_HOSTED_JWT_SECRET).await;
    (test_app.router, test_app.temp_dir, test_app.app_services)
}

fn authorized_request(request: Request<Body>) -> Request<Body> {
    authorized_request_for_user(request, SELF_HOSTED_USER_ID, SELF_HOSTED_ADMIN_EMAIL, true)
}

fn authorized_request_for_user(
    request: Request<Body>,
    user_id: &str,
    email: &str,
    is_admin: bool,
) -> Request<Body> {
    let token = test_token(TEST_SELF_HOSTED_JWT_SECRET, user_id, email, is_admin);
    let (mut parts, body) = request.into_parts();
    parts
        .headers
        .insert(AUTHORIZATION, format!("Bearer {token}").parse().unwrap());
    Request::from_parts(parts, body)
}

// =============================================================================
// POST /api/wallets - Create Wallet Tests
// =============================================================================

#[tokio::test]
async fn test_create_wallet_success() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Test Wallet",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "Expected 201 CREATED for valid wallet creation"
    );

    let body = body_to_json(response.into_body()).await;
    assert!(
        body.get("message").is_some(),
        "Response should have message"
    );
    assert!(body.get("wallet").is_some(), "Response should have wallet");

    let wallet = &body["wallet"];
    assert_eq!(wallet["name"], "Test Wallet");
    assert_eq!(wallet["status"], "pending", "New wallet should be pending");
}

#[tokio::test]
async fn test_create_wallet_accepts_wrapped_sparrow_descriptor() {
    let (app, _temp_dir) = create_test_app().await;
    let wrapped = format!("wpkh(\n  {VALID_TESTNET_XPUB}\n  /<0;1>/*\n)");

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Wrapped Sparrow Paste",
                "descriptor": wrapped
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "Expected 201 CREATED for descriptor wrapped with whitespace"
    );
}

#[tokio::test]
async fn test_create_wallet_accepts_slip132_sortedmulti_descriptor() {
    let (app, _temp_dir) = create_test_app().await;
    let tpub_2 = "tpubDCMRAYcH71Gagskm7E5peNMYB5sKaLLwtn2c4Rb3CMUTRVUk5dkpsskhspa5MEcVZ11LwTcM7R5mzndUCG9WabYcT5hfQHbYVoaLFBZHPCi";
    let tpub_3 = "tpubDDCjkgMuodinFyfhacZPTzffAKtCbuZejpkSMJB673c9ZSsVrq5FnL5rhjFjyCDva5Pka7sn9UDe7xmzpRCNnKNqXbteTnPzLRVNcsvCcpk";
    let vpub_1 =
        xyzpub::convert_version(VALID_TESTNET_XPUB, &xyzpub::Version::VpubMultisig).unwrap();
    let vpub_2 = xyzpub::convert_version(tpub_2, &xyzpub::Version::VpubMultisig).unwrap();
    let vpub_3 = xyzpub::convert_version(tpub_3, &xyzpub::Version::VpubMultisig).unwrap();
    let descriptor = format!(
        "wsh(sortedmulti(2,[aaaaaaaa/48h/0h/0h/2h]{vpub_1}/<0;1>/*,[bbbbbbbb/48h/0h/0h/2h]{vpub_2}/<0;1>/*,[cccccccc/48h/0h/0h/2h]{vpub_3}/<0;1>/*))"
    );

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Sparrow Multisig",
                "descriptor": descriptor
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "Expected 201 CREATED for SLIP-132 sortedmulti descriptor"
    );
}

#[tokio::test]
async fn test_create_wallet_rejects_mainnet_slip132_multisig_on_regtest() {
    let (app, _temp_dir) = create_test_app().await;
    let xpub = "xpub6DEzNop46vmxR49zYWFnMwmEfawSNmAMf6dLH5YKDY463twtvw1XD7ihwJRLPRGZJz799VPFzXHpZu6WdhT29WnaeuChS6aZHZPFmqczR5K";
    let zpub = xyzpub::convert_version(xpub, &xyzpub::Version::ZpubMultisig).unwrap();
    let descriptor = format!("wsh(sortedmulti(2,{zpub}/<0;1>/*,{zpub}/<0;1>/*,{zpub}/<0;1>/*))");

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Mainnet Sparrow Multisig",
                "descriptor": descriptor
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "Expected 400 BAD_REQUEST for mainnet Zpub on regtest"
    );

    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"].as_str().unwrap(), "network_mismatch");
}

#[tokio::test]
async fn test_create_wallet_duplicate_descriptor() {
    let (app, _temp_dir) = create_test_app().await;

    // Create first wallet
    let create_request = json!({
        "name": "First Wallet",
        "descriptor": VALID_TESTNET_DESCRIPTOR
    });

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(create_request.to_string()))
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    // Try to create duplicate wallet
    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Duplicate Wallet",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::CONFLICT,
        "Expected 409 CONFLICT for duplicate descriptor"
    );

    let body = body_to_json(response.into_body()).await;
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("already been added"),
        "Error should mention wallet already exists"
    );
    assert_eq!(
        body["error_code"].as_str().unwrap(),
        "wallet_already_exists",
        "Error should include wallet_already_exists error code"
    );
}

#[tokio::test]
async fn test_validate_balance_alert_success_does_not_create_alert() {
    let (app, _temp_dir, app_services) = create_test_app_with_services().await;
    let wallet_checksum = app_services
        .metadata_db
        .insert_wallet("Alert Wallet", "descriptor-alert-success", "foss-user")
        .await
        .unwrap();
    app_services
        .metadata_db
        .update_wallet_balance_by_checksum(&wallet_checksum, 50_000_000)
        .await
        .unwrap();

    let request = Request::builder()
        .uri(format!(
            "/api/wallets/{wallet_checksum}/balance-alerts/validate"
        ))
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "threshold_sats": 10_000_000,
                "alert_type": "below"
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let alerts = app_services
        .metadata_db
        .get_all_balance_alerts_for_wallet(&wallet_checksum)
        .await
        .unwrap();
    assert!(alerts.is_empty(), "Validation must not create an alert");
}

#[tokio::test]
async fn test_validate_balance_alert_rejects_immediate_trigger() {
    let (app, _temp_dir, app_services) = create_test_app_with_services().await;
    let wallet_checksum = app_services
        .metadata_db
        .insert_wallet("Alert Wallet", "descriptor-alert-immediate", "foss-user")
        .await
        .unwrap();
    app_services
        .metadata_db
        .update_wallet_balance_by_checksum(&wallet_checksum, 50_000_000)
        .await
        .unwrap();

    let request = Request::builder()
        .uri(format!(
            "/api/wallets/{wallet_checksum}/balance-alerts/validate"
        ))
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "threshold_sats": 100_000_000,
                "alert_type": "below"
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "alert_would_trigger_immediately");
    let alerts = app_services
        .metadata_db
        .get_all_balance_alerts_for_wallet(&wallet_checksum)
        .await
        .unwrap();
    assert!(
        alerts.is_empty(),
        "Rejected validation must not create an alert"
    );
}

#[tokio::test]
async fn test_create_balance_alert_rejects_missing_contact_id() {
    let (app, _temp_dir, app_services) = create_test_app_with_services().await;
    let wallet_checksum = app_services
        .metadata_db
        .insert_wallet("Alert Wallet", "descriptor-alert-no-contact", "foss-user")
        .await
        .unwrap();

    let request = Request::builder()
        .uri(format!("/api/wallets/{wallet_checksum}/balance-alerts"))
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "threshold_sats": 10_000_000,
                "alert_type": "below"
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "contact_required");
    let alerts = app_services
        .metadata_db
        .get_all_balance_alerts_for_wallet(&wallet_checksum)
        .await
        .unwrap();
    assert!(
        alerts.is_empty(),
        "Missing contact_id must not create an alert"
    );
}

#[tokio::test]
async fn test_create_wallet_network_mismatch() {
    let (app, _temp_dir) = create_test_app().await;

    // Try to create wallet with mainnet key on regtest server
    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Mainnet Wallet",
                "descriptor": MAINNET_XPUB,
                "script_type": "p2wpkh"
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "Expected 400 BAD_REQUEST for network mismatch"
    );

    let body = body_to_json(response.into_body()).await;
    let error = body["error"].as_str().unwrap();
    assert!(
        error.contains("mainnet") || error.contains("network"),
        "Error should mention network mismatch: {error}"
    );
}

#[tokio::test]
async fn test_self_hosted_register_is_forbidden() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/auth/register")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "email": "admin@local",
                "password": "password123",
                "name": "Admin"
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let body = body_to_json(response.into_body()).await;
    assert_eq!(
        body["error"].as_str().unwrap(),
        "Registration is disabled in self-hosted mode"
    );
}

#[tokio::test]
async fn test_self_hosted_verify_email_is_forbidden() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/auth/verify-email/test-token")
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let body = body_to_json(response.into_body()).await;
    assert_eq!(
        body["error"].as_str().unwrap(),
        "Email verification is unavailable in self-hosted mode"
    );
}

#[tokio::test]
async fn test_self_hosted_forgot_password_is_forbidden() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/auth/forgot-password")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "email": "admin@local"
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let body = body_to_json(response.into_body()).await;
    assert_eq!(
        body["error"].as_str().unwrap(),
        "Password reset is unavailable in self-hosted mode"
    );
}

#[tokio::test]
async fn test_self_hosted_reset_password_is_forbidden() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/auth/reset-password/test-token")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "password": "new-password123"
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let body = body_to_json(response.into_body()).await;
    assert_eq!(
        body["error"].as_str().unwrap(),
        "Password reset is unavailable in self-hosted mode"
    );
}

#[tokio::test]
async fn test_create_wallet_invalid_descriptor() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Invalid Wallet",
                "descriptor": "not_a_valid_descriptor"
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "Expected 400 BAD_REQUEST for invalid descriptor"
    );
}

#[tokio::test]
async fn test_create_wallet_invalid_descriptor_returns_coded_generic_error() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Invalid Wallet",
                "descriptor": "xxx"
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "Expected 400 BAD_REQUEST for invalid descriptor"
    );

    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"].as_str().unwrap(), "invalid_descriptor");
    assert_eq!(
        body["error"].as_str().unwrap(),
        "Invalid descriptor. Please check the format and try again."
    );
    assert!(
        !body["error"].as_str().unwrap().contains("Miniscript"),
        "User-facing error should not leak parser internals"
    );
}

#[tokio::test]
async fn test_create_wallet_non_multipath_descriptor_returns_specific_error() {
    let (app, _temp_dir, app_services) = create_test_app_with_services().await;
    let descriptor = format!("wpkh({VALID_TESTNET_XPUB}/0/*)");

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Single Path Descriptor",
                "descriptor": descriptor
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "Expected 400 BAD_REQUEST for non-multipath descriptor"
    );

    let body = body_to_json(response.into_body()).await;
    assert_eq!(
        body["error_code"].as_str().unwrap(),
        "invalid_descriptor_not_multipath"
    );
    assert_eq!(
        body["error"].as_str().unwrap(),
        "Descriptor must include receive and change paths, for example xpub.../<0;1>/*."
    );

    let wallets = app_services
        .metadata_db
        .get_wallets_for_user(Some("foss-user"))
        .await
        .unwrap();
    assert!(
        wallets.is_empty(),
        "Non-multipath descriptor should be rejected before wallet metadata is inserted"
    );
}

#[tokio::test]
async fn test_create_wallet_rejects_hardened_derivation_after_xpub_before_insert() {
    let (app, _temp_dir, app_services) = create_test_app_with_services().await;
    let descriptor = format!("wpkh({VALID_TESTNET_XPUB}/84h/1h/0h/<0;1>/*)");

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Invalid Hardened Descriptor",
                "descriptor": descriptor
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "Expected 400 BAD_REQUEST for hardened derivation after xpub"
    );

    let body = body_to_json(response.into_body()).await;
    assert_eq!(
        body["error_code"].as_str().unwrap(),
        "invalid_descriptor_hardened_derivation"
    );
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("hardened account paths must be before the xpub")
    );

    let wallets = app_services
        .metadata_db
        .get_wallets_for_user(Some("foss-user"))
        .await
        .unwrap();
    assert!(
        wallets.is_empty(),
        "Invalid descriptor should be rejected before wallet metadata is inserted"
    );
}

#[tokio::test]
async fn test_create_wallet_xpub_fresh_no_script_type() {
    let (app, _temp_dir) = create_test_app().await;

    // Fresh XPUB wallet without script_type should fail
    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Fresh XPUB Wallet",
                "descriptor": VALID_TESTNET_XPUB,
                "is_fresh_wallet": true
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "Expected 400 BAD_REQUEST for fresh XPUB without script_type"
    );

    let body = body_to_json(response.into_body()).await;
    let error = body["error"].as_str().unwrap();
    assert!(
        error.contains("script_type") || error.contains("Script type"),
        "Error should mention script_type requirement: {error}"
    );
}

#[tokio::test]
async fn test_create_wallet_custom_stop_gap_without_script_type() {
    let (app, _temp_dir) = create_test_app().await;

    // Custom stop_gap with XPUB requires explicit script_type
    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Stop Gap Wallet",
                "descriptor": VALID_TESTNET_XPUB,
                "stop_gap": "500"
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "Expected 400 BAD_REQUEST for custom stop_gap without script_type"
    );

    let body = body_to_json(response.into_body()).await;
    let error = body["error"].as_str().unwrap();
    assert!(
        error.to_lowercase().contains("script")
            || error.to_lowercase().contains("stop_gap")
            || error.to_lowercase().contains("stop gap"),
        "Error should mention script_type or stop_gap requirement: {error}"
    );
}

// =============================================================================
// GET /api/wallets - List Wallets Tests
// =============================================================================

#[tokio::test]
async fn test_get_wallets_list_empty() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/wallets")
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);

    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let list: WalletsListResponse = serde_json::from_slice(&bytes).unwrap();

    assert!(list.wallets.is_empty(), "Should return empty wallet list");
    assert!(list.timestamp > 0, "Should have valid timestamp");
}

#[tokio::test]
async fn test_get_wallets_list_with_wallets() {
    let (app, _temp_dir) = create_test_app().await;

    // Create a wallet first
    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "My Wallet",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    // Get wallets list
    let request = Request::builder()
        .uri("/api/wallets")
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let list: WalletsListResponse = serde_json::from_slice(&bytes).unwrap();

    assert_eq!(list.wallets.len(), 1, "Should have one wallet");
    assert_eq!(list.wallets[0].name, "My Wallet");
}

// =============================================================================
// GET /api/wallets/{checksum} - Get Wallet Tests
// =============================================================================

#[tokio::test]
async fn test_get_wallet_success() {
    let (app, _temp_dir) = create_test_app().await;

    // Create a wallet
    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Test Wallet",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let body = body_to_json(response.into_body()).await;
    let checksum = body["wallet"]["checksum"].as_str().unwrap();

    // Get wallet by checksum
    let request = Request::builder()
        .uri(format!("/api/wallets/{checksum}"))
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let wallet: WalletMetadata = serde_json::from_slice(&bytes).unwrap();

    assert_eq!(wallet.checksum, checksum);
    assert_eq!(wallet.name, "Test Wallet");
}

#[tokio::test]
async fn test_get_wallet_not_found() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/wallets/nonexistent_checksum")
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "Expected 404 NOT_FOUND for nonexistent wallet"
    );
}

// =============================================================================
// GET /api/wallets/{checksum}/detail - Get Wallet Detail Tests
// =============================================================================

#[tokio::test]
async fn test_get_wallet_detail_success() {
    let (app, _temp_dir) = create_test_app().await;

    // Create a wallet
    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Detail Test Wallet",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let body = body_to_json(response.into_body()).await;
    let checksum = body["wallet"]["checksum"].as_str().unwrap();

    // Get wallet detail
    let request = Request::builder()
        .uri(format!("/api/wallets/{checksum}/detail"))
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let detail: WalletDetailResponse = serde_json::from_slice(&bytes).unwrap();

    assert_eq!(detail.wallet.checksum, checksum);
    assert_eq!(detail.wallet.name, "Detail Test Wallet");
    assert!(detail.timestamp > 0);
    // Pending wallet should have empty transactions
    assert!(
        detail.transactions.is_empty(),
        "Pending wallet should have no transactions"
    );
}

#[tokio::test]
async fn test_get_wallet_detail_returns_pagination_metadata() {
    let (app, _temp_dir, app_services) = create_test_app_with_services().await;

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Paged Wallet",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let body = body_to_json(response.into_body()).await;
    let checksum = body["wallet"]["checksum"].as_str().unwrap().to_string();
    app_services
        .metadata_db
        .update_wallet_status(&checksum, WalletStatus::Ready)
        .await
        .unwrap();

    for (offset, txid) in ["tx_1", "tx_2"].iter().enumerate() {
        app_services
            .metadata_db
            .insert_transaction(&TransactionInsert {
                txid: txid.to_string(),
                wallet_checksum: checksum.clone(),
                transaction_type: EventType::Receive,
                amount_sats: 1_000 + i64::try_from(offset).unwrap(),
                fee_sats: None,
                block_height: Some(100 + u32::try_from(offset).unwrap()),
                first_seen_at: 1_000 + offset as u64,
                confirmed_at: Some(1_000 + offset as u64),
                parent_txid: None,
                transaction_status: TransactionStatus::Confirmed,
                replaced_by_txid: None,
                replaced_at: None,
                timelock_spend: None,
            })
            .await
            .unwrap();
    }

    let request = Request::builder()
        .uri(format!("/api/wallets/{checksum}/detail?page_size=1"))
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let detail: WalletDetailResponse = serde_json::from_slice(&bytes).unwrap();

    assert_eq!(detail.transactions.len(), 1);
    assert!(detail.pagination.has_more);
    assert!(detail.pagination.next_cursor.is_some());
    assert_eq!(detail.pagination.page_size, 1);
}

#[tokio::test]
async fn test_get_wallet_detail_not_found() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/wallets/nonexistent_checksum/detail")
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "Expected 404 NOT_FOUND for nonexistent wallet detail"
    );
}

#[tokio::test]
async fn test_get_wallet_detail_rejects_invalid_cursor() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/wallets/nonexistent_checksum/detail?cursor=not-a-valid-cursor")
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "invalid_cursor");
}

#[tokio::test]
async fn test_get_wallet_detail_rejects_out_of_range_since_timestamp() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri(format!(
            "/api/wallets/nonexistent_checksum/detail?since_timestamp={}",
            u64::MAX
        ))
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "invalid_since_timestamp");
}

#[tokio::test]
async fn test_get_wallet_detail_rejects_out_of_range_cursor_timestamp() {
    let (app, _temp_dir) = create_test_app().await;
    let cursor = TransactionCursor {
        sort_timestamp: u64::MAX,
        txid: "a".repeat(64),
    }
    .encode();

    let request = Request::builder()
        .uri(format!(
            "/api/wallets/nonexistent_checksum/detail?cursor={cursor}"
        ))
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "invalid_cursor");
}

#[tokio::test]
async fn test_get_wallet_detail_rejects_combined_cursor_and_since_timestamp() {
    let (app, _temp_dir) = create_test_app().await;
    let cursor = TransactionCursor {
        sort_timestamp: 1,
        txid: "a".repeat(64),
    }
    .encode();

    let request = Request::builder()
        .uri(format!(
            "/api/wallets/nonexistent_checksum/detail?cursor={cursor}&since_timestamp=1"
        ))
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "invalid_pagination_mode");
}

#[tokio::test]
async fn test_get_wallet_detail_omits_notification_status_and_endpoint_loads_it() {
    let (app, temp_dir, app_services) = create_test_app_with_services().await;
    let temp_path = temp_dir.path().to_str().unwrap();
    let test_db_path = format!("{temp_path}/test_metadata.sqlite");

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Notification Test Wallet",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();
    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let body = body_to_json(response.into_body()).await;
    let checksum = body["wallet"]["checksum"].as_str().unwrap();

    app_services
        .metadata_db
        .update_wallet_status(checksum, WalletStatus::Ready)
        .await
        .unwrap();
    app_services
        .metadata_db
        .insert_transaction(&TransactionInsert {
            txid: "tx-notify".to_string(),
            wallet_checksum: checksum.to_string(),
            transaction_type: EventType::Receive,
            amount_sats: 42_000,
            fee_sats: None,
            block_height: Some(123),
            first_seen_at: 1_740_000_000,
            confirmed_at: Some(1_740_000_060),
            parent_txid: None,
            transaction_status: TransactionStatus::Confirmed,
            replaced_by_txid: None,
            replaced_at: None,
            timelock_spend: None,
        })
        .await
        .unwrap();

    {
        let conn = Connection::open(&test_db_path).unwrap();
        conn.execute(
            "INSERT INTO notification_logs (id, transaction_txid, transaction_wallet_checksum, provider_name, status, message_content, notification_type, contact_name_snapshot, notification_target_snapshot, provider_type_snapshot, created_at)
             VALUES ('detail-log-1', 'tx-notify', ?1, 'email', 'sent', 'msg', 'confirmed', 'Alice', 'alice@example.com', 'email', '2025-01-01 00:00:01')",
            [checksum],
        )
        .unwrap();
    }

    let request = Request::builder()
        .uri(format!("/api/wallets/{checksum}/detail"))
        .body(Body::empty())
        .unwrap();
    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    let detail: WalletDetailResponse = serde_json::from_value(json.clone()).unwrap();

    assert_eq!(detail.transactions.len(), 1);
    assert!(
        json["transactions"][0].get("notification_status").is_none(),
        "wallet detail transactions should not embed notification_status"
    );

    let request = Request::builder()
        .uri(format!(
            "/api/wallets/{}/transactions/{}/notifications",
            checksum, "tx-notify"
        ))
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(authorized_request(request)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let notifications: Vec<canary::NotificationStatus> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].contact_name, "Alice");
    assert_eq!(notifications[0].provider_name, "email");
}

#[tokio::test]
async fn test_get_wallet_detail_marks_spends_through_a_timelocked_path() {
    let (app, _temp_dir, app_services) = create_test_app_with_services().await;

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Vault",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();
    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = body_to_json(response.into_body()).await;
    let checksum = body["wallet"]["checksum"].as_str().unwrap();

    app_services
        .metadata_db
        .update_wallet_status(checksum, WalletStatus::Ready)
        .await
        .unwrap();
    for (txid, first_seen_at, timelock_spend) in [
        ("tx-primary", 1_740_000_000, None),
        (
            "tx-recovery",
            1_740_000_600,
            Some(TimelockSpend {
                paths: vec![TimelockSpendPath {
                    path_id: Some("0123abcd4567ef89".to_string()),
                    signers: Some("c0ffee11".to_string()),
                    timelocks: vec![Timelock::RelativeBlocks { blocks: 26_280 }],
                }],
            }),
        ),
    ] {
        app_services
            .metadata_db
            .insert_transaction(&TransactionInsert {
                txid: txid.to_string(),
                wallet_checksum: checksum.to_string(),
                transaction_type: EventType::Send,
                amount_sats: 42_000,
                first_seen_at,
                timelock_spend,
                ..TransactionInsert::default()
            })
            .await
            .unwrap();
    }

    let request = Request::builder()
        .uri(format!("/api/wallets/{checksum}/detail"))
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(authorized_request(request)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // Newest first.
    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["transactions"][0]["txid"], "tx-recovery");
    assert_eq!(
        body["transactions"][0]["timelock_spend"],
        json!({
            "paths": [{
                "path_id": "0123abcd4567ef89",
                "signers": "c0ffee11",
                "timelocks": [{ "kind": "relative_blocks", "blocks": 26_280 }],
            }]
        })
    );
    assert_eq!(body["transactions"][1]["txid"], "tx-primary");
    assert!(body["transactions"][1]["timelock_spend"].is_null());
}

#[tokio::test]
async fn test_get_transaction_notifications_wallet_not_found() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/wallets/nonexistent/transactions/abcd/notifications")
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "wallet_not_found");
}

#[tokio::test]
async fn test_get_transaction_notifications_transaction_not_found() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Notification Missing Tx Wallet",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();
    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let body = body_to_json(response.into_body()).await;
    let checksum = body["wallet"]["checksum"].as_str().unwrap();

    let request = Request::builder()
        .uri(format!(
            "/api/wallets/{}/transactions/{}/notifications",
            checksum, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        ))
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "transaction_not_found");
}

#[tokio::test]
async fn test_get_transaction_notifications_forbidden_for_non_owner() {
    let (app, _temp_dir, app_services) = create_test_app_with_services().await;

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Notification Forbidden Wallet",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();
    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let body = body_to_json(response.into_body()).await;
    let checksum = body["wallet"]["checksum"].as_str().unwrap();

    app_services
        .metadata_db
        .insert_transaction(&TransactionInsert {
            txid: "forbidden-tx".to_string(),
            wallet_checksum: checksum.to_string(),
            transaction_type: EventType::Receive,
            amount_sats: 10_000,
            fee_sats: None,
            block_height: None,
            first_seen_at: 1_740_000_000,
            confirmed_at: None,
            parent_txid: None,
            transaction_status: TransactionStatus::Pending,
            replaced_by_txid: None,
            replaced_at: None,
            timelock_spend: None,
        })
        .await
        .unwrap();

    let other_email = "other@example.com";
    let other_user_id = app_services
        .metadata_db
        .create_user(other_email, "hash", Some("Other User"), true, None, None)
        .await
        .unwrap();
    create_session_for_user(
        &app_services,
        TEST_SELF_HOSTED_JWT_SECRET,
        &other_user_id,
        other_email,
        false,
    )
    .await;

    let request = Request::builder()
        .uri(format!(
            "/api/wallets/{}/transactions/{}/notifications",
            checksum, "forbidden-tx"
        ))
        .body(Body::empty())
        .unwrap();
    let response = app
        .oneshot(authorized_request_for_user(
            request,
            &other_user_id,
            other_email,
            false,
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["error_code"], "access_denied");
}

#[tokio::test]
async fn test_get_transaction_notifications_success_for_non_admin_owner() {
    let (app, temp_dir, app_services) = create_test_app_with_services().await;
    let temp_path = temp_dir.path().to_str().unwrap();
    let test_db_path = format!("{temp_path}/test_metadata.sqlite");
    let owner_email = "owner@example.com";
    let owner_user_id = app_services
        .metadata_db
        .create_user(owner_email, "hash", Some("Owner User"), true, None, None)
        .await
        .unwrap();
    create_session_for_user(
        &app_services,
        TEST_SELF_HOSTED_JWT_SECRET,
        &owner_user_id,
        owner_email,
        false,
    )
    .await;

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Notification Owner Wallet",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();
    let response = app
        .clone()
        .oneshot(authorized_request_for_user(
            request,
            &owner_user_id,
            owner_email,
            false,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let body = body_to_json(response.into_body()).await;
    let checksum = body["wallet"]["checksum"].as_str().unwrap();

    app_services
        .metadata_db
        .insert_transaction(&TransactionInsert {
            txid: "owner-tx".to_string(),
            wallet_checksum: checksum.to_string(),
            transaction_type: EventType::Receive,
            amount_sats: 25_000,
            fee_sats: None,
            block_height: Some(321),
            first_seen_at: 1_740_000_000,
            confirmed_at: Some(1_740_000_060),
            parent_txid: None,
            transaction_status: TransactionStatus::Confirmed,
            replaced_by_txid: None,
            replaced_at: None,
            timelock_spend: None,
        })
        .await
        .unwrap();

    {
        let conn = Connection::open(&test_db_path).unwrap();
        conn.execute(
            "INSERT INTO notification_logs (id, transaction_txid, transaction_wallet_checksum, provider_name, status, message_content, notification_type, contact_name_snapshot, notification_target_snapshot, provider_type_snapshot, created_at)
             VALUES ('owner-log-1', 'owner-tx', ?1, 'email', 'sent', 'msg', 'confirmed', 'Owner', 'owner@example.com', 'email', '2025-01-01 00:00:01')",
            [checksum],
        )
        .unwrap();
    }

    let request = Request::builder()
        .uri(format!(
            "/api/wallets/{}/transactions/{}/notifications",
            checksum, "owner-tx"
        ))
        .body(Body::empty())
        .unwrap();
    let response = app
        .oneshot(authorized_request_for_user(
            request,
            &owner_user_id,
            owner_email,
            false,
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);

    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let notifications: Vec<canary::NotificationStatus> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].contact_name, "Owner");
}

// =============================================================================
// PUT /api/wallets/{checksum} - Update Wallet Tests
// =============================================================================

#[tokio::test]
async fn test_update_wallet_success() {
    let (app, _temp_dir) = create_test_app().await;

    // Create a wallet
    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Original Name",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let body = body_to_json(response.into_body()).await;
    let checksum = body["wallet"]["checksum"].as_str().unwrap();

    // Update wallet name
    let request = Request::builder()
        .uri(format!("/api/wallets/{checksum}"))
        .method("PUT")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Updated Name"
            })
            .to_string(),
        ))
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // Verify the update
    let request = Request::builder()
        .uri(format!("/api/wallets/{checksum}"))
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let wallet: WalletMetadata = serde_json::from_slice(&bytes).unwrap();

    assert_eq!(wallet.name, "Updated Name");
}

#[tokio::test]
async fn test_update_wallet_empty_name() {
    let (app, _temp_dir) = create_test_app().await;

    // Create a wallet
    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Test Wallet",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let body = body_to_json(response.into_body()).await;
    let checksum = body["wallet"]["checksum"].as_str().unwrap();

    // Try to update with empty name
    let request = Request::builder()
        .uri(format!("/api/wallets/{checksum}"))
        .method("PUT")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": ""
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "Expected 400 BAD_REQUEST for empty name"
    );
}

#[tokio::test]
async fn test_update_wallet_not_found() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/wallets/nonexistent_checksum")
        .method("PUT")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "New Name"
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "Expected 404 NOT_FOUND for nonexistent wallet update"
    );
}

// =============================================================================
// DELETE /api/wallets/{checksum} - Delete Wallet Tests
// =============================================================================

#[tokio::test]
async fn test_delete_wallet_success() {
    const MAX_ATTEMPTS: usize = 20;
    const RETRY_DELAY: tokio::time::Duration = tokio::time::Duration::from_millis(100);
    let (app, _temp_dir) = create_test_app().await;

    // Create a wallet
    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Wallet to Delete",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let body = body_to_json(response.into_body()).await;
    let checksum = body["wallet"]["checksum"].as_str().unwrap().to_string();

    // Delete the wallet (soft delete)
    let request = Request::builder()
        .uri(format!("/api/wallets/{checksum}"))
        .method("DELETE")
        .body(Body::empty())
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();

    assert_eq!(
        response.status(),
        StatusCode::NO_CONTENT,
        "Expected 204 NO_CONTENT for successful delete"
    );

    // Soft deleted wallet is still visible until background sync removes it
    // It should be marked with status: 'deleted'
    // Initial delay to allow async database operations to complete in CI environments
    // CI runners under load may need more time for SQLite writes to propagate
    tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;

    // Use retry loop to handle potential async timing issues in CI environments
    let mut wallet_status = None;

    for attempt in 1..=MAX_ATTEMPTS {
        let request = Request::builder()
            .uri(format!("/api/wallets/{checksum}"))
            .body(Body::empty())
            .unwrap();

        let response = app
            .clone()
            .oneshot(authorized_request(request))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "Soft deleted wallet should still be accessible"
        );

        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let wallet: WalletMetadata = serde_json::from_slice(&bytes).unwrap();
        wallet_status = Some(wallet.status);

        if wallet_status == Some(WalletStatus::Deleted) {
            break;
        }

        if attempt < MAX_ATTEMPTS {
            // Small delay before retrying to allow database state to propagate
            tokio::time::sleep(RETRY_DELAY).await;
        }
    }

    assert_eq!(
        wallet_status,
        Some(WalletStatus::Deleted),
        "Soft deleted wallet should have status: 'deleted'"
    );
}

#[tokio::test]
async fn test_delete_wallet_not_found() {
    let (app, _temp_dir) = create_test_app().await;

    let request = Request::builder()
        .uri("/api/wallets/nonexistent_checksum")
        .method("DELETE")
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "Expected 404 NOT_FOUND for nonexistent wallet delete"
    );
}

// =============================================================================
// POST /api/wallets - Address Wallet Tests
// =============================================================================

/// Derive a regtest address of the given script type from the test tpub.
fn derive_regtest_address(script_type: &str, index: u32) -> String {
    use miniscript::{Descriptor, DescriptorPublicKey};

    let tpub = VALID_TESTNET_XPUB;

    let desc_str = match script_type {
        "p2pkh" => format!("pkh({tpub}/0/*)"),
        "p2sh" => format!("sh(wpkh({tpub}/0/*))"),
        "p2wpkh" => format!("wpkh({tpub}/0/*)"),
        "p2tr" => format!("tr({tpub}/0/*)"),
        _ => panic!("unsupported script type: {script_type}"),
    };

    let desc: Descriptor<DescriptorPublicKey> = desc_str.parse().unwrap();
    let derived = desc
        .at_derivation_index(index)
        .expect("derivation should succeed");
    let addr = derived
        .address(bdk_wallet::bitcoin::Network::Regtest)
        .expect("address derivation should succeed");
    addr.to_string()
}

#[tokio::test]
async fn test_create_address_wallet_p2wpkh() {
    let (app, _temp_dir) = create_test_app().await;
    let addr = derive_regtest_address("p2wpkh", 0);

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "SegWit Address",
                "descriptor": addr
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "Expected 201 CREATED for P2WPKH address wallet"
    );

    let body = body_to_json(response.into_body()).await;
    let wallet = &body["wallet"];
    assert_eq!(wallet["wallet_type"], "address");
    assert_eq!(
        wallet["status"], "pending",
        "Address wallet should be pending until first sync"
    );
}

#[tokio::test]
async fn test_create_address_wallet_p2tr() {
    let (app, _temp_dir) = create_test_app().await;
    let addr = derive_regtest_address("p2tr", 0);

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Taproot Address",
                "descriptor": addr
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "Expected 201 CREATED for P2TR address wallet"
    );

    let body = body_to_json(response.into_body()).await;
    let wallet = &body["wallet"];
    assert_eq!(wallet["wallet_type"], "address");
    assert_eq!(
        wallet["status"], "pending",
        "Address wallet should be pending until first sync"
    );
}

#[tokio::test]
async fn test_create_address_wallet_p2pkh() {
    let (app, _temp_dir) = create_test_app().await;
    let addr = derive_regtest_address("p2pkh", 0);

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Legacy Address",
                "descriptor": addr
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "Expected 201 CREATED for P2PKH address wallet"
    );

    let body = body_to_json(response.into_body()).await;
    let wallet = &body["wallet"];
    assert_eq!(wallet["wallet_type"], "address");
    assert_eq!(
        wallet["status"], "pending",
        "Address wallet should be pending until first sync"
    );
}

#[tokio::test]
async fn test_create_address_wallet_p2sh() {
    let (app, _temp_dir) = create_test_app().await;
    let addr = derive_regtest_address("p2sh", 0);

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "P2SH Address",
                "descriptor": addr
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "Expected 201 CREATED for P2SH address wallet"
    );

    let body = body_to_json(response.into_body()).await;
    let wallet = &body["wallet"];
    assert_eq!(wallet["wallet_type"], "address");
    assert_eq!(
        wallet["status"], "pending",
        "Address wallet should be pending until first sync"
    );
}

#[tokio::test]
async fn test_create_address_wallet_duplicate_address() {
    let (app, _temp_dir) = create_test_app().await;
    let addr = derive_regtest_address("p2wpkh", 5);

    // Create first address wallet
    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "First Address Watch",
                "descriptor": addr
            })
            .to_string(),
        ))
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    // Try to create duplicate
    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Duplicate Address Watch",
                "descriptor": addr
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::CONFLICT,
        "Expected 409 CONFLICT for duplicate address"
    );

    let body = body_to_json(response.into_body()).await;
    let error = body["error"].as_str().unwrap();
    assert!(
        error.contains("already being watched"),
        "Error should mention address is already being watched: {error}"
    );
}

#[tokio::test]
async fn test_create_address_wallet_network_mismatch() {
    let (app, _temp_dir) = create_test_app().await;

    // Use a mainnet P2WPKH address on regtest app
    let mainnet_addr = "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4";

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Mainnet Address",
                "descriptor": mainnet_addr
            })
            .to_string(),
        ))
        .unwrap();

    let response = app.oneshot(authorized_request(request)).await.unwrap();

    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "Expected 400 BAD_REQUEST for mainnet address on regtest"
    );

    let body = body_to_json(response.into_body()).await;
    let error = body["error"].as_str().unwrap();
    assert!(
        error.contains("regtest") || error.contains("network"),
        "Error should mention network mismatch: {error}"
    );
}

#[tokio::test]
async fn test_import_bip329_skips_unlabeled_records_without_clearing() {
    let (app, _temp_dir, app_services) = create_test_app_with_services().await;

    let request = Request::builder()
        .uri("/api/wallets")
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": "Labeled Wallet",
                "descriptor": VALID_TESTNET_DESCRIPTOR
            })
            .to_string(),
        ))
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let body = body_to_json(response.into_body()).await;
    let checksum = body["wallet"]["checksum"].as_str().unwrap().to_string();
    let labeled_txid = "ab".repeat(32);
    let other_txid = "cd".repeat(32);

    for txid in [&labeled_txid, &other_txid] {
        app_services
            .metadata_db
            .insert_transaction(&TransactionInsert {
                txid: txid.clone(),
                wallet_checksum: checksum.clone(),
                transaction_type: EventType::Receive,
                amount_sats: 1_000,
                fee_sats: None,
                block_height: Some(100),
                first_seen_at: 1_000,
                confirmed_at: Some(1_000),
                parent_txid: None,
                transaction_status: TransactionStatus::Confirmed,
                replaced_by_txid: None,
                replaced_at: None,
                timelock_spend: None,
            })
            .await
            .unwrap();
    }
    app_services
        .metadata_db
        .update_transaction_label(&checksum, &labeled_txid, Some("keep me"))
        .await
        .unwrap();

    let content = [
        r#"{"type":"addr","ref":"bcrt1qexample"}"#,
        &format!(r#"{{"type":"tx","ref":"{labeled_txid}"}}"#),
        &format!(r#"{{"type":"tx","ref":"{other_txid}","label":"coffee"}}"#),
    ]
    .join("\n");

    let request = Request::builder()
        .uri(format!("/api/wallets/{checksum}/labels"))
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(json!({ "content": content }).to_string()))
        .unwrap();

    let response = app
        .clone()
        .oneshot(authorized_request(request))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_json(response.into_body()).await;
    assert_eq!(body["imported"], 1);
    assert_eq!(body["skipped"], 2);

    let labels = app_services
        .metadata_db
        .get_transaction_labels(&checksum)
        .await
        .unwrap();
    assert_eq!(labels.len(), 2);
    assert!(
        labels
            .iter()
            .any(|label| { label.reference == labeled_txid && label.label == "keep me" })
    );
    assert!(
        labels
            .iter()
            .any(|label| { label.reference == other_txid && label.label == "coffee" })
    );

    let request = Request::builder()
        .uri(format!("/api/wallets/{checksum}/labels"))
        .method("POST")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "content": format!(r#"{{"type":"tx","ref":"{labeled_txid}","label":123}}"#)
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.oneshot(authorized_request(request)).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let labels = app_services
        .metadata_db
        .get_transaction_labels(&checksum)
        .await
        .unwrap();
    assert!(
        labels
            .iter()
            .any(|label| { label.reference == labeled_txid && label.label == "keep me" })
    );
}
