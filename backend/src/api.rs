//! Shared application state and the HTTP router.
//!
//! Defines [`AppState`] and the `FromRef` slices handlers extract, the route
//! table mounted under `/api`, CORS, and the browser-origin check on unsafe requests.

use crate::auth::AuthService;
use crate::config::{AppConfig, BillingProvider};
use crate::electrum::ElectrumClientManager;
use crate::email_service::EmailService;
use crate::handlers::{
    create_checkout_session, create_customer_portal, create_stripe_checkout_session,
    create_stripe_customer_portal, create_support_access, create_wallet_balance_alert,
    create_wallet_contact, create_wallet_non_blocking, delete_balance_alert, delete_wallet,
    delete_wallet_contact, demo_login, donate_one_time, donate_recurring, export_bip329_labels,
    forgot_password, get_billing_pricing, get_billing_status, get_checkout_session_details,
    get_config, get_current_block_header, get_database_health, get_exchange_rates,
    get_nostr_settings, get_providers, get_support_access, get_telegram_settings,
    get_transaction_notifications, get_user_preferences, get_wallet, get_wallet_balance_alerts,
    get_wallet_contacts, get_wallet_detail, get_wallet_notifications, get_wallet_spending_paths,
    get_wallets_list, handle_btcpay_webhook, handle_stripe_webhook, import_bip329_labels, login,
    logout, me, register, reset_password, revoke_support_access, run_integrity_check,
    send_contact_verification, send_test_nostr_notification, send_test_ntfy_notification,
    send_test_telegram_notification, send_test_webhook_notification, submit_contact_form,
    update_nostr_settings, update_telegram_settings, update_timelock_reminders,
    update_transaction_label, update_user, update_user_preferences, update_wallet,
    update_wallet_contact, validate_wallet_balance_alert, verify_contact, verify_email,
};
use crate::metadata::{MetadataDb, SubscriptionStatus, WalletStatus, WalletsListResponse};
use crate::models::ErrorResponse;
use crate::notifications::NotificationManager;
use crate::rate_limit::InMemoryRateLimiter;
use crate::stripe_billing::StripeBilling;
use crate::utils::current_unix_timestamp;
use crate::wallet::WalletCreationService;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::{
    Json, Router,
    extract::{FromRef, Request, State},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use std::sync::{Arc, Mutex as StdMutex};
use tower_http::cors::{AllowOrigin, CorsLayer};

// New architecture: Separate web serving from wallet sync operations
pub struct AppServices {
    pub metadata_db: MetadataDb, // Fast access for web endpoints (no mutex needed)
    pub wallet_creation_service: WalletCreationService, // Non-blocking wallet creation
}

impl AppServices {
    /// Non-blocking version that only uses metadata database
    pub async fn get_wallets_list_for_user(
        &self,
        user_id: &str,
    ) -> Result<WalletsListResponse, anyhow::Error> {
        // Get current timestamp
        let timestamp = current_unix_timestamp()
            .map_err(|error| anyhow::anyhow!("system clock is before UNIX_EPOCH: {error}"))?;

        // Operational administrator privileges do not grant customer wallet access.
        let wallets = self.metadata_db.get_wallets_for_user(Some(user_id)).await?;

        Ok(WalletsListResponse { timestamp, wallets })
    }

    /// Apply subscription tier limits by setting `is_active` status on wallets and contacts
    /// Non-blocking version that only uses metadata database (no wallet mutex)
    pub async fn apply_subscription_limits(
        &self,
        user_id: &str,
        tier: &str,
        subscription_status: SubscriptionStatus,
        is_admin: bool,
        trial_ends_at: Option<String>,
        subscription_ends_at: Option<String>,
    ) -> Result<(), anyhow::Error> {
        // Check if subscription has expired or failed payment
        let is_subscription_active = crate::subscription::is_subscription_active(
            subscription_status,
            trial_ends_at.as_deref(),
            subscription_ends_at.as_deref(),
        );

        if is_admin {
            tracing::info!("Applying unlimited subscription limits for an admin account");
        } else if !is_subscription_active {
            tracing::info!("Deactivating wallets for an inactive subscription");
        } else {
            tracing::info!("Applying subscription tier limits");
        }

        // Get all wallets for this user ordered by creation time (oldest first)
        let wallets = self
            .metadata_db
            .get_wallets_for_user_oldest_first(user_id)
            .await?;

        // Determine wallet limit based on subscription status, tier, and admin status
        let wallet_limit = if is_admin {
            usize::MAX // Unlimited for admin
        } else if !is_subscription_active {
            0 // No active wallets for inactive subscriptions (expired, past_due, or canceled with no remaining access)
        } else {
            crate::subscription::SubscriptionTier::from(tier).max_wallets()
        };

        // Update wallet active status. Failed wallets are recoverable records, not active
        // subscriptions slots, so keep them inactive and skip them when counting.
        let mut active_wallet_count = 0;
        let mut non_failed_wallet_count = 0;
        for wallet in &wallets {
            let (should_be_active, _wallet_position) =
                crate::subscription::wallet_active_limit_decision(
                    wallet.status,
                    wallet_limit,
                    &mut active_wallet_count,
                    &mut non_failed_wallet_count,
                );

            if let Err(_error) = self
                .metadata_db
                .update_wallet_active_status(&wallet.checksum, should_be_active)
                .await
            {
                tracing::error!("Failed to update wallet active status");
            } else if !should_be_active {
                if wallet.status == WalletStatus::Failed {
                    tracing::info!("Deactivated a failed wallet");
                } else {
                    tracing::info!("Deactivated a wallet that exceeds the subscription limit");
                }
            }
        }

        // Handle contacts for each wallet
        for wallet in &wallets {
            let contacts = self
                .metadata_db
                .get_contacts_oldest_first_for_limits(&wallet.checksum)
                .await?;

            // Determine contact limit based on subscription status, tier, and admin status
            let contact_limit = if is_admin {
                usize::MAX // Unlimited for admin
            } else if !is_subscription_active {
                0 // No active contacts for inactive subscriptions (expired, past_due, or canceled with no remaining access)
            } else {
                crate::subscription::SubscriptionTier::from(tier).max_contacts_per_wallet()
            };

            for (index, contact) in contacts.iter().enumerate() {
                let within_count_limit = index < contact_limit;
                let should_be_active = within_count_limit;

                if let Some(contact_id) = &contact.id {
                    tracing::debug!(
                        index,
                        within_count_limit,
                        should_be_active,
                        "Evaluating contact subscription limit"
                    );

                    if let Err(_error) = self
                        .metadata_db
                        .update_contact_active_status(contact_id, should_be_active)
                        .await
                    {
                        tracing::error!("Failed to update contact active status");
                    } else if !should_be_active {
                        tracing::info!("Deactivated a contact that exceeds the subscription limit");
                    }
                }
            }
        }

        Ok(())
    }
}

pub type AppServicesState = Arc<AppServices>; // New non-blocking architecture
/// The provider registry is built once at startup and only read afterwards,
/// so it is shared without a lock.
pub type NotificationManagerState = Arc<NotificationManager>;
pub type StripeBillingState = Option<Arc<StripeBilling>>;
pub type ConfigState = Arc<AppConfig>;
pub type ElectrumClientManagerState = Option<Arc<ElectrumClientManager>>;
pub type BtcPayClientState = Option<Arc<crate::btcpay_client::BtcPayClient>>;
/// Resend email delivery; `None` when it is not configured.
pub type EmailServiceState = Option<Arc<EmailService>>;
/// JWT issuing and verification codes; `None` when `JWT_SECRET` is missing.
pub type AuthServiceState = Option<Arc<AuthService>>;

/// Long-lived services that handlers share instead of building per request.
#[derive(Clone)]
pub struct SharedServices {
    pub email_service: EmailServiceState,
    pub auth_service: AuthServiceState,
}

impl SharedServices {
    /// Builds every service that `config` enables.
    pub fn from_config(config: &AppConfig) -> Self {
        let email_service = match EmailService::from_config(config) {
            Ok(service) => Some(Arc::new(service)),
            Err(e) => {
                tracing::debug!("Email service not configured: {e}");
                None
            }
        };
        let auth_service = config.get_jwt_secret().ok().map(|jwt_secret| {
            Arc::new(AuthService::new(
                jwt_secret.to_string(),
                email_service.clone(),
            ))
        });

        Self {
            email_service,
            auth_service,
        }
    }
}

/// Unified application state for all handlers.
/// Contains all state components and implements `FromRef` for each,
/// allowing custom extractors (like `AuthenticatedUser`) to access specific state.
#[derive(Clone)]
pub struct AppState {
    pub app_services: AppServicesState,
    pub notification_manager: NotificationManagerState,
    pub stripe_billing: StripeBillingState,
    pub config: ConfigState,
    pub electrum_manager: ElectrumClientManagerState,
    pub btcpay_client: BtcPayClientState,
    pub services: SharedServices,
    pub(crate) admin_rate_limit_fallback: Arc<StdMutex<InMemoryRateLimiter>>,
}

// FromRef implementations allow extractors to access individual state components
impl FromRef<AppState> for AppServicesState {
    fn from_ref(state: &AppState) -> Self {
        state.app_services.clone()
    }
}

impl FromRef<AppState> for NotificationManagerState {
    fn from_ref(state: &AppState) -> Self {
        state.notification_manager.clone()
    }
}

impl FromRef<AppState> for StripeBillingState {
    fn from_ref(state: &AppState) -> Self {
        state.stripe_billing.clone()
    }
}

// ConfigState = Arc<AppConfig>, so this also enables AuthenticatedUser extractor
impl FromRef<AppState> for ConfigState {
    fn from_ref(state: &AppState) -> Self {
        state.config.clone()
    }
}

impl FromRef<AppState> for ElectrumClientManagerState {
    fn from_ref(state: &AppState) -> Self {
        state.electrum_manager.clone()
    }
}

impl FromRef<AppState> for BtcPayClientState {
    fn from_ref(state: &AppState) -> Self {
        state.btcpay_client.clone()
    }
}

impl FromRef<AppState> for SharedServices {
    fn from_ref(state: &AppState) -> Self {
        state.services.clone()
    }
}

impl FromRef<AppState> for EmailServiceState {
    fn from_ref(state: &AppState) -> Self {
        state.services.email_service.clone()
    }
}

impl FromRef<AppState> for AuthServiceState {
    fn from_ref(state: &AppState) -> Self {
        state.services.auth_service.clone()
    }
}

/// Build CORS layer restricted to the configured frontend origins.
fn build_cors_layer(config: &AppConfig) -> CorsLayer {
    let cors = CorsLayer::new()
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            HeaderName::from_static("content-type"),
            HeaderName::from_static("authorization"),
            HeaderName::from_static("accept"),
        ])
        .allow_credentials(true);

    let origins = configured_frontend_origins(config)
        .into_iter()
        .filter_map(|origin| match origin.parse::<HeaderValue>() {
            Ok(origin) => Some(origin),
            Err(e) => {
                tracing::error!("Invalid frontend origin for CORS: {}. Error: {}", origin, e);
                None
            }
        })
        .collect::<Vec<_>>();

    if origins.is_empty() {
        tracing::warn!(
            "FRONTEND_URL and FRONTEND_URLS are invalid or not configured - rejecting cross-origin browser requests"
        );
        cors.allow_origin("https://invalid.localhost".parse::<HeaderValue>().unwrap())
    } else {
        cors.allow_origin(AllowOrigin::list(origins))
    }
}

