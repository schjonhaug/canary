//! Reduces a notification to provider-neutral content under a delivery method's
//! privacy level, and formats localized titles, messages and BTC and fiat amounts.

use crate::metadata::{
    BalanceAlertType, EventType, Language, NotificationContentFields, TimelockReminderStage,
    TransactionNotification, TransactionStatus,
};
use crate::notifications::timelock_event_name;
use icu::calendar::{Date, Gregorian};
use icu::datetime::FixedCalendarDateTimeFormatter;
use icu::datetime::fieldsets::YMD;
use icu::decimal::DecimalFormatter;
use icu::decimal::input::Decimal;
use icu::decimal::options::DecimalFormatterOptions;
use icu::locale::{Locale, locale};
use rust_i18n::t;
use writeable::Writeable;

pub struct MessageFormatter;

/// Event name of a spend through a timelocked path when it is first seen.
pub const TIMELOCK_SPENDING_EVENT: &str = "timelock_spending";
/// Event name of a spend through a timelocked path once it has confirmed.
pub const TIMELOCK_SPENT_EVENT: &str = "timelock_spent";

/// Provider-neutral notification data after applying one delivery method's
/// content policy. Providers must format only this representation.
#[derive(Debug, Clone, PartialEq)]
pub struct FilteredNotificationContent {
    pub confirmed: bool,
    pub event: Option<&'static str>,
    pub wallet_name: Option<String>,
    pub transaction_amount_sats: Option<i64>,
    pub transaction_balance_sats: Option<i64>,
    pub balance_alert_condition: Option<BalanceAlertType>,
    pub balance_alert_threshold: Option<FilteredBalanceAlertThreshold>,
    pub balance_alert_balance_sats: Option<i64>,
    /// Present for every timelock reminder, so even a message without the
    /// event type reads as a reminder rather than as wallet activity.
    pub timelock_reminder: Option<FilteredTimelockReminder>,
}

/// The parts of a timelock reminder that a delivery method may disclose.
///
/// The stage and advice follow the event type field. Coins, amount and the
/// opening date and block follow the amount field: the opening block and
/// amounts together can single out the coins on chain.
#[derive(Debug, Clone, PartialEq)]
pub struct FilteredTimelockReminder {
    pub stage: Option<TimelockReminderStage>,
    pub relative: Option<bool>,
    pub coin_count: Option<usize>,
    pub amount_sats: Option<i64>,
    pub opens_at_unix: Option<u64>,
    pub opens_at_height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FilteredBalanceAlertThreshold {
    pub threshold_sats: i64,
    pub threshold_currency: Option<String>,
    pub threshold_fiat_amount: Option<f64>,
}

impl FilteredNotificationContent {
    pub fn from_notification(
        notification: &TransactionNotification,
        wallet_name: &str,
        wallet_balance_sats: Option<i64>,
        fields: NotificationContentFields,
    ) -> Self {
        let confirmed = matches!(notification, TransactionNotification::Confirmed(_));
        let event = fields.event_type.then(|| event_name(notification));
        let selected_wallet_name = fields.wallet_name.then(|| wallet_name.to_string());

        match notification {
            TransactionNotification::Pending(transaction)
            | TransactionNotification::Confirmed(transaction) => Self {
                confirmed,
                event,
                wallet_name: selected_wallet_name,
                transaction_amount_sats: fields
                    .transaction_amount
                    .then_some(transaction.amount_sats),
                transaction_balance_sats: fields
                    .transaction_balance
                    .then_some(wallet_balance_sats)
                    .flatten(),
                balance_alert_condition: None,
                balance_alert_threshold: None,
                balance_alert_balance_sats: None,
                timelock_reminder: None,
            },
            TransactionNotification::BalanceAlert(alert) => Self {
                confirmed,
                event,
                wallet_name: selected_wallet_name,
                transaction_amount_sats: None,
                transaction_balance_sats: None,
                balance_alert_condition: fields.balance_alert_condition.then_some(alert.alert_type),
                balance_alert_threshold: fields.balance_alert_threshold.then(|| {
                    FilteredBalanceAlertThreshold {
                        threshold_sats: alert.threshold_sats,
                        threshold_currency: alert.threshold_currency.clone(),
                        threshold_fiat_amount: alert.threshold_fiat_amount,
                    }
                }),
                balance_alert_balance_sats: fields
                    .balance_alert_balance
                    .then_some(alert.current_balance_sats),
                timelock_reminder: None,
            },
            TransactionNotification::TimelockReminder(reminder) => Self {
                confirmed,
                event,
                wallet_name: selected_wallet_name,
                transaction_amount_sats: None,
                transaction_balance_sats: None,
                balance_alert_condition: None,
                balance_alert_threshold: None,
                balance_alert_balance_sats: None,
                timelock_reminder: Some(FilteredTimelockReminder {
                    stage: fields.event_type.then_some(reminder.stage),
                    relative: fields.event_type.then_some(reminder.relative),
                    coin_count: fields.transaction_amount.then_some(reminder.coin_count),
                    amount_sats: fields.transaction_amount.then_some(reminder.amount_sats),
                    opens_at_unix: fields.transaction_amount.then_some(reminder.opens_at_unix),
                    opens_at_height: fields
                        .transaction_amount
                        .then_some(reminder.opens_at_height)
                        .flatten(),
                }),
            },
        }
    }

