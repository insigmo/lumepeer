//! The ticket a host signs for a guest, whatever the product is (design doc §7).
//!
//! It names the host, carries a random invite id and an expiry, and one thing
//! the product chooses: what the guest is allowed to ask for (`P`). What the
//! code around it looks like — a prefix, a link — and how long it lives are the
//! product's too.
//!
//! Parsing a ticket authorizes nothing: the host verifies the signature, the
//! TTL and the registry state, and the guest still has to pass whatever the
//! host asks of it (§2.3).

use std::collections::HashMap;
use std::net::SocketAddr;

use data_encoding::BASE32_NOPAD;
use ed25519_dalek::{Signer as _, SigningKey, Verifier as _, VerifyingKey};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::constants::INVITE_ID_BITS;
use crate::transport_error::{Result, TransportError};

/// Bytes of the random invite id, from `INVITE_ID_BITS` (§14).
pub const INVITE_ID_BYTES: usize = INVITE_ID_BITS / 8;

/// A signed invitation. The encoding is postcard of the fields in this order,
/// so neither their order nor their types may change: installed builds read
/// it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket<P> {
    /// Protocol major the host speaks (§9.1).
    pub protocol_major: u16,
    /// Serialized address of the host (`iroh::EndpointAddr`, the `NodeAddr` of
    /// the design doc).
    pub node_addr: Vec<u8>,
    /// Random identifier, `INVITE_ID_BITS` wide.
    pub invite_id: [u8; INVITE_ID_BYTES],
    /// Unix seconds after which the ticket is dead.
    pub expires_at: u64,
    /// Capability the guest is allowed to ask for; the host still decides (§2.3).
    pub allowed_request: P,
    /// Host's public reflexive address on the obfuscated transport, if STUN
    /// discovery found one (task 17 increment 2, ADR 0053). `None` when no
    /// reflector answered or the mapping is unusable (double NAT), in which
    /// case a guest falls back to `node_addr` over the existing iroh path.
    pub obfuscated_addr: Option<SocketAddr>,
    /// Blake3 fingerprint of the host's self-signed cert for the obfuscated
    /// transport, if `obfuscated_addr` is set (task 17 increment 2, ADR 0053).
    /// A guest pins its TLS verification to exactly this cert rather than
    /// validating against a CA, since there is no CA for an ad-hoc peer cert.
    pub host_cert_fingerprint: Option<[u8; 32]>,
    /// Ed25519 signature of the host over the preceding fields.
    #[serde(with = "serde_big_array::BigArray")]
    pub signature: [u8; 64],
}

/// What a host puts into a ticket it signs.
#[derive(Debug)]
pub struct TicketTerms<'a, P> {
    /// Protocol major the host speaks.
    pub protocol_major: u16,
    /// Where the host is reached.
    pub addr: &'a iroh::EndpointAddr,
    /// The invite id; fresh and random for each invite.
    pub invite_id: [u8; INVITE_ID_BYTES],
    /// Unix seconds after which the ticket is dead.
    pub expires_at: u64,
    /// What the guest may ask for.
    pub allowed_request: P,
    /// The obfuscated transport's public address, if there is one.
    pub obfuscated_addr: Option<SocketAddr>,
    /// The fingerprint of the certificate pinned with that address.
    pub host_cert_fingerprint: Option<[u8; 32]>,
}

/// The signed part of a ticket: everything except the signature itself.
#[derive(Debug, Serialize)]
struct SignedFields<'a, P> {
    protocol_major: u16,
    node_addr: &'a [u8],
    invite_id: &'a [u8; INVITE_ID_BYTES],
    expires_at: u64,
    allowed_request: &'a P,
    obfuscated_addr: Option<SocketAddr>,
    host_cert_fingerprint: Option<[u8; 32]>,
}

impl<P> Ticket<P> {
    /// Host address carried by the ticket.
    ///
    /// # Errors
    /// [`TransportError::MalformedTicket`] if the embedded address does not
    /// decode.
    pub fn endpoint_addr(&self) -> Result<iroh::EndpointAddr> {
        postcard::from_bytes(&self.node_addr).map_err(|_| TransportError::MalformedTicket)
    }

