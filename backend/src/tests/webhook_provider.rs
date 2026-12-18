use crate::metadata::{
    BalanceAlertNotification, BalanceAlertType, Contact, ContentPrivacyLevel, EventType, Language,
    NotificationContentFields, NotificationMethod, ProviderType, TimelockReminderNotification,
    TimelockReminderStage, TimelockSpend, TimelockSpendPath, Transaction, TransactionNotification,
    TransactionStatus,
};
use crate::notifications::NotificationProvider;
use crate::wallet::Timelock;
use crate::webhook_provider::{
    WEBHOOK_MAX_CONCURRENT_DELIVERIES, WEBHOOK_SCHEMA_VERSION, WebhookPayload, WebhookProvider,
    redact_webhook_url, validate_webhook_url,
};
use axum::{Json, Router, extract::State, http::StatusCode, response::Redirect, routing::post};
use serde_json::json;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

fn transaction(direction: EventType, confirmed: bool) -> Transaction {
    Transaction {
        txid: "11".repeat(32),
        wallet_checksum: "wallet-checksum".to_string(),
        transaction_type: direction,
        amount_sats: 125_000,
        fee_sats: Some(500),
        block_height: confirmed.then_some(900_000),
        first_seen_at: 1_700_000_000,
        confirmed_at: confirmed.then_some(1_700_000_600),
        parent_txid: None,
        transaction_status: TransactionStatus::from_confirmed(confirmed),
        replaced_by_txid: None,
        replaced_at: None,
        timelock_spend: None,
        notification_status: Vec::new(),
    }
}

fn contact(url: &str, suffix: usize) -> Contact {
    let contact_id = format!("contact-{suffix}");
    Contact {
        id: Some(contact_id.clone()),
        wallet_checksum: "wallet-checksum".to_string(),
        name: format!("Contact {suffix}"),
        notification_methods: vec![NotificationMethod {
            id: Some(format!("method-{suffix}")),
            contact_id,
            provider_type: ProviderType::Webhook,
            notification_target: url.to_string(),
            display_target: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            is_enabled: true,
            content_fields: NotificationContentFields::detailed(true),
        }],
        created_at: "2026-01-01T00:00:00Z".to_string(),
        is_active: true,
        notify_sending: true,
        notify_sent: true,
        notify_receiving: true,
        notify_received: true,
        notify_cpfp: true,
        notify_rbf: true,
        include_wallet_balance_in_tx_notifications: false,
        notify_timelock_reminders: true,
        notify_timelock_spends: true,
    }
}

fn payload_for(notification: &TransactionNotification) -> WebhookPayload {
    payload_for_level(notification, ContentPrivacyLevel::Detailed)
}

fn payload_for_level(
    notification: &TransactionNotification,
    content_privacy_level: ContentPrivacyLevel,
) -> WebhookPayload {
    WebhookPayload::for_notification(
        notification,
        "Cold Storage",
        Language::English,
        Some(250_000),
        NotificationContentFields::from_legacy(content_privacy_level, true),
    )
}

fn test_provider() -> WebhookProvider {
    WebhookProvider::with_client(
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
    )
}

fn balance_alert() -> BalanceAlertNotification {
    BalanceAlertNotification {
        id: "notification-id".to_string(),
        balance_alert_id: "alert-id".to_string(),
        wallet_checksum: "wallet-checksum".to_string(),
        contact_id: Some("contact-1".to_string()),
        threshold_sats: 100_000_000,
        current_balance_sats: 150_000_000,
        alert_type: BalanceAlertType::Above,
        notification_sent_at: 1_700_000_000,
        created_at: "2026-01-01T00:00:00Z".to_string(),
        threshold_currency: Some("USD".to_string()),
        threshold_fiat_amount: Some(50_000.0),
        exchange_rate_snapshot: Some(60_000.0),
    }
}

