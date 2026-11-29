//! The license the actor admits sessions under (§12; ADR 0163, ADR 0173).
//!
//! Owns a [`LicenseClient`], keeps a snapshot of its status for the UI to
//! read without waiting on the broker, and every time that may have changed
//! tells the actor the plan and hands it the token — which the actor checks
//! itself and shows the other side of each session — and, where this machine
//! has a session host (ADR 0169), hands that host the same license delegated
//! to its own identity, so the logon screen and the sessions it hosts know
//! the plan too and the one machine takes one seat.

use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use ed25519_dalek::SigningKey;
use lumepeer_core::constants::LICENSE_CHECK_INTERVAL_SECS;
use lumepeer_runtime::license_client::{
    HttpBroker, LicenseClient, LicenseConfig, LicenseError, LicenseStatus,
};
use lumepeer_runtime::network::{ActorError, ActorHandle};

use crate::host_panel::HostPanel;

/// The client behind a lock, and what it last reported.
#[derive(Debug)]
pub struct License {
    client: Mutex<LicenseClient>,
    snapshot: RwLock<LicenseStatus>,
    /// The token as of the snapshot, empty for none: read without waiting on
    /// a check that holds the client.
    proof: RwLock<Vec<u8>>,
    /// The proof last handed out, so an unchanged one is not handed out again.
    shown: Mutex<Option<Vec<u8>>>,
}

impl License {
    /// Loads the cached token from the app's data directory, if it can be
    /// resolved, for the device whose node key is `device`; otherwise the
    /// install runs on Free for this run.
    pub fn load(app: &tauri::AppHandle, device: SigningKey) -> Arc<Self> {
        use tauri::Manager as _;

        let dir = match app.path().app_local_data_dir() {
            Ok(dir) => Some(dir.join("license")),
            Err(error) => {
                tracing::warn!(%error, "cannot resolve the app data directory; a license will not persist");
                None
            }
        };
        let config = LicenseConfig::from_env();
        if !config.is_configured() {
            tracing::info!("licensing is not configured in this build; running on the free plan");
        }
        let broker = config
            .broker_url
            .clone()
            .map(|url| Box::new(HttpBroker::new(url)) as Box<_>);
        let mut client = LicenseClient::load(&config, broker, dir, device, now_secs());
        let snapshot = client.status(now_secs());
        let proof = client.proof(now_secs()).unwrap_or_default();
        Arc::new(Self {
            client: Mutex::new(client),
            snapshot: RwLock::new(snapshot),
            proof: RwLock::new(proof),
            shown: Mutex::new(None),
        })
    }

