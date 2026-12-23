//! Invite tickets and their text/short-link encodings (design doc §7).
//!
//! A ticket carries a TTL of `INVITE_TICKET_TTL_SECS` and is reusable until
//! it expires or the host issues a replacement (ADR 0016). The invite code
//! carries the ticket itself; a short link carries only an opaque random id of
//! `SHORT_LINK_ID_BITS`, never endpoint identity.
//!
//! Parsing a ticket authorizes nothing: the host verifies the signature, the
//! TTL and the registry state, and the guest still has to pass consent (§2.3).

use std::collections::HashMap;
use std::net::SocketAddr;

use data_encoding::BASE32_NOPAD;
use ed25519_dalek::{Signer as _, SigningKey, Verifier as _, VerifyingKey};
use lumepeer_core::consent::Role;
use lumepeer_core::constants::{INVITE_ID_BITS, INVITE_TICKET_TTL_SECS, SHORT_LINK_ID_BITS};
use lumepeer_core::protocol::PROTOCOL_MAJOR;
use rand::Rng as _;
use serde::{Deserialize, Serialize};

use crate::error::{NetError, Result};

/// Prefix of the invite code, so a reader can tell our tickets apart.
pub const INVITE_CODE_PREFIX: &str = "lumepeer1:";

/// The page an invite link opens (ADR 0192). The code follows it after `#`, in
/// the fragment, which a browser never sends to the server the page is on.
pub const INVITE_LINK_PREFIX: &str = "https://insigmo.github.io/lumepeer/c#";

/// The same page with the slash GitHub Pages adds when it redirects: what the
/// address bar holds, and so what somebody copies out of it.
const INVITE_LINK_PREFIX_SLASH: &str = "https://insigmo.github.io/lumepeer/c/#";

/// The scheme the installed application answers to (ADR 0192).
pub const INVITE_SCHEME: &str = "lumepeer";

/// The scheme link in full. The second spelling is what a URL parser makes of
/// the first — some platforms hand the link over after normalising it.
const INVITE_APP_LINK_PREFIXES: [&str; 2] = ["lumepeer://c#", "lumepeer://c/#"];

/// The link that carries `code` (ADR 0192).
#[must_use]
pub fn invite_link(code: &str) -> String {
    format!("{INVITE_LINK_PREFIX}{code}")
}

/// The invite code in `text`, whichever of its three forms it was given in:
/// the bare `lumepeer1:` code, the `https` link or the `lumepeer://` link
/// (ADR 0192).
///
/// The host of a link is compared, never followed: a link to any other place
/// is refused, whatever its fragment holds, so a look-alike page cannot be
/// passed off as an invite. What comes back is only the text of a code —
/// [`InviteTicket::from_code`] still has to decode it, and the host still has
/// to honour it (§2.3).
///
/// # Errors
/// [`NetError::MalformedTicket`] for anything that is none of the three.
pub fn invite_code_in(text: &str) -> Result<&str> {
    let text = text.trim();
    let code = [INVITE_LINK_PREFIX, INVITE_LINK_PREFIX_SLASH]
        .iter()
        .chain(&INVITE_APP_LINK_PREFIXES)
        .find_map(|prefix| text.strip_prefix(prefix))
        .unwrap_or(text);
    if code.starts_with(INVITE_CODE_PREFIX) {
        Ok(code)
    } else {
        Err(NetError::MalformedTicket)
    }
}

/// Bytes of the random invite id, from `INVITE_ID_BITS` (§14).
pub const INVITE_ID_BYTES: usize = INVITE_ID_BITS / 8;
/// Bytes of the opaque short-link id, from `SHORT_LINK_ID_BITS` (§14).
pub const SHORT_LINK_ID_BYTES: usize = SHORT_LINK_ID_BITS / 8;

/// Invitation issued by the host (§7). Live until its TTL runs out or the
/// host issues a replacement (ADR 0016).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteTicket {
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
    pub allowed_request: Role,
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

