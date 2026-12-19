//! Spending paths of a descriptor wallet, with the coin status of each
//! timelocked path from the latest sync, and the wallet's timelock reminder
//! settings.

use super::error::{ApiError, ApiResult, OrInternal};
use crate::api::AppServicesState;
use crate::extractors::{AuthenticatedUser, require_non_demo};
use crate::handlers::helpers::{verify_wallet_access, verify_wallet_read_access};
use crate::metadata::{TimelockPathStatus, TimelockReminderSettings, WalletType};
use crate::models::UpdateTimelockRemindersRequest;
use crate::sync::is_watched_timelock_path;
use crate::utils::current_unix_timestamp;
use crate::wallet::spending_paths::{
    Opening, SpendingPath, SpendingPathError, Timelock, spending_paths,
};
use axum::{
    extract::{Path, State},
    response::Json,
};
use serde::Serialize;

/// Whether the wallet's spending paths could be listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SpendingPathsStatus {
    /// The wallet has at least one timelocked path; `paths` lists them all.
    Ok,
    /// The policy has too many spending conditions to list.
    TooComplex,
    /// No timelocked path: nothing to show.
    None,
}

/// One way to spend from the wallet.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct SpendingPathResponse {
    pub id: String,
    /// Who must sign, keys shown by master fingerprint.
    pub signers: String,
    pub fingerprints: Vec<String>,
    pub min_signatures: Option<usize>,
    /// Every timelock that must pass before this path can spend, a relative
    /// one first. Empty for a path usable at any time.
    pub timelocks: Vec<Timelock>,
    /// Whether timelock reminders cover this path.
    pub reminders: bool,
    pub coins_open: usize,
    pub coins_waiting: usize,
    pub coins_unconfirmed: usize,
    /// First block of the earliest waiting coin's opening, when the timelock
    /// it waits for counts blocks.
    pub next_opening_height: Option<u32>,
    /// When the earliest waiting coin's path opens. For a time-based
    /// timelock, the time the chain's median time past has to reach;
    /// otherwise estimated from the latest block.
    pub next_opening_unix: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct SpendingPathsResponse {
    pub status: SpendingPathsStatus,
    pub paths: Vec<SpendingPathResponse>,
    pub reminders: TimelockReminderSettings,
    /// Whether a sync has counted the wallet's coins on these paths yet.
    pub coins_counted: bool,
}

/// Lists a wallet's spending paths when it has a timelocked one.
pub(crate) async fn get_wallet_spending_paths(
    AuthenticatedUser(user): AuthenticatedUser,
    Path(checksum): Path<String>,
    State(app_services): State<AppServicesState>,
) -> ApiResult<Json<SpendingPathsResponse>> {
    let wallet =
        verify_wallet_read_access(&app_services, &user, &checksum, "Database error").await?;
    let metadata_db = &app_services.metadata_db;
    let reminders = metadata_db
        .get_timelock_reminder_settings(&wallet.checksum)
        .await
        .or_internal("Failed to get timelock reminder settings")?;

    let (status, paths) = if wallet.wallet_type == WalletType::Descriptor {
        match spending_paths(&wallet.descriptor) {
            Ok(paths) if paths.iter().any(SpendingPath::is_timelocked) => {
                (SpendingPathsStatus::Ok, paths)
            }
            Err(SpendingPathError::TooComplex) => (SpendingPathsStatus::TooComplex, Vec::new()),
            Ok(_) | Err(_) => (SpendingPathsStatus::None, Vec::new()),
        }
    } else {
        (SpendingPathsStatus::None, Vec::new())
    };

    let counted = if paths.is_empty() {
        None
    } else {
        metadata_db
            .get_timelock_path_status(&wallet.checksum)
            .await
            .or_internal("Failed to get timelock path status")?
    };
    // The latest block and the wall clock, to date height-based openings.
    let now = match metadata_db
        .get_current_block_header()
        .await
        .or_internal("Failed to get block header")?
    {
        Some(tip) => Some((
            tip.height,
            current_unix_timestamp().or_internal("Failed to get timestamp")?,
        )),
        None => None,
    };

    let paths = paths
        .into_iter()
        .map(|path| path_response(path, counted.as_deref().unwrap_or_default(), now))
        .collect();
    Ok(Json(SpendingPathsResponse {
        status,
        paths,
        reminders,
        coins_counted: counted.is_some(),
    }))
}

fn path_response(
    path: SpendingPath,
    counted: &[TimelockPathStatus],
    now: Option<(u32, u64)>,
) -> SpendingPathResponse {
    let status = counted.iter().find(|status| status.path_id == path.id);
    let next_opening_height = status.and_then(|status| status.next_opening_height);
    let next_opening_unix = status
        .and_then(|status| status.next_opening_unix)
        .or_else(|| {
            let height = next_opening_height?;
            let (tip_height, now_unix) = now?;
            Some(Opening::Height { height }.estimated_unix_time(tip_height, now_unix))
        });
    SpendingPathResponse {
        reminders: is_watched_timelock_path(&path),
        coins_open: status.map_or(0, |status| status.coins_open),
        coins_waiting: status.map_or(0, |status| status.coins_waiting),
        coins_unconfirmed: status.map_or(0, |status| status.coins_unconfirmed),
        next_opening_height,
        next_opening_unix,
        id: path.id,
        signers: path.signers,
        fingerprints: path.fingerprints,
        min_signatures: path.min_signatures,
        timelocks: path.timelocks,
    }
}

/// Saves a wallet's timelock reminder switch and lead times.
pub(crate) async fn update_timelock_reminders(
    AuthenticatedUser(user): AuthenticatedUser,
    Path(checksum): Path<String>,
    State(app_services): State<AppServicesState>,
    Json(payload): Json<UpdateTimelockRemindersRequest>,
) -> ApiResult<Json<TimelockReminderSettings>> {
    require_non_demo(&user)?;
    let wallet = verify_wallet_access(&app_services, &user, &checksum, "Database error").await?;
    let settings = TimelockReminderSettings::normalized(payload.enabled, &payload.lead_days)
        .ok_or_else(|| {
            ApiError::bad_request(
                "invalid_timelock_reminder_lead_days",
                "Enter up to 5 values from 1 to 365 days",
            )
        })?;
    app_services
        .metadata_db
        .set_timelock_reminder_settings(&wallet.checksum, &settings)
        .await
        .or_internal("Failed to save timelock reminder settings")?;
    Ok(Json(settings))
}
