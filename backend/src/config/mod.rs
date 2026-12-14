//! Application configuration. Everything the backend reads from the
//! environment is loaded once into [`AppConfig`].

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};

use bdk_wallet::bitcoin::Network;

mod load;
mod ntfy;
mod settings;
#[cfg(test)]
mod tests;
mod types;

pub use settings::{SecretString, SystemLocale};
use types::ManagedNtfyAccessToken;
pub use types::{
    NetworkConfig, NtfyServerConfig, PUBLIC_NTFY_SERVER_ID, STARTOS_NTFY_SERVER_ID,
    TxExplorerConfig, UMBREL_NTFY_SERVER_ID,
};

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub network: NetworkConfig,
    pub electrum_url: Option<String>,
    pub bind_address: String,
    pub data_dir: String,
    pub frontend_url: Option<String>,
    /// Additional browser origins allowed to make credentialed API requests.
    frontend_urls: Vec<String>,
    /// JWT secret for authentication
    jwt_secret: Option<SecretString>,
    /// Required password for the built-in self-hosted admin account
    self_hosted_admin_password: Option<SecretString>,
    /// Available self-hosted transaction explorers.
    tx_explorers: Vec<TxExplorerConfig>,
    /// Available self-hosted ntfy servers.
    ntfy_servers: Vec<NtfyServerConfig>,
    /// Default ntfy server URL used when no user or local server preference applies.
    ntfy_fallback_url: String,
    /// Scoped token for a package-provided ntfy server. Never serialized.
    managed_ntfy_access_token: Option<ManagedNtfyAccessToken>,
    /// Per-wallet sync target (`CANARY_SYNC_INTERVAL`), in seconds.
    sync_interval: Option<u64>,
    /// Proxies trusted to report the client address (`CANARY_TRUSTED_PROXY_IPS`).
    trusted_proxy_ips: HashSet<IpAddr>,
    /// Fallback Telegram bot token when none is saved in Settings.
    telegram_bot_token: Option<SecretString>,
    /// SOCKS proxy for `.onion` Nostr relays (`CANARY_NOSTR_SOCKS_PROXY`).
    nostr_socks_proxy: Option<SocketAddr>,
    system_locale: SystemLocale,
}