fn configured_frontend_origins(config: &AppConfig) -> Vec<String> {
    config.frontend_origins()
}

const PUBLIC_ORIGIN_HEADER: &str = "x-canary-public-origin";

enum BrowserOrigin {
    Missing,
    Valid(String),
    Invalid,
}

fn single_header_value<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, ()> {
    let mut values = headers.get_all(name).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(());
    }
    value.to_str().map(Some).map_err(|_| ())
}

fn normalized_http_origin(value: &str, allow_path: bool) -> Option<String> {
    let url = url::Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || (!allow_path && (url.path() != "/" || url.query().is_some() || url.fragment().is_some()))
    {
        return None;
    }

    Some(url.origin().ascii_serialization())
}

fn browser_request_origin(headers: &HeaderMap) -> BrowserOrigin {
    match single_header_value(headers, header::ORIGIN.as_str()) {
        Ok(Some(origin)) => normalized_http_origin(origin, false)
            .map_or(BrowserOrigin::Invalid, BrowserOrigin::Valid),
        Err(()) => BrowserOrigin::Invalid,
        Ok(None) => match single_header_value(headers, header::REFERER.as_str()) {
            Ok(Some(referer)) => normalized_http_origin(referer, true)
                .map_or(BrowserOrigin::Invalid, BrowserOrigin::Valid),
            Err(()) => BrowserOrigin::Invalid,
            Ok(None) => BrowserOrigin::Missing,
        },
    }
}

