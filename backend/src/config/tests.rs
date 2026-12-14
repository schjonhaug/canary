use super::load::{AppConfigArgs, Env, check_canary_mode};
use super::*;
use crate::ntfy_provider::NtfyAuth;
use std::collections::HashMap;

#[test]
fn test_network_config_parsing() {
    assert!(matches!(
        "regtest".parse::<NetworkConfig>().unwrap(),
        NetworkConfig::Regtest
    ));
    assert!(matches!(
        "testnet".parse::<NetworkConfig>().unwrap(),
        NetworkConfig::Testnet
    ));
    assert!(matches!(
        "mainnet".parse::<NetworkConfig>().unwrap(),
        NetworkConfig::Mainnet
    ));
    assert!("invalid".parse::<NetworkConfig>().is_err());
}

#[test]
fn test_default_electrum_urls() {
    assert_eq!(
        NetworkConfig::Regtest.default_electrum_url(),
        "tcp://127.0.0.1:50001"
    );
    assert_eq!(
        NetworkConfig::Testnet.default_electrum_url(),
        "ssl://electrum.blockstream.info:60002"
    );
    assert_eq!(
        NetworkConfig::Mainnet.default_electrum_url(),
        "ssl://electrum.blockstream.info:50002"
    );
}

#[test]
fn frontend_origins_accepts_only_http_urls_with_hosts() {
    let config = AppConfig::new_for_test(
        NetworkConfig::Regtest,
        None,
        "127.0.0.1:3000".to_string(),
        "./database".to_string(),
        Some("https://canary.example/settings".to_string()),
        None,
    );
    assert_eq!(
        config.frontend_origins(),
        vec!["https://canary.example".to_string()]
    );

    for frontend_url in ["file:///tmp/canary", "data:text/html,canary", "https://"] {
        let config = AppConfig::new_for_test(
            NetworkConfig::Regtest,
            None,
            "127.0.0.1:3000".to_string(),
            "./database".to_string(),
            Some(frontend_url.to_string()),
            None,
        );
        assert!(config.frontend_origins().is_empty(), "{frontend_url}");
    }
}

#[test]
fn frontend_origins_include_canonical_and_additional_urls() {
    let config = AppConfig::new_for_test(
        NetworkConfig::Regtest,
        None,
        "127.0.0.1:3000".to_string(),
        "./database".to_string(),
        Some("https://canary.local:443/settings".to_string()),
        None,
    )
    .with_frontend_urls(vec![
        "http://192.168.1.10:3001/wallets".to_string(),
        "https://canary.local/settings".to_string(),
        "file:///tmp/canary".to_string(),
    ]);

    assert_eq!(
        config.frontend_origins(),
        vec![
            "https://canary.local".to_string(),
            "http://192.168.1.10:3001".to_string(),
        ]
    );
}

#[test]
fn test_bdk_network_conversion() {
    assert_eq!(NetworkConfig::Regtest.to_bdk_network(), Network::Regtest);
    assert_eq!(NetworkConfig::Testnet.to_bdk_network(), Network::Testnet);
    assert_eq!(NetworkConfig::Mainnet.to_bdk_network(), Network::Bitcoin);
}

fn test_config(network: NetworkConfig) -> AppConfig {
    AppConfig {
        self_hosted_admin_password: Some(SecretString::new("self-hosted-password")),
        ..AppConfig::new_for_test(
            network,
            None,
            "127.0.0.1:3000".to_string(),
            "./database".to_string(),
            Some("http://localhost:3001".to_string()),
            Some("test-self-hosted-jwt-secret".to_string()),
        )
    }
}

fn test_config_with_data_dir(network: NetworkConfig, data_dir: &str) -> AppConfig {
    AppConfig {
        data_dir: data_dir.to_string(),
        ..test_config(network)
    }
}

fn self_hosted_env() -> HashMap<&'static str, &'static str> {
    HashMap::from([
        ("JWT_SECRET", "test-jwt-secret"),
        ("CANARY_SELF_HOSTED_ADMIN_PASSWORD", "test-admin-password"),
    ])
}

fn args(network: NetworkConfig) -> AppConfigArgs {
    AppConfigArgs {
        network: Some(network),
        electrum_url: None,
        bind_address: Some("127.0.0.1:3000".to_string()),
        data_dir: Some("./database".to_string()),
    }
}