/// The signed part of a ticket: everything except the signature itself.
#[derive(Debug, Serialize)]
struct SignedFields<'a> {
    protocol_major: u16,
    node_addr: &'a [u8],
    invite_id: &'a [u8; INVITE_ID_BYTES],
    expires_at: u64,
    allowed_request: Role,
    obfuscated_addr: Option<SocketAddr>,
    host_cert_fingerprint: Option<[u8; 32]>,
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

impl InviteTicket {
    /// Issues a ticket for `addr`, valid for `INVITE_TICKET_TTL_SECS` from
    /// `now` (Unix seconds), signed with the host's invite key.
    ///
    /// `obfuscated_addr`/`host_cert_fingerprint` carry the STUN-discovered
    /// address and pinned cert fingerprint for the obfuscated transport
    /// (task 17 increment 2, ADR 0053); pass `None` for both when that
    /// transport is not bound or STUN found no usable address — the ticket
    /// still works over `addr` via the existing iroh path.
    ///
    /// # Errors
    /// [`NetError::MalformedTicket`] if the address or the signed prefix cannot
    /// be serialized.
    pub fn issue(
        signing_key: &SigningKey,
        addr: &iroh::EndpointAddr,
        allowed_request: Role,
        now: u64,
        obfuscated_addr: Option<SocketAddr>,
        host_cert_fingerprint: Option<[u8; 32]>,
    ) -> Result<Self> {
        let mut invite_id = [0u8; INVITE_ID_BYTES];
        rand::rng().fill_bytes(&mut invite_id);
        Self::issue_with_id(
            signing_key,
            addr,
            allowed_request,
            now,
            invite_id,
            obfuscated_addr,
            host_cert_fingerprint,
        )
    }

    /// [`Self::issue`] over an invite id the caller already has.
    ///
    /// The obfuscated transport's datagram keys are derived from the invite id
    /// (`crate::obfuscate`), so a host that wants `obfuscated_addr` in the
    /// ticket has to bind the endpoint *before* the ticket exists — which
    /// means choosing the id first (gap-tasks/21 task 1; ADR 0080). Every
    /// other caller wants [`Self::issue`], which mints a fresh random one.
    ///
    /// # Errors
    /// [`NetError::MalformedTicket`] if the address or the signed prefix cannot
    /// be serialized.
    pub fn issue_with_id(
        signing_key: &SigningKey,
        addr: &iroh::EndpointAddr,
        allowed_request: Role,
        now: u64,
        invite_id: [u8; INVITE_ID_BYTES],
        obfuscated_addr: Option<SocketAddr>,
        host_cert_fingerprint: Option<[u8; 32]>,
    ) -> Result<Self> {
        let node_addr = postcard::to_allocvec(addr).map_err(|_| NetError::MalformedTicket)?;
        let expires_at = now.saturating_add(INVITE_TICKET_TTL_SECS);

        let signed = postcard::to_allocvec(&SignedFields {
            protocol_major: PROTOCOL_MAJOR,
            node_addr: &node_addr,
            invite_id: &invite_id,
            expires_at,
            allowed_request,
            obfuscated_addr,
            host_cert_fingerprint,
        })
        .map_err(|_| NetError::MalformedTicket)?;

        Ok(Self {
            protocol_major: PROTOCOL_MAJOR,
            node_addr,
            invite_id,
            expires_at,
            allowed_request,
            obfuscated_addr,
            host_cert_fingerprint,
            signature: signing_key.sign(&signed).to_bytes(),
        })
    }

    /// Verifies the host signature and the TTL against `now` (Unix seconds).
    ///
    /// # Errors
    /// [`NetError::InvalidTicket`] if the signature does not verify, the
    /// protocol major differs or the ticket has expired.
    pub fn verify(&self, verifying_key: &VerifyingKey, now: u64) -> Result<()> {
        if self.protocol_major != PROTOCOL_MAJOR || self.is_expired_at(now) {
            return Err(NetError::InvalidTicket);
        }
        self.verify_signature(verifying_key)
    }

