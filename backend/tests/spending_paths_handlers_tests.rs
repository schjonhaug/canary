//! Integration tests for the spending paths and timelock reminder handlers.
//!
//! Run with: cargo test --test `spending_paths_handlers_tests`

mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode, header::AUTHORIZATION},
};
use bdk_wallet::bitcoin::Network;
use bdk_wallet::bitcoin::bip32::{Xpriv, Xpub};
use bdk_wallet::bitcoin::secp256k1::Secp256k1;
use bdk_wallet::miniscript::{Descriptor, DescriptorPublicKey};
use canary::{BlockHeader, api::AppServices, config::OperatingMode, metadata::TimelockPathStatus};
use common::{
    SELF_HOSTED_ADMIN_EMAIL, SELF_HOSTED_USER_ID, TEST_SELF_HOSTED_JWT_SECRET, TestApp,
    body_to_json, create_self_hosted_admin_session, create_session_for_user, test_config,
    test_token,
};
use serde_json::{Value, json};
use std::str::FromStr;
use std::sync::Arc;
use tempfile::{TempDir, tempdir};
use tower::ServiceExt;

async fn create_test_app() -> (axum::Router, TempDir, Arc<AppServices>) {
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

const OTHER_EMAIL: &str = "other@example.com";

fn request_as(user_id: &str, method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    let (email, is_admin) = if user_id == SELF_HOSTED_USER_ID {
        (SELF_HOSTED_ADMIN_EMAIL, true)
    } else {
        (OTHER_EMAIL, false)
    };
    let token = test_token(TEST_SELF_HOSTED_JWT_SECRET, user_id, email, is_admin);
    let builder = Request::builder()
        .uri(uri)
        .method(method)
        .header(AUTHORIZATION, format!("Bearer {token}"));
    match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

async fn call(app: &axum::Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = response.into_body();
    (status, body_to_json(body).await)
}

fn xpub(seed: u8) -> String {
    let master = Xpriv::new_master(Network::Testnet, &[seed; 32]).unwrap();
    Xpub::from_priv(&Secp256k1::new(), &master).to_string()
}

/// A descriptor with its checksum, which the wallet's id is taken from.
fn with_checksum(descriptor: &str) -> String {
    Descriptor::<DescriptorPublicKey>::from_str(descriptor)
        .unwrap()
        .to_string()
}

/// The owner spends any time; a recovery key after 4,320 blocks (30 days).
fn vault_descriptor() -> String {
    with_checksum(&format!(
        "wsh(or_d(pk({}/<0;1>/*),and_v(v:pk({}/<0;1>/*),older(4320))))",
        xpub(1),
        xpub(2)
    ))
}

#[tokio::test]
async fn lists_both_timelocks_of_a_path_that_needs_two() {
    let (app, _temp_dir, services) = create_test_app().await;
    // The owner spends any time; a recovery key once a coin is 144 blocks old
    // and block 900,000 has passed.
    let descriptor = with_checksum(&format!(
        "wsh(or_d(pk({}/<0;1>/*),and_v(v:pk({}/<0;1>/*),and_v(v:older(144),after(900000)))))",
        xpub(1),
        xpub(2)
    ));
    let checksum = services
        .metadata_db
        .insert_wallet("Vault", &descriptor, SELF_HOSTED_USER_ID)
        .await
        .unwrap();
    let uri = format!("/api/wallets/{checksum}/spending-paths");

    let (status, body) = call(&app, request_as(SELF_HOSTED_USER_ID, "GET", &uri, None)).await;
    assert_eq!(status, StatusCode::OK);
    let paths = body["paths"].as_array().unwrap();
    assert_eq!(paths.len(), 2);
    assert_eq!(
        paths[1]["timelocks"],
        json!([
            { "kind": "relative_blocks", "blocks": 144 },
            { "kind": "absolute_height", "height": 900_000 },
        ])
    );
    // The absolute timelock is watched, so the path gets reminders although
    // its relative timelock alone would be too short.
    assert_eq!(paths[1]["reminders"], true);
}

#[tokio::test]
async fn lists_spending_paths_of_a_timelocked_wallet() {
    let (app, _temp_dir, services) = create_test_app().await;
    let checksum = services
        .metadata_db
        .insert_wallet("Vault", &vault_descriptor(), SELF_HOSTED_USER_ID)
        .await
        .unwrap();
    let uri = format!("/api/wallets/{checksum}/spending-paths");

    let (status, body) = call(&app, request_as(SELF_HOSTED_USER_ID, "GET", &uri, None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["coins_counted"], false);
    assert_eq!(
        body["reminders"],
        json!({ "enabled": true, "lead_days": [30, 7] })
    );
    let paths = body["paths"].as_array().unwrap();
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0]["timelocks"], json!([]));
    assert_eq!(paths[0]["reminders"], false);
    assert_eq!(
        paths[1]["timelocks"],
        json!([{ "kind": "relative_blocks", "blocks": 4320 }])
    );
    assert_eq!(paths[1]["reminders"], true);
    assert_eq!(paths[1]["min_signatures"], 1);

    // After a sync counted the coins, the waiting coin's opening is estimated
    // from the latest block.
    let path_id = paths[1]["id"].as_str().unwrap().to_string();
    services
        .metadata_db
        .set_timelock_path_status(
            &checksum,
            &[TimelockPathStatus {
                path_id,
                coins_open: 1,
                coins_waiting: 2,
                coins_unconfirmed: 0,
                next_opening_height: Some(1_144),
                next_opening_unix: None,
            }],
        )
        .await
        .unwrap();
    services
        .metadata_db
        .upsert_current_block_header(&BlockHeader {
            height: 999,
            timestamp: 1_700_000_000,
        })
        .await
        .unwrap();

    let (_, body) = call(&app, request_as(SELF_HOSTED_USER_ID, "GET", &uri, None)).await;
    assert_eq!(body["coins_counted"], true);
    let vault = &body["paths"][1];
    assert_eq!(vault["coins_open"], 1);
    assert_eq!(vault["coins_waiting"], 2);
    assert_eq!(vault["next_opening_height"], 1_144);
    let estimate = vault["next_opening_unix"].as_u64().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // 144 blocks to go after the next one: about one day.
    assert!((now + 143 * 600..=now + 145 * 600).contains(&estimate));
}

#[tokio::test]
async fn wallets_without_timelocks_have_nothing_to_show() {
    let (app, _temp_dir, services) = create_test_app().await;
    let checksum = services
        .metadata_db
        .insert_wallet(
            "Single key",
            &with_checksum(&format!("wpkh({}/<0;1>/*)", xpub(3))),
            SELF_HOSTED_USER_ID,
        )
        .await
        .unwrap();

    let (status, body) = call(
        &app,
        request_as(
            SELF_HOSTED_USER_ID,
            "GET",
            &format!("/api/wallets/{checksum}/spending-paths"),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "none");
    assert_eq!(body["paths"], json!([]));
}

#[tokio::test]
async fn saves_normalized_reminder_settings_and_rejects_invalid_ones() {
    let (app, _temp_dir, services) = create_test_app().await;
    let checksum = services
        .metadata_db
        .insert_wallet("Vault", &vault_descriptor(), SELF_HOSTED_USER_ID)
        .await
        .unwrap();
    let uri = format!("/api/wallets/{checksum}/timelock-reminders");

    let (status, body) = call(
        &app,
        request_as(
            SELF_HOSTED_USER_ID,
            "PUT",
            &uri,
            Some(json!({ "enabled": false, "lead_days": [7, 60, 7] })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "enabled": false, "lead_days": [60, 7] }));
    let saved = services
        .metadata_db
        .get_timelock_reminder_settings(&checksum)
        .await
        .unwrap();
    assert!(!saved.enabled);
    assert_eq!(saved.lead_days, vec![60, 7]);

    for lead_days in [json!([0]), json!([366]), json!([1, 2, 3, 4, 5, 6])] {
        let (status, _) = call(
            &app,
            request_as(
                SELF_HOSTED_USER_ID,
                "PUT",
                &uri,
                Some(json!({ "enabled": true, "lead_days": lead_days })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{lead_days}");
    }
}

#[tokio::test]
async fn other_users_cannot_read_or_change_a_wallet() {
    let (app, _temp_dir, services) = create_test_app().await;
    let checksum = services
        .metadata_db
        .insert_wallet("Vault", &vault_descriptor(), SELF_HOSTED_USER_ID)
        .await
        .unwrap();
    let other = services
        .metadata_db
        .create_user(OTHER_EMAIL, "hash", Some("Other User"), true, None, None)
        .await
        .unwrap();
    create_session_for_user(
        &services,
        TEST_SELF_HOSTED_JWT_SECRET,
        &other,
        OTHER_EMAIL,
        false,
    )
    .await;

    let (read, _) = call(
        &app,
        request_as(
            &other,
            "GET",
            &format!("/api/wallets/{checksum}/spending-paths"),
            None,
        ),
    )
    .await;
    let (write, _) = call(
        &app,
        request_as(
            &other,
            "PUT",
            &format!("/api/wallets/{checksum}/timelock-reminders"),
            Some(json!({ "enabled": false, "lead_days": [] })),
        ),
    )
    .await;
    assert_eq!(read, StatusCode::FORBIDDEN);
    assert_eq!(write, StatusCode::FORBIDDEN);
}