#[test]
fn test_network_specific_paths() {
    // Test regtest paths
    let config = test_config(NetworkConfig::Regtest);
    assert_eq!(config.wallet_dir_path(), "database/regtest/wallets");
    assert_eq!(
        config.metadata_db_path(),
        "database/regtest/metadata.sqlite"
    );

    // Test testnet paths
    let config = test_config(NetworkConfig::Testnet);
    assert_eq!(config.wallet_dir_path(), "database/testnet/wallets");
    assert_eq!(
        config.metadata_db_path(),
        "database/testnet/metadata.sqlite"
    );

    // Test mainnet paths
    let config = test_config(NetworkConfig::Mainnet);
    assert_eq!(config.wallet_dir_path(), "database/mainnet/wallets");
    assert_eq!(
        config.metadata_db_path(),
        "database/mainnet/metadata.sqlite"
    );
}

#[test]
fn test_effective_paths() {
    // Test with relative paths (local development)
    let config = test_config(NetworkConfig::Regtest);
    assert_eq!(config.effective_wallet_dir(), "./database/regtest/wallets");
    assert_eq!(
        config.effective_metadata_db(),
        "./database/regtest/metadata.sqlite"
    );

    // Test with absolute paths (Docker/Umbrel)
    let config = test_config_with_data_dir(NetworkConfig::Mainnet, "/app/data");
    assert_eq!(config.effective_wallet_dir(), "/app/data/mainnet/wallets");
    assert_eq!(
        config.effective_metadata_db(),
        "/app/data/mainnet/metadata.sqlite"
    );
}

#[test]
fn test_network_database_isolation() {
    let networks = vec![
        NetworkConfig::Regtest,
        NetworkConfig::Testnet,
        NetworkConfig::Mainnet,
    ];

    let mut wallet_paths = Vec::new();
    let mut metadata_paths = Vec::new();

    for network in networks {
        let config = test_config(network);

        let wallet_path = config.wallet_dir_path();
        let metadata_path = config.metadata_db_path();

        // Ensure no duplicate paths
        assert!(
            !wallet_paths.contains(&wallet_path),
            "Wallet path '{wallet_path}' is not unique"
        );
        assert!(
            !metadata_paths.contains(&metadata_path),
            "Metadata path '{metadata_path}' is not unique"
        );

        wallet_paths.push(wallet_path);
        metadata_paths.push(metadata_path);
    }

    // Verify all paths are different
    assert_eq!(wallet_paths.len(), 3);
    assert_eq!(metadata_paths.len(), 3);

    // Verify expected paths
    assert!(wallet_paths.contains(&"database/regtest/wallets".to_string()));
    assert!(wallet_paths.contains(&"database/testnet/wallets".to_string()));
    assert!(wallet_paths.contains(&"database/mainnet/wallets".to_string()));

    assert!(metadata_paths.contains(&"database/regtest/metadata.sqlite".to_string()));
    assert!(metadata_paths.contains(&"database/testnet/metadata.sqlite".to_string()));
    assert!(metadata_paths.contains(&"database/mainnet/metadata.sqlite".to_string()));
}

#[test]
fn test_network_electrum_url_defaults() {
    let regtest_config = test_config(NetworkConfig::Regtest);
    assert_eq!(regtest_config.electrum_url(), "tcp://127.0.0.1:50001");

    let testnet_config = test_config(NetworkConfig::Testnet);
    assert_eq!(
        testnet_config.electrum_url(),
        "ssl://electrum.blockstream.info:60002"
    );

    let mainnet_config = test_config(NetworkConfig::Mainnet);
    assert_eq!(
        mainnet_config.electrum_url(),
        "ssl://electrum.blockstream.info:50002"
    );
}

#[test]
fn test_sync_interval_override() {
    let config = AppConfig {
        sync_interval: Some(42),
        ..test_config(NetworkConfig::Mainnet)
    };
    assert_eq!(config.sync_interval(), 42);

    let mut env = self_hosted_env();
    env.insert("CANARY_SYNC_INTERVAL", "42");
    let config = AppConfig::load_from(args(NetworkConfig::Mainnet), &env).unwrap();
    assert_eq!(config.sync_interval(), 42);
}

