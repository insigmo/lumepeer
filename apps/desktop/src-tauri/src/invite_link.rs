//! An invite as a link and as a QR code (ADR 0192).
//!
//! The host's half draws the link as a QR code for another device's camera.
//! The guest's half takes a `lumepeer://` link the system hands this process —
//! at the start or, through the single-instance plugin, while it runs — and
//! keeps the code in it for the window to put into the connect form.
//!
//! Nothing here connects. A link can come from anybody's mail, so what it does
//! is fill the form in; pressing Connect stays with the person (§2.3).

use std::sync::Mutex;

use lumepeer_net::ticket::{InviteTicket, invite_code_in, invite_link};
use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};
use tauri::{Emitter as _, Manager as _};
use tauri_plugin_deep_link::DeepLinkExt as _;

/// Tells the window a link arrived. It carries no payload: the window takes
/// the code through `invite_link_take`, which hands it over once.
const INVITE_LINK_EVENT: &str = "lumepeer://invite-link";

/// Side of one module of the drawn code, in SVG units.
///
/// The window shows the picture at its own size, so this is whole CSS pixels.
/// Scaled to a fixed width instead, modules come out four pixels wide here and
/// five there, and a decoder no longer reads the code off a 100 % display.
const QR_MODULE: u32 = 5;

/// The code of the last link that arrived and that no window has taken yet.
#[derive(Debug, Default)]
pub struct PendingLink(Mutex<Option<String>>);

impl PendingLink {
    /// Keeps the invite code of `link`; `false` when it carries none.
    fn keep(&self, link: &str) -> bool {
        let Ok(code) = invite_code_in(link) else {
            return false;
        };
        if let Ok(mut pending) = self.0.lock() {
            *pending = Some(code.to_owned());
        }
        true
    }

    /// Hands the kept code over, once.
    pub fn take(&self) -> Option<String> {
        self.0.lock().ok()?.take()
    }
}

/// Starts listening for links, and picks up the one this process was started
/// with, if it was.
pub fn install(app: &tauri::App) {
    app.manage(PendingLink::default());
    let handle = app.handle().clone();
    app.deep_link().on_open_url(move |event| {
        for url in event.urls() {
            arrived(&handle, url.as_str());
        }
    });
    if let Ok(Some(urls)) = app.deep_link().get_current() {
        for url in urls {
            arrived(app.handle(), url.as_str());
        }
    }
}

fn arrived(app: &tauri::AppHandle, link: &str) {
    if !app.state::<PendingLink>().keep(link) {
        // Never the link itself: it may be a mangled invite, and an invite
        // does not belong in a log (§15).
        tracing::warn!("a lumepeer:// link carries no invite code; ignored");
        return;
    }
    tracing::info!("an invite link arrived; its code waits in the connect form");
    let _ = app.emit(INVITE_LINK_EVENT, ());
    if let Some(window) = app.get_webview_window("main") {
        crate::raise_window(&window);
    }
}

/// An invite drawn for a camera.
#[derive(Debug)]
pub struct InviteQr {
    /// The link the QR code holds.
    pub link: String,
    /// The QR code as an SVG document: black on white whatever the theme,
    /// since cameras read an inverted code badly.
    pub svg: String,
    /// Unix seconds after which the invite is dead.
    pub expires_at: u64,
}

/// Draws the link of `code`, or `None` when it is not an invite code.
pub fn qr_of(code: &str) -> Option<InviteQr> {
    let ticket = InviteTicket::from_code(code).ok()?;
    let link = invite_link(invite_code_in(code).ok()?);
    let drawn = encode(&link)?
        .render()
        .module_dimensions(QR_MODULE, QR_MODULE)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Some(InviteQr {
        link,
        svg: drawn,
        expires_at: ticket.expires_at,
    })
}

/// Level L: a screen does not get dirty or torn, and less redundancy is fewer
/// and therefore larger modules, which is what a phone camera struggles with.
fn encode(link: &str) -> Option<QrCode> {
    QrCode::with_error_correction_level(link, EcLevel::L).ok()
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "a failed assumption must fail the test"
    )]

    use ed25519_dalek::SigningKey;
    use lumepeer_core::consent::Role;

    use super::*;

    /// The largest version ADR 0192 accepts on a screen.
    const LARGEST_VERSION: i16 = 20;

    /// A code as a real host issues it: a relay, two LAN addresses, a VPN one,
    /// a global IPv6 one, and the obfuscated transport's address.
    fn real_code() -> String {
        let mut addr = iroh::EndpointAddr::from(iroh::SecretKey::from_bytes(&[3u8; 32]).public())
            .with_relay_url(
                "https://euc1-1.relay.n0.iroh-canary.iroh.link./"
                    .parse()
                    .unwrap(),
            );
        for ip in [
            "192.168.40.1:51820",
            "192.168.1.44:51820",
            "100.101.102.103:51820",
            "203.0.113.7:41230",
            "[2001:db8:85a3:8d3:1319:8a2e:370:7348]:51821",
        ] {
            addr = addr.with_ip_addr(ip.parse().unwrap());
        }
        InviteTicket::issue(
            &SigningKey::from_bytes(&[7u8; 32]),
            &addr,
            Role::ViewOnly,
            1_790_000_000,
            Some("203.0.113.7:41230".parse().unwrap()),
            Some([0x42; 32]),
        )
        .unwrap()
        .to_code()
        .unwrap()
    }

    #[test]
    fn a_real_invite_fits_a_code_a_phone_reads_off_a_screen() {
        let code = real_code();
        let qr = encode(&invite_link(&code)).unwrap();
        let qrcode::Version::Normal(version) = qr.version() else {
            panic!("a link never fits a micro code");
        };
        assert!(
            version <= LARGEST_VERSION,
            "version {version} for a code of {} characters",
            code.len()
        );
    }

    #[test]
    fn the_drawn_invite_is_the_link_and_black_on_white() {
        let code = real_code();
        let qr = qr_of(&code).unwrap();
        assert_eq!(qr.link, invite_link(&code));
        assert!(qr.svg.contains("#ffffff") && qr.svg.contains("#000000"));
        assert!(qr.svg.contains("<svg"));
        assert!(qr.expires_at > 1_790_000_000);
        // Whole pixels per module: 65 of version 12 and a margin of 4 a side.
        assert!(qr.svg.contains("width=\"365\""), "{}", &qr.svg[..200]);
        // Given as a link, it is still the same one invite.
        assert_eq!(qr_of(&qr.link).unwrap().link, qr.link);
    }

    #[test]
    fn what_is_not_an_invite_is_not_drawn() {
        assert!(qr_of("").is_none());
        assert!(qr_of("lumepeer1:NOTATICKET").is_none());
        assert!(qr_of("https://example.com/").is_none());
    }

    /// The form gets the code of a link once, and a link of anything else
    /// leaves what is waiting there alone.
    #[test]
    fn a_link_is_kept_as_its_code_and_handed_over_once() {
        let pending = PendingLink::default();
        let code = real_code();
        assert!(pending.keep(&format!("lumepeer://c#{code}")));
        assert!(!pending.keep("lumepeer://settings"));
        assert!(!pending.keep("https://example.com/#lumepeer1:AAAA"));
        assert_eq!(pending.take(), Some(code));
        assert_eq!(pending.take(), None);
    }
}