    pub fn webhook_event(&self) -> &'static str {
        self.event.unwrap_or(if self.timelock_reminder.is_some() {
            "wallet_reminder"
        } else if self.confirmed {
            "activity_confirmed"
        } else {
            "activity_detected"
        })
    }
}

fn event_name(notification: &TransactionNotification) -> &'static str {
    match notification {
        TransactionNotification::Pending(_) if notification.timelock_spend().is_some() => {
            TIMELOCK_SPENDING_EVENT
        }
        TransactionNotification::Confirmed(_) if notification.timelock_spend().is_some() => {
            TIMELOCK_SPENT_EVENT
        }
        TransactionNotification::Pending(tx)
            if tx.transaction_status == TransactionStatus::Replaced =>
        {
            "rbf"
        }
        TransactionNotification::Pending(tx) if tx.parent_txid.is_some() => "cpfp",
        TransactionNotification::Pending(tx) => match tx.transaction_type {
            EventType::Receive => "receiving",
            EventType::Send => "sending",
        },
        TransactionNotification::Confirmed(tx) => match tx.transaction_type {
            EventType::Receive => "received",
            EventType::Send => "sent",
        },
        TransactionNotification::BalanceAlert(_) => "balance_alert",
        TransactionNotification::TimelockReminder(reminder) => timelock_event_name(reminder),
    }
}

impl MessageFormatter {
    pub fn create_filtered_content(
        notification: &TransactionNotification,
        wallet_name: &str,
        wallet_balance_sats: Option<i64>,
        fields: NotificationContentFields,
    ) -> FilteredNotificationContent {
        FilteredNotificationContent::from_notification(
            notification,
            wallet_name,
            wallet_balance_sats,
            fields,
        )
    }

    pub fn create_localized_filtered_message(
        content: &FilteredNotificationContent,
        language: Language,
    ) -> String {
        let locale = language.as_str();
        let mut lines = vec![Self::generic_line(content, language)];

        if let Some(wallet_name) = &content.wallet_name {
            lines.push(
                t!(
                    "content_fields.wallet",
                    locale = locale,
                    value = wallet_name
                )
                .to_string(),
            );
        }
        if let Some(event) = content.event {
            let value = match content
                .timelock_reminder
                .as_ref()
                .and_then(|reminder| reminder.stage)
            {
                Some(stage) => Self::timelock_stage_text(stage, language),
                None => Self::localized_event_name(event, language),
            };
            lines.push(t!("content_fields.event", locale = locale, value = value).to_string());
        }
        if let Some(amount_sats) = content.transaction_amount_sats {
            lines.push(
                t!(
                    "content_fields.amount",
                    locale = locale,
                    value = format!("{} BTC", Self::format_btc_amount(amount_sats, language))
                )
                .to_string(),
            );
        }
        if let Some(balance_sats) = content.transaction_balance_sats {
            lines.push(
                t!(
                    "content_fields.current_balance",
                    locale = locale,
                    value = format!("{} BTC", Self::format_btc_amount(balance_sats, language))
                )
                .to_string(),
            );
        }
        if let Some(condition) = content.balance_alert_condition {
            let value = match condition {
                BalanceAlertType::Above => {
                    t!("content_fields.conditions.above", locale = locale).to_string()
                }
                BalanceAlertType::Below => {
                    t!("content_fields.conditions.below", locale = locale).to_string()
                }
                BalanceAlertType::Equals => {
                    t!("content_fields.conditions.equals", locale = locale).to_string()
                }
            };
            lines.push(t!("content_fields.condition", locale = locale, value = value).to_string());
        }
        if let Some(threshold) = &content.balance_alert_threshold {
            let value = match (
                &threshold.threshold_currency,
                threshold.threshold_fiat_amount,
            ) {
                (Some(currency), Some(amount)) => {
                    Self::format_fiat_amount(amount, currency, language)
                }
                _ => format!(
                    "{} BTC",
                    Self::format_btc_amount(threshold.threshold_sats, language)
                ),
            };
            lines.push(t!("content_fields.threshold", locale = locale, value = value).to_string());
        }
        if let Some(balance_sats) = content.balance_alert_balance_sats {
            lines.push(
                t!(
                    "content_fields.current_balance",
                    locale = locale,
                    value = format!("{} BTC", Self::format_btc_amount(balance_sats, language))
                )
                .to_string(),
            );
        }
        if let Some(reminder) = &content.timelock_reminder {
            lines.extend(Self::timelock_reminder_lines(reminder, language));
        }
        // Follows the event type field, like the event line it explains.
        if matches!(
            content.event,
            Some(TIMELOCK_SPENDING_EVENT | TIMELOCK_SPENT_EVENT)
        ) {
            lines.push(t!("content_fields.timelock_spend_note", locale = locale).to_string());
        }

        lines.join("\n")
    }