async fn validate_browser_origin(
    State(config): State<Arc<AppConfig>>,
    request: Request,
    next: Next,
) -> Response {
    if matches!(
        request.method(),
        &Method::GET | &Method::HEAD | &Method::OPTIONS
    ) {
        return next.run(request).await;
    }

    let request_origin = browser_request_origin(request.headers());
    let sec_fetch_site = single_header_value(request.headers(), "sec-fetch-site");
    let public_origin = match single_header_value(request.headers(), PUBLIC_ORIGIN_HEADER) {
        Ok(Some(origin)) => normalized_http_origin(origin, false),
        Ok(None) | Err(()) => None,
    };

    if let BrowserOrigin::Valid(request_origin) = &request_origin {
        let allowed_origins = configured_frontend_origins(&config);

        if allowed_origins
            .iter()
            .any(|origin| origin == request_origin)
        {
            return next.run(request).await;
        }
    }

    // Fetch Metadata headers are set by browsers and cannot be modified by page
    // JavaScript. In self-hosted deployments the browser talks to this proxy at
    // the same origin even when the node has changed its hostname, scheme, or
    // externally assigned port since FRONTEND_URL was configured.
    if config.is_self_hosted_mode() && sec_fetch_site == Ok(Some("same-origin")) {
        return next.run(request).await;
    }

    // Ordinary HTTP LAN origins are not potentially trustworthy, so browsers
    // omit Fetch Metadata. The same-origin Next.js proxy supplies the origin it
    // faced publicly; accept only an exact normalized match in self-hosted mode.
    if config.is_self_hosted_mode()
        && sec_fetch_site == Ok(None)
        && matches!(
            (&request_origin, &public_origin),
            (BrowserOrigin::Valid(request_origin), Some(public_origin))
                if request_origin == public_origin
        )
    {
        return next.run(request).await;
    }

    let error = if !matches!(request_origin, BrowserOrigin::Missing) {
        ErrorResponse::coded(
            "invalid_request_origin",
            "Open Canary from your node dashboard and try again",
        )
    } else if crate::handlers::auth::extract_token_from_cookies(request.headers()).is_some() {
        // Browsers send Origin or Referer with unsafe requests. API clients using bearer tokens
        // and provider webhooks do not carry the session cookie and remain unaffected.
        ErrorResponse::coded(
            "missing_request_origin",
            "Open Canary from your node dashboard and try again",
        )
    } else {
        return next.run(request).await;
    };

    tracing::warn!(
        method = %request.method(),
        path = request.uri().path(),
        operating_mode = %config.operating_mode,
        request_origin = match &request_origin {
            BrowserOrigin::Valid(origin) => origin.as_str(),
            BrowserOrigin::Invalid => "invalid",
            BrowserOrigin::Missing => "missing",
        },
        public_origin = public_origin.as_deref().unwrap_or("missing-or-invalid"),
        sec_fetch_site = sec_fetch_site.ok().flatten().unwrap_or("missing-or-invalid"),
        "Rejected unsafe request with untrusted browser origin"
    );

    (StatusCode::FORBIDDEN, Json(error)).into_response()
}