impl AppConfig {
    fn require_non_empty_config<'a>(
        value: Option<&'a str>,
        missing_message: &'static str,
    ) -> Result<&'a str, &'static str> {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or(missing_message)
    }

    /// The canonical frontend URL (`FRONTEND_URL`), if configured.
    pub fn frontend_url(&self) -> Option<&str> {
        self.frontend_url.as_deref()
    }

    /// Get every configured HTTP(S) frontend origin used for CORS and browser
    /// request-origin validation. `FRONTEND_URL` remains the canonical URL for
    /// links, while `FRONTEND_URLS` can add alternate origins exposed by node
    /// platforms such as `StartOS`.
    pub fn frontend_origins(&self) -> Vec<String> {
        let mut origins = Vec::new();

        for frontend_url in self.frontend_url.iter().chain(self.frontend_urls.iter()) {
            let Some(origin) = Self::http_origin(frontend_url) else {
                continue;
            };
            if !origins.contains(&origin) {
                origins.push(origin);
            }
        }

        origins
    }

    fn http_origin(value: &str) -> Option<String> {
        let url = url::Url::parse(value).ok()?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return None;
        }

        Some(url.origin().ascii_serialization())
    }

    /// Get JWT secret for authentication.
    /// Returns an error if `JWT_SECRET` is not configured.
    pub fn get_jwt_secret(&self) -> Result<&str, &'static str> {
        Self::require_non_empty_config(
            self.jwt_secret.as_ref().map(SecretString::expose),
            "JWT_SECRET required for self-hosted mode - check your .env file",
        )
    }

    /// Get the configured self-hosted admin password.
    /// Returns an error when the password is missing.
    pub fn get_self_hosted_admin_password(&self) -> Result<&str, &'static str> {
        Self::require_non_empty_config(
            self.self_hosted_admin_password
                .as_ref()
                .map(SecretString::expose),
            "CANARY_SELF_HOSTED_ADMIN_PASSWORD required for self-hosted mode - check your .env file",
        )
    }

    /// Get configured self-hosted transaction explorers.
    pub fn tx_explorers(&self) -> &[TxExplorerConfig] {
        &self.tx_explorers
    }

    /// Proxies whose `X-Forwarded-For` header is trusted.
    pub fn trusted_proxy_ips(&self) -> &HashSet<IpAddr> {
        &self.trusted_proxy_ips
    }

    /// Telegram bot token from the environment, used when Settings has none.
    pub fn telegram_bot_token(&self) -> Option<&str> {
        self.telegram_bot_token.as_ref().map(SecretString::expose)
    }

    /// SOCKS proxy for `.onion` Nostr inbox relays.
    pub fn nostr_socks_proxy(&self) -> Option<SocketAddr> {
        self.nostr_socks_proxy
    }

    /// Operating system locale used for the built-in self-hosted user.
    pub fn system_locale(&self) -> &SystemLocale {
        &self.system_locale
    }

    /// Validate that the configuration can serve browsers.
    pub fn validate_required_config(&self) -> Result<(), String> {
        if self.frontend_origins().is_empty() {
            return Err(
                "Missing or invalid configuration:\n  - FRONTEND_URL or FRONTEND_URLS - Must contain an HTTP(S) origin for browser origin validation"
                    .to_string(),
            );
        }

        Ok(())
    }

    pub fn electrum_url(&self) -> String {
        self.electrum_url
            .clone()
            .unwrap_or_else(|| self.network.default_electrum_url().to_string())
    }

    pub fn network(&self) -> Network {
        self.network.to_bdk_network()
    }

    /// Get the network name as a string
    fn network_name(&self) -> &'static str {
        match self.network {
            NetworkConfig::Regtest => "regtest",
            NetworkConfig::Testnet => "testnet",
            NetworkConfig::Mainnet => "mainnet",
        }
    }

    /// Get the effective wallet directory path
    /// Returns: {`data_dir}/{network}/wallets`
    pub fn effective_wallet_dir(&self) -> String {
        format!("{}/{}/wallets", self.data_dir, self.network_name())
    }

    /// Get the effective metadata database path
    /// Returns: {`data_dir}/{network}/metadata.sqlite`
    pub fn effective_metadata_db(&self) -> String {
        format!("{}/{}/metadata.sqlite", self.data_dir, self.network_name())
    }

    /// Per-wallet sync target, in seconds: `CANARY_SYNC_INTERVAL`, or a
    /// network default when it is absent or invalid.
    pub fn sync_interval(&self) -> u64 {
        self.sync_interval
            .unwrap_or_else(|| self.network_default_sync_interval())
    }

    /// Get network-appropriate sync interval defaults
    fn network_default_sync_interval(&self) -> u64 {
        match self.network {
            NetworkConfig::Regtest => 30,  // 30s for regtest (fast local network)
            NetworkConfig::Testnet => 60,  // 60s for testnet
            NetworkConfig::Mainnet => 300, // 5 minutes for mainnet (conservative default)
        }
    }

    // Helper methods for tests
    #[cfg(test)]
    pub fn wallet_dir_path(&self) -> String {
        format!("database/{}/wallets", self.network_name())
    }

    #[cfg(test)]
    pub fn metadata_db_path(&self) -> String {
        format!("database/{}/metadata.sqlite", self.network_name())
    }

    /// Create an `AppConfig` for testing purposes.
    /// This allows external tests to construct `AppConfig` with all required fields.
    pub fn new_for_test(
        network: NetworkConfig,
        electrum_url: Option<String>,
        bind_address: String,
        data_dir: String,
        frontend_url: Option<String>,
        jwt_secret: Option<String>,
    ) -> Self {
        let jwt_secret = jwt_secret.unwrap_or_else(|| "test-self-hosted-jwt-secret".to_string());

        Self {
            network,
            electrum_url,
            bind_address,
            data_dir,
            frontend_url,
            frontend_urls: Vec::new(),
            jwt_secret: Some(SecretString::new(jwt_secret)),
            self_hosted_admin_password: Some(SecretString::new("test-self-hosted-password")),
            tx_explorers: Vec::new(),
            ntfy_servers: Vec::new(),
            ntfy_fallback_url: "https://ntfy.sh".to_string(),
            managed_ntfy_access_token: None,
            sync_interval: None,
            trusted_proxy_ips: HashSet::new(),
            telegram_bot_token: None,
            nostr_socks_proxy: None,
            system_locale: SystemLocale::default(),
        }
    }

    /// Set tx explorers on a test config (builder pattern)
    #[must_use]
    pub fn with_tx_explorers(mut self, tx_explorers: Vec<TxExplorerConfig>) -> Self {
        self.tx_explorers = tx_explorers;
        self
    }

    /// Add alternate browser URLs to a test configuration.
    #[must_use]
    pub fn with_frontend_urls(mut self, frontend_urls: Vec<String>) -> Self {
        self.frontend_urls = frontend_urls;
        self
    }

    /// Set ntfy servers on a test config (builder pattern)
    #[must_use]
    pub fn with_ntfy_servers(mut self, ntfy_servers: Vec<NtfyServerConfig>) -> Self {
        self.ntfy_servers = ntfy_servers;
        self
    }

    /// Set ntfy fallback URL on a test config (builder pattern)
    #[must_use]
    pub fn with_ntfy_fallback_url(mut self, ntfy_fallback_url: &str) -> Self {
        self.ntfy_fallback_url = ntfy_fallback_url.to_string();
        self
    }

    /// Set package-managed ntfy access token on a test config (builder pattern)
    #[must_use]
    pub fn with_managed_ntfy_access_token(mut self, token: &str) -> Self {
        self.managed_ntfy_access_token = Some(ManagedNtfyAccessToken(token.to_string()));
        self
    }

    /// Set the self-hosted admin password on a test config.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_self_hosted_admin_password(mut self, password: &str) -> Self {
        self.self_hosted_admin_password = Some(SecretString::new(password));
        self
    }

    /// Set the Telegram fallback bot token on a test config.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_telegram_bot_token(mut self, token: &str) -> Self {
        self.telegram_bot_token = Some(SecretString::new(token));
        self
    }
}
