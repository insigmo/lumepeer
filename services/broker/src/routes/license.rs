//! `/v1/license/*` (design doc §12.2; ADR 0173).
//!
//! A device is its node ID — its endpoint's Ed25519 public key — and calls as
//! itself: every request carries the node ID, the time, and a signature with
//! that node's key over both and the route. Nothing else stands for the
//! device, so a token or an idempotency key in somebody else's hands cannot
//! be activated, refreshed or given back from another device.
//!
//! A license holds up to `MAX_DEVICES_PER_LICENSE` devices. One more is
//! refused with `DEVICE_LIMIT` and displaces nobody; a seat comes free when
//! its device gives it back (`revoke`) or the account removes it
//! (`devices/remove`, authorized by the account key).
//!
//! Nothing here is an authorization decision about a session: the broker sells
//! entitlement, the host decides who may look at its screen (§2.3, §4).

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use lumepeer_core::constants::{
    LICENSE_OFFLINE_GRACE_SECS, MAX_DEVICES_PER_LICENSE, TRIAL_SESSION_LIMIT_SECS,
};
use lumepeer_core::license::{
    LicenseToken, Plan, TOKEN_VERSION, broker_request_message, request_is_fresh,
    verify_node_signature,
};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::db;

/// How long an issued token stays valid: the offline grace itself
/// (ADR 0173). The client refreshes at every check, so a device that stops
/// checking keeps working for exactly the grace and not a second longer, and
/// a peer that is shown the token honours it no longer either.
pub const TOKEN_LIFETIME_SECS: u64 = LICENSE_OFFLINE_GRACE_SECS;

/// Route of `issue`, as the device signs it.
const ISSUE_PATH: &str = "/v1/license/issue";
/// Route of `heartbeat`.
const HEARTBEAT_PATH: &str = "/v1/license/heartbeat";
/// Route of `revoke`.
const REVOKE_PATH: &str = "/v1/license/revoke";
/// Route of `refresh`.
const REFRESH_PATH: &str = "/v1/license/refresh";

/// Mounts the license routes.
pub fn router() -> Router<AppState> {
    Router::new()
        .route(ISSUE_PATH, post(issue))
        .route(HEARTBEAT_PATH, post(heartbeat))
        .route(REVOKE_PATH, post(revoke))
        .route(REFRESH_PATH, post(refresh))
        .route("/v1/license/devices", post(devices))
        .route("/v1/license/devices/remove", post(remove_device))
}

/// Who calls, when, and the proof: the part every device request carries
/// (ADR 0173).
#[derive(Debug, Deserialize)]
pub struct Signed {
    /// The device's node ID, lowercase hex.
    pub node_id: String,
    /// Unix seconds the request was signed at.
    pub timestamp: u64,
    /// Ed25519 signature with the node's key over the route, the node ID and
    /// the timestamp (`broker_request_message`), lowercase hex.
    pub signature: String,
}

/// Body of `/v1/license/issue`.
#[derive(Debug, Deserialize)]
pub struct IssueRequest {
    /// Account the license belongs to: the key the buyer was given.
    pub account_id: String,
    /// The device asking.
    #[serde(flatten)]
    pub signed: Signed,
    /// Retrying with the same key returns the previously issued token (§12.2).
    pub idempotency_key: String,
}

/// Response carrying a signed license token (§12.1).
#[derive(Debug, Serialize)]
pub struct TokenResponse {
    /// Base32 of the binary token.
    pub token: String,
}

/// Body of `/v1/license/heartbeat`.
#[derive(Debug, Deserialize)]
pub struct HeartbeatRequest {
    /// The device reporting in.
    #[serde(flatten)]
    pub signed: Signed,
    /// Cumulative active session seconds, checked against the trial limit (§12.3).
    pub active_seconds: u64,
}

/// Answer to a heartbeat.
#[derive(Debug, Serialize)]
pub struct HeartbeatResponse {
    /// Whether the device may keep running.
    pub ok: bool,
    /// Reason when it may not; free of secrets (§15).
    pub reason: Option<String>,
}

