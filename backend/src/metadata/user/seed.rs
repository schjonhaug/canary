//! Startup user bootstrap: the built-in self-hosted administrator.

use crate::config::AppConfig;
use crate::metadata::pool::MetadataDb;
use crate::metadata::types::locale_to_language;
use anyhow::Result;
use bdk_wallet::rusqlite::{OptionalExtension, TransactionBehavior, params};
use tracing::info;

impl MetadataDb {
    /// Creates the built-in administrator on first start and resets its
    /// password to the configured one on every start.
    pub(in crate::metadata) async fn ensure_self_hosted_user(
        &self,
        config: &AppConfig,
    ) -> Result<()> {
        use crate::auth::AuthService;
        let admin_password = config
            .get_self_hosted_admin_password()
            .map_err(anyhow::Error::msg)?;
        // Argon2 salts every hash, so two hashes of the same password differ.
        // Verify the configured password against the stored hash instead, and
        // only re-hash when it no longer matches, so a plain restart is not
        // mistaken for a password change.
        let password_unchanged = match self.self_hosted_password_hash().await? {
            Some(stored_hash) => matches!(
                AuthService::verify_password_async(admin_password, &stored_hash).await,
                Ok(true)
            ),
            None => false,
        };
        let new_password_hash = if password_unchanged {
            None
        } else {
            Some(AuthService::hash_password_async(admin_password).await?)
        };
        let system_locale = config.system_locale().clone();

        self.with_conn(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Check if self-hosted user already exists (keeping 'foss-user' ID for backwards compatibility)
            let self_hosted_user_exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM users WHERE id = 'foss-user')",
                [],
                |row| row.get(0),
            )?;

            if !self_hosted_user_exists {
                // Detect system locale for currency, fallback to USD
                let default_currency = system_locale
                    .currency_locale()
                    .map_or("USD", crate::exchange_rates::ExchangeRateService::locale_to_currency);

                // Create the hardcoded self-hosted user with locale-based currency and language
                let default_language = system_locale
                    .language_locale()
                    .map_or("en-US", locale_to_language);
                tx.execute(
                    "INSERT INTO users (id, email, password_hash, name, is_admin, created_at, preferred_fiat_currency, preferred_language)
                     VALUES ('foss-user', 'admin@local', '', 'Admin', 1, datetime('now'), ?1, ?2)",
                    params![default_currency, default_language],
                )?;

                info!(email = "admin@local", currency = default_currency, "Created self-hosted user");
            }

            tx.execute(
                "UPDATE users SET is_admin = 1 WHERE id = 'foss-user'",
                [],
            )?;

            // A new password must also lock out devices that signed in with the
            // old one, for example after the operator rotates it because a
            // device was lost.
            if let Some(password_hash) = new_password_hash {
                tx.execute(
                    "UPDATE users SET password_hash = ?1 WHERE id = 'foss-user'",
                    params![&password_hash],
                )?;
                let revoked_sessions =
                    tx.execute("DELETE FROM sessions WHERE user_id = 'foss-user'", [])?;
                if revoked_sessions > 0 {
                    info!(
                        revoked_sessions,
                        "Self-hosted admin password changed, signed out existing sessions"
                    );
                }
            }

            tx.commit()?;
            Ok(())
        })
        .await
    }

    /// The stored password hash of the self-hosted admin, if the user exists.
    async fn self_hosted_password_hash(&self) -> Result<Option<String>> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT password_hash FROM users WHERE id = 'foss-user'",
                    [],
                    |row| row.get(0),
                )
                .optional()?)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use crate::auth::AuthService;
    use crate::config::{AppConfig, NetworkConfig};
    use crate::metadata::pool::MetadataDb;
    use std::path::Path;

    const SELF_HOSTED_USER_ID: &str = "foss-user";

    /// Opens the database in `data_dir` the way a backend start does, with
    /// `password` as the configured self-hosted admin password.
    async fn start_backend(data_dir: &Path, password: &str) -> MetadataDb {
        let config = AppConfig::new_for_test(
            NetworkConfig::Regtest,
            None,
            "127.0.0.1:3000".to_string(),
            data_dir.to_str().unwrap().to_string(),
            None,
            None,
        )
        .with_self_hosted_admin_password(password);
        let db_path = data_dir.join("metadata.sqlite");
        MetadataDb::new(db_path.to_str().unwrap(), &config)
            .await
            .unwrap()
    }

    async fn sign_in(db: &MetadataDb, token_hash: &str) {
        let expires_at = chrono::Utc::now() + chrono::Duration::days(7);
        db.create_session(SELF_HOSTED_USER_ID, token_hash, expires_at)
            .await
            .unwrap();
    }

    async fn stored_hash(db: &MetadataDb) -> String {
        db.self_hosted_password_hash().await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn changed_admin_password_revokes_existing_sessions() {
        let data_dir = tempfile::tempdir().unwrap();
        let db = start_backend(data_dir.path(), "password-a").await;
        sign_in(&db, "lost-device").await;
        drop(db);

        let db = start_backend(data_dir.path(), "password-b").await;

        assert!(!db.has_active_session("lost-device").await.unwrap());
        let hash = stored_hash(&db).await;
        assert!(AuthService::verify_password("password-b", &hash).unwrap());
        assert!(!AuthService::verify_password("password-a", &hash).unwrap());
    }

    #[tokio::test]
    async fn unchanged_admin_password_keeps_existing_sessions() {
        let data_dir = tempfile::tempdir().unwrap();
        let db = start_backend(data_dir.path(), "password-a").await;
        sign_in(&db, "trusted-device").await;
        let hash_before_restart = stored_hash(&db).await;
        drop(db);

        let db = start_backend(data_dir.path(), "password-a").await;

        assert!(db.has_active_session("trusted-device").await.unwrap());
        assert_eq!(stored_hash(&db).await, hash_before_restart);
    }
}
