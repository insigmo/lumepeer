//! Lumepeer's invite tickets and their text/short-link encodings (design doc
//! §7): [`crate::signed_ticket::Ticket`] with a role as its payload, a prefix,
//! links and a lifetime.
//!
//! A ticket carries a TTL of `INVITE_TICKET_TTL_SECS` and is reusable until
//! it expires or the host issues a replacement (ADR 0016). The invite code
//! carries the ticket itself; a short link carries only an opaque random id of
//! `SHORT_LINK_ID_BITS`, never endpoint identity.
//!
//! Parsing a ticket authorizes nothing: the host verifies the signature, the
//! TTL and the registry state, and the guest still has to pass consent (§2.3).

use std::net::SocketAddr;
use std::ops::{Deref, DerefMut};

use ed25519_dalek::{SigningKey, VerifyingKey};
use lumepeer_core::consent::Role;
use lumepeer_core::constants::{INVITE_TICKET_TTL_SECS, SHORT_LINK_ID_BITS};
use lumepeer_core::protocol::PROTOCOL_MAJOR;
use rand::Rng as _;
use serde::{Deserialize, Serialize};

use crate::error::{NetError, Result};
use crate::signed_ticket::TicketTerms;
pub use crate::signed_ticket::{INVITE_ID_BYTES, Ticket, TicketRegistry, TicketState};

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

/// Bytes of the opaque short-link id, from `SHORT_LINK_ID_BITS` (§14).
pub const SHORT_LINK_ID_BYTES: usize = SHORT_LINK_ID_BITS / 8;

/// Invitation issued by the host (§7). Live until its TTL runs out or the
/// host issues a replacement (ADR 0016).
///
/// Its fields are those of [`Ticket`], read through `Deref`;
/// `allowed_request` is the role the guest may ask for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteTicket(Ticket<Role>);

impl Deref for InviteTicket {
    type Target = Ticket<Role>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for InviteTicket {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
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
        Ok(Self(Ticket::sign(
            signing_key,
            TicketTerms {
                protocol_major: PROTOCOL_MAJOR,
                addr,
                invite_id,
                expires_at: now.saturating_add(INVITE_TICKET_TTL_SECS),
                allowed_request,
                obfuscated_addr,
                host_cert_fingerprint,
            },
        )?))
    }

    /// Verifies the host signature and the TTL against `now` (Unix seconds).
    ///
    /// # Errors
    /// [`NetError::InvalidTicket`] if the signature does not verify, the
    /// protocol major differs or the ticket has expired.
    pub fn verify(&self, verifying_key: &VerifyingKey, now: u64) -> Result<()> {
        Ok(self.0.verify(verifying_key, PROTOCOL_MAJOR, now)?)
    }

    /// Guest side: the host this ticket names, after checking that the same
    /// host signed it ([`Ticket::verify_issuer`], ADR 0122).
    ///
    /// # Errors
    /// [`NetError::MalformedTicket`] if the address does not decode, and
    /// [`NetError::InvalidTicket`] if the signature is not the named host's.
    pub fn verify_issuer(&self) -> Result<iroh::EndpointAddr> {
        Ok(self.0.verify_issuer()?)
    }

    /// Host address carried by the ticket.
    ///
    /// # Errors
    /// [`NetError::MalformedTicket`] if the embedded address does not decode.
    pub fn endpoint_addr(&self) -> Result<iroh::EndpointAddr> {
        Ok(self.0.endpoint_addr()?)
    }

    /// Encodes the ticket into the invite code the host shows and the guest
    /// pastes (§7).
    ///
    /// # Errors
    /// [`NetError::MalformedTicket`] if encoding fails.
    pub fn to_code(&self) -> Result<String> {
        Ok(self.0.to_code(INVITE_CODE_PREFIX)?)
    }

    /// What a guest shows the host in its `Hello`: the ticket as it was
    /// signed.
    ///
    /// # Errors
    /// [`NetError::MalformedTicket`] if encoding fails.
    pub fn to_proof(&self) -> Result<Vec<u8>> {
        Ok(self.0.to_proof()?)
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
        let code = invite_code_in(encoded)?;
        Ok(Self(Ticket::from_code(INVITE_CODE_PREFIX, code)?))
    }
}

/// Opaque short-link id. It carries no endpoint identity, only randomness (§7).
#[must_use]
pub fn new_short_link_id() -> [u8; SHORT_LINK_ID_BYTES] {
    let mut id = [0u8; SHORT_LINK_ID_BYTES];
    rand::rng().fill_bytes(&mut id);
    id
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