#[test]
fn test_sync_interval_network_defaults() {
    let regtest_config = test_config(NetworkConfig::Regtest);
    assert_eq!(regtest_config.sync_interval(), 30);

    let mainnet_config = test_config(NetworkConfig::Mainnet);
    assert_eq!(mainnet_config.sync_interval(), 300);

    let mut env = self_hosted_env();
    env.insert("CANARY_SYNC_INTERVAL", "soon");
    let invalid = AppConfig::load_from(args(NetworkConfig::Mainnet), &env).unwrap();
    assert_eq!(invalid.sync_interval(), 300);
}

#[test]
fn test_custom_electrum_url_override() {
    let config = AppConfig {
        electrum_url: Some("ssl://custom.electrum.server:50002".to_string()),
        ..test_config(NetworkConfig::Mainnet)
    };
    assert_eq!(config.electrum_url(), "ssl://custom.electrum.server:50002");
}

#[test]
fn test_canary_mode_accepts_unset_and_self_hosted_and_rejects_cloud_or_invalid() {
    assert!(check_canary_mode(None).is_ok());
    assert!(check_canary_mode(Some("")).is_ok());
    assert!(check_canary_mode(Some("   ")).is_ok());
    assert!(check_canary_mode(Some("self-hosted")).is_ok());
    assert!(check_canary_mode(Some("Self-Hosted")).is_ok());

    let cloud_err = check_canary_mode(Some("cloud")).unwrap_err().to_string();
    assert!(cloud_err.contains("CANARY_MODE=cloud is no longer supported"));

    let cloud_upper_err = check_canary_mode(Some("CLOUD")).unwrap_err().to_string();
    assert!(cloud_upper_err.contains("CANARY_MODE=cloud is no longer supported"));

    let invalid_err = check_canary_mode(Some("hosted")).unwrap_err().to_string();
    assert!(invalid_err.contains("Invalid CANARY_MODE"));

    let mut env = self_hosted_env();
    env.insert("CANARY_MODE", "cloud");
    let load_err = AppConfig::load_from(args(NetworkConfig::Regtest), &env)
        .unwrap_err()
        .to_string();
    assert!(load_err.contains("CANARY_MODE=cloud is no longer supported"));
}

#[test]
fn test_detected_ntfy_server_becomes_default() {
    let config = test_config(NetworkConfig::Regtest).with_ntfy_servers(vec![
        NtfyServerConfig::new(
            "umbrel-ntfy",
            "ntfy",
            Some("http://ntfy_app_1/".to_string()),
            Some("umbrel"),
        )
        .unwrap(),
    ]);

    assert_eq!(config.default_ntfy_server_id(), "umbrel-ntfy");
    assert_eq!(config.ntfy_server_url(), "http://ntfy_app_1");
    assert_eq!(config.ntfy_servers()[0].platform.as_deref(), Some("umbrel"));
    assert!(config.is_detected_ntfy_server_url("http://ntfy_app_1/"));
    assert!(config.is_detected_ntfy_server_url(" http://ntfy_app_1/"));
    assert!(!config.is_detected_ntfy_server_url("https://ntfy.sh"));
}

#[test]
fn test_load_detects_umbrel_ntfy_url() {
    let mut env = self_hosted_env();
    env.insert("CANARY_MODE", "self-hosted");
    env.insert("CANARY_UMBREL_NTFY_URL", "http://ntfy_app_1/");

    let config = AppConfig::load_from(args(NetworkConfig::Regtest), &env).unwrap();

    assert_eq!(config.default_ntfy_server_id(), "umbrel-ntfy");
    assert_eq!(config.ntfy_server_url(), "http://ntfy_app_1");
    assert_eq!(config.ntfy_servers().len(), 1);
    assert_eq!(config.ntfy_servers()[0].platform.as_deref(), Some("umbrel"));
}

#[test]
fn test_load_detects_startos_managed_ntfy_defaults() {
    let mut env = self_hosted_env();
    env.extend([
        ("CANARY_NTFY_SERVER_URL", "http://ntfy.startos/"),
        ("CANARY_NTFY_TOKEN", " tk_test "),
        ("CANARY_NTFY_TOPIC", "canary"),
    ]);

    let config = AppConfig::load_from(args(NetworkConfig::Mainnet), &env)
        .expect("self-hosted config should load");

    assert_eq!(config.default_ntfy_server_id(), STARTOS_NTFY_SERVER_ID);
    assert_eq!(config.ntfy_server_url(), "http://ntfy.startos");
    assert_eq!(config.ntfy_servers().len(), 1);
    assert_eq!(
        config.ntfy_servers()[0].platform.as_deref(),
        Some("startos")
    );
    assert_eq!(
        config.ntfy_servers()[0].default_topic.as_deref(),
        Some("canary")
    );
    assert!(config.ntfy_servers()[0].managed_auth);
    assert_eq!(
        config
            .managed_ntfy_access_token_for_url("http://ntfy.startos", None)
            .as_deref(),
        Some("tk_test")
    );
    assert_eq!(
        config
            .managed_ntfy_access_token_for_url("http://ntfy.startos", Some("http://ntfy.startos")),
        None
    );
    assert_eq!(
        config.managed_ntfy_access_token_for_url("https://ntfy.sh", None),
        None
    );
}

