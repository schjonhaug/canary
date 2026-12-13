//! Application configuration handler

use crate::config::{AppConfig, NtfyServerConfig, TxExplorerConfig};
use axum::{extract::State, response::Json};
use serde::Serialize;
use std::sync::Arc;

#[derive(Serialize)]
pub struct ConfigResponse {
    tx_explorers: Vec<TxExplorerConfig>,
    default_tx_explorer_id: String,
    ntfy_servers: Vec<NtfyServerConfig>,
    default_ntfy_server_id: String,
}

/// GET /api/config - Returns public application configuration.
/// Detected ntfy URLs are returned so the frontend can select local integrations,
/// but browser-facing links still hide Docker-internal hostnames.
pub async fn get_config(State(config): State<Arc<AppConfig>>) -> Json<ConfigResponse> {
    let tx_explorers = config.tx_explorers().to_vec();
    let default_tx_explorer_id = if tx_explorers.len() == 1 {
        tx_explorers[0].id.clone()
    } else {
        "mempool-space".to_string()
    };

    Json(ConfigResponse {
        tx_explorers,
        default_tx_explorer_id,
        ntfy_servers: config.ntfy_servers().to_vec(),
        default_ntfy_server_id: config.default_ntfy_server_id(),
    })
}
