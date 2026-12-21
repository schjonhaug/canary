use crate::message_formatter::MessageFormatter;
use crate::metadata::{
    BalanceAlertNotification, BalanceAlertType, EventType, Language, NotificationContentFields,
    TimelockReminderNotification, TimelockReminderStage, TimelockSpend, TimelockSpendPath,
    Transaction, TransactionNotification, TransactionStatus,
};
use crate::wallet::Timelock;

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
        first_seen_at: 1_672_574_400, // 2023-01-01 12:00:00 UTC
        confirmed_at: if confirmed { Some(1_672_574_400) } else { None },
        transaction_status: TransactionStatus::Pending,
        replaced_by_txid: None,
        replaced_at: None,
        timelock_spend: None,
        parent_txid: None,
        notification_status: vec![],
    }
}

#[test]
fn test_format_btc_amount_small_norwegian() {
    // Test small amounts (less than 1 BTC) in Norwegian
    let amount_1000_sats = 1000; // 0.00001 BTC
    let formatted = MessageFormatter::format_btc_amount(amount_1000_sats, Language::Norwegian);
    assert_eq!(formatted, "0,00001");

    let amount_100000_sats = 100_000; // 0.001 BTC
    let formatted = MessageFormatter::format_btc_amount(amount_100000_sats, Language::Norwegian);
    assert_eq!(formatted, "0,001");
}

#[test]
fn test_format_btc_amount_small_english() {
    // Test small amounts (less than 1 BTC) in English
    let amount_1000_sats = 1000; // 0.00001 BTC
    let formatted = MessageFormatter::format_btc_amount(amount_1000_sats, Language::English);
    assert_eq!(formatted, "0.00001");

    let amount_100000_sats = 100_000; // 0.001 BTC
    let formatted = MessageFormatter::format_btc_amount(amount_100000_sats, Language::English);
    assert_eq!(formatted, "0.001");
}

#[test]
fn test_format_btc_amount_large_norwegian() {
    // Test large amounts (1 BTC or more) in Norwegian
    let amount_1_btc = 100_000_000; // 1 BTC
    let formatted = MessageFormatter::format_btc_amount(amount_1_btc, Language::Norwegian);
    assert_eq!(formatted, "1");

    let amount_1000_btc = 100_000_000_000; // 1000 BTC
    let formatted = MessageFormatter::format_btc_amount(amount_1000_btc, Language::Norwegian);
    assert_eq!(formatted, "1 000");

    let amount_1234567_btc = 123_456_700_000_000; // 1,234,567 BTC
    let formatted = MessageFormatter::format_btc_amount(amount_1234567_btc, Language::Norwegian);
    assert_eq!(formatted, "1 234 567");
}

#[test]
fn test_format_btc_amount_large_english() {
    // Test large amounts (1 BTC or more) in English
    let amount_1_btc = 100_000_000; // 1 BTC
    let formatted = MessageFormatter::format_btc_amount(amount_1_btc, Language::English);
    assert_eq!(formatted, "1");

    let amount_1000_btc = 100_000_000_000; // 1000 BTC
    let formatted = MessageFormatter::format_btc_amount(amount_1000_btc, Language::English);
    assert_eq!(formatted, "1,000");

    let amount_1234567_btc = 123_456_700_000_000; // 1,234,567 BTC
    let formatted = MessageFormatter::format_btc_amount(amount_1234567_btc, Language::English);
    assert_eq!(formatted, "1,234,567");
}

#[test]
fn test_format_btc_amount_zero() {
    let amount_0_sats = 0;
    let formatted_no = MessageFormatter::format_btc_amount(amount_0_sats, Language::Norwegian);
    assert_eq!(formatted_no, "0");

    let formatted_en = MessageFormatter::format_btc_amount(amount_0_sats, Language::English);
    assert_eq!(formatted_en, "0");
}

#[test]
fn test_format_btc_amount_one_satoshi() {
    // Minimum Bitcoin unit - all 8 decimal places should be preserved
    let amount = 1; // 1 sat = 0.00000001 BTC
    let formatted = MessageFormatter::format_btc_amount(amount, Language::English);
    assert_eq!(formatted, "0.00000001");

    let formatted_no = MessageFormatter::format_btc_amount(amount, Language::Norwegian);
    assert_eq!(formatted_no, "0,00000001");
}