    /// The first line of every message, which never discloses optional fields.
    fn generic_line(content: &FilteredNotificationContent, language: Language) -> String {
        let locale = language.as_str();
        if content.timelock_reminder.is_some() {
            t!("privacy.wallet_reminder", locale = locale).to_string()
        } else if content.confirmed {
            t!("privacy.activity_confirmed", locale = locale).to_string()
        } else {
            t!("privacy.activity_detected", locale = locale).to_string()
        }
    }

    /// The reminder's advice, coins and opening lines that the delivery
    /// method may disclose.
    fn timelock_reminder_lines(
        reminder: &FilteredTimelockReminder,
        language: Language,
    ) -> Vec<String> {
        let locale = language.as_str();
        let mut lines = Vec::new();
        if let (Some(stage), Some(relative)) = (reminder.stage, reminder.relative) {
            let advice = match (stage, relative) {
                (TimelockReminderStage::Before { .. }, true) => t!(
                    "content_fields.timelock_advice.relative_before",
                    locale = locale
                ),
                (TimelockReminderStage::Before { .. }, false) => t!(
                    "content_fields.timelock_advice.absolute_before",
                    locale = locale
                ),
                (TimelockReminderStage::Open, true) => {
                    t!(
                        "content_fields.timelock_advice.relative_open",
                        locale = locale
                    )
                }
                (TimelockReminderStage::Open, false) => {
                    t!(
                        "content_fields.timelock_advice.absolute_open",
                        locale = locale
                    )
                }
            };
            lines.push(advice.to_string());
        }
        if let (Some(count), Some(amount_sats)) = (reminder.coin_count, reminder.amount_sats) {
            lines.push(
                t!(
                    "content_fields.coins_affected",
                    locale = locale,
                    count = count,
                    amount = format!("{} BTC", Self::format_btc_amount(amount_sats, language))
                )
                .to_string(),
            );
        }
        if let Some(date) = reminder
            .opens_at_unix
            .and_then(|unix| Self::format_date(unix, language))
        {
            let line = if let Some(height) = reminder.opens_at_height {
                t!(
                    "content_fields.opens_around",
                    locale = locale,
                    date = date,
                    height = height
                )
            } else {
                t!("content_fields.opens_on", locale = locale, date = date)
            };
            lines.push(line.to_string());
        }
        lines
    }

    /// "Timelock opens in N days" or "Timelock open".
    fn timelock_stage_text(stage: TimelockReminderStage, language: Language) -> String {
        let locale = language.as_str();
        match stage {
            TimelockReminderStage::Before { days_left: 1 } => {
                t!("content_fields.timelock_opens_in_one", locale = locale).to_string()
            }
            TimelockReminderStage::Before { days_left } => t!(
                "content_fields.timelock_opens_in",
                locale = locale,
                days = days_left
            )
            .to_string(),
            TimelockReminderStage::Open => {
                t!("content_fields.timelock_open", locale = locale).to_string()
            }
        }
    }

    pub fn create_localized_filtered_title(
        content: &FilteredNotificationContent,
        language: Language,
    ) -> String {
        let base = content.event.map_or_else(
            || Self::generic_line(content, language),
            |event| Self::localized_event_name(event, language),
        );
        match &content.wallet_name {
            Some(wallet_name) => format!("{base} - {wallet_name}"),
            None => base,
        }
    }

