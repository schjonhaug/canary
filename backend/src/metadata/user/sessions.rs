//! Login sessions: creation, lookup bound to the user and role, and expiry.

use crate::metadata::pool::MetadataDb;
use anyhow::Result;
use bdk_wallet::rusqlite::params;

impl MetadataDb {
    pub async fn create_session(
        &self,
        user_id: &str,
        token_hash: &str,
        expires_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<String> {
        let token_hash = token_hash.to_string();
        let expires_at = expires_at.format("%Y-%m-%d %H:%M:%S").to_string();

        let user_id = user_id.to_string();
        self.with_conn(move |conn| {
            let session_id = uuid::Uuid::new_v4().to_string();
            conn.execute(
                "INSERT INTO sessions (id, user_id, token_hash, expires_at) VALUES (?1, ?2, ?3, ?4)",
                params![&session_id, &user_id, &token_hash, &expires_at],
            )?;
            Ok(session_id)
        })
        .await
    }

    pub async fn delete_session(&self, token_hash: &str) -> Result<()> {
        let token_hash = token_hash.to_string();

        self.with_conn(move |conn| {
            conn.execute(
                "DELETE FROM sessions WHERE token_hash = ?1",
                params![&token_hash],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn delete_user_sessions(&self, user_id: &str) -> Result<()> {
        let user_id = user_id.to_string();

        self.with_conn(move |conn| {
            conn.execute("DELETE FROM sessions WHERE user_id = ?1", params![&user_id])?;
            Ok(())
        })
        .await
    }

    pub async fn has_active_session(&self, token_hash: &str) -> Result<bool> {
        let token_hash = token_hash.to_string();

        self.with_conn(move |conn| {
            let current_time = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
            let exists = conn.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM sessions
                    WHERE token_hash = ?1 AND expires_at >= ?2
                )",
                params![&token_hash, &current_time],
                |row| row.get::<_, i64>(0),
            )?;
            Ok(exists != 0)
        })
        .await
    }

    /// Bind a session to its subject and current role, not only its token hash.
    pub async fn has_active_session_for_user(
        &self,
        token_hash: &str,
        user_id: &str,
        is_admin: bool,
    ) -> Result<bool> {
        let token_hash = token_hash.to_string();
        let user_id = user_id.to_string();
        self.with_conn(move |conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = ?1 AND s.user_id = ?2 AND s.expires_at >= datetime('now')
                 AND u.is_admin = ?3)",
                params![token_hash, user_id, is_admin],
                |row| row.get(0),
            )?)
        })
        .await
    }

    pub async fn cleanup_expired_sessions(&self) -> Result<u64> {
        self.with_conn(move |conn| {
            let current_time = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
            let rows_deleted = conn.execute(
                "DELETE FROM sessions WHERE expires_at < ?1",
                params![&current_time],
            )?;
            Ok(rows_deleted as u64)
        })
        .await
    }
}