#[tokio::test]
async fn validates_and_canonicalizes_http_urls_including_private_and_loopback() {
    assert_eq!(
        validate_webhook_url(" https://example.com/hooks/canary?token=secret ")
            .await
            .unwrap(),
        "https://example.com/hooks/canary?token=secret"
    );
    assert_eq!(
        validate_webhook_url("http://127.0.0.1:8080/hook")
            .await
            .unwrap(),
        "http://127.0.0.1:8080/hook"
    );
    assert_eq!(
        validate_webhook_url("http://[::1]:8080/hook")
            .await
            .unwrap(),
        "http://[::1]:8080/hook"
    );
    assert_eq!(
        validate_webhook_url("http://192.168.1.10/hooks/canary")
            .await
            .unwrap(),
        "http://192.168.1.10/hooks/canary"
    );
    assert_eq!(
        validate_webhook_url("http://10.0.0.5:8123/api/webhook/canary")
            .await
            .unwrap(),
        "http://10.0.0.5:8123/api/webhook/canary"
    );
    assert_eq!(
        validate_webhook_url("http://172.16.0.8:8123/api/webhook/canary")
            .await
            .unwrap(),
        "http://172.16.0.8:8123/api/webhook/canary"
    );
    assert_eq!(
        validate_webhook_url("http://[fc00::1]/hooks/canary")
            .await
            .unwrap(),
        "http://[fc00::1]/hooks/canary"
    );

    for invalid in [
        "",
        "/relative",
        "ftp://example.com/hook",
        "https://user:secret@example.com/hook",
        "https://example.com/hook#fragment",
        "http:///missing-host",
        "http://169.254.169.254/hook",
        "http://100.64.0.1/hook",
    ] {
        assert!(
            validate_webhook_url(invalid).await.is_err(),
            "accepted {invalid}"
        );
    }
    assert!(
        validate_webhook_url(&format!("https://example.com/{}", "x".repeat(2_100)))
            .await
            .is_err()
    );
}

#[test]
fn redacts_webhook_secrets_to_the_origin() {
    assert_eq!(
        redact_webhook_url("https://hooks.example.com:8443/canary?token=super-secret"),
        "https://hooks.example.com:8443"
    );
}

#[test]
fn builds_every_transaction_payload_variant() {
    let mut sending = transaction(EventType::Send, false);
    assert_eq!(
        payload_for(&TransactionNotification::Pending(sending.clone())).event,
        "sending"
    );

    let sent = transaction(EventType::Send, true);
    assert_eq!(
        payload_for(&TransactionNotification::Confirmed(sent)).event,
        "sent"
    );

    let receiving = transaction(EventType::Receive, false);
    assert_eq!(
        payload_for(&TransactionNotification::Pending(receiving)).event,
        "receiving"
    );

    let received = transaction(EventType::Receive, true);
    let received_payload = payload_for(&TransactionNotification::Confirmed(received));
    assert_eq!(received_payload.event, "received");
    assert_eq!(received_payload.schema_version, WEBHOOK_SCHEMA_VERSION);
    assert_eq!(
        received_payload.wallet.as_ref().unwrap().name,
        "Cold Storage"
    );
    assert_eq!(
        received_payload.transaction.as_ref().unwrap().amount_sats,
        Some(125_000)
    );
    assert!(chrono::DateTime::parse_from_rfc3339(&received_payload.sent_at).is_ok());

    sending.transaction_status = TransactionStatus::Replaced;
    sending.replaced_by_txid = Some("22".repeat(32));
    assert_eq!(
        payload_for(&TransactionNotification::Pending(sending)).event,
        "rbf"
    );

    let mut cpfp = transaction(EventType::Send, false);
    cpfp.parent_txid = Some("33".repeat(32));
    assert_eq!(
        payload_for(&TransactionNotification::Pending(cpfp)).event,
        "cpfp"
    );
}

#[test]
fn detailed_serialization_contains_only_selected_non_technical_fields() {
    let payload = payload_for(&TransactionNotification::Pending(transaction(
        EventType::Send,
        false,
    )));
    let serialized = serde_json::to_value(&payload).unwrap();

    assert_eq!(
        serialized,
        serde_json::json!({
            "schema_version": WEBHOOK_SCHEMA_VERSION,
            "event": "sending",
            "title": payload.title,
            "message": payload.message,
            "sent_at": payload.sent_at,
            "wallet": {
                "name": "Cold Storage",
            },
            "transaction": {
                "amount_sats": 125_000,
                "current_balance_sats": 250_000,
            },
        })
    );
}

