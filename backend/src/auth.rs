//! Account authentication: argon2 password hashing and JWT session tokens.
//!
//! Also holds the auth request and response bodies.

use crate::metadata::MetadataDb;
use anyhow::{Context as _, Result, anyhow};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String, // UUIDv4
    pub email: String,
    pub is_admin: bool,
    pub exp: usize,
    pub iat: usize,
    pub jti: String, // JWT ID for uniqueness (prevents token collision)
}

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user_id: String, // UUIDv4
    pub is_admin: bool,
}

#[derive(Debug)]
pub enum AuthError {
    Unauthorized,
    Internal(anyhow::Error),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unauthorized => write!(f, "Authentication required"),
            Self::Internal(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for AuthError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unauthorized => None,
            Self::Internal(err) => Some(err.root_cause()),
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
pub struct AuthResponse {
    pub token: String,
    pub user: AuthUserResponse,
}

#[derive(Debug, Serialize)]
pub struct AuthUserResponse {
    pub id: String, // UUIDv4
    pub email: String,
    pub name: Option<String>,
    pub is_admin: bool,
    pub created_at: String,
    pub preferred_fiat_currency: Option<String>,
    pub preferred_language: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateUserRequest {
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct UpdateUserResponse {
    pub user: AuthUserResponse,
}

#[derive(Debug, Deserialize)]
pub struct UpdateUserPreferencesRequest {
    pub preferred_fiat_currency: Option<String>,
    pub preferred_language: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_tx_explorer_id_update"
    )]
    pub preferred_tx_explorer_id: Option<Option<String>>,
    pub ntfy_server_url: Option<String>,
    /// Access token for ntfy Bearer authentication (mutually exclusive with username/password)
    pub ntfy_access_token: Option<String>,
    /// Username for ntfy Basic authentication (requires `ntfy_password`)
    pub ntfy_username: Option<String>,
    /// Password for ntfy Basic authentication (requires `ntfy_username`)
    pub ntfy_password: Option<String>,
}
#[expect(
    clippy::option_option,
    reason = "distinguishes an absent field from an explicit null that clears the preference"
)]
fn deserialize_optional_tx_explorer_id_update<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Serialize)]
pub struct UserPreferencesResponse {
    pub preferred_fiat_currency: String,
    pub preferred_tx_explorer_id: Option<String>,
    pub ntfy_server_url: Option<String>,
    /// Whether ntfy access token is configured (token value is not exposed)
    pub ntfy_has_access_token: bool,
    /// Whether ntfy username/password is configured (credentials are not exposed)
    pub ntfy_has_credentials: bool,
    /// The configured ntfy username (password is not exposed)
    pub ntfy_username: Option<String>,
}

static DUMMY_PASSWORD_HASH: LazyLock<String> = LazyLock::new(|| {
    Argon2::default()
        .hash_password(b"canary-dummy-password")
        .expect("dummy password hash generation must succeed")
        .to_string()
});

/// Runs CPU-heavy Argon2 work on the blocking thread pool.
async fn run_password_task<T, F>(task: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(task)
        .await
        .context("Password hashing task failed")?
}

/// Password hashing and JWT session tokens for the built-in administrator.
pub struct AuthService {
    jwt_secret: String,
}

impl AuthService {
    pub fn new(jwt_secret: String) -> Self {
        Self { jwt_secret }
    }

    pub fn hash_password(password: &str) -> Result<String> {
        let argon2 = Argon2::default();
        let password_hash = argon2
            .hash_password(password.as_bytes())
            .map_err(|e| anyhow!("Failed to hash password: {e}"))?
            .to_string();
        Ok(password_hash)
    }

    pub fn verify_password(password: &str, password_hash: &str) -> Result<bool> {
        let parsed_hash =
            PasswordHash::new(password_hash).map_err(|e| anyhow!("Invalid password hash: {e}"))?;

        match Argon2::default().verify_password(password.as_bytes(), &parsed_hash) {
            Ok(()) => Ok(true),
            Err(_) => Ok(false),
        }
    }

