//! Control protocol wire types (design doc §9.1).
//!
//! Serialization is `postcard`; framing (`u32_be length || payload`) lives in
//! `lumepeer-net::framing`, which enforces the length check before allocating.

use serde::{Deserialize, Serialize};

use crate::consent::Role;
use crate::constants::{
    ABR_MIN_BITRATE_KBPS, ABR_MIN_SCALE_PERCENT, CHAT_MAX_BYTES, CLIPBOARD_FILE_LIST_MAX_ENTRIES,
    CLIPBOARD_MAX_BYTES, DEVICE_NAME_MAX_BYTES, DEVICE_OS_MAX_BYTES, DIR_PATH_MAX_BYTES,
    FILE_NAME_MAX_BYTES, FILE_OFFER_MAX_BYTES, MANIFEST_PATH_MAX_BYTES, MAX_CONTROL_FRAME_BYTES,
    MAX_CURSOR_SHAPE_PIXELS, MAX_DIR_ENTRIES_PER_RESPONSE, MAX_DIR_MANIFEST_ENTRIES,
    MAX_DISPLAY_MODES_PER_HOST, MAX_ENCODER_CHOICES, MAX_MONITORS_PER_HOST, MAX_STREAM_PIXELS,
    MAX_WAKE_TARGETS, STREAM_SCALE_MAX_PERCENT, STREAM_SIZE_MIN_PX, TERMINAL_COLS_MAX,
    TERMINAL_ROWS_MAX, TUNNEL_HOST_MAX_BYTES, UNATTENDED_CODE_MAX_BYTES,
    UNATTENDED_PASSWORD_MAX_BYTES, UNATTENDED_PROOF_MAX_ITERATIONS, UNATTENDED_PROOF_MAX_LANES,
    UNATTENDED_PROOF_MAX_MEMORY_KIB, UNATTENDED_PROOF_MAX_MESSAGE_BYTES,
    UNATTENDED_PROOF_MAX_OUTPUT_BYTES, UNATTENDED_PROOF_MAX_SALT_BYTES,
    UNATTENDED_PROOF_MIN_OUTPUT_BYTES, UNATTENDED_PROOF_MIN_SALT_BYTES,
    VIRTUAL_DISPLAY_MAX_REFRESH_HZ, VIRTUAL_DISPLAY_MAX_SCALE_PERCENT, VIRTUAL_DISPLAY_MIN_PX,
};
use crate::error::{CoreError, Result};
use crate::wake::WakeTarget;

/// Logical identifiers at or above this value denote pointer buttons rather
/// than keys.
///
/// §9.1 fixes the field but not the namespace; splitting it here lets the host
/// policy of §8.2 distinguish `PointerClick` from `KeyPress` without a platform
/// scancode table. See docs/adr/0007.
pub const POINTER_BUTTON_LOGICAL_BASE: u32 = 0xF000_0000;

/// `Shift` bit of [`InputEventPayload::modifiers`].
///
/// §9.1 fixes the field but not its bit layout, the same gap `POINTER_BUTTON_
/// LOGICAL_BASE` fills for `logical`. The guest webview's `modifiersOf`
/// (`apps/desktop/src/view-window.ts`) writes exactly these four bits, and the
/// platform injectors of §11 read them back — the X11 one has to, since it
/// needs to know whether the character it was asked for is reachable at the
/// current shift level of the host's own layout.
pub const MODIFIER_SHIFT: u32 = 1 << 0;
/// `Control` bit of [`InputEventPayload::modifiers`].
pub const MODIFIER_CTRL: u32 = 1 << 1;
/// `Alt` bit of [`InputEventPayload::modifiers`].
pub const MODIFIER_ALT: u32 = 1 << 2;
/// `Meta`/`Super`/`Command` bit of [`InputEventPayload::modifiers`].
pub const MODIFIER_META: u32 = 1 << 3;

/// Whether these modifiers make the keystroke a *chord* rather than typing,
/// and so must be pressed by physical key instead of by character (ADR 0065;
/// docs/bugs/17-remote-hotkeys.md).
///
/// The distinction is the whole of why remote hotkeys did not work. A guest
/// webview reports `KeyboardEvent.key`, which is the character its *own*
/// layout puts on the key: 'c' on a US layout, and the Cyrillic 'с' on a
/// Russian one. Typed, that is exactly right and layout-independent — the
/// character the operator meant appears on the host whatever keyboard the
/// host thinks it has. Held under Ctrl it is exactly wrong: an accelerator
/// listens for a *virtual key*, so a host asked for a character produced no
/// Ctrl+C at all, and on a non-Latin layout there was not even a character
/// the host's own layout could reach.
///
/// Shift is deliberately not one of these. It is the one modifier that
/// selects a character rather than commanding with it, and a shifted key sent
/// by position would type whatever the *host's* layout has there.
#[must_use]
pub const fn is_chord(modifiers: u32) -> bool {
    modifiers & (MODIFIER_CTRL | MODIFIER_ALT | MODIFIER_META) != 0
}

/// Whether [`InputEventPayload::logical`] names a *key* rather than a
/// character, and so must be pressed by position wherever a position is known
/// (ADR 0065).
///
/// The encoding is the guest's `NAMED_KEYS` table in
/// `apps/desktop/src/view-window.ts`: the handful of C0 controls it reuses,
/// `DEL`, and the private-use block from `0xe000` that carries the arrows,
/// the modifiers and the function keys. 0 is the guest saying this key has no
/// character meaning at all. Everything else is a Unicode code point.
///
/// This matters beyond tidiness because a modifier's press and its release
/// do not carry the same modifier state: a browser reports `ctrlKey` on the
/// Ctrl *keydown* and not on its keyup, so a rule that looked only at
/// [`is_chord`] pressed the right-hand Ctrl by position and released a
/// generic one — which clears the left-hand key on Windows and leaves the
/// right one held down for the rest of the session. `AltGr` is the right-hand
/// Alt on every European layout, so this is not a corner case
/// (docs/bugs/17-remote-hotkeys.md).
#[must_use]
pub const fn names_a_key(logical: u32) -> bool {
    matches!(
        logical,
        0 | 0x08 | 0x09 | 0x0d | 0x1b | 0x7f | 0xe000..=0xe1ff
    )
}

/// Protocol major version. A mismatch closes the connection before consent (§9.1).
pub const PROTOCOL_MAJOR: u16 = 1;
/// Protocol minor version. Unknown optional features are ignored (§9.1).
///
/// 1: appended `Chat`, `KeyframeRequest`, `CursorShape`, `MonitorsList`,
/// `MonitorSelect`, `PrivacyMode`/`PrivacyModeAck`, `AudioStart`/`AudioStop`,
/// `FileAbort` and `FileChunkAck` after `ResumeHello`; added per-message
/// limit checks in `MessageEnvelope::decode`. Existing variants kept their
/// discriminants, so a MINOR 0 peer decodes every old message unchanged.
///
/// 2: appended [`MessageKind::MediaUnavailable`] after `FileChunkAck`. A host
/// only sends it to a guest whose `Hello` advertised
/// [`FEATURE_MEDIA_UNAVAILABLE`], so an older peer — which would treat the
/// unknown discriminant as malformed and close the connection (§9.1) — never
/// sees it. See `docs/adr/0024-host-media-unavailable-wire-message.md`.
///
/// 3: appended [`MessageKind::SasRequest`] after `MediaUnavailable`. A guest
/// sends it only when it holds the `input` grant, and the host only acts on
/// it from a session whose `input` grant is live — the same per-event
/// re-check every injected key gets (§8.1). A host that cannot honor it
/// answers [`MessageKind::SasAck`] with `false` rather than staying silent.
/// See `docs/adr/0028-remote-sas-and-view-toolbar.md`.
///
/// 4: appended [`MessageKind::UnattendedChallenge`],
/// [`MessageKind::UnattendedAuth`] and [`MessageKind::UnattendedReject`] after
/// `SasAck`, for the unattended-access admission path of §8 — the one way into
/// a session that has no human at the host to answer a consent dialog. A host
/// offers the challenge only to a guest whose `Hello` advertised
/// [`FEATURE_UNATTENDED`], so an older peer keeps seeing the ordinary
/// `ConsentRequest` path. See
/// `docs/adr/0033-unattended-admission-and-keystore-secret-slots.md`.
///
/// 5: appended [`MessageKind::FileTransferStart`] after `UnattendedReject`.
/// `FileAbort` and `FileChunkAck` have always been documented as naming a
/// `transfer_id` "announced in `FileTransferStart`", and no such message
/// existed — so the two sides had no way to agree on one, and the transfer
/// engine had nothing to be reached by. A peer sends it only to one whose
/// `Hello` advertised [`FEATURE_FILE_TRANSFER`], for the same minor-version
/// reason `MediaUnavailable` rides behind its feature string. See
/// `docs/adr/0032-file-transfer-start-and-the-lazy-file-connection.md`.
///
/// 6: appended [`MessageKind::ReceiverReport`] after `FileTransferStart`.
/// `QualityAdjust` says what the encoder should do; nothing said what the
/// receiver actually saw, so the host's adaptation had to invent a congestion
/// signal out of its own write latency (ADR 0015). A guest sends it only to a
/// host whose `HelloAck` minor is at least this one, and a host only reads it
/// from a guest whose `Hello` advertised [`FEATURE_RECEIVER_REPORT`]. See
/// `docs/adr/0037-receiver-reports-and-the-degradation-ladder.md`.
///
/// 7: appended [`MessageKind::StreamScaleRequest`] after `ReceiverReport`.
/// The host-side downscale mechanism of ADR 0018 and the adaptive ladder of
/// ADR 0037 already existed in full; nothing let a guest ask for a picture
/// smaller than its own screen wants. A guest sends it only to a host whose
/// `HelloAck` minor is at least this one, and a host only reads it from a
/// guest whose `Hello` advertised [`FEATURE_STREAM_SCALE`] — the same shape
/// [`FEATURE_RECEIVER_REPORT`] uses, since this is also a guest-to-host
/// message and `HelloAck` carries no feature list of its own. See
/// `docs/bugs/13-stream-resolution.md` and `docs/bugs/DECISIONS.md` D7.
///
/// 8: appended [`MessageKind::ClipboardFileOffer`] and
/// [`MessageKind::ClipboardFileAccept`] after `StreamScaleRequest`. §9.2's
/// file transfer engine (ADR 0032) could already move a file once both sides
/// had agreed to it; nothing let either side say "these files are on my
/// clipboard" in the first place. Either side may hold such a clipboard, so
/// either side may send `ClipboardFileOffer`, exactly like `FileOffer` — sent
/// only to a peer whose `Hello` advertised [`FEATURE_CLIPBOARD_FILES`]. See
/// `docs/bugs/14-clipboard-files.md` and `docs/adr/0047-clipboard-files-are-a-
/// file-transfer-not-a-clipboard-extension.md`.
///
/// 9: appended [`MessageKind::DisplayModesList`] and
/// [`MessageKind::DisplaySetMode`] after `ClipboardFileAccept`. Neither
/// message existed, so a guest had no way to learn what physical modes the
/// host's own monitor supports or to ask for one — distinct from
/// `StreamScaleRequest` (minor 7), which only caps the picture the guest
/// receives and never touches the host's actual display (D7 point 2,
/// `docs/bugs/DECISIONS.md`). A host only sends the list to a guest whose
/// `Hello` advertised [`FEATURE_DISPLAY_MODE`], and only acts on a set-mode
/// request from one, for the same minor-version reason every feature-gated
/// message since minor 2 uses. See `docs/bugs/16-host-display-mode.md` and
/// `docs/adr/0048-a-fifth-independent-grant-for-the-hosts-own-screen.md`.
///
/// 10: appended [`MessageKind::StreamSizeRequest`] after `DisplaySetMode`.
/// `StreamScaleRequest` (minor 7) can only name a *percentage of the host's
/// own screen*, which is a number the guest cannot compute anything useful
/// from: the size that matters is how many device pixels the guest is going
/// to draw the picture into, and the host is the only side that knows its own
/// screen size while the guest is the only side that knows its own window.
/// The percentage therefore always disagreed with the window by some
/// arbitrary factor, and every disagreement is a resample - once on the host
/// with a box filter, once in the guest's canvas with a bilinear one. Naming
/// the size directly is what makes one frame pixel land on one device pixel.
/// It also lifts the [`crate::constants::MAX_PICTURE_PIXELS`] ceiling, which
/// exists for the RGBA fallback decoder and has no business capping a guest
/// that decodes in its own webview (ADR 0058). A guest sends it only to a
/// host whose `HelloAck` minor is at least this one, and a host only reads it
/// from a guest whose `Hello` advertised [`FEATURE_STREAM_SIZE`] - the same
/// shape [`FEATURE_STREAM_SCALE`] uses, for the same reason. See
/// `docs/adr/0060-the-guest-names-the-picture-size-it-will-draw.md`.
///
/// 11: appended [`MessageKind::MediaCodec`] after `StreamSizeRequest`. Before
/// this, a guest simply guessed the codec of the bitstream it was handed
/// (`avcCodecString` reading it out of the stream's own SPS) rather than
/// being told, which only ever worked because every host could only ever
/// produce H.264. This is the foundation the AV1/VP9 batches build on: the
/// guest names which optional codecs it can actually decode with
/// [`FEATURE_CODEC_AV1`]/[`FEATURE_CODEC_VP9`] (H.264 has no string of its
/// own — every peer can decode it), and the host announces its choice with
/// this message, sent before the first media frame and only to a guest that
/// advertised at least one of those strings —
/// the same reasoning [`FEATURE_MEDIA_UNAVAILABLE`]'s doc comment gives for
/// gating on a string rather than the minor alone. See
/// `docs/adr/0067-codec-negotiation-guest-advertises-host-intersects.md`.
///
/// 12: appended [`MessageKind::DirListRequest`] and
/// [`MessageKind::DirListResponse`] after `MediaCodec`. §9.2's file transfer
/// could already move a file both sides had named to each other, and nothing
/// let a guest find out what was on the host to name in the first place —
/// there was no listing message in any form. Reading a directory is more than
/// exchanging agreed files, so it is a grant of its own (`file_browse`)
/// rather than something `file_transfer` implies, and the request is refused
/// out loud rather than answered with an empty list. A guest sends the
/// request only to a host whose `HelloAck` minor is at least this one, and a
/// host answers only a guest whose `Hello` advertised
/// [`FEATURE_FILE_BROWSE`] — the same shape [`FEATURE_STREAM_SIZE`] uses, for
/// the same reason. The listing rides the control channel; the lazy
/// `rd/file/1` connection of ADR 0032 is not opened for it, because a listing
/// is not a transfer. See
/// `docs/adr/0075-listing-a-directory-is-its-own-grant.md`.
///
/// 13: appended [`MessageKind::FileFetchRequest`],
/// [`MessageKind::FileFetchRefused`] and [`MessageKind::FilePutOffer`] after
/// `DirListResponse`. Minor 12 let a guest see what was on the host and
/// nothing more: naming a file it could now see was still not a thing the
/// protocol could say, so the file manager of backlog item 19 could browse
/// and not move anything. These three say it. A fetch is answered with the
/// ordinary [`MessageKind::FileOffer`] of §9.2 — the same engine, the same
/// `rd/file/1` connection, the same BLAKE3 check — or with an out-loud
/// refusal; a put is an offer that also names the directory it is for, and is
/// answered with the ordinary [`MessageKind::FileAccept`]. All three are
/// guest to host and gated on [`FEATURE_FILE_MANAGE`], and the host requires
/// `file_browse` *and* `file_transfer` before it acts on any of them. See
/// `docs/adr/0076-naming-a-file-on-the-host-is-browse-plus-transfer.md`.
///
/// 14: appended [`MessageKind::DirOffer`] and [`MessageKind::DirAccept`]
/// after `FilePutOffer`, and raised
/// [`crate::constants::FILE_OFFER_MAX_BYTES`] from 500 MiB to 64 GiB. A
/// directory travels as a **manifest of files** — the sender walks the tree
/// and names every file in it once, the receiver takes the whole thing or
/// none of it, and each file then moves on the ordinary engine of §9.2. Not
/// as an archive: an archive breaks resume, hides its contents from the
/// check the receiver makes and adds a dependency to do it.
///
/// The size ceiling is the one relaxation on this wire that an older peer can
/// see. A peer below this minor decodes an offer above
/// [`crate::constants::FILE_OFFER_LEGACY_MAX_BYTES`] as malformed and closes
/// the connection, so a sender must not make one to a peer below it — the
/// same "check what the far side speaks before sending" rule every feature
/// string here exists for, read off the minor because both sides announce
/// one. See `docs/adr/0077-a-directory-is-a-manifest-and-the-ceiling-is-free-space.md`.
///
/// 15: appended [`MessageKind::TunnelOpenRequest`],
/// [`MessageKind::TunnelOpenResponse`] and [`MessageKind::TunnelClose`] after
/// `DirAccept`, behind [`FEATURE_TUNNEL`] and the new `tunnel` grant. These
/// three carry no bytes: a tunnel's payload rides `rd/tunnel/1`, a fourth
/// ALPN opened lazily only after the host has allowed a specific address, so
/// that no amount of traffic through it can delay a revoke arriving on the
/// control channel — the same reason `rd/file/1` is its own connection
/// (ADR 0032). The address is the guest's ask and the host's decision: what
/// crosses here is a name and a port, and the host answers from a list only
/// it can write. See
/// `docs/adr/0078-a-tunnel-is-a-grant-plus-an-address-the-host-named.md`.
///
/// 16: appended [`MessageKind::TerminalOpenRequest`],
/// [`MessageKind::TerminalOpenResponse`], [`MessageKind::TerminalResize`] and
/// [`MessageKind::TerminalClose`] after `TunnelClose`, behind
/// [`FEATURE_TERMINAL`] and the new `terminal` grant. Like the three tunnel
/// messages before them these carry no payload: keystrokes and output ride
/// `rd/term/1`, a fifth ALPN opened lazily only after a shell has been agreed,
/// so that a `cat` of a large file cannot delay a revoke on the control
/// channel — the reason every channel here is its own connection (ADR 0032).
/// What crosses the control channel is the geometry, the host's answer and the
/// two ways a shell ends.
///
/// The request carries no identifier of its own, unlike
/// [`MessageKind::TunnelOpenRequest`]: the shell is the host's to name, and a
/// guest with two opens in flight pairs the answers with its asks in order,
/// which this channel's strict `seq` makes well defined. See
/// `docs/adr/0079-a-terminal-is-its-own-grant-and-never-the-clients-privileges.md`.
///
/// 17: appended [`MessageKind::RebootRequest`] after `TerminalClose`, behind
/// [`FEATURE_REBOOT`] and the new `reboot` grant. One message and no answer:
/// a host that accepts it is a host that is about to stop being reachable, so
/// there is nothing it could usefully promise afterwards, and a refusal is
/// something the guest reads off the machine still being there. What crosses
/// is the one thing the host cannot infer — whether the guest asked for a
/// restart or for a shutdown, which are the same act right up to the moment
/// the machine would have come back.
///
/// The host does **not** act on it when it arrives. It warns the person in
/// front of it, gives them [`crate::constants::REBOOT_WARNING_SECS`] to
/// cancel, and re-reads the grant when that window closes rather than when
/// the request landed: a revoke arriving in between has to stop the restart.
/// A guest sends it only to a host whose `HelloAck` minor is at least this
/// one, and a host acts on it only from a guest whose `Hello` advertised
/// [`FEATURE_REBOOT`] — the same shape [`FEATURE_TERMINAL`] uses, for the same
/// reason. See
/// `docs/adr/0084-restarting-the-host-is-its-own-grant-and-a-warned-act.md`.
///
/// 18: no new message. A host at this minor honours a resume claim (§10): a
/// guest whose session dropped sends an ordinary `Hello` whose envelope names
/// the dropped connection's `session_id` instead of all zeroes, and the host,
/// if that session of that peer is inside [`crate::constants::RECONNECT_WINDOW_SECS`],
/// gives it back with its grants and a `ConsentGrant`, and otherwise closes
/// the connection without asking anyone. A guest makes the claim only to a
/// host whose `HelloAck` minor is at least this one, because an older host
/// reads it as a first connection and raises a consent dialog nobody asked
/// for. See `docs/adr/0089-a-dropped-session-resumes-inside-its-window.md`.
///
/// 19: no new message. Appended [`MediaUnavailableReason::CaptureDenied`]
/// after `SecureDesktopActive`: the host's operating system refused this app
/// screen capture (macOS Screen Recording not granted, a Wayland portal
/// dialog dismissed). A host sends it only to a guest whose `Hello` minor is
/// at least this one; an older guest decodes the unknown variant as malformed
/// and closes the connection (§9.1), so it is told nothing, as before. See
/// `docs/adr/0110-a-host-the-os-refused-capture-says-so.md`.
///
/// 20: appended [`MessageKind::FileOpRequest`] and
/// [`MessageKind::FileOpResult`] after `UnattendedProof`. The file manager
/// could list the host's directories and move files both ways (minors 12 to
/// 14), and could not make a folder to put an upload in, fix a name, or take
/// away what it had just copied there by mistake. The three operations ride
/// one request and one answer: make a directory, rename an entry inside its
/// own directory, delete a file or a whole directory. The host acts on them
/// only for a guest holding both `file_browse` and `file_transfer` — the same
/// intersection a put already needs, since a guest that can write any file
/// into any directory it can see can already fill that directory with
/// whatever it likes. A guest sends the request only to a host whose
/// `HelloAck` minor is at least this one; there is no feature string, because
/// the answer only ever follows a request, and a peer that can encode the
/// request can decode the answer. See
/// `docs/adr/0124-the-file-manager-is-its-own-window-and-can-change-the-host.md`.
///
/// 21: appended [`MessageKind::DeviceInfo`] after `FileOpResult`: a machine
/// name and an operating-system tag, so the connections list can say "BETA-PC,
/// Windows" instead of a hex pseudonym. Gated on the minor alone, in both
/// directions — both sides announce one, and the message is the same either
/// way — so there is no feature string for it. A guest sends it right after
/// the handshake, a host with the `ConsentGrant` that admits a guest. See
/// `docs/adr/0121-a-peer-is-shown-by-its-machine-name.md`.
///
/// 22: no new message. Appended [`MediaUnavailableReason::EncoderFailed`]
/// after `CaptureDenied`: the host's encoder refused every frame it was given
/// for a bounded run, and the encode loop gave up rather than skip frames for
/// the rest of the session. Gated exactly like minor 19: a host sends it only
/// to a guest whose `Hello` minor is at least this one, and an older guest is
/// told nothing. See
/// `docs/adr/0135-a-host-whose-encoder-refuses-every-frame-says-so.md`.
///
/// 23: appended [`MessageKind::EncoderOptions`] and
/// [`MessageKind::EncoderSelect`] after `DeviceInfo`: the host tells a guest
/// which encoders it could use for that guest's picture, and the guest picks
/// one or leaves the choice to the host. Gated on the minor alone, in both
/// directions, like minor 21: a host announces the options only to a guest
/// whose `Hello` minor is at least this one, and a guest asks only a host
/// whose `HelloAck` minor is. See
/// `docs/adr/0143-the-guest-can-pick-the-hosts-encoder.md`.
///
/// 24: appended [`MessageKind::PeerLicense`] after `EncoderSelect`, for the
/// paid licenses of ADR 0173. Retired with them (ADR 0186): never sent, and
/// ignored when it arrives.
///
/// 25: appended [`MessageKind::BitrateCeiling`] after `PeerLicense`: the most
/// a guest wants its picture to cost, for a phone on mobile data. Gated on the
/// minor alone, like minor 23: a guest names one only to a host whose
/// `HelloAck` minor is at least this one. See
/// `docs/adr/0196-touch-input-and-a-data-saver-preset.md`.
///
/// 26: appended [`MessageKind::WakeTargets`] after `BitrateCeiling`: a machine
/// says which network cards it can be woken through. Gated on the minor alone,
/// in both directions, like minor 21. See
/// `docs/adr/0193-a-sleeping-machine-is-woken-from-its-own-network.md`.
///
/// 27: appended [`MessageKind::VirtualDisplayRequest`],
/// [`MessageKind::VirtualDisplayRemove`] and
/// [`MessageKind::VirtualDisplayStatus`] after `WakeTargets`: a guest asks for
/// a monitor that exists only in software. Gated on the minor alone, in both
/// directions, like minor 23. See
/// `docs/adr/0197-a-host-can-be-given-a-virtual-display.md`.
///
/// 28: appended [`MessageKind::TextField`] after `VirtualDisplayStatus`: a host
/// says whether a guest's click left the focus in a field that takes text. Sent
/// only to a guest whose `Hello` advertised [`FEATURE_TEXT_FIELD`]. See
/// `docs/adr/0211-a-phone-brings-up-its-own-keyboard.md`.
pub const PROTOCOL_MINOR: u16 = 28;