    /// Whether this invite is dialable from the host's own network or VPN
    /// only: it names no relay and no address of the obfuscated transport
    /// (ADR 0195). That is what an invite of the LAN/VPN-only mode looks like,
    /// and one issued before the endpoint reached a relay.
    #[must_use]
    pub fn is_lan_only(&self) -> bool {
        self.obfuscated_addr.is_none()
            && self
                .endpoint_addr()
                .is_ok_and(|addr| addr.relay_urls().next().is_none())
    }

    /// Whether `now` (Unix seconds) is past `expires_at`.
    #[must_use]
    pub const fn is_expired_at(&self, now: u64) -> bool {
        now > self.expires_at
    }
}

impl<P: Serialize> Ticket<P> {
    /// Signs `terms` with the host's invite key.
    ///
    /// # Errors
    /// [`TransportError::MalformedTicket`] if the address or the signed prefix
    /// cannot be serialized.
    pub fn sign(signing_key: &SigningKey, terms: TicketTerms<'_, P>) -> Result<Self> {
        let node_addr =
            postcard::to_allocvec(terms.addr).map_err(|_| TransportError::MalformedTicket)?;
        let mut ticket = Self {
            protocol_major: terms.protocol_major,
            node_addr,
            invite_id: terms.invite_id,
            expires_at: terms.expires_at,
            allowed_request: terms.allowed_request,
            obfuscated_addr: terms.obfuscated_addr,
            host_cert_fingerprint: terms.host_cert_fingerprint,
            signature: [0; 64],
        };
        let signed = ticket
            .signed_bytes()
            .map_err(|_| TransportError::MalformedTicket)?;
        ticket.signature = signing_key.sign(&signed).to_bytes();
        Ok(ticket)
    }

    /// Verifies the host signature, the protocol major and the TTL against
    /// `now` (Unix seconds).
    ///
    /// # Errors
    /// [`TransportError::InvalidTicket`] if the signature does not verify, the
    /// protocol major differs or the ticket has expired.
    pub fn verify(
        &self,
        verifying_key: &VerifyingKey,
        protocol_major: u16,
        now: u64,
    ) -> Result<()> {
        if self.protocol_major != protocol_major || self.is_expired_at(now) {
            return Err(TransportError::InvalidTicket);
        }
        self.verify_signature(verifying_key)
    }

    /// Guest side: the host this ticket names, after checking that the same
    /// host signed it (ADR 0122).
    ///
    /// A ticket is signed with the key of the endpoint it names, so a guest
    /// can check it without having met the host: everything the ticket
    /// carries — the obfuscated transport's address and the certificate
    /// fingerprint it pins, the payload — then provably comes from the
    /// endpoint the handshake will authenticate. Without this, a code edited
    /// on its way to the guest could keep the host's identity and swap only
    /// the pinned fingerprint, and send the guest's first transport to whoever
    /// holds that certificate instead.
    ///
    /// The TTL and the protocol major are the host's to judge and are not
    /// read here: this answers "who wrote it", not "will it be honoured".
    ///
    /// # Errors
    /// [`TransportError::MalformedTicket`] if the address does not decode, and
    /// [`TransportError::InvalidTicket`] if the signature is not the named
    /// host's.
    pub fn verify_issuer(&self) -> Result<iroh::EndpointAddr> {
        let addr = self.endpoint_addr()?;
        let key = VerifyingKey::from_bytes(addr.id.as_bytes())
            .map_err(|_| TransportError::InvalidTicket)?;
        self.verify_signature(&key)?;
        Ok(addr)
    }

    /// What the signature covers.
    fn signed_bytes(&self) -> postcard::Result<Vec<u8>> {
        postcard::to_allocvec(&SignedFields {
            protocol_major: self.protocol_major,
            node_addr: &self.node_addr,
            invite_id: &self.invite_id,
            expires_at: self.expires_at,
            allowed_request: &self.allowed_request,
            obfuscated_addr: self.obfuscated_addr,
            host_cert_fingerprint: self.host_cert_fingerprint,
        })
    }

