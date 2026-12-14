//! Per-user preference columns: fiat currency, language, transaction explorer and ntfy server settings.

use crate::metadata::pool::MetadataDb;
use crate::metadata::types::Language;
use anyhow::Result;
use bdk_wallet::rusqlite::{OptionalExtension, TransactionBehavior, params};

/// Stored ntfy credentials: an access token, or a username and password.
///
/// Deliberately not `Debug`, so the secrets cannot end up in a log line.
#[derive(Default)]
pub struct NtfyCredentials {
    pub access_token: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
}

/// A validated preference update. A `None` field leaves that preference as it is.
#[derive(Default)]
pub struct PreferenceChanges {
    pub preferred_fiat_currency: Option<String>,
    pub preferred_language: Option<String>,
    /// `Some(None)` clears the preferred transaction explorer.
    pub preferred_tx_explorer_id: Option<Option<String>>,
    /// `Some(None)` clears the custom ntfy server.
    pub ntfy_server_url: Option<Option<String>>,
    /// Replaces all stored ntfy credentials.
    pub ntfy_credentials: Option<NtfyCredentials>,
}

/// Whether two stored or requested ntfy server URLs name the same server.
fn same_ntfy_server(a: Option<&str>, b: Option<&str>) -> bool {
    fn normalize(url: Option<&str>) -> Option<&str> {
        url.map(|url| url.trim().trim_end_matches('/'))
            .filter(|url| !url.is_empty())
    }
    normalize(a) == normalize(b)
}

impl MetadataDb {
    pub async fn get_user_preferred_currency(&self, user_id: &str) -> Result<String> {
        let user_id = user_id.to_string();
        self.with_conn(move |conn| {
            let currency: Option<String> = conn
                .prepare("SELECT preferred_fiat_currency FROM users WHERE id = ?1")?
                .query_row(params![user_id], |row| row.get(0))
                .optional()?;
            Ok(currency.unwrap_or_else(|| "USD".to_string()))
        })
        .await
    }

    pub async fn update_user_preferred_currency(
        &self,
        user_id: &str,
        currency: &str,
    ) -> Result<()> {
        let user_id = user_id.to_string();
        let currency = currency.to_string();
        self.with_conn(move |conn| {
            conn.execute(
                "UPDATE users SET preferred_fiat_currency = ?1 WHERE id = ?2",
                params![currency, user_id],
            )?;
            Ok(())
        })
        .await
    }

    /// Get user's preferred language for notifications
    pub async fn get_user_preferred_language(&self, user_id: &str) -> Result<Language> {
        let user_id = user_id.to_string();
        self.with_conn(move |conn| {
            let language: Option<Option<String>> = conn
                .prepare("SELECT preferred_language FROM users WHERE id = ?1")?
                .query_row(params![user_id], |row| row.get(0))
                .optional()?;
            Ok(language
                .flatten()
                .map_or(Language::English, |l: String| Language::from(l.as_str())))
        })
        .await
    }

    /// Update user's preferred language
    pub async fn update_user_preferred_language(
        &self,
        user_id: &str,
        language: &str,
    ) -> Result<()> {
        let user_id = user_id.to_string();
        let language = language.to_string();
        self.with_conn(move |conn| {
            conn.execute(
                "UPDATE users SET preferred_language = ?1 WHERE id = ?2",
                params![language, user_id],
            )?;
            Ok(())
        })
        .await
    }

    /// Get user's preferred transaction explorer ID
    pub async fn get_user_preferred_tx_explorer_id(&self, user_id: &str) -> Result<Option<String>> {
        let user_id = user_id.to_string();
        self.with_conn(move |conn| {
            let explorer_id: Option<Option<String>> = conn
                .prepare("SELECT preferred_tx_explorer_id FROM users WHERE id = ?1")?
                .query_row(params![user_id], |row| row.get(0))
                .optional()?;
            Ok(explorer_id.flatten())
        })
        .await
    }

    /// Update user's preferred transaction explorer ID
    pub async fn update_user_preferred_tx_explorer_id(
        &self,
        user_id: &str,
        explorer_id: Option<&str>,
    ) -> Result<()> {
        let user_id = user_id.to_string();
        let explorer_id = explorer_id.map(std::string::ToString::to_string);
        self.with_conn(move |conn| {
            conn.execute(
                "UPDATE users SET preferred_tx_explorer_id = ?1 WHERE id = ?2",
                params![explorer_id, user_id],
            )?;
            Ok(())
        })
        .await
    }