    pub fn verify_dummy_password(password: &str) -> Result<bool> {
        let parsed_hash = PasswordHash::new(&DUMMY_PASSWORD_HASH)
            .map_err(|e| anyhow!("Invalid dummy password hash: {e}"))?;
        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed_hash)
            .is_ok())
    }

    /// Hashes `password` with Argon2 on the blocking thread pool.
    ///
    /// Argon2 takes tens of milliseconds by design, which would stall an async
    /// worker thread if run inline.
    ///
    /// # Errors
    ///
    /// Returns an error if hashing fails or the blocking task panics.
    pub async fn hash_password_async(password: &str) -> Result<String> {
        let password = password.to_owned();
        run_password_task(move || Self::hash_password(&password)).await
    }

    /// Checks `password` against a stored Argon2 hash on the blocking thread pool.
    ///
    /// # Errors
    ///
    /// Returns an error if `password_hash` is not a valid PHC string or the
    /// blocking task panics.
    pub async fn verify_password_async(password: &str, password_hash: &str) -> Result<bool> {
        let password = password.to_owned();
        let password_hash = password_hash.to_owned();
        run_password_task(move || Self::verify_password(&password, &password_hash)).await
    }

    /// Runs a dummy Argon2 verification on the blocking thread pool, so a login
    /// for an unknown account costs the same time as one for a real account.
    ///
    /// # Errors
    ///
    /// Returns an error if the dummy hash cannot be parsed or the blocking task
    /// panics.
    pub async fn verify_dummy_password_async(password: &str) -> Result<bool> {
        let password = password.to_owned();
        run_password_task(move || Self::verify_dummy_password(&password)).await
    }

    pub fn generate_token(&self, user_id: &str, email: &str, is_admin: bool) -> Result<String> {
        let now = usize::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;

        // Generate unique JWT ID using nanosecond timestamp to prevent token collision
        let jti = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_nanos()
            .to_string();

        let claims = Claims {
            sub: user_id.to_string(),
            email: email.to_string(),
            is_admin,
            exp: now + 7 * 24 * 60 * 60, // 7 days
            iat: now,
            jti,
        };

        let token = encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(self.jwt_secret.as_ref()),
        )?;

        Ok(token)
    }

    pub fn validate_token_with_secret(token: &str, jwt_secret: &str) -> Result<Claims> {
        let token_data = decode::<Claims>(
            token,
            &DecodingKey::from_secret(jwt_secret.as_ref()),
            &Validation::new(Algorithm::HS256),
        )?;

        Ok(token_data.claims)
    }

    pub fn hash_token(token: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(token.as_bytes());
        hex::encode(hasher.finalize())
    }
}

/// Authenticate user from either a cookie token or Authorization header.
/// Cookie token takes precedence over Authorization header for security.
pub async fn authenticate_user(
    metadata_db: &MetadataDb,
    auth_header: Option<&str>,
    cookie_token: Option<&str>,
    jwt_secret: &str,
) -> std::result::Result<AuthUser, AuthError> {
    // Try cookie token first (more secure), then fall back to Authorization header
    let token = if let Some(token) = cookie_token {
        token.to_string()
    } else if let Some(auth_header) = auth_header {
        if !auth_header.starts_with("Bearer ") {
            return Err(AuthError::Unauthorized);
        }
        auth_header[7..].to_string()
    } else {
        return Err(AuthError::Unauthorized);
    };

    let claims = AuthService::validate_token_with_secret(&token, jwt_secret)
        .map_err(|_| AuthError::Unauthorized)?;

    let token_hash = AuthService::hash_token(&token);
    let has_session = metadata_db
        .has_active_session_for_user(&token_hash, &claims.sub, claims.is_admin)
        .await
        .map_err(AuthError::Internal)?;

    if !has_session {
        return Err(AuthError::Unauthorized);
    }

    Ok(AuthUser {
        user_id: claims.sub,
        is_admin: claims.is_admin,
    })
}