    /// The signature check both [`Self::verify`] and [`Self::verify_issuer`]
    /// end in.
    fn verify_signature(&self, verifying_key: &VerifyingKey) -> Result<()> {
        let signed = self
            .signed_bytes()
            .map_err(|_| TransportError::InvalidTicket)?;
        let signature = ed25519_dalek::Signature::from_bytes(&self.signature);
        verifying_key
            .verify(&signed, &signature)
            .map_err(|_| TransportError::InvalidTicket)
    }

    /// What a guest shows the host: the ticket as it was signed.
    ///
    /// # Errors
    /// [`TransportError::MalformedTicket`] if encoding fails.
    pub fn to_proof(&self) -> Result<Vec<u8>> {
        postcard::to_allocvec(self).map_err(|_| TransportError::MalformedTicket)
    }

    /// The code the host shows and the guest pastes: `prefix`, then the ticket.
    ///
    /// # Errors
    /// [`TransportError::MalformedTicket`] if encoding fails.
    pub fn to_code(&self, prefix: &str) -> Result<String> {
        let bytes = self.to_proof()?;
        Ok(format!("{prefix}{}", BASE32_NOPAD.encode(&bytes)))
    }
}

impl<P: DeserializeOwned> Ticket<P> {
    /// Parses a code of [`Self::to_code`] with the same `prefix`.
    ///
    /// # Errors
    /// [`TransportError::MalformedTicket`] on decoding failure.
    pub fn from_code(prefix: &str, code: &str) -> Result<Self> {
        let body = code
            .strip_prefix(prefix)
            .ok_or(TransportError::MalformedTicket)?;
        let bytes = BASE32_NOPAD
            .decode(body.as_bytes())
            .map_err(|_| TransportError::MalformedTicket)?;
        postcard::from_bytes(&bytes).map_err(|_| TransportError::MalformedTicket)
    }
}

/// Lifecycle of a ticket on the host side (§7, as amended by ADR 0016).
///
/// A live ticket may be claimed more than once: the host's consent decision,
/// not the invite, is what authorizes a session, and a guest that was let in
/// once has to be able to come back without the host reading out a new code.
/// What bounds an invite is its TTL and the host's own ability to retire it by
/// issuing a replacement — never a claim count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketState {
    /// Issued and claimable, however many times, until it expires or the host
    /// retires it.
    Live,
    /// TTL elapsed; no further claim is possible.
    Expired,
    /// Withdrawn by the host, which is what issuing a replacement does.
    Retired,
}

/// Host-side registry of issued tickets. A claim checks that the invite is one
/// this host issued, is still live and has not expired; a repeat claim of a
/// live ticket is allowed and still faces consent (§7, ADR 0016).
#[derive(Debug, Default)]
pub struct TicketRegistry {
    states: HashMap<[u8; INVITE_ID_BYTES], TicketState>,
}

