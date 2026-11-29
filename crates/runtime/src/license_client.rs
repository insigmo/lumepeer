//! Client half of licensing (design doc §12, ADR 0163, ADR 0173).
//!
//! An install with no token runs on [`Plan::Free`]: nothing to expire,
//! nothing to refresh, no network traffic at all. A token comes from the
//! broker once, against the account key the buyer was given, and names this
//! device's node ID — its endpoint's public key. From then on every check
//! refreshes it, the request signed with that same key, so nothing on disk
//! but the token says who this device is (ADR 0173). Whatever goes wrong with
//! a token — the license ended, the device was removed, offline past the
//! grace, clock rolled back — the install falls back to Free; it never stops
//! working.
//!
//! Every call that talks to the broker blocks: callers run it off the async
//! runtime.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ed25519_dalek::{Signer as _, SigningKey, VerifyingKey};
use lumepeer_core::license::{
    LicenseDecision, LicenseGuard, LicenseToken, Plan, broker_request_message, expiry_warning_due,
};
use rand::Rng as _;
use serde::Deserialize;

/// Environment variable naming the broker's base URL, read at run time first
/// and at build time second.
pub const BROKER_URL_ENV: &str = "LUMEPEER_BROKER_URL";
/// Environment variable carrying the hex of the broker's Ed25519 public key.
pub const BROKER_PUBLIC_KEY_ENV: &str = "LUMEPEER_BROKER_PUBLIC_KEY";

/// File the current token is kept in, base32 as the broker sends it.
const TOKEN_FILE: &str = "license.token";
/// File the nearest expiry warning already shown is kept in: the license's
/// end and the days of the warning, so each is shown once (ADR 0173).
const NOTICE_FILE: &str = "expiry-notice";
/// File kept once a license has ended here, holding when: what the app says
/// instead of a bare "free plan" (ADR 0173).
const ENDED_FILE: &str = "ended";
/// Broker codes that say the request, not the license, was refused: a clock
/// too far off to sign a fresh request with. The token stays, as offline.
const CLOCK_CODES: [&str; 2] = ["STALE_REQUEST", "BAD_SIGNATURE"];
/// Upper bound on any one broker request.
const BROKER_TIMEOUT: Duration = Duration::from_secs(10);

/// Where the broker is and which key it signs with.
#[derive(Debug, Clone, Default)]
pub struct LicenseConfig {
    /// Base URL, without a trailing slash.
    pub broker_url: Option<String>,
    /// Key every token must verify against.
    pub verifying_key: Option<VerifyingKey>,
}

impl LicenseConfig {
    /// Reads both values from the environment, falling back to what the build
    /// was given. A build with neither has licensing switched off: it runs on
    /// Free and says activation is unavailable.
    #[must_use]
    pub fn from_env() -> Self {
        let read = |name: &str, built: Option<&'static str>| {
            std::env::var(name)
                .ok()
                .or_else(|| built.map(str::to_owned))
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let broker_url = read(BROKER_URL_ENV, option_env!("LUMEPEER_BROKER_URL"))
            .map(|url| url.trim_end_matches('/').to_owned());
        let verifying_key = read(
            BROKER_PUBLIC_KEY_ENV,
            option_env!("LUMEPEER_BROKER_PUBLIC_KEY"),
        )
        .and_then(|hex| parse_public_key(&hex));
        Self {
            broker_url,
            verifying_key,
        }
    }

    /// Whether activation can work at all in this build.
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        self.broker_url.is_some() && self.verifying_key.is_some()
    }
}

fn parse_public_key(hex: &str) -> Option<VerifyingKey> {
    let bytes = data_encoding::HEXLOWER_PERMISSIVE
        .decode(hex.as_bytes())
        .ok()?;
    let bytes: [u8; 32] = bytes.try_into().ok()?;
    VerifyingKey::from_bytes(&bytes).ok()
}

/// Why a license operation failed. Every message is safe for the UI: no
/// token bytes, no account key (§15).
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum LicenseError {
    /// This build has no broker URL or no broker key.
    #[error("licensing is not configured in this build")]
    NotConfigured,
    /// The broker answered and said no.
    #[error("{message}")]
    Rejected {
        /// Stable code from the broker, e.g. `NO_ACTIVE_LICENSE` or
        /// `DEVICE_LIMIT` (ADR 0173).
        code: String,
        /// The broker's message.
        message: String,
    },
    /// The broker could not be reached.
    #[error("the license server is unreachable")]
    Unreachable,
    /// The broker sent a token that does not verify or is not for this device.
    #[error("the license server sent an invalid token")]
    InvalidToken,
    /// The token could not be written to or removed from disk.
    #[error("the license could not be saved on this device")]
    Storage,
}

