//! The transport's own numbers. Nothing here is a product's choice; what a
//! product chooses is in [`crate::settings::AppSettings`].
//!
//! Three of them are also `lumepeer-core`'s, which the transport does not
//! depend on; a test in [`crate::app`] holds the two copies together.

/// Width of the random invite identifier (§7).
pub const INVITE_ID_BITS: usize = 128;
/// Maximum size of one media frame payload on `rd/media/1`, checked before
/// allocation exactly as `MAX_CONTROL_FRAME_BYTES` is on the control channel
/// (§3.2, §9.1). Encoded video needs far more room than a control message, but
/// still a bound: even at the `ABR_MAX_BITRATE_KBPS` ceiling a single keyframe
/// stays well below this. It is deliberately at or under
/// `lumepeer_media::decode::SLOT_PAYLOAD_BYTES`, so a frame that passed this
/// check always fits the decoder's shared-memory slot.
///
/// Equal to that slot rather than half of it since `MAX_STREAM_PIXELS`: an
/// intra frame of a 4K desktop, encoded at a quality preset's bitrate, is the
/// one frame in the stream that can genuinely approach a megabyte or three,
/// and dropping it is worse than carrying it - everything after it references
/// it, so the guest sees nothing at all until the next one.
///
/// It did **not** have to move when `MAX_STREAM_PIXELS` did (ADR 0074),
/// and the reason is that it was never a function of the picture's size. What
/// bounds an encoded frame is rate control: at `ABR_MAX_BITRATE_KBPS` a
/// whole *second* of video is 3.1 MiB, so one frame cannot reach this bound
/// without the encoder having ignored its own bitrate — which is what the
/// assertion below states, and it holds at any resolution. Measured on real
/// hardware to check the arithmetic against reality: a 4K intra frame at that
/// ceiling came out at 368 KiB on H.264 and 1.3 MiB on AV1, 4.4% and 15.8% of
/// this bound (`encode::windows::tests::what_a_picture_above_4k_costs`).
pub const MAX_MEDIA_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// Upper bound on the random padding added inside each obfuscated datagram
/// (task 17 Fase 2, ADR 0051).
///
/// The obfuscation codec seals `len || payload || padding` under AEAD, so the
/// padding is invisible on the wire (uniform ciphertext) and its only job is
/// to blur the datagram-length distribution — otherwise the stream would carry
/// a new fixed-length signature in place of the QUIC one it removes. Each
/// datagram draws a fresh padding length in `0..=OBFUSCATE_PADDING_MAX_BYTES`.
/// Kept small so the fixed envelope overhead plus this bound stays well inside
/// a path MTU; the endpoint-integration step (ADR 0051, §5) subtracts the
/// envelope overhead and this bound from the QUIC max datagram size.
pub const OBFUSCATE_PADDING_MAX_BYTES: usize = 128;
/// How long to wait for one STUN server's Binding response before giving up on
/// it and trying the next (task 17, ADR 0052).
///
/// A single stateless request/response over UDP, used only to learn this
/// device's public reflexive address for a serverless invite — never to carry
/// session data. Short, because a server that does not answer promptly is one
/// to move past, not to wait on; the caller walks a list of servers and the
/// mapping it wants is the same for all of them.
pub const STUN_QUERY_TIMEOUT_MS: u64 = 3_000;
/// How often a guest that is dialing asks every reflector again until one
/// answers (ADR 0208).
pub const STUN_REPEAT_MS: u64 = 1_000;
/// How many times it asks before the dial goes on without a knock.
pub const STUN_ROUNDS: u32 = 10;
/// Keep-alive interval on the obfuscated QUIC transport (task 17, ADR 0052).
/// Mandatory: without a keep-alive the QUIC idle timeout closes an otherwise
/// healthy path at ~30 s, which was once mistaken for a DPI drop
/// (project-lumepeer-quic-vs-relay-transport). Must stay below
/// [`QUIC_MAX_IDLE_TIMEOUT_SECS`].
///
/// Two seconds since ADR 0123, for two reasons. The idle timeout below is
/// only as short as it can be made while two keep-alives in a row may still
/// go missing. And the two ends of a path that dies notice it within one
/// keep-alive of each other, so the guest's first resume
/// (`RESUME_RETRY_SECS` after its own notice) lands on a host that has
/// already parked the session instead of one that refuses the claim.
pub const QUIC_KEEPALIVE_SECS: u64 = 2;
/// Idle timeout on the obfuscated QUIC transport (task 17, ADR 0052), and so
/// how long a session sits on a frozen picture before anything notices the
/// path is gone.
///
/// Eight seconds since ADR 0123 (twenty since ADR 0116). Measured between
/// `win` and `beta` on 2026-09-27: the direct path died every three to
/// twenty-five minutes, one direction first, and each time the host noticed
/// after this timeout and the guest after this timeout again, so the picture
/// and the input were gone 20-50 s before the resume even started — which
/// then took one to five seconds. A path that died is given up on quickly
/// and dialed again, because the dial is the cheap part.
pub const QUIC_MAX_IDLE_TIMEOUT_SECS: u64 = 8;
const _: () = assert!(
    QUIC_KEEPALIVE_SECS * 3 < QUIC_MAX_IDLE_TIMEOUT_SECS,
    "two lost keep-alives in a row must not close a healthy path"
);
/// Interval on which a host holding an obfuscated-transport invite open
/// resends a STUN request, to keep its NAT mapping from expiring before a
/// guest dials in (task 17 increment 2, ADR 0053).
///
/// This is what stands in for a synchronized "simultaneous punch": an
/// endpoint-independent NAT mapping, once opened by the host's own STUN
/// query, accepts inbound from any source for as long as it stays alive, so
/// holding it open with a resend on this interval is enough — no channel to
/// coordinate timing with the guest exists or is needed. Comfortably under a
/// typical NAT UDP-binding timeout (commonly 30-120 s) so the mapping never
/// lapses between two resends.
pub const NAT_MAPPING_KEEPALIVE_SECS: u64 = 25;
/// How long the address a guest sends its host's packets to must have been
/// silent before the guest moves to another address the host is talking from,
/// milliseconds (ADR 0134).
///
/// A host whose uplink or NAT mapping changed keeps its session: its packets
/// arrive from the new address, sealed under the invite, and the guest
/// follows them there. Only once the old address has gone quiet, so a copy of
/// an old datagram replayed from somewhere else cannot pull a live path away
/// while the host is still talking on it. Short against the picture — a host
/// streaming video sends every few milliseconds — and far under
/// [`QUIC_MAX_IDLE_TIMEOUT_SECS`].
pub const OBFUSCATED_HOST_MOVE_QUIET_MS: u64 = 500;
/// How long a guest with a live obfuscated connection may hear nothing at all
/// from its host before it knocks again, milliseconds (ADR 0134).
///
/// A knock makes the host punch towards where this guest is now and say where
/// it is now, which is what repairs a path whose NAT on either side moved
/// under it. Above [`QUIC_KEEPALIVE_SECS`], so an idle session that is only
/// exchanging keep-alives never knocks; far enough under
/// [`QUIC_MAX_IDLE_TIMEOUT_SECS`] that the punch lands before QUIC gives up.
pub const OBFUSCATED_SILENCE_REKNOCK_MS: u64 = 2_500;
const _: () = assert!(
    QUIC_KEEPALIVE_SECS * 1_000 < OBFUSCATED_SILENCE_REKNOCK_MS,
    "a session exchanging only keep-alives must never look silent"
);
const _: () = assert!(
    OBFUSCATED_SILENCE_REKNOCK_MS + RENDEZVOUS_REPUNCH_SECS * 1_000
        < QUIC_MAX_IDLE_TIMEOUT_SECS * 1_000,
    "two knocks must fit before the idle timeout closes the connection"
);
const _: () = assert!(
    OBFUSCATED_HOST_MOVE_QUIET_MS < OBFUSCATED_SILENCE_REKNOCK_MS,
    "a guest must follow a host that moved before it starts knocking for one"
);
/// Dial attempts a guest makes over the obfuscated transport before giving up
/// (task 17 increment 2, ADR 0053).
///
/// Kept separate from `DIAL_ATTEMPTS` (ADR 0050): that budget was tuned for
/// iroh relay-flap resonance, a different failure mode than a punch to a
/// freshly learned reflexive address on this transport.
pub const OBFUSCATED_CONNECT_ATTEMPTS: u32 = 5;
/// Backoff between obfuscated-transport dial attempts, milliseconds (task 17
/// increment 2, ADR 0053). See [`OBFUSCATED_CONNECT_ATTEMPTS`].
pub const OBFUSCATED_CONNECT_RETRY_BACKOFF_MS: u64 = 500;
/// How long one obfuscated dial attempt may wait for its handshake before the
/// next one goes out, milliseconds (gap-tasks/22 task 3, ADR 0082).
///
/// A dial on this transport is also the punch: the attempt's own QUIC Initial
/// is the packet that opens this side's mapping and probes the host's, sealed
/// by the same codec as everything else, so there is nothing on the wire that
/// a punch and a session do differently. What the punch needs from the clock
/// is a *cadence*, and an unbounded attempt has none — it waits out
/// [`QUIC_MAX_IDLE_TIMEOUT_SECS`] on a path that answers nothing, so
/// [`OBFUSCATED_CONNECT_ATTEMPTS`] of them become minutes of silence rather
/// than a train of packets.
///
/// Sized to a healthy handshake and not to hope: where the host's mapping is
/// open this is one or two round trips, and where it is not, no length of
/// waiting opens it — a lapsed mapping is a port the invite no longer names,
/// and a filtering NAT drops the second packet exactly as it dropped the
/// first. Attempts are what cover a lost packet or a slow first round trip,
/// so the whole train bounds a failed punch at
/// [`OBFUSCATED_CONNECT_ATTEMPTS`] × (this + [`OBFUSCATED_CONNECT_RETRY_BACKOFF_MS`]).
pub const OBFUSCATED_PUNCH_ATTEMPT_TIMEOUT_MS: u64 = 2_000;
/// Pause between one knock poll finishing and the next starting, seconds
/// (ADR 0113).
///
/// It bounds how long a guest waits for the host's half of the punch, and it
/// is the one recurring cost of the rendezvous: every poll is a DHT lookup.
/// Measured on the public DHT (2026-09-24) a poll takes 7-10 s and about 66
/// requests out and 20 answers in, some 15 KB, so this pause makes a host that
/// keeps an invite open cost roughly 0.8 KB/s. It is sized so that a guest's
/// knock is answered within the obfuscated share of one dial round.
pub const RENDEZVOUS_POLL_SECS: u64 = 25 * 60;
/// How often a host republishes an unchanged rendezvous record, seconds
/// (ADR 0113). DHT nodes drop a mutable item they have not been sent again
/// within about two hours; a changed address is published at once.
pub const RENDEZVOUS_REPUBLISH_SECS: u64 = 30 * 60;
/// Longest one rendezvous lookup may run before the caller takes what it has,
/// seconds (ADR 0113).
pub const RENDEZVOUS_LOOKUP_TIMEOUT_SECS: u64 = 10;
/// A knock older than this when the host first sees it is not answered,
/// seconds (ADR 0113): it is a dial that has long given up, and punching
/// towards it would only send packets at an address nobody is listening on.
pub const RENDEZVOUS_KNOCK_FRESH_SECS: u64 = 120;
/// Packets a host sends towards a guest that knocked, one per
/// [`RENDEZVOUS_PUNCH_INTERVAL_MS`] (ADR 0113). Spread over the guest's own
/// punch train, so one of them is on the wire whichever of its attempts is.
pub const RENDEZVOUS_PUNCH_PACKETS: u32 = 10;
/// Spacing of a host's punch packets, milliseconds (ADR 0113).
pub const RENDEZVOUS_PUNCH_INTERVAL_MS: u64 = 1_000;
/// Shortest time between two trains of punches towards one address, seconds
/// (ADR 0123). A guest's dial knocks about this often; anything faster is
/// somebody using the host's punches as a packet source.
pub const RENDEZVOUS_REPUNCH_SECS: u64 = 3;
/// Most trains of punches a host sends in a minute, towards any addresses
/// (ADR 0123). Knocks are sealed under the invite and signed by nobody, so
/// this is what keeps a holder of the invite from aiming the host's packets
/// at a machine of its choice for as long as it likes.
pub const RENDEZVOUS_PUNCHES_PER_MINUTE: u32 = 12;
/// Longest the TCP connect, TLS handshake and WebSocket upgrade to one
/// signalling relay may take together, seconds (ADR 0116). A relay an ISP
/// blackholes never answers at all, and waiting on it would only delay the
/// reconnect that tries it again.
pub const SIGNAL_CONNECT_TIMEOUT_SECS: u64 = 8;
/// How often an idle connection to a signalling relay is pinged, seconds
/// (ADR 0116). A TSPU-style freeze drops a TCP flow silently, with no RST, so
/// the only way to notice is to ask for an answer and not get one.
pub const SIGNAL_PING_SECS: u64 = 20;
/// Silence after which a signalling relay connection counts as frozen and is
/// replaced, seconds (ADR 0116). Longer than [`SIGNAL_PING_SECS`], so one
/// ping always has had its chance to be answered.
pub const SIGNAL_SILENCE_SECS: u64 = 35;
/// Ceiling of the pause between two connects to one signalling relay,
/// seconds (ADR 0116). The pause doubles from one second while the relay
/// keeps failing, and stays short on purpose: a host whose network was gone
/// for minutes must be listening again within seconds of it coming back, or
/// the guest trying to resume knocks on relays nobody reads.
pub const SIGNAL_RECONNECT_CEILING_SECS: u64 = 15;
/// A signalling message still waiting for its relay's connection after this
/// long is dropped instead of sent, seconds (ADR 0116): by then the dial it
/// belonged to has moved on.
pub const SIGNAL_OUTBOX_FRESH_SECS: u64 = 20;
/// Largest WebSocket message this node takes from a signalling relay, bytes
/// (ADR 0122).
///
/// The relays are public servers nobody here runs, and the library's own
/// default would let each of the eight make this process buffer 64 MiB. A
/// rendezvous event is a few hundred bytes, and nothing a relay says about
/// one comes near this.
pub const SIGNAL_MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// Default Nostr event kind of a rendezvous signal (ADR 0116): in the
/// ephemeral range 20000-29999, which relays pass on and do not keep.
pub const SIGNAL_EVENT_KIND: u32 = 25_116;
