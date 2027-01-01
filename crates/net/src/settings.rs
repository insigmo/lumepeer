//! What a product built on this transport chooses for itself.
//!
//! Every value here goes on the wire or on disk, so two products that shared
//! one would reach into each other: accept each other's connections, derive
//! each other's keys, or overwrite each other's secrets. There is no
//! `Default` for that reason — a product has to name all of them.
//!
//! What is the same for every product is not here: the certificate subject,
//! the record and datagram formats, the reflectors, the signalling relays
//! ([`crate::rendezvous::Rendezvous::with_relays`] replaces them) and the
//! Nostr subscription id, which is local to one connection.

/// A product's protocols, key contexts, keystore names and signal kind.
///
/// Handed to the transport as `&'static`: a product declares it as a
/// constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppSettings {
    /// Every ALPN this product's endpoints accept.
    pub alpns: &'static [&'static [u8]],
    /// The ALPN a session starts on; one of [`Self::alpns`].
    pub control_alpn: &'static [u8],
    /// Domain separators of the keys the transport derives.
    pub key_contexts: KeyContexts,
    /// Where this product's secrets are filed.
    pub keystore: KeystoreNames,
    /// Nostr event kind of a rendezvous signal;
    /// [`crate::constants::SIGNAL_EVENT_KIND`] unless there is a reason.
    pub signal_event_kind: u32,
}

/// BLAKE3 `derive_key` contexts, and the one signature context.
///
/// Each must be unique to its product and its use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyContexts {
    /// Key of the obfuscated datagrams a host sends (ADR 0051).
    pub obfuscation_host_to_guest: &'static str,
    /// Key of the obfuscated datagrams a guest sends (ADR 0051).
    pub obfuscation_guest_to_host: &'static str,
    /// Key a rendezvous record is sealed under (ADR 0113).
    pub rendezvous_seal: &'static str,
    /// Salt of the host's record in the DHT (ADR 0113).
    pub rendezvous_host_salt: &'static str,
    /// Seed of the key every knock is signed with (ADR 0113).
    pub rendezvous_knock_key: &'static str,
    /// Nostr topic of an invite (ADR 0116).
    pub rendezvous_topic: &'static str,
    /// What the signature of a host's record covers first (ADR 0123).
    pub rendezvous_host_signature: &'static [u8],
    /// Key of the encrypted-file keystore.
    pub keystore_file: &'static str,
}

/// Names the platform keystores file this product's secrets under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeystoreNames {
    /// Service of the macOS/iOS Keychain and the Windows Credential Manager.
    pub service: &'static str,
    /// Attribute key of a Linux Secret Service item.
    pub attribute: &'static str,
    /// What a Secret Service item's label starts with.
    pub label_prefix: &'static str,
    /// Entry the endpoint identity is stored under.
    pub identity_entry: &'static str,
}

impl KeystoreNames {
    /// Label of the Secret Service item holding `entry`.
    #[must_use]
    pub fn item_label(&self, entry: &str) -> String {
        format!("{}{entry}", self.label_prefix)
    }
}

/// Settings of no real product, for the transport's own tests.
#[cfg(test)]
pub(crate) const TEST_SETTINGS: AppSettings = AppSettings {
    alpns: &[b"test/control/1", b"test/media/1"],
    control_alpn: b"test/control/1",
    key_contexts: KeyContexts {
        obfuscation_host_to_guest: "transport test host-to-guest datagram key",
        obfuscation_guest_to_host: "transport test guest-to-host datagram key",
        rendezvous_seal: "transport test rendezvous record key",
        rendezvous_host_salt: "transport test rendezvous host salt",
        rendezvous_knock_key: "transport test rendezvous knock signing key",
        rendezvous_topic: "transport test rendezvous signal topic",
        rendezvous_host_signature: b"transport test rendezvous host record",
        keystore_file: "transport test identity file keystore",
    },
    keystore: KeystoreNames {
        service: "test.transport",
        attribute: "transport-test",
        label_prefix: "Transport test: ",
        identity_entry: "transport.test.identity",
    },
    signal_event_kind: crate::constants::SIGNAL_EVENT_KIND,
};

/// The settings installed Lumepeer builds use, as `golden/wire.json` records
/// them: the `wire_frozen_*` tests beside the formats check the bytes with
/// these, and `tests/wire_frozen.rs` checks that the application still hands
/// the transport exactly these.
#[cfg(all(test, not(target_family = "wasm")))]
pub(crate) fn from_golden() -> &'static AppSettings {
    use std::sync::OnceLock;

    use serde_json::Value;

    fn keep(value: &Value) -> &'static str {
        String::leak(value.as_str().unwrap_or_default().to_owned())
    }

    static SETTINGS: OnceLock<AppSettings> = OnceLock::new();
    SETTINGS.get_or_init(|| {
        let golden: Value =
            serde_json::from_str(include_str!("../golden/wire.json")).unwrap_or_default();
        let context = |module: &str, what: &str| {
            let found = golden["derived_keys"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|entry| {
                    entry["module"] == module
                        && entry["use"].as_str().is_some_and(|u| u.starts_with(what))
                });
            let Some(entry) = found else {
                panic!("no {module} context for {what} in the golden file");
            };
            keep(&entry["string"])
        };
        let alpns: Vec<&'static [u8]> = golden["alpn"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|alpn| keep(alpn).as_bytes())
            .collect();
        let keystore = &golden["keystore"];
        AppSettings {
            control_alpn: alpns[0],
            alpns: Vec::leak(alpns),
            key_contexts: KeyContexts {
                obfuscation_host_to_guest: context("obfuscate", "host-to-guest"),
                obfuscation_guest_to_host: context("obfuscate", "guest-to-host"),
                rendezvous_seal: context("rendezvous", "record sealing key"),
                rendezvous_host_salt: context("rendezvous", "host record salt"),
                rendezvous_knock_key: context("rendezvous", "knock signing seed"),
                rendezvous_topic: context("rendezvous", "Nostr topic"),
                rendezvous_host_signature: keep(&golden["rendezvous"]["signature_context"])
                    .as_bytes(),
                keystore_file: context("keystore", "encrypted-file key"),
            },
            keystore: KeystoreNames {
                service: keep(&keystore["service"]),
                attribute: keep(&keystore["attribute"]),
                label_prefix: keep(&keystore["label"])
                    .strip_suffix("{entry}")
                    .unwrap_or_default(),
                identity_entry: keep(&keystore["identity_entry"]),
            },
            signal_event_kind: golden["nostr_kind"]
                .as_u64()
                .and_then(|kind| u32::try_from(kind).ok())
                .unwrap_or_default(),
        }
    })
}