#[test]
fn builds_balance_alert_and_test_payloads() {
    let payload = payload_for(&TransactionNotification::BalanceAlert(balance_alert()));
    assert_eq!(payload.event, "balance_alert");
    assert!(payload.transaction.is_none());
    assert_eq!(
        payload.balance_alert.as_ref().unwrap().current_balance_sats,
        Some(150_000_000)
    );

    let test = WebhookPayload::test(Language::English);
    assert_eq!(test.event, "test");
    assert!(test.wallet.is_none());
    assert!(test.transaction.is_none());
    assert!(test.balance_alert.is_none());
    assert!(test.config.is_none());
    assert_eq!(test.title, "Canary Webhook Test");
}

fn timelock_reminder(stage: TimelockReminderStage) -> TransactionNotification {
    TransactionNotification::TimelockReminder(TimelockReminderNotification {
        id: "reminder-id".to_string(),
        wallet_checksum: "wallet-checksum".to_string(),
        stage,
        relative: true,
        coin_count: 2,
        amount_sats: 75_000,
        opens_at_unix: 1_819_756_800,
        opens_at_height: Some(912_345),
    })
}

#[test]
fn builds_timelock_reminder_payloads_for_each_privacy_level() {
    let detailed = serde_json::to_value(payload_for(&timelock_reminder(
        TimelockReminderStage::Before { days_left: 7 },
    )))
    .unwrap();
    assert_eq!(detailed["event"], "timelock_reminder");
    assert_eq!(
        detailed["timelock_reminder"],
        json!({
            "days_left": 7,
            "relative": true,
            "coin_count": 2,
            "amount_sats": 75_000,
            "opens_at": "2027-09-01T00:00:00+00:00",
            "opens_at_height": 912_345,
        })
    );
    assert!(detailed.get("transaction").is_none());

    let useful = serde_json::to_value(payload_for_level(
        &timelock_reminder(TimelockReminderStage::Open),
        ContentPrivacyLevel::Standard,
    ))
    .unwrap();
    assert_eq!(useful["event"], "timelock_open");
    assert_eq!(useful["timelock_reminder"], json!({ "relative": true }));

    let private = serde_json::to_value(payload_for_level(
        &timelock_reminder(TimelockReminderStage::Open),
        ContentPrivacyLevel::Minimal,
    ))
    .unwrap();
    assert_eq!(private["event"], "wallet_reminder");
    assert!(private.get("timelock_reminder").is_none());
    assert!(private.get("wallet").is_none());
    assert_eq!(private["message"], "Wallet reminder: please check Canary");
}

/// A send that spent through a recovery path: one key, after 26,280 blocks.
fn timelocked_spend(confirmed: bool) -> Transaction {
    let mut transaction = transaction(EventType::Send, confirmed);
    transaction.timelock_spend = Some(TimelockSpend {
        paths: vec![TimelockSpendPath {
            path_id: Some("0123abcd4567ef89".to_string()),
            signers: Some("c0ffee11".to_string()),
            timelocks: vec![Timelock::RelativeBlocks { blocks: 26_280 }],
        }],
    });
    transaction
}

#[test]
fn builds_timelocked_spend_payloads_for_each_privacy_level() {
    let spending = TransactionNotification::Pending(timelocked_spend(false));
    let spent = TransactionNotification::Confirmed(timelocked_spend(true));

    let payload = payload_for(&spending);
    assert_eq!(payload.title, "Spending via Timelocked Path - Cold Storage");
    assert!(
        payload.message.ends_with("recovery or inheritance path."),
        "{}",
        payload.message
    );
    // The event name is what tells the alert apart: the payload has the
    // fields of any other transaction and never names the path or its keys.
    assert_eq!(
        serde_json::to_value(&payload).unwrap(),
        json!({
            "schema_version": WEBHOOK_SCHEMA_VERSION,
            "event": "timelock_spending",
            "title": payload.title,
            "message": payload.message,
            "sent_at": payload.sent_at,
            "wallet": {
                "name": "Cold Storage",
            },
            "transaction": {
                "amount_sats": 125_000,
                "current_balance_sats": 250_000,
            },
        })
    );
    assert_eq!(payload_for(&spent).event, "timelock_spent");

    let useful = payload_for_level(&spent, ContentPrivacyLevel::Standard);
    assert_eq!(useful.event, "timelock_spent");
    assert!(useful.transaction.is_none());

    for (notification, event, message) in [
        (&spending, "activity_detected", "Wallet activity detected"),
        (&spent, "activity_confirmed", "Wallet activity confirmed"),
    ] {
        let private = payload_for_level(notification, ContentPrivacyLevel::Minimal);
        assert_eq!(private.event, event);
        assert_eq!(private.message, message);
        assert_eq!(private.title, message);
        assert!(private.wallet.is_none());
    }
}