/// `Hello.features` string a guest sends to say it understands
/// [`MessageKind::MediaUnavailable`].
///
/// §9.1 makes unknown feature strings ignorable, which is what lets a guest
/// advertise this to an older host with no risk; the host side of the same
/// rule is that it must not send the message unless it saw this string.
pub const FEATURE_MEDIA_UNAVAILABLE: &str = "media-unavailable";

/// `Hello.features` string a guest sends to say it understands
/// [`MessageKind::SasAck`].
///
/// Same compatibility shape as [`FEATURE_MEDIA_UNAVAILABLE`]: a host must
/// never send the ack to a peer that did not advertise the string, because
/// that peer decodes the unknown discriminant as malformed and closes the
/// connection (§9.1).
pub const FEATURE_REMOTE_SAS: &str = "remote-sas";

/// `Hello.features` string a guest sends to say it understands the unattended
/// credential exchange ([`MessageKind::UnattendedChallenge`] and
/// [`MessageKind::UnattendedReject`]).
///
/// Same compatibility shape as [`FEATURE_MEDIA_UNAVAILABLE`], and one step
/// stronger in consequence: a host that offered the challenge to a guest which
/// cannot answer it would leave that guest waiting on a consent dialog nobody
/// is going to see. A host that does not see this string falls back to the
/// ordinary consent path of §8.1, which asks a human — never the other way
/// round.
pub const FEATURE_UNATTENDED: &str = "unattended";

/// `Hello.features` string a peer sends to say it understands
/// [`MessageKind::FileTransferStart`], and therefore that a file transfer
/// with it can name a `transfer_id` both sides agree on.
///
/// Both sides advertise it and both sides check it: either end of a session
/// may offer a file (§9.2), so either end may be the one that has to send the
/// message. Without the string on the far side, an offer is simply never
/// made — better than a transfer that starts and then cannot be acked,
/// aborted or resumed.
pub const FEATURE_FILE_TRANSFER: &str = "file-transfer";

/// `Hello.features` string a guest sends to say it will report what it
/// actually received ([`MessageKind::ReceiverReport`]), and therefore that
/// this host's adaptation can be driven by measurements rather than by a
/// stand-in (ADR 0015, ADR 0037).
///
/// Same compatibility shape as [`FEATURE_MEDIA_UNAVAILABLE`], read in the
/// other direction: it is the *guest* that sends the new message, so the host
/// uses the string to know whether the reports it is not receiving mean "this
/// link is quiet" or "this peer cannot speak". Without it the host keeps
/// deriving congestion from its own writes, which is what every peer before
/// minor 6 gets.
pub const FEATURE_RECEIVER_REPORT: &str = "receiver-report";

/// `Hello.features` string a guest sends to say it will draw the host's cursor
/// itself, from [`MessageKind::CursorShape`], rather than expecting it in the
/// picture (§11).
///
/// Unlike the other feature strings this one does not gate a *new*
/// discriminant — `CursorShape` has existed since minor 1 — it gates a change
/// of behaviour on the **host**: a host that sees it, and whose capture
/// backend can separate the two, stops compositing the cursor into the frame.
/// Without the string the host keeps drawing it in, because a guest that
/// cannot draw the cursor and is no longer sent one has no cursor at all.
///
/// Both halves have to hold. A host whose platform cannot stop compositing
/// (Wayland's `CursorMode::Embedded`) sends no `CursorShape` at all, which is
/// what tells the guest to keep its own overlay off: two cursors are worse
/// than one that lags.
pub const FEATURE_CURSOR_SHAPE: &str = "cursor-shape";

/// `Hello.features` string a guest sends to ask for [`MessageKind::TextField`]:
/// a phone or a tablet, which brings up its own keyboard when a click lands in
/// a field that takes text (ADR 0211).
///
/// A guest with a keyboard of its own leaves it out, and the host then never
/// looks: asking what has the focus makes some applications do extra work.
pub const FEATURE_TEXT_FIELD: &str = "text-field";

/// `Hello.features` string a guest sends to say it understands
/// [`MessageKind::StreamScaleRequest`], and therefore that this host may read
/// one from it as an authorized ceiling rather than an unknown discriminant
/// (D7, docs/bugs/13-stream-resolution.md).
///
/// Same compatibility shape as [`FEATURE_RECEIVER_REPORT`]: this is a
/// guest-to-host message, so it is the *guest* that advertises the string in
/// its own `Hello`, and the host reads it off that — `HelloAck` carries no
/// feature list for the guest to read the other way.
pub const FEATURE_STREAM_SCALE: &str = "stream-scale";

/// `Hello.features` string a peer sends to say it understands
/// [`MessageKind::ClipboardFileOffer`] and [`MessageKind::ClipboardFileAccept`]
/// (docs/bugs/14-clipboard-files.md; ADR 0047).
///
/// Same compatibility shape as [`FEATURE_FILE_TRANSFER`]: either end of a
/// session may have files on its own clipboard, so either end may be the one
/// that has to send the offer, and both sides advertise and check the string.
/// Without it on the far side, a clipboard file list is simply never
/// announced — the same choice `FEATURE_FILE_TRANSFER` makes for an ordinary
/// offer, and for the same reason (§18: a transfer that starts and cannot be
/// acked or resumed is worse than one never offered).
pub const FEATURE_CLIPBOARD_FILES: &str = "clipboard-files";

/// `Hello.features` string a peer sends to say it understands
/// [`MessageKind::DisplayModesList`] and [`MessageKind::DisplaySetMode`]
/// (docs/bugs/16-host-display-mode.md; ADR 0048).
///
/// Same compatibility shape as [`FEATURE_STREAM_SCALE`]: a host must never
/// announce a mode list, and must never act on a set-mode request, from a
/// peer that did not advertise this string — an older peer decodes either
/// discriminant as unknown and closes the connection (§9.1).
pub const FEATURE_DISPLAY_MODE: &str = "display-mode";

/// `Hello.features` string a guest sends to say it understands
/// [`MessageKind::StreamSizeRequest`], and therefore that this host may size
/// the picture from the guest's own request rather than from
/// [`crate::constants::MAX_PICTURE_PIXELS`] (ADR 0060).
///
/// Same compatibility shape as [`FEATURE_STREAM_SCALE`], and the same
/// direction: a guest-to-host message, advertised by the guest in its own
/// `Hello`. A guest that does not advertise it keeps the ADR 0018 ceiling
/// exactly as before, which is the behaviour its decoder still needs.
pub const FEATURE_STREAM_SIZE: &str = "stream-size";

/// `Hello.features` string a guest sends to say it understands
/// [`MessageKind::DirListRequest`]/[`MessageKind::DirListResponse`]
/// (ADR 0075).
///
/// Same compatibility shape as [`FEATURE_STREAM_SIZE`]: a guest-to-host
/// message advertised by the guest in its own `Hello`, and a host must never
/// answer a listing request from a peer that did not advertise this string —
/// an older peer decodes the response's discriminant as unknown and closes
/// the connection (§9.1).
///
/// Advertising it is not asking for anything: the `file_browse` grant is a
/// separate decision the host makes, and a guest that advertises the string
/// without holding the grant is refused with
/// [`DirListRefusal::NotGranted`].
pub const FEATURE_FILE_BROWSE: &str = "file-browse";

/// `Hello.features` string a guest sends to say it understands
/// [`MessageKind::FileFetchRequest`], [`MessageKind::FileFetchRefused`] and
/// [`MessageKind::FilePutOffer`] (ADR 0076).
///
/// Same compatibility shape and same direction as [`FEATURE_FILE_BROWSE`]:
/// all three are guest-to-host messages, so the guest advertises the string
/// in its own `Hello` and the host reads it off that. A host must never send
/// `FileFetchRefused` to a peer that did not advertise it — that peer decodes
/// the discriminant as unknown and closes the connection (§9.1).
///
/// Deliberately separate from `FEATURE_FILE_BROWSE` even though the grant
/// behind them starts at the same place: a peer that can list a directory and
/// a peer that can name a file inside it are two different builds, and a
/// guest that only browses must not have to claim it can do more.
pub const FEATURE_FILE_MANAGE: &str = "file-manage";

/// `Hello.features` string a peer sends to say it understands
/// [`MessageKind::DirOffer`] and [`MessageKind::DirAccept`] (ADR 0077).
///
/// Same compatibility shape as [`FEATURE_FILE_TRANSFER`], and the same
/// reason it is that one rather than a guest-only string: either end of a
/// session may copy a directory, so either end may be the one that has to
/// send the offer, and both sides advertise and check it. Without it on the
/// far side a directory is simply never offered.
pub const FEATURE_DIR_TRANSFER: &str = "dir-transfer";

/// `Hello.features` string a guest sends to say it understands
/// [`MessageKind::TunnelOpenRequest`], [`MessageKind::TunnelOpenResponse`]
/// and [`MessageKind::TunnelClose`] (ADR 0078).
///
/// Same compatibility shape and direction as [`FEATURE_FILE_BROWSE`]: the
/// request and the close are guest-to-host, so the guest advertises the
/// string in its own `Hello` and the host reads it off that. A host must
/// never send a response to a peer that did not advertise it.
///
/// Advertising it asks for nothing. The `tunnel` grant is a separate decision,
/// the address list is a third, and a guest that advertises the string
/// without either is refused with
/// [`TunnelRefusal::NotGranted`].
pub const FEATURE_TUNNEL: &str = "tunnel";

/// `Hello.features` string a guest sends to say it understands
/// [`MessageKind::TerminalOpenRequest`],
/// [`MessageKind::TerminalOpenResponse`], [`MessageKind::TerminalResize`] and
/// [`MessageKind::TerminalClose`] (ADR 0079).
///
/// Same compatibility shape and direction as [`FEATURE_TUNNEL`]: the request,
/// the resize and the guest's own close are guest-to-host, so the guest
/// advertises the string in its own `Hello` and the host reads it off that. A
/// host must never send a response to a peer that did not advertise it — that
/// peer decodes the unknown discriminant as malformed and closes the
/// connection (§9.1).
///
/// Advertising it asks for nothing: the `terminal` grant is the host's
/// decision, and a guest that advertises the string without holding it is
/// refused with [`TerminalRefusal::NotGranted`].
pub const FEATURE_TERMINAL: &str = "terminal";

/// `Hello.features` string a guest sends when it came for a shell and nothing
/// else (ADR 0131).
///
/// Not a capability like its neighbours but the one intent a `Hello` carries,
/// and still ignorable in the §9.1 sense: a host that does not know it admits
/// the guest as it always has, for the screen, and refuses it the same way
/// when somebody else is in control. A host that does know it admits the guest
/// to a terminal session — `terminal` and nothing else — which does not hold
/// the controller role. It is
/// never taken on trust: the only thing it can do for a guest is give it less
/// than its role would have.
///
/// No new message and no minor bump: the guest needs no answer about it. Its
/// terminal window already sends no input and dials no picture (ADR 0101),
/// and the two grants a guest acts on by itself — the clipboard it offers and
/// the files it sends — arrive narrowed in the `SessionGrants` every session
/// already gets.
pub const FEATURE_TERMINAL_ONLY: &str = "terminal-only";

/// `Hello.features` string a guest sends to say it understands
/// [`MessageKind::RebootRequest`] (ADR 0084).
///
/// Same compatibility shape and direction as [`FEATURE_TERMINAL`]: the request
/// is guest-to-host, so the guest advertises the string in its own `Hello` and
/// the host reads it off that. A host that never saw the string ignores the
/// message rather than acting on it, which is the deny-by-default direction.
///
/// Advertising it asks for nothing: the `reboot` grant is the host's decision,
/// and a guest that advertises the string without holding the grant is refused
/// — silently on the wire, out loud in the host's own log and audit trail,
/// since this message has no answer of its own.
pub const FEATURE_REBOOT: &str = "reboot";

/// `Hello.features` string a guest sends to say it can actually decode AV1,
/// the codec a host prefers whenever both ends can manage it (ADR 0072).
/// H.264 has no string of its own: it is the mandatory baseline every peer
/// can decode, so there is nothing to advertise.
///
/// Same compatibility shape as [`FEATURE_STREAM_SIZE`]: a host must never
/// choose AV1 for, or send `MediaCodec` naming AV1 to, a peer that did not
/// advertise this string.
pub const FEATURE_CODEC_AV1: &str = "codec-av1";

/// `Hello.features` string a guest sends to say it can actually decode VP9
/// (ADR 0067). Same compatibility shape as [`FEATURE_CODEC_AV1`].
pub const FEATURE_CODEC_VP9: &str = "codec-vp9";

/// `Hello.features` string a guest sends to say its `WebView` decodes H.265
/// (ADR 0190). Same compatibility shape as [`FEATURE_CODEC_AV1`]. Only a
/// build made with the `h265` feature ever sends it.
pub const FEATURE_CODEC_H265: &str = "codec-h265";

/// `Hello.features` string a guest sends to say its sandboxed decoder worker
/// decodes AV1 (§11.3; ADR 0162), whatever its `WebView` does.
///
/// Not a reason to prefer AV1: the worker turns every picture into pixels
/// that then cross the IPC boundary, which costs far more than a `WebView`'s
/// own decoder (ADR 0058). It is what lets a host with nothing but libaom —
/// the one software encoder since ADR 0162 — send AV1 to a guest whose
/// `WebView` cannot decode it, where it would otherwise have no picture at
/// all. A host that never saw it sends such a guest nothing but H.264, as it
/// always did.
pub const FEATURE_CODEC_AV1_WORKER: &str = "codec-av1-worker";

/// `Hello.features` string a guest sends to say it understands
/// [`MessageKind::SessionGrants`] (ADR 0123).
///
/// Host to guest, so the guest advertises it and the host reads it off the
/// guest's `Hello`. A host that never saw it sends nothing, and the guest
/// goes by the role it was granted — the conservative reading, since the
/// grants it cannot see are ones it then does not act on.
pub const FEATURE_SESSION_GRANTS: &str = "session-grants";

/// `Hello.features` string a guest sends to say it can prove it knows the
/// device password without sending it ([`MessageKind::UnattendedProofChallenge`]
/// and [`MessageKind::UnattendedProof`]; ADR 0123).
///
/// A host that sees it challenges with a proof, never with the plaintext
/// exchange of [`FEATURE_UNATTENDED`], which stays only for guests too old to
/// advertise this.
pub const FEATURE_UNATTENDED_PROOF: &str = "unattended-proof";

/// Longest payload of the retired [`MessageKind::PeerLicense`] (ADR 0186).
const RETIRED_LICENSE_PROOF_MAX_BYTES: usize = 254;

/// Direction of a control message, part of the anti-replay tuple (§9.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Direction {
    /// Host to guest.
    HostToGuest,
    /// Guest to host.
    GuestToHost,
}

/// Envelope carried by every control frame (§9.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageEnvelope {
    /// Session identifier generated by the host via CSPRNG after handshake.
    pub session_id: [u8; 16],
    /// Direction of this message.
    pub direction: Direction,
    /// Strictly monotonic per `(session_id, direction)`, starts at 0.
    pub seq: u64,
    /// Message discriminant.
    pub kind: MessageKind,
    /// Opaque body, at most `MAX_CONTROL_FRAME_BYTES`.
    pub body: Vec<u8>,
}