/// One broker request signed with this device's node key (ADR 0173): who
/// asks, when, and the signature over both and the route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedRequest {
    /// The node ID, lowercase hex.
    pub node_id: String,
    /// Unix seconds the request was signed at.
    pub timestamp: u64,
    /// The Ed25519 signature over [`broker_request_message`], lowercase hex.
    pub signature: String,
}

impl SignedRequest {
    /// Signs a request to `path` at `now` with `key`.
    #[must_use]
    pub fn sign(key: &SigningKey, path: &str, now: u64) -> Self {
        let node_id = key.verifying_key().to_bytes();
        let signature = key.sign(&broker_request_message(path, &node_id, now));
        Self {
            node_id: data_encoding::HEXLOWER.encode(&node_id),
            timestamp: now,
            signature: data_encoding::HEXLOWER.encode(&signature.to_bytes()),
        }
    }

    fn json(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut body = serde_json::Map::new();
        body.insert("node_id".to_owned(), self.node_id.clone().into());
        body.insert("timestamp".to_owned(), self.timestamp.into());
        body.insert("signature".to_owned(), self.signature.clone().into());
        body
    }
}

/// Route of [`BrokerApi::issue`].
pub const ISSUE_PATH: &str = "/v1/license/issue";
/// Route of [`BrokerApi::refresh`].
pub const REFRESH_PATH: &str = "/v1/license/refresh";
/// Route of [`BrokerApi::revoke`].
pub const REVOKE_PATH: &str = "/v1/license/revoke";

/// The three broker calls the client makes (§12.2; ADR 0173). A trait so the
/// tests can stand in for the broker without a server.
pub trait BrokerApi: Send {
    /// `/v1/license/issue`: a token for the signing device from the account's
    /// license, or `DEVICE_LIMIT` when its devices are all taken.
    ///
    /// # Errors
    /// [`LicenseError::Rejected`] or [`LicenseError::Unreachable`].
    fn issue(
        &self,
        account_id: &str,
        request: &SignedRequest,
        idempotency_key: &str,
    ) -> Result<String, LicenseError>;
    /// `/v1/license/refresh`: a fresh token for a device that holds a seat.
    ///
    /// # Errors
    /// [`LicenseError::Rejected`] or [`LicenseError::Unreachable`].
    fn refresh(&self, request: &SignedRequest) -> Result<String, LicenseError>;
    /// `/v1/license/revoke`: gives this device's seat back.
    ///
    /// # Errors
    /// [`LicenseError::Rejected`] or [`LicenseError::Unreachable`].
    fn revoke(&self, request: &SignedRequest) -> Result<(), LicenseError>;
}

/// The broker over HTTPS.
#[derive(Debug)]
pub struct HttpBroker {
    base: String,
    agent: ureq::Agent,
}

impl HttpBroker {
    /// A client for the broker at `base`.
    #[must_use]
    pub fn new(base: String) -> Self {
        let agent = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .timeout_global(Some(BROKER_TIMEOUT))
                // Error statuses carry a JSON body worth reading.
                .http_status_as_error(false)
                .build(),
        );
        Self { base, agent }
    }

    fn post(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, LicenseError> {
        let mut response = self
            .agent
            .post(&format!("{}{path}", self.base))
            .send_json(body)
            .map_err(|error| {
                tracing::warn!(%error, path, "license server request failed");
                LicenseError::Unreachable
            })?;
        let status = response.status();
        let value = response
            .body_mut()
            .read_json::<serde_json::Value>()
            .unwrap_or(serde_json::Value::Null);
        if status.is_success() {
            return Ok(value);
        }
        let text = |key: &str| {
            value
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        Err(LicenseError::Rejected {
            code: text("code").unwrap_or_else(|| status.as_u16().to_string()),
            message: text("message").unwrap_or_else(|| "the license server refused".to_owned()),
        })
    }
}

#[derive(Deserialize)]
struct TokenBody {
    token: String,
}

fn token_from(value: serde_json::Value) -> Result<String, LicenseError> {
    serde_json::from_value::<TokenBody>(value)
        .map(|body| body.token)
        .map_err(|_| LicenseError::InvalidToken)
}

impl BrokerApi for HttpBroker {
    fn issue(
        &self,
        account_id: &str,
        request: &SignedRequest,
        idempotency_key: &str,
    ) -> Result<String, LicenseError> {
        let mut body = request.json();
        body.insert("account_id".to_owned(), account_id.into());
        body.insert("idempotency_key".to_owned(), idempotency_key.into());
        token_from(self.post(ISSUE_PATH, &body.into())?)
    }

    fn refresh(&self, request: &SignedRequest) -> Result<String, LicenseError> {
        token_from(self.post(REFRESH_PATH, &request.json().into())?)
    }

    fn revoke(&self, request: &SignedRequest) -> Result<(), LicenseError> {
        self.post(REVOKE_PATH, &request.json().into()).map(|_| ())
    }
}

/// What the UI is told about the license.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseStatus {
    /// Plan sessions run under right now.
    pub plan: Plan,
    /// Whether a paid token is held and honoured.
    pub licensed: bool,
    /// Seconds left on the token, when one is honoured.
    pub seconds_left: Option<u64>,
    /// A token is held but the last check failed.
    pub offline: bool,
    /// While offline and still licensed: until when (Unix seconds) the
    /// license works with no check (ADR 0173).
    pub offline_until: Option<u64>,
    /// When the license itself ends (Unix seconds), while one is held.
    pub license_expires_at: Option<u64>,
    /// The days-before-the-end warning due now, once per threshold
    /// (`LICENSE_EXPIRY_WARN_DAYS`; ADR 0173).
    pub expiry_warning_days: Option<u64>,
    /// When the license that was here ended (Unix seconds), while this device
    /// is on the free plan because of it (ADR 0173).
    pub ended_at: Option<u64>,
    /// Why a held token is not honoured, or why it was dropped.
    pub reason: Option<String>,
    /// Whether this build can activate a license at all.
    pub activation_available: bool,
}