/// Builds the API router, creating the [`SharedServices`] from `config`.
pub fn create_router_with_services(
    app_services: &AppServicesState,
    notification_manager: &NotificationManagerState,
    stripe_billing: &StripeBillingState,
    config: AppConfig,
    electrum_manager: ElectrumClientManagerState,
) -> Router {
    let shared_services = SharedServices::from_config(&config);
    create_router(
        app_services,
        notification_manager,
        stripe_billing,
        config,
        electrum_manager,
        shared_services,
    )
}

/// Builds the API router around services the caller already created, so
/// background tasks and handlers can share one instance.
pub fn create_router(
    app_services: &AppServicesState,
    notification_manager: &NotificationManagerState,
    stripe_billing: &StripeBillingState,
    config: AppConfig,
    electrum_manager: ElectrumClientManagerState,
    shared_services: SharedServices,
) -> Router {
    // Build CORS layer before moving config into Arc
    let cors_layer = build_cors_layer(&config);
    let btcpay_client = build_btcpay_client(&config);
    let config_state = Arc::new(config);

    // Create unified AppState for handlers that use the AuthenticatedUser extractor
    let app_state = AppState {
        app_services: app_services.clone(),
        notification_manager: notification_manager.clone(),
        stripe_billing: stripe_billing.clone(),
        config: config_state.clone(),
        electrum_manager,
        btcpay_client: btcpay_client.map(Arc::new),
        services: shared_services,
        admin_rate_limit_fallback: Arc::new(StdMutex::new(InMemoryRateLimiter::default())),
    };

    let app_state_routes = Router::new()
        .merge(auth_routes())
        .merge(account_routes())
        .merge(public_routes())
        .merge(wallet_routes())
        .merge(balance_alert_routes())
        .merge(contact_routes())
        .merge(billing_routes())
        .merge(notification_provider_routes())
        .merge(admin_routes())
        .with_state(app_state.clone());

    let api_routes = app_state_routes
        .merge(stripe_routes(&app_state))
        .merge(btcpay_webhook_routes(&app_state))
        .merge(donation_routes(&app_state));

    Router::new()
        .nest("/api", api_routes)
        .layer(middleware::from_fn_with_state(
            config_state,
            validate_browser_origin,
        ))
        .layer(cors_layer)
}