/// Control message kinds (§9.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageKind {
    /// First message of a connection, carries the invite proof.
    Hello {
        /// Protocol major of the sender.
        major: u16,
        /// Protocol minor of the sender.
        minor: u16,
        /// Role the guest asks for; the host still decides (§2.3).
        role_request: Role,
        /// Optional feature strings; unknown ones are ignored.
        features: Vec<String>,
        /// Proof of possession of a valid invite (§7).
        invite_proof: Vec<u8>,
    },
    /// Answer to `Hello`.
    HelloAck {
        /// Protocol major of the responder.
        major: u16,
        /// Protocol minor of the responder.
        minor: u16,
    },
    /// Guest asks the host user for consent.
    ConsentRequest,
    /// Host grants the given role.
    ConsentGrant(Role),
    /// Host revokes all grants.
    ConsentRevoke,
    /// Media session may start.
    SessionStart,
    /// Media session must stop.
    SessionStop,
    /// Retired (ADR 0186): the warning of a version that limited session time
    /// (ADR 0172). Never sent, ignored when it arrives; kept so the wire's
    /// discriminants do not move.
    LicenseWarn {
        /// Seconds left before the sender ends the session.
        seconds_left: u64,
    },
    /// Retired (ADR 0186), like [`Self::LicenseWarn`].
    LicenseDeny {
        /// Reason, free of secrets (§15).
        reason: String,
    },
    /// Input event from guest to host.
    InputEvent(InputEventPayload),
    /// Clipboard payload, text/plain UTF-8 only (§9.2).
    ClipboardSync {
        /// Clipboard bytes, at most `CLIPBOARD_MAX_BYTES`.
        data: Vec<u8>,
    },
    /// Guest asks to record the session.
    RecordRequest,
    /// Host answer to `RecordRequest`.
    RecordAck(bool),
    /// Offer of a single file (§9.2).
    FileOffer {
        /// Basename after normalization, no path separators.
        name: String,
        /// File size, at most `FILE_OFFER_MAX_BYTES`.
        size: u64,
        /// BLAKE3 of the whole file, verified before export from staging.
        hash: [u8; 32],
    },
    /// Answer to `FileOffer`; `true` opens the `rd/file/1` connection (§4).
    FileAccept(bool),
    /// Encoder target adjustment (§11).
    ///
    /// Unused until ADR 0136, and since then what a guest sends right after
    /// its `StreamScaleRequest`: the frame rate of the same quality preset.
    /// The host holds it under its own ceiling; a host older than ADR 0136
    /// ignores it, as every host always did.
    QualityAdjust {
        /// Requested frame rate, `ABR_MIN_FPS..=ENCODE_MAX_FPS`.
        target_fps: u8,
        /// 0 for a preset whose bitrate is the host's fixed default
        /// (ADR 0136). Otherwise the bitrate a 1080p picture at 30 frames a
        /// second is to get, which the host scales with the picture it
        /// actually encodes and the frame rate it actually runs at, and which
        /// also tells it never to reduce the picture: the `quality` preset
        /// (ADR 0187). A host older than ADR 0187 ignores it.
        target_bitrate_kbps: u32,
    },
    /// Keepalive, sent every `PING_INTERVAL_SECS` (§9.1).
    Ping(u64),
    /// Answer to `Ping`.
    Pong(u64),
    /// Resume attempt inside the reconnect window (§10).
    ResumeHello {
        /// Session being resumed.
        session_id: [u8; 16],
        /// Highest sequence number the sender has processed.
        last_received_seq: u64,
    },
    /// One chat message of the in-session text chat (§9.2).
    ///
    /// Appended after `ResumeHello` so every earlier variant keeps its
    /// postcard discriminant; the golden vectors of §17.2 depend on that
    /// (`PROTOCOL_MINOR 1`).
    Chat {
        /// UTF-8 message, at most `CHAT_MAX_BYTES` bytes.
        text: String,
    },
    /// Guest asks the host encoder for an instant keyframe (§11): decoder
    /// joined mid-stream or packets were lost beyond what the jitter buffer
    /// can conceal. The host produces a keyframe at the next opportunity.
    ///
    /// Rate-limited by *both* sides, at most one honoured request per
    /// `KEYFRAME_MIN_INTERVAL_MS`. The caller limiting itself is politeness;
    /// the host limiting the caller is the part that matters, because a
    /// keyframe is the most expensive frame in the stream and a guest that
    /// asked on every frame would otherwise decide what the host spends its
    /// uplink on.
    KeyframeRequest,
    /// Host announces the shape of its cursor (§11). Sent when the cursor
    /// changes; the guest draws it locally over the video for minimum input
    /// latency feedback.
    ///
    /// Sent only to a guest whose `Hello` advertised
    /// [`FEATURE_CURSOR_SHAPE`], and only by a host that has stopped
    /// compositing the cursor into the picture. Receiving one is therefore
    /// the guest's signal that the picture no longer contains a cursor and
    /// that drawing one is now its job.
    ///
    /// No position accompanies it, and that is the point: a cursor drawn from
    /// the guest's own pointer moves with the hand instead of with the video,
    /// which is the whole reason this channel exists. A position from the host
    /// matters only when something other than the guest moved the pointer, and
    /// paying a message per mouse move for that case would cost more than it
    /// buys (§11).
    CursorShape {
        /// Shape payload: geometry plus premultiplied BGRA pixels.
        shape: CursorShapeData,
    },
    /// Host lists the monitors a guest may target (§11).
    MonitorsList {
        /// One entry per monitor, at most `MAX_MONITORS_PER_HOST`.
        monitors: Vec<MonitorInfo>,
    },
    /// Guest picks which monitor to capture; the host re-targets capture.
    MonitorSelect {
        /// Monitor id as announced in `MonitorsList`.
        monitor_id: u32,
    },
    /// Guest asks the host to enable or disable privacy mode (§11): blank
    /// the host's physical monitors and block local input while the session
    /// is controlled. The host user must have enabled this capability.
    ///
    /// **Reserved, not pending.** The feature was decided against; nothing
    /// implements this message or its ack, and nothing is going to. The
    /// discriminant stays because removing it renumbers every variant after
    /// it, which the golden vectors of §17.2 exist to prevent outside a major
    /// version. A host that receives it answers nothing.
    PrivacyMode {
        /// `true` to blank and lock, `false` to restore.
        enabled: bool,
    },
    /// Host answers `PrivacyMode`: whether the mode actually became active.
    PrivacyModeAck {
        /// Whether privacy mode is now active on the host.
        active: bool,
    },
    /// Host offers to start streaming audio (§11); parameters are fixed by
    /// constants (`AUDIO_SAMPLE_RATE_HZ` etc.) so none travel on the wire.
    AudioStart {
        /// Sample rate, always `AUDIO_SAMPLE_RATE_HZ` today.
        sample_rate_hz: u32,
        /// Channel count, always `AUDIO_CHANNELS` today.
        channels: u8,
    },
    /// Either side stops the audio channel (§11).
    AudioStop,
    /// Sender aborts one file transfer mid-flight (§9.2). Unlike
    /// `FileAccept(false)` this applies after chunking has already begun.
    FileAbort {
        /// Transfer being aborted, as announced in `FileTransferStart`.
        transfer_id: u64,
    },
    /// Receiver acknowledges contiguous bytes received (§9.2), driving the
    /// sender's resume point after a reconnect.
    FileChunkAck {
        /// Transfer being acknowledged.
        transfer_id: u64,
        /// Number of leading bytes now durably received.
        offset: u64,
    },
    /// Host to guest: this session will never carry a picture, and why (§18).
    ///
    /// Not a revoke and not an error: the control session and every grant on
    /// it stay exactly as they are. What it ends is the guest's *waiting* —
    /// a media pipeline that cannot start has nothing to reconnect to, so the
    /// guest stops its recovery pass instead of sitting out the reconnect
    /// window and then blaming the connection.
    ///
    /// New in minor 2, and appended last on purpose: every discriminant
    /// before it keeps the value the golden vectors of §17.2 froze.
    MediaUnavailable(MediaUnavailableReason),
    /// Guest to host: deliver the Secure Attention Sequence (Ctrl+Alt+Del)
    /// to the host user (§11). New in minor 3.
    ///
    /// The host treats this like any other input event: it is acted on only
    /// from a session whose `input` grant is live right now, and the host
    /// answers [`MessageKind::SasAck`] saying whether it actually managed to
    /// synthesize the sequence — on a platform with no SAS mechanism the
    /// answer is an honest `false`, never a silent success.
    SasRequest,
    /// Host to guest: the answer to [`MessageKind::SasRequest`] (§11). New
    /// in minor 3.
    ///
    /// `true` means the sequence was delivered to the host OS; `false` means
    /// it was refused or is impossible here (no SAS mechanism, no `input`
    /// grant, non-Windows host). Sent only to a guest whose `Hello`
    /// advertised [`FEATURE_REMOTE_SAS`], for the same minor-version reason
    /// `MediaUnavailable` rides behind its feature string.
    SasAck {
        /// Whether the sequence reached the host OS.
        delivered: bool,
    },
    /// Host to guest: this host is configured for unattended access, so there
    /// is nobody here to answer a consent dialog — present credentials
    /// instead (§8). New in minor 4.
    ///
    /// Sent in place of waiting on `ConsentRequest`, and only to a guest whose
    /// `Hello` advertised [`FEATURE_UNATTENDED`]. Saying whether a second
    /// factor is expected is a UI necessity, not a disclosure the host is
    /// careless about: the peer already had to present a valid invite and be
    /// marked trusted in the host's address book before the challenge is
    /// offered at all.
    UnattendedChallenge {
        /// Whether a one-time code must accompany the password.
        code_required: bool,
    },
    /// Guest to host: the answer to [`MessageKind::UnattendedChallenge`]
    /// (§8). New in minor 4.
    ///
    /// Verified in the host's `crates/core` — `unattended::UnattendedAccess::
    /// admit` — and nowhere else. The password is at most
    /// `UNATTENDED_PASSWORD_MAX_BYTES` and the code at most
    /// `UNATTENDED_CODE_MAX_BYTES`, both checked before allocation on decode.
    UnattendedAuth {
        /// The device password, in the clear inside the QUIC/TLS tunnel; the
        /// host hashes it and never stores it.
        password: String,
        /// The one-time code, present only when the challenge asked for one.
        code: Option<String>,
    },
    /// Host to guest: the credentials were refused (§8, §18). New in minor 4.
    ///
    /// A success is not answered with this message but with the ordinary
    /// `ConsentGrant`, so the guest's admission path is the same one an
    /// attended session takes.
    UnattendedReject(UnattendedRejection),
    /// Sender to receiver: the file just accepted is this transfer (§9.2).
    /// New in minor 5.
    ///
    /// Sent after a [`MessageKind::FileAccept`] of `true` and before the
    /// first chunk reaches `rd/file/1`. It exists because `FileAbort` and
    /// `FileChunkAck` both name a `transfer_id` that nothing had ever
    /// assigned: `FileOffer` carries no identifier, so until now the two
    /// sides could not refer to the same transfer at all.
    ///
    /// The offer's three fields are restated rather than implied. An id whose
    /// meaning is "whichever offer we both believe was accepted last" is
    /// shared state with no way to check itself, and a receiver has to be
    /// able to refuse a start that does not describe the file it agreed to —
    /// which it can only do if the start says what it is starting.
    FileTransferStart {
        /// Identifier both sides use for this transfer from here on.
        transfer_id: u64,
        /// Basename, as in the offer this starts.
        name: String,
        /// Size in bytes, as in the offer this starts.
        size: u64,
        /// BLAKE3 of the whole file, as in the offer this starts.
        hash: [u8; 32],
    },
    /// Guest to host: what this receiver actually saw over the last
    /// `ABR_FEEDBACK_INTERVAL_MS` (§11). New in minor 6.
    ///
    /// The input the adaptation of §11 was always specified to have and never
    /// had: without it the host can only watch how long its own writes take
    /// and call that congestion (ADR 0015). Sent only towards a host that
    /// speaks minor 6, and read only from a guest whose `Hello` advertised
    /// [`FEATURE_RECEIVER_REPORT`].
    ///
    /// Every field is a claim by an untrusted peer, so none of them is
    /// range-checked here: an absurd report is a feedback frame to drop at the
    /// point of use, not a malformed frame that should tear the session down.
    /// The one thing this side owes it is that no arithmetic on it can panic,
    /// which is why loss is an integer permille rather than a float.
    ReceiverReport {
        /// Share of frames in the window the decoder could not turn into a
        /// picture, in permille. Values above 1000 are nonsense and dropped.
        loss_permille: u16,
        /// The guest's own smoothed control-channel round trip, in
        /// milliseconds, as it measured it.
        rtt_ms: u32,
        /// Media bytes that arrived in the window, as kilobits per second.
        goodput_kbps: u32,
    },
    /// Guest to host: cap the picture at `scale_percent` of the host's own
    /// captured size (§11; D7, docs/bugs/13-stream-resolution.md). New in
    /// minor 7.
    ///
    /// The picture, not a ceiling on it: while a guest is naming one, the
    /// host's adaptive controller (ADR 0037) does not move the bitrate, the
    /// frame rate or the scale at all. It used to be read as a ceiling the
    /// ladder could sit below, and a preset plus a ladder driving the same
    /// picture is what a person sees as the quality changing on its own
    /// (docs/bugs/07-video-quality.md). Sent only towards a host that speaks
    /// minor 7, and read only from a guest whose `Hello` advertised
    /// [`FEATURE_STREAM_SCALE`].
    ///
    /// Bounded here, on decode, because a static range is exactly what §9.1
    /// exists to check before anything downstream believes an untrusted
    /// peer's number: `ABR_MIN_SCALE_PERCENT` is the floor below which text
    /// stops being readable, and `STREAM_SCALE_MAX_PERCENT` is simply the
    /// whole picture.
    StreamScaleRequest {
        /// Requested ceiling, `ABR_MIN_SCALE_PERCENT..=STREAM_SCALE_MAX_PERCENT`.
        scale_percent: u32,
    },
    /// Sender to receiver: "these files are on my clipboard" (docs/bugs/
    /// 14-clipboard-files.md #2; ADR 0047). New in minor 8.
    ///
    /// Names and sizes only, **never paths**: a full path leaks information
    /// about the sending machine that the receiver has no use for (§15). This
    /// message announces nothing more than "there is something to paste" —
    /// no content crosses the wire here, and no bytes move until the receiver
    /// accepts and the existing `FileOffer`/`FileTransferStart` machinery
    /// carries them over `rd/file/1`, exactly as it would for a file offered
    /// through the ordinary picker. Sent only to a peer whose `Hello`
    /// advertised [`FEATURE_CLIPBOARD_FILES`].
    ClipboardFileOffer {
        /// One entry per file currently on the sender's clipboard, at most
        /// `CLIPBOARD_FILE_LIST_MAX_ENTRIES`.
        files: Vec<ClipboardFileEntry>,
    },
    /// Receiver to sender: answers the oldest outstanding
    /// [`MessageKind::ClipboardFileOffer`] entry (§9.2; ADR 0047). New in
    /// minor 8.
    ///
    /// Shaped exactly like [`MessageKind::FileAccept`] — a bare bool — for
    /// the same reason: the entries are answered one at a time, oldest first,
    /// so nothing beyond "yes" or "no" has to travel back. `true` is the
    /// receiving user's single decision to paste; the sender then measures,
    /// hashes and starts the transfer through the same
    /// `FileTransferStart` a regular offer would use — the receiver never
    /// re-confirms the individual file that follows.
    ClipboardFileAccept(bool),
    /// Host to guest: the modes the monitor its capture currently targets
    /// actually supports (§11; D7 point 2, docs/bugs/DECISIONS.md;
    /// docs/bugs/16-host-display-mode.md #2; ADR 0048). New in minor 9.
    ///
    /// Distinct from [`MessageKind::MonitorsList`] (which screens exist) and
    /// from [`MessageKind::StreamScaleRequest`] (what the guest receives):
    /// this is what the host's own physical monitor can be switched to.
    /// Announced the same way `MonitorsList` is — once at grant time, and
    /// again whenever the `display_mode` grant changes — never in answer to
    /// a request the wire has no message for. Sent only to a guest whose
    /// `Hello` advertised [`FEATURE_DISPLAY_MODE`].
    ///
    /// `modes` is empty exactly when `reason` is `Some`: a platform that
    /// cannot enumerate (Wayland, ADR 0010; macOS, out of scope this
    /// iteration) or a guest without the `display_mode` grant gets an honest
    /// explanation, never a list that silently does nothing (§18).
    DisplayModesList {
        /// One entry per mode, at most `MAX_DISPLAY_MODES_PER_HOST`.
        modes: Vec<DisplayModeInfo>,
        /// Why `modes` is empty, when it is.
        reason: Option<DisplayModeUnavailableReason>,
    },
    /// Guest to host: switch the host's own physical monitor to `mode_id`
    /// (§11; D7 point 2; docs/bugs/16-host-display-mode.md #2; ADR 0048).
    /// New in minor 9.
    ///
    /// The host re-checks the independent `display_mode` grant before
    /// acting — `view` is not enough, because this changes the operator's
    /// own desktop rather than only the picture a guest receives. Sent only
    /// to a host whose `Hello` advertised [`FEATURE_DISPLAY_MODE`]; a host
    /// that cannot or will not honor it simply does nothing, the same
    /// silence `MonitorSelect` answers with on refusal.
    DisplaySetMode {
        /// Mode id as announced in the most recent `DisplayModesList`.
        mode_id: u32,
    },
    /// Guest to host: encode the picture at no more than `width`x`height`
    /// (§11; ADR 0060). New in minor 10.
    ///
    /// The size the guest is actually going to *draw*, in its own device
    /// pixels - not a percentage of a screen it cannot see. The host fits its
    /// captured frame inside this box, keeping the aspect ratio and never
    /// enlarging: a guest asking for more than the host has gets the host's
    /// own size, which is the sharpest picture that exists.
    ///
    /// Sending it also states that this guest decodes the bitstream itself
    /// (ADR 0058) and so is not bound by the RGBA slot of §11.3. That is why
    /// it lifts [`crate::constants::MAX_PICTURE_PIXELS`] in favour of
    /// [`MAX_STREAM_PIXELS`], and why a guest on the fallback decoder must
    /// keep asking for no more than the smaller one.
    ///
    /// A ceiling like [`MessageKind::StreamScaleRequest`], not a target: the
    /// adaptive controller of ADR 0037 stays free to sit below it. The two
    /// compose rather than compete - this one bounds the pixels, that one
    /// scales what is left.
    ///
    /// Bounded here, on decode, for the same reason `StreamScaleRequest` is:
    /// a static range is exactly what §9.1 checks before anything downstream
    /// allocates per pixel on an untrusted peer's number.
    StreamSizeRequest {
        /// Requested width in device pixels, at least [`STREAM_SIZE_MIN_PX`].
        width: u32,
        /// Requested height in device pixels, at least [`STREAM_SIZE_MIN_PX`].
        height: u32,
    },
    /// Host to guest: this is the video codec the media stream is about to
    /// carry (§11; ADR 0067). New in minor 11.
    ///
    /// Sent once, before the first frame of the media stream, and only to a
    /// guest whose `Hello` advertised at least one of
    /// [`FEATURE_CODEC_AV1`]/[`FEATURE_CODEC_VP9`] — exactly the
    /// [`FEATURE_MEDIA_UNAVAILABLE`] reasoning applied to a choice between
    /// codecs instead of a single string: a guest that advertised
    /// none of them is left exactly where it was before this message
    /// existed, decoding H.264 by reading the stream's own SPS
    /// (`avcCodecString`), because sending it anyway would put a discriminant
    /// its minor does not know on the wire (§9.1).
    ///
    /// `codec` is [`MediaCodec::to_wire`]'s byte, decoded with
    /// [`MediaCodec::try_from`]; an unrecognized byte is
    /// [`crate::error::CoreError::Malformed`] rather than a codec to guess
    /// at. The value is the intersection of what the guest's `Hello`
    /// advertised understanding with what the host can actually encode right
    /// now, falling back to `MediaCodec::H264` whenever that intersection is
    /// empty. AV1 is preferred over the baseline whenever both ends manage it
    /// and is reachable on a Windows host whose hardware encodes it (ADR
    /// 0069, ADR 0072); VP9 still has no encoder anywhere in this workspace,
    /// so it is never chosen no matter what a guest advertises (batch 09).
    MediaCodec {
        /// [`MediaCodec`] as a wire byte.
        codec: u8,
    },
    /// Guest to host: list this directory (§9.2; ADR 0075). New in minor 12.
    ///
    /// Sent only to a host whose `HelloAck` minor is at least this one and
    /// only by a guest whose `Hello` advertised [`FEATURE_FILE_BROWSE`] — the
    /// same shape [`FEATURE_STREAM_SIZE`] uses, since this is also a
    /// guest-to-host message and `HelloAck` carries no feature list of its
    /// own.
    ///
    /// One request, one directory: there is no recursive form, because a
    /// recursive walk is an unbounded amount of the host's disk read on a
    /// peer's say-so, and the guest that wants a subtree can ask for it one
    /// directory at a time and be refused at any of them.
    ///
    /// `path` is untrusted input, bounded here by
    /// [`crate::constants::DIR_PATH_MAX_BYTES`] before anything parses it and
    /// checked by `lumepeer_core::remote_path::safe_browse_path` before
    /// anything opens it.
    DirListRequest {
        /// Absolute path of the directory to list.
        path: String,
    },
    /// Host to guest: what that directory contains, or why it does not say
    /// (§9.2, §18; ADR 0075). New in minor 12.
    ///
    /// `entries` is empty exactly when `refused` is `Some`, or when the
    /// directory really is empty — the two are told apart by `refused`, and
    /// never by an empty list alone (§18: a refusal is said out loud, not
    /// mimed as "nothing here").
    ///
    /// `truncated` is the host saying it stopped at
    /// [`crate::constants::MAX_DIR_ENTRIES_PER_RESPONSE`], so a guest that
    /// sees it knows the directory has more in it rather than believing a
    /// short list.
    DirListResponse {
        /// Entries of the directory, in whatever order the platform reported
        /// them.
        entries: Vec<DirEntry>,
        /// Whether the host stopped at the entry bound.
        truncated: bool,
        /// Why the list is empty, when it is empty for a reason.
        refused: Option<DirListRefusal>,
    },
    /// Guest to host: offer me the file at this path (§9.2; ADR 0076). New in
    /// minor 13.
    ///
    /// Sent only by a guest whose `Hello` advertised [`FEATURE_FILE_MANAGE`],
    /// and acted on only for a guest holding both `file_browse` and
    /// `file_transfer`: naming a file is the browse half, moving its bytes is
    /// the transfer half, and neither on its own is enough (ADR 0076).
    ///
    /// The answer is not a new message on the happy path. A host that agrees
    /// sends the ordinary [`Self::FileOffer`] of §9.2 and the transfer runs
    /// exactly as any other does — same `rd/file/1` connection, same chunk
    /// format, same BLAKE3 check before anything leaves staging. Only a
    /// refusal needs a message of its own ([`Self::FileFetchRefused`]),
    /// because there is no offer to carry it.
    ///
    /// `path` is untrusted input, bounded here by
    /// [`crate::constants::DIR_PATH_MAX_BYTES`] before anything parses it and
    /// checked by `lumepeer_core::remote_path::safe_browse_path` before
    /// anything opens it — one file, named in full, never a pattern and never
    /// a directory to walk.
    FileFetchRequest {
        /// Absolute path of the file to send.
        path: String,
    },
    /// Host to guest: that fetch is not happening, and why (§18; ADR 0076).
    /// New in minor 13.
    ///
    /// A fetch that succeeds is answered by an ordinary [`Self::FileOffer`],
    /// so this message exists for the one case that has no offer to travel
    /// on. A guest that asked and heard nothing would otherwise sit watching
    /// for a file that is never coming.
    FileFetchRefused {
        /// Why the host will not send the file.
        reason: FileFetchRefusal,
    },
    /// Guest to host: an offer that also names the directory it is for
    /// (§9.2; ADR 0076). New in minor 13.
    ///
    /// [`Self::FileOffer`] with a destination, and nothing else: the host
    /// answers it with the ordinary [`Self::FileAccept`], and an acceptance
    /// runs the same engine an ordinary offer runs. The destination is what a
    /// file manager's upload means — the ordinary offer lands wherever the
    /// *receiving* user picks in a dialog, which is the right answer for a
    /// file that arrives unasked and the wrong one for a file dropped into a
    /// directory the guest is looking at.
    ///
    /// Both halves of the destination are untrusted: `dir` is checked by
    /// `safe_browse_path` and `name` by `remote_path::is_safe_component`, so
    /// nothing here can name a path outside the directory the guest chose,
    /// and the host still re-reads `file_browse` and `file_transfer` when it
    /// arrives.
    FilePutOffer {
        /// Absolute path of the directory the file is for.
        dir: String,
        /// Basename after normalization, no path separators.
        name: String,
        /// File size, at most `FILE_OFFER_MAX_BYTES`.
        size: u64,
        /// BLAKE3 of the whole file, verified before export from staging.
        hash: [u8; 32],
    },
    /// Sender to receiver: a whole directory, as the list of files in it
    /// (§9.2; ADR 0077). New in minor 14.
    ///
    /// A manifest, not an archive. The sender walks the tree once and names
    /// every file in it with its size; the receiver answers
    /// [`Self::DirAccept`] for the whole thing or for none of it, and each
    /// file then moves as an ordinary transfer — same `rd/file/1`, same
    /// chunks, same BLAKE3 per file. Archiving would have been one transfer
    /// instead of many, and would have cost the resume point of every file
    /// after the first, hidden the contents from the check the receiver
    /// makes before it accepts, and added a compression dependency to the
    /// TCB.
    ///
    /// Symbolic links are not in here at all: they are skipped by the walk
    /// rather than followed (a link out of the tree is a file the sender did
    /// not offer) and never recreated on the far side (a link is a claim
    /// about the *receiver's* filesystem). Empty directories are, as entries
    /// with `is_dir` set — a tree that arrives missing its empty folders is
    /// not the tree that was sent.
    ///
    /// Every `path` is a relative path inside the offered directory, checked
    /// by `lumepeer_core::remote_path::safe_relative_path` before anything
    /// joins it to a destination. That check is the whole of this message's
    /// risk: an entry naming `..`, an absolute path or a Windows drive would
    /// otherwise write outside the directory the receiver chose.
    DirOffer {
        /// Basename of the directory being offered, never a path.
        name: String,
        /// Absolute path of the directory on the *receiver* this is for, or
        /// `None` to let the receiver choose — a copied directory names
        /// nowhere, a file manager's upload names the folder it is looking
        /// at.
        dir: Option<String>,
        /// The files, at most `MAX_DIR_MANIFEST_ENTRIES` of them.
        entries: Vec<ManifestEntry>,
    },
    /// Answer to [`Self::DirOffer`]; `true` starts the files in manifest
    /// order (§9.2; ADR 0077). New in minor 14.
    DirAccept(bool),
    /// Guest to host: open a TCP connection to this address and give me a
    /// stream to it (§4.1; ADR 0078). New in minor 15.
    ///
    /// The most far-reaching request on this wire, and the one whose answer
    /// depends least on the request: the guest names an address, and the
    /// host answers from a list only the host writes. `tunnel` alone reaches
    /// nothing, an address on the list without `tunnel` reaches nothing, and
    /// both are re-read for **every** request rather than when the tunnel
    /// opened — a tunnel is many connections, and a revoke has to land on
    /// the next one rather than waiting for a socket to close.
    ///
    /// `host` is untrusted input that becomes a resolver call, bounded here
    /// by [`crate::constants::TUNNEL_HOST_MAX_BYTES`] before anything looks
    /// at it. Port zero is not an address.
    TunnelOpenRequest {
        /// Address as the guest names it, matched against the host's list.
        host: String,
        /// TCP port.
        port: u16,
        /// Identifier the guest chose for this stream, unique among the ones
        /// it has open. The guest names it because the guest is the side
        /// that has a local socket waiting on the answer, and both
        /// directions of `rd/tunnel/1` are framed by it.
        stream_id: u32,
    },
    /// Host to guest: whether that stream exists, and why not when it does
    /// not (§18; ADR 0078). New in minor 15.
    TunnelOpenResponse {
        /// The `stream_id` of the request being answered.
        stream_id: u32,
        /// Why the host will not open it, or `None` when it did.
        refused: Option<TunnelRefusal>,
    },
    /// Either side: this stream is finished (§4.1; ADR 0078). New in minor
    /// 15.
    ///
    /// Sent by whichever end saw its TCP connection end, and by the host for
    /// every open stream the moment the grant behind them goes. A close for
    /// a stream that is not open is ignored rather than an error: both ends
    /// may decide at once, and neither is wrong.
    TunnelClose {
        /// The stream that is over.
        stream_id: u32,
    },
    /// Guest to host: start a shell for me and give me a stream to it (§4.1;
    /// ADR 0079). New in minor 16.
    ///
    /// The whole ask. There is no program name in it and no arguments,
    /// deliberately: the shell is `$SHELL` or `%COMSPEC%` on the host's own
    /// terms, and a guest that could name the executable would hold arbitrary
    /// process execution under another name — which is not the permission the
    /// host's consent screen could state (ADR 0079).
    ///
    /// It carries no identifier either. The shell is the host's to name and it
    /// answers with one in [`Self::TerminalOpenResponse`]; a guest with two
    /// opens in flight pairs the answers with its asks in the order it sent
    /// them, which the strict `seq` of this channel makes well defined (§9.1).
    ///
    /// `cols` and `rows` are untrusted numbers that become a PTY allocation,
    /// bounded by [`crate::constants::TERMINAL_COLS_MAX`] and
    /// [`crate::constants::TERMINAL_ROWS_MAX`] before anything looks at them.
    /// A terminal of no width is not a terminal.
    TerminalOpenRequest {
        /// Width in character cells.
        cols: u16,
        /// Height in character cells.
        rows: u16,
    },
    /// Host to guest: whether that shell exists, and why not when it does not
    /// (§18; ADR 0079). New in minor 16.
    ///
    /// `session_id` names the **shell**, not the Lumepeer session — that one
    /// is [`MessageEnvelope::session_id`] and is sixteen bytes wide. It is
    /// unique among the shells this session has open, and it is the id both
    /// directions of `rd/term/1` are framed by.
    TerminalOpenResponse {
        /// Identifier the host gave this shell; meaningless when refused.
        session_id: u32,
        /// Why the host will not start it, or `None` when it did.
        refused: Option<TerminalRefusal>,
    },
    /// Guest to host: the window around this shell changed size (§4.1;
    /// ADR 0079). New in minor 16.
    ///
    /// Advisory in the sense that a resize of a shell that is not open is
    /// ignored rather than an error — the guest may have sent it while the
    /// host was killing the shell — and bounded exactly as the open request
    /// is, for the same reason.
    TerminalResize {
        /// The shell being resized.
        session_id: u32,
        /// New width in character cells.
        cols: u16,
        /// New height in character cells.
        rows: u16,
    },
    /// Either side: this shell is finished (§4.1; ADR 0079). New in minor 16.
    ///
    /// Sent by the guest that closed its terminal window, and by the host for
    /// every running shell the moment the grant behind them goes. A close for
    /// a shell that is not open is ignored rather than an error: both ends may
    /// decide at once, and neither is wrong — the same rule
    /// [`Self::TunnelClose`] follows.
    TerminalClose {
        /// The shell that is over.
        session_id: u32,
    },
    /// Guest to host: take this machine down (§4.1; ADR 0084). New in minor
    /// 17.
    ///
    /// The whole ask, and the last message of a session that is granted: the
    /// host stops being reachable shortly afterwards, so there is nothing to
    /// acknowledge and no answer variant beside this one. A host that never
    /// saw [`FEATURE_REBOOT`] in the guest's `Hello`, or whose session does
    /// not hold `reboot`, ignores it — deny-by-default, and the guest learns
    /// it by the machine still being there.
    ///
    /// It carries no delay and no "force" flag. How long the person at the
    /// host has to stop this is the host's own
    /// [`crate::constants::REBOOT_WARNING_SECS`], not a number a guest may
    /// name, and a guest that could ask for zero would be able to take the
    /// warning away.
    RebootRequest {
        /// Whether the machine is meant to come back.
        mode: RebootMode,
    },
    /// Host to guest: the grants of this guest's session that decide what the
    /// guest's own machine may send on its own (ADR 0123).
    ///
    /// Sent when a session starts and whenever the host flips one of them, and
    /// only to a guest that advertised [`FEATURE_SESSION_GRANTS`]. The guest's
    /// clipboard leaves its machine automatically only while
    /// `clipboard_write` is on, and its clipboard's file list only while
    /// `file_transfer` is: a host that only lets a guest watch receives
    /// neither.
    SessionGrants {
        /// The host would write what the guest copies onto its clipboard.
        clipboard_write: bool,
        /// The host takes files from this guest.
        file_transfer: bool,
    },
    /// Host to guest: prove you know the device password, without sending it
    /// (§8; ADR 0123).
    ///
    /// The stand-in for [`Self::UnattendedChallenge`] towards a guest that
    /// advertised [`FEATURE_UNATTENDED_PROOF`]. The guest runs the same
    /// Argon2id the host stored the password with, and uses the result as the
    /// password of a SPAKE2 exchange bound to both endpoint identities: a
    /// host that is not the one the password was set on learns nothing it
    /// can test a guess against, and a wrong password costs one attempt.
    UnattendedProofChallenge {
        /// Whether a one-time code must come with the proof.
        code_required: bool,
        /// The key derivation the host's stored password was made with.
        kdf: ProofKdf,
        /// The host's SPAKE2 message.
        host_message: Vec<u8>,
    },
    /// Guest to host: the answer to [`Self::UnattendedProofChallenge`]
    /// (ADR 0123).
    UnattendedProof {
        /// The guest's SPAKE2 message.
        guest_message: Vec<u8>,
        /// The one-time code, sealed under the exchange's key, when one is
        /// required.
        sealed_code: Option<Vec<u8>>,
        /// HMAC under the exchange's key over the session and the sealed
        /// code: what shows the host both sides derived the same key.
        confirm: [u8; 32],
    },
    /// Guest to host: change something on the host's disk (§9.2; ADR 0124).
    /// New in minor 20.
    ///
    /// Acted on only for a guest holding `file_browse` *and*
    /// `file_transfer`, re-read when it lands, exactly as a put is: the
    /// three operations are what a guest that can already write any file into
    /// any directory it can see needs to keep that directory tidy, and none
    /// of them reaches anything a put could not. Every path in `op` is
    /// untrusted input, bounded here and parsed by
    /// `lumepeer_core::remote_path` before anything touches the disk.
    ///
    /// `id` is the guest's own, echoed back in [`Self::FileOpResult`] so a
    /// guest with several in flight can tell the answers apart.
    FileOpRequest {
        /// Chosen by the guest; means nothing to the host.
        id: u32,
        /// What to do.
        op: FileOp,
    },
    /// Host to guest: how a [`Self::FileOpRequest`] went (§18; ADR 0124).
    /// New in minor 20.
    ///
    /// Always sent, success included: a guest that asked to delete something
    /// and heard nothing would have to guess whether it is gone.
    FileOpResult {
        /// The request's own `id`.
        id: u32,
        /// Why nothing happened, or `None` when it did.
        refused: Option<FileOpRefusal>,
    },
    /// Either side: what this machine is called and which operating system it
    /// runs, so the other side can show a name instead of a pseudonym
    /// (ADR 0121). New in minor 21.
    ///
    /// For people, not for decisions. Both fields are the sender's own claim,
    /// unverified, and nothing on the receiving side keys anything on them:
    /// sessions, remembered hosts and every command still name a peer by its
    /// pseudonymous label, which stays one hover away wherever the name is
    /// shown. A guest sends it right after the handshake; a host sends it only
    /// with the `ConsentGrant` that admits a guest, so an invite alone never
    /// learns what the machine behind it is called.
    DeviceInfo {
        /// The machine's own name as its operating system reports it, at most
        /// [`crate::constants::DEVICE_NAME_MAX_BYTES`] bytes.
        name: String,
        /// `std::env::consts::OS` of the sender (`windows`, `macos`, `linux`,
        /// …), at most [`crate::constants::DEVICE_OS_MAX_BYTES`] bytes. A
        /// string rather than an enum so that an operating system this build
        /// has never heard of is a value to draw a generic icon for, not a
        /// malformed frame that closes the connection (§9.1).
        os: String,
    },
    /// Host to guest: the encoders this host could use for this guest's
    /// picture right now, and the one this guest asked for (ADR 0143). New in
    /// minor 23.
    ///
    /// Sent with every media stream the host starts for the guest, after
    /// `MediaCodec`. `available` already leaves out an AV1 encoder for a
    /// guest that does not decode AV1, and always holds
    /// [`EncoderChoice::Auto`].
    EncoderOptions {
        /// What the guest may ask for, at most
        /// [`crate::constants::MAX_ENCODER_CHOICES`] entries.
        available: Vec<EncoderChoice>,
        /// What the guest asked for last, [`EncoderChoice::Auto`] until it
        /// asks.
        chosen: EncoderChoice,
    },
    /// Guest to host: encode my picture with this encoder from now on
    /// (ADR 0143). New in minor 23.
    ///
    /// Acted on only for a guest holding the `view` grant, and only for a
    /// choice the host itself could make; anything else is logged and
    /// ignored. The host restarts the media stream to apply it, and the
    /// guest's redial comes back on the new encoder.
    EncoderSelect {
        /// The encoder asked for.
        choice: EncoderChoice,
    },
    /// Retired (ADR 0186), like [`Self::LicenseWarn`]: a host's paid license
    /// (ADR 0173, minor 24).
    PeerLicense {
        /// Whatever an older host put here; never read.
        proof: Vec<u8>,
    },
    /// Guest to host: never spend more than this on my picture (ADR 0196).
    /// New in minor 25.
    ///
    /// Part of a quality preset, sent between its `StreamScaleRequest` and
    /// its `QualityAdjust`, and acted on only for a guest holding the `view`
    /// grant. A ceiling and nothing else: whatever the preset or the link
    /// asks for below it still stands.
    BitrateCeiling {
        /// Kilobits a second, at least `ABR_MIN_BITRATE_KBPS`; 0 lifts the
        /// ceiling.
        max_kbps: u32,
    },
    /// Either side: the network cards this machine can be woken through while
    /// it sleeps (ADR 0193). New in minor 26.
    ///
    /// Said once per session: by a host to the guest it admitted, and by a
    /// guest to a host it marked trusted. The other side keeps it, replacing
    /// what it knew. It authorizes nothing: whether anybody may have this
    /// machine woken is `crate::wake::may_wake`.
    WakeTargets {
        /// At most [`MAX_WAKE_TARGETS`], and never empty: a machine with no
        /// such card sends nothing.
        targets: Vec<WakeTarget>,
    },
    /// Guest to host: give this machine a monitor that exists only in
    /// software and show it to me (ADR 0197). New in minor 27.
    ///
    /// Acted on only for a guest holding the `virtual_display` grant. Asked
    /// again while this guest's display is there, it changes that one's size:
    /// a host has at most one. The display goes with the session.
    VirtualDisplayRequest {
        /// Width in pixels, at least `VIRTUAL_DISPLAY_MIN_PX`.
        width: u32,
        /// Height in pixels, at least `VIRTUAL_DISPLAY_MIN_PX`.
        height: u32,
        /// The guest's own scale, 100 to `VIRTUAL_DISPLAY_MAX_SCALE_PERCENT`.
        /// A wish: a host that cannot scale a display makes it at 100.
        scale_percent: u32,
        /// Refresh rate, 1 to `VIRTUAL_DISPLAY_MAX_REFRESH_HZ`.
        refresh_hz: u32,
    },
    /// Guest to host: take my virtual display away again (ADR 0197). New in
    /// minor 27.
    VirtualDisplayRemove,
    /// Host to guest: where the virtual display stands (ADR 0197). New in
    /// minor 27.
    ///
    /// Said with the grant that made the guest a viewer, whenever the
    /// `virtual_display` grant moves, and as the answer to the two requests
    /// above.
    VirtualDisplayStatus(VirtualDisplayStatus),
    /// Host to guest: whether your click left the focus in a field that takes
    /// text (ADR 0211). New in minor 28.
    ///
    /// Said after a click of a guest that advertised [`FEATURE_TEXT_FIELD`],
    /// and only by a host that can tell. Never what the field is or holds.
    TextField {
        /// Whether typing would put text there.
        focused: bool,
    },
}

