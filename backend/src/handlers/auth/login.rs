//! Sign-in: password login for the built-in administrator.

use super::device::{DeviceId, issue_token, recognized_device};
use super::rate_limit::{
    AUTH_IP_RATE_LIMIT_WINDOW_MINUTES, LOGIN_DEVICE_RATE_LIMIT_WINDOW_MINUTES,
    MAX_AUTH_REQUESTS_PER_IP, MAX_LOGIN_ATTEMPTS_PER_DEVICE, client_ip, enforce_device_rate_limit,
    enforce_failed_login_email_rate_limit, enforce_ip_rate_limit,
};
use super::session::{create_session, generate_token, signed_in_response};
use super::{jwt_secret, shared_auth_service};
use crate::api::{AppServicesState, AuthServiceState};
use crate::auth::{AuthService, LoginRequest};
use crate::config::AppConfig;
use crate::handlers::error::{ApiError, ApiResult, OrInternal};
use crate::metadata::UserRecord;
use axum::{
    extract::{ConnectInfo, Extension, State},
    http::HeaderMap,
    response::{Json, Response},
};
use std::{net::SocketAddr, sync::Arc};

enum LoginRateLimitKey {
    Device(DeviceId),
    Ip(Option<SocketAddr>),
}

/// The request details that a failed login attempt is charged against.
struct LoginAttempt<'a> {
    app_services: &'a AppServicesState,
    config: &'a AppConfig,
    rate_limit_key: LoginRateLimitKey,
    email: &'a str,
}

impl LoginAttempt<'_> {
    async fn enforce_rate_limit(&self, record_attempt: bool) -> ApiResult<()> {
        match &self.rate_limit_key {
            LoginRateLimitKey::Device(device_id) => {
                enforce_device_rate_limit(
                    self.app_services,
                    self.config,
                    device_id,
                    MAX_LOGIN_ATTEMPTS_PER_DEVICE,
                    LOGIN_DEVICE_RATE_LIMIT_WINDOW_MINUTES,
                    record_attempt,
                )
                .await
            }
            LoginRateLimitKey::Ip(client_address) => {
                enforce_ip_rate_limit(
                    self.app_services,
                    self.config,
                    "login",
                    *client_address,
                    MAX_AUTH_REQUESTS_PER_IP,
                    AUTH_IP_RATE_LIMIT_WINDOW_MINUTES,
                    record_attempt,
                )
                .await
            }
        }
    }

    /// Counts a failure against either the recognized device or the client
    /// address, plus the target email.
    async fn charge_failure(&self) -> ApiResult<()> {
        self.enforce_rate_limit(true).await?;
        enforce_failed_login_email_rate_limit(self.app_services, self.email).await
    }

    async fn record_login(&self, success: bool) {
        let _ = self
            .app_services
            .metadata_db
            .record_login_attempt(self.email, success)
            .await;
    }
}

/// User login endpoint
pub async fn login(
    State(app_services): State<AppServicesState>,
    State(config): State<Arc<AppConfig>>,
    State(auth_service): State<AuthServiceState>,
    address: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(request): Json<LoginRequest>,
) -> ApiResult<Response> {
    let recognized = recognized_device(&headers, &config, &request.email);
    let rate_limit_key = match recognized.clone() {
        Some(device_id) => LoginRateLimitKey::Device(device_id),
        None => LoginRateLimitKey::Ip(client_ip(&headers, address, &config)),
    };
    let attempt = LoginAttempt {
        app_services: &app_services,
        config: &config,
        rate_limit_key,
        email: &request.email,
    };
    attempt.enforce_rate_limit(false).await?;

    let user_record = find_login_user(&attempt, &request.password).await?;
    let auth_service = shared_auth_service(&auth_service, &config)?;
    verify_login_password(&attempt, &user_record, &request.password).await?;

    // Successful login - record it and reset failed login counter
    attempt.record_login(true).await;
    if let Err(e) = app_services
        .metadata_db
        .update_last_login(&user_record.id)
        .await
    {
        tracing::warn!(
            "Failed to update last login for user {}: {e:?}",
            user_record.id
        );
    }

    let token = generate_token(auth_service, &user_record)?;
    create_session(&app_services, &user_record.id, &token).await?;

    let secret = jwt_secret(&config)?;
    let device_id = recognized.unwrap_or_else(DeviceId::generate);
    let device_token = issue_token(secret, &device_id, &user_record.email);

    Ok(signed_in_response(token, user_record, Some(&device_token)))
}

/// Loads the user signing in, or rejects the attempt as invalid credentials.
async fn find_login_user(attempt: &LoginAttempt<'_>, password: &str) -> ApiResult<UserRecord> {
    let user = attempt
        .app_services
        .metadata_db
        .get_user_by_email(attempt.email)
        .await
        .or_internal("Failed to check user")?;
    if let Some(user) = user {
        return Ok(user);
    }

    // Spend the same hashing time as a real check so the response does not
    // reveal whether the account exists.
    AuthService::verify_dummy_password_async(password)
        .await
        .or_internal("Failed to verify credentials")?;
    attempt.charge_failure().await?;
    Err(ApiError::bad_request(
        "invalid_credentials",
        "Invalid credentials",
    ))
}

async fn verify_login_password(
    attempt: &LoginAttempt<'_>,
    user_record: &UserRecord,
    password: &str,
) -> ApiResult<()> {
    let password_valid = AuthService::verify_password_async(password, &user_record.password_hash)
        .await
        .or_internal("Failed to verify password")?;
    if password_valid {
        return Ok(());
    }

    attempt.charge_failure().await?;
    attempt.record_login(false).await;
    Err(ApiError::bad_request(
        "invalid_self_hosted_password",
        "Incorrect password",
    ))
}