#[test]
fn test_format_btc_amount_all_decimals_significant() {
    // All 8 decimal places matter - none should be trimmed
    let amount = 12_345_678; // 0.12345678 BTC
    let formatted = MessageFormatter::format_btc_amount(amount, Language::English);
    assert_eq!(formatted, "0.12345678");
}

#[test]
fn test_format_btc_amount_trailing_zeros_trimmed() {
    // Common round number - trailing zeros should be trimmed
    let amount = 10_000_000; // 0.1 BTC exactly (0.10000000 -> 0.1)
    let formatted = MessageFormatter::format_btc_amount(amount, Language::English);
    assert_eq!(formatted, "0.1");

    let formatted_no = MessageFormatter::format_btc_amount(amount, Language::Norwegian);
    assert_eq!(formatted_no, "0,1");
}

#[test]
fn test_format_btc_amount_mixed_trailing_zeros() {
    // Some trailing zeros, but not all - only trailing zeros removed
    let amount = 10_500_000; // 0.10500000 BTC -> 0.105
    let formatted = MessageFormatter::format_btc_amount(amount, Language::English);
    assert_eq!(formatted, "0.105");

    // Test with more complex case
    let amount2 = 123_456_000; // 1.23456000 BTC -> 1.23456
    let formatted2 = MessageFormatter::format_btc_amount(amount2, Language::English);
    assert_eq!(formatted2, "1.23456");
}

#[test]
fn test_format_btc_amount_max_supply() {
    // Maximum Bitcoin supply - 21 million BTC
    let amount = 2_100_000_000_000_000; // 21 million BTC
    let formatted = MessageFormatter::format_btc_amount(amount, Language::English);
    assert_eq!(formatted, "21,000,000");

    let formatted_no = MessageFormatter::format_btc_amount(amount, Language::Norwegian);
    assert_eq!(formatted_no, "21 000 000");
}

fn privacy_test_notifications() -> Vec<TransactionNotification> {
    let mut sending = create_test_transaction(EventType::Send, 123_456_789, false);
    sending.txid = "feedface".repeat(8);
    let mut receiving = create_test_transaction(EventType::Receive, 123_456_789, false);
    receiving.txid = "feedface".repeat(8);
    let mut sent = sending.clone();
    sent.transaction_status = TransactionStatus::Confirmed;
    let mut received = receiving.clone();
    received.transaction_status = TransactionStatus::Confirmed;
    let mut rbf = sending.clone();
    rbf.transaction_status = TransactionStatus::Replaced;
    rbf.replaced_by_txid = Some("deadbeef".repeat(8));
    let mut cpfp = sending.clone();
    cpfp.parent_txid = Some("cafebabe".repeat(8));

    vec![
        TransactionNotification::Pending(sending),
        TransactionNotification::Confirmed(sent),
        TransactionNotification::Pending(receiving),
        TransactionNotification::Confirmed(received),
        TransactionNotification::Pending(rbf),
        TransactionNotification::Pending(cpfp),
        TransactionNotification::Pending(timelock_spend_transaction(false)),
        TransactionNotification::Confirmed(timelock_spend_transaction(true)),
        TransactionNotification::BalanceAlert(BalanceAlertNotification {
            id: "balance-notification-secret".to_string(),
            balance_alert_id: "balance-alert-secret".to_string(),
            wallet_checksum: "wallet-checksum-secret".to_string(),
            contact_id: Some("contact-secret".to_string()),
            threshold_sats: 500_000_000,
            current_balance_sats: 987_654_321,
            alert_type: BalanceAlertType::Above,
            notification_sent_at: 1_700_000_000,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            threshold_currency: Some("USD".to_string()),
            threshold_fiat_amount: Some(50_000.0),
            exchange_rate_snapshot: Some(60_000.0),
        }),
        TransactionNotification::TimelockReminder(timelock_reminder(
            TimelockReminderStage::Before { days_left: 30 },
            true,
            Some(912_345),
        )),
    ]
}