/// What a host says about its virtual display (ADR 0197).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VirtualDisplayStatus {
    /// There is none, and this guest may ask for one.
    Offered,
    /// Asked for, and the system has not made it yet.
    Starting,
    /// It is there, and it is what the guest is being shown.
    Ready {
        /// Its id in the `MonitorsList` sent right before this.
        monitor_id: u32,
        /// Width in pixels, as made: not always as asked.
        width: u32,
        /// Height in pixels.
        height: u32,
    },
    /// There is none, for this reason.
    Unavailable(VirtualDisplayUnavailableReason),
}

/// Why a host has no virtual display for a guest (ADR 0197).
///
/// A closed set for the reason [`DisplayModeUnavailableReason`] is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VirtualDisplayUnavailableReason {
    /// This guest does not hold the `virtual_display` grant.
    NotGranted,
    /// This desktop has no way to make one.
    PlatformUnsupported,
    /// The one display there can be is another guest's, or was made on the
    /// host itself.
    InUse,
    /// The system, or the person at its screen, said no.
    Refused,
}

/// One encoder a guest can ask its host to use (ADR 0143).
///
/// A closed set, decoded by `serde`: a discriminant outside it is a malformed
/// frame (§9.1), never a guess at an encoder this build does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EncoderChoice {
    /// The host decides, by the rule of ADR 0141.
    Auto,
    /// H.264 on the host's hardware encoder.
    H264Hardware,
    /// H.264 in software, `openh264`. Never offered since ADR 0162 removed
    /// it; kept so the wire's discriminants do not move, and refused like any
    /// other choice a host cannot make.
    H264Software,
    /// AV1 on the host's hardware encoder.
    Av1Hardware,
    /// AV1 in software, libaom.
    Av1Software,
}

/// One change a guest may ask a host to make to its own disk
/// (§9.2; ADR 0124).
///
/// Three and no more. There is no copy and no move between directories: a
/// copy on the host is a download and an upload, and a move is a copy and a
/// delete, each authorized on its own. Every path is absolute and passes
/// `remote_path::safe_browse_path`; a new name passes
/// `remote_path::is_safe_component`, so a rename never leaves the directory
/// it happened in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileOp {
    /// Create the directory `path`. Its parent must already exist; nothing
    /// above it is created on the guest's say-so.
    MakeDir {
        /// Absolute path of the directory to create.
        path: String,
    },
    /// Give the file or directory at `path` the basename `name`, in the
    /// directory it is already in.
    Rename {
        /// Absolute path of the entry to rename.
        path: String,
        /// Its new basename, never a path.
        name: String,
    },
    /// Delete the file at `path`, or the directory at `path` with everything
    /// in it. A symbolic link is removed as a link; what it points to is not
    /// touched.
    Delete {
        /// Absolute path of the entry to delete.
        path: String,
    },
}

/// Why a host did not carry out a [`MessageKind::FileOpRequest`]
/// (§18; ADR 0124).
///
/// A closed set, like [`FileFetchRefusal`]. The two a guest can act on get
/// their own variants — a name that is taken, a thing that is not there any
/// more — and every other failure of the disk is [`Self::Failed`], because
/// the host's own error text is a fact about its filesystem the guest has no
/// business reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileOpRefusal {
    /// This session does not hold both `file_browse` and `file_transfer`, or
    /// it is no longer active.
    NotGranted,
    /// A path or a name this build will not act on: relative, climbing,
    /// naming a device, or a drive or filesystem root.
    BadPath,
    /// Something with that name is already there.
    Exists,
    /// There is nothing at that path.
    NotFound,
    /// This session already has
    /// [`crate::constants::MAX_FILE_OPS_IN_FLIGHT`] operations running.
    Busy,
    /// The host's disk refused: permissions, a file in use, anything else.
    Failed,
}

/// The key derivation of a device password, as a host hands it to a guest
/// that has to repeat it (ADR 0123): Argon2id, version 0x13, with the salt and
/// costs the host's stored hash was made with.
///
/// Every field is chosen by the host, which may not be the host the guest
/// believes it is, so a guest only runs a derivation that is within the
/// bounds [`Self::within_bounds`] names — a host must not be able to make a
/// guest spend a gigabyte and a minute on one login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProofKdf {
    /// The salt, raw.
    pub salt: Vec<u8>,
    /// Memory cost in KiB.
    pub memory_kib: u32,
    /// Time cost.
    pub iterations: u32,
    /// Parallelism.
    pub lanes: u32,
    /// Length of the derived key in bytes.
    pub output_len: u32,
}

impl ProofKdf {
    /// Whether this derivation is one a guest will run.
    #[must_use]
    pub fn within_bounds(&self) -> bool {
        (UNATTENDED_PROOF_MIN_SALT_BYTES..=UNATTENDED_PROOF_MAX_SALT_BYTES)
            .contains(&self.salt.len())
            && (1..=UNATTENDED_PROOF_MAX_MEMORY_KIB).contains(&self.memory_kib)
            && (1..=UNATTENDED_PROOF_MAX_ITERATIONS).contains(&self.iterations)
            && (1..=UNATTENDED_PROOF_MAX_LANES).contains(&self.lanes)
            && usize::try_from(self.output_len).is_ok_and(|len| {
                (UNATTENDED_PROOF_MIN_OUTPUT_BYTES..=UNATTENDED_PROOF_MAX_OUTPUT_BYTES)
                    .contains(&len)
            })
    }
}

impl MessageKind {
    /// The one direction this message may travel in, or `None` for one either
    /// side of a session sends (§2.3; ADR 0122).
    ///
    /// The frame reader already refuses an envelope whose own `direction`
    /// field disagrees with the stream it came in on, but that field is the
    /// sender's to fill in: it says which way the *stream* runs, not that the
    /// message is one the sender's side may send. A guest that wrote a
    /// `ConsentGrant` onto its own stream would pass every check below this
    /// one. So each kind is placed here once, and the receiver drops a message
    /// that came from the wrong end before any handler sees it.
    ///
    /// Exhaustive with no `_` arm on purpose: a new message cannot exist
    /// without somebody deciding which end may send it.
    #[must_use]
    pub const fn direction(&self) -> Option<Direction> {
        match self {
            // The host's answers and announcements.
            Self::HelloAck { .. }
            | Self::ConsentGrant(_)
            | Self::ConsentRevoke
            | Self::LicenseDeny { .. }
            | Self::PeerLicense { .. }
            | Self::RecordAck(_)
            | Self::CursorShape { .. }
            | Self::MonitorsList { .. }
            | Self::PrivacyModeAck { .. }
            | Self::MediaUnavailable(_)
            | Self::SasAck { .. }
            | Self::UnattendedChallenge { .. }
            | Self::UnattendedReject(_)
            | Self::DisplayModesList { .. }
            | Self::MediaCodec { .. }
            | Self::DirListResponse { .. }
            | Self::FileFetchRefused { .. }
            | Self::TunnelOpenResponse { .. }
            | Self::TerminalOpenResponse { .. }
            | Self::SessionGrants { .. }
            | Self::UnattendedProofChallenge { .. }
            | Self::FileOpResult { .. }
            | Self::EncoderOptions { .. }
            | Self::VirtualDisplayStatus(_)
            | Self::TextField { .. } => Some(Direction::HostToGuest),
            // The guest's requests: everything that asks the host to do
            // something to its own machine.
            Self::Hello { .. }
            | Self::ResumeHello { .. }
            | Self::ConsentRequest
            | Self::InputEvent(_)
            | Self::RecordRequest
            | Self::KeyframeRequest
            | Self::MonitorSelect { .. }
            | Self::PrivacyMode { .. }
            | Self::SasRequest
            | Self::UnattendedAuth { .. }
            | Self::ReceiverReport { .. }
            | Self::StreamScaleRequest { .. }
            | Self::DisplaySetMode { .. }
            | Self::StreamSizeRequest { .. }
            | Self::DirListRequest { .. }
            | Self::FileFetchRequest { .. }
            | Self::FilePutOffer { .. }
            | Self::TunnelOpenRequest { .. }
            | Self::TerminalOpenRequest { .. }
            | Self::TerminalResize { .. }
            | Self::RebootRequest { .. }
            | Self::UnattendedProof { .. }
            | Self::FileOpRequest { .. }
            | Self::EncoderSelect { .. }
            | Self::BitrateCeiling { .. }
            | Self::VirtualDisplayRequest { .. }
            | Self::VirtualDisplayRemove => Some(Direction::GuestToHost),
            // Content between two people, transfers either of them can
            // start, the keepalive, and the ends of things either side can
            // end.
            Self::SessionStart
            | Self::SessionStop
            | Self::ClipboardSync { .. }
            | Self::FileOffer { .. }
            | Self::FileAccept(_)
            | Self::QualityAdjust { .. }
            | Self::Ping(_)
            | Self::Pong(_)
            | Self::Chat { .. }
            | Self::AudioStart { .. }
            | Self::AudioStop
            | Self::FileAbort { .. }
            | Self::FileChunkAck { .. }
            | Self::FileTransferStart { .. }
            | Self::ClipboardFileOffer { .. }
            | Self::ClipboardFileAccept(_)
            | Self::DirOffer { .. }
            | Self::DirAccept(_)
            | Self::TunnelClose { .. }
            | Self::TerminalClose { .. }
            // What each machine is called: both ends say it about themselves
            // (ADR 0121).
            | Self::DeviceInfo { .. }
            // And what each can be woken through (ADR 0193).
            | Self::WakeTargets { .. }
            // Retired, and once sent by either side (ADR 0186).
            | Self::LicenseWarn { .. } => None,
        }
    }
}