#[test]
fn saved_test_payload_includes_config_and_summary() {
    let contact = contact("https://hooks.example.com/canary", 1);
    let config = crate::test_notification::TestNotificationConfig::from_contact(
        &contact,
        NotificationContentFields::standard(),
        2,
    );
    let payload = WebhookPayload::saved_test(Language::English, &config);
    assert_eq!(payload.event, "test");
    assert_eq!(payload.title, "Canary test notification");
    assert!(payload.message.contains("Delivery is working."));
    assert!(payload.message.contains("2 balance alerts"));
    let webhook_config = payload.config.expect("saved tests include config");
    assert_eq!(
        webhook_config.transaction_events,
        vec!["sending", "receiving", "sent", "received", "rbf", "cpfp"]
    );
    assert_eq!(webhook_config.balance_alert_count, 2);
    assert!(webhook_config.content_fields.wallet_name);
    assert!(!webhook_config.content_fields.transaction_amount);
}

#[test]
fn privacy_levels_omit_excluded_webhook_fields_for_every_event() {
    let mut rbf = transaction(EventType::Send, false);
    rbf.transaction_status = TransactionStatus::Replaced;
    rbf.replaced_by_txid = Some("22".repeat(32));
    let mut cpfp = transaction(EventType::Send, false);
    cpfp.parent_txid = Some("33".repeat(32));
    let notifications = vec![
        TransactionNotification::Pending(transaction(EventType::Send, false)),
        TransactionNotification::Confirmed(transaction(EventType::Send, true)),
        TransactionNotification::Pending(transaction(EventType::Receive, false)),
        TransactionNotification::Confirmed(transaction(EventType::Receive, true)),
        TransactionNotification::Pending(rbf),
        TransactionNotification::Pending(cpfp),
        TransactionNotification::Pending(timelocked_spend(false)),
        TransactionNotification::Confirmed(timelocked_spend(true)),
        TransactionNotification::BalanceAlert(balance_alert()),
        timelock_reminder(TimelockReminderStage::Before { days_left: 30 }),
    ];

    for notification in notifications {
        for payload in [
            payload_for_level(&notification, ContentPrivacyLevel::Minimal),
            payload_for_level(&notification, ContentPrivacyLevel::Standard),
            payload_for_level(&notification, ContentPrivacyLevel::Detailed),
        ] {
            let text = serde_json::to_value(payload).unwrap().to_string();
            for excluded in ["0123abcd4567ef89", "c0ffee11", "26280"] {
                assert!(!text.contains(excluded), "Leaked {excluded}: {text}");
            }
        }

        let minimal = serde_json::to_value(payload_for_level(
            &notification,
            ContentPrivacyLevel::Minimal,
        ))
        .unwrap();
        assert!(minimal.get("wallet").is_none());
        assert!(minimal.get("contact").is_none());
        assert!(minimal.get("transaction").is_none());
        assert!(minimal.get("balance_alert").is_none());
        assert!(minimal.get("timelock_reminder").is_none());
        let minimal_text = minimal.to_string();
        for excluded in [
            "Cold Storage",
            "wallet-checksum",
            "Contact 1",
            "125000",
            "250000",
            "75000",
            "912345",
            "days_left",
            &"11".repeat(32),
            &"22".repeat(32),
            &"33".repeat(32),
        ] {
            assert!(
                !minimal_text.contains(excluded),
                "Minimal leaked {excluded}"
            );
        }

        let standard = serde_json::to_value(payload_for_level(
            &notification,
            ContentPrivacyLevel::Standard,
        ))
        .unwrap();
        assert_eq!(standard["wallet"]["name"], "Cold Storage");
        assert!(standard["wallet"].get("checksum").is_none());
        assert!(standard["wallet"].get("balance_sats").is_none());
        assert!(standard.get("contact").is_none());
        assert!(standard.get("transaction").is_none());
        assert!(standard.get("balance_alert").is_none());
        let standard_text = standard.to_string();
        for excluded in [
            "wallet-checksum",
            "Contact 1",
            "125000",
            "250000",
            "75000",
            "912345",
            "opens_at",
        ] {
            assert!(
                !standard_text.contains(excluded),
                "Standard leaked {excluded}"
            );
        }
    }
}

