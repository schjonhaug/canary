use crate::metadata::{
    BalanceAlertNotification, BalanceAlertType, Contact, EventType, Language, MetadataDb,
    NotificationMethod, ProviderType, TimelockSpend, TimelockSpendPath, Transaction,
    TransactionNotification, TransactionStatus,
};
use crate::wallet::Timelock;

// Test language constant for all tests
const TEST_LANGUAGE: Language = Language::English;
use crate::email_provider::EmailProvider;
use crate::email_queue::ManualEmailWorker;
use crate::notifications::{
    NotificationProvider, NotificationResult, ProviderInfo, contact_allows_notification,
    notification_log_type, notification_methods_for_provider,
};
use crate::ntfy_provider::{NtfyAuth, NtfyProvider};
use crate::twilio_provider::TwilioProvider;
use async_trait::async_trait;
use axum::{Router, extract::State, http::HeaderMap, routing::post};

use crate::config::{AppConfig, NetworkConfig, OperatingMode, SecretString, TwilioSettings};
use std::sync::{Arc, Mutex};

fn cloud_config(twilio: TwilioSettings) -> AppConfig {
    AppConfig::new_for_test(
        NetworkConfig::Regtest,
        None,
        "127.0.0.1:3000".to_string(),
        "./database".to_string(),
        OperatingMode::Cloud,
        None,
        None,
    )
    .with_twilio(twilio)
}

fn twilio_test_config() -> AppConfig {
    cloud_config(TwilioSettings {
        account_sid: Some("ACtest".to_string()),
        auth_token: Some(SecretString::new("test")),
        sender_id: Some("+15551234567".to_string()),
        verify_service_sid: None,
    })
}

fn create_test_transaction(
    transaction_type: EventType,
    amount_sats: i64,
    confirmed: bool,
) -> Transaction {
    Transaction {
        txid: "550e8400e29b41d4a716446655440001".to_string(),
        wallet_checksum: "test_wallet".to_string(),
        transaction_type,
        amount_sats,
        fee_sats: None,
        block_height: if confirmed { Some(100) } else { None },
        first_seen_at: 1_672_574_400,
        confirmed_at: if confirmed { Some(1_672_574_400) } else { None },
        transaction_status: TransactionStatus::Pending,
        replaced_by_txid: None,
        replaced_at: None,
        timelock_spend: None,
        parent_txid: None,
        notification_status: vec![],
    }
}

