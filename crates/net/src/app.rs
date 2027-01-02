//! What Lumepeer chooses for its transport, all in one place: the protocols,
//! the key contexts, the keystore names and entries, and the relay an
//! operator or a build names.
//!
//! Installed builds connect with, and read secrets filed under, exactly these:
//! changing one cuts them off. `golden/wire.json` records them and
//! `tests/wire_frozen.rs` holds this module to it.

use knocknock::keystore;

use crate::constants::SIGNAL_EVENT_KIND;
use crate::settings::{AppSettings, KeyContexts, KeyExchange, KeystoreNames, Traffic};

/// Control channel ALPN: `Hello`/consent/input/clipboard. Opened first (§4.1).
pub const ALPN_CONTROL: &[u8] = b"rd/control/1";
/// Media channel ALPN: video and audio. Opened after `ConsentGrant(view)` (§4.1).
pub const ALPN_MEDIA: &[u8] = b"rd/media/1";
/// File channel ALPN. Opened lazily only after `FileAccept(true)` and closed
/// when the transfer finishes or is cancelled (§4, §4.1).
pub const ALPN_FILE: &[u8] = b"rd/file/1";
/// Tunnel channel ALPN: forwarded TCP payload (§4.1; ADR 0078). Opened
/// lazily, only after the host has allowed a specific address, and torn down
/// with the `tunnel` grant.
///
/// Its own connection rather than a second use of `rd/file/1`, for the reason
/// every ALPN here is separate: a channel that is busy must not be able to
/// delay a revoke on another one, and a tunnel is the busiest thing a guest
/// can hold open.
pub const ALPN_TUNNEL: &[u8] = b"rd/tunnel/1";
/// Terminal channel ALPN: shell keystrokes and output (§4.1; ADR 0079).
/// Opened lazily, only after the host has agreed to start a shell, and torn
/// down with the `terminal` grant.
///
/// Its own connection rather than a second use of `rd/tunnel/1`, for the
/// reason every ALPN here is separate — and for one more: sharing would put a
/// terminal behind the tunnel grant, and a `cat` of a large file would then
/// compete with a forwarded database session for the same stream.
pub const ALPN_TERMINAL: &[u8] = b"rd/term/1";
/// Wake channel ALPN: one question, one answer (ADR 0193). A node asks
/// another to send a magic packet into its network.
///
/// The only ALPN that is not part of a session: nothing is shown, nobody is
/// asked, and the two nodes need not be connected otherwise.
pub const ALPN_WAKE: &[u8] = b"rd/wake/1";

/// Every ALPN this build speaks, in the order they may be opened.
pub const SUPPORTED_ALPNS: [&[u8]; 6] = [
    ALPN_CONTROL,
    ALPN_MEDIA,
    ALPN_FILE,
    ALPN_TUNNEL,
    ALPN_TERMINAL,
    ALPN_WAKE,
];

/// Lumepeer's settings of the transport.
pub const LUMEPEER: AppSettings = AppSettings {
    alpns: &SUPPORTED_ALPNS,
    control_alpn: ALPN_CONTROL,
    key_contexts: KeyContexts {
        obfuscation_host_to_guest: "lumepeer 2026 task17 obfuscation host-to-guest datagram key",
        obfuscation_guest_to_host: "lumepeer 2026 task17 obfuscation guest-to-host datagram key",
        rendezvous_seal: "lumepeer 2026 ADR 0113 rendezvous record key",
        rendezvous_host_salt: "lumepeer 2026 ADR 0113 rendezvous host salt",
        rendezvous_knock_key: "lumepeer 2026 ADR 0113 rendezvous knock signing key",
        rendezvous_topic: "lumepeer 2026 ADR 0116 rendezvous signal topic",
        rendezvous_host_signature: b"lumepeer 2026 ADR 0123 rendezvous host record",
        keystore_file: "lumepeer 2026 endpoint identity file keystore",
    },
    keystore: KeystoreNames {
        // The Tauri bundle identifier, so the item is recognisable in
        // Keychain Access and Credential Manager.
        service: "io.insigmo.lumepeer",
        attribute: "lumepeer",
        label_prefix: "Lumepeer: ",
        identity_entry: IDENTITY_ENTRY,
    },
    signal_event_kind: SIGNAL_EVENT_KIND,
    // The hybrid `X25519MLKEM768` is offered first, and an installed version,
    // which has no ML-KEM, is still let in: requiring it would cut those off
    // (ADR 0221).
    key_exchange: KeyExchange::PreferPostQuantum,
    // The picture and sound are live and their sender slows down by itself:
    // Cubic, deaf to stray loss, on the obfuscated transport (ADR 0144), and
    // iroh's own settings (ADR 0221).
    traffic: Traffic::Live,
};