    /// Guest side: the host this ticket names, after checking that the same
    /// host signed it (ADR 0122).
    ///
    /// A ticket is signed with the key of the endpoint it names, so a guest
    /// can check it without having met the host: everything the ticket
    /// carries — the obfuscated transport's address and the certificate
    /// fingerprint it pins, the role — then provably comes from the endpoint
    /// the handshake will authenticate. Without this, a code edited on its
    /// way to the guest could keep the host's identity and swap only the
    /// pinned fingerprint, and send the guest's first transport to whoever
    /// holds that certificate instead.
    ///
    /// The TTL and the protocol major are the host's to judge and are not
    /// read here: this answers "who wrote it", not "will it be honoured".
    ///
    /// # Errors
    /// [`NetError::MalformedTicket`] if the address does not decode, and
    /// [`NetError::InvalidTicket`] if the signature is not the named host's.
    pub fn verify_issuer(&self) -> Result<iroh::EndpointAddr> {
        let addr = self.endpoint_addr()?;
        let key =
            VerifyingKey::from_bytes(addr.id.as_bytes()).map_err(|_| NetError::InvalidTicket)?;
        self.verify_signature(&key)?;
        Ok(addr)
    }

    /// The signature check both [`Self::verify`] and [`Self::verify_issuer`]
    /// end in.
    fn verify_signature(&self, verifying_key: &VerifyingKey) -> Result<()> {
        let signed = postcard::to_allocvec(&SignedFields {
            protocol_major: self.protocol_major,
            node_addr: &self.node_addr,
            invite_id: &self.invite_id,
            expires_at: self.expires_at,
            allowed_request: self.allowed_request,
            obfuscated_addr: self.obfuscated_addr,
            host_cert_fingerprint: self.host_cert_fingerprint,
        })
        .map_err(|_| NetError::InvalidTicket)?;
        let signature = ed25519_dalek::Signature::from_bytes(&self.signature);
        verifying_key
            .verify(&signed, &signature)
            .map_err(|_| NetError::InvalidTicket)
    }

