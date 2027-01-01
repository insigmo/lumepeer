//! Whether this machine keeps to the local network and VPNs (ADR 0195).
//!
//! In the ordinary mode a node may use public servers to be found: a relay,
//! the DHT, Nostr relays, STUN reflectors. In the LAN/VPN-only mode it uses
//! none of them, and reaches and is reached from the local network and from a
//! VPN that is already up.
//!
//! The answer is a file in the account's directory whose presence is the whole
//! of it, like the H.265 switch beside it: it holds across restarts, and the
//! host of the logon screen reads the same directory as the host of the
//! signed-in desktop, so neither goes out while the other stays in.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use lumepeer_core::constants::LAN_UDP_PORT;
use lumepeer_net::{NetError, PeerEndpoint};

/// Says the person asked for the local network and VPNs only.
const LAN_ONLY_FILE: &str = "lan-only";

/// The LAN/VPN-only switch, kept on disk.
#[derive(Debug, Default)]
pub struct NetworkModeSwitch {
    directory: Option<PathBuf>,
    lan_only: AtomicBool,
}

impl NetworkModeSwitch {
    /// The switch kept in `directory`; with `None` it lasts as long as this
    /// process.
    #[must_use]
    pub fn open(directory: Option<PathBuf>) -> Self {
        // A file that cannot be looked at counts as there: going out to public
        // servers against somebody's word is the mistake that matters.
        let lan_only = directory
            .as_ref()
            .is_some_and(|dir| dir.join(LAN_ONLY_FILE).try_exists().unwrap_or(true));
        Self {
            directory,
            lan_only: AtomicBool::new(lan_only),
        }
    }

    /// The switch of a process that is told the answer rather than keeping it.
    #[must_use]
    pub const fn told(lan_only: bool) -> Self {
        Self {
            directory: None,
            lan_only: AtomicBool::new(lan_only),
        }
    }

    /// Whether this machine keeps to the local network and VPNs.
    #[must_use]
    pub fn lan_only(&self) -> bool {
        self.lan_only.load(Ordering::Relaxed)
    }

    /// Turns the mode on or off. `false` when it could not be kept on disk; it
    /// still holds for this run.
    pub fn set(&self, lan_only: bool) -> bool {
        self.lan_only.store(lan_only, Ordering::Relaxed);
        let Some(directory) = &self.directory else {
            return true;
        };
        let path = directory.join(LAN_ONLY_FILE);
        let kept = if lan_only {
            std::fs::create_dir_all(directory).and_then(|()| std::fs::write(&path, []))
        } else {
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        };
        if let Err(error) = &kept {
            tracing::warn!(%error, path = %path.display(), "cannot keep the network mode");
        }
        kept.is_ok()
    }
}

/// How this process binds its endpoint, kept so that a change of mode can bind
/// it again without a restart (ADR 0195).
#[derive(Debug, Clone, Default)]
pub struct EndpointPlan {
    /// The relay the configuration names, for the ordinary mode.
    pub relay_url: Option<String>,
    /// Where the relay measurement of ADR 0098 is kept.
    pub relay_cache: Option<PathBuf>,
    /// The WAN test of ADR 0026: no direct paths. The LAN/VPN-only mode wins.
    pub relay_only: bool,
    /// Whether guests come to this process, which then listens where their
    /// invites say (`LAN_UDP_PORT`).
    pub hosting: bool,
}

impl EndpointPlan {
    /// Binds the endpoint for one mode.
    ///
    /// # Errors
    /// [`NetError::Endpoint`] if binding fails.
    pub async fn bind(
        &self,
        secret_key: iroh::SecretKey,
        lan_only: bool,
    ) -> Result<PeerEndpoint, NetError> {
        if lan_only {
            let port = self.hosting.then_some(LAN_UDP_PORT);
            return Ok(
                PeerEndpoint::bind_lan_only(&lumepeer_net::LUMEPEER, secret_key, port).await?,
            );
        }
        // The environment and the build may name a relay too; the transport
        // reads neither.
        let relay = lumepeer_net::app::relay_url(self.relay_url.as_deref());
        let relay = relay.as_deref();
        let relay_cache = self.relay_cache.clone();
        // Relay-only is a WAN test, never the default: with the IP transports
        // cleared every session lives or dies with one relay link, and a client
        // whose relay flaps cannot connect at all (ADR 0026).
        let bound = if self.relay_only {
            tracing::info!(
                "transport: relay only — direct IP paths are off, so every session goes over the internet"
            );
            PeerEndpoint::bind_relay_only(&lumepeer_net::LUMEPEER, secret_key, relay, relay_cache)
                .await
        } else {
            tracing::info!("transport: direct IP paths preferred, relay as the fallback");
            PeerEndpoint::bind_with_lan(&lumepeer_net::LUMEPEER, secret_key, relay, relay_cache)
                .await
        };
        Ok(bound?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mode_survives_a_restart_both_ways() {
        let dir = std::env::temp_dir().join(format!("lumepeer-lan-only-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = || NetworkModeSwitch::open(Some(dir.clone()));

        assert!(!open().lan_only(), "public until somebody asks otherwise");
        assert!(open().set(true));
        assert!(open().lan_only());
        assert!(open().set(false));
        assert!(!open().lan_only());
        assert!(open().set(false), "off twice is still off");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