#[test]
fn partial_custom_webhook_serialization_omits_every_unchecked_key() {
    let fields = NotificationContentFields {
        wallet_name: false,
        event_type: false,
        transaction_amount: true,
        transaction_balance: false,
        balance_alert_condition: false,
        balance_alert_threshold: true,
        balance_alert_balance: false,
    };

    let transaction_payload = WebhookPayload::for_notification(
        &TransactionNotification::Pending(transaction(EventType::Send, false)),
        "Cold Storage",
        Language::English,
        Some(250_000),
        fields,
    );
    let transaction_json = serde_json::to_value(transaction_payload).unwrap();
    assert_eq!(transaction_json["event"], "activity_detected");
    assert!(transaction_json.get("wallet").is_none());
    assert_eq!(
        transaction_json["transaction"],
        json!({ "amount_sats": 125_000 })
    );
    assert!(transaction_json.get("balance_alert").is_none());

    let alert_payload = WebhookPayload::for_notification(
        &TransactionNotification::BalanceAlert(balance_alert()),
        "Cold Storage",
        Language::English,
        Some(250_000),
        fields,
    );
    let alert_json = serde_json::to_value(alert_payload).unwrap();
    assert_eq!(
        alert_json["balance_alert"],
        json!({
            "threshold_sats": 100_000_000,
            "threshold_currency": "USD",
            "threshold_fiat_amount": 50_000.0,
        })
    );

    let serialized = alert_json.to_string();
    for forbidden in [
        "Cold Storage",
        "wallet-checksum",
        "Contact 1",
        "notification-id",
        "alert-id",
        "exchange_rate_snapshot",
        "current_balance_sats",
        "contact",
        "txid",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "webhook leaked {forbidden}"
        );
    }
}

async fn capture_payload(
    State(captured): State<Arc<Mutex<Vec<WebhookPayload>>>>,
    Json(payload): Json<WebhookPayload>,
) -> StatusCode {
    captured.lock().unwrap().push(payload);
    StatusCode::NO_CONTENT
}