/// Builds the `BTCPay` client once at startup, if `BTCPay` is configured.
fn build_btcpay_client(config: &AppConfig) -> Option<crate::btcpay_client::BtcPayClient> {
    if !config.is_btcpay_enabled() {
        return None;
    }
    // `is_btcpay_enabled` already checked that all three are set.
    let (Some(url), Some(api_key), Some(store_id)) = (
        config.btcpay_url(),
        config.btcpay_api_key(),
        config.btcpay_store_id(),
    ) else {
        return None;
    };
    Some(crate::btcpay_client::BtcPayClient::new(
        url,
        api_key.to_string(),
        store_id.to_string(),
        config
            .btcpay_offering_id()
            .map(std::string::ToString::to_string),
        config
            .btcpay_plan_id()
            .map(std::string::ToString::to_string),
        config.btcpay_cloud_plan_config(),
    ))
}

/// Registration, login and session routes. Most are public; `/auth/me` and
/// `/auth/user` require a session.
fn auth_routes() -> Router<AppState> {
    Router::new()
        .route("/auth/register", post(register))
        .route("/auth/verify-email/{token}", get(verify_email))
        .route("/auth/forgot-password", post(forgot_password))
        .route("/auth/reset-password/{token}", post(reset_password))
        .route("/auth/login", post(login))
        .route("/auth/demo-login", post(demo_login))
        .route("/auth/logout", post(logout))
        .route("/auth/me", get(me))
        .route("/auth/user", put(update_user))
}

/// The public contact form and the signed-in user's preferences.
fn account_routes() -> Router<AppState> {
    Router::new()
        .route("/contact", post(submit_contact_form))
        .route(
            "/user/preferences",
            get(get_user_preferences).put(update_user_preferences),
        )
}

/// Unauthenticated configuration and blockchain data.
fn public_routes() -> Router<AppState> {
    Router::new()
        .route("/config", get(get_config))
        .route("/block-headers/current", get(get_current_block_header))
        .route("/exchange-rates", get(get_exchange_rates))
}

/// Wallet CRUD, wallet detail, notification history and labels.
fn wallet_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/wallets",
            get(get_wallets_list).post(create_wallet_non_blocking),
        )
        .route(
            "/wallets/{checksum}",
            get(get_wallet).put(update_wallet).delete(delete_wallet),
        )
        .route("/wallets/{checksum}/detail", get(get_wallet_detail))
        .route(
            "/wallets/{checksum}/spending-paths",
            get(get_wallet_spending_paths),
        )
        .route(
            "/wallets/{checksum}/timelock-reminders",
            put(update_timelock_reminders),
        )
        .route(
            "/wallets/{checksum}/notifications",
            get(get_wallet_notifications),
        )
        .route(
            "/wallets/{checksum}/transactions/{txid}/notifications",
            get(get_transaction_notifications),
        )
        .route(
            "/wallets/{checksum}/transactions/{txid}/label",
            put(update_transaction_label),
        )
        .route(
            "/wallets/{checksum}/labels",
            get(export_bip329_labels).post(import_bip329_labels),
        )
}