/// Body of `/v1/license/devices`.
#[derive(Debug, Deserialize)]
pub struct AccountRequest {
    /// The account key.
    pub account_id: String,
}

/// Body of `/v1/license/devices/remove`.
#[derive(Debug, Deserialize)]
pub struct RemoveDeviceRequest {
    /// The account key.
    pub account_id: String,
    /// The device to take off the account's license, lowercase hex.
    pub node_id: String,
}

/// One device on a license, as its owner sees it.
#[derive(Debug, Serialize)]
pub struct DeviceEntry {
    /// Its node ID, lowercase hex.
    pub node_id: String,
    /// Unix seconds it was first activated.
    pub activated_at: u64,
    /// Unix seconds it last checked in, if it has.
    pub last_seen_at: Option<u64>,
}

/// Answer to `/v1/license/devices`.
#[derive(Debug, Serialize)]
pub struct DevicesResponse {
    /// The license's devices, oldest first.
    pub devices: Vec<DeviceEntry>,
    /// How many devices the license holds at most.
    pub limit: usize,
}

/// Error body returned to the client.
#[derive(Debug, Serialize)]
pub struct ErrorResponse {
    /// Stable machine-readable code.
    pub code: &'static str,
    /// Short message, free of secrets and of token bytes (§15).
    pub message: String,
}

type Refusal = (StatusCode, Json<ErrorResponse>);

fn error(status: StatusCode, code: &'static str, message: &str) -> Refusal {
    (
        status,
        Json(ErrorResponse {
            code,
            message: message.to_owned(),
        }),
    )
}

/// The node ID behind a request, once its signature and its time check out
/// (ADR 0173).
fn authenticate(path: &str, signed: &Signed, now: u64) -> Result<[u8; 32], Refusal> {
    let node = parse_node(&signed.node_id)?;
    let signature = data_encoding::HEXLOWER_PERMISSIVE
        .decode(signed.signature.as_bytes())
        .map_err(|_| error(StatusCode::BAD_REQUEST, "MALFORMED", "malformed signature"))?;
    let message = broker_request_message(path, &node, signed.timestamp);
    if !verify_node_signature(&node, &message, &signature) {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "BAD_SIGNATURE",
            "the request is not signed by the device it names",
        ));
    }
    if !request_is_fresh(signed.timestamp, now) {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "STALE_REQUEST",
            "the device clock is too far from the server's",
        ));
    }
    Ok(node)
}

fn parse_node(hex: &str) -> Result<[u8; 32], Refusal> {
    data_encoding::HEXLOWER_PERMISSIVE
        .decode(hex.as_bytes())
        .ok()
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        .ok_or_else(|| error(StatusCode::BAD_REQUEST, "MALFORMED", "malformed node id"))
}

/// The text a node ID is kept under.
fn node_key(node: &[u8; 32]) -> String {
    data_encoding::HEXLOWER.encode(node)
}

fn no_license() -> Refusal {
    error(
        StatusCode::FORBIDDEN,
        "NO_ACTIVE_LICENSE",
        "the account has no active license",
    )
}

fn unknown_device() -> Refusal {
    error(
        StatusCode::NOT_FOUND,
        "UNKNOWN_DEVICE",
        "this device is not on a license",
    )
}

