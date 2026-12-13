//! Custom Axum extractors for authentication

use crate::api::AppServicesState;
use crate::auth::{AuthError, AuthUser, authenticate_user};
use crate::config::AppConfig;
use crate::handlers::{ApiError, extract_token_from_cookies};
use axum::{
    extract::{FromRef, FromRequestParts},
    http::{StatusCode, request::Parts},
};
use std::sync::Arc;

/// Custom extractor that requires a signed-in session.
///
/// Validates the JWT token from `HttpOnly` cookie (preferred) or Authorization header.
///
/// # Usage
/// ```rust,ignore
/// async fn my_handler(
///     AuthenticatedUser(user): AuthenticatedUser,
///     State(app_services): State<AppServicesState>,
/// ) -> ApiResult<Json<Wallet>> {
///     // user is already authenticated
/// }
/// ```
pub struct AuthenticatedUser(pub AuthUser);

impl<S> FromRequestParts<S> for AuthenticatedUser
where
    Arc<AppConfig>: FromRef<S>,
    AppServicesState: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let config = <Arc<AppConfig> as FromRef<S>>::from_ref(state);
        let app_services = <AppServicesState as FromRef<S>>::from_ref(state);

        let jwt_secret = config
            .get_jwt_secret()
            .map_err(|e| ApiError::internal("Configuration error", anyhow::anyhow!(e)))?;

        let cookie_token = extract_token_from_cookies(&parts.headers);
        let auth_header = parts
            .headers
            .get("authorization")
            .and_then(|h| h.to_str().ok());
        let user = authenticate_user(
            &app_services.metadata_db,
            auth_header,
            cookie_token.as_deref(),
            jwt_secret,
        )
        .await
        .map_err(|err| match err {
            AuthError::Unauthorized => {
                ApiError::uncoded(StatusCode::UNAUTHORIZED, "Authentication required")
            }
            AuthError::Internal(inner) => {
                ApiError::internal("Authentication service unavailable", inner)
            }
        })?;
        Ok(AuthenticatedUser(user))
    }
}