/// The client: this device's node key, the cached token and the guard
/// deciding what it allows.
pub struct LicenseClient {
    key: Option<VerifyingKey>,
    broker: Option<Box<dyn BrokerApi>>,
    dir: Option<PathBuf>,
    /// This device's node key: what a token names and what signs each
    /// request (ADR 0173). Never written anywhere by this client.
    device: SigningKey,
    guard: LicenseGuard,
    /// The token as the broker sent it, decoded: what the actor is shown.
    token_bytes: Option<Vec<u8>>,
    /// Last broker contact succeeded.
    online: bool,
    /// Why the last token was dropped, until a new one arrives.
    dropped: Option<String>,
    /// When the license that was here ended, if that is why there is none.
    ended_at: Option<u64>,
    /// The expiry warning the last check found due.
    warning: Option<u64>,
}

impl std::fmt::Debug for LicenseClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LicenseClient")
            .field("dir", &self.dir)
            .field("online", &self.online)
            .finish_non_exhaustive()
    }
}

impl LicenseClient {
    /// Loads any cached token from `dir` for the device whose node key is
    /// `device`. `dir` of `None` keeps everything in memory: the install then
    /// runs on Free and an activation lasts until the process exits.
    #[must_use]
    pub fn load(
        config: &LicenseConfig,
        broker: Option<Box<dyn BrokerApi>>,
        dir: Option<PathBuf>,
        device: SigningKey,
        now: u64,
    ) -> Self {
        let node_id = device.verifying_key().to_bytes();
        let token = match (dir.as_deref(), config.verifying_key.as_ref()) {
            (Some(dir), Some(key)) => std::fs::read_to_string(dir.join(TOKEN_FILE))
                .ok()
                .and_then(|text| verify(text.trim(), key, &node_id).ok()),
            _ => None,
        };
        if let Some((token, _)) = token.as_ref() {
            tracing::info!(plan = token.plan.as_str(), "cached license token loaded");
        }
        let ended_at = dir
            .as_deref()
            .and_then(|dir| read_file(dir, ENDED_FILE))
            .and_then(|text| text.parse().ok());
        let (token, token_bytes) = token.unzip();
        Self {
            key: config.verifying_key,
            broker,
            dir,
            device,
            guard: LicenseGuard::new(token, now),
            token_bytes,
            online: false,
            dropped: None,
            ended_at,
            warning: None,
        }
    }

    /// Activates `account_key` on this device.
    ///
    /// # Errors
    /// [`LicenseError::NotConfigured`] in a build without a broker; otherwise
    /// whatever the broker or the token check said — `DEVICE_LIMIT` when the
    /// license's devices are all taken (ADR 0173). On error the current state
    /// is left as it was.
    pub fn activate(&mut self, account_key: &str, now: u64) -> Result<LicenseStatus, LicenseError> {
        let (broker, key) = self.configured()?;
        let request = SignedRequest::sign(&self.device, ISSUE_PATH, now);
        let token_text = broker.issue(account_key.trim(), &request, &random_hex())?;
        let (token, bytes) = verify(&token_text, key, &self.node_id())?;
        self.store(&token_text)?;
        tracing::info!(plan = token.plan.as_str(), "license activated");
        self.accept(token, bytes, now);
        self.set_ended(None);
        Ok(self.status(now))
    }