/// A send that spent through a recovery path: one key, after 26,280 blocks.
fn timelock_spend_transaction(confirmed: bool) -> Transaction {
    let mut transaction = create_test_transaction(EventType::Send, 123_456_789, confirmed);
    transaction.txid = "feedface".repeat(8);
    if confirmed {
        transaction.transaction_status = TransactionStatus::Confirmed;
    }
    transaction.timelock_spend = Some(TimelockSpend {
        paths: vec![TimelockSpendPath {
            path_id: Some("0123abcd4567ef89".to_string()),
            signers: Some("c0ffee11".to_string()),
            timelocks: vec![Timelock::RelativeBlocks { blocks: 26_280 }],
        }],
    });
    transaction
}

fn timelock_spend_text(
    notification: &TransactionNotification,
    fields: NotificationContentFields,
) -> (String, String) {
    let content =
        MessageFormatter::create_filtered_content(notification, "Savings", Some(1), fields);
    (
        MessageFormatter::create_localized_filtered_title(&content, Language::English),
        MessageFormatter::create_localized_filtered_message(&content, Language::English),
    )
}

#[test]
fn timelocked_spends_get_their_own_title_and_note() {
    let spending = TransactionNotification::Pending(timelock_spend_transaction(false));
    let spent = TransactionNotification::Confirmed(timelock_spend_transaction(true));

    let (title, message) = timelock_spend_text(&spending, NotificationContentFields::minimal());
    assert_eq!(title, "Wallet activity detected");
    assert_eq!(message, "Wallet activity detected");

    let (title, message) = timelock_spend_text(&spending, NotificationContentFields::standard());
    assert_eq!(title, "Spending via Timelocked Path - Savings");
    assert_eq!(
        message,
        "Wallet activity detected\n\
         Wallet: Savings\n\
         Event: Spending via Timelocked Path\n\
         This transaction spends through a path that only opens after a timelock, \
         such as a recovery or inheritance path."
    );

    let (title, message) = timelock_spend_text(&spent, NotificationContentFields::detailed(true));
    assert_eq!(title, "Spent via Timelocked Path - Savings");
    assert_eq!(
        message,
        "Wallet activity confirmed\n\
         Wallet: Savings\n\
         Event: Spent via Timelocked Path\n\
         Amount: 1.23456789 BTC\n\
         Current balance: 0.00000001 BTC\n\
         This transaction spends through a path that only opens after a timelock, \
         such as a recovery or inheritance path."
    );
}

#[test]
fn timelocked_spend_messages_never_name_the_path_or_its_keys() {
    for notification in [
        TransactionNotification::Pending(timelock_spend_transaction(false)),
        TransactionNotification::Confirmed(timelock_spend_transaction(true)),
    ] {
        let (title, message) =
            timelock_spend_text(&notification, NotificationContentFields::detailed(true));
        for excluded in ["0123abcd4567ef89", "c0ffee11", "26280", "26,280"] {
            assert!(!message.contains(excluded), "{message}");
            assert!(!title.contains(excluded), "{title}");
        }
    }
}

#[test]
fn a_replaced_timelocked_spend_stays_a_replacement_notice() {
    let mut replaced = timelock_spend_transaction(false);
    replaced.transaction_status = TransactionStatus::Replaced;
    replaced.replaced_by_txid = Some("deadbeef".repeat(8));

    let (title, message) = timelock_spend_text(
        &TransactionNotification::Pending(replaced),
        NotificationContentFields::standard(),
    );
    assert_eq!(title, "RBF Replacement - Savings");
    assert!(!message.contains("timelock"), "{message}");
}

#[test]
fn a_timelocked_spend_takes_precedence_over_a_fee_bump_notice() {
    let mut child = timelock_spend_transaction(false);
    child.parent_txid = Some("cafebabe".repeat(8));

    let (title, _) = timelock_spend_text(
        &TransactionNotification::Pending(child),
        NotificationContentFields::standard(),
    );
    assert_eq!(title, "Spending via Timelocked Path - Savings");
}

