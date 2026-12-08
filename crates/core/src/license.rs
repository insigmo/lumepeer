//! License token format and validation (design doc §12; ADR 0173).
//!
//! The token is a compact custom binary format, not a JWT (§5.1), signed with
//! Ed25519 over every byte preceding the signature and verified with
//! `verify_strict` — no hand-rolled constant-time comparison (§12.1, §20).
//!
//! A token names the one device it was issued to by its node ID: the public
//! key its endpoint already authenticates every connection with (ADR 0173).
//! That is what lets the other side of a session honour it without asking
//! anybody ([`honour_proof`]), and what a device signs its broker requests
//! with ([`broker_request_message`]).

use ed25519_dalek::{Signature, VerifyingKey};

use crate::constants::{
    CLOCK_ROLLBACK_ACTIVE_SESSION_CUTOFF_SECS, LICENSE_EXPIRY_WARN_DAYS,
    LICENSE_OFFLINE_GRACE_SECS, LICENSE_REQUEST_MAX_SKEW_SECS, LICENSE_WARN_BEFORE_SECS,
    MAX_CONCURRENT_GUESTS_FREE, MAX_CONCURRENT_GUESTS_TEAM, MAX_CONCURRENT_GUESTS_TRIAL,
};
use crate::error::{CoreError, Result};

/// Length of the signed prefix of a token: everything up to `signature`.
const SIGNED_PREFIX_LEN: usize = 1 + 4 + 16 + 1 + 32 + 8 + 8 + 8 + 8 + 8 + 32;
/// Total on-wire length of a license token (§12.1).
pub const TOKEN_LEN: usize = SIGNED_PREFIX_LEN + 64;
/// Only token layout version understood by this build. 2: the device is its
/// 32-byte node ID instead of a 16-byte hash of a random id, and the license's
/// own end date rides along (ADR 0173).
pub const TOKEN_VERSION: u8 = 2;
/// Length of a host delegation: one Ed25519 signature (ADR 0173).
pub const DELEGATION_LEN: usize = 64;
/// Longest license proof: a token and a delegation.
pub const MAX_PROOF_LEN: usize = TOKEN_LEN + DELEGATION_LEN;

/// Domain of a device's signature over a broker request (ADR 0173). Distinct
/// from anything else a node key signs, so a request signature can never be
/// replayed as an invite ticket or a delegation, or the other way round.
const BROKER_REQUEST_CONTEXT: &[u8] = b"lumepeer/license/broker-request/v1\0";
/// Domain of a device's signature handing its token to its own machine's
/// host identity (ADR 0173).
const DELEGATION_CONTEXT: &[u8] = b"lumepeer/license/host-delegation/v1\0";

/// Seconds in a day.
const SECS_PER_DAY: u64 = 24 * 60 * 60;

/// Commercial plan carried by a license token (§8.2, §12.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Kept in the wire format only: no install is put on it (ADR 0163), and
    /// the cumulative-time counter it once had is gone (ADR 0172).
    Trial,
    /// Paid: no limit on guests at once (ADR 0173), three days of offline
    /// grace.
    Pro,
    /// Up to 5 concurrent guests, three days of offline grace. Not on sale.
    Team,
    /// No token at all: single guest, [`crate::constants::FREE_DAILY_LIMIT_SECS`]
    /// of sessions a day (ADR 0172), nothing to refresh (ADR 0163). Also what
    /// a paid plan falls back to once its token stops being honoured.
    Free,
}

impl Plan {
    /// Total concurrent screen guests allowed, controller included (§8.2);
    /// `None` for no limit (Pro, ADR 0173). Whatever the number, one guest
    /// controls at a time.
    #[must_use]
    pub const fn max_concurrent_guests(self) -> Option<u8> {
        match self {
            Self::Trial => Some(MAX_CONCURRENT_GUESTS_TRIAL),
            Self::Pro => None,
            Self::Team => Some(MAX_CONCURRENT_GUESTS_TEAM),
            Self::Free => Some(MAX_CONCURRENT_GUESTS_FREE),
        }
    }

    /// Seconds the plan may run without a successful check (§12.3; ADR 0173).
    /// Neither the trial plan nor the free plan has a token to keep alive.
    #[must_use]
    pub const fn offline_grace_secs(self) -> Option<u64> {
        match self {
            Self::Trial | Self::Free => None,
            Self::Pro | Self::Team => Some(LICENSE_OFFLINE_GRACE_SECS),
        }
    }

    /// Whether this is a plan somebody paid for: the ones that lift the free
    /// plan's day, here and on the other side of a session (ADR 0173).
    #[must_use]
    pub const fn is_paid(self) -> bool {
        matches!(self, Self::Pro | Self::Team)
    }