    pub fn localized_event_name(event: &str, language: Language) -> String {
        let locale = language.as_str();
        match event {
            "sending" => t!("titles.send.pending", locale = locale).to_string(),
            "sent" => t!("titles.send.confirmed", locale = locale).to_string(),
            "receiving" => t!("titles.receive.pending", locale = locale).to_string(),
            "received" => t!("titles.receive.confirmed", locale = locale).to_string(),
            "rbf" => t!("titles.rbf", locale = locale).to_string(),
            "cpfp" => t!("titles.send.cpfp", locale = locale).to_string(),
            "timelock_reminder" => t!("titles.timelock_reminder", locale = locale).to_string(),
            "timelock_open" => t!("titles.timelock_open", locale = locale).to_string(),
            TIMELOCK_SPENDING_EVENT => {
                t!("titles.timelock_spend.pending", locale = locale).to_string()
            }
            TIMELOCK_SPENT_EVENT => {
                t!("titles.timelock_spend.confirmed", locale = locale).to_string()
            }
            _ => t!("titles.balance_alert", locale = locale).to_string(),
        }
    }

    /// Convert Language enum to ICU4X Locale
    fn language_to_locale(language: Language) -> Locale {
        match language {
            Language::English => locale!("en-US"),
            Language::Norwegian => locale!("nb"),
            Language::Spanish => locale!("es-419"),
            Language::Portuguese => locale!("pt-BR"),
            Language::German => locale!("de-DE"),
            Language::French => locale!("fr-FR"),
            Language::Japanese => locale!("ja"),
            Language::Danish => locale!("da"),
            Language::Swedish => locale!("sv"),
        }
    }

    /// Formats the UTC calendar date of a UNIX time for the language, for
    /// example "1 Sept 2027". `None` when the time is out of range.
    pub fn format_date(unix_time: u64, language: Language) -> Option<String> {
        let date_time = chrono::DateTime::from_timestamp(i64::try_from(unix_time).ok()?, 0)?;
        let naive = date_time.date_naive();
        let date = Date::try_new_gregorian(
            chrono::Datelike::year(&naive),
            u8::try_from(chrono::Datelike::month(&naive)).ok()?,
            u8::try_from(chrono::Datelike::day(&naive)).ok()?,
        )
        .ok()?;
        let formatter = FixedCalendarDateTimeFormatter::<Gregorian, _>::try_new(
            Self::language_to_locale(language).into(),
            YMD::medium(),
        )
        .ok()?;
        Some(
            formatter
                .format(&date)
                .write_to_string()
                .into_owned()
                .replace(['\u{a0}', '\u{202f}'], " "),
        )
    }

    /// Format Bitcoin amount based on language preference using ICU4X
    /// Note: This stays in Rust as it handles locale-specific number formatting
    pub fn format_btc_amount(amount_sats: i64, language: Language) -> String {
        let locale = Self::language_to_locale(language);
        let formatter =
            DecimalFormatter::try_new(locale.into(), DecimalFormatterOptions::default())
                .expect("locale should be valid");

        // Convert satoshis to BTC using integer math to avoid floating-point precision issues
        // Use multiply_pow10(-8) to shift decimal point: 100000000 sats -> 1.00000000 BTC
        let mut decimal = Decimal::from(amount_sats);
        decimal.multiply_pow10(-8);
        decimal.trim_end(); // Remove trailing zeros (e.g., 0.10000000 -> 0.1)

        // Format and normalize spaces (ICU uses various Unicode spaces, convert to regular space)
        formatter
            .format(&decimal)
            .write_to_string()
            .into_owned()
            .replace(['\u{a0}', '\u{202f}'], " ") // non-breaking space, narrow no-break space
    }

    /// Format fiat amount based on language preference using ICU4X
    /// Note: This stays in Rust as it handles locale-specific number formatting
    pub fn format_fiat_amount(amount: f64, currency: &str, language: Language) -> String {
        let locale = Self::language_to_locale(language);
        let formatter =
            DecimalFormatter::try_new(locale.into(), DecimalFormatterOptions::default())
                .expect("locale should be valid");

        // Format with 2 decimal places for fiat
        let fiat_string = format!("{amount:.2}");
        let decimal: Decimal = fiat_string.parse().expect("formatted string should parse");

        // Format and normalize spaces (ICU uses various Unicode spaces, convert to regular space)
        let formatted_amount = formatter
            .format(&decimal)
            .write_to_string()
            .into_owned()
            .replace(['\u{a0}', '\u{202f}'], " "); // non-breaking space, narrow no-break space

        // Add currency symbol/code
        format!("{formatted_amount} {currency}")
    }
}