#[test]
fn test_load_ignores_startos_ntfy_token_without_server_url() {
    let mut env = self_hosted_env();
    env.extend([
        ("CANARY_NTFY_TOKEN", "tk_without_url"),
        ("CANARY_NTFY_TOPIC", "canary"),
    ]);

    let config = AppConfig::load_from(args(NetworkConfig::Mainnet), &env)
        .expect("self-hosted config should load");

    assert_eq!(config.default_ntfy_server_id(), PUBLIC_NTFY_SERVER_ID);
    assert_eq!(config.ntfy_server_url(), "https://ntfy.sh");
    assert!(config.ntfy_servers().is_empty());
    assert_eq!(
        config.managed_ntfy_access_token_for_url("http://ntfy.startos", None),
        None
    );
}

#[test]
fn test_load_ignores_invalid_startos_ntfy_topic() {
    let mut env = self_hosted_env();
    env.extend([
        ("CANARY_NTFY_SERVER_URL", "http://ntfy.startos/"),
        ("CANARY_NTFY_TOKEN", "tk_test"),
        ("CANARY_NTFY_TOPIC", "canary/topic"),
    ]);

    let config = AppConfig::load_from(args(NetworkConfig::Mainnet), &env)
        .expect("self-hosted config should load");

    assert_eq!(config.default_ntfy_server_id(), STARTOS_NTFY_SERVER_ID);
    assert_eq!(config.ntfy_servers().len(), 1);
    assert_eq!(config.ntfy_servers()[0].default_topic, None);
    assert!(config.ntfy_servers()[0].managed_auth);
}

#[test]
fn test_load_registers_startos_ntfy_url_without_managed_auth() {
    let mut env = self_hosted_env();
    env.extend([
        ("CANARY_NTFY_SERVER_URL", "http://ntfy.startos/"),
        ("CANARY_NTFY_TOPIC", "canary"),
    ]);

    let config = AppConfig::load_from(args(NetworkConfig::Mainnet), &env)
        .expect("self-hosted config should load");

    assert_eq!(config.default_ntfy_server_id(), STARTOS_NTFY_SERVER_ID);
    assert_eq!(config.ntfy_servers().len(), 1);
    assert_eq!(config.ntfy_servers()[0].base_url, "http://ntfy.startos");
    assert_eq!(
        config.ntfy_servers()[0].default_topic.as_deref(),
        Some("canary")
    );
    assert!(!config.ntfy_servers()[0].managed_auth);
    assert_eq!(
        config.managed_ntfy_access_token_for_url("http://ntfy.startos", None),
        None
    );
}

#[test]
fn test_load_does_not_guess_default_when_multiple_local_ntfy_servers_exist() {
    let mut env = self_hosted_env();
    env.extend([
        ("CANARY_NTFY_SERVER_URL", "http://ntfy.startos/"),
        ("CANARY_NTFY_TOKEN", "tk_test"),
        ("CANARY_NTFY_TOPIC", "canary"),
        ("CANARY_UMBREL_NTFY_URL", "http://ntfy_app_1/"),
    ]);

    let config = AppConfig::load_from(args(NetworkConfig::Mainnet), &env)
        .expect("self-hosted config should load");

    assert_eq!(config.default_ntfy_server_id(), PUBLIC_NTFY_SERVER_ID);
    assert_eq!(config.ntfy_server_url(), "https://ntfy.sh");
    assert_eq!(config.ntfy_servers().len(), 2);
    assert_eq!(config.ntfy_servers()[0].id, STARTOS_NTFY_SERVER_ID);
    assert_eq!(config.ntfy_servers()[1].id, UMBREL_NTFY_SERVER_ID);
    assert_eq!(
        config
            .managed_ntfy_access_token_for_url("http://ntfy.startos", None)
            .as_deref(),
        Some("tk_test")
    );
}