/// What a [`MessageKind::RebootRequest`] asks for (§4.1; ADR 0084).
///
/// Two variants and no third, because there is no third answer to "does this
/// machine come back": [`Self::Shutdown`] is the one that also ends every
/// future session, since nothing in this protocol can press a power button.
/// The guest's interface warns about that separately, and the host's warning
/// says which of the two it is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RebootMode {
    /// Restart, and come back.
    Reboot,
    /// Power off, and stay off until somebody is physically there.
    Shutdown,
}

/// Why a host will not start a shell (§18; ADR 0079).
///
/// A closed set, and coarse in the same way [`TunnelRefusal`] is — except for
/// the one distinction a guest can act on and an operator needs to hear.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerminalRefusal {
    /// This session does not hold `terminal`, or it is no longer active
    /// (ADR 0079).
    NotGranted,
    /// This session already holds
    /// [`crate::constants::MAX_TERMINALS_PER_SESSION`] shells. The guest can
    /// act on this one: close a terminal and ask again.
    TooMany,
    /// The host could not run the shell as its own interactive user, and
    /// refused to run it as anything else (ADR 0079 decision 2).
    ///
    /// Its own variant rather than part of `Unavailable` because it is the
    /// one refusal that is not a malfunction: the host is working exactly as
    /// intended, and an operator told "unavailable" would go looking for a
    /// bug instead of reading it as the boundary it is. On Windows it means
    /// the elevated client found no unelevated desktop session to borrow a
    /// token from; on Unix it means the client is running as `root`, and
    /// "drop to whom" is a decision nobody made.
    CannotDropPrivileges,
    /// The host has no shell to run, or the pseudo-terminal could not be
    /// created.
    Unavailable,
}

/// Why a host will not open a tunnel stream (§18; ADR 0078).
///
/// A closed set, and deliberately coarse in the same way
/// [`DirListRefusal`] is: which of the two decisions is missing — the grant
/// or the address — is a fact about the host's own consent screen, and the
/// guest's next move is the same either way. `TooMany` is the exception,
/// because the guest can act on it: close a stream and try again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TunnelRefusal {
    /// This session does not hold `tunnel`, or this address is not on the
    /// list the host wrote for it (ADR 0078).
    NotGranted,
    /// The address is not one this build will parse: empty, over the length
    /// bound, port zero, or carrying something that is not part of a host
    /// name.
    BadTarget,
    /// The host could not reach it: nothing is listening, the connection was
    /// refused, the name did not resolve.
    Unreachable,
    /// This session already holds
    /// [`crate::constants::MAX_TUNNEL_STREAMS_PER_SESSION`] streams.
    TooMany,
}

/// One file or empty directory inside a [`MessageKind::DirOffer`] manifest
/// (§9.2; ADR 0077).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEntry {
    /// Path relative to the offered directory, `/`-separated, never
    /// absolute and never containing `..`
    /// (`lumepeer_core::remote_path::safe_relative_path`).
    pub path: String,
    /// Size in bytes; zero for a directory.
    pub size: u64,
    /// Whether this entry is a directory to create and not a file to move.
    ///
    /// Only ever an *empty* one: a directory with anything in it is implied
    /// by the paths of the things in it, and naming it as well would be the
    /// same fact twice.
    pub is_dir: bool,
}

/// Video codec identifier carried in [`MessageKind::MediaCodec`]'s `codec`
/// byte (§11; ADR 0067).
///
/// A closed set, and untrusted the moment it arrives: [`Self::try_from`]
/// refuses any byte outside it with [`crate::error::CoreError::Malformed`]
/// rather than guessing at an unknown codec (§9.1) — the same discipline
/// [`UnattendedRejection`] and [`MediaUnavailableReason`] already apply to
/// their own closed sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCodec {
    /// Mandatory desktop baseline; every peer can decode it. Has no
    /// `Hello.features` string of its own.
    H264 = 0,
    /// Preferred whenever both ends can manage it, which needs mutual
    /// hardware support (`lumepeer_media::encode::VideoCodec::Av1`; §11,
    /// ADR 0072). Gated on [`FEATURE_CODEC_AV1`].
    Av1 = 1,
    /// Optional; H.265, from a hardware encoder only. Gated on
    /// [`FEATURE_CODEC_H265`] (ADR 0190).
    H265 = 2,
    /// Optional; VP9. Gated on [`FEATURE_CODEC_VP9`].
    Vp9 = 3,
}

impl MediaCodec {
    /// This codec's [`MessageKind::MediaCodec`] wire byte.
    #[must_use]
    pub const fn to_wire(self) -> u8 {
        self as u8
    }
}

impl TryFrom<u8> for MediaCodec {
    type Error = CoreError;

    /// # Errors
    /// [`CoreError::Malformed`] for any byte this enum has not assigned —
    /// the untrusted-input rule of §9.1 applied to a peer's numeric claim.
    fn try_from(byte: u8) -> Result<Self> {
        match byte {
            0 => Ok(Self::H264),
            1 => Ok(Self::Av1),
            // H.265's own byte again, kept free by ADR 0072 for this.
            2 => Ok(Self::H265),
            3 => Ok(Self::Vp9),
            _ => Err(CoreError::Malformed),
        }
    }
}

/// Why an unattended admission was refused (§8, §18).
///
/// A closed set, and deliberately coarse in the same way
/// `unattended::UnattendedError` is: it never says how close a guess was, and
/// it never distinguishes "the password was right but the code was not" from
/// the other way round. `LockedOut` carries only the remaining seconds, which
/// the guest needs in order to stop retrying.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnattendedRejection {
    /// The password did not verify, or none was presented.
    BadPassword,
    /// The one-time code did not verify, or none was presented.
    BadCode,
    /// Every attempt is refused until the lockout expires (§18).
    LockedOut {
        /// Seconds until attempts are accepted again.
        remaining_secs: u64,
    },
    /// This host cannot decide right now: unattended access is not configured,
    /// or its stored credentials are unusable. Not a verdict on the guest.
    Unavailable,
}

/// Why a host cannot produce media (§18).
///
/// A closed set, not a free-text reason: this crosses onto a screen the
/// host's operator does not control, and §15 keeps host-identifying detail
/// (device names, driver versions, paths) off the wire. The guest turns it
/// into localized text of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaUnavailableReason {
    /// The host has no screen-capture backend for its platform.
    NoCaptureBackend,
    /// The host has no video encoder it can build.
    NoEncoder,
    /// The host's Windows capture is currently blocked by a secure desktop
    /// (lock screen, UAC prompt or fast user switch) and is retrying on its
    /// own (`docs/bugs/11-uac-degradation.md`). Unlike the two reasons
    /// above, this is not permanent: the session stays open, and the guest
    /// should expect it to clear without a reconnect.
    SecureDesktopActive,
    /// The host's operating system refused this app screen capture: macOS
    /// Screen Recording is not granted, or the Wayland portal dialog was
    /// dismissed. Terminal for this session, like `NoCaptureBackend`, but
    /// not a fact about the host's build: someone at the host can grant it,
    /// and a later session asks again. Sent only to a guest at minor 19 or
    /// later (ADR 0110).
    CaptureDenied,
    /// The host built a video encoder, and it refused every frame for
    /// [`crate::constants::ENCODE_REFUSALS_BEFORE_FAULT`] frames in a row.
    /// Terminal for this session, like `NoEncoder`, but not a fact about the
    /// host's build: the encoder exists, and the next session builds a fresh
    /// one. Sent only to a guest at minor 22 or later (ADR 0135).
    EncoderFailed,
}

/// Pixel geometry plus pixel payload of one cursor shape (§11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorShapeData {
    /// Width in pixels, at least 1.
    pub width: u16,
    /// Height in pixels, at least 1.
    pub height: u16,
    /// Hotspot x within the shape, strictly less than `width`.
    pub hotspot_x: u16,
    /// Hotspot y within the shape, strictly less than `height`.
    pub hotspot_y: u16,
    /// Premultiplied **BGRA** pixels, exactly `width * height * 4` bytes and
    /// at most `MAX_CURSOR_SHAPE_PIXELS * 4`.
    ///
    /// The field name says RGBA and the format is BGRA, which is a
    /// contradiction that had to be resolved in one direction or the other.
    /// It is resolved here, in the comment, because the *bytes* are settled:
    /// every backend that can report a cursor at all produces BGRA — Windows
    /// hands back `DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR` as a 32bpp BGRA
    /// bitmap, and X11's XFIXES `GetCursorImage` returns premultiplied ARGB
    /// packed into a `CARD32`, which is the same four bytes in little-endian
    /// order. Renaming the field would change the postcard-encoded *shape* of
    /// this message and break the golden vectors of §17.2, so the name stays
    /// and this comment is the authority.
    pub rgba: Vec<u8>,
}

/// One file named in a [`MessageKind::ClipboardFileOffer`] (docs/bugs/
/// 14-clipboard-files.md #2; ADR 0047).
///
/// Deliberately the same two fields [`MessageKind::FileOffer`] restates on
/// the wire, minus the hash: hashing every file on a clipboard just to
/// announce it would be a full disk pass nobody asked for yet (ADR 0027), so
/// the hash is computed only once the specific file is actually accepted,
/// exactly as it already is for the first offer a user makes through the
/// picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardFileEntry {
    /// Basename, already normalized on the sending side the same way
    /// `FileOffer` is — no path separators, nothing a receiver would have to
    /// repair.
    pub name: String,
    /// File size, at most `FILE_OFFER_MAX_BYTES`.
    pub size: u64,
}

/// One monitor of the host, as reported in `MonitorsList` (§11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorInfo {
    /// Host-assigned stable id a guest passes back in `MonitorSelect`.
    pub id: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Whether this is the host's primary display.
    pub primary: bool,
}

/// One display mode of the host's currently targeted monitor, as reported in
/// `DisplayModesList` (§11; docs/bugs/16-host-display-mode.md #2; ADR 0048).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayModeInfo {
    /// Host-assigned id a guest passes back in `DisplaySetMode`.
    pub id: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Refresh rate in Hz.
    pub refresh_hz: u32,
}

/// Why a host announced no display modes (§18; docs/bugs/
/// 16-host-display-mode.md #2; ADR 0048).
///
/// A closed set, not a free-text reason, matching
/// [`MediaUnavailableReason`]'s shape: §15 keeps host-identifying detail off
/// the wire, and the guest turns this into localized text of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayModeUnavailableReason {
    /// This guest does not hold the `display_mode` grant.
    NotGranted,
    /// This platform cannot enumerate or change display modes at all
    /// (Wayland, ADR 0010; macOS, out of scope this iteration).
    PlatformUnsupported,
    /// The platform can enumerate in principle but reported nothing for the
    /// monitor currently targeted.
    NoModesReported,
}

/// One entry of a `DirListResponse` (§9.2; ADR 0075).
///
/// Four fields, and no more, on purpose: a name, a size, whether it is a
/// directory and when it was last written. Attributes, owner, permissions and
/// link targets are all information about the host's machine and its accounts
/// rather than about the file a guest is going to ask for (§15), and a guest
/// deciding what to fetch needs none of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntry {
    /// Entry name, a single path component and never a path
    /// (`lumepeer_core::remote_path::is_safe_component`).
    pub name: String,
    /// Size in bytes; zero for a directory, whose size means nothing the
    /// guest can use.
    pub size: u64,
    /// Whether this entry is a directory. A symbolic link is **not** reported
    /// as one even when it points at a directory: the host does not follow
    /// it, so calling it a directory would promise a listing that the next
    /// request cannot produce.
    pub is_dir: bool,
    /// Last modification time, Unix seconds, or zero when the platform did
    /// not report one.
    pub modified_unix: u64,
}

/// Why a host answered a `DirListRequest` with no entries (§18; ADR 0075).
///
/// A closed set, not a free-text reason, exactly as
/// [`DisplayModeUnavailableReason`] is and for the same §15 reason: an OS
/// error string names paths, accounts and products of the host's machine.
///
/// The distinction matters to the guest and not only to a log: "you may not"
/// is a permission the host can grant, "I could not read it" is a directory
/// to skip, and an empty list with neither is a directory that is genuinely
/// empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DirListRefusal {
    /// This guest does not hold the `file_browse` grant (ADR 0075).
    ///
    /// The answer to a guest that never had it and to one whose host
    /// withdrew it mid-session; from the wire the two are the same fact.
    NotGranted,
    /// The path was refused before it reached the filesystem: not absolute,
    /// a traversal, a UNC or device path, or over the length bound
    /// (`lumepeer_core::remote_path::safe_browse_path`).
    BadPath,
    /// The operating system refused the directory, or it is not a directory.
    ///
    /// Deliberately one variant and not two: "no such directory" and
    /// "permission denied" told apart is an oracle for what exists on the
    /// host, which is the one thing a listing must not answer about places
    /// the guest may not read.
    Unreadable,
}

/// Why a host will not send the file a guest named (§18; ADR 0076).
///
/// A closed set, and deliberately its own type rather than a reuse of
/// [`DirListRefusal`]. The first three answers are the same three a listing
/// gives, for the same reasons — including "no such file" folded into
/// `Unreadable`, so a fetch is no more of an oracle for what exists than a
/// listing is — but a fetch has a fourth answer a listing cannot have, and
/// growing the frozen listing enum to carry it would put a variant on the
/// wire that every peer built before minor 13 reads as malformed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileFetchRefusal {
    /// This guest does not hold both `file_browse` and `file_transfer`
    /// (ADR 0076).
    ///
    /// One answer for both halves on purpose: which of the two the host is
    /// missing is a fact about the host's consent screen, and the guest's
    /// next move — ask the operator — is the same either way.
    NotGranted,
    /// The path was refused before it reached the filesystem: not absolute, a
    /// traversal, a UNC or device path, or over the length bound
    /// (`lumepeer_core::remote_path::safe_browse_path`).
    BadPath,
    /// The operating system refused the file, it is not a regular file, or it
    /// is over [`crate::constants::FILE_OFFER_MAX_BYTES`].
    Unreadable,
    /// This guest already has [`crate::constants::MAX_PENDING_FILE_OFFERS`]
    /// fetches outstanding on this session.
    ///
    /// Not a refusal of the file and not a refusal of the guest: a host that
    /// hashed every path a peer asked for would be doing a full disk pass per
    /// request, which is the shape of failure the pending-offer bound already
    /// exists to stop on the way in.
    TooMany,
}

/// Input event payload: logical key plus physical scancode, never raw OS
/// handles (§11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputEventPayload {
    /// Platform-independent logical key or button identifier.
    pub logical: u32,
    /// Physical scancode as reported by the guest.
    pub scancode: u32,
    /// Modifier bitmask.
    pub modifiers: u32,
    /// Event-specific data (pointer coordinates, wheel delta, press/release).
    pub detail: InputDetail,
}

/// Discriminates the kind of input carried by an [`InputEventPayload`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputDetail {
    /// Key or button press.
    Press,
    /// Key or button release.
    Release,
    /// Absolute pointer motion, normalized to the captured surface.
    PointerMove {
        /// Horizontal position in 0..=65535 of the captured surface width.
        x: u16,
        /// Vertical position in 0..=65535 of the captured surface height.
        y: u16,
    },
    /// Scroll wheel movement.
    Wheel {
        /// Horizontal delta; positive scrolls right.
        dx: i16,
        /// Vertical delta; positive scrolls up, like a forward wheel notch.
        dy: i16,
    },
}

/// The bounds of one `DirListResponse` (§9.1; ADR 0075).
///
/// The same three questions `DisplayModesList` is asked in `check_limits`,
/// and for the same reason: a count before anything downstream allocates per
/// entry, a name bound per entry, and a refusal that cannot arrive alongside
/// the entries it says are absent.
///
/// # Errors
/// [`CoreError::Malformed`] for any of the three.
fn check_dir_listing(entries: &[DirEntry], refused: Option<DirListRefusal>) -> Result<()> {
    if entries.len() > MAX_DIR_ENTRIES_PER_RESPONSE {
        return Err(CoreError::Malformed);
    }
    if refused.is_some() && !entries.is_empty() {
        return Err(CoreError::Malformed);
    }
    if entries
        .iter()
        .any(|entry| entry.name.is_empty() || entry.name.len() > FILE_NAME_MAX_BYTES)
    {
        return Err(CoreError::Malformed);
    }
    Ok(())
}

/// Checks a display-mode list the same three ways `check_dir_listing` checks
/// a directory listing (docs/bugs/16-host-display-mode.md #2).
///
/// `modes` and `reason` must never disagree about which state the list is in:
/// a populated list next to an explanation for why it is empty, or an empty
/// list with no explanation at all, is not a state a well-behaved host can
/// produce, so a peer claiming one is malformed rather than merely unusual.
/// The count is bounded the same way `MonitorsList` bounds its own entries,
/// before anything downstream allocates per mode.
///
/// # Errors
/// [`CoreError::Malformed`] for any of the three.
fn check_display_modes(
    modes: &[DisplayModeInfo],
    reason: Option<DisplayModeUnavailableReason>,
) -> Result<()> {
    if modes.is_empty() == reason.is_none() {
        return Err(CoreError::Malformed);
    }
    if modes.len() > MAX_DISPLAY_MODES_PER_HOST {
        return Err(CoreError::Malformed);
    }
    if modes
        .iter()
        .any(|mode| mode.width == 0 || mode.height == 0 || mode.refresh_hz == 0)
    {
        return Err(CoreError::Malformed);
    }
    Ok(())
}

/// Bounds a directory manifest before anything walks it (§9.1; ADR 0077).
///
/// The count first, because everything after it is per entry; then the two
/// strings that become paths on this machine, and then each entry's own path
/// as a *string* — `safe_relative_path` is what decides whether it is a path
/// this side will join to anything, and it runs where the joining happens,
/// not here.
///
/// # Errors
/// [`CoreError::Malformed`] for a manifest over the entry bound, an empty or
/// overlong directory name, a destination over the path bound, an entry with
/// an empty or overlong path, or a directory entry claiming a size.
fn check_manifest(name: &str, dir: Option<&str>, entries: &[ManifestEntry]) -> Result<()> {
    if entries.len() > MAX_DIR_MANIFEST_ENTRIES {
        return Err(CoreError::Malformed);
    }
    if name.is_empty() || name.len() > FILE_NAME_MAX_BYTES {
        return Err(CoreError::Malformed);
    }
    if dir.is_some_and(|dir| dir.is_empty() || dir.len() > DIR_PATH_MAX_BYTES) {
        return Err(CoreError::Malformed);
    }
    if entries.iter().any(|entry| {
        entry.path.is_empty()
            || entry.path.len() > MANIFEST_PATH_MAX_BYTES
            || entry.size > FILE_OFFER_MAX_BYTES
            || (entry.is_dir && entry.size != 0)
    }) {
        return Err(CoreError::Malformed);
    }
    Ok(())
}

/// Bounds the address a tunnel request names (§9.1; ADR 0078).
///
/// A host name is untrusted input that becomes a resolver call on the far
/// side, so it is bounded as a *string* before anything looks at it — and
/// port zero is not an address, it is the operating system being asked to
/// pick one, which is not a thing a peer may ask of this host.
///
/// # Errors
/// [`CoreError::Malformed`] for an empty or overlong host, or port zero.
fn check_tunnel_target(host: &str, port: u16) -> Result<()> {
    if host.is_empty() || host.len() > TUNNEL_HOST_MAX_BYTES || port == 0 {
        return Err(CoreError::Malformed);
    }
    Ok(())
}

/// Bounds a terminal's geometry before it becomes a PTY size (§9.1;
/// ADR 0079).
///
/// A terminal of no width or no height is not a terminal, and one past the
/// bound is a peer's number rather than a window anybody has. Checked here
/// rather than at the point of use because the range is static — unlike
/// `MonitorSelect`, which can only be checked against a host's own runtime
/// monitor count — and a resize is checked exactly as an open is, because it
/// reaches the same allocation.
///
/// # Errors
/// [`CoreError::Malformed`] for a zero or over-bound `cols` or `rows`.
const fn check_terminal_size(cols: u16, rows: u16) -> Result<()> {
    if cols == 0 || rows == 0 || cols > TERMINAL_COLS_MAX || rows > TERMINAL_ROWS_MAX {
        return Err(CoreError::Malformed);
    }
    Ok(())
}

/// Bounds both halves of a put offer's destination (§9.1; ADR 0076).
///
/// The directory as a string like every other path on this wire, before
/// anything parses it; the name and the size exactly as `FileOffer` bounds
/// its own, since this *is* an offer with a directory attached.
///
/// # Errors
/// [`CoreError::Malformed`] for any of the four.
fn check_put_offer(dir: &str, name: &str, size: u64) -> Result<()> {
    if dir.is_empty() || dir.len() > DIR_PATH_MAX_BYTES {
        return Err(CoreError::Malformed);
    }
    if name.is_empty() || name.len() > FILE_NAME_MAX_BYTES || size > FILE_OFFER_MAX_BYTES {
        return Err(CoreError::Malformed);
    }
    Ok(())
}

/// Bounds the strings a file operation carries (§9.1; ADR 0124).
///
/// As strings only, like every other path on this wire: whether one is a path
/// this host will act on is `remote_path`'s decision, made where the path is
/// used.
///
/// # Errors
/// [`CoreError::Malformed`] for an empty or overlong path, or an empty or
/// overlong new name.
fn check_file_op(op: &FileOp) -> Result<()> {
    let path = match op {
        FileOp::MakeDir { path } | FileOp::Delete { path } => path,
        FileOp::Rename { path, name } => {
            if name.is_empty() || name.len() > FILE_NAME_MAX_BYTES {
                return Err(CoreError::Malformed);
            }
            path
        }
    };
    if path.is_empty() || path.len() > DIR_PATH_MAX_BYTES {
        return Err(CoreError::Malformed);
    }
    Ok(())
}