#[tokio::test]
async fn posts_json_and_accepts_any_2xx_status() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/hook", post(capture_payload))
        .route("/created", post(|| async { StatusCode::CREATED }))
        .route("/accepted", post(|| async { StatusCode::ACCEPTED }))
        .route("/bad-request", post(|| async { StatusCode::BAD_REQUEST }))
        .route(
            "/server-error",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .with_state(captured.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let provider = test_provider();
    let result = provider
        .send_payload(
            &format!("http://{address}/hook"),
            &WebhookPayload::test(Language::English),
        )
        .await;
    assert!(result.success);
    assert_eq!(captured.lock().unwrap().len(), 1);

    for path in ["created", "accepted"] {
        let result = provider
            .send_payload(
                &format!("http://{address}/{path}"),
                &WebhookPayload::test(Language::English),
            )
            .await;
        assert!(result.success, "expected {path} to succeed");
    }
    for (path, expected_error) in [("bad-request", "HTTP 400"), ("server-error", "HTTP 500")] {
        let result = provider
            .send_payload(
                &format!("http://{address}/{path}"),
                &WebhookPayload::test(Language::English),
            )
            .await;
        assert!(!result.success);
        assert_eq!(result.error_message.as_deref(), Some(expected_error));
    }
}

#[tokio::test]
async fn delivers_every_event_variant_to_a_disposable_receiver() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/hook", post(capture_payload))
        .with_state(captured.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("http://{address}/hook");

    let mut rbf = transaction(EventType::Send, false);
    rbf.transaction_status = TransactionStatus::Replaced;
    rbf.replaced_by_txid = Some("22".repeat(32));
    let mut cpfp = transaction(EventType::Send, false);
    cpfp.parent_txid = Some("33".repeat(32));
    let payloads = vec![
        payload_for(&TransactionNotification::Pending(transaction(
            EventType::Send,
            false,
        ))),
        payload_for(&TransactionNotification::Confirmed(transaction(
            EventType::Send,
            true,
        ))),
        payload_for(&TransactionNotification::Pending(transaction(
            EventType::Receive,
            false,
        ))),
        payload_for(&TransactionNotification::Confirmed(transaction(
            EventType::Receive,
            true,
        ))),
        payload_for(&TransactionNotification::Pending(rbf)),
        payload_for(&TransactionNotification::Pending(cpfp)),
        payload_for(&TransactionNotification::BalanceAlert(balance_alert())),
        WebhookPayload::test(Language::English),
    ];

    let provider = test_provider();
    for payload in &payloads {
        assert!(provider.send_payload(&url, payload).await.success);
    }

    let events: Vec<_> = captured
        .lock()
        .unwrap()
        .iter()
        .map(|payload| payload.event.clone())
        .collect();
    assert_eq!(
        events,
        [
            "sending",
            "sent",
            "receiving",
            "received",
            "rbf",
            "cpfp",
            "balance_alert",
            "test",
        ]
    );
}

#[tokio::test]
async fn does_not_follow_redirects() {
    let followed = Arc::new(AtomicUsize::new(0));
    let followed_state = followed.clone();
    let app = Router::new()
        .route("/hook", post(|| async { Redirect::temporary("/accepted") }))
        .route(
            "/accepted",
            post(move || {
                let followed = followed_state.clone();
                async move {
                    followed.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NO_CONTENT
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let result = test_provider()
        .send_payload(
            &format!("http://{address}/hook"),
            &WebhookPayload::test(Language::English),
        )
        .await;
    assert!(!result.success);
    assert_eq!(result.error_message.as_deref(), Some("HTTP 307"));
    assert_eq!(followed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn does_not_retry_failed_deliveries() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_state = attempts.clone();
    let app = Router::new().route(
        "/hook",
        post(move || {
            let attempts = attempts_state.clone();
            async move {
                attempts.fetch_add(1, Ordering::SeqCst);
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let result = test_provider()
        .send_payload(
            &format!("http://{address}/hook"),
            &WebhookPayload::test(Language::English),
        )
        .await;
    assert!(!result.success);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn reports_timeouts_without_exposing_url_secrets() {
    let app = Router::new().route(
        "/hook",
        post(|| async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            StatusCode::NO_CONTENT
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(50))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let result = WebhookProvider::with_client(client)
        .send_payload(
            &format!("http://{address}/hook?token=secret"),
            &WebhookPayload::test(Language::English),
        )
        .await;
    assert!(!result.success);
    let error = result.error_message.unwrap();
    assert!(error.contains("timed out"));
    assert!(!error.contains("token"));
    assert!(!error.contains("secret"));
}

#[derive(Clone)]
struct ConcurrencyState {
    active: Arc<AtomicUsize>,
    maximum: Arc<AtomicUsize>,
}

async fn track_concurrency(State(state): State<ConcurrencyState>) -> StatusCode {
    let active = state.active.fetch_add(1, Ordering::SeqCst) + 1;
    state.maximum.fetch_max(active, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(60)).await;
    state.active.fetch_sub(1, Ordering::SeqCst);
    StatusCode::NO_CONTENT
}

#[tokio::test]
async fn bounds_concurrent_deliveries() {
    let state = ConcurrencyState {
        active: Arc::new(AtomicUsize::new(0)),
        maximum: Arc::new(AtomicUsize::new(0)),
    };
    let app = Router::new()
        .route("/hook", post(track_concurrency))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("http://{address}/hook");
    let contacts: Vec<_> = (0..9).map(|index| contact(&url, index)).collect();

    let results = test_provider()
        .send_notification(
            &TransactionNotification::Pending(transaction(EventType::Receive, false)),
            "Wallet",
            &contacts,
            &Language::English,
            None,
        )
        .await;
    assert_eq!(results.len(), 9);
    assert!(results.iter().all(|(_, result, _)| result.success));
    let maximum = state.maximum.load(Ordering::SeqCst);
    assert!(maximum > 1);
    assert!(maximum <= WEBHOOK_MAX_CONCURRENT_DELIVERIES);
}