#[test]
fn test_detected_umbrel_ntfy_url_takes_precedence_over_fallback_env() {
    let mut env = self_hosted_env();
    env.extend([
        ("CANARY_UMBREL_NTFY_URL", "http://ntfy_app_1"),
        ("NTFY_SERVER_URL", "https://ntfy.example.com"),
    ]);

    let config = AppConfig::load_from(args(NetworkConfig::Mainnet), &env)
        .expect("self-hosted config should load");

    assert_eq!(config.ntfy_server_url(), "http://ntfy_app_1");
    assert_eq!(config.default_ntfy_server_id(), UMBREL_NTFY_SERVER_ID);
}

#[test]
fn test_tx_explorer_url_list_env_validates_and_deduplicates_urls() {
    let env = HashMap::from([(
        "CANARY_MEMPOOL_URLS",
        " https://example-node.local:52127/ , not-a-url, https://example-node.local:52127, https://203.0.113.10:52127 ",
    )]);

    assert_eq!(
        Env(&env).url_list("CANARY_MEMPOOL_URLS"),
        vec![
            "https://example-node.local:52127".to_string(),
            "https://203.0.113.10:52127".to_string()
        ]
    );
}

#[test]
fn test_load_detects_tx_explorer_url_lists() {
    let mut env = self_hosted_env();
    env.extend([
        ("CANARY_MEMPOOL_URL", "https://example-node.local:52127"),
        (
            "CANARY_MEMPOOL_URLS",
            "https://example-node.local:52127,https://203.0.113.10:52127",
        ),
        (
            "CANARY_BTC_RPC_EXPLORER_URLS",
            "https://example-node.local:49389,https://203.0.113.10:49389",
        ),
        ("CANARY_TX_EXPLORER_PLATFORM", "startos"),
    ]);

    let config = AppConfig::load_from(args(NetworkConfig::Mainnet), &env)
        .expect("self-hosted config should load");

    assert_eq!(config.tx_explorers().len(), 2);
    assert_eq!(config.tx_explorers()[0].id, "mempool");
    assert_eq!(
        config.tx_explorers()[0].base_url,
        Some("https://example-node.local:52127".to_string())
    );
    assert_eq!(
        config.tx_explorers()[0].base_urls,
        vec![
            "https://example-node.local:52127".to_string(),
            "https://203.0.113.10:52127".to_string(),
        ]
    );
    assert_eq!(config.tx_explorers()[1].id, "btc-rpc-explorer");
    assert_eq!(
        config.tx_explorers()[0].platform.as_deref(),
        Some("startos")
    );
    assert_eq!(
        config.tx_explorers()[1].platform.as_deref(),
        Some("startos")
    );
    assert_eq!(
        config.tx_explorers()[1].base_urls,
        vec![
            "https://example-node.local:49389".to_string(),
            "https://203.0.113.10:49389".to_string(),
        ]
    );
}

#[test]
fn test_tx_explorer_config_rejects_blank_base_url() {
    assert!(
        TxExplorerConfig::new(
            "mempool",
            "Mempool",
            Some("   ".to_string()),
            &[],
            None,
            Some("umbrel"),
        )
        .is_none()
    );
}

#[test]
fn test_tx_explorer_config_ignores_blank_platform() {
    let config = TxExplorerConfig::new(
        "mempool",
        "Mempool",
        Some("http://umbrel.local:3006".to_string()),
        &[],
        None,
        Some("   "),
    )
    .unwrap();

    assert_eq!(config.platform, None);
}

#[test]
fn test_ntfy_server_config_rejects_blank_url() {
    assert!(
        NtfyServerConfig::new(
            "umbrel-ntfy",
            "ntfy",
            Some("   ".to_string()),
            Some("umbrel")
        )
        .is_none()
    );
}

#[test]
fn test_ntfy_fallback_url_env_validates_configured_url() {
    let url = |value| Env(&HashMap::from([("NTFY_SERVER_URL", value)])).url("NTFY_SERVER_URL");

    assert!(url("   ").is_none());
    assert!(url("ntfy.example.com").is_none());
    assert_eq!(
        url(" https://ntfy.example.com/ ").as_deref(),
        Some("https://ntfy.example.com")
    );
}