#[test]
fn timelocked_spend_texts_exist_in_every_language() {
    let mut english = Vec::new();
    for language in [
        Language::English,
        Language::Norwegian,
        Language::Spanish,
        Language::Portuguese,
        Language::German,
        Language::French,
        Language::Japanese,
        Language::Danish,
        Language::Swedish,
    ] {
        for notification in [
            TransactionNotification::Pending(timelock_spend_transaction(false)),
            TransactionNotification::Confirmed(timelock_spend_transaction(true)),
        ] {
            let content = MessageFormatter::create_filtered_content(
                &notification,
                "Savings",
                None,
                NotificationContentFields::standard(),
            );
            let title = MessageFormatter::create_localized_filtered_title(&content, language);
            let message = MessageFormatter::create_localized_filtered_message(&content, language);
            for text in [&title, &message] {
                assert!(
                    !text.contains("content_fields.")
                        && !text.contains("titles.")
                        && !text.contains("privacy.")
                        && !text.contains("%{"),
                    "{language:?} is missing a timelocked spend text: {text}"
                );
            }
            // generic line, wallet, event, note
            assert_eq!(message.lines().count(), 4, "{language:?}: {message}");
            if language == Language::English {
                english.push((title, message));
            } else {
                assert!(
                    !english.contains(&(title.clone(), message.clone())),
                    "{language:?} still has the English text: {message}"
                );
            }
        }
    }
}

/// 1 September 2027, 00:00 UTC.
const SEPTEMBER_1_2027: u64 = 1_819_756_800;

fn timelock_reminder(
    stage: TimelockReminderStage,
    relative: bool,
    opens_at_height: Option<u32>,
) -> TimelockReminderNotification {
    TimelockReminderNotification {
        id: "reminder-secret".to_string(),
        wallet_checksum: "wallet-checksum-secret".to_string(),
        stage,
        relative,
        coin_count: 3,
        amount_sats: 987_654_321,
        opens_at_unix: SEPTEMBER_1_2027,
        opens_at_height,
    }
}

fn reminder_text(
    reminder: TimelockReminderNotification,
    fields: NotificationContentFields,
) -> (String, String) {
    let content = MessageFormatter::create_filtered_content(
        &TransactionNotification::TimelockReminder(reminder),
        "Savings",
        Some(1),
        fields,
    );
    (
        MessageFormatter::create_localized_filtered_title(&content, Language::English),
        MessageFormatter::create_localized_filtered_message(&content, Language::English),
    )
}

#[test]
fn timelock_reminders_disclose_only_what_each_preset_allows() {
    let reminder = timelock_reminder(
        TimelockReminderStage::Before { days_left: 30 },
        true,
        Some(912_345),
    );

    let (title, message) = reminder_text(reminder.clone(), NotificationContentFields::minimal());
    assert_eq!(title, "Wallet reminder: please check Canary");
    assert_eq!(message, "Wallet reminder: please check Canary");

    let (title, message) = reminder_text(reminder.clone(), NotificationContentFields::standard());
    assert_eq!(title, "Timelock Reminder - Savings");
    assert_eq!(
        message,
        "Wallet reminder: please check Canary\n\
         Wallet: Savings\n\
         Event: Timelock opens in 30 days\n\
         Move the coins to a new address in this wallet before then to restart the countdown."
    );

    let (_, message) = reminder_text(reminder, NotificationContentFields::detailed(true));
    assert!(
        message.ends_with(
            "restart the countdown.\n\
             Coins affected: 3 (9.87654321 BTC)\n\
             Opens around: Sep 1, 2027 (block 912345)"
        ),
        "{message}"
    );
}

#[test]
fn timelock_openings_and_fixed_dates_get_their_own_advice() {
    let (title, message) = reminder_text(
        timelock_reminder(TimelockReminderStage::Open, true, Some(912_345)),
        NotificationContentFields::standard(),
    );
    assert_eq!(title, "Timelock Open - Savings");
    assert!(message.contains("Event: Timelock open\n"), "{message}");
    assert!(message.ends_with("Move them to restart the countdown."));

    let (_, message) = reminder_text(
        timelock_reminder(TimelockReminderStage::Before { days_left: 1 }, false, None),
        NotificationContentFields::detailed(false),
    );
    assert!(
        message.contains("Event: Timelock opens in 1 day\n"),
        "{message}"
    );
    assert!(message.contains("This date is fixed."), "{message}");
    assert!(message.ends_with("Opens on: Sep 1, 2027"), "{message}");
}