    /// Host address carried by the ticket.
    ///
    /// # Errors
    /// [`NetError::MalformedTicket`] if the embedded address does not decode.
    pub fn endpoint_addr(&self) -> Result<iroh::EndpointAddr> {
        postcard::from_bytes(&self.node_addr).map_err(|_| NetError::MalformedTicket)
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

    /// Encodes the ticket into the invite code the host shows and the guest
    /// pastes (§7).
    ///
    /// # Errors
    /// [`NetError::MalformedTicket`] if encoding fails.
    pub fn to_code(&self) -> Result<String> {
        let bytes = self.to_proof()?;
        Ok(format!(
            "{INVITE_CODE_PREFIX}{}",
            BASE32_NOPAD.encode(&bytes)
        ))
    }

    /// What a guest shows the host in its `Hello`: the ticket as it was
    /// signed.
    ///
    /// # Errors
    /// [`NetError::MalformedTicket`] if encoding fails.
    pub fn to_proof(&self) -> Result<Vec<u8>> {
        postcard::to_allocvec(self).map_err(|_| NetError::MalformedTicket)
    }

    /// Parses a ticket produced by [`Self::to_code`], given as the code itself
    /// or as either link that carries one ([`invite_code_in`]).
    ///
    /// The signature and TTL are checked by [`Self::verify`] before the ticket
    /// is honoured; parsing alone authorizes nothing (§2.3).
    ///
    /// # Errors
    /// [`NetError::MalformedTicket`] on decoding failure.
    pub fn from_code(encoded: &str) -> Result<Self> {
        let body = invite_code_in(encoded)?
            .strip_prefix(INVITE_CODE_PREFIX)
            .ok_or(NetError::MalformedTicket)?;
        let bytes = BASE32_NOPAD
            .decode(body.as_bytes())
            .map_err(|_| NetError::MalformedTicket)?;
        postcard::from_bytes(&bytes).map_err(|_| NetError::MalformedTicket)
    }

    /// Whether `now` (Unix seconds) is past `expires_at`.
    #[must_use]
    pub const fn is_expired_at(&self, now: u64) -> bool {
        now > self.expires_at
    }
}

/// Opaque short-link id. It carries no endpoint identity, only randomness (§7).
#[must_use]
pub fn new_short_link_id() -> [u8; SHORT_LINK_ID_BYTES] {
    let mut id = [0u8; SHORT_LINK_ID_BYTES];
    rand::rng().fill_bytes(&mut id);
    id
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
    pub fn register(&mut self, ticket: &InviteTicket) {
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
    /// [`NetError::InvalidTicket`] if the ticket is unknown, expired or
    /// retired.
    pub fn claim(&mut self, ticket: &InviteTicket, now: u64) -> Result<()> {
        let state = self
            .states
            .get_mut(&ticket.invite_id)
            .ok_or(NetError::InvalidTicket)?;
        if ticket.is_expired_at(now) {
            *state = TicketState::Expired;
            return Err(NetError::InvalidTicket);
        }
        if *state != TicketState::Live {
            return Err(NetError::InvalidTicket);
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

    use iroh::EndpointAddr;

    use super::*;

    fn keypair() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn addr() -> EndpointAddr {
        EndpointAddr::from(iroh::SecretKey::from_bytes(&[3u8; 32]).public())
    }

    fn ticket(now: u64) -> InviteTicket {
        InviteTicket::issue(&keypair(), &addr(), Role::ViewOnly, now, None, None).unwrap()
    }

    /// A fixed obfuscated address/fingerprint pair for the tests that need
    /// the `Some` case (task 17 increment 2, ADR 0053).
    fn obfuscated() -> (SocketAddr, [u8; 32]) {
        ("203.0.113.7:41230".parse().unwrap(), [0x42; 32])
    }

    #[test]
    fn code_roundtrip_preserves_the_ticket() {
        let issued = ticket(1_000);
        let decoded = InviteTicket::from_code(&issued.to_code().unwrap()).unwrap();
        assert_eq!(issued, decoded);
        assert_eq!(decoded.endpoint_addr().unwrap(), addr());
        // The common no-STUN-address case round-trips as `None`, not a
        // decode error.
        assert_eq!(decoded.obfuscated_addr, None);
        assert_eq!(decoded.host_cert_fingerprint, None);
    }

    /// task 17 increment 2 (ADR 0053): when STUN found a usable address, both
    /// new fields round-trip through the code exactly, alongside everything
    /// the previous test already covers for the `None` case.
    #[test]
    fn code_roundtrip_preserves_the_obfuscated_address_and_fingerprint() {
        let (obfuscated_addr, fingerprint) = obfuscated();
        let issued = InviteTicket::issue(
            &keypair(),
            &addr(),
            Role::ViewOnly,
            1_000,
            Some(obfuscated_addr),
            Some(fingerprint),
        )
        .unwrap();
        let decoded = InviteTicket::from_code(&issued.to_code().unwrap()).unwrap();
        assert_eq!(decoded.obfuscated_addr, Some(obfuscated_addr));
        assert_eq!(decoded.host_cert_fingerprint, Some(fingerprint));
        decoded.verify(&keypair().verifying_key(), 1_000).unwrap();
    }

    /// task 17 increment 2 (ADR 0053): the two new fields are signed like
    /// every other field — tampering with either is caught the same way
    /// `signature_and_ttl_are_both_enforced` already covers `allowed_request`.
    #[test]
    fn tampering_with_the_obfuscated_address_or_fingerprint_is_caught() {
        let (obfuscated_addr, fingerprint) = obfuscated();
        let issued = InviteTicket::issue(
            &keypair(),
            &addr(),
            Role::ViewOnly,
            1_000,
            Some(obfuscated_addr),
            Some(fingerprint),
        )
        .unwrap();
        let key = keypair().verifying_key();

        let mut tampered_addr = issued.clone();
        tampered_addr.obfuscated_addr = Some("198.51.100.9:1".parse().unwrap());
        assert!(matches!(
            tampered_addr.verify(&key, 1_000),
            Err(NetError::InvalidTicket)
        ));

        let mut tampered_fingerprint = issued;
        tampered_fingerprint.host_cert_fingerprint = Some([0x99; 32]);
        assert!(matches!(
            tampered_fingerprint.verify(&key, 1_000),
            Err(NetError::InvalidTicket)
        ));
    }

    #[test]
    fn a_code_without_the_prefix_is_refused() {
        let encoded = ticket(1_000).to_code().unwrap();
        let stripped = encoded.strip_prefix(INVITE_CODE_PREFIX).unwrap().to_owned();
        assert!(matches!(
            InviteTicket::from_code(&stripped),
            Err(NetError::MalformedTicket)
        ));
    }

    /// ADR 0192: the bare code and both links are one invite.
    #[test]
    fn a_ticket_is_read_from_the_code_and_from_either_link() {
        let issued = ticket(1_000);
        let code = issued.to_code().unwrap();
        for text in [
            code.clone(),
            invite_link(&code),
            format!("https://insigmo.github.io/lumepeer/c/#{code}"),
            format!("lumepeer://c#{code}"),
            format!("lumepeer://c/#{code}"),
            format!("  {}\n", invite_link(&code)),
        ] {
            assert_eq!(InviteTicket::from_code(&text).unwrap(), issued, "{text}");
        }
    }

    /// ADR 0192: a link somewhere else is refused, not followed, and so is a
    /// link with no whole code in it.
    #[test]
    fn a_link_to_another_place_or_without_a_code_is_refused() {
        let code = ticket(1_000).to_code().unwrap();
        for text in [
            String::new(),
            "garbage".to_owned(),
            INVITE_LINK_PREFIX.to_owned(),
            "lumepeer://c".to_owned(),
            format!("lumepeer://c#{INVITE_LINK_PREFIX}{code}"),
            format!("https://insigmo.github.io.example.com/lumepeer/c#{code}"),
            format!("https://example.com/lumepeer/c#{code}"),
            format!("https://example.com/?https://insigmo.github.io/lumepeer/c#{code}"),
            format!("http://insigmo.github.io/lumepeer/c#{code}"),
            format!("https://insigmo.github.io/other/c#{code}"),
            format!("https://insigmo.github.io/lumepeer/c?{code}"),
            format!("lumepeer://d#{code}"),
            format!("{} ", &invite_link(&code)[..invite_link(&code).len() - 9]),
        ] {
            assert!(
                matches!(
                    InviteTicket::from_code(&text),
                    Err(NetError::MalformedTicket)
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn signature_and_ttl_are_both_enforced() {
        let issued = ticket(1_000);
        let key = keypair().verifying_key();
        issued.verify(&key, 1_000).unwrap();
        // One second past the TTL.
        assert!(matches!(
            issued.verify(&key, 1_000 + INVITE_TICKET_TTL_SECS + 1),
            Err(NetError::InvalidTicket)
        ));
        // A different host key does not verify.
        let other = SigningKey::from_bytes(&[9u8; 32]).verifying_key();
        assert!(matches!(
            issued.verify(&other, 1_000),
            Err(NetError::InvalidTicket)
        ));
        // Neither does a tampered field.
        let mut tampered = issued;
        tampered.allowed_request = Role::FullControl;
        assert!(matches!(
            tampered.verify(&key, 1_000),
            Err(NetError::InvalidTicket)
        ));
    }

    /// ADR 0122: a guest can tell who wrote a ticket before it dials. One the
    /// named host signed yields that host; one signed by anybody else — or
    /// the host's own with its pinned fingerprint swapped — yields nothing.
    #[test]
    fn a_guest_accepts_only_a_ticket_its_named_host_signed() {
        let host = iroh::SecretKey::from_bytes(&[3u8; 32]);
        let signed_by_host = SigningKey::from_bytes(&host.to_bytes());
        let (obfuscated_addr, fingerprint) = obfuscated();
        let issued = InviteTicket::issue(
            &signed_by_host,
            &addr(),
            Role::ViewOnly,
            1_000,
            Some(obfuscated_addr),
            Some(fingerprint),
        )
        .unwrap();
        assert_eq!(issued.verify_issuer().unwrap().id, host.public());

        // The same host named, but somebody else's signature.
        assert!(matches!(
            ticket(1_000).verify_issuer(),
            Err(NetError::InvalidTicket)
        ));

        // The host's own ticket, pointed at another certificate.
        let mut swapped = issued;
        swapped.host_cert_fingerprint = Some([0x99; 32]);
        assert!(matches!(
            swapped.verify_issuer(),
            Err(NetError::InvalidTicket)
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
        registry
            .claim(&issued, 1_000 + INVITE_TICKET_TTL_SECS)
            .unwrap();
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
            Err(NetError::InvalidTicket)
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
            Err(NetError::InvalidTicket)
        ));
    }

    #[test]
    fn an_expired_ticket_cannot_be_claimed() {
        let issued = ticket(1_000);
        let mut registry = TicketRegistry::new();
        registry.register(&issued);
        let too_late = 1_000 + INVITE_TICKET_TTL_SECS + 1;
        assert!(matches!(
            registry.claim(&issued, too_late),
            Err(NetError::InvalidTicket)
        ));
        assert_eq!(
            registry.state(&issued.invite_id),
            Some(TicketState::Expired)
        );
    }

    #[test]
    fn short_link_ids_are_random_and_the_right_width() {
        let first = new_short_link_id();
        assert_eq!(first.len(), SHORT_LINK_ID_BYTES);
        assert_ne!(first, new_short_link_id());
    }

    /// What `tests/fuzz/fuzz_targets/invite_ticket.rs` asserts, held on every
    /// run (CI only compiles the fuzz targets): a code `from_code` accepts
    /// re-encodes to one that decodes to the same ticket, and a code it
    /// refuses is refused without panicking — here for every truncation and
    /// every one-character substitution of real codes, with and without the
    /// obfuscated address.
    #[test]
    fn every_truncation_and_substitution_of_a_code_is_refused_or_round_trips() {
        let (obfuscated_addr, fingerprint) = obfuscated();
        let codes = [
            ticket(1_000).to_code().unwrap(),
            InviteTicket::issue(
                &keypair(),
                &addr(),
                Role::FullControl,
                1_000,
                Some(obfuscated_addr),
                Some(fingerprint),
            )
            .unwrap()
            .to_code()
            .unwrap(),
        ];
        let holds = |text: &str| {
            if let Ok(ticket) = InviteTicket::from_code(text) {
                let again =
                    InviteTicket::from_code(&ticket.to_code().unwrap()).unwrap_or_else(|e| {
                        panic!("{text:?} decoded but its re-encoding does not: {e}")
                    });
                assert_eq!(ticket, again, "{text:?}");
            }
        };
        for code in &codes {
            let chars: Vec<char> = code.chars().collect();
            for end in 0..chars.len() {
                holds(&chars[..end].iter().collect::<String>());
            }
            for at in 0..chars.len() {
                for replacement in ['A', 'z', '0', '9', '-', '_', '=', ' ', 'é'] {
                    let mut mutated = chars.clone();
                    mutated[at] = replacement;
                    holds(&mutated.iter().collect::<String>());
                }
            }
            holds(&format!("{code}A"));
            holds(&format!(" {code} "));
        }
    }
}