/// Issues a token, or returns the one a previous call with the same
/// `idempotency_key` already issued to the same device (§12.2, §18).
async fn issue(
    State(state): State<AppState>,
    Json(body): Json<IssueRequest>,
) -> Result<(StatusCode, Json<TokenResponse>), Refusal> {
    let now = crate::now_secs();
    let node = authenticate(ISSUE_PATH, &body.signed, now)?;
    let device_id = node_key(&node);

    if let Some((existing, issued_to)) =
        db::token_for_idempotency_key(&state.pool, &body.idempotency_key)
            .await
            .map_err(|e| internal(&e))?
    {
        // Same key, same token, and no second device row (§18) — for the
        // device it was issued to and nobody else (ADR 0173).
        if issued_to != device_id {
            return Err(error(
                StatusCode::CONFLICT,
                "IDEMPOTENCY_CONFLICT",
                "this request was already made by another device",
            ));
        }
        return Ok((
            StatusCode::OK,
            Json(TokenResponse {
                token: encode(&existing),
            }),
        ));
    }

    let Some(license) = db::active_license_for_account(&state.pool, &body.account_id, now)
        .await
        .map_err(|e| internal(&e))?
    else {
        return Err(no_license());
    };

    let bytes = token_for(&state, &license, node, now);
    let seated = db::record_issue(
        &state.pool,
        &license.id,
        &device_id,
        &body.idempotency_key,
        &bytes,
        MAX_DEVICES_PER_LICENSE,
        now,
    )
    .await
    .map_err(|e| internal(&e))?;
    if !seated {
        // Nobody is displaced: the owner frees a seat by removing a device
        // (ADR 0173).
        tracing::info!("refusing a device: the license is on all its devices");
        return Err(error(
            StatusCode::FORBIDDEN,
            "DEVICE_LIMIT",
            &format!(
                "this license is already on {MAX_DEVICES_PER_LICENSE} devices; remove one of them to use it here"
            ),
        ));
    }

    Ok((
        StatusCode::CREATED,
        Json(TokenResponse {
            token: encode(&bytes),
        }),
    ))
}

/// Records liveness and the trial seconds, and answers whether the device may
/// keep running. The app does not call it any more — every check is a
/// refresh (ADR 0173) — but the trial plan's ledger is here (§12.3).
async fn heartbeat(
    State(state): State<AppState>,
    Json(body): Json<HeartbeatRequest>,
) -> Result<Json<HeartbeatResponse>, Refusal> {
    let now = crate::now_secs();
    let device_id = node_key(&authenticate(HEARTBEAT_PATH, &body.signed, now)?);
    let Some(device) = db::device(&state.pool, &device_id)
        .await
        .map_err(|e| internal(&e))?
    else {
        return Err(unknown_device());
    };

    // Trial time only ever grows: a client reporting a smaller number than the
    // ledger already holds does not get its trial back (§12.3).
    let used = device.trial_seconds_used.max(body.active_seconds);
    db::record_heartbeat(&state.pool, &device_id, used, now)
        .await
        .map_err(|e| internal(&e))?;

    let license = db::license(&state.pool, &device.license_id)
        .await
        .map_err(|e| internal(&e))?;
    let refusal = match license {
        None => Some("the license no longer exists"),
        Some(license) if license.revoked_at.is_some() => Some("the license was revoked"),
        Some(license) if license.expires_at < now => Some("the license expired"),
        Some(license)
            if Plan::from_wire_or_trial(license.plan) == Plan::Trial
                && used >= TRIAL_SESSION_LIMIT_SECS =>
        {
            Some("the trial session limit is used up")
        }
        Some(_) => None,
    };
    Ok(Json(HeartbeatResponse {
        ok: refusal.is_none(),
        reason: refusal.map(str::to_owned),
    }))
}