    const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Trial),
            1 => Some(Self::Pro),
            2 => Some(Self::Team),
            3 => Some(Self::Free),
            _ => None,
        }
    }

    /// Plan for a wire byte, falling back to the least privileged plan.
    ///
    /// A row that somehow holds an unknown plan byte must not widen what a
    /// device may do (§2.1), so it reads as `Trial`.
    #[must_use]
    pub const fn from_wire_or_trial(value: u8) -> Self {
        match Self::from_wire(value) {
            Some(plan) => plan,
            None => Self::Trial,
        }
    }

    /// Wire encoding of the plan byte (§12.1).
    #[must_use]
    pub const fn to_wire(self) -> u8 {
        match self {
            Self::Trial => 0,
            Self::Pro => 1,
            Self::Team => 2,
            Self::Free => 3,
        }
    }

    /// Stable lowercase name, for the UI and the logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trial => "trial",
            Self::Pro => "pro",
            Self::Team => "team",
            Self::Free => "free",
        }
    }
}

/// Decoded license token (§12.1; ADR 0173).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseToken {
    /// Layout version.
    pub version: u8,
    /// Broker signing key identifier, enables key rotation (§12.2).
    pub key_id: u32,
    /// License identity.
    pub license_id: [u8; 16],
    /// Plan encoded by the token.
    pub plan: Plan,
    /// Node ID of the one device the token was issued to: its endpoint's
    /// Ed25519 public key (ADR 0173).
    pub node_id: [u8; 32],
    /// Unix seconds the token was issued at.
    pub issued_at: u64,
    /// Unix seconds before which the token is not valid.
    pub not_before: u64,
    /// Unix seconds after which the token is not valid.
    pub expires_at: u64,
    /// Unix seconds the license itself ends at, whatever the token's own
    /// window: what the app warns about (ADR 0173).
    pub license_expires_at: u64,
    /// Feature bitmask.
    pub features: u64,
    /// BLAKE3 of the broker-side payload this token was derived from.
    pub payload_hash: [u8; 32],
    /// Ed25519 signature over the preceding bytes.
    pub signature: [u8; 64],
}

impl LicenseToken {
    /// Parses and cryptographically verifies a token.
    ///
    /// Verification happens before any field is trusted; the caller still has
    /// to check `not_before`/`expires_at` against a clock it trusts (§12.3).
    ///
    /// # Errors
    /// [`CoreError::LicenseDenied`] on wrong length, unknown version, unknown
    /// plan or invalid signature. The reason string never contains token bytes
    /// (§15).
    pub fn parse_and_verify(bytes: &[u8], key: &VerifyingKey) -> Result<Self> {
        if bytes.len() != TOKEN_LEN {
            return Err(CoreError::LicenseDenied {
                reason: "malformed license token".to_owned(),
            });
        }
        let (signed, signature_bytes) = bytes.split_at(SIGNED_PREFIX_LEN);

        let mut signature = [0u8; 64];
        signature.copy_from_slice(signature_bytes);
        key.verify_strict(signed, &Signature::from_bytes(&signature))
            .map_err(|_| CoreError::LicenseDenied {
                reason: "invalid license signature".to_owned(),
            })?;

        let mut cursor = Cursor::new(signed);
        let version = cursor.u8();
        if version != TOKEN_VERSION {
            return Err(CoreError::LicenseDenied {
                reason: "unsupported license token version".to_owned(),
            });
        }
        let key_id = cursor.u32();
        let license_id = cursor.array16();
        let plan = Plan::from_wire(cursor.u8()).ok_or_else(|| CoreError::LicenseDenied {
            reason: "unknown plan in license token".to_owned(),
        })?;

        Ok(Self {
            version,
            key_id,
            license_id,
            plan,
            node_id: cursor.array32(),
            issued_at: cursor.u64(),
            not_before: cursor.u64(),
            expires_at: cursor.u64(),
            license_expires_at: cursor.u64(),
            features: cursor.u64(),
            payload_hash: cursor.array32(),
            signature,
        })
    }

    /// Whether `now` (Unix seconds) is inside `[not_before, expires_at]`,
    /// allowing [`LICENSE_REQUEST_MAX_SKEW_SECS`] before `not_before`: the
    /// broker stamps it with its own clock, and a device a second behind it
    /// would otherwise read a license it has just been issued as not yet
    /// valid.
    #[must_use]
    pub const fn is_valid_at(&self, now: u64) -> bool {
        now.saturating_add(LICENSE_REQUEST_MAX_SKEW_SECS) >= self.not_before
            && now <= self.expires_at
    }

    /// Seconds left before `expires_at`, saturating at zero.
    #[must_use]
    pub const fn seconds_left(&self, now: u64) -> u64 {
        self.expires_at.saturating_sub(now)
    }

    /// Serializes the signed prefix: every byte the signature covers (§12.1).
    #[must_use]
    pub fn signed_prefix(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(SIGNED_PREFIX_LEN);
        out.push(self.version);
        out.extend_from_slice(&self.key_id.to_be_bytes());
        out.extend_from_slice(&self.license_id);
        out.push(self.plan.to_wire());
        out.extend_from_slice(&self.node_id);
        out.extend_from_slice(&self.issued_at.to_be_bytes());
        out.extend_from_slice(&self.not_before.to_be_bytes());
        out.extend_from_slice(&self.expires_at.to_be_bytes());
        out.extend_from_slice(&self.license_expires_at.to_be_bytes());
        out.extend_from_slice(&self.features.to_be_bytes());
        out.extend_from_slice(&self.payload_hash);
        out
    }

