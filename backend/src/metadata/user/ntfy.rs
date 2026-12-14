//! Reads the ntfy destination and credentials from the same database snapshot.

use crate::metadata::pool::MetadataDb;
use bdk_wallet::rusqlite::{OptionalExtension, params};

/// A user's ntfy settings, read together so credentials stay bound to their server.
/// Secrets intentionally have no `Debug` implementation.
#[derive(Default)]
pub(crate) struct NtfySettings {
    pub(crate) server_url: Option<String>,
    pub(crate) access_token: Option<String>,
    pub(crate) username: Option<String>,
    pub(crate) password: Option<String>,
}

/// Failure to load the ntfy destination and authentication snapshot.
#[derive(Debug, thiserror::Error)]
pub(crate) enum NtfySettingsError {
    #[error("Failed to read ntfy settings")]
    Database(#[source] anyhow::Error),
}

impl MetadataDb {
    /// Reads all ntfy settings in one statement, including during concurrent updates.
    ///
    /// # Errors
    /// Returns an error if the database cannot be read.
    pub(crate) async fn user_ntfy_settings(
        &self,
        user_id: &str,
    ) -> Result<NtfySettings, NtfySettingsError> {
        let user_id = user_id.to_string();
        self.with_conn(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT ntfy_server_url, ntfy_access_token, ntfy_username, ntfy_password
                 FROM users WHERE id = ?1",
                    params![user_id],
                    |row| {
                        Ok(NtfySettings {
                            server_url: row.get(0)?,
                            access_token: row.get(1)?,
                            username: row.get(2)?,
                            password: row.get(3)?,
                        })
                    },
                )
                .optional()?
                .unwrap_or_default())
        })
        .await
        .map_err(NtfySettingsError::Database)
    }
}

#[cfg(test)]
mod tests {
    use crate::config::{AppConfig, NetworkConfig, OperatingMode};
    use crate::metadata::MetadataDb;

    #[tokio::test]
    async fn concurrent_server_changes_keep_auth_bound_to_its_destination() {
        let directory = tempfile::tempdir().unwrap();
        let config = AppConfig::new_for_test(
            NetworkConfig::Regtest,
            None,
            "127.0.0.1:3000".to_string(),
            directory.path().to_str().unwrap().to_string(),
            OperatingMode::SelfHosted,
            None,
            None,
        );
        let db = MetadataDb::new(
            directory.path().join("metadata.sqlite").to_str().unwrap(),
            &config,
        )
        .await
        .unwrap();
        set_server(&db, false).await;

        let writer = async {
            for iteration in 0..100 {
                set_server(&db, iteration % 2 == 0).await;
                tokio::task::yield_now().await;
            }
        };
        let reader = async {
            for _ in 0..100 {
                let settings = db.user_ntfy_settings("foss-user").await.unwrap();
                match settings.server_url.as_deref() {
                    Some("https://token.example") => {
                        assert_eq!(settings.access_token.as_deref(), Some("token-secret"));
                        assert!(settings.username.is_none());
                        assert!(settings.password.is_none());
                    }
                    Some("https://basic.example") => {
                        assert!(settings.access_token.is_none());
                        assert_eq!(settings.username.as_deref(), Some("basic-user"));
                        assert_eq!(settings.password.as_deref(), Some("basic-secret"));
                    }
                    _ => panic!("unexpected ntfy destination"),
                }
                tokio::task::yield_now().await;
            }
        };
        tokio::join!(writer, reader);
    }

    async fn set_server(db: &MetadataDb, token_auth: bool) {
        db.with_conn(move |conn| {
            if token_auth {
                conn.execute("UPDATE users SET ntfy_server_url = 'https://token.example',
                    ntfy_access_token = 'token-secret', ntfy_username = NULL, ntfy_password = NULL
                    WHERE id = 'foss-user'", [])?;
            } else {
                conn.execute("UPDATE users SET ntfy_server_url = 'https://basic.example',
                    ntfy_access_token = NULL, ntfy_username = 'basic-user', ntfy_password = 'basic-secret'
                    WHERE id = 'foss-user'", [])?;
            }
            Ok(())
        }).await.unwrap();
    }
}