impl TicketRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            states: HashMap::new(),
        }
    }

    /// Records a freshly issued ticket as [`TicketState::Live`].
    pub fn register<P>(&mut self, ticket: &Ticket<P>) {
        self.states.insert(ticket.invite_id, TicketState::Live);
    }

    /// State of a ticket, if the host issued it.
    #[must_use]
    pub fn state(&self, invite_id: &[u8; INVITE_ID_BYTES]) -> Option<TicketState> {
        self.states.get(invite_id).copied()
    }

    /// Claims a ticket for a peer that presented it.
    ///
    /// Expires the entry when `now` is past the TTL, and refuses anything this
    /// host did not issue or has already retired. A live ticket claimed again
    /// is accepted: the guest still has to pass consent, and that is where the
    /// host decides (§2.3, ADR 0016).
    ///
    /// # Errors
    /// [`TransportError::InvalidTicket`] if the ticket is unknown, expired or
    /// retired.
    pub fn claim<P>(&mut self, ticket: &Ticket<P>, now: u64) -> Result<()> {
        let state = self
            .states
            .get_mut(&ticket.invite_id)
            .ok_or(TransportError::InvalidTicket)?;
        if ticket.is_expired_at(now) {
            *state = TicketState::Expired;
            return Err(TransportError::InvalidTicket);
        }
        if *state != TicketState::Live {
            return Err(TransportError::InvalidTicket);
        }
        Ok(())
    }

    /// Retires every ticket this host has issued so far.
    ///
    /// Issuing a replacement invite is what calls this: exactly one invite is
    /// live at a time, so "refresh the code" is also how a host withdraws the
    /// one it handed out earlier (ADR 0016).
    pub fn retire_all(&mut self) {
        for state in self.states.values_mut() {
            if *state == TicketState::Live {
                *state = TicketState::Retired;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A product's payload that is nothing of Lumepeer's.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    enum Payload {
        Look,
        Touch,
    }

    const PREFIX: &str = "test1:";
    const MAJOR: u16 = 3;
    const TTL: u64 = 60;

    fn keypair() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn ticket(now: u64) -> Ticket<Payload> {
        let addr = iroh::EndpointAddr::from(iroh::SecretKey::from_bytes(&[3u8; 32]).public());
        Ticket::sign(
            &keypair(),
            TicketTerms {
                protocol_major: MAJOR,
                addr: &addr,
                invite_id: [5; INVITE_ID_BYTES],
                expires_at: now + TTL,
                allowed_request: Payload::Look,
                obfuscated_addr: None,
                host_cert_fingerprint: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn a_ticket_of_any_payload_round_trips_and_is_signed_over_it() {
        let issued = ticket(1_000);
        let code = issued.to_code(PREFIX).unwrap();
        assert!(code.starts_with(PREFIX));
        let read = Ticket::<Payload>::from_code(PREFIX, &code).unwrap();
        assert_eq!(read, issued);
        assert!(Ticket::<Payload>::from_code("other1:", &code).is_err());

        let key = keypair().verifying_key();
        read.verify(&key, MAJOR, 1_000).unwrap();
        assert!(read.verify(&key, MAJOR + 1, 1_000).is_err());
        let mut tampered = read;
        tampered.allowed_request = Payload::Touch;
        assert!(matches!(
            tampered.verify(&key, MAJOR, 1_000),
            Err(TransportError::InvalidTicket)
        ));
    }

    /// ADR 0016: an invite is a way back to a host the guest has already been
    /// let in to, so the same code has to keep working. Consent, not the
    /// invite, is what authorizes each of those sessions.
    #[test]
    fn a_live_ticket_can_be_claimed_more_than_once() {
        let issued = ticket(1_000);
        let mut registry = TicketRegistry::new();
        registry.register(&issued);
        registry.claim(&issued, 1_000).unwrap();
        registry.claim(&issued, 1_000).unwrap();
        registry.claim(&issued, 1_000 + TTL).unwrap();
        assert_eq!(registry.state(&issued.invite_id), Some(TicketState::Live));
    }

    /// The host's own withdrawal path: issuing a replacement invite retires
    /// every code it read out before, and a retired code stops working at
    /// once even though its TTL has not run out.
    #[test]
    fn a_retired_ticket_is_refused_even_before_its_ttl_runs_out() {
        let issued = ticket(1_000);
        let mut registry = TicketRegistry::new();
        registry.register(&issued);
        registry.claim(&issued, 1_000).unwrap();

        registry.retire_all();
        assert_eq!(
            registry.state(&issued.invite_id),
            Some(TicketState::Retired)
        );
        assert!(matches!(
            registry.claim(&issued, 1_000),
            Err(TransportError::InvalidTicket)
        ));
    }

    /// A code this host never issued is refused whatever its state table says
    /// — deny-by-default, not "unknown means fine".
    #[test]
    fn an_unregistered_ticket_is_refused() {
        let issued = ticket(1_000);
        let mut registry = TicketRegistry::new();
        assert!(matches!(
            registry.claim(&issued, 1_000),
            Err(TransportError::InvalidTicket)
        ));
    }

    #[test]
    fn an_expired_ticket_cannot_be_claimed() {
        let issued = ticket(1_000);
        let mut registry = TicketRegistry::new();
        registry.register(&issued);
        assert!(matches!(
            registry.claim(&issued, 1_000 + TTL + 1),
            Err(TransportError::InvalidTicket)
        ));
        assert_eq!(
            registry.state(&issued.invite_id),
            Some(TicketState::Expired)
        );
    }
}
