//! Authentication and user management handlers.
//!
//! - `login`: password login for the built-in administrator
//! - `session`: issuing sessions, logout and the signed-in user's profile
//! - `cookies`: the `HttpOnly` auth and login-device cookies
//! - `device`: signed login-device tokens for per-device login rate limiting
//! - `rate_limit`: per-device, per-address, and per-email limits and response padding

mod cookies;
mod device;
mod login;
mod rate_limit;
mod session;

pub use cookies::extract_token_from_cookies;
pub use login::login;
pub use session::{logout, me, update_user};

use super::error::{ApiError, ApiResult};
use crate::api::AuthServiceState;
use crate::auth::AuthService;
use crate::config::AppConfig;
use axum::{http::StatusCode, response::Json};

/// The configured JWT secret, or 503 when the instance has none.
fn jwt_secret(config: &AppConfig) -> ApiResult<&str> {
    config
        .get_jwt_secret()
        .map_err(|e| ApiError::uncoded(StatusCode::SERVICE_UNAVAILABLE, e))
}

/// The shared auth service, or the `JWT_SECRET` error it was not built for.
pub(crate) fn shared_auth_service<'a>(
    auth_service: &'a AuthServiceState,
    config: &AppConfig,
) -> ApiResult<&'a AuthService> {
    jwt_secret(config)?;
    auth_service.as_deref().ok_or_else(|| {
        ApiError::uncoded(
            StatusCode::SERVICE_UNAVAILABLE,
            "Authentication is not configured",
        )
    })
}

fn message_json(message: &str) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "message": message }))
}