#[test]
fn timelock_reminder_texts_exist_in_every_language() {
    for language in [
        Language::English,
        Language::Norwegian,
        Language::Spanish,
        Language::Portuguese,
        Language::German,
        Language::French,
        Language::Japanese,
        Language::Danish,
        Language::Swedish,
    ] {
        for (stage, relative, height) in [
            (
                TimelockReminderStage::Before { days_left: 7 },
                true,
                Some(912_345),
            ),
            (TimelockReminderStage::Before { days_left: 1 }, false, None),
            (TimelockReminderStage::Open, true, Some(912_345)),
            (TimelockReminderStage::Open, false, None),
        ] {
            let content = MessageFormatter::create_filtered_content(
                &TransactionNotification::TimelockReminder(timelock_reminder(
                    stage, relative, height,
                )),
                "Savings",
                None,
                NotificationContentFields::detailed(true),
            );
            let message = MessageFormatter::create_localized_filtered_message(&content, language);
            let title = MessageFormatter::create_localized_filtered_title(&content, language);
            for text in [&message, &title] {
                assert!(
                    !text.contains("content_fields.")
                        && !text.contains("titles.")
                        && !text.contains("privacy.")
                        && !text.contains("%{"),
                    "{language:?} is missing a timelock text: {text}"
                );
            }
            assert!(message.contains("2027"), "{language:?}: {message}");
        }
    }
}

#[test]
fn explicit_content_fields_never_render_unchecked_data_for_any_event_or_locale() {
    let languages = [
        Language::English,
        Language::Norwegian,
        Language::Spanish,
        Language::Portuguese,
        Language::German,
        Language::French,
        Language::Japanese,
        Language::Danish,
        Language::Swedish,
    ];

    for language in languages {
        for notification in privacy_test_notifications() {
            let generic = MessageFormatter::create_filtered_content(
                &notification,
                "Cold Storage Secret",
                Some(987_654_321),
                NotificationContentFields::minimal(),
            );
            let generic_message =
                MessageFormatter::create_localized_filtered_message(&generic, language);
            let generic_title =
                MessageFormatter::create_localized_filtered_title(&generic, language);
            assert_eq!(generic_message, generic_title);
            assert!(generic.wallet_name.is_none());
            assert!(generic.event.is_none());
            assert!(generic.transaction_amount_sats.is_none());
            assert!(generic.transaction_balance_sats.is_none());
            assert!(generic.balance_alert_condition.is_none());
            assert!(generic.balance_alert_threshold.is_none());
            assert!(generic.balance_alert_balance_sats.is_none());

            let event_only = NotificationContentFields {
                event_type: true,
                ..NotificationContentFields::minimal()
            };
            let filtered = MessageFormatter::create_filtered_content(
                &notification,
                "Cold Storage Secret",
                Some(987_654_321),
                event_only,
            );
            let message = MessageFormatter::create_localized_filtered_message(&filtered, language);
            let title = MessageFormatter::create_localized_filtered_title(&filtered, language);
            for excluded in [
                "Cold Storage Secret",
                "987654321",
                "feedface",
                "deadbeef",
                "wallet-checksum-secret",
                "contact-secret",
                "balance-alert-secret",
                "reminder-secret",
                "912345",
                "2027",
                "0123abcd4567ef89",
                "c0ffee11",
            ] {
                assert!(
                    !message.contains(excluded),
                    "message leaked {excluded}: {message}"
                );
                assert!(
                    !title.contains(excluded),
                    "title leaked {excluded}: {title}"
                );
            }
        }
    }
}

#[test]
fn filtered_rbf_content_never_contains_replacement_identifiers() {
    let notification = privacy_test_notifications()
        .into_iter()
        .find(|notification| {
            matches!(notification, TransactionNotification::Pending(tx) if tx.transaction_status == TransactionStatus::Replaced)
        })
        .expect("RBF notification");
    let content = MessageFormatter::create_filtered_content(
        &notification,
        "Cold Storage",
        Some(987_654_321),
        NotificationContentFields::detailed(true),
    );
    let message = MessageFormatter::create_localized_filtered_message(&content, Language::English);
    assert!(!message.contains("feedface"));
    assert!(!message.contains("deadbeef"));
}