/// Balance alerts on a wallet.
fn balance_alert_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/wallets/{checksum}/balance-alerts",
            get(get_wallet_balance_alerts).post(create_wallet_balance_alert),
        )
        .route(
            "/wallets/{checksum}/balance-alerts/validate",
            post(validate_wallet_balance_alert),
        )
        .route(
            "/balance-alerts/{alert_id}",
            axum::routing::delete(delete_balance_alert),
        )
}

/// Wallet contacts and their verification.
fn contact_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/wallets/{checksum}/contacts",
            get(get_wallet_contacts).post(create_wallet_contact),
        )
        .route(
            "/wallets/{wallet_checksum}/contacts/{contact_id}",
            put(update_wallet_contact).delete(delete_wallet_contact),
        )
        .route(
            "/wallets/{checksum}/contacts/send-verification",
            post(send_contact_verification),
        )
        .route("/wallets/{checksum}/contacts/verify", post(verify_contact))
}

/// Billing status, checkout and portal routes for the active billing provider.
fn billing_routes() -> Router<AppState> {
    Router::new()
        .route("/billing/status", get(get_billing_status))
        .route("/billing/checkout", post(create_checkout_session))
        .route("/billing/portal", post(create_customer_portal))
        .route("/billing/pricing", get(get_billing_pricing))
        .route(
            "/billing/session/{session_id}",
            get(get_checkout_session_details),
        )
}

/// Settings and test sends for the self-hosted notification providers.
fn notification_provider_routes() -> Router<AppState> {
    Router::new()
        .route("/ntfy/test", post(send_test_ntfy_notification))
        .route("/telegram/test", post(send_test_telegram_notification))
        .route(
            "/telegram/settings",
            get(get_telegram_settings).put(update_telegram_settings),
        )
        .route("/webhook/test", post(send_test_webhook_notification))
        .route(
            "/nostr/settings",
            get(get_nostr_settings).put(update_nostr_settings),
        )
        .route("/nostr/test", post(send_test_nostr_notification))
        .route("/providers", get(get_providers))
}

/// Database health, integrity checks and support access (admin only).
fn admin_routes() -> Router<AppState> {
    Router::new()
        .route("/health/database", get(get_database_health))
        .route("/admin/database/integrity", post(run_integrity_check))
        .route(
            "/admin/support-access",
            get(get_support_access)
                .post(create_support_access)
                .delete(revoke_support_access),
        )
}

/// Stripe checkout, portal and webhook routes, mounted only when Stripe
/// billing is available.
fn stripe_routes(app_state: &AppState) -> Router {
    if app_state.stripe_billing.is_none() {
        return Router::new();
    }
    Router::new()
        .route("/stripe/checkout", post(create_stripe_checkout_session))
        .route("/stripe/portal", post(create_stripe_customer_portal))
        .route("/stripe/webhook", post(handle_stripe_webhook))
        .with_state(app_state.clone())
}

/// The `BTCPay` webhook, mounted only when `BTCPay` is the active billing
/// provider and a client and webhook secret are configured.
fn btcpay_webhook_routes(app_state: &AppState) -> Router {
    let config = &app_state.config;
    if config.active_billing_provider() != Some(BillingProvider::BtcPay)
        || app_state.btcpay_client.is_none()
        || config.btcpay_webhook_secret().is_none()
    {
        return Router::new();
    }
    Router::new()
        .route("/btcpay/webhook", post(handle_btcpay_webhook))
        .with_state(app_state.clone())
}

/// `BTCPay` donation redirects (no auth required). The recurring endpoint is
/// mounted only when recurring donations are configured.
fn donation_routes(app_state: &AppState) -> Router {
    let config = &app_state.config;
    if !config.is_btcpay_enabled() {
        return Router::new();
    }
    let router = Router::new().route("/donations/one-time", get(donate_one_time));
    let router = if config.is_btcpay_recurring_enabled() {
        router.route("/donations/recurring", get(donate_recurring))
    } else {
        router
    };
    router.with_state(app_state.clone())
}