    /// Serializes the whole token, signature included.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.signed_prefix();
        out.extend_from_slice(&self.signature);
        out
    }

    /// Signs `self` with the broker key, filling in [`Self::signature`].
    ///
    /// Only the broker ever calls this; clients verify (§12.1).
    pub fn sign(&mut self, key: &ed25519_dalek::SigningKey) {
        use ed25519_dalek::Signer as _;
        self.signature = key.sign(&self.signed_prefix()).to_bytes();
    }

    /// Which of the `LICENSE_WARN_BEFORE_SECS` thresholds `now` has just
    /// crossed, given the previous evaluation at `previous` (§9.1, §12).
    ///
    /// Returns the threshold itself, so the caller can put it into
    /// `LicenseWarn { seconds_left }`.
    #[must_use]
    pub fn warning_crossed(&self, previous: u64, now: u64) -> Option<u64> {
        let before = self.seconds_left(previous);
        let after = self.seconds_left(now);
        LICENSE_WARN_BEFORE_SECS
            .into_iter()
            .find(|threshold| before > *threshold && after <= *threshold)
    }
}

/// The bytes a device signs with its node key to call the broker as itself
/// (ADR 0173): the route, the node ID and the time, under a domain of their
/// own.
#[must_use]
pub fn broker_request_message(path: &str, node_id: &[u8; 32], timestamp: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(BROKER_REQUEST_CONTEXT.len() + path.len() + 1 + 32 + 8);
    out.extend_from_slice(BROKER_REQUEST_CONTEXT);
    out.extend_from_slice(path.as_bytes());
    out.push(0);
    out.extend_from_slice(node_id);
    out.extend_from_slice(&timestamp.to_be_bytes());
    out
}

/// Whether `timestamp` on a signed broker request is close enough to `now`
/// to be taken as fresh (ADR 0173).
#[must_use]
pub const fn request_is_fresh(timestamp: u64, now: u64) -> bool {
    timestamp.abs_diff(now) <= LICENSE_REQUEST_MAX_SKEW_SECS
}

/// The bytes a device signs with its node key to let `host` — its own
/// machine's host identity (ADR 0169) — show the token whose signature is
/// `token_signature` as its own (ADR 0173). Bound to that one token, so it
/// ends with it.
#[must_use]
pub fn delegation_message(token_signature: &[u8; 64], host: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(DELEGATION_CONTEXT.len() + 64 + 32);
    out.extend_from_slice(DELEGATION_CONTEXT);
    out.extend_from_slice(token_signature);
    out.extend_from_slice(host);
    out
}

/// Whether `signature` over `message` was made with the key whose public half
/// is `node_id`.
#[must_use]
pub fn verify_node_signature(node_id: &[u8; 32], message: &[u8], signature: &[u8]) -> bool {
    let Ok(signature) = <[u8; 64]>::try_from(signature) else {
        return false;
    };
    VerifyingKey::from_bytes(node_id).is_ok_and(|key| {
        key.verify_strict(message, &Signature::from_bytes(&signature))
            .is_ok()
    })
}

/// A paid license somebody showed, as it was honoured (ADR 0173).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HonouredLicense {
    /// Its plan; always a paid one.
    pub plan: Plan,
    /// Unix seconds until which it is honoured: the token's own end, or
    /// [`LICENSE_OFFLINE_GRACE_SECS`] after it was issued, whichever is first.
    pub until: u64,
}

/// Decides, with no network, whether the license proof `proof` lets
/// `presenter` off the free plan at `now` (ADR 0173).
///
/// A proof is a token, and optionally a delegation: the token's own device
/// signing that `presenter` — its machine's host identity — may show it. It
/// is honoured only if the broker `key` signed the token, its plan is paid,
/// `now` is inside its window (allowing [`LICENSE_REQUEST_MAX_SKEW_SECS`] for
/// a clock a little behind), it was issued no longer than
/// [`LICENSE_OFFLINE_GRACE_SECS`] ago — or a license revoked at the broker
/// would work forever — and it names `presenter`, directly or through the
/// delegation.
#[must_use]
pub fn honour_proof(
    proof: &[u8],
    key: &VerifyingKey,
    presenter: &[u8; 32],
    now: u64,
) -> Option<HonouredLicense> {
    if proof.len() != TOKEN_LEN && proof.len() != MAX_PROOF_LEN {
        return None;
    }
    let (token, delegation) = proof.split_at(TOKEN_LEN);
    let token = LicenseToken::parse_and_verify(token, key).ok()?;
    let fresh_until = token.issued_at.saturating_add(LICENSE_OFFLINE_GRACE_SECS);
    let inside = token.is_valid_at(now) && now <= fresh_until;
    if !token.plan.is_paid() || !inside {
        return None;
    }
    let bound = if delegation.is_empty() {
        token.node_id == *presenter
    } else {
        verify_node_signature(
            &token.node_id,
            &delegation_message(&token.signature, presenter),
            delegation,
        )
    };
    bound.then_some(HonouredLicense {
        plan: token.plan,
        until: token.expires_at.min(fresh_until),
    })
}

