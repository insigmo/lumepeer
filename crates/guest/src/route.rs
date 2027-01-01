//! The ways to the host of one invite, and which of them answers (ADR 0208).
//!
//! There are two: iroh's own, which needs a relay or a network both machines
//! are on, and the direct transport of ADR 0052, which needs neither. A
//! browser has only the first.

use iroh::EndpointAddr;
use lumepeer_net::{NetError, PeerConnection, PeerEndpoint};
use n0_future::{FuturesUnordered, StreamExt as _};
#[cfg(not(target_family = "wasm"))]
use {
    lumepeer_core::NodeId, lumepeer_net::InviteTicket,
    lumepeer_net::obfuscated_endpoint::GuestObfuscatedEndpoint,
    lumepeer_net::rendezvous::Rendezvous, std::sync::Arc,
};

/// What the direct transport is dialed with.
#[cfg(not(target_family = "wasm"))]
#[derive(Debug, Clone)]
pub struct Direct {
    /// The key of the guest's endpoint: one guest is one identity on either
    /// way.
    pub key: iroh::SecretKey,
    /// Where the host says it is now, and hears that somebody is dialing it.
    pub rendezvous: Option<Rendezvous>,
}

/// One way to the host. Every channel of a connection takes the way its
/// control channel took.
#[derive(Debug, Clone)]
pub(crate) enum Route {
    Iroh {
        endpoint: PeerEndpoint,
        host: EndpointAddr,
    },
    #[cfg(not(target_family = "wasm"))]
    Direct(Arc<GuestObfuscatedEndpoint>),
}

impl Route {
    /// The direct way, unless the invite names none.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn direct(direct: &Direct, ticket: &InviteTicket, host: NodeId) -> Option<Self> {
        let endpoint = GuestObfuscatedEndpoint::bind(
            &lumepeer_net::LUMEPEER,
            &ticket.invite_id,
            &ed25519_dalek::SigningKey::from_bytes(&direct.key.to_bytes()),
            host,
            ticket.obfuscated_addr?,
            ticket.host_cert_fingerprint?,
            direct.rendezvous.clone(),
        );
        match endpoint {
            Ok(endpoint) => Some(Self::Direct(Arc::new(endpoint))),
            Err(error) => {
                tracing::warn!(%error, "no socket for the direct transport");
                None
            }
        }
    }

    /// Opens a channel of a session that is there already.
    pub(crate) async fn connect(&self, alpn: &[u8]) -> Result<PeerConnection, NetError> {
        Ok(match self {
            Self::Iroh { endpoint, host } => endpoint.connect(host.clone(), alpn).await,
            #[cfg(not(target_family = "wasm"))]
            Self::Direct(endpoint) => endpoint.connect(alpn).await,
        }?)
    }

    async fn control(self) -> Result<(PeerConnection, Self), NetError> {
        let connection = match &self {
            Self::Iroh { endpoint, host } => endpoint.connect_control(host.clone()).await,
            #[cfg(not(target_family = "wasm"))]
            Self::Direct(endpoint) => endpoint.connect_control().await,
        }?;
        Ok((connection, self))
    }

    const fn name(&self) -> &'static str {
        match self {
            Self::Iroh { .. } => "iroh",
            #[cfg(not(target_family = "wasm"))]
            Self::Direct(_) => "direct",
        }
    }
}

/// Dials the host every way at once and takes the first that answers.
///
/// Nothing is said on the others, so the host is asked once: a connection
/// without a `Hello` never reaches a person (ADR 0127).
///
/// # Errors
/// What the last way failed with, once all of them have.
pub(crate) async fn first_answer(routes: &[Route]) -> Result<(PeerConnection, Route), NetError> {
    let mut dials: FuturesUnordered<_> = routes.iter().cloned().map(Route::control).collect();
    let mut failed = NetError::Dial("no way to this host".to_owned());
    while let Some(dialed) = dials.next().await {
        match dialed {
            Ok((connection, route)) => {
                tracing::info!(route = route.name(), "the host answered");
                return Ok((connection, route));
            }
            Err(error) => {
                tracing::debug!(%error, "one way to the host failed");
                failed = error;
            }
        }
    }
    Err(failed)
}