    /// Gives the seat back and returns this device to Free.
    ///
    /// The revoke is best effort: a broker that cannot be reached keeps the
    /// seat until the license's owner removes the device by hand.
    ///
    /// # Errors
    /// [`LicenseError::Storage`] if the cached token cannot be removed.
    pub fn deactivate(&mut self, now: u64) -> Result<LicenseStatus, LicenseError> {
        if self.guard.token().is_some()
            && let Some(broker) = self.broker.as_deref()
            && let Err(error) = broker.revoke(&SignedRequest::sign(&self.device, REVOKE_PATH, now))
        {
            tracing::warn!(%error, "license revoke did not reach the server");
        }
        self.forget()?;
        self.dropped = None;
        self.set_ended(None);
        Ok(self.status(now))
    }

    /// One check (ADR 0173): a fresh token, which also says the seat is
    /// still this device's and the license still runs. Does nothing on Free.
    pub fn tick(&mut self, now: u64) -> LicenseStatus {
        if self.guard.token().is_none() {
            return self.status(now);
        }
        let Ok((broker, key)) = self.configured() else {
            return self.status(now);
        };
        let request = SignedRequest::sign(&self.device, REFRESH_PATH, now);
        let fresh = broker
            .refresh(&request)
            .and_then(|text| verify(&text, key, &self.node_id()).map(|token| (text, token)));
        match fresh {
            Ok((text, (token, bytes))) => {
                if let Err(error) = self.store(&text) {
                    tracing::warn!(%error, "cannot save the refreshed license token");
                }
                self.accept(token, bytes, now);
            }
            Err(LicenseError::Rejected { code, message })
                if !CLOCK_CODES.contains(&code.as_str()) =>
            {
                tracing::warn!(%code, %message, "license check refused; back to the free plan");
                let ended = self
                    .guard
                    .token()
                    .map(|token| token.license_expires_at)
                    .filter(|end| *end <= now);
                if let Err(error) = self.forget() {
                    tracing::warn!(%error, "cannot remove the cached license token");
                }
                self.online = true;
                self.dropped = Some(message);
                if ended.is_some() {
                    self.set_ended(ended);
                }
            }
            Err(error) => {
                tracing::info!(%error, "license check failed; the license works offline for now");
                self.online = false;
            }
        }
        self.status(now)
    }

    /// The token, as the actor checks it and shows it to the other side of a
    /// session (ADR 0173); `None` unless it is honoured at `now`.
    pub fn proof(&mut self, now: u64) -> Option<Vec<u8>> {
        if !self.status(now).licensed {
            return None;
        }
        self.token_bytes.clone()
    }

    /// Current state, evaluated at `now`.
    pub fn status(&mut self, now: u64) -> LicenseStatus {
        let decision = self.guard.evaluate(now);
        let token = self.guard.token();
        let has_token = token.is_some();
        let license_end = token.map(|token| token.license_expires_at);
        let (licensed, seconds_left, reason) = match &decision {
            LicenseDecision::Allow { seconds_left, .. } if has_token => (true, *seconds_left, None),
            LicenseDecision::Allow { .. } => (false, None, self.dropped.clone()),
            LicenseDecision::DenyNewSession { reason, .. } | LicenseDecision::Deny { reason } => {
                (false, None, Some((*reason).to_owned()))
            }
        };
        let offline = has_token && !self.online;
        // A held token whose license is over says so even before a check
        // could tell this device (ADR 0173).
        let ended_at = self
            .ended_at
            .or_else(|| license_end.filter(|end| *end <= now && !licensed));
        LicenseStatus {
            plan: decision.plan_in_force(),
            licensed,
            seconds_left,
            offline,
            offline_until: (offline && licensed)
                .then(|| self.guard.honoured_until())
                .flatten(),
            license_expires_at: license_end.filter(|_| licensed),
            expiry_warning_days: self.warning.filter(|_| licensed),
            ended_at,
            reason,
            activation_available: self.broker.is_some() && self.key.is_some(),
        }
    }

    fn node_id(&self) -> [u8; 32] {
        self.device.verifying_key().to_bytes()
    }

    fn configured(&self) -> Result<(&dyn BrokerApi, &VerifyingKey), LicenseError> {
        match (self.broker.as_deref(), self.key.as_ref()) {
            (Some(broker), Some(key)) => Ok((broker, key)),
            _ => Err(LicenseError::NotConfigured),
        }
    }