#[test]
fn test_ntfy_server_url_falls_back_to_env_without_detected_local() {
    let config =
        test_config(NetworkConfig::Regtest).with_ntfy_fallback_url("https://ntfy.example.com");

    assert_eq!(config.default_ntfy_server_id(), "ntfy-sh");
    assert_eq!(config.ntfy_server_url(), "https://ntfy.example.com");
}

#[test]
fn test_detected_ntfy_server_takes_precedence_over_fallback_url() {
    let config = test_config(NetworkConfig::Regtest)
        .with_ntfy_fallback_url("https://ntfy.example.com")
        .with_ntfy_servers(vec![
            NtfyServerConfig::new(
                "umbrel-ntfy",
                "ntfy",
                Some("http://ntfy_app_1".to_string()),
                Some("umbrel"),
            )
            .unwrap(),
        ]);

    assert_eq!(config.ntfy_server_url(), "http://ntfy_app_1");
}

#[test]
fn test_ntfy_auth_only_allowed_for_matching_saved_or_detected_url() {
    let config = test_config(NetworkConfig::Regtest).with_ntfy_servers(vec![
        NtfyServerConfig::new(
            "umbrel-ntfy",
            "ntfy",
            Some("http://ntfy_app_1".to_string()),
            Some("umbrel"),
        )
        .unwrap(),
    ]);

    assert!(config.should_use_ntfy_auth_for_url(
        "https://ntfy.example.com/",
        Some(" https://ntfy.example.com ")
    ));
    assert!(config.should_use_ntfy_auth_for_url("http://ntfy_app_1", None));
    assert!(
        !config.should_use_ntfy_auth_for_url("https://ntfy.sh", Some("https://ntfy.example.com"))
    );
    assert!(!config.should_use_ntfy_auth_for_url("https://ntfy.sh", Some("")));
}

#[test]
fn test_migrated_detected_ntfy_preference_remains_trusted() {
    let config = test_config(NetworkConfig::Regtest).with_ntfy_servers(vec![
        NtfyServerConfig::new(
            "umbrel-ntfy",
            "ntfy",
            Some("http://ntfy_app_1".to_string()),
            Some("umbrel"),
        )
        .unwrap(),
    ]);

    assert!(config.should_trust_ntfy_server_url("http://ntfy_app_1", Some("http://ntfy_app_1")));
    assert!(config.should_trust_ntfy_server_url(" http://ntfy_app_1/ ", Some("http://ntfy_app_1")));
    assert!(config.should_trust_ntfy_server_url("http://ntfy_app_1", None));
    assert!(
        !config
            .should_trust_ntfy_server_url("http://ntfy_app_1", Some("http://another-private-host"))
    );
    assert!(!config.should_trust_ntfy_server_url(
        "http://another-private-host",
        Some("http://another-private-host")
    ));
    assert!(!config.should_trust_ntfy_server_url(
        "https://ntfy.example.com",
        Some("https://ntfy.example.com")
    ));
}

#[test]
fn test_with_managed_ntfy_auth_only_fills_empty_auth_for_managed_server() {
    let config = test_config(NetworkConfig::Mainnet)
        .with_ntfy_servers(vec![
            NtfyServerConfig::new_with_defaults(
                STARTOS_NTFY_SERVER_ID,
                "ntfy",
                Some("http://ntfy.startos".to_string()),
                Some("startos"),
                Some("canary".to_string()),
                true,
            )
            .unwrap(),
        ])
        .with_managed_ntfy_access_token("tk_managed");

    match config.with_managed_ntfy_auth(NtfyAuth::None, "http://ntfy.startos", None) {
        NtfyAuth::AccessToken(token) => assert_eq!(token, "tk_managed"),
        other => panic!("expected managed access token, got {other:?}"),
    }

    match config.with_managed_ntfy_auth(
        NtfyAuth::AccessToken("tk_user".to_string()),
        "http://ntfy.startos",
        None,
    ) {
        NtfyAuth::AccessToken(token) => assert_eq!(token, "tk_user"),
        other => panic!("expected user access token, got {other:?}"),
    }

    assert!(matches!(
        config.with_managed_ntfy_auth(NtfyAuth::None, "https://ntfy.sh", None),
        NtfyAuth::None
    ));
    assert!(matches!(
        config.with_managed_ntfy_auth(
            NtfyAuth::None,
            "http://ntfy.startos",
            Some("http://ntfy.startos")
        ),
        NtfyAuth::None
    ));
}