/// Keystore entry name under which the endpoint identity is stored.
pub const IDENTITY_ENTRY: &str = "lumepeer.endpoint.identity";

/// Keystore entry name of the unattended device password (§8).
///
/// Holds the Argon2id PHC string, never the password: what is stored is
/// already a verifier, and it is stored here rather than in `config/` because
/// a PHC string is still secret material (ADR 0033).
pub const UNATTENDED_PASSWORD_ENTRY: &str = "lumepeer.unattended.password";

/// Keystore entry name of the role an unattended admission is granted (§8.2).
///
/// Not secret — it is a role name — but kept here rather than in `config/`
/// so it lives and dies with the credentials it applies to: clearing the
/// password clears this in the same pass, and a stale `FullControl` can never
/// outlive the password it was chosen for and attach itself to the next one
/// (ADR 0033).
pub const UNATTENDED_ROLE_ENTRY: &str = "lumepeer.unattended.role";

/// Keystore entry name of the unattended TOTP secret (§8).
///
/// Twenty raw bytes, the shared secret an authenticator app was provisioned
/// with. Unlike the password slot this one *is* a key: anyone who reads it can
/// mint valid codes, which is exactly why it is not in a config file.
pub const UNATTENDED_TOTP_ENTRY: &str = "lumepeer.unattended.totp";

/// Keystore entry name of the audit log's install salt (§15).
///
/// Thirty-two random bytes, minted once on the first run that opens the audit
/// log and never again: `audit::peer_hash` mixes them into every stored peer
/// hash, so replacing them silently turns one peer into two and makes the
/// existing log unreadable as a history.
///
/// Kept here rather than next to the log for the same reason the unattended
/// TOTP secret is: the salt is what stops a reader of the log from confirming
/// a guessed `NodeId` by re-hashing it, so it is secret material even though
/// it is not a key.
pub const AUDIT_SALT_ENTRY: &str = "lumepeer.audit.salt";

/// Opens the platform keystore under Lumepeer's names.
///
/// # Errors
/// As [`keystore::open`].
pub fn open_keystore() -> crate::transport_error::Result<Box<dyn keystore::Keystore>> {
    keystore::open(&LUMEPEER.keystore)
}

/// Loads the stored identity or creates and stores a new one.
///
/// # Errors
/// As [`keystore::load_or_create`].
pub fn load_or_create(
    store: &dyn keystore::Keystore,
) -> crate::transport_error::Result<iroh::SecretKey> {
    keystore::load_or_create(store, IDENTITY_ENTRY)
}

/// The relay side of Lumepeer's configuration: environment variables and the
/// relay a release build was given. A browser has neither.
#[cfg(not(target_family = "wasm"))]
mod relay {
    use std::path::PathBuf;

    use super::LUMEPEER;
    use crate::PeerEndpoint;
    use crate::transport_error::Result;

    /// Environment variable that takes the direct IP transports away, leaving
    /// the relay as the only route. See [`relay_only_enabled`].
    pub const RELAY_ONLY_ENV: &str = "LUMEPEER_RELAY_ONLY";

    /// Environment variable overriding the relay URL clients reach for when
    /// hole punching fails (docs/relay-deployment.md). It wins over the
    /// configured relay; with neither set, iroh's default public relay fleet
    /// is used.
    pub const RELAY_URL_ENV: &str = "LUMEPEER_RELAY_URL";