/// A proof of `token`, shown by the device it names (`delegation` `None`) or
/// by that device's own host identity (ADR 0173).
#[must_use]
pub fn encode_proof(token: &[u8], delegation: Option<&[u8; DELEGATION_LEN]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(MAX_PROOF_LEN);
    out.extend_from_slice(token);
    if let Some(delegation) = delegation {
        out.extend_from_slice(delegation);
    }
    out
}

/// Which of [`LICENSE_EXPIRY_WARN_DAYS`] is due for a license ending at
/// `license_expires_at`, given the nearest one already shown for that end
/// (ADR 0173). Each is shown once; when several came due at once (the app was
/// not running), only the nearest one is. `None` once the license has ended:
/// that is said otherwise.
#[must_use]
pub fn expiry_warning_due(license_expires_at: u64, now: u64, shown: Option<u64>) -> Option<u64> {
    let left = license_expires_at.checked_sub(now)?;
    let due = LICENSE_EXPIRY_WARN_DAYS
        .into_iter()
        .filter(|days| left <= days.saturating_mul(SECS_PER_DAY))
        .min()?;
    shown.is_none_or(|shown| due < shown).then_some(due)
}

/// What the license layer allows right now (§12.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LicenseDecision {
    /// Sessions may start and continue.
    Allow {
        /// Plan in force.
        plan: Plan,
        /// Seconds left in the current window, if bounded.
        seconds_left: Option<u64>,
    },
    /// Existing sessions continue on the monotonic timer, but no new session
    /// may start until an online check succeeds. This is the clock-rollback row
    /// of §12.4: the active session is additionally capped by
    /// `CLOCK_ROLLBACK_ACTIVE_SESSION_CUTOFF_SECS`.
    DenyNewSession {
        /// Reason, safe for the UI and free of secrets (§15).
        reason: &'static str,
        /// Hard cap for any session still running.
        cutoff_secs: u64,
    },
    /// The token is not honoured: the install runs on [`Plan::Free`] until an
    /// online check brings a valid one back (ADR 0163).
    Deny {
        /// Reason, safe for the UI and free of secrets (§15).
        reason: &'static str,
    },
}

impl LicenseDecision {
    /// Plan sessions run under: the token's plan while it is allowed,
    /// [`Plan::Free`] otherwise (ADR 0163).
    #[must_use]
    pub const fn plan_in_force(&self) -> Plan {
        match self {
            Self::Allow { plan, .. } => *plan,
            Self::DenyNewSession { .. } | Self::Deny { .. } => Plan::Free,
        }
    }
}

/// Client-side license state: the single place that implements the offline
/// table of §12.4.
///
/// Wall-clock time is untrusted input here. Rollback is detected by keeping the
/// highest wall clock seen so far, and any duration that has to be trustworthy
/// is measured on [`Instant`] instead (§12.3).
#[derive(Debug)]
pub struct LicenseGuard {
    token: Option<LicenseToken>,
    /// Highest wall clock observed, for rollback detection.
    high_water_wall: u64,
    /// Wall clock of the last successful check.
    last_heartbeat_wall: u64,
    /// Set once a rollback is seen; cleared by a successful online check.
    rollback_seen: bool,
}

impl LicenseGuard {
    /// Starts from a cached token, as validated at `now` (Unix seconds).
    #[must_use]
    pub fn new(token: Option<LicenseToken>, now: u64) -> Self {
        Self {
            token,
            high_water_wall: now,
            last_heartbeat_wall: now,
            rollback_seen: false,
        }
    }

    /// Replaces the cached token after a refresh and clears the rollback flag:
    /// a successful online exchange is exactly the check §12.4 asks for.
    pub fn on_online_check(&mut self, token: Option<LicenseToken>, now: u64) {
        if token.is_some() {
            self.token = token;
        }
        self.last_heartbeat_wall = now;
        self.high_water_wall = self.high_water_wall.max(now);
        self.rollback_seen = false;
    }

    /// Records a successful heartbeat (§12.2).
    pub fn on_heartbeat(&mut self, now: u64) {
        self.last_heartbeat_wall = now;
        self.high_water_wall = self.high_water_wall.max(now);
        self.rollback_seen = false;
    }

    /// Cached token, if any.
    #[must_use]
    pub const fn token(&self) -> Option<&LicenseToken> {
        self.token.as_ref()
    }

    /// Whether a wall-clock rollback is currently held against this install.
    #[must_use]
    pub const fn rollback_seen(&self) -> bool {
        self.rollback_seen
    }