#[test]
fn test_get_jwt_secret() {
    let config = test_config(NetworkConfig::Regtest);
    assert_eq!(
        config.get_jwt_secret().unwrap(),
        "test-self-hosted-jwt-secret"
    );
}

#[test]
fn test_get_self_hosted_admin_password() {
    let config = test_config(NetworkConfig::Regtest);
    assert_eq!(
        config.get_self_hosted_admin_password().unwrap(),
        "self-hosted-password"
    );
}

#[test]
fn test_get_jwt_secret_rejects_blank_secret() {
    let config = AppConfig {
        jwt_secret: Some(SecretString::new("   ")),
        ..test_config(NetworkConfig::Regtest)
    };

    assert_eq!(
        config.get_jwt_secret().unwrap_err(),
        "JWT_SECRET required for self-hosted mode - check your .env file"
    );
}

#[test]
fn test_get_self_hosted_admin_password_rejects_blank_password() {
    let config = AppConfig {
        self_hosted_admin_password: Some(SecretString::new("   ")),
        ..test_config(NetworkConfig::Regtest)
    };

    assert_eq!(
        config.get_self_hosted_admin_password().unwrap_err(),
        "CANARY_SELF_HOSTED_ADMIN_PASSWORD required for self-hosted mode - check your .env file"
    );
}

#[test]
fn load_reads_runtime_settings_once() {
    let mut env = self_hosted_env();
    env.extend([
        ("CANARY_TRUSTED_PROXY_IPS", "10.0.0.1, not-an-ip,::1"),
        ("TELEGRAM_BOT_TOKEN", "  "),
        ("LANG", "nb_NO.UTF-8"),
    ]);

    let config = AppConfig::load_from(args(NetworkConfig::Mainnet), &env).unwrap();

    assert_eq!(
        config.trusted_proxy_ips(),
        &HashSet::from(["10.0.0.1".parse().unwrap(), "::1".parse().unwrap()])
    );
    assert_eq!(config.telegram_bot_token(), None);
    assert_eq!(config.nostr_socks_proxy(), None);
    assert_eq!(
        config.system_locale().currency_locale(),
        Some("nb_NO.UTF-8")
    );
}

#[test]
fn load_uses_defaults_for_unset_optional_settings() {
    let config = AppConfig::load_from(args(NetworkConfig::Regtest), &self_hosted_env()).unwrap();

    assert!(config.trusted_proxy_ips().is_empty());
    assert!(config.telegram_bot_token().is_none());
    assert!(config.nostr_socks_proxy().is_none());
    assert_eq!(config.system_locale(), &SystemLocale::default());
}

#[test]
fn load_reads_telegram_token_trimmed_and_locale_fallback() {
    let mut env = self_hosted_env();
    env.extend([
        ("TELEGRAM_BOT_TOKEN", " 123:abc "),
        ("LC_ALL", "de_DE.UTF-8"),
    ]);

    let config = AppConfig::load_from(args(NetworkConfig::Regtest), &env).unwrap();

    assert_eq!(config.telegram_bot_token(), Some("123:abc"));
    assert_eq!(
        config.system_locale().currency_locale(),
        Some("de_DE.UTF-8")
    );
    assert_eq!(config.system_locale().language_locale(), None);
}

#[test]
fn load_rejects_invalid_nostr_socks_proxy() {
    let mut env = self_hosted_env();
    env.insert("CANARY_NOSTR_SOCKS_PROXY", "example.com:9050");

    let error = AppConfig::load_from(args(NetworkConfig::Regtest), &env).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("Invalid CANARY_NOSTR_SOCKS_PROXY")
    );

    env.insert("CANARY_NOSTR_SOCKS_PROXY", "socks5h://127.0.0.1:9050");
    let config = AppConfig::load_from(args(NetworkConfig::Regtest), &env).unwrap();
    assert_eq!(
        config.nostr_socks_proxy(),
        Some("127.0.0.1:9050".parse().unwrap())
    );
}

#[test]
fn validate_required_config_requires_http_frontend_origin() {
    let missing_origin = AppConfig {
        frontend_url: None,
        frontend_urls: Vec::new(),
        ..test_config(NetworkConfig::Mainnet)
    };
    let error = missing_origin.validate_required_config().unwrap_err();
    assert!(error.contains("FRONTEND_URL"));

    assert!(
        test_config(NetworkConfig::Mainnet)
            .validate_required_config()
            .is_ok()
    );
}