    /// Whether this process must ignore direct IP paths and carry every
    /// session over a relay.
    ///
    /// **Off by default**, which is the shipping behaviour: direct paths are
    /// what make a session fast, and clearing them makes every client depend
    /// on a relay link staying healthy — a dependency that cost one release
    /// its connectivity (ADR 0026).
    ///
    /// Set `LUMEPEER_RELAY_ONLY=1` (or `true`/`yes`/`on`) to get the
    /// relay-only endpoint back for a deliberate WAN test: with no IP
    /// transport there is no direct path to hole-punch onto, so two machines
    /// that share a network still have to talk through the internet
    /// (ADR 0020).
    #[must_use]
    pub fn relay_only_enabled() -> bool {
        match std::env::var(RELAY_ONLY_ENV) {
            Ok(value) => matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            ),
            Err(_) => false,
        }
    }

    /// The relay a release build was given (`LUMEPEER_DEFAULT_RELAY_URL` at
    /// compile time; the release workflow takes it from the repository
    /// variable of the same name, ADR 0177). It stands where
    /// `[network].relay_url` would, so a config file or `LUMEPEER_RELAY_URL`
    /// still wins over it. A build without it keeps the public fleet.
    #[must_use]
    pub fn built_in_relay() -> Option<&'static str> {
        option_env!("LUMEPEER_DEFAULT_RELAY_URL")
            .map(str::trim)
            .filter(|url| !url.is_empty())
    }

    /// The relay to bind with: `LUMEPEER_RELAY_URL` first, then `configured`,
    /// which is `[network].relay_url` of the config, then the relay the build
    /// was given ([`built_in_relay`]). `None` keeps the public fleet.
    #[must_use]
    pub fn relay_url(configured: Option<&str>) -> Option<String> {
        let (source, url) = pick_relay(
            std::env::var(RELAY_URL_ENV).ok(),
            configured,
            built_in_relay(),
        )?;
        tracing::info!(%url, %source, "a relay was named");
        Some(url)
    }

    /// The relay of [`relay_url`] and who named it: the environment, else the
    /// configuration, else the build.
    pub(super) fn pick_relay(
        from_env: Option<String>,
        configured: Option<&str>,
        built_in: Option<&str>,
    ) -> Option<(&'static str, String)> {
        from_env
            .map(|url| (RELAY_URL_ENV, url))
            .or_else(|| configured.map(|url| ("[network].relay_url", url.to_owned())))
            .or_else(|| built_in.map(|url| ("the build", url.to_owned())))
    }

    /// Binds Lumepeer's endpoint the way its environment asks: relay only if
    /// [`relay_only_enabled`], direct paths with a relay fallback otherwise,
    /// through the relay [`relay_url`] picks.
    ///
    /// # Errors
    /// [`crate::TransportError::Endpoint`] if binding or discovery setup fails.
    pub async fn bind(
        secret_key: iroh::SecretKey,
        configured_relay: Option<&str>,
        relay_cache: Option<PathBuf>,
    ) -> Result<PeerEndpoint> {
        let relay = relay_url(configured_relay);
        if relay_only_enabled() {
            PeerEndpoint::bind_relay_only(&LUMEPEER, secret_key, relay.as_deref(), relay_cache)
                .await
        } else {
            PeerEndpoint::bind_with_lan(&LUMEPEER, secret_key, relay.as_deref(), relay_cache).await
        }
    }
}

#[cfg(not(target_family = "wasm"))]
pub use relay::{
    RELAY_ONLY_ENV, RELAY_URL_ENV, bind, built_in_relay, relay_only_enabled, relay_url,
};

/// The settings as installed builds used them; see `tests/wire_frozen.rs`.
#[cfg(all(test, not(target_family = "wasm")))]
mod wire_frozen {
    #![allow(clippy::unwrap_used)]

    use serde_json::Value;

    use crate::settings::{AppSettings, KeyContexts, KeyExchange, KeystoreNames, Traffic};

    fn text(value: &Value) -> &str {
        value.as_str().unwrap()
    }