    /// Get user's preferred ntfy server URL (None means use env var or default)
    pub async fn get_user_ntfy_server_url(&self, user_id: &str) -> Result<Option<String>> {
        let user_id = user_id.to_string();
        self.with_conn(move |conn| {
            let url: Option<Option<String>> = conn
                .prepare("SELECT ntfy_server_url FROM users WHERE id = ?1")?
                .query_row(params![user_id], |row| row.get(0))
                .optional()?;
            Ok(url.flatten())
        })
        .await
    }

    /// Get user's ntfy authentication credentials
    /// Returns (`access_token`, username, password)
    pub async fn get_user_ntfy_auth(
        &self,
        user_id: &str,
    ) -> Result<(Option<String>, Option<String>, Option<String>)> {
        let user_id = user_id.to_string();
        self.with_conn(move |conn| {
            let result: Option<(Option<String>, Option<String>, Option<String>)> = conn
                .prepare(
                    "SELECT ntfy_access_token, ntfy_username, ntfy_password FROM users WHERE id = ?1",
                )?
                .query_row(params![user_id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })
                .optional()?;
            Ok(result.unwrap_or((None, None, None)))
        })
        .await
    }

    /// Applies `changes` to the user's preferences in one transaction, so a
    /// failed write leaves every preference as it was.
    ///
    /// Stored ntfy credentials belong to the server they were entered for. A
    /// change of server that brings no new credentials clears them, so they are
    /// never sent to the new server.
    ///
    /// # Errors
    ///
    /// Returns an error if a database write fails; nothing is stored then.
    pub async fn apply_user_preference_changes(
        &self,
        user_id: &str,
        changes: PreferenceChanges,
    ) -> Result<()> {
        let user_id = user_id.to_string();
        self.with_conn(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Some(currency) = &changes.preferred_fiat_currency {
                tx.execute(
                    "UPDATE users SET preferred_fiat_currency = ?1 WHERE id = ?2",
                    params![currency, user_id],
                )?;
            }
            if let Some(language) = &changes.preferred_language {
                tx.execute(
                    "UPDATE users SET preferred_language = ?1 WHERE id = ?2",
                    params![language, user_id],
                )?;
            }
            if let Some(explorer_id) = &changes.preferred_tx_explorer_id {
                tx.execute(
                    "UPDATE users SET preferred_tx_explorer_id = ?1 WHERE id = ?2",
                    params![explorer_id, user_id],
                )?;
            }

            let mut ntfy_credentials = changes.ntfy_credentials;
            if let Some(server_url) = &changes.ntfy_server_url {
                let stored_url: Option<String> = tx
                    .query_row(
                        "SELECT ntfy_server_url FROM users WHERE id = ?1",
                        params![user_id],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .optional()?
                    .flatten();
                if ntfy_credentials.is_none()
                    && !same_ntfy_server(stored_url.as_deref(), server_url.as_deref())
                {
                    ntfy_credentials = Some(NtfyCredentials::default());
                }
                tx.execute(
                    "UPDATE users SET ntfy_server_url = ?1 WHERE id = ?2",
                    params![server_url, user_id],
                )?;
            }
            if let Some(credentials) = &ntfy_credentials {
                tx.execute(
                    "UPDATE users SET ntfy_access_token = ?1, ntfy_username = ?2, ntfy_password = ?3 WHERE id = ?4",
                    params![
                        credentials.access_token,
                        credentials.username,
                        credentials.password,
                        user_id
                    ],
                )?;
            }

            tx.commit()?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::same_ntfy_server;

    #[test]
    fn same_ntfy_server_ignores_whitespace_and_trailing_slashes() {
        assert!(same_ntfy_server(
            Some("https://ntfy.example.com"),
            Some(" https://ntfy.example.com/ ")
        ));
        assert!(same_ntfy_server(None, Some("")));
        assert!(!same_ntfy_server(
            Some("https://ntfy.example.com"),
            Some("https://other.example.com")
        ));
        assert!(!same_ntfy_server(Some("https://ntfy.example.com"), None));
    }
}