    /// Until when the cached token is honoured with no further check: its own
    /// end, or the offline grace after the last check, whichever is first
    /// (ADR 0173). `None` without a paid token.
    #[must_use]
    pub fn honoured_until(&self) -> Option<u64> {
        let token = self.token.as_ref()?;
        let grace = token.plan.offline_grace_secs()?;
        Some(
            token
                .expires_at
                .min(self.last_heartbeat_wall.saturating_add(grace)),
        )
    }

    /// Feeds the current wall clock in and decides what is allowed (§12.4).
    ///
    /// Going backwards at all is treated as a rollback: the client has no
    /// trustworthy way to tell a small backwards step from a large one, and
    /// §24.5 says to prefer the safe reading.
    pub fn evaluate(&mut self, now: u64) -> LicenseDecision {
        if now < self.high_water_wall {
            self.rollback_seen = true;
        } else {
            self.high_water_wall = now;
        }

        // No token is the free plan, not a failure: there is nothing to
        // expire, refresh or roll back (ADR 0163).
        let Some(token) = self.token.as_ref() else {
            return LicenseDecision::Allow {
                plan: Plan::Free,
                seconds_left: None,
            };
        };

        if self.rollback_seen {
            return LicenseDecision::DenyNewSession {
                reason: "system clock rolled back; an online check is required",
                cutoff_secs: CLOCK_ROLLBACK_ACTIVE_SESSION_CUTOFF_SECS,
            };
        }

        if !token.is_valid_at(now) {
            return LicenseDecision::Deny {
                reason: "the license token is outside its validity window",
            };
        }

        if let Some(grace) = token.plan.offline_grace_secs() {
            let offline_for = now.saturating_sub(self.last_heartbeat_wall);
            if offline_for > grace {
                return LicenseDecision::Deny {
                    reason: "offline grace elapsed without a successful heartbeat",
                };
            }
        }

        LicenseDecision::Allow {
            plan: token.plan,
            seconds_left: Some(token.seconds_left(now)),
        }
    }
}

/// Little helper over the fixed-width token layout; every read is bounded by
/// the length check in [`LicenseToken::parse_and_verify`].
struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Cursor<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn take<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0u8; N];
        let end = self.offset + N;
        out.copy_from_slice(&self.bytes[self.offset..end]);
        self.offset = end;
        out
    }

    fn u8(&mut self) -> u8 {
        self.take::<1>()[0]
    }

    fn u32(&mut self) -> u32 {
        u32::from_be_bytes(self.take::<4>())
    }

    fn u64(&mut self) -> u64 {
        u64::from_be_bytes(self.take::<8>())
    }

    fn array16(&mut self) -> [u8; 16] {
        self.take::<16>()
    }

    fn array32(&mut self) -> [u8; 32] {
        self.take::<32>()
    }
}

/// TEMPORARY, REMOVE BEFORE THE 1.0.0 RELEASE (ADR 0182): the owner's own
/// computer, whose sessions the free plan's daily allowance never counts,
/// warns or ends, on either side. Its host identity (the session host's) and
/// its client's guest identity (ADR 0169 §3).
///
/// A stopgap while no build has a broker to issue the owner a license
/// (ADR 0172). The test `owner_nodes_are_gone_by_one_point_zero` fails the
/// build from version 1.0.0 on while this list is not empty.
pub const OWNER_UNLIMITED_NODES: &[[u8; 32]] = &[
    node_hex("e56733aecb420d4598b2f73831423032f9e12fd42acaeb3bd92afc264daf9bd5"),
    node_hex("068f64738408000f6a4ca85bd18f221f39bb98d447564b870875566fbfa1bc78"),
];