/// Gives the calling device's seat back (ADR 0173). Idempotent: a device
/// that holds none is answered the same.
async fn revoke(
    State(state): State<AppState>,
    Json(body): Json<Signed>,
) -> Result<StatusCode, Refusal> {
    let now = crate::now_secs();
    let device_id = node_key(&authenticate(REVOKE_PATH, &body, now)?);
    if db::remove_device(&state.pool, &device_id)
        .await
        .map_err(|e| internal(&e))?
    {
        tracing::info!("a device gave its seat back");
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Issues a fresh token for a device that holds a seat: the check the app
/// runs at start and five times a day (ADR 0173).
async fn refresh(
    State(state): State<AppState>,
    Json(body): Json<Signed>,
) -> Result<Json<TokenResponse>, Refusal> {
    let now = crate::now_secs();
    let node = authenticate(REFRESH_PATH, &body, now)?;
    let device_id = node_key(&node);
    let Some(device) = db::device(&state.pool, &device_id)
        .await
        .map_err(|e| internal(&e))?
    else {
        return Err(unknown_device());
    };
    let license = db::license(&state.pool, &device.license_id)
        .await
        .map_err(|e| internal(&e))?
        .filter(|license| license.revoked_at.is_none() && license.expires_at >= now)
        .ok_or_else(no_license)?;
    db::record_seen(&state.pool, &device_id, now)
        .await
        .map_err(|e| internal(&e))?;
    Ok(Json(TokenResponse {
        token: encode(&token_for(&state, &license, node, now)),
    }))
}

/// The devices on the account's license, for its owner (ADR 0173).
async fn devices(
    State(state): State<AppState>,
    Json(body): Json<AccountRequest>,
) -> Result<Json<DevicesResponse>, Refusal> {
    let now = crate::now_secs();
    let Some(license) = db::active_license_for_account(&state.pool, &body.account_id, now)
        .await
        .map_err(|e| internal(&e))?
    else {
        return Err(no_license());
    };
    let devices = db::devices_of_license(&state.pool, &license.id)
        .await
        .map_err(|e| internal(&e))?
        .into_iter()
        .map(|device| DeviceEntry {
            node_id: device.id,
            activated_at: device.created_at,
            last_seen_at: device.last_seen_at,
        })
        .collect();
    Ok(Json(DevicesResponse {
        devices,
        limit: MAX_DEVICES_PER_LICENSE,
    }))
}

/// Takes one device off the account's license, which frees its seat
/// (ADR 0173). The device learns it at its next check.
async fn remove_device(
    State(state): State<AppState>,
    Json(body): Json<RemoveDeviceRequest>,
) -> Result<StatusCode, Refusal> {
    let device_id = node_key(&parse_node(&body.node_id)?);
    if db::remove_account_device(&state.pool, &body.account_id, &device_id)
        .await
        .map_err(|e| internal(&e))?
    {
        tracing::info!("an account removed a device from its license");
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(unknown_device())
    }
}

/// A token for `node` from `license`, signed: valid for
/// [`TOKEN_LIFETIME_SECS`] or until the license ends, and carrying that end
/// (ADR 0173).
fn token_for(state: &AppState, license: &db::LicenseView, node: [u8; 32], now: u64) -> Vec<u8> {
    let mut token = LicenseToken {
        version: TOKEN_VERSION,
        key_id: state.key_id,
        license_id: parse_id(&license.id),
        plan: Plan::from_wire_or_trial(license.plan),
        node_id: node,
        issued_at: now,
        not_before: now,
        expires_at: now
            .saturating_add(TOKEN_LIFETIME_SECS)
            .min(license.expires_at),
        license_expires_at: license.expires_at,
        features: 0,
        // Binds the token to the entitlement it was derived from, so a later
        // audit can tell which license row produced it without storing the
        // account identity in the token itself (§15).
        payload_hash: *blake3::hash(license.id.as_bytes()).as_bytes(),
        signature: [0u8; 64],
    };
    token.sign(&state.signing_key);
    token.encode()
}

/// Maps a database failure to a 500 without leaking the query or the path.
fn internal(error: &sqlx::Error) -> Refusal {
    tracing::error!(%error, "broker database failure");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ErrorResponse {
            code: "INTERNAL",
            message: "internal error".to_owned(),
        }),
    )
}

/// Base32 of the binary token, matching the ticket encoding of §7.
fn encode(bytes: &[u8]) -> String {
    data_encoding::BASE32_NOPAD.encode(bytes)
}

/// Derives the 16 byte identifier a token carries from a textual id.
///
/// Hashing keeps the token's fixed layout without putting an
/// account-controlled string into it (§12.1, §15).
fn parse_id(text: &str) -> [u8; 16] {
    let hash = blake3::hash(text.as_bytes());
    let mut out = [0u8; 16];
    out.copy_from_slice(&hash.as_bytes()[..16]);
    out
}