    /// Takes a token the broker just sent, and the expiry warning it makes
    /// due, if any.
    fn accept(&mut self, token: LicenseToken, bytes: Vec<u8>, now: u64) {
        let end = token.license_expires_at;
        self.guard.on_online_check(Some(token), now);
        self.token_bytes = Some(bytes);
        self.online = true;
        self.dropped = None;
        let shown = self.dir.as_deref().and_then(|dir| shown_notice(dir, end));
        self.warning = expiry_warning_due(end, now, shown);
        if let (Some(days), Some(dir)) = (self.warning, self.dir.as_deref())
            && let Err(error) = write_file(dir, NOTICE_FILE, &format!("{end} {days}"))
        {
            tracing::warn!(%error, "cannot keep which license warning was shown");
        }
    }

    /// Records, or clears, that the license here has ended.
    fn set_ended(&mut self, ended_at: Option<u64>) {
        self.ended_at = ended_at;
        let Some(dir) = self.dir.as_deref() else {
            return;
        };
        let result = match ended_at {
            Some(at) => write_file(dir, ENDED_FILE, &at.to_string()),
            None => match std::fs::remove_file(dir.join(ENDED_FILE)) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            },
        };
        if let Err(error) = result {
            tracing::warn!(%error, "cannot keep whether the license ended");
        }
    }

    fn store(&self, token_text: &str) -> Result<(), LicenseError> {
        match self.dir.as_deref() {
            Some(dir) => write_file(dir, TOKEN_FILE, token_text).map_err(|error| {
                tracing::warn!(%error, "cannot save the license token");
                LicenseError::Storage
            }),
            None => Ok(()),
        }
    }

    fn forget(&mut self) -> Result<(), LicenseError> {
        self.guard = LicenseGuard::new(None, 0);
        self.token_bytes = None;
        self.warning = None;
        match self
            .dir
            .as_deref()
            .map(|dir| std::fs::remove_file(dir.join(TOKEN_FILE)))
        {
            Some(Err(error)) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!(%error, "cannot remove the license token");
                Err(LicenseError::Storage)
            }
            _ => Ok(()),
        }
    }
}

/// Decodes and verifies a base32 token, and checks it names this device's
/// node ID: a token copied from another install is not this device's seat
/// (ADR 0173).
fn verify(
    text: &str,
    key: &VerifyingKey,
    node_id: &[u8; 32],
) -> Result<(LicenseToken, Vec<u8>), LicenseError> {
    let bytes = data_encoding::BASE32_NOPAD
        .decode(text.as_bytes())
        .map_err(|_| LicenseError::InvalidToken)?;
    let token =
        LicenseToken::parse_and_verify(&bytes, key).map_err(|_| LicenseError::InvalidToken)?;
    if token.node_id != *node_id {
        return Err(LicenseError::InvalidToken);
    }
    Ok((token, bytes))
}

/// The nearest warning already shown for a license ending at `end`.
fn shown_notice(dir: &Path, end: u64) -> Option<u64> {
    let text = read_file(dir, NOTICE_FILE)?;
    let (kept_end, days) = text.split_once(' ')?;
    (kept_end.parse::<u64>().ok()? == end)
        .then(|| days.parse().ok())
        .flatten()
}

fn random_hex() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    data_encoding::HEXLOWER.encode(&bytes)
}