/// A node ID written as 64 lowercase hex digits, decoded at compile time.
const fn node_hex(hex: &str) -> [u8; 32] {
    const fn digit(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => panic!("a node id is lowercase hex"),
        }
    }
    let hex = hex.as_bytes();
    assert!(hex.len() == 64, "a node id is 64 hex digits");
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = (digit(hex[2 * i]) << 4) | digit(hex[2 * i + 1]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    /// ADR 0182: the owner's exemption is a stopgap and must not reach 1.0.0.
    #[test]
    fn owner_nodes_are_gone_by_one_point_zero() {
        let major: u32 = env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap();
        assert!(
            major == 0 || std::hint::black_box(OWNER_UNLIMITED_NODES).is_empty(),
            "remove OWNER_UNLIMITED_NODES before the 1.0.0 release (ADR 0182)"
        );
    }

    /// ADR 0182: the ids decode to the keys they were read from.
    #[test]
    fn owner_nodes_decode() {
        assert_eq!(
            OWNER_UNLIMITED_NODES[0][..5],
            [0xe5, 0x67, 0x33, 0xae, 0xcb]
        );
        assert_eq!(
            OWNER_UNLIMITED_NODES[1][..5],
            [0x06, 0x8f, 0x64, 0x73, 0x84]
        );
    }

    use ed25519_dalek::{Signer as _, SigningKey};

    use super::*;

    fn signing_key() -> SigningKey {
        SigningKey::from_bytes(&[5u8; 32])
    }

    fn device_key() -> SigningKey {
        SigningKey::from_bytes(&[8u8; 32])
    }

    fn node_of(key: &SigningKey) -> [u8; 32] {
        key.verifying_key().to_bytes()
    }

    fn token_for(node_id: [u8; 32], plan: Plan, issued_at: u64, expires_at: u64) -> LicenseToken {
        let mut token = LicenseToken {
            version: TOKEN_VERSION,
            key_id: 1,
            license_id: [7u8; 16],
            plan,
            node_id,
            issued_at,
            not_before: issued_at,
            expires_at,
            license_expires_at: u64::MAX,
            features: 0,
            payload_hash: [0u8; 32],
            signature: [0u8; 64],
        };
        token.sign(&signing_key());
        token
    }

    fn token(plan: Plan, not_before: u64, expires_at: u64) -> LicenseToken {
        token_for([9u8; 32], plan, not_before, expires_at)
    }

    #[test]
    fn a_signed_token_round_trips_and_verifies() {
        let issued = token(Plan::Pro, 1_000, 2_000);
        let bytes = issued.encode();
        assert_eq!(bytes.len(), TOKEN_LEN);
        let parsed =
            LicenseToken::parse_and_verify(&bytes, &signing_key().verifying_key()).unwrap();
        assert_eq!(parsed, issued);
    }

    #[test]
    fn a_tampered_field_fails_verification() {
        let mut bytes = token(Plan::Pro, 1_000, 2_000).encode();
        // Flip the plan byte: Pro becomes Team without a matching signature.
        bytes[21] = Plan::Team.to_wire();
        assert!(LicenseToken::parse_and_verify(&bytes, &signing_key().verifying_key()).is_err());
    }

    #[test]
    fn another_key_does_not_verify() {
        let bytes = token(Plan::Team, 0, 10).encode();
        let other = SigningKey::from_bytes(&[6u8; 32]).verifying_key();
        assert!(LicenseToken::parse_and_verify(&bytes, &other).is_err());
    }

    #[test]
    fn warnings_fire_once_per_threshold() {
        let issued = token(Plan::Pro, 0, 1_000);
        // Crossing 300 seconds left.
        assert_eq!(issued.warning_crossed(600, 700), Some(300));
        // Staying inside the same band does not warn again.
        assert_eq!(issued.warning_crossed(700, 800), None);
        // Crossing 60 seconds left.
        assert_eq!(issued.warning_crossed(900, 950), Some(60));
    }

    #[test]
    fn a_fresh_token_is_honoured_by_a_clock_a_little_behind_the_brokers() {
        // The broker stamps `not_before` with its own clock; a device whose
        // clock is a second behind it just activated, and must not read its
        // new license as "outside its validity window" — the same allowance
        // `honour_proof` gives the host.
        let not_before = 10_000;
        for behind in [1, LICENSE_REQUEST_MAX_SKEW_SECS] {
            let now = not_before - behind;
            let mut guard = LicenseGuard::new(Some(token(Plan::Pro, not_before, 20_000)), now);
            assert_eq!(
                guard.evaluate(now),
                LicenseDecision::Allow {
                    plan: Plan::Pro,
                    seconds_left: Some(20_000 - now)
                },
                "{behind} s behind"
            );
        }
        let now = not_before - LICENSE_REQUEST_MAX_SKEW_SECS - 1;
        let mut guard = LicenseGuard::new(Some(token(Plan::Pro, not_before, 20_000)), now);
        assert!(matches!(guard.evaluate(now), LicenseDecision::Deny { .. }));
    }

    #[test]
    fn a_valid_token_allows_and_reports_the_time_left() {
        let mut guard = LicenseGuard::new(Some(token(Plan::Pro, 0, 1_000)), 0);
        assert_eq!(
            guard.evaluate(400),
            LicenseDecision::Allow {
                plan: Plan::Pro,
                seconds_left: Some(600)
            }
        );
    }

    #[test]
    fn no_token_is_the_free_plan_without_a_time_limit() {
        let mut guard = LicenseGuard::new(None, 0);
        let decision = guard.evaluate(0);
        assert_eq!(
            decision,
            LicenseDecision::Allow {
                plan: Plan::Free,
                seconds_left: None
            }
        );
        // Neither a year offline nor a clock rollback ends it.
        assert_eq!(
            guard.evaluate(365 * SECS_PER_DAY).plan_in_force(),
            Plan::Free
        );
        assert!(!matches!(
            guard.evaluate(5),
            LicenseDecision::DenyNewSession { .. }
        ));
    }

    #[test]
    fn a_denied_paid_token_falls_back_to_free() {
        let mut guard = LicenseGuard::new(Some(token(Plan::Team, 0, 1_000)), 0);
        assert_eq!(guard.evaluate(500).plan_in_force(), Plan::Team);
        let expired = guard.evaluate(2_000);
        assert!(matches!(expired, LicenseDecision::Deny { .. }));
        assert_eq!(expired.plan_in_force(), Plan::Free);
    }

    /// ADR 0173: three days from the last check, to the second, for every
    /// paid plan; a check starts them again.
    #[test]
    fn the_offline_grace_is_three_days_and_ends_in_a_deny() {
        for plan in [Plan::Pro, Plan::Team] {
            let mut guard = LicenseGuard::new(Some(token(plan, 0, u64::MAX)), 0);
            let inside = 3 * SECS_PER_DAY;
            assert_eq!(guard.honoured_until(), Some(inside));
            assert!(matches!(
                guard.evaluate(inside),
                LicenseDecision::Allow { .. }
            ));
            assert!(matches!(
                guard.evaluate(inside + 1),
                LicenseDecision::Deny { .. }
            ));
            // A check resets the window.
            guard.on_heartbeat(inside + 1);
            assert!(matches!(
                guard.evaluate(inside + 2),
                LicenseDecision::Allow { .. }
            ));
            assert_eq!(guard.honoured_until(), Some(2 * inside + 1));
        }
    }

    #[test]
    fn a_clock_rollback_blocks_new_sessions_and_caps_the_active_one() {
        let mut guard = LicenseGuard::new(Some(token(Plan::Team, 0, u64::MAX)), 0);
        assert!(matches!(
            guard.evaluate(10_000),
            LicenseDecision::Allow { .. }
        ));

        let decision = guard.evaluate(9_000);
        assert_eq!(
            decision,
            LicenseDecision::DenyNewSession {
                reason: "system clock rolled back; an online check is required",
                cutoff_secs: CLOCK_ROLLBACK_ACTIVE_SESSION_CUTOFF_SECS,
            }
        );
        assert!(guard.rollback_seen());

        // Only an online check clears it; time moving forward again does not.
        assert!(matches!(
            guard.evaluate(10_001),
            LicenseDecision::DenyNewSession { .. }
        ));
        guard.on_online_check(None, 10_002);
        assert!(matches!(
            guard.evaluate(10_003),
            LicenseDecision::Allow { .. }
        ));
    }

    #[test]
    fn plan_limits_follow_constants() {
        assert_eq!(Plan::Trial.max_concurrent_guests(), Some(1));
        assert_eq!(Plan::Pro.max_concurrent_guests(), None);
        assert_eq!(Plan::Team.max_concurrent_guests(), Some(5));
        assert_eq!(Plan::Free.max_concurrent_guests(), Some(1));
        assert_eq!(Plan::Trial.offline_grace_secs(), None);
        assert_eq!(Plan::Free.offline_grace_secs(), None);
        assert!(Plan::Pro.is_paid() && Plan::Team.is_paid());
        assert!(!Plan::Free.is_paid() && !Plan::Trial.is_paid());
        assert_eq!(Plan::from_wire_or_trial(Plan::Free.to_wire()), Plan::Free);
    }

    #[test]
    fn short_token_is_rejected() {
        let key = VerifyingKey::from_bytes(&[0u8; 32]);
        if let Ok(key) = key {
            assert!(LicenseToken::parse_and_verify(&[0u8; 8], &key).is_err());
        }
    }

    /// ADR 0173: the other side honours a token offline only when the broker
    /// signed it, it is paid, current, fresh and names the device showing it.
    #[test]
    fn a_proof_is_honoured_only_for_the_device_it_names() {
        let broker = signing_key().verifying_key();
        let device = node_of(&device_key());
        let now = 10_000;
        let good = token_for(device, Plan::Pro, now - 100, now + 1_000).encode();
        assert_eq!(
            honour_proof(&good, &broker, &device, now),
            Some(HonouredLicense {
                plan: Plan::Pro,
                until: now + 1_000
            })
        );
        // Someone else's node ID.
        assert_eq!(honour_proof(&good, &broker, &[1u8; 32], now), None);
        // A forged signature.
        let forged = {
            let mut token = token_for(device, Plan::Pro, now - 100, now + 1_000);
            token.sign(&SigningKey::from_bytes(&[6u8; 32]));
            token.encode()
        };
        assert_eq!(honour_proof(&forged, &broker, &device, now), None);
        // Expired.
        assert_eq!(honour_proof(&good, &broker, &device, now + 1_001), None);
        // Issued more than three days ago, however long it says it lives.
        let stale = token_for(device, Plan::Pro, 0, u64::MAX).encode();
        let three_days = LICENSE_OFFLINE_GRACE_SECS;
        assert!(honour_proof(&stale, &broker, &device, three_days).is_some());
        assert_eq!(honour_proof(&stale, &broker, &device, three_days + 1), None);
        // A free or trial token lifts nothing.
        for plan in [Plan::Free, Plan::Trial] {
            let unpaid = token_for(device, plan, now, now + 1_000).encode();
            assert_eq!(honour_proof(&unpaid, &broker, &device, now), None);
        }
        // Garbage.
        assert_eq!(honour_proof(&good[1..], &broker, &device, now), None);
    }

    /// ADR 0173: a device's own host identity shows its token with the
    /// device's signature naming that host, and nobody else can.
    #[test]
    fn a_delegated_proof_is_honoured_for_the_host_it_names() {
        let broker = signing_key().verifying_key();
        let device = device_key();
        let host = [4u8; 32];
        let now = 10_000;
        let token = token_for(node_of(&device), Plan::Pro, now, now + 1_000);
        let delegation = device
            .sign(&delegation_message(&token.signature, &host))
            .to_bytes();
        let proof = encode_proof(&token.encode(), Some(&delegation));
        assert_eq!(proof.len(), MAX_PROOF_LEN);
        assert!(honour_proof(&proof, &broker, &host, now).is_some());
        assert_eq!(honour_proof(&proof, &broker, &[3u8; 32], now), None);
        // Signed by anyone but the device the token names.
        let stranger = SigningKey::from_bytes(&[2u8; 32])
            .sign(&delegation_message(&token.signature, &host))
            .to_bytes();
        let proof = encode_proof(&token.encode(), Some(&stranger));
        assert_eq!(honour_proof(&proof, &broker, &host, now), None);
    }

    #[test]
    fn a_broker_request_signature_is_bound_to_its_route_and_time() {
        let device = device_key();
        let node = node_of(&device);
        let message = broker_request_message("/v1/license/refresh", &node, 77);
        let signature = device.sign(&message).to_bytes();
        assert!(verify_node_signature(&node, &message, &signature));
        let other = broker_request_message("/v1/license/revoke", &node, 77);
        assert!(!verify_node_signature(&node, &other, &signature));
        assert!(!verify_node_signature(&node, &message, &signature[1..]));
        assert!(request_is_fresh(100, 100 + LICENSE_REQUEST_MAX_SKEW_SECS));
        assert!(!request_is_fresh(100, 101 + LICENSE_REQUEST_MAX_SKEW_SECS));
    }

    /// ADR 0173: 30, 5 and 1 day before the end, each once.
    #[test]
    fn each_expiry_warning_is_due_once() {
        let end = 100 * SECS_PER_DAY;
        assert_eq!(expiry_warning_due(end, end - 31 * SECS_PER_DAY, None), None);
        assert_eq!(
            expiry_warning_due(end, end - 30 * SECS_PER_DAY, None),
            Some(30)
        );
        assert_eq!(
            expiry_warning_due(end, end - 20 * SECS_PER_DAY, Some(30)),
            None
        );
        assert_eq!(
            expiry_warning_due(end, end - 5 * SECS_PER_DAY, Some(30)),
            Some(5)
        );
        assert_eq!(
            expiry_warning_due(end, end - SECS_PER_DAY, Some(5)),
            Some(1)
        );
        assert_eq!(expiry_warning_due(end, end - 60, Some(1)), None);
        // Several due at once: only the nearest.
        assert_eq!(expiry_warning_due(end, end - 60, None), Some(1));
        // Ended: not a warning any more.
        assert_eq!(expiry_warning_due(end, end + 1, None), None);
    }

    /// What `tests/fuzz/fuzz_targets/license_token.rs` asserts, held on every
    /// run (CI only compiles the fuzz targets), and the stronger half the
    /// fuzzer cannot reach: no single flipped bit anywhere in a real signed
    /// token — signed prefix or signature — still verifies.
    #[test]
    fn no_bit_flip_of_a_signed_token_verifies() {
        let key = signing_key().verifying_key();
        let bytes = token(Plan::Pro, 1_000, 2_000).encode();
        assert!(LicenseToken::parse_and_verify(&bytes, &key).is_ok());
        // One bit of every byte, walking the bit position along, and every
        // bit of the bytes whose meaning matters most: the version, the plan,
        // and the first and last bytes of the signature. All of them would
        // take ~18 s of debug-build signature checks for no more coverage.
        let mut flips: Vec<(usize, u32)> = (0..bytes.len()).zip((0..8u32).cycle()).collect();
        for at in [0, 21, SIGNED_PREFIX_LEN, TOKEN_LEN - 1] {
            flips.extend((0..8).map(|bit| (at, bit)));
        }
        for (at, bit) in flips {
            let mut flipped = bytes.clone();
            flipped[at] ^= 1 << bit;
            assert!(
                LicenseToken::parse_and_verify(&flipped, &key).is_err(),
                "flipping bit {bit} of byte {at} still verifies"
            );
        }
        for len in [0, 1, TOKEN_LEN - 1, TOKEN_LEN + 1, 2 * TOKEN_LEN] {
            let mut resized = bytes.clone();
            resized.resize(len, 0);
            assert!(
                LicenseToken::parse_and_verify(&resized, &key).is_err(),
                "{len}"
            );
        }
    }

    #[test]
    fn random_bytes_never_verify() {
        let key = signing_key().verifying_key();
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        for _ in 0..2_000 {
            let bytes: Vec<u8> = (0..TOKEN_LEN)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    state.to_le_bytes()[0]
                })
                .collect();
            assert!(LicenseToken::parse_and_verify(&bytes, &key).is_err());
        }
    }
}