fn create_test_contact(name: &str) -> Contact {
    Contact {
        id: Some("550e8400-e29b-41d4-a716-446655440001".to_string()),
        wallet_checksum: "test_wallet".to_string(),
        name: name.to_string(),
        notification_methods: vec![],
        created_at: "2023-01-01 12:00:00".to_string(),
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

fn create_notification_method(provider_type: ProviderType, target: &str) -> NotificationMethod {
    NotificationMethod {
        id: Some("550e8400-e29b-41d4-a716-446655440001".to_string()),
        contact_id: "550e8400-e29b-41d4-a716-446655440001".to_string(),
        provider_type,
        notification_target: target.to_string(),
        display_target: None,
        created_at: "2023-01-01 12:00:00".to_string(),
        is_enabled: true,
        content_fields: crate::metadata::NotificationContentFields::detailed(false),
    }
}

#[test]
fn test_contact_allows_notification_respects_transaction_type_checkboxes() {
    let mut contact = create_test_contact("Test User");

    let sending =
        TransactionNotification::Pending(create_test_transaction(EventType::Send, 100_000, false));
    assert!(contact_allows_notification(&contact, &sending));
    contact.notify_sending = false;
    assert!(!contact_allows_notification(&contact, &sending));

    let sent =
        TransactionNotification::Confirmed(create_test_transaction(EventType::Send, 100_000, true));
    contact = create_test_contact("Test User");
    assert!(contact_allows_notification(&contact, &sent));
    contact.notify_sent = false;
    assert!(!contact_allows_notification(&contact, &sent));

    let receiving = TransactionNotification::Pending(create_test_transaction(
        EventType::Receive,
        100_000,
        false,
    ));
    contact = create_test_contact("Test User");
    assert!(contact_allows_notification(&contact, &receiving));
    contact.notify_receiving = false;
    assert!(!contact_allows_notification(&contact, &receiving));

    let received = TransactionNotification::Confirmed(create_test_transaction(
        EventType::Receive,
        100_000,
        true,
    ));
    contact = create_test_contact("Test User");
    assert!(contact_allows_notification(&contact, &received));
    contact.notify_received = false;
    assert!(!contact_allows_notification(&contact, &received));
}

#[test]
fn test_contact_allows_notification_respects_replacement_and_fee_bump_checkboxes() {
    let mut rbf_event = create_test_transaction(EventType::Send, 100_000, false);
    rbf_event.transaction_status = TransactionStatus::Replaced;
    rbf_event.replaced_by_txid = Some("replacement-txid".to_string());
    let rbf = TransactionNotification::Pending(rbf_event);

    let mut contact = create_test_contact("Test User");
    assert!(contact_allows_notification(&contact, &rbf));
    contact.notify_rbf = false;
    assert!(!contact_allows_notification(&contact, &rbf));

    let mut cpfp_event = create_test_transaction(EventType::Send, 100_000, false);
    cpfp_event.parent_txid = Some("parent-txid".to_string());
    let cpfp = TransactionNotification::Pending(cpfp_event);

    contact = create_test_contact("Test User");
    assert!(contact_allows_notification(&contact, &cpfp));
    contact.notify_cpfp = false;
    assert!(!contact_allows_notification(&contact, &cpfp));
}

#[test]
fn test_contact_allows_notification_treats_replaced_cpfp_as_rbf() {
    let mut transaction = create_test_transaction(EventType::Send, 100_000, false);
    transaction.parent_txid = Some("parent-txid".to_string());
    transaction.transaction_status = TransactionStatus::Replaced;
    let notification = TransactionNotification::Pending(transaction);

    let mut contact = create_test_contact("Test User");
    contact.notify_rbf = true;
    contact.notify_cpfp = false;
    assert!(contact_allows_notification(&contact, &notification));
    assert_eq!(notification_log_type(&notification), "rbf");

    contact.notify_rbf = false;
    contact.notify_cpfp = true;
    assert!(!contact_allows_notification(&contact, &notification));
}

/// A send whose input satisfied a 4,320-block timelock.
fn timelocked_spend(confirmed: bool) -> Transaction {
    let mut transaction = create_test_transaction(EventType::Send, 100_000, confirmed);
    transaction.timelock_spend = Some(TimelockSpend {
        paths: vec![TimelockSpendPath {
            path_id: None,
            signers: None,
            timelocks: vec![Timelock::RelativeBlocks { blocks: 4_320 }],
        }],
    });
    transaction
}

#[test]
fn timelocked_spend_alerts_follow_their_own_checkbox() {
    for alert in [
        TransactionNotification::Pending(timelocked_spend(false)),
        TransactionNotification::Confirmed(timelocked_spend(true)),
    ] {
        let ordinary = alert.without_timelock_spend().expect("an alert");
        assert!(ordinary.timelock_spend().is_none());
        assert!(ordinary.without_timelock_spend().is_none());

        // The alert reaches a contact who turned every transaction notice off.
        let mut contact = create_test_contact("Test User");
        contact.notify_sending = false;
        contact.notify_sent = false;
        assert!(contact_allows_notification(&contact, &alert));
        assert!(!contact_allows_notification(&contact, &ordinary));

        // Without the alert, the same transaction is an ordinary send.
        contact = create_test_contact("Test User");
        contact.notify_timelock_spends = false;
        assert!(!contact_allows_notification(&contact, &alert));
        assert!(contact_allows_notification(&contact, &ordinary));

        contact = create_test_contact("Test User");
        contact.is_active = false;
        assert!(!contact_allows_notification(&contact, &alert));

        assert_eq!(
            notification_log_type(&alert),
            notification_log_type(&ordinary)
        );
    }
}

#[test]
fn a_replaced_timelocked_spend_follows_the_replacement_checkbox() {
    let mut replaced = timelocked_spend(false);
    replaced.transaction_status = TransactionStatus::Replaced;
    replaced.replaced_by_txid = Some("replacement-txid".to_string());
    let notification = TransactionNotification::Pending(replaced);

    assert!(notification.timelock_spend().is_none());
    assert!(notification.without_timelock_spend().is_none());

    let mut contact = create_test_contact("Test User");
    contact.notify_timelock_spends = false;
    assert!(contact_allows_notification(&contact, &notification));

    contact.notify_timelock_spends = true;
    contact.notify_rbf = false;
    assert!(!contact_allows_notification(&contact, &notification));
}

#[test]
fn test_contact_allows_notification_rejects_contact_specific_balance_alert_without_contact_id() {
    let mut contact = create_test_contact("Test User");
    contact.id = None;
    let notification = TransactionNotification::BalanceAlert(BalanceAlertNotification {
        id: "notification-id".to_string(),
        balance_alert_id: "alert-id".to_string(),
        wallet_checksum: "test_wallet".to_string(),
        contact_id: Some("contact-id".to_string()),
        threshold_sats: 100_000_000,
        current_balance_sats: 150_000_000,
        alert_type: BalanceAlertType::Above,
        notification_sent_at: 1_672_574_400,
        created_at: "2023-01-01 12:00:00".to_string(),
        threshold_currency: None,
        threshold_fiat_amount: None,
        exchange_rate_snapshot: None,
    });

    assert!(!contact_allows_notification(&contact, &notification));
}

#[test]
fn test_contact_allows_notification_routes_legacy_wallet_level_balance_alerts_to_active_contacts() {
    let contact = create_test_contact("Test User");
    let notification = TransactionNotification::BalanceAlert(BalanceAlertNotification {
        id: "notification-id".to_string(),
        balance_alert_id: "alert-id".to_string(),
        wallet_checksum: "test_wallet".to_string(),
        contact_id: None,
        threshold_sats: 100_000_000,
        current_balance_sats: 150_000_000,
        alert_type: BalanceAlertType::Above,
        notification_sent_at: 1_672_574_400,
        created_at: "2023-01-01 12:00:00".to_string(),
        threshold_currency: None,
        threshold_fiat_amount: None,
        exchange_rate_snapshot: None,
    });

    assert!(contact_allows_notification(&contact, &notification));
}

#[test]
fn test_contact_allows_notification_rejects_inactive_contacts() {
    let mut contact = create_test_contact("Inactive User");
    contact.is_active = false;

    let transaction = TransactionNotification::Pending(create_test_transaction(
        EventType::Receive,
        100_000,
        false,
    ));
    assert!(!contact_allows_notification(&contact, &transaction));

    let alert = TransactionNotification::BalanceAlert(BalanceAlertNotification {
        id: "notification-id".to_string(),
        balance_alert_id: "alert-id".to_string(),
        wallet_checksum: "test_wallet".to_string(),
        contact_id: contact.id.clone(),
        threshold_sats: 100_000_000,
        current_balance_sats: 150_000_000,
        alert_type: BalanceAlertType::Above,
        notification_sent_at: 1_672_574_400,
        created_at: "2023-01-01 12:00:00".to_string(),
        threshold_currency: None,
        threshold_fiat_amount: None,
        exchange_rate_snapshot: None,
    });
    assert!(!contact_allows_notification(&contact, &alert));
}

#[test]
fn test_create_contact_request_defaults_wallet_balance_notifications_off() {
    let request: crate::models::CreateContactWithMethodsRequest =
        serde_json::from_value(serde_json::json!({
            "name": "Test User",
            "notification_methods": []
        }))
        .unwrap();

    assert!(request.notify_sending);
    assert!(request.notify_sent);
    assert!(request.notify_receiving);
    assert!(request.notify_received);
    assert!(request.notify_cpfp);
    assert!(request.notify_rbf);
    assert!(request.notify_timelock_spends);
    assert!(!request.include_wallet_balance_in_tx_notifications);
}

#[test]
fn test_update_contact_request_preserves_omitted_notification_settings() {
    let request: crate::models::UpdateContactRequest = serde_json::from_value(serde_json::json!({
        "name": "Test User",
        "notification_methods": []
    }))
    .unwrap();

    assert_eq!(request.notify_sending, None);
    assert_eq!(request.notify_sent, None);
    assert_eq!(request.notify_receiving, None);
    assert_eq!(request.notify_received, None);
    assert_eq!(request.notify_cpfp, None);
    assert_eq!(request.notify_rbf, None);
    assert_eq!(request.notify_timelock_spends, None);
    assert_eq!(request.include_wallet_balance_in_tx_notifications, None);
}

#[tokio::test]
async fn test_ntfy_provider_info() {
    let provider = NtfyProvider::new("https://ntfy.sh");
    let info = provider.provider_info();

    assert_eq!(info.name, "ntfy");
    assert_eq!(info.display_name, "ntfy.sh Notifications");
    assert!(info.config_schema.is_object());
}

#[test]
fn test_notification_methods_for_provider_filters_and_preserves_contacts() {
    let mut alice = create_test_contact("Alice");
    alice.notification_methods = vec![
        create_notification_method(ProviderType::Email, "alice@example.com"),
        create_notification_method(ProviderType::Sms, "+4711111111"),
    ];

    let mut bob = create_test_contact("Bob");
    bob.notification_methods = vec![
        create_notification_method(ProviderType::Email, "bob@example.com"),
        create_notification_method(ProviderType::Ntfy, "bob-topic"),
    ];

    let contacts = vec![alice, bob];
    let email_targets: Vec<(String, String)> =
        notification_methods_for_provider(&contacts, &ProviderType::Email)
            .map(|(contact, method)| (contact.name.clone(), method.notification_target.clone()))
            .collect();

    assert_eq!(
        email_targets,
        vec![
            ("Alice".to_string(), "alice@example.com".to_string()),
            ("Bob".to_string(), "bob@example.com".to_string()),
        ]
    );
}

#[test]
fn test_notification_methods_for_provider_excludes_disabled_methods() {
    let mut contact = create_test_contact("Alice");
    let mut enabled_method = create_notification_method(ProviderType::Email, "alice@example.com");
    enabled_method.is_enabled = true;
    let mut disabled_method = create_notification_method(ProviderType::Email, "old@example.com");
    disabled_method.is_enabled = false;
    contact.notification_methods = vec![enabled_method, disabled_method];

    let email_targets: Vec<String> =
        notification_methods_for_provider(&[contact], &ProviderType::Email)
            .map(|(_, method)| method.notification_target.clone())
            .collect();

    assert_eq!(email_targets, vec!["alice@example.com".to_string()]);
}

#[tokio::test]
async fn test_ntfy_provider_custom_server() {
    let provider = NtfyProvider::new("https://ntfy.example.com");
    let info = provider.provider_info();

    assert_eq!(info.name, "ntfy");
    assert_eq!(info.display_name, "ntfy.example.com Notifications");
    assert!(info.config_schema.is_object());
}

#[tokio::test]
async fn test_ntfy_send_notification() {
    let provider = NtfyProvider::new("https://ntfy.sh");
    let event = create_test_transaction(EventType::Receive, 100_000_000, true);
    let notification = TransactionNotification::Confirmed(event);

    let mut contact = create_test_contact("Test User");
    contact.notification_methods =
        vec![create_notification_method(ProviderType::Ntfy, "test-topic")];

    let results = provider
        .send_notification(
            &notification,
            "Test Wallet",
            &[contact],
            &TEST_LANGUAGE,
            None,
        )
        .await;

    assert_eq!(results.len(), 1);
    let (method, _result, message) = &results[0];
    assert_eq!(method.notification_target, "test-topic");
    assert_eq!(
        message,
        "Wallet activity confirmed\nWallet: Test Wallet\nEvent: Bitcoin Received\nAmount: 1 BTC"
    );
    // Note: Actual result.success depends on ntfy.sh availability
}

#[tokio::test]
async fn test_trusted_ntfy_normalizes_server_url_and_preserves_auth() {
    let captured_authorization = Arc::new(Mutex::new(None));
    let app = Router::new()
        .route(
            "/test-topic",
            post(
                |State(captured): State<Arc<Mutex<Option<String>>>>, headers: HeaderMap| async move {
                    *captured.lock().unwrap() = headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok())
                        .map(ToOwned::to_owned);
                },
            ),
        )
        .with_state(captured_authorization.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let provider = NtfyProvider::with_trusted_auth(
        &format!("  http://{address}/  "),
        NtfyAuth::BasicAuth {
            username: "umbrel".to_string(),
            password: "secret".to_string(),
        },
    );
    let notification = TransactionNotification::Confirmed(create_test_transaction(
        EventType::Receive,
        100_000_000,
        true,
    ));
    let mut contact = create_test_contact("Test User");
    contact.notification_methods =
        vec![create_notification_method(ProviderType::Ntfy, "test-topic")];

    let results = provider
        .send_notification(
            &notification,
            "Test Wallet",
            &[contact],
            &TEST_LANGUAGE,
            None,
        )
        .await;

    assert!(results[0].1.success);
    assert_eq!(
        captured_authorization.lock().unwrap().as_deref(),
        Some("Basic dW1icmVsOnNlY3JldA==")
    );
}

/// The `Priority`, `Tags` and `Title` headers ntfy is sent for an event.
async fn ntfy_headers(
    notification: &TransactionNotification,
    content_fields: crate::metadata::NotificationContentFields,
) -> [String; 3] {
    let captured = Arc::new(Mutex::new(None));
    let app =
        Router::new()
            .route(
                "/test-topic",
                post(
                    |State(captured): State<Arc<Mutex<Option<[String; 3]>>>>,
                     headers: HeaderMap| async move {
                        *captured.lock().unwrap() =
                            Some(["priority", "tags", "title"].map(|name| {
                                headers
                                    .get(name)
                                    .and_then(|value| value.to_str().ok())
                                    .unwrap_or_default()
                                    .to_string()
                            }));
                    },
                ),
            )
            .with_state(captured.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let provider = NtfyProvider::with_trusted_auth(&format!("http://{address}"), NtfyAuth::None);
    let mut method = create_notification_method(ProviderType::Ntfy, "test-topic");
    method.content_fields = content_fields;
    let mut contact = create_test_contact("Test User");
    contact.notification_methods = vec![method];

    let results = provider
        .send_notification(notification, "Savings", &[contact], &TEST_LANGUAGE, None)
        .await;
    assert!(results[0].1.success);
    captured.lock().unwrap().take().expect("a request to ntfy")
}

#[tokio::test]
async fn ntfy_ranks_a_timelocked_spend_above_an_ordinary_send() {
    use crate::metadata::NotificationContentFields;

    let spending = TransactionNotification::Pending(timelocked_spend(false));
    let spent = TransactionNotification::Confirmed(timelocked_spend(true));
    let ordinary = spending.without_timelock_spend().unwrap();

    assert_eq!(
        ntfy_headers(&spending, NotificationContentFields::standard()).await,
        [
            "urgent",
            "warning",
            "Spending via Timelocked Path - Savings"
        ]
    );
    assert_eq!(
        ntfy_headers(&spent, NotificationContentFields::standard()).await,
        ["urgent", "warning", "Spent via Timelocked Path - Savings"]
    );
    assert_eq!(
        ntfy_headers(&ordinary, NotificationContentFields::standard()).await,
        ["high", "arrow_right", "Sending Bitcoin - Savings"]
    );
    // A method that hides the event type gives nothing away.
    assert_eq!(
        ntfy_headers(&spending, NotificationContentFields::minimal()).await,
        ["default", "bell", "Wallet activity detected"]
    );
}

#[tokio::test]
async fn test_ntfy_filters_only_ntfy_methods() {
    let provider = NtfyProvider::new("https://ntfy.sh");
    let event = create_test_transaction(EventType::Send, 50_000_000, false);
    let notification = TransactionNotification::Pending(event);

    let mut first_contact = create_test_contact("Test User");
    first_contact.notification_methods = vec![
        create_notification_method(ProviderType::Ntfy, "my-topic"),
        create_notification_method(ProviderType::Sms, "+4712345678"),
    ];

    let mut second_contact = create_test_contact("Second User");
    second_contact.notification_methods = vec![
        create_notification_method(ProviderType::Email, "second@example.com"),
        create_notification_method(ProviderType::Ntfy, "second-topic"),
    ];

    let norwegian = Language::Norwegian;
    let results = provider
        .send_notification(
            &notification,
            "Test Wallet",
            &[first_contact, second_contact],
            &norwegian,
            None,
        )
        .await;

    // Should only process ntfy methods across both contacts
    assert_eq!(results.len(), 2);
    let (method, _, message) = &results[0];
    assert_eq!(method.provider_type, ProviderType::Ntfy);
    assert_eq!(method.notification_target, "my-topic");
    assert!(message.contains("0,5 BTC")); // Norwegian formatting
    assert_eq!(results[1].0.notification_target, "second-topic");
}

#[test]
fn test_twilio_provider_creation() {
    let provider = TwilioProvider::from_config(&twilio_test_config());
    assert!(provider.is_some());

    let provider = provider.unwrap();
    let info = provider.provider_info();
    assert_eq!(info.name, "twilio");
    assert_eq!(info.display_name, "SMS");
}

#[test]
fn test_twilio_provider_missing_env() {
    let provider = TwilioProvider::from_config(&cloud_config(TwilioSettings::default()));
    assert!(provider.is_none());

    // An incomplete set of credentials does not enable SMS either.
    let provider = TwilioProvider::from_config(&cloud_config(TwilioSettings {
        sender_id: None,
        ..twilio_test_config().twilio().clone()
    }));
    assert!(provider.is_none());

    // Restore drills never send SMS, even with complete credentials.
    let provider = TwilioProvider::from_config(&twilio_test_config().with_restore_drill(true));
    assert!(provider.is_none());
}

#[tokio::test]
async fn test_twilio_send_notification() {
    let provider = TwilioProvider::from_config(&twilio_test_config()).unwrap();
    let event = create_test_transaction(EventType::Receive, 100_000_000, true);
    let notification = TransactionNotification::Confirmed(event);

    let mut contact = create_test_contact("Test User");
    contact.notification_methods = vec![create_notification_method(
        ProviderType::Sms,
        "+15551234567",
    )];

    let results = provider
        .send_notification(
            &notification,
            "Test Wallet",
            &[contact],
            &TEST_LANGUAGE,
            None,
        )
        .await;

    assert_eq!(results.len(), 1);
    let (method, _result, message) = &results[0];
    assert_eq!(method.notification_target, "+15551234567");
    assert_eq!(
        message,
        "Wallet activity confirmed\nWallet: Test Wallet\nEvent: Bitcoin Received\nAmount: 1 BTC"
    );
}

#[tokio::test]
async fn test_twilio_filters_only_sms_methods() {
    let provider = TwilioProvider::from_config(&twilio_test_config()).unwrap();
    let event = create_test_transaction(EventType::Send, 50_000_000, false);
    let notification = TransactionNotification::Pending(event);

    let mut first_contact = create_test_contact("Test User");
    first_contact.notification_methods = vec![
        create_notification_method(ProviderType::Ntfy, "my-topic"),
        create_notification_method(ProviderType::Sms, "+4712345678"),
    ];

    let mut second_contact = create_test_contact("Second User");
    second_contact.notification_methods = vec![
        create_notification_method(ProviderType::Sms, "+4798765432"),
        create_notification_method(ProviderType::Email, "second@example.com"),
    ];

    let norwegian = Language::Norwegian;
    let results = provider
        .send_notification(
            &notification,
            "Test Wallet",
            &[first_contact, second_contact],
            &norwegian,
            None,
        )
        .await;

    // Should only process SMS methods across both contacts
    assert_eq!(results.len(), 2);
    let (method, _, message) = &results[0];
    assert_eq!(method.provider_type, ProviderType::Sms);
    assert_eq!(method.notification_target, "+4712345678");
    assert!(message.contains("0,5 BTC")); // Norwegian formatting
    assert_eq!(results[1].0.notification_target, "+4798765432");
}

#[tokio::test]
async fn test_email_provider_unconfigured_filters_only_email_methods() {
    let directory = tempfile::tempdir().unwrap();
    let config = AppConfig::new_for_test(
        NetworkConfig::Regtest,
        None,
        "127.0.0.1:3000".to_string(),
        directory.path().to_string_lossy().to_string(),
        OperatingMode::SelfHosted,
        None,
        None,
    );
    let metadata_db = MetadataDb::new(
        directory.path().join("metadata.sqlite").to_str().unwrap(),
        &config,
    )
    .await
    .unwrap();
    let (queue, _worker) = ManualEmailWorker::new();
    let provider = EmailProvider::new(false, queue, metadata_db);
    let event = create_test_transaction(EventType::Receive, 100_000_000, true);
    let notification = TransactionNotification::Confirmed(event);

    let mut first_contact = create_test_contact("Email User");
    first_contact.notification_methods = vec![
        create_notification_method(ProviderType::Email, "email@example.com"),
        create_notification_method(ProviderType::Sms, "+4712345678"),
    ];

    let mut second_contact = create_test_contact("Second Email User");
    second_contact.notification_methods = vec![
        create_notification_method(ProviderType::Ntfy, "second-topic"),
        create_notification_method(ProviderType::Email, "second@example.com"),
    ];

    let results = provider
        .send_notification(
            &notification,
            "Test Wallet",
            &[first_contact, second_contact],
            &TEST_LANGUAGE,
            None,
        )
        .await;

    assert_eq!(results.len(), 2);
    assert_eq!(results[0].0.provider_type, ProviderType::Email);
    assert_eq!(results[0].0.notification_target, "email@example.com");
    assert_eq!(
        results[0].1.error_message,
        Some("Resend not configured".to_string())
    );
    assert_eq!(results[1].0.notification_target, "second@example.com");
    assert_eq!(
        results[1].1.error_message,
        Some("Resend not configured".to_string())
    );
}

// Mock provider for testing the notification manager
struct MockProvider {
    name: String,
    should_succeed: bool,
}

#[async_trait]
impl NotificationProvider for MockProvider {
    async fn send_notification(
        &self,
        _notification: &TransactionNotification,
        _wallet_name: &str,
        contacts: &[Contact],
        _user_language: &Language,
        _wallet_balance_sats: Option<i64>,
    ) -> Vec<(NotificationMethod, NotificationResult, String)> {
        contacts
            .iter()
            .flat_map(|contact| &contact.notification_methods)
            .map(|method| {
                (
                    method.clone(),
                    NotificationResult {
                        success: self.should_succeed,
                        provider_id: Some("mock-123".to_string()),
                        error_message: if self.should_succeed {
                            None
                        } else {
                            Some("Mock error".to_string())
                        },
                    },
                    "Mock message".to_string(),
                )
            })
            .collect()
    }

    fn provider_info(&self) -> ProviderInfo {
        ProviderInfo {
            name: self.name.clone(),
            display_name: format!("{} Provider", self.name),
            config_schema: serde_json::json!({}),
        }
    }

    fn name(&self) -> &'static str {
        Box::leak(self.name.clone().into_boxed_str())
    }
}

#[tokio::test]
async fn test_notification_manager() {
    use crate::notifications::NotificationManager;

    let mut manager = NotificationManager::new();

    // Register mock providers
    let success_provider = Arc::new(MockProvider {
        name: "success".to_string(),
        should_succeed: true,
    });
    let failure_provider = Arc::new(MockProvider {
        name: "failure".to_string(),
        should_succeed: false,
    });

    manager.register_provider(success_provider);
    manager.register_provider(failure_provider);

    // List providers
    let providers = manager.list_providers();
    assert_eq!(providers.len(), 2);

    // Send notifications
    let event = create_test_transaction(EventType::Receive, 100_000_000, true);
    let notification = TransactionNotification::Confirmed(event);
    let mut contact = create_test_contact("Test User");
    contact.notification_methods =
        vec![create_notification_method(ProviderType::Ntfy, "test-topic")];

    let results = manager
        .send_notifications(
            "success",
            &notification,
            "Test Wallet",
            &[contact.clone()],
            &TEST_LANGUAGE,
            None,
        )
        .await
        .unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].1.success);

    let results = manager
        .send_notifications(
            "failure",
            &notification,
            "Test Wallet",
            &[contact],
            &TEST_LANGUAGE,
            None,
        )
        .await
        .unwrap();
    assert_eq!(results.len(), 1);
    assert!(!results[0].1.success);
    assert_eq!(results[0].1.error_message, Some("Mock error".to_string()));
}

#[tokio::test]
async fn test_notification_manager_unknown_provider() {
    use crate::notifications::NotificationManager;

    let manager = NotificationManager::new();
    let event = create_test_transaction(EventType::Receive, 100_000_000, true);
    let notification = TransactionNotification::Confirmed(event);
    let contact = create_test_contact("Test User");

    let result = manager
        .send_notifications(
            "unknown",
            &notification,
            "Test Wallet",
            &[contact],
            &TEST_LANGUAGE,
            None,
        )
        .await;
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("not found"));
}