    /// What the license last reported. Never waits on the broker.
    pub fn snapshot(&self) -> LicenseStatus {
        self.snapshot
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Activates `account_key`. Blocks on the broker.
    ///
    /// # Errors
    /// Whatever [`LicenseClient::activate`] says.
    pub fn activate(&self, account_key: &str) -> Result<LicenseStatus, LicenseError> {
        self.with_client(|client, now| client.activate(account_key, now))
    }

    /// Returns this device to Free. Blocks on the broker.
    ///
    /// # Errors
    /// Whatever [`LicenseClient::deactivate`] says.
    pub fn deactivate(&self) -> Result<LicenseStatus, LicenseError> {
        self.with_client(LicenseClient::deactivate)
    }

    /// One check. Blocks on the broker.
    fn tick(&self) -> LicenseStatus {
        self.with_client(|client, now| Ok::<_, LicenseError>(client.tick(now)))
            .unwrap_or_else(|_| self.snapshot())
    }

    /// The token while it is honoured; empty when there is none. Never waits
    /// on the broker.
    fn proof(&self) -> Vec<u8> {
        self.proof
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn with_client<T>(
        &self,
        f: impl FnOnce(&mut LicenseClient, u64) -> Result<T, LicenseError>,
    ) -> Result<T, LicenseError> {
        let mut client = self.client.lock().unwrap_or_else(PoisonError::into_inner);
        let now = now_secs();
        let result = f(&mut client, now);
        *self
            .snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner) = client.status(now);
        *self.proof.write().unwrap_or_else(PoisonError::into_inner) =
            client.proof(now).unwrap_or_default();
        result
    }
}

/// Puts what the license now says in force: the plan and the token in this
/// process's actor, and the delegated token in this machine's session host,
/// if it has one (ADR 0173).
///
/// # Errors
/// [`ActorError::ChannelClosed`] if the actor is gone.
pub async fn apply(
    license: &Arc<License>,
    network: &ActorHandle,
    panel: Option<&Arc<HostPanel>>,
    status: &LicenseStatus,
) -> Result<(), ActorError> {
    network.set_plan(status.plan).await?;
    let proof = license.proof();
    if !network.set_license(proof.clone()).await? {
        tracing::warn!("the actor did not honour this device's license");
    }
    let changed = {
        let mut shown = license.shown.lock().unwrap_or_else(PoisonError::into_inner);
        let changed = shown.as_ref() != Some(&proof);
        *shown = Some(proof.clone());
        changed
    };
    if let Some(panel) = panel {
        share_with_session_host(network, panel, proof.is_empty()).await?;
    }
    // The Linux sign-in screen reads an enrolled copy of this account's
    // keystore, which now holds the proof: refresh it if it is this
    // account's (ADR 0151, ADR 0173).
    #[cfg(target_os = "linux")]
    if changed {
        let _ =
            tokio::task::spawn_blocking(crate::commands::host_logon_screen_unless_declined).await;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = changed;
    Ok(())
}

/// Hands the session host this device's license, delegated to the host's own
/// identity, or that there is none (ADR 0169, ADR 0173). Every check, not
/// only on a change: the host restarts each time it closes its endpoint, and
/// the delegation it holds ages with the token.
async fn share_with_session_host(
    network: &ActorHandle,
    panel: &Arc<HostPanel>,
    none: bool,
) -> Result<(), ActorError> {
    let ask = Arc::clone(panel);
    let host = tokio::task::spawn_blocking(move || ask.snapshot())
        .await
        .ok()
        .flatten()
        .and_then(|snapshot| snapshot.node_key)
        .and_then(|hex| data_encoding::HEXLOWER.decode(hex.as_bytes()).ok())
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        .and_then(|bytes| iroh::PublicKey::from_bytes(&bytes).ok());
    let Some(host) = host else {
        return Ok(());
    };
    let proof = if none {
        Vec::new()
    } else {
        network.license_proof_for(host).await?.unwrap_or_default()
    };
    let tell = Arc::clone(panel);
    let shown = tokio::task::spawn_blocking(move || tell.license(proof)).await;
    if !matches!(shown, Ok(Ok(()))) {
        tracing::warn!("the session host did not take this device's license");
    }
    Ok(())
}

/// Puts the license in force now — the first check runs in the background at
/// start — then checks it again [`LICENSE_CHECK_INTERVAL_SECS`] apart, five
/// times a day, for as long as the runtime runs (ADR 0173).
pub fn spawn_checks(
    runtime: &tokio::runtime::Runtime,
    license: Arc<License>,
    network: ActorHandle,
    panel: Option<Arc<HostPanel>>,
) {
    runtime.spawn(async move {
        // What is cached is in force at once, before the broker answers.
        let cached = license.snapshot();
        if apply(&license, &network, panel.as_ref(), &cached)
            .await
            .is_err()
        {
            return;
        }
        let mut interval = tokio::time::interval(Duration::from_secs(LICENSE_CHECK_INTERVAL_SECS));
        loop {
            interval.tick().await;
            let round = Arc::clone(&license);
            let status = match tokio::task::spawn_blocking(move || round.tick()).await {
                Ok(status) => status,
                Err(error) => {
                    tracing::warn!(%error, "license check task failed");
                    license.snapshot()
                }
            };
            if apply(&license, &network, panel.as_ref(), &status)
                .await
                .is_err()
            {
                return;
            }
        }
    });
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}