impl MessageEnvelope {
    /// Serializes the envelope.
    ///
    /// # Errors
    /// Returns [`CoreError::FrameSize`] if the encoding exceeds
    /// `MAX_CONTROL_FRAME_BYTES`, and [`CoreError::Malformed`] if `postcard`
    /// cannot encode the value.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let bytes = postcard::to_allocvec(self).map_err(|_| CoreError::Malformed)?;
        if bytes.is_empty() || bytes.len() > MAX_CONTROL_FRAME_BYTES {
            return Err(CoreError::FrameSize { size: bytes.len() });
        }
        Ok(bytes)
    }

    /// Deserializes an envelope from an already length-checked frame.
    ///
    /// # Errors
    /// Returns [`CoreError::FrameSize`] if `bytes` is empty or longer than
    /// `MAX_CONTROL_FRAME_BYTES`, and [`CoreError::Malformed`] on any decoding
    /// failure. The size check happens before `postcard` touches the input
    /// (§9.1: allocation-DoS protection).
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.is_empty() || bytes.len() > MAX_CONTROL_FRAME_BYTES {
            return Err(CoreError::FrameSize { size: bytes.len() });
        }
        // `postcard::from_bytes` stops at the end of the value and ignores
        // whatever follows. A frame is length-prefixed, so trailing bytes mean
        // the two sides disagree about what the frame contains; that is a
        // malformed frame, not a decodable one with padding. Rejecting it also
        // keeps the encoding canonical, which the interop vectors of §17.2 rely
        // on.
        let (envelope, rest) =
            postcard::take_from_bytes::<Self>(bytes).map_err(|_| CoreError::Malformed)?;
        if !rest.is_empty() {
            return Err(CoreError::Malformed);
        }
        envelope.check_limits()?;
        Ok(envelope)
    }

    /// Enforces the per-message limits of §14 that are narrower than the
    /// frame bound (§9.1 allocation-DoS protection at the type level).
    ///
    /// # Errors
    /// [`CoreError::Malformed`] when any payload exceeds its constant:
    /// chat text over `CHAT_MAX_BYTES`, clipboard over `CLIPBOARD_MAX_BYTES`,
    /// a cursor whose pixel count contradicts its geometry or exceeds
    /// `MAX_CURSOR_SHAPE_PIXELS`, more than `MAX_MONITORS_PER_HOST` monitors,
    /// a `FileOffer` or `FileTransferStart` over `FILE_OFFER_MAX_BYTES` or
    /// naming a file over `FILE_NAME_MAX_BYTES`.
    #[allow(
        clippy::too_many_lines,
        reason = "a flat dispatcher of one bound per message: its length is the number of messages that carry an untrusted number, and it grows by one arm per protocol minor. Splitting it would hide which messages are checked and which fall through to the `_` arm, which is the one thing a reader has to be able to see here (§9.1)"
    )]
    fn check_limits(&self) -> Result<()> {
        match &self.kind {
            MessageKind::Chat { text } => {
                if text.len() > CHAT_MAX_BYTES {
                    return Err(CoreError::Malformed);
                }
            }
            MessageKind::ClipboardSync { data } => {
                if data.len() > CLIPBOARD_MAX_BYTES {
                    return Err(CoreError::Malformed);
                }
            }
            MessageKind::WakeTargets { targets } => {
                if targets.is_empty()
                    || targets.len() > MAX_WAKE_TARGETS
                    || !targets.iter().all(WakeTarget::is_valid)
                {
                    return Err(CoreError::Malformed);
                }
            }
            // Never read (ADR 0186), and still bounded.
            MessageKind::PeerLicense { proof } => {
                if proof.len() > RETIRED_LICENSE_PROOF_MAX_BYTES {
                    return Err(CoreError::Malformed);
                }
            }
            MessageKind::CursorShape { shape } => {
                let pixels = usize::from(shape.width) * usize::from(shape.height);
                if pixels == 0 || pixels > MAX_CURSOR_SHAPE_PIXELS || shape.rgba.len() != pixels * 4
                {
                    return Err(CoreError::Malformed);
                }
                if usize::from(shape.hotspot_x) >= usize::from(shape.width)
                    || usize::from(shape.hotspot_y) >= usize::from(shape.height)
                {
                    return Err(CoreError::Malformed);
                }
            }
            MessageKind::MonitorsList { monitors } => {
                if monitors.len() > MAX_MONITORS_PER_HOST {
                    return Err(CoreError::Malformed);
                }
                for monitor in monitors {
                    if monitor.width == 0 || monitor.height == 0 {
                        return Err(CoreError::Malformed);
                    }
                }
            }
            MessageKind::FileOffer { name, size, .. }
            | MessageKind::FileTransferStart { name, size, .. } => {
                if *size > FILE_OFFER_MAX_BYTES || name.len() > FILE_NAME_MAX_BYTES {
                    return Err(CoreError::Malformed);
                }
            }
            // A clipboard file list is untrusted input from a peer that has
            // not necessarily proven anything about the files it claims to
            // hold, so it gets the same two bounds `FileOffer` gets, checked
            // before anything downstream allocates per entry (§9.1;
            // docs/bugs/14-clipboard-files.md #2).
            MessageKind::ClipboardFileOffer { files } => {
                if files.len() > CLIPBOARD_FILE_LIST_MAX_ENTRIES {
                    return Err(CoreError::Malformed);
                }
                for entry in files {
                    if entry.size > FILE_OFFER_MAX_BYTES || entry.name.len() > FILE_NAME_MAX_BYTES {
                        return Err(CoreError::Malformed);
                    }
                }
            }
            // Credentials arrive from a peer that has not been admitted yet,
            // which makes this the least trusted payload on the channel: both
            // fields are bounded before anything downstream allocates (§9.1).
            MessageKind::UnattendedAuth { password, code } => {
                if password.len() > UNATTENDED_PASSWORD_MAX_BYTES {
                    return Err(CoreError::Malformed);
                }
                if code
                    .as_ref()
                    .is_some_and(|c| c.len() > UNATTENDED_CODE_MAX_BYTES)
                {
                    return Err(CoreError::Malformed);
                }
            }
            // A guest's manual ceiling is a claim from an untrusted peer
            // (§9.1), and the range is static — unlike `MonitorSelect`,
            // which can only be checked against a host's own runtime monitor
            // count — so it is checked here rather than at the point of use.
            MessageKind::StreamScaleRequest { scale_percent }
                if *scale_percent < ABR_MIN_SCALE_PERCENT
                    || *scale_percent > STREAM_SCALE_MAX_PERCENT =>
            {
                return Err(CoreError::Malformed);
            }
            // Below the ladder's own floor there is no picture to encode, and
            // no build ever asks for it (ADR 0196).
            MessageKind::BitrateCeiling { max_kbps }
                if *max_kbps != 0 && *max_kbps < ABR_MIN_BITRATE_KBPS =>
            {
                return Err(CoreError::Malformed);
            }
            // The host hands these to a display driver (ADR 0197), so both
            // axes are bounded, and so is the product, as for a stream size.
            MessageKind::VirtualDisplayRequest {
                width,
                height,
                scale_percent,
                refresh_hz,
            } if *width < VIRTUAL_DISPLAY_MIN_PX
                || *height < VIRTUAL_DISPLAY_MIN_PX
                || (*width as usize).saturating_mul(*height as usize) > MAX_STREAM_PIXELS
                || !(100..=VIRTUAL_DISPLAY_MAX_SCALE_PERCENT).contains(scale_percent)
                || !(1..=VIRTUAL_DISPLAY_MAX_REFRESH_HZ).contains(refresh_hz) =>
            {
                return Err(CoreError::Malformed);
            }
            MessageKind::VirtualDisplayStatus(VirtualDisplayStatus::Ready {
                width,
                height,
                ..
            }) if *width == 0 || *height == 0 => {
                return Err(CoreError::Malformed);
            }
            // The same untrusted-number rule one message down, on a value the
            // host multiplies out into an allocation per frame. Both axes are
            // floored so an encoder is never handed a degenerate picture, and
            // the *product* is ceilinged rather than each axis on its own:
            // 30000x120 passes any per-axis bound and is still an absurd
            // number of pixels to ask a host to encode.
            MessageKind::StreamSizeRequest { width, height }
                if *width < STREAM_SIZE_MIN_PX
                    || *height < STREAM_SIZE_MIN_PX
                    || (*width as usize).saturating_mul(*height as usize) > MAX_STREAM_PIXELS =>
            {
                return Err(CoreError::Malformed);
            }
            MessageKind::DisplayModesList { modes, reason } => {
                check_display_modes(modes, *reason)?;
            }
            // A path is untrusted input, bounded as a *string* before it is
            // parsed (§9.1; ADR 0075, ADR 0076), so a peer cannot make the
            // host walk four kilobytes of separators to find out the path is
            // bad. A fetch names one file and a listing names one directory;
            // the bound is the same, and a name of no length names neither.
            MessageKind::DirListRequest { path } | MessageKind::FileFetchRequest { path }
                if path.is_empty() || path.len() > DIR_PATH_MAX_BYTES =>
            {
                return Err(CoreError::Malformed);
            }
            MessageKind::DirListResponse {
                entries, refused, ..
            } => check_dir_listing(entries, *refused)?,
            MessageKind::FilePutOffer {
                dir, name, size, ..
            } => check_put_offer(dir, name, *size)?,
            MessageKind::DirOffer { name, dir, entries } => {
                check_manifest(name, dir.as_deref(), entries)?;
            }
            MessageKind::FileOpRequest { op, .. } => check_file_op(op)?,
            MessageKind::DeviceInfo { name, os } => {
                if name.len() > DEVICE_NAME_MAX_BYTES || os.len() > DEVICE_OS_MAX_BYTES {
                    return Err(CoreError::Malformed);
                }
            }
            MessageKind::TunnelOpenRequest { host, port, .. } => {
                check_tunnel_target(host, *port)?;
            }
            MessageKind::TerminalOpenRequest { cols, rows }
            | MessageKind::TerminalResize { cols, rows, .. } => check_terminal_size(*cols, *rows)?,
            // Chosen by a host this guest has not proven anything about yet,
            // and run as an Argon2id on the guest's own CPU and memory, so
            // it is bounded before anything reads it (ADR 0123).
            MessageKind::UnattendedProofChallenge {
                kdf, host_message, ..
            } if !kdf.within_bounds()
                || host_message.is_empty()
                || host_message.len() > UNATTENDED_PROOF_MAX_MESSAGE_BYTES =>
            {
                return Err(CoreError::Malformed);
            }
            // From a peer not admitted yet, like `UnattendedAuth`.
            MessageKind::UnattendedProof {
                guest_message,
                sealed_code,
                ..
            } if guest_message.is_empty()
                || guest_message.len() > UNATTENDED_PROOF_MAX_MESSAGE_BYTES
                || sealed_code
                    .as_ref()
                    .is_some_and(|code| code.len() > UNATTENDED_CODE_MAX_BYTES) =>
            {
                return Err(CoreError::Malformed);
            }
            // An unassigned codec byte is a peer claiming something this
            // build has never heard of, refused here rather than guessed at
            // by whichever encoder or decoder would otherwise have to decide
            // what to do with it (§9.1; ADR 0067).
            MessageKind::MediaCodec { codec } if MediaCodec::try_from(*codec).is_err() => {
                return Err(CoreError::Malformed);
            }
            // A host lists each encoder once at most; a longer list is not
            // one this build could have produced (ADR 0143).
            MessageKind::EncoderOptions { available, .. }
                if available.len() > MAX_ENCODER_CHOICES =>
            {
                return Err(CoreError::Malformed);
            }
            _ => {}
        }
        Ok(())
    }
}

