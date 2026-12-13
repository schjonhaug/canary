//! Access checks and guards shared by several handlers.

use super::error::{ApiError, ApiResult, OrInternal};
use crate::api::AppServicesState;
use crate::auth::AuthUser;
use crate::config::AppConfig;
use crate::metadata::{UserRecord, WalletMetadata};

pub(crate) async fn reject_telegram_if_unconfigured(
    app_services: &AppServicesState,
    config: &AppConfig,
) -> ApiResult<()> {
    if crate::telegram_provider::is_configured(&app_services.metadata_db, config).await {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "telegram_not_configured",
            "Telegram notifications are not configured on this instance",
        ))
    }
}

/// Loads a wallet and checks that `user` owns it.
///
/// `error_message` is the public message for unexpected database failures.
pub(crate) async fn verify_wallet_access(
    app_services: &AppServicesState,
    user: &AuthUser,
    checksum: &str,
    error_message: &'static str,
) -> ApiResult<WalletMetadata> {
    let wallet = find_wallet(app_services, checksum, error_message).await?;
    let owns_wallet = app_services
        .metadata_db
        .is_wallet_owned_by_user(checksum, &user.user_id)
        .await
        .or_internal(error_message)?;
    if !owns_wallet {
        return Err(ApiError::forbidden("access_denied", "Access denied"));
    }
    Ok(wallet)
}

async fn find_wallet(
    app_services: &AppServicesState,
    checksum: &str,
    error_message: &'static str,
) -> ApiResult<WalletMetadata> {
    app_services
        .metadata_db
        .get_wallet_by_checksum(checksum)
        .await
        .or_internal(error_message)?
        .ok_or_else(|| ApiError::not_found("wallet_not_found", "Wallet not found"))
}

/// Loads a user record, mapping a missing user to 404 with the given code.
pub(crate) async fn get_user_or_error(
    app_services: &AppServicesState,
    user_id: &str,
    not_found_code: Option<&'static str>,
    not_found_message: &'static str,
    error_message: &'static str,
) -> ApiResult<UserRecord> {
    app_services
        .metadata_db
        .get_user_by_id(user_id)
        .await
        .or_internal(error_message)?
        .ok_or_else(|| ApiError::Client {
            status: axum::http::StatusCode::NOT_FOUND,
            code: not_found_code,
            message: not_found_message.into(),
        })
}