fn read_file(dir: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(name))
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn write_file(dir: &Path, name: &str, contents: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(name);
    let partial = dir.join(format!("{name}.partial"));
    std::fs::write(&partial, contents)?;
    std::fs::rename(partial, path)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::{Arc, Mutex};

    use lumepeer_core::constants::LICENSE_OFFLINE_GRACE_SECS;
    use lumepeer_core::license::{TOKEN_VERSION, verify_node_signature};

    use super::*;

    const DAY: u64 = 24 * 60 * 60;

    fn broker_key() -> SigningKey {
        SigningKey::from_bytes(&[5u8; 32])
    }

    fn device() -> SigningKey {
        SigningKey::from_bytes(&[9u8; 32])
    }

    fn config() -> LicenseConfig {
        LicenseConfig {
            broker_url: Some("http://broker.test".to_owned()),
            verifying_key: Some(broker_key().verifying_key()),
        }
    }

    /// What the fake broker answers and what it was asked.
    #[derive(Default)]
    struct Script {
        plan: Option<Plan>,
        /// When the license ends.
        license_end: u64,
        /// What every refresh answers instead of a token.
        refusal: Option<LicenseError>,
        /// What an issue answers instead of a token.
        issue_refusal: Option<LicenseError>,
        refreshes: u32,
        revokes: u32,
        foreign_device: bool,
        /// Every request that was not signed by the node it names.
        forged: u32,
    }

    struct FakeBroker(Arc<Mutex<Script>>);

    impl FakeBroker {
        fn check(script: &mut Script, path: &str, request: &SignedRequest) -> [u8; 32] {
            let node: [u8; 32] = data_encoding::HEXLOWER
                .decode(request.node_id.as_bytes())
                .unwrap()
                .try_into()
                .unwrap();
            let signature = data_encoding::HEXLOWER
                .decode(request.signature.as_bytes())
                .unwrap();
            let message = broker_request_message(path, &node, request.timestamp);
            if !verify_node_signature(&node, &message, &signature) {
                script.forged += 1;
            }
            node
        }

        fn token(script: &Script, node: [u8; 32], now: u64) -> String {
            let node = if script.foreign_device {
                [1u8; 32]
            } else {
                node
            };
            let mut token = LicenseToken {
                version: TOKEN_VERSION,
                key_id: 1,
                license_id: [7u8; 16],
                plan: script.plan.unwrap(),
                node_id: node,
                issued_at: now,
                not_before: now,
                expires_at: (now + LICENSE_OFFLINE_GRACE_SECS).min(script.license_end),
                license_expires_at: script.license_end,
                features: 0,
                payload_hash: [0u8; 32],
                signature: [0u8; 64],
            };
            token.sign(&broker_key());
            data_encoding::BASE32_NOPAD.encode(&token.encode())
        }
    }

    impl BrokerApi for FakeBroker {
        fn issue(
            &self,
            account: &str,
            request: &SignedRequest,
            _: &str,
        ) -> Result<String, LicenseError> {
            let mut script = self.0.lock().unwrap();
            let node = Self::check(&mut script, ISSUE_PATH, request);
            if let Some(refusal) = script.issue_refusal.clone() {
                return Err(refusal);
            }
            match script.plan {
                Some(_) if account == "good-key" => {
                    Ok(Self::token(&script, node, request.timestamp))
                }
                _ => Err(LicenseError::Rejected {
                    code: "NO_ACTIVE_LICENSE".to_owned(),
                    message: "the account has no active license".to_owned(),
                }),
            }
        }

        fn refresh(&self, request: &SignedRequest) -> Result<String, LicenseError> {
            let mut script = self.0.lock().unwrap();
            let node = Self::check(&mut script, REFRESH_PATH, request);
            script.refreshes += 1;
            if let Some(refusal) = script.refusal.clone() {
                return Err(refusal);
            }
            Ok(Self::token(&script, node, request.timestamp))
        }

        fn revoke(&self, request: &SignedRequest) -> Result<(), LicenseError> {
            let mut script = self.0.lock().unwrap();
            Self::check(&mut script, REVOKE_PATH, request);
            script.revokes += 1;
            Ok(())
        }
    }

    fn open_client(dir: Option<PathBuf>, script: &Arc<Mutex<Script>>) -> LicenseClient {
        LicenseClient::load(
            &config(),
            Some(Box::new(FakeBroker(Arc::clone(script)))),
            dir,
            device(),
            0,
        )
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("lumepeer-license-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn pro_script(license_end: u64) -> Arc<Mutex<Script>> {
        Arc::new(Mutex::new(Script {
            plan: Some(Plan::Pro),
            license_end,
            ..Script::default()
        }))
    }

    fn refused(code: &str) -> LicenseError {
        LicenseError::Rejected {
            code: code.to_owned(),
            message: format!("refused: {code}"),
        }
    }

    #[test]
    fn a_fresh_install_is_free_and_never_calls_the_broker() {
        let script = pro_script(400 * DAY);
        let mut client = open_client(None, &script);
        let status = client.tick(1_000);
        assert_eq!(script.lock().unwrap().refreshes, 0);
        assert_eq!(status.plan, Plan::Free);
        assert!(!status.licensed);
        assert!(!status.offline);
        assert!(status.activation_available);
        assert_eq!(client.proof(1_000), None);
    }

    #[test]
    fn a_build_without_a_broker_cannot_activate() {
        let mut client = LicenseClient::load(&LicenseConfig::default(), None, None, device(), 0);
        assert_eq!(
            client.activate("good-key", 0),
            Err(LicenseError::NotConfigured)
        );
        let status = client.status(0);
        assert_eq!(status.plan, Plan::Free);
        assert!(!status.activation_available);
    }

    /// ADR 0173: the token names this device's node ID, nothing else on disk
    /// says who the device is, and every request is signed with that key.
    #[test]
    fn activation_survives_a_restart_and_deactivation_returns_to_free() {
        let dir = temp_dir("restart");
        let script = pro_script(400 * DAY);
        let mut first = open_client(Some(dir.clone()), &script);
        let status = first.activate("good-key", 10).unwrap();
        assert_eq!(status.plan, Plan::Pro);
        assert!(status.licensed);
        assert_eq!(status.license_expires_at, Some(400 * DAY));
        assert_eq!(status.seconds_left, Some(LICENSE_OFFLINE_GRACE_SECS));
        let proof = first.proof(10).unwrap();
        let token = LicenseToken::parse_and_verify(&proof, &broker_key().verifying_key()).unwrap();
        assert_eq!(token.node_id, device().verifying_key().to_bytes());
        assert!(!dir.join("device-id").exists());
        drop(first);

        let mut second = open_client(Some(dir.clone()), &script);
        assert_eq!(second.status(20).plan, Plan::Pro);
        let status = second.deactivate(30).unwrap();
        assert_eq!(status.plan, Plan::Free);
        assert_eq!(script.lock().unwrap().revokes, 1);
        assert_eq!(script.lock().unwrap().forged, 0);
        assert_eq!(
            open_client(Some(dir.clone()), &script).status(40).plan,
            Plan::Free
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A token for this device is no token for another one: the same file
    /// under a different node key loads as Free.
    #[test]
    fn a_token_copied_to_another_device_is_not_honoured_there() {
        let dir = temp_dir("copied");
        let script = pro_script(400 * DAY);
        open_client(Some(dir.clone()), &script)
            .activate("good-key", 10)
            .unwrap();
        let mut other = LicenseClient::load(
            &config(),
            Some(Box::new(FakeBroker(Arc::clone(&script)))),
            Some(dir.clone()),
            SigningKey::from_bytes(&[3u8; 32]),
            20,
        );
        assert_eq!(other.status(20).plan, Plan::Free);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_refused_key_changes_nothing() {
        let script = pro_script(400 * DAY);
        let mut client = open_client(None, &script);
        let error = client.activate("wrong-key", 0).unwrap_err();
        assert!(
            matches!(error, LicenseError::Rejected { ref code, .. } if code == "NO_ACTIVE_LICENSE")
        );
        assert_eq!(client.status(0).plan, Plan::Free);
    }

    /// ADR 0173: a fifth device is refused with a code the app explains, and
    /// nothing changes here.
    #[test]
    fn a_full_license_says_so_by_its_code() {
        let script = pro_script(400 * DAY);
        script.lock().unwrap().issue_refusal = Some(refused("DEVICE_LIMIT"));
        let mut client = open_client(None, &script);
        assert_eq!(client.activate("good-key", 0), Err(refused("DEVICE_LIMIT")));
        assert_eq!(client.status(0).plan, Plan::Free);
    }

    #[test]
    fn a_token_bound_to_another_device_is_refused() {
        let script = pro_script(400 * DAY);
        script.lock().unwrap().foreign_device = true;
        let mut client = open_client(None, &script);
        assert_eq!(
            client.activate("good-key", 0),
            Err(LicenseError::InvalidToken)
        );
        assert_eq!(client.status(0).plan, Plan::Free);
    }

    /// ADR 0173: every check refreshes the token, so it never runs out while
    /// the checks go through.
    #[test]
    fn every_check_refreshes_the_token() {
        let script = pro_script(400 * DAY);
        let mut client = open_client(None, &script);
        client.activate("good-key", 0).unwrap();
        let interval = lumepeer_core::constants::LICENSE_CHECK_INTERVAL_SECS;
        for round in 1..=20 {
            let status = client.tick(round * interval);
            assert!(status.licensed);
            assert!(!status.offline);
            assert_eq!(status.seconds_left, Some(LICENSE_OFFLINE_GRACE_SECS));
        }
        assert_eq!(script.lock().unwrap().refreshes, 20);
        assert_eq!(script.lock().unwrap().forged, 0);
    }

    /// ADR 0173: offline, the license works for three days from the last
    /// successful check and says until when; then the device is on Free.
    #[test]
    fn offline_the_license_works_three_days_from_the_last_check() {
        let script = pro_script(400 * DAY);
        let mut client = open_client(None, &script);
        client.activate("good-key", 0).unwrap();
        client.tick(DAY);
        script.lock().unwrap().refusal = Some(LicenseError::Unreachable);
        let status = client.tick(2 * DAY);
        assert_eq!(status.plan, Plan::Pro);
        assert!(status.offline);
        assert_eq!(status.offline_until, Some(DAY + LICENSE_OFFLINE_GRACE_SECS));
        let status = client.tick(DAY + LICENSE_OFFLINE_GRACE_SECS);
        assert_eq!(status.plan, Plan::Pro);
        let status = client.tick(DAY + LICENSE_OFFLINE_GRACE_SECS + 1);
        assert_eq!(status.plan, Plan::Free);
        assert!(status.offline);
        assert_eq!(status.offline_until, None);
        assert_eq!(client.proof(DAY + LICENSE_OFFLINE_GRACE_SECS + 1), None);

        // A check that goes through again brings it all back.
        script.lock().unwrap().refusal = None;
        let status = client.tick(5 * DAY);
        assert_eq!(status.plan, Plan::Pro);
        assert!(!status.offline);
    }

    /// A clock too far off to sign a fresh request is not a lost license.
    #[test]
    fn a_stale_request_is_offline_not_free() {
        let script = pro_script(400 * DAY);
        let mut client = open_client(None, &script);
        client.activate("good-key", 0).unwrap();
        script.lock().unwrap().refusal = Some(refused("STALE_REQUEST"));
        let status = client.tick(DAY);
        assert_eq!(status.plan, Plan::Pro);
        assert!(status.offline);
    }

    /// ADR 0173: the warnings come at 30, 5 and 1 days before the end, each
    /// once, a restart included.
    #[test]
    fn each_expiry_warning_is_shown_once() {
        let dir = temp_dir("warnings");
        let end = 100 * DAY;
        let script = pro_script(end);
        let mut client = open_client(Some(dir.clone()), &script);
        client.activate("good-key", 0).unwrap();
        assert_eq!(client.tick(60 * DAY).expiry_warning_days, None);
        assert_eq!(client.tick(end - 30 * DAY).expiry_warning_days, Some(30));
        assert_eq!(client.tick(end - 29 * DAY).expiry_warning_days, None);
        drop(client);
        let mut client = open_client(Some(dir.clone()), &script);
        assert_eq!(client.tick(end - 20 * DAY).expiry_warning_days, None);
        assert_eq!(client.tick(end - 5 * DAY).expiry_warning_days, Some(5));
        assert_eq!(client.tick(end - 4 * DAY).expiry_warning_days, None);
        assert_eq!(client.tick(end - DAY + 60).expiry_warning_days, Some(1));
        assert_eq!(client.tick(end - 3_600).expiry_warning_days, None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// ADR 0173: after the license's end the device is on Free, and says the
    /// license ended — across a restart too — until a new one is activated.
    #[test]
    fn an_ended_license_leaves_the_free_plan_and_says_so() {
        let dir = temp_dir("ended");
        let end = 10 * DAY;
        let script = pro_script(end);
        let mut client = open_client(Some(dir.clone()), &script);
        client.activate("good-key", 0).unwrap();
        assert!(client.tick(end - DAY).licensed);
        // Offline across the end: the token runs out with the license.
        script.lock().unwrap().refusal = Some(LicenseError::Unreachable);
        let status = client.tick(end + 1);
        assert_eq!(status.plan, Plan::Free);
        assert_eq!(status.ended_at, Some(end));
        // Back online, the broker says there is no license any more.
        script.lock().unwrap().refusal = Some(refused("NO_ACTIVE_LICENSE"));
        let status = client.tick(end + DAY);
        assert_eq!(status.plan, Plan::Free);
        assert_eq!(status.ended_at, Some(end));
        drop(client);
        let mut client = open_client(Some(dir.clone()), &script);
        assert_eq!(client.status(end + 2 * DAY).ended_at, Some(end));

        script.lock().unwrap().license_end = 400 * DAY;
        let status = client.activate("good-key", end + 3 * DAY).unwrap();
        assert!(status.licensed);
        assert_eq!(status.ended_at, None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A device removed from the license by its owner is on Free at the next
    /// check, not when its token would have run out.
    #[test]
    fn a_removed_device_drops_to_free_at_the_next_check() {
        let dir = temp_dir("removed");
        let script = pro_script(400 * DAY);
        let mut client = open_client(Some(dir.clone()), &script);
        client.activate("good-key", 0).unwrap();
        script.lock().unwrap().refusal = Some(refused("UNKNOWN_DEVICE"));
        let status = client.tick(100);
        assert_eq!(status.plan, Plan::Free);
        assert_eq!(status.reason.as_deref(), Some("refused: UNKNOWN_DEVICE"));
        assert_eq!(status.ended_at, None);
        assert!(!dir.join(TOKEN_FILE).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_public_key_parses_from_hex() {
        let hex = data_encoding::HEXLOWER.encode(broker_key().verifying_key().as_bytes());
        assert_eq!(parse_public_key(&hex), Some(broker_key().verifying_key()));
        assert_eq!(parse_public_key("zz"), None);
    }
}