/// Checks that `remote_major` matches [`PROTOCOL_MAJOR`].
///
/// # Errors
/// Returns [`CoreError::IncompatibleVersion`] on mismatch; the caller closes
/// the connection before any consent decision (§9.1, §18).
pub const fn check_version(remote_major: u16) -> Result<()> {
    if remote_major == PROTOCOL_MAJOR {
        Ok(())
    } else {
        Err(CoreError::IncompatibleVersion {
            local: PROTOCOL_MAJOR,
            remote: remote_major,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::constants::{
        AUDIO_CHANNELS, AUDIO_SAMPLE_RATE_HZ, CLIPBOARD_FILE_LIST_MAX_ENTRIES, CLIPBOARD_MAX_BYTES,
        DEVICE_NAME_MAX_BYTES, DEVICE_OS_MAX_BYTES, FILE_NAME_MAX_BYTES, FILE_OFFER_MAX_BYTES,
        MANIFEST_PATH_MAX_BYTES, MAX_DIR_MANIFEST_ENTRIES, MAX_DISPLAY_MODES_PER_HOST,
        MAX_ENCODER_CHOICES, STREAM_SIZE_MIN_PX, TERMINAL_COLS_MAX, TERMINAL_ROWS_MAX,
        TUNNEL_HOST_MAX_BYTES, UNATTENDED_LOCKOUT_DURATION_SECS,
    };

    /// docs/bugs/17-remote-hotkeys.md: Shift selects a character, the other
    /// three command with one, and only the second kind may be pressed by
    /// position on a host whose layout is not the guest's.
    #[test]
    fn shift_is_typing_and_the_other_three_are_commands() {
        assert!(is_chord(MODIFIER_CTRL));
        assert!(is_chord(MODIFIER_ALT));
        assert!(is_chord(MODIFIER_META));
        assert!(is_chord(MODIFIER_CTRL | MODIFIER_SHIFT));
        assert!(!is_chord(MODIFIER_SHIFT));
        assert!(!is_chord(0));
    }

    /// A modifier's press and its release do not report the same modifier
    /// state, so `is_chord` alone would press the right-hand Ctrl by position
    /// and release a generic one — leaving it held for the rest of the
    /// session (docs/bugs/17-remote-hotkeys.md). Naming keys separately from
    /// characters is what keeps the two ends of one keystroke symmetric.
    #[test]
    fn a_named_key_is_a_key_and_a_code_point_is_a_character() {
        // Every entry of the guest's `NAMED_KEYS`, at its edges.
        for named in [
            0, 0x08, 0x09, 0x0d, 0x1b, 0x7f, 0xe000, 0xe011, 0xe019, 0xe118, 0xe1ff,
        ] {
            assert!(names_a_key(named), "{named:#x} is a named key");
        }
        // Characters, including the Cyrillic es a Russian-layout guest
        // reports for the key marked C.
        for character in [
            u32::from(b'a'),
            u32::from(b'C'),
            u32::from(b' '),
            0x0441,
            0x1_f600,
        ] {
            assert!(!names_a_key(character), "{character:#x} is a character");
        }
    }

    fn envelope(kind: MessageKind) -> MessageEnvelope {
        MessageEnvelope {
            session_id: [7u8; 16],
            direction: Direction::GuestToHost,
            seq: 0,
            kind,
            body: Vec::new(),
        }
    }

    /// ADR 0122: the host's decisions travel only towards the guest, the
    /// guest's requests only towards the host, and content either way.
    #[test]
    fn every_decision_and_every_request_has_one_sender() {
        for from_host in [
            MessageKind::ConsentGrant(Role::FullControl),
            MessageKind::ConsentRevoke,
            MessageKind::UnattendedChallenge {
                code_required: false,
            },
            MessageKind::RecordAck(true),
        ] {
            assert_eq!(
                from_host.direction(),
                Some(Direction::HostToGuest),
                "{from_host:?}"
            );
        }
        for from_guest in [
            MessageKind::ConsentRequest,
            MessageKind::SasRequest,
            MessageKind::KeyframeRequest,
            MessageKind::DirListRequest {
                path: "/".to_owned(),
            },
            MessageKind::TerminalOpenRequest { cols: 80, rows: 24 },
            MessageKind::UnattendedAuth {
                password: "x".to_owned(),
                code: None,
            },
        ] {
            assert_eq!(
                from_guest.direction(),
                Some(Direction::GuestToHost),
                "{from_guest:?}"
            );
        }
        for either in [
            MessageKind::Chat {
                text: "hi".to_owned(),
            },
            MessageKind::Ping(1),
            MessageKind::FileAccept(true),
            MessageKind::TerminalClose { session_id: 1 },
            MessageKind::DeviceInfo {
                name: "BETA-PC".to_owned(),
                os: "windows".to_owned(),
            },
            MessageKind::WakeTargets {
                targets: Vec::new(),
            },
        ] {
            assert_eq!(either.direction(), None, "{either:?}");
        }
    }

    /// ADR 0075: the path is bounded as a string before anything parses it,
    /// and the bound is enforced by `decode` rather than trusted from the
    /// sender.
    #[test]
    fn a_dir_list_request_roundtrips_and_is_malformed_outside_its_bound() {
        for path in ["/", "/home/beta", r"C:\Users\beta"] {
            let original = envelope(MessageKind::DirListRequest {
                path: path.to_owned(),
            });
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }

        for path in [String::new(), "a".repeat(DIR_PATH_MAX_BYTES + 1)] {
            let bytes = envelope(MessageKind::DirListRequest { path })
                .encode()
                .unwrap();
            assert!(matches!(
                MessageEnvelope::decode(&bytes),
                Err(CoreError::Malformed)
            ));
        }
    }

    /// ADR 0075: a listing is bounded in entries and in name length, and a
    /// refusal may not arrive alongside the entries it explains the absence
    /// of — the same "these two fields may not disagree" rule
    /// `DisplayModesList` carries.
    #[test]
    fn a_dir_list_response_is_bounded_and_cannot_both_refuse_and_list() {
        let entry = |name: &str| DirEntry {
            name: name.to_owned(),
            size: 12,
            is_dir: false,
            modified_unix: 1_700_000_000,
        };

        let original = envelope(MessageKind::DirListResponse {
            entries: vec![entry("notes.txt"), entry("projects")],
            truncated: false,
            refused: None,
        });
        let bytes = original.encode().unwrap();
        assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);

        // An empty directory and a refused one are both empty lists, and the
        // difference between them travels.
        for refused in [None, Some(DirListRefusal::NotGranted)] {
            let original = envelope(MessageKind::DirListResponse {
                entries: Vec::new(),
                truncated: false,
                refused,
            });
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }

        // Too many entries, an empty name, an overlong name, and a refusal
        // next to a list: all malformed rather than merely unusual.
        let too_many = (0..=MAX_DIR_ENTRIES_PER_RESPONSE)
            .map(|index| entry(&format!("f{index}")))
            .collect();
        for kind in [
            MessageKind::DirListResponse {
                entries: too_many,
                truncated: true,
                refused: None,
            },
            MessageKind::DirListResponse {
                entries: vec![entry("")],
                truncated: false,
                refused: None,
            },
            MessageKind::DirListResponse {
                entries: vec![entry(&"a".repeat(FILE_NAME_MAX_BYTES + 1))],
                truncated: false,
                refused: None,
            },
            MessageKind::DirListResponse {
                entries: vec![entry("notes.txt")],
                truncated: false,
                refused: Some(DirListRefusal::Unreadable),
            },
        ] {
            let bytes = envelope(kind).encode().unwrap();
            assert!(
                matches!(MessageEnvelope::decode(&bytes), Err(CoreError::Malformed)),
                "a malformed listing was accepted"
            );
        }
    }

    /// ADR 0076: a fetch names one file, bounded as a string exactly as a
    /// listing request is, and a refusal for it travels rather than being
    /// mimed as silence.
    #[test]
    fn a_fetch_request_is_bounded_like_a_listing_and_its_refusal_travels() {
        for path in ["/home/beta/notes.txt", r"C:\Users\beta\notes.txt"] {
            let original = envelope(MessageKind::FileFetchRequest {
                path: path.to_owned(),
            });
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }

        for path in [String::new(), "a".repeat(DIR_PATH_MAX_BYTES + 1)] {
            let bytes = envelope(MessageKind::FileFetchRequest { path })
                .encode()
                .unwrap();
            assert!(matches!(
                MessageEnvelope::decode(&bytes),
                Err(CoreError::Malformed)
            ));
        }

        for reason in [
            FileFetchRefusal::NotGranted,
            FileFetchRefusal::BadPath,
            FileFetchRefusal::Unreadable,
            FileFetchRefusal::TooMany,
        ] {
            let original = envelope(MessageKind::FileFetchRefused { reason });
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
    }

    /// ADR 0076: a put is an offer with a destination, so it is bounded on
    /// both — the directory as a path, the name and the size exactly as
    /// `FileOffer` is bounded.
    #[test]
    fn a_put_offer_is_bounded_on_its_directory_and_on_its_file() {
        let put = |dir: &str, name: &str, size: u64| MessageKind::FilePutOffer {
            dir: dir.to_owned(),
            name: name.to_owned(),
            size,
            hash: [3u8; 32],
        };

        let original = envelope(put("/home/beta/inbox", "notes.txt", 4096));
        let bytes = original.encode().unwrap();
        assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);

        for kind in [
            put("", "notes.txt", 1),
            put(&"a".repeat(DIR_PATH_MAX_BYTES + 1), "notes.txt", 1),
            put("/home/beta", "", 1),
            put("/home/beta", &"a".repeat(FILE_NAME_MAX_BYTES + 1), 1),
            put("/home/beta", "notes.txt", FILE_OFFER_MAX_BYTES + 1),
        ] {
            let bytes = envelope(kind).encode().unwrap();
            assert!(
                matches!(MessageEnvelope::decode(&bytes), Err(CoreError::Malformed)),
                "a malformed put offer was accepted"
            );
        }
    }

    /// ADR 0124: every path and name a file operation carries is bounded as a
    /// string before anything parses it, and the answer round-trips with and
    /// without a refusal.
    #[test]
    fn a_file_operation_is_bounded_on_every_string_it_carries() {
        let request = |op: FileOp| MessageKind::FileOpRequest { id: 7, op };
        let long_path = "a".repeat(DIR_PATH_MAX_BYTES + 1);
        let long_name = "a".repeat(FILE_NAME_MAX_BYTES + 1);

        for kind in [
            request(FileOp::MakeDir {
                path: "/home/beta/new".to_owned(),
            }),
            request(FileOp::Rename {
                path: "C:\\Users\\beta\\old.txt".to_owned(),
                name: "new.txt".to_owned(),
            }),
            request(FileOp::Delete {
                path: "/home/beta/old".to_owned(),
            }),
            MessageKind::FileOpResult {
                id: 7,
                refused: None,
            },
            MessageKind::FileOpResult {
                id: 8,
                refused: Some(FileOpRefusal::Exists),
            },
        ] {
            let original = envelope(kind);
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }

        for kind in [
            request(FileOp::MakeDir {
                path: String::new(),
            }),
            request(FileOp::MakeDir {
                path: long_path.clone(),
            }),
            request(FileOp::Delete {
                path: String::new(),
            }),
            request(FileOp::Delete {
                path: long_path.clone(),
            }),
            request(FileOp::Rename {
                path: long_path,
                name: "new.txt".to_owned(),
            }),
            request(FileOp::Rename {
                path: "/home/beta/old.txt".to_owned(),
                name: String::new(),
            }),
            request(FileOp::Rename {
                path: "/home/beta/old.txt".to_owned(),
                name: long_name,
            }),
        ] {
            let bytes = envelope(kind).encode().unwrap();
            assert!(
                matches!(MessageEnvelope::decode(&bytes), Err(CoreError::Malformed)),
                "a malformed file operation was accepted"
            );
        }
    }

    /// ADR 0122 and ADR 0124: the request only ever travels from the guest,
    /// the answer only ever from the host.
    #[test]
    fn a_file_operation_travels_guest_to_host_and_its_answer_back() {
        let request = MessageKind::FileOpRequest {
            id: 1,
            op: FileOp::Delete {
                path: "/tmp/x".to_owned(),
            },
        };
        let result = MessageKind::FileOpResult {
            id: 1,
            refused: None,
        };
        assert_eq!(request.direction(), Some(Direction::GuestToHost));
        assert_eq!(result.direction(), Some(Direction::HostToGuest));
    }

    /// ADR 0077: a manifest is bounded on its count, its name, its
    /// destination and every entry — all before anything walks it, and all
    /// on the untrusted-input rule of §9.1.
    #[test]
    fn a_directory_manifest_is_bounded_on_every_field_it_carries() {
        let entry = |path: &str, size: u64, is_dir: bool| ManifestEntry {
            path: path.to_owned(),
            size,
            is_dir,
        };
        let offer =
            |name: &str, dir: Option<&str>, entries: Vec<ManifestEntry>| MessageKind::DirOffer {
                name: name.to_owned(),
                dir: dir.map(str::to_owned),
                entries,
            };

        for kind in [
            offer(
                "project",
                None,
                vec![entry("notes.txt", 12, false), entry("empty", 0, true)],
            ),
            offer(
                "project",
                Some("/home/beta"),
                vec![entry("a/b.bin", 4096, false)],
            ),
        ] {
            let original = envelope(kind);
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }

        let too_many = (0..=MAX_DIR_MANIFEST_ENTRIES)
            .map(|index| entry(&format!("f{index}"), 1, false))
            .collect();
        for kind in [
            offer("project", None, too_many),
            offer("", None, vec![entry("a", 1, false)]),
            offer(&"n".repeat(FILE_NAME_MAX_BYTES + 1), None, vec![]),
            offer("project", Some(""), vec![]),
            offer("project", None, vec![entry("", 1, false)]),
            offer(
                "project",
                None,
                vec![entry(&"a".repeat(MANIFEST_PATH_MAX_BYTES + 1), 1, false)],
            ),
            // A directory that claims a size is two facts that disagree.
            offer("project", None, vec![entry("empty", 1, true)]),
        ] {
            let bytes = envelope(kind).encode().unwrap();
            assert!(
                matches!(MessageEnvelope::decode(&bytes), Err(CoreError::Malformed)),
                "a malformed manifest was accepted"
            );
        }
    }

    /// ADR 0077: the ceiling moved, and the check still exists — an offer at
    /// the new bound is ordinary and one byte past it is malformed.
    #[test]
    fn the_offer_ceiling_is_sixty_four_gibibytes_and_still_checked() {
        let offer = |size| MessageKind::FileOffer {
            name: "disk.img".to_owned(),
            size,
            hash: [1u8; 32],
        };
        let bytes = envelope(offer(FILE_OFFER_MAX_BYTES)).encode().unwrap();
        assert!(MessageEnvelope::decode(&bytes).is_ok());
        let bytes = envelope(offer(FILE_OFFER_MAX_BYTES + 1)).encode().unwrap();
        assert!(matches!(
            MessageEnvelope::decode(&bytes),
            Err(CoreError::Malformed)
        ));
        // What a peer below minor 14 would have refused, and this one does
        // not: the one relaxation of ADR 0077 that is visible on the wire.
        let bytes = envelope(offer(crate::constants::FILE_OFFER_LEGACY_MAX_BYTES + 1))
            .encode()
            .unwrap();
        assert!(MessageEnvelope::decode(&bytes).is_ok());
    }

    /// ADR 0078: the address is bounded as a string before anything resolves
    /// it, and every refusal travels rather than being mimed as silence.
    #[test]
    fn a_tunnel_request_is_bounded_and_every_refusal_travels() {
        for (host, port) in [("127.0.0.1", 8080u16), ("::1", 443), ("localhost", 1)] {
            let original = envelope(MessageKind::TunnelOpenRequest {
                host: host.to_owned(),
                port,
                stream_id: 7,
            });
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }

        for (host, port) in [
            (String::new(), 80u16),
            ("a".repeat(TUNNEL_HOST_MAX_BYTES + 1), 80),
            ("127.0.0.1".to_owned(), 0),
        ] {
            let bytes = envelope(MessageKind::TunnelOpenRequest {
                host,
                port,
                stream_id: 1,
            })
            .encode()
            .unwrap();
            assert!(matches!(
                MessageEnvelope::decode(&bytes),
                Err(CoreError::Malformed)
            ));
        }

        for refused in [
            None,
            Some(TunnelRefusal::NotGranted),
            Some(TunnelRefusal::BadTarget),
            Some(TunnelRefusal::Unreachable),
            Some(TunnelRefusal::TooMany),
        ] {
            let original = envelope(MessageKind::TunnelOpenResponse {
                stream_id: 3,
                refused,
            });
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }

        let original = envelope(MessageKind::TunnelClose { stream_id: 3 });
        let bytes = original.encode().unwrap();
        assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
    }

    /// ADR 0079: the geometry is bounded at the parse boundary because it
    /// becomes a PTY allocation, and every refusal travels rather than being
    /// mimed as a shell that never answers.
    #[test]
    fn a_terminal_request_is_bounded_on_its_geometry_and_every_refusal_travels() {
        for (cols, rows) in [
            (80u16, 24u16),
            (1, 1),
            (TERMINAL_COLS_MAX, TERMINAL_ROWS_MAX),
        ] {
            for kind in [
                MessageKind::TerminalOpenRequest { cols, rows },
                MessageKind::TerminalResize {
                    session_id: 9,
                    cols,
                    rows,
                },
            ] {
                let original = envelope(kind);
                let bytes = original.encode().unwrap();
                assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
            }
        }

        // A terminal of no width is not a terminal, and one past the bound is
        // a peer's number rather than a window. A resize is checked exactly
        // as an open is: it reaches the same allocation.
        for (cols, rows) in [
            (0u16, 24u16),
            (80, 0),
            (TERMINAL_COLS_MAX + 1, 24),
            (80, TERMINAL_ROWS_MAX + 1),
        ] {
            for kind in [
                MessageKind::TerminalOpenRequest { cols, rows },
                MessageKind::TerminalResize {
                    session_id: 1,
                    cols,
                    rows,
                },
            ] {
                let bytes = envelope(kind).encode().unwrap();
                assert!(
                    matches!(MessageEnvelope::decode(&bytes), Err(CoreError::Malformed)),
                    "a terminal of {cols}x{rows} was accepted"
                );
            }
        }

        for refused in [
            None,
            Some(TerminalRefusal::NotGranted),
            Some(TerminalRefusal::TooMany),
            Some(TerminalRefusal::CannotDropPrivileges),
            Some(TerminalRefusal::Unavailable),
        ] {
            let original = envelope(MessageKind::TerminalOpenResponse {
                session_id: 2,
                refused,
            });
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }

        let original = envelope(MessageKind::TerminalClose { session_id: 2 });
        let bytes = original.encode().unwrap();
        assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
    }

    #[test]
    fn roundtrip_preserves_envelope() {
        let original = envelope(MessageKind::ConsentGrant(Role::ViewOnly));
        let bytes = original.encode().unwrap();
        assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
    }

    /// ADR 0143: the options travel host to guest and the choice guest to
    /// host, both round-trip, and a list longer than there are encoders is
    /// refused.
    #[test]
    fn encoder_options_and_select_roundtrip_one_way_each() {
        let every = vec![
            EncoderChoice::Auto,
            EncoderChoice::H264Hardware,
            EncoderChoice::H264Software,
            EncoderChoice::Av1Hardware,
            EncoderChoice::Av1Software,
        ];
        assert_eq!(every.len(), MAX_ENCODER_CHOICES);
        let options = MessageKind::EncoderOptions {
            available: every.clone(),
            chosen: EncoderChoice::Av1Software,
        };
        assert_eq!(options.direction(), Some(Direction::HostToGuest));
        let select = MessageKind::EncoderSelect {
            choice: EncoderChoice::H264Software,
        };
        assert_eq!(select.direction(), Some(Direction::GuestToHost));
        for kind in [options, select] {
            let original = envelope(kind);
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
        let mut too_many = every;
        too_many.push(EncoderChoice::Auto);
        let bytes = envelope(MessageKind::EncoderOptions {
            available: too_many,
            chosen: EncoderChoice::Auto,
        })
        .encode()
        .unwrap();
        assert!(matches!(
            MessageEnvelope::decode(&bytes),
            Err(CoreError::Malformed)
        ));
    }

    /// ADR 0121: the name and the tag cross as they are, up to their bounds,
    /// and a peer past either bound is refused before anything is shown.
    #[test]
    fn device_info_roundtrips_within_its_bounds_and_not_past_them() {
        for (name, os) in [
            ("BETA-PC", "windows"),
            ("", ""),
            (
                &*"я".repeat(DEVICE_NAME_MAX_BYTES / 2),
                &*"x".repeat(DEVICE_OS_MAX_BYTES),
            ),
        ] {
            let original = envelope(MessageKind::DeviceInfo {
                name: name.to_owned(),
                os: os.to_owned(),
            });
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
        for (name, os) in [
            ("n".repeat(DEVICE_NAME_MAX_BYTES + 1), "linux".to_owned()),
            ("n".to_owned(), "o".repeat(DEVICE_OS_MAX_BYTES + 1)),
        ] {
            let bytes = envelope(MessageKind::DeviceInfo { name, os })
                .encode()
                .unwrap();
            assert!(matches!(
                MessageEnvelope::decode(&bytes),
                Err(CoreError::Malformed)
            ));
        }
    }

    #[test]
    fn empty_frame_is_rejected() {
        assert!(matches!(
            MessageEnvelope::decode(&[]),
            Err(CoreError::FrameSize { size: 0 })
        ));
    }

    #[test]
    fn trailing_bytes_make_a_frame_malformed() {
        let envelope = MessageEnvelope {
            session_id: [1u8; 16],
            direction: Direction::HostToGuest,
            seq: 0,
            kind: MessageKind::ConsentRevoke,
            body: Vec::new(),
        };
        let mut bytes = envelope.encode().unwrap();
        assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), envelope);
        bytes.push(0xff);
        assert!(matches!(
            MessageEnvelope::decode(&bytes),
            Err(CoreError::Malformed)
        ));
    }

    #[test]
    fn oversized_frame_is_rejected_before_decoding() {
        let oversized = vec![0u8; MAX_CONTROL_FRAME_BYTES + 1];
        assert!(matches!(
            MessageEnvelope::decode(&oversized),
            Err(CoreError::FrameSize { .. })
        ));
    }

    #[test]
    fn media_unavailable_survives_a_roundtrip() {
        for reason in [
            MediaUnavailableReason::NoCaptureBackend,
            MediaUnavailableReason::NoEncoder,
            MediaUnavailableReason::SecureDesktopActive,
            MediaUnavailableReason::CaptureDenied,
            MediaUnavailableReason::EncoderFailed,
        ] {
            let original = envelope(MessageKind::MediaUnavailable(reason));
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
    }

    /// The new kind of minor 2 must sit *after* every kind an earlier minor
    /// froze: the golden vectors of §17.2 encode those discriminants
    /// literally.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one assertion per minor bump so far, each depending on \
                  every earlier one staying exactly as frozen; splitting it \
                  would only hide that they are one invariant"
    )]
    fn the_new_kind_did_not_move_an_older_discriminant() {
        // Byte 18 is the kind discriminant: 16 session id bytes, direction,
        // then a single-byte `seq` of 0.
        let kind_byte = |kind| envelope(kind).encode().unwrap()[18];

        assert_eq!(
            kind_byte(MessageKind::ResumeHello {
                session_id: [0u8; 16],
                last_received_seq: 0,
            }),
            18,
            "the last minor-0 kind moved"
        );
        assert_eq!(
            kind_byte(MessageKind::FileChunkAck {
                transfer_id: 0,
                offset: 0,
            }),
            29,
            "the last minor-1 kind moved"
        );
        assert_eq!(
            kind_byte(MessageKind::MediaUnavailable(
                MediaUnavailableReason::NoEncoder
            )),
            30,
        );
        assert_eq!(
            kind_byte(MessageKind::SasRequest),
            31,
            "the minor-3 kind must be appended after MediaUnavailable"
        );
        assert_eq!(
            kind_byte(MessageKind::SasAck { delivered: false }),
            32,
            "the last minor-3 kind moved"
        );
        assert_eq!(
            kind_byte(MessageKind::UnattendedChallenge {
                code_required: false
            }),
            33,
            "the minor-4 kinds must be appended after SasAck"
        );
        assert_eq!(
            kind_byte(MessageKind::FileTransferStart {
                transfer_id: 0,
                name: String::new(),
                size: 0,
                hash: [0u8; 32],
            }),
            36,
            "the minor-5 kind must be appended after UnattendedReject"
        );
        assert_eq!(
            kind_byte(MessageKind::UnattendedAuth {
                password: String::new(),
                code: None,
            }),
            34,
        );
        assert_eq!(
            kind_byte(MessageKind::UnattendedReject(
                UnattendedRejection::BadPassword
            )),
            35,
        );
        assert_eq!(
            kind_byte(MessageKind::ReceiverReport {
                loss_permille: 0,
                rtt_ms: 0,
                goodput_kbps: 0,
            }),
            37,
            "the minor-6 kind must be appended after FileTransferStart"
        );
        assert_eq!(
            kind_byte(MessageKind::StreamScaleRequest { scale_percent: 100 }),
            38,
            "the minor-7 kind must be appended after ReceiverReport"
        );
        assert_eq!(
            kind_byte(MessageKind::ClipboardFileOffer { files: Vec::new() }),
            39,
            "the minor-8 kinds must be appended after StreamScaleRequest"
        );
        assert_eq!(kind_byte(MessageKind::ClipboardFileAccept(false)), 40,);
        assert_eq!(
            kind_byte(MessageKind::DisplayModesList {
                modes: Vec::new(),
                reason: Some(DisplayModeUnavailableReason::NotGranted),
            }),
            41,
            "the minor-9 kinds must be appended after ClipboardFileAccept"
        );
        assert_eq!(kind_byte(MessageKind::DisplaySetMode { mode_id: 0 }), 42,);
        assert_eq!(
            kind_byte(MessageKind::StreamSizeRequest {
                width: 1_920,
                height: 1_080,
            }),
            43,
            "the minor-10 kind must be appended after DisplaySetMode"
        );
        assert_eq!(
            kind_byte(MessageKind::MediaCodec { codec: 0 }),
            44,
            "the minor-11 kind must be appended after StreamSizeRequest"
        );
    }

    /// ADR 0067: every assigned byte round-trips as itself, and the intent of
    /// [`MediaCodec::try_from`] is that nothing outside the assigned set ever
    /// reaches a caller as a codec to act on.
    #[test]
    fn media_codec_wire_bytes_roundtrip_through_the_enum() {
        for (codec, byte) in [
            (MediaCodec::H264, 0u8),
            (MediaCodec::Av1, 1),
            (MediaCodec::H265, 2),
            (MediaCodec::Vp9, 3),
        ] {
            assert_eq!(codec.to_wire(), byte);
            assert_eq!(MediaCodec::try_from(byte).unwrap(), codec);
        }
    }

    /// §9.1: a codec byte this build has never assigned is a malformed frame,
    /// never a value some downstream `match` has to guess about or panic on.
    #[test]
    fn an_unrecognized_codec_byte_is_malformed_not_a_panic() {
        for codec in [4u8, 5, 200, u8::MAX] {
            assert!(matches!(
                MediaCodec::try_from(codec),
                Err(CoreError::Malformed)
            ));
            let bytes = envelope(MessageKind::MediaCodec { codec })
                .encode()
                .unwrap();
            assert!(matches!(
                MessageEnvelope::decode(&bytes),
                Err(CoreError::Malformed)
            ));
        }
    }

    /// A `MediaCodec` naming an assigned byte round-trips like any other
    /// message.
    #[test]
    fn media_codec_message_roundtrips() {
        for codec in [0u8, 1, 2, 3] {
            let original = envelope(MessageKind::MediaCodec { codec });
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
    }

    /// A receiver report is a claim, not a fact, so decoding never judges it:
    /// even a nonsense one round-trips, and dropping it is the reader's job
    /// (ADR 0037).
    #[test]
    fn a_receiver_report_roundtrips_including_the_nonsense_ones() {
        let cases = [
            MessageKind::ReceiverReport {
                loss_permille: 0,
                rtt_ms: 42,
                goodput_kbps: 3_000,
            },
            MessageKind::ReceiverReport {
                loss_permille: 1_000,
                rtt_ms: 0,
                goodput_kbps: 0,
            },
            MessageKind::ReceiverReport {
                loss_permille: u16::MAX,
                rtt_ms: u32::MAX,
                goodput_kbps: u32::MAX,
            },
        ];
        for kind in cases {
            let original = envelope(kind);
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
    }

    #[test]
    fn the_unattended_exchange_roundtrips() {
        let cases = [
            MessageKind::UnattendedChallenge {
                code_required: true,
            },
            MessageKind::UnattendedChallenge {
                code_required: false,
            },
            MessageKind::UnattendedAuth {
                password: "correct horse battery staple".to_owned(),
                code: Some("123456".to_owned()),
            },
            MessageKind::UnattendedAuth {
                password: "no second factor here".to_owned(),
                code: None,
            },
            MessageKind::UnattendedReject(UnattendedRejection::BadPassword),
            MessageKind::UnattendedReject(UnattendedRejection::BadCode),
            MessageKind::UnattendedReject(UnattendedRejection::LockedOut {
                remaining_secs: UNATTENDED_LOCKOUT_DURATION_SECS,
            }),
            MessageKind::UnattendedReject(UnattendedRejection::Unavailable),
        ];
        for kind in cases {
            let original = envelope(kind);
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
    }

    /// Credentials arrive from a peer that has not been admitted yet, so both
    /// fields are bounded at the parse boundary rather than downstream (§9.1).
    #[test]
    fn oversized_credentials_are_malformed_not_a_big_allocation() {
        let long_password = envelope(MessageKind::UnattendedAuth {
            password: "p".repeat(UNATTENDED_PASSWORD_MAX_BYTES + 1),
            code: None,
        });
        assert!(matches!(
            MessageEnvelope::decode(&long_password.encode().unwrap()),
            Err(CoreError::Malformed)
        ));

        let long_code = envelope(MessageKind::UnattendedAuth {
            password: "fine".to_owned(),
            code: Some("1".repeat(UNATTENDED_CODE_MAX_BYTES + 1)),
        });
        assert!(matches!(
            MessageEnvelope::decode(&long_code.encode().unwrap()),
            Err(CoreError::Malformed)
        ));

        // Exactly at the limit is still a valid frame: the bound is inclusive.
        let at_limit = envelope(MessageKind::UnattendedAuth {
            password: "p".repeat(UNATTENDED_PASSWORD_MAX_BYTES),
            code: Some("1".repeat(UNATTENDED_CODE_MAX_BYTES)),
        });
        assert_eq!(
            MessageEnvelope::decode(&at_limit.encode().unwrap()).unwrap(),
            at_limit
        );
    }

    /// §9.2: the start message carries the offer back so the receiver can
    /// check it, and both of the bounds it repeats are enforced on decode.
    #[test]
    fn a_transfer_start_roundtrips_and_is_bounded_like_the_offer_it_repeats() {
        let original = envelope(MessageKind::FileTransferStart {
            transfer_id: u64::MAX,
            name: "report.pdf".to_owned(),
            size: FILE_OFFER_MAX_BYTES,
            hash: [9u8; 32],
        });
        let bytes = original.encode().unwrap();
        assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);

        // A start claiming more than any offer could have carried is
        // malformed, exactly as the offer itself would be.
        let oversized = envelope(MessageKind::FileTransferStart {
            transfer_id: 1,
            name: "big".to_owned(),
            size: FILE_OFFER_MAX_BYTES + 1,
            hash: [0u8; 32],
        })
        .encode()
        .unwrap();
        assert!(matches!(
            MessageEnvelope::decode(&oversized),
            Err(CoreError::Malformed)
        ));

        // A name no filesystem could write is refused before anyone tries.
        let long_name = envelope(MessageKind::FileTransferStart {
            transfer_id: 1,
            name: "n".repeat(FILE_NAME_MAX_BYTES + 1),
            size: 1,
            hash: [0u8; 32],
        })
        .encode()
        .unwrap();
        assert!(matches!(
            MessageEnvelope::decode(&long_name),
            Err(CoreError::Malformed)
        ));
        // Exactly at the bound still passes.
        let at_bound = envelope(MessageKind::FileTransferStart {
            transfer_id: 1,
            name: "n".repeat(FILE_NAME_MAX_BYTES),
            size: 1,
            hash: [0u8; 32],
        })
        .encode()
        .unwrap();
        assert!(MessageEnvelope::decode(&at_bound).is_ok());
    }

    /// The same name bound now covers the offer, which had only ever been
    /// bounded on its size.
    #[test]
    fn an_offer_with_an_unwritable_name_is_malformed() {
        let bytes = envelope(MessageKind::FileOffer {
            name: "n".repeat(FILE_NAME_MAX_BYTES + 1),
            size: 1,
            hash: [0u8; 32],
        })
        .encode()
        .unwrap();
        assert!(matches!(
            MessageEnvelope::decode(&bytes),
            Err(CoreError::Malformed)
        ));
    }

    #[test]
    fn major_mismatch_is_incompatible() {
        assert!(check_version(PROTOCOL_MAJOR).is_ok());
        assert!(matches!(
            check_version(PROTOCOL_MAJOR + 1),
            Err(CoreError::IncompatibleVersion { .. })
        ));
    }

    #[test]
    fn chat_roundtrips_and_oversize_is_rejected() {
        let long = "x".repeat(CHAT_MAX_BYTES);
        let original = envelope(MessageKind::Chat { text: long });
        let bytes = original.encode().unwrap();
        assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);

        // One byte over the chat limit is a limit violation, not a crash.
        let mut oversized_text = String::with_capacity(CHAT_MAX_BYTES + 1);
        for _ in 0..=(CHAT_MAX_BYTES) {
            oversized_text.push('y');
        }
        let oversized = envelope(MessageKind::Chat {
            text: oversized_text,
        });
        assert!(matches!(
            MessageEnvelope::decode(&oversized.encode().unwrap()),
            Err(CoreError::Malformed)
        ));
    }

    #[test]
    fn keyframe_request_roundtrips() {
        let original = envelope(MessageKind::KeyframeRequest);
        let bytes = original.encode().unwrap();
        assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
    }

    #[test]
    fn cursor_shape_roundtrips_and_bad_geometry_is_rejected() {
        let shape = CursorShapeData {
            width: 2,
            height: 2,
            hotspot_x: 1,
            hotspot_y: 1,
            rgba: vec![0xAA; 2 * 2 * 4],
        };
        let original = envelope(MessageKind::CursorShape {
            shape: shape.clone(),
        });
        let bytes = original.encode().unwrap();
        assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);

        // Pixel count disagreeing with the geometry is malformed, never a
        // short read further down the pipeline.
        let mut lying = shape;
        lying.rgba.pop();
        let bad = envelope(MessageKind::CursorShape { shape: lying });
        assert!(matches!(
            MessageEnvelope::decode(&bad.encode().unwrap()),
            Err(CoreError::Malformed)
        ));
    }

    /// A cursor is a bitmap from an untrusted peer, and the three ways its
    /// geometry can lie all have to end in `Malformed` rather than in an
    /// allocation, an index past the end, or a divide by zero.
    #[test]
    fn every_impossible_cursor_geometry_is_refused() {
        let shape = |width: u16, height: u16, hotspot_x: u16, hotspot_y: u16, pixels: usize| {
            envelope(MessageKind::CursorShape {
                shape: CursorShapeData {
                    width,
                    height,
                    hotspot_x,
                    hotspot_y,
                    rgba: vec![0x11; pixels],
                },
            })
        };
        let refused = |kind: MessageEnvelope| {
            matches!(
                MessageEnvelope::decode(&kind.encode().unwrap()),
                Err(CoreError::Malformed)
            )
        };

        // A zero axis: `width * height` is 0, and a "shape" of no pixels is
        // not a shape.
        assert!(refused(shape(0, 4, 0, 0, 0)));
        assert!(refused(shape(4, 0, 0, 0, 0)));
        // A hotspot outside its own shape: there is no pixel to put under the
        // pointer.
        assert!(refused(shape(2, 2, 2, 0, 2 * 2 * 4)));
        assert!(refused(shape(2, 2, 0, 2, 2 * 2 * 4)));
        // More pixels than the geometry accounts for, as well as fewer.
        assert!(refused(shape(2, 2, 0, 0, 2 * 2 * 4 + 1)));
        assert!(refused(shape(2, 2, 0, 0, 2 * 2 * 4 - 1)));
        // An ordinary cursor — the 32x32 and 64x64 every desktop actually
        // uses — is untouched by any of this.
        for side in [32u16, 64] {
            let ok = shape(side, side, 0, 0, usize::from(side) * usize::from(side) * 4);
            assert_eq!(MessageEnvelope::decode(&ok.encode().unwrap()).unwrap(), ok);
        }

        // An area past the bound of §14 never reaches a decoder at all: at
        // four bytes a pixel, `MAX_CURSOR_SHAPE_PIXELS` is already the whole
        // of `MAX_CONTROL_FRAME_BYTES`, so the frame bound of §9.1 is the
        // stricter of the two in practice and refuses it while encoding.
        // Both refusals are the same outcome — nothing that size is sent, and
        // nothing that size is believed — and the test asserts the outcome
        // rather than which check happened to get there first.
        let side = 256u16; // 65536 pixels, four times MAX_CURSOR_SHAPE_PIXELS.
        let oversized = shape(side, side, 0, 0, usize::from(side) * usize::from(side) * 4);
        match oversized.encode() {
            Err(CoreError::FrameSize { .. }) => {}
            Err(other) => panic!("unexpected refusal while encoding: {other}"),
            Ok(bytes) => assert!(matches!(
                MessageEnvelope::decode(&bytes),
                Err(CoreError::Malformed)
            )),
        }
    }

    #[test]
    fn monitors_list_roundtrips_and_overflow_is_rejected() {
        let monitors = vec![MonitorInfo {
            id: 0,
            width: 1920,
            height: 1080,
            primary: true,
        }];
        let original = envelope(MessageKind::MonitorsList {
            monitors: monitors.clone(),
        });
        let bytes = original.encode().unwrap();
        assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);

        let flood = vec![
            MonitorInfo {
                id: 0,
                width: 1,
                height: 1,
                primary: false,
            };
            MAX_MONITORS_PER_HOST + 1
        ];
        let overflow = envelope(MessageKind::MonitorsList { monitors: flood });
        assert!(matches!(
            MessageEnvelope::decode(&overflow.encode().unwrap()),
            Err(CoreError::Malformed)
        ));
    }

    #[test]
    fn privacy_audio_and_file_abort_roundtrip() {
        let cases = [
            MessageKind::PrivacyMode { enabled: true },
            MessageKind::PrivacyModeAck { active: false },
            MessageKind::AudioStart {
                sample_rate_hz: AUDIO_SAMPLE_RATE_HZ,
                channels: AUDIO_CHANNELS,
            },
            MessageKind::AudioStop,
            MessageKind::FileAbort { transfer_id: 7 },
            MessageKind::FileChunkAck {
                transfer_id: 7,
                offset: 4096,
            },
        ];
        for kind in cases {
            let original = envelope(kind);
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
    }

    #[test]
    fn legacy_clipboard_limit_is_enforced_on_decode() {
        // The frame bound of §9.1 already keeps a >64 KiB clipboard off the
        // wire entirely: `encode` refuses before anything is sent.
        let oversized = envelope(MessageKind::ClipboardSync {
            data: vec![0; CLIPBOARD_MAX_BYTES + 1],
        });
        assert!(matches!(
            oversized.encode(),
            Err(CoreError::FrameSize { .. })
        ));
    }

    #[test]
    fn legacy_file_offer_size_limit_is_enforced_on_decode() {
        let oversized = envelope(MessageKind::FileOffer {
            name: "big.bin".to_owned(),
            size: FILE_OFFER_MAX_BYTES + 1,
            hash: [0; 32],
        });
        assert!(matches!(
            MessageEnvelope::decode(&oversized.encode().unwrap()),
            Err(CoreError::Malformed)
        ));
    }

    /// D7, docs/bugs/13-stream-resolution.md task 1: the range is
    /// `ABR_MIN_SCALE_PERCENT..=STREAM_SCALE_MAX_PERCENT`, inclusive on both
    /// ends, and a guest's claim outside it is malformed rather than an index
    /// or an allocation trusted from an unauthenticated field.
    #[test]
    fn a_stream_scale_request_roundtrips_within_its_range_and_is_malformed_outside_it() {
        for scale_percent in [ABR_MIN_SCALE_PERCENT, 75, STREAM_SCALE_MAX_PERCENT] {
            let original = envelope(MessageKind::StreamScaleRequest { scale_percent });
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }

        for scale_percent in [
            0,
            ABR_MIN_SCALE_PERCENT - 1,
            STREAM_SCALE_MAX_PERCENT + 1,
            u32::MAX,
        ] {
            let bytes = envelope(MessageKind::StreamScaleRequest { scale_percent })
                .encode()
                .unwrap();
            assert!(
                matches!(MessageEnvelope::decode(&bytes), Err(CoreError::Malformed)),
                "scale_percent {scale_percent} outside the range was accepted"
            );
        }
    }

    /// ADR 0196: 0 lifts the ceiling, anything from the ladder's floor up is
    /// one, and what lies between is malformed. Appended last, guest to host.
    #[test]
    fn a_bitrate_ceiling_roundtrips_and_is_malformed_below_the_floor() {
        for max_kbps in [0, ABR_MIN_BITRATE_KBPS, 1_500, u32::MAX] {
            let kind = MessageKind::BitrateCeiling { max_kbps };
            assert_eq!(kind.direction(), Some(Direction::GuestToHost));
            let original = envelope(kind);
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
        for max_kbps in [1, ABR_MIN_BITRATE_KBPS - 1] {
            let bytes = envelope(MessageKind::BitrateCeiling { max_kbps })
                .encode()
                .unwrap();
            assert!(
                matches!(MessageEnvelope::decode(&bytes), Err(CoreError::Malformed)),
                "a ceiling of {max_kbps} kbit/s was accepted"
            );
        }
    }

    /// ADR 0211: only a host knows what has the focus on it.
    #[test]
    fn a_text_field_is_announced_by_the_host_alone() {
        for focused in [true, false] {
            let kind = MessageKind::TextField { focused };
            assert_eq!(kind.direction(), Some(Direction::HostToGuest));
            let original = envelope(kind);
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
    }

    /// ADR 0197: every number of the request is bounded before a display
    /// driver sees it, and each message runs one way only.
    #[test]
    fn a_virtual_display_request_is_malformed_outside_its_range() {
        let request =
            |width, height, scale_percent, refresh_hz| MessageKind::VirtualDisplayRequest {
                width,
                height,
                scale_percent,
                refresh_hz,
            };
        let ready = |width| {
            MessageKind::VirtualDisplayStatus(VirtualDisplayStatus::Ready {
                monitor_id: 1,
                width,
                height: 1_080,
            })
        };
        for (kind, direction) in [
            (
                request(VIRTUAL_DISPLAY_MIN_PX, VIRTUAL_DISPLAY_MIN_PX, 100, 1),
                Direction::GuestToHost,
            ),
            (
                request(5_120, 2_880, 400, VIRTUAL_DISPLAY_MAX_REFRESH_HZ),
                Direction::GuestToHost,
            ),
            (MessageKind::VirtualDisplayRemove, Direction::GuestToHost),
            (ready(1_920), Direction::HostToGuest),
            (
                MessageKind::VirtualDisplayStatus(VirtualDisplayStatus::Unavailable(
                    VirtualDisplayUnavailableReason::InUse,
                )),
                Direction::HostToGuest,
            ),
        ] {
            assert_eq!(kind.direction(), Some(direction), "{kind:?}");
            let original = envelope(kind);
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
        for kind in [
            request(VIRTUAL_DISPLAY_MIN_PX - 1, 1_080, 100, 60),
            request(1_920, 0, 100, 60),
            request(40_000, 480, 100, 60),
            request(u32::MAX, u32::MAX, 100, 60),
            request(1_920, 1_080, 99, 60),
            request(1_920, 1_080, 401, 60),
            request(1_920, 1_080, 100, 0),
            request(1_920, 1_080, 100, VIRTUAL_DISPLAY_MAX_REFRESH_HZ + 1),
            ready(0),
        ] {
            let bytes = envelope(kind.clone()).encode().unwrap();
            assert!(
                matches!(MessageEnvelope::decode(&bytes), Err(CoreError::Malformed)),
                "{kind:?} was accepted"
            );
        }
    }

    /// ADR 0060: both axes have a floor so no encoder is handed a degenerate
    /// picture, and the *product* has the ceiling, so a shape that passes any
    /// per-axis bound and is still absurd (30000x120) does not.
    #[test]
    fn a_stream_size_request_roundtrips_within_its_range_and_is_malformed_outside_it() {
        for (width, height) in [
            (STREAM_SIZE_MIN_PX, STREAM_SIZE_MIN_PX),
            (1_280, 720),
            (2_560, 1_440),
            (3_840, 2_160),
            // The ceiling itself, raised to 5K by ADR 0074.
            (5_120, 2_880),
        ] {
            let original = envelope(MessageKind::StreamSizeRequest { width, height });
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }

        for (width, height) in [
            (0, 0),
            (STREAM_SIZE_MIN_PX - 1, 1_080),
            (1_920, STREAM_SIZE_MIN_PX - 1),
            (5_120, 2_882),
            (30_000, 120),
            (u32::MAX, u32::MAX),
        ] {
            let bytes = envelope(MessageKind::StreamSizeRequest { width, height })
                .encode()
                .unwrap();
            assert!(
                matches!(MessageEnvelope::decode(&bytes), Err(CoreError::Malformed)),
                "{width}x{height} outside the range was accepted"
            );
        }
    }

    /// docs/bugs/14-clipboard-files.md #2: names and sizes travel, an empty
    /// list is ordinary (declining a whole clipboard is still a valid state
    /// to be in), and the accept is a bare bool like `FileAccept`.
    #[test]
    fn a_clipboard_file_offer_roundtrips_including_the_accept() {
        let cases = [
            MessageKind::ClipboardFileOffer { files: Vec::new() },
            MessageKind::ClipboardFileOffer {
                files: vec![
                    ClipboardFileEntry {
                        name: "report.pdf".to_owned(),
                        size: 4096,
                    },
                    ClipboardFileEntry {
                        name: "photo.png".to_owned(),
                        size: 1_048_576,
                    },
                ],
            },
            MessageKind::ClipboardFileAccept(true),
            MessageKind::ClipboardFileAccept(false),
        ];
        for kind in cases {
            let original = envelope(kind);
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
    }

    /// §9.1: the same two bounds `FileOffer` enforces apply per entry, and to
    /// the whole list's length, before anything downstream believes an
    /// untrusted peer's clipboard announcement (docs/bugs/
    /// 14-clipboard-files.md #2).
    #[test]
    fn a_clipboard_file_offer_past_its_bounds_is_malformed() {
        let too_many = envelope(MessageKind::ClipboardFileOffer {
            files: (0..=CLIPBOARD_FILE_LIST_MAX_ENTRIES)
                .map(|i| ClipboardFileEntry {
                    name: format!("file-{i}.bin"),
                    size: 1,
                })
                .collect(),
        });
        assert!(matches!(
            MessageEnvelope::decode(&too_many.encode().unwrap()),
            Err(CoreError::Malformed)
        ));

        let name_too_long = envelope(MessageKind::ClipboardFileOffer {
            files: vec![ClipboardFileEntry {
                name: "n".repeat(FILE_NAME_MAX_BYTES + 1),
                size: 1,
            }],
        });
        assert!(matches!(
            MessageEnvelope::decode(&name_too_long.encode().unwrap()),
            Err(CoreError::Malformed)
        ));

        let size_too_big = envelope(MessageKind::ClipboardFileOffer {
            files: vec![ClipboardFileEntry {
                name: "big.bin".to_owned(),
                size: FILE_OFFER_MAX_BYTES + 1,
            }],
        });
        assert!(matches!(
            MessageEnvelope::decode(&size_too_big.encode().unwrap()),
            Err(CoreError::Malformed)
        ));

        // Exactly at every bound is still ordinary traffic.
        let at_bounds = envelope(MessageKind::ClipboardFileOffer {
            files: (0..CLIPBOARD_FILE_LIST_MAX_ENTRIES)
                .map(|i| ClipboardFileEntry {
                    name: format!(
                        "{i}{}",
                        "n".repeat(FILE_NAME_MAX_BYTES - i.to_string().len())
                    ),
                    size: FILE_OFFER_MAX_BYTES,
                })
                .collect(),
        });
        assert!(MessageEnvelope::decode(&at_bounds.encode().unwrap()).is_ok());
    }

    /// docs/bugs/16-host-display-mode.md #2: a populated list and a set-mode
    /// request round-trip like any other message.
    #[test]
    fn a_display_modes_list_and_a_set_mode_request_roundtrip() {
        let cases = [
            MessageKind::DisplayModesList {
                modes: vec![
                    DisplayModeInfo {
                        id: 0,
                        width: 1920,
                        height: 1080,
                        refresh_hz: 60,
                    },
                    DisplayModeInfo {
                        id: 1,
                        width: 2560,
                        height: 1440,
                        refresh_hz: 144,
                    },
                ],
                reason: None,
            },
            MessageKind::DisplayModesList {
                modes: Vec::new(),
                reason: Some(DisplayModeUnavailableReason::PlatformUnsupported),
            },
            MessageKind::DisplayModesList {
                modes: Vec::new(),
                reason: Some(DisplayModeUnavailableReason::NoModesReported),
            },
            MessageKind::DisplaySetMode { mode_id: 3 },
        ];
        for kind in cases {
            let original = envelope(kind);
            let bytes = original.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), original);
        }
    }

    /// §9.1: `modes` and `reason` must never disagree about which state the
    /// list is in, checked on decode before anything downstream trusts an
    /// untrusted peer's claim (docs/bugs/16-host-display-mode.md #2).
    #[test]
    fn a_display_modes_list_is_malformed_when_modes_and_reason_disagree() {
        let populated_with_a_reason = envelope(MessageKind::DisplayModesList {
            modes: vec![DisplayModeInfo {
                id: 0,
                width: 1920,
                height: 1080,
                refresh_hz: 60,
            }],
            reason: Some(DisplayModeUnavailableReason::NotGranted),
        });
        assert!(matches!(
            MessageEnvelope::decode(&populated_with_a_reason.encode().unwrap()),
            Err(CoreError::Malformed)
        ));

        let empty_with_no_reason = envelope(MessageKind::DisplayModesList {
            modes: Vec::new(),
            reason: None,
        });
        assert!(matches!(
            MessageEnvelope::decode(&empty_with_no_reason.encode().unwrap()),
            Err(CoreError::Malformed)
        ));

        let degenerate_mode = envelope(MessageKind::DisplayModesList {
            modes: vec![DisplayModeInfo {
                id: 0,
                width: 0,
                height: 1080,
                refresh_hz: 60,
            }],
            reason: None,
        });
        assert!(matches!(
            MessageEnvelope::decode(&degenerate_mode.encode().unwrap()),
            Err(CoreError::Malformed)
        ));

        let too_many = envelope(MessageKind::DisplayModesList {
            modes: (0..=MAX_DISPLAY_MODES_PER_HOST)
                .map(|i| DisplayModeInfo {
                    id: u32::try_from(i).unwrap(),
                    width: 1920,
                    height: 1080,
                    refresh_hz: 60,
                })
                .collect(),
            reason: None,
        });
        assert!(matches!(
            MessageEnvelope::decode(&too_many.encode().unwrap()),
            Err(CoreError::Malformed)
        ));
    }

    /// A small deterministic generator, so the properties below see the same
    /// inputs on every run and a failure names the input that broke them.
    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn bytes(&mut self, len: usize) -> Vec<u8> {
            (0..len).map(|_| self.next().to_le_bytes()[0]).collect()
        }
    }

    /// What `tests/fuzz/fuzz_targets/control_envelope.rs` asserts, held on
    /// every run: CI only compiles the fuzz targets. Whatever `decode`
    /// accepts re-encodes inside the frame limit and decodes back to itself;
    /// whatever it refuses, it refuses without panicking.
    fn holds_the_envelope_properties(bytes: &[u8]) {
        if let Ok(envelope) = MessageEnvelope::decode(bytes) {
            let encoded = envelope
                .encode()
                .unwrap_or_else(|e| panic!("{bytes:02x?} decoded but does not re-encode: {e:?}"));
            assert!(encoded.len() <= MAX_CONTROL_FRAME_BYTES, "{bytes:02x?}");
            assert_eq!(
                MessageEnvelope::decode(&encoded).unwrap(),
                envelope,
                "{bytes:02x?} does not survive a round trip"
            );
        }
    }

    #[test]
    fn every_truncation_and_byte_mutation_of_valid_envelopes_is_refused_or_round_trips() {
        let mut with_body = envelope(MessageKind::ConsentRevoke);
        with_body.body = b"a body".to_vec();
        with_body.seq = u64::MAX;
        let valid = [
            envelope(MessageKind::ConsentGrant(Role::FullControl)),
            envelope(MessageKind::ConsentRevoke),
            envelope(MessageKind::UnattendedChallenge {
                code_required: true,
            }),
            envelope(MessageKind::RecordAck(true)),
            with_body,
        ];
        for message in valid {
            let bytes = message.encode().unwrap();
            assert_eq!(MessageEnvelope::decode(&bytes).unwrap(), message);
            for end in 0..bytes.len() {
                holds_the_envelope_properties(&bytes[..end]);
            }
            for at in 0..bytes.len() {
                for value in [0x00, 0x01, 0x7f, 0x80, 0xff, bytes[at] ^ 0x01] {
                    let mut mutated = bytes.clone();
                    mutated[at] = value;
                    holds_the_envelope_properties(&mutated);
                }
            }
            let mut trailing = bytes.clone();
            trailing.push(0);
            assert!(
                MessageEnvelope::decode(&trailing).is_err(),
                "a trailing byte was accepted"
            );
        }
    }

    #[test]
    fn random_frames_are_refused_or_round_trip() {
        let mut rng = XorShift(0x9e37_79b9_7f4a_7c15);
        for _ in 0..20_000 {
            let len = usize::try_from(rng.next() % 96).unwrap();
            holds_the_envelope_properties(&rng.bytes(len));
        }
        // One past the frame limit is refused before postcard sees it.
        let oversized = vec![0u8; MAX_CONTROL_FRAME_BYTES + 1];
        assert!(matches!(
            MessageEnvelope::decode(&oversized),
            Err(CoreError::FrameSize { .. })
        ));
    }
}