    /// Every protocol, key context, keystore name and the signal kind at
    /// once: a value changed here alone cuts installed builds off.
    #[test]
    fn wire_frozen_application_settings() {
        let golden: Value = serde_json::from_str(include_str!("../golden/wire.json")).unwrap();
        // Taken apart with no `..`: a setting the transport gains does not
        // compile here until it is held to the golden file too.
        let AppSettings {
            alpns,
            control_alpn,
            key_contexts,
            keystore,
            signal_event_kind,
            key_exchange,
            traffic,
        } = super::LUMEPEER;
        // Not a value the golden file holds: it names what is written, and
        // installed builds read every byte of that whatever the keys were
        // agreed with.
        assert_eq!(key_exchange, KeyExchange::PreferPostQuantum);
        // Nor this: how fast the bytes go, not which.
        assert_eq!(traffic, Traffic::Live);
        let KeyContexts {
            obfuscation_host_to_guest,
            obfuscation_guest_to_host,
            rendezvous_seal,
            rendezvous_host_salt,
            rendezvous_knock_key,
            rendezvous_topic,
            rendezvous_host_signature,
            keystore_file,
        } = key_contexts;
        let KeystoreNames {
            service,
            attribute,
            label_prefix,
            identity_entry,
        } = keystore;

        let expected: Vec<&[u8]> = golden["alpn"]
            .as_array()
            .unwrap()
            .iter()
            .map(|alpn| text(alpn).as_bytes())
            .collect();
        assert_eq!(alpns, expected);
        assert_eq!(control_alpn, expected[0]);

        for (context, module, what) in [
            (obfuscation_host_to_guest, "obfuscate", "host-to-guest"),
            (obfuscation_guest_to_host, "obfuscate", "guest-to-host"),
            (rendezvous_seal, "rendezvous", "record sealing key"),
            (rendezvous_host_salt, "rendezvous", "host record salt"),
            (rendezvous_knock_key, "rendezvous", "knock signing seed"),
            (rendezvous_topic, "rendezvous", "Nostr topic"),
            (keystore_file, "keystore", "encrypted-file key"),
        ] {
            let entry = golden["derived_keys"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["module"] == module && text(&entry["use"]).starts_with(what))
                .unwrap();
            assert_eq!(context, text(&entry["string"]), "{module}: {what}");
        }
        assert_eq!(
            rendezvous_host_signature,
            text(&golden["rendezvous"]["signature_context"]).as_bytes()
        );

        let names = &golden["keystore"];
        assert_eq!(service, text(&names["service"]));
        assert_eq!(attribute, text(&names["attribute"]));
        assert_eq!(format!("{label_prefix}{{entry}}"), text(&names["label"]));
        assert_eq!(identity_entry, text(&names["identity_entry"]));
        assert_eq!(
            u64::from(signal_event_kind),
            golden["nostr_kind"].as_u64().unwrap()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants;

    /// `lumepeer-core` reads these too and the transport does not depend on
    /// it, so there are two copies that must stay one number.
    #[test]
    fn the_constants_shared_with_the_core_have_not_drifted() {
        use lumepeer_core::constants as core;

        assert_eq!(
            constants::MAX_MEDIA_FRAME_BYTES,
            core::MAX_MEDIA_FRAME_BYTES
        );
        assert_eq!(constants::QUIC_KEEPALIVE_SECS, core::QUIC_KEEPALIVE_SECS);
        assert_eq!(
            constants::QUIC_MAX_IDLE_TIMEOUT_SECS,
            core::QUIC_MAX_IDLE_TIMEOUT_SECS
        );
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn the_environment_beats_the_configured_relay_which_beats_the_built_in_one() {
        let url = |picked: Option<(&str, String)>| picked.map(|(_, url)| url);
        let env = || Some("https://env.example.invalid/".to_owned());
        let config = Some("https://config.example.invalid/");
        let built = Some("https://built.example.invalid/");

        assert_eq!(url(relay::pick_relay(env(), config, built)), env());
        assert_eq!(
            url(relay::pick_relay(None, config, built)).as_deref(),
            config
        );
        assert_eq!(url(relay::pick_relay(None, None, built)).as_deref(), built);
        assert_eq!(url(relay::pick_relay(None, None, None)), None);
    }

    #[test]
    fn the_control_alpn_is_one_of_the_accepted() {
        assert!(LUMEPEER.alpns.contains(&LUMEPEER.control_alpn));
    }
}
