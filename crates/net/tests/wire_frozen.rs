//! What installed builds send, store and hand out, frozen in
//! `golden/wire.json` before the transport moves to its own repository
//! (`docs/knocknock-extraction-plan.md`, step 0).
//!
//! A failure here means an installed client would stop connecting, lose its
//! identity or refuse a code it was given: change the code, not the golden
//! file. The inputs are synthetic, and `golden/check_wire.mjs` recomputes the
//! expected values without this crate.
//!
//! Only the public API is used here, so these stay true however the crate is
//! arranged inside; the formats with no public way in are frozen beside their
//! code, in the `wire_frozen_*` tests of `src/`.

#![cfg(not(target_family = "wasm"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;

use data_encoding::HEXLOWER;
use ed25519_dalek::SigningKey;
use lumepeer_core::clock::Instant;
use lumepeer_core::consent::Role;
use lumepeer_net::keystore::{
    AUDIT_SALT_ENTRY, FileKeystore, IDENTITY_ENTRY, Keystore as _, UNATTENDED_PASSWORD_ENTRY,
    UNATTENDED_ROLE_ENTRY, UNATTENDED_TOTP_ENTRY,
};
use lumepeer_net::obfuscate::{Direction, Obfuscator, derive_datagram_key};
use lumepeer_net::ticket::{
    INVITE_CODE_PREFIX, INVITE_LINK_PREFIX, INVITE_SCHEME, InviteTicket, invite_link,
};
use lumepeer_net::video_datagram::{DATAGRAM_HEADER_BYTES, Delivery, Reassembler, packetise};
use lumepeer_net::{LUMEPEER, SUPPORTED_ALPNS};
use serde_json::Value;

fn golden() -> Value {
    serde_json::from_str(include_str!("../golden/wire.json")).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

fn number(value: &Value) -> u64 {
    value.as_u64().unwrap()
}

fn unhex(value: &Value) -> Vec<u8> {
    HEXLOWER.decode(text(value).as_bytes()).unwrap()
}

fn unhex_array<const N: usize>(value: &Value) -> [u8; N] {
    unhex(value).try_into().unwrap()
}

#[test]
fn wire_frozen_alpns() {
    let golden = golden();
    let expected: Vec<&str> = list(&golden["alpn"]).iter().map(text).collect();
    let spoken: Vec<&str> = SUPPORTED_ALPNS
        .iter()
        .map(|alpn| std::str::from_utf8(alpn).unwrap())
        .collect();
    assert_eq!(spoken, expected);
    // And the endpoints are handed the same list, dialing control first.
    assert_eq!(LUMEPEER.alpns, SUPPORTED_ALPNS);
    assert_eq!(LUMEPEER.control_alpn, expected[0].as_bytes());
}

#[test]
fn wire_frozen_obfuscated_transport_keys_and_envelope() {
    let golden = golden();
    let envelope = &golden["obfuscation"];
    let invite_id: [u8; 16] = unhex_array(&envelope["invite_id_hex"]);

    let derived = list(&golden["derived_keys"])
        .iter()
        .filter(|entry| entry["module"] == "obfuscate");
    let mut directions = [Direction::HostToGuest, Direction::GuestToHost].into_iter();
    for entry in derived {
        let direction = directions.next().expect("two obfuscation keys, no more");
        assert_eq!(unhex(&entry["input_hex"]), invite_id);
        assert_eq!(
            derive_datagram_key(&LUMEPEER.key_contexts, &invite_id, direction).as_slice(),
            unhex(&entry["key_hex"]),
            "{}",
            text(&entry["string"])
        );
    }
    assert!(
        directions.next().is_none(),
        "both keys are in the golden file"
    );

    // A datagram an installed peer sealed still opens.
    let payload = unhex(&envelope["payload_hex"]);
    let contexts = &LUMEPEER.key_contexts;
    let at_guest =
        Obfuscator::for_guest(contexts, &invite_id).open(&unhex(&envelope["host_to_guest_hex"]));
    assert_eq!(at_guest.unwrap(), payload);
    let at_host =
        Obfuscator::for_host(contexts, &invite_id).open(&unhex(&envelope["guest_to_host_hex"]));
    assert_eq!(at_host.unwrap(), payload);
}

#[test]
fn wire_frozen_keystore_entry_names_and_file_fallback() {
    let golden = golden();
    let keystore = &golden["keystore"];
    let named: Vec<&str> = list(&keystore["entries"])
        .iter()
        .map(|entry| text(&entry["name"]))
        .collect();
    assert_eq!(
        named,
        [
            IDENTITY_ENTRY,
            UNATTENDED_PASSWORD_ENTRY,
            UNATTENDED_ROLE_ENTRY,
            UNATTENDED_TOTP_ENTRY,
            AUDIT_SALT_ENTRY,
        ]
    );
    assert_eq!(IDENTITY_ENTRY, text(&keystore["identity_entry"]));

    let directory = std::env::temp_dir().join(format!(
        "lumepeer-wire-frozen-keystore-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join(text(&keystore["identity_file"]));

    // The identity file an installed build wrote is still read.
    let format = &keystore["file_format"];
    std::fs::write(&path, unhex(&format["blob_hex"])).unwrap();
    let store = FileKeystore::new(
        &lumepeer_net::LUMEPEER,
        &path,
        text(&format["user_secret_utf8"]).as_bytes(),
    );
    let loaded = store.load_identity(IDENTITY_ENTRY).unwrap().unwrap();
    assert_eq!(loaded.to_bytes().to_vec(), unhex(&format["secret_hex"]));

    // Every name is still looked for in the same file.
    for entry in list(&keystore["entries"])
        .iter()
        .chain(list(&keystore["app_entries"]))
    {
        let name = text(&entry["name"]).replace("{host_tag}", "synthetic-host");
        let file = directory.join(text(&entry["file"]));
        let _ = std::fs::remove_file(&file);
        store.store_secret(&name, b"synthetic").unwrap();
        assert!(file.exists(), "{name} is not filed as {}", file.display());
    }
    std::fs::remove_dir_all(&directory).unwrap();
}

/// The platform stores are compiled one per system and reach the real
/// keystore, so the names are checked in the settings, and that each store
/// files under them in the source, on every system.
#[test]
fn wire_frozen_keystore_platform_names() {
    let golden = golden();
    let keystore = &golden["keystore"];
    let names = &LUMEPEER.keystore;
    assert_eq!(names.service, text(&keystore["service"]));
    assert_eq!(names.attribute, text(&keystore["attribute"]));
    assert_eq!(names.item_label("{entry}"), text(&keystore["label"]));

    let app = include_str!("../src/app.rs");
    assert!(
        app.contains("keystore::open(&LUMEPEER.keystore)"),
        "the platform store is not opened under these names"
    );
    let source = include_str!("../src/keystore.rs");
    assert_eq!(
        source.matches("Keystore::new(names),").count(),
        3,
        "every platform store is handed the names"
    );
    assert_eq!(
        source
            .matches("_generic_password(self.names.service, entry")
            .count(),
        3,
        "the Keychain reads, writes and deletes under the service name"
    );
    for declaration in [
        "Entry::new(self.names.service, name)".to_owned(),
        "HashMap::from([(names.attribute, entry)])".to_owned(),
        "&names.item_label(&entry),".to_owned(),
        format!(
            "const CONTENT_TYPE: &str = \"{}\";",
            text(&keystore["content_type"])
        ),
    ] {
        assert!(source.contains(&declaration), "missing: {declaration}");
    }
}

/// Entry names the application adds to the same store.
#[test]
fn wire_frozen_keystore_application_entry_names() {
    let golden = golden();
    for entry in list(&golden["keystore"]["app_entries"]) {
        let source = match text(&entry["defined_in"]) {
            "apps/desktop/src-tauri/src/placement.rs" => {
                include_str!("../../../apps/desktop/src-tauri/src/placement.rs")
            }
            "crates/runtime/src/remembered_password.rs" => {
                include_str!("../../runtime/src/remembered_password.rs")
            }
            "crates/service/src/logon_enroll.rs" => {
                include_str!("../../service/src/logon_enroll.rs")
            }
            other => panic!("no source to check for {other}"),
        };
        let literal = format!("\"{}\"", text(&entry["name"]));
        assert!(source.contains(&literal), "missing: {literal}");
    }
}

#[test]
fn wire_frozen_invite_code_for_every_role() {
    let golden = golden();
    let invite = &golden["invite"];
    assert_eq!(INVITE_CODE_PREFIX, text(&invite["prefix"]));

    let key = SigningKey::from_bytes(&unhex_array(&invite["signing_seed_hex"]));
    let public: [u8; 32] = unhex_array(&invite["host_public_key_hex"]);
    assert_eq!(key.verifying_key().to_bytes(), public);
    let relay: iroh::RelayUrl = text(&invite["relay_url"]).parse().unwrap();
    let ips = list(&invite["ip_addrs"])
        .iter()
        .map(|ip| iroh::TransportAddr::Ip(text(ip).parse().unwrap()));
    let address = iroh::EndpointAddr::from_parts(
        iroh::PublicKey::from_bytes(&public).unwrap(),
        std::iter::once(iroh::TransportAddr::Relay(relay)).chain(ips),
    );
    let issued_at = number(&invite["issued_at"]);

    let mut roles = Vec::new();
    for ticket in list(&invite["tickets"]) {
        let role = match text(&ticket["role"]) {
            "ViewOnly" => Role::ViewOnly,
            "ControlLimited" => Role::ControlLimited,
            "FullControl" => Role::FullControl,
            other => panic!("unknown role {other}"),
        };
        roles.push(role);
        let obfuscated: Option<SocketAddr> = ticket["obfuscated_addr"]
            .as_str()
            .map(|address| address.parse().unwrap());
        let fingerprint = ticket["host_cert_fingerprint_hex"]
            .is_string()
            .then(|| unhex_array(&ticket["host_cert_fingerprint_hex"]));
        let code = text(&ticket["code"]);
        let proof = unhex(&ticket["proof_hex"]);

        // This build writes the same code from the same facts.
        let issued = InviteTicket::issue_with_id(
            &key,
            &address,
            role,
            issued_at,
            unhex_array(&invite["invite_id_hex"]),
            obfuscated,
            fingerprint,
        )
        .unwrap();
        assert_eq!(issued.to_code().unwrap(), code);
        assert_eq!(issued.to_proof().unwrap(), proof);

        // And reads one that was handed out before.
        let read = InviteTicket::from_code(code).unwrap();
        assert_eq!(read, issued);
        assert_eq!(read.protocol_major, 1);
        assert_eq!(read.node_addr, unhex(&invite["node_addr_hex"]));
        assert_eq!(read.expires_at, number(&invite["expires_at"]));
        assert_eq!(read.signature.to_vec(), unhex(&ticket["signature_hex"]));
        read.verify(&key.verifying_key(), issued_at).unwrap();
        assert_eq!(read.verify_issuer().unwrap(), address);
    }
    assert_eq!(
        roles,
        [Role::ViewOnly, Role::ControlLimited, Role::FullControl]
    );
}

#[test]
fn wire_frozen_invite_links() {
    let golden = golden();
    let invite = &golden["invite"];
    let code = text(&invite["tickets"][0]["code"]);
    let expected = InviteTicket::from_code(code).unwrap();

    assert_eq!(INVITE_SCHEME, text(&invite["scheme"]));
    assert_eq!(INVITE_LINK_PREFIX, text(&invite["link_prefix"]));
    assert_eq!(
        invite_link(code),
        format!("{}{code}", text(&invite["link_prefix"]))
    );
    for prefix in list(&invite["accepted_link_prefixes"]) {
        let link = format!("{}{code}", text(prefix));
        assert_eq!(InviteTicket::from_code(&link).unwrap(), expected, "{link}");
    }
}

#[test]
fn wire_frozen_nostr_kind_and_relays() {
    let golden = golden();
    assert_eq!(
        u64::from(lumepeer_net::nostr::SIGNAL_EVENT_KIND),
        number(&golden["nostr_kind"])
    );
    // Two builds meet only on a relay both of them know.
    let relays: Vec<&str> = list(&golden["nostr"]["signal_relays"])
        .iter()
        .map(text)
        .collect();
    assert_eq!(lumepeer_net::nostr::SIGNAL_RELAYS, relays);
}

#[test]
fn wire_frozen_video_datagrams() {
    let golden = golden();
    let video = &golden["video_datagrams"];
    assert_eq!(DATAGRAM_HEADER_BYTES as u64, number(&video["header_bytes"]));
    let cut = |frame: &Value, data: &[u8]| {
        packetise(
            number(&frame["frame"]),
            frame["keyframe"].as_bool().unwrap(),
            number(&frame["timestamp_us"]),
            data,
            usize::try_from(number(&frame["max_datagram"])).unwrap(),
            u32::try_from(number(&frame["parity_permille"])).unwrap(),
        )
        .unwrap()
    };

    for frame in list(&video["frames"]) {
        let data = unhex(&frame["data_hex"]);
        let expected: Vec<Vec<u8>> = list(&frame["datagrams_hex"]).iter().map(unhex).collect();
        assert_eq!(cut(frame, &data), expected, "{}", text(&frame["name"]));

        // An installed host's datagrams, the first data shard lost on the way,
        // still give the frame back.
        let now = Instant::now();
        let mut reassembler = Reassembler::new(number(&frame["frame"]));
        for datagram in expected.iter().skip(1) {
            reassembler.push(datagram, now);
        }
        match reassembler.poll(now).as_slice() {
            [Delivery::Frame { data: whole, .. }] => assert_eq!(whole, &data),
            other => panic!("{}: {other:?}", text(&frame["name"])),
        }
    }

    let large = &video["two_blocks"];
    let data: Vec<u8> = (0..number(&large["data_len"]))
        .map(|i| u8::try_from((i * 7) % 251).unwrap())
        .collect();
    let datagrams = cut(large, &data);
    assert_eq!(datagrams.len() as u64, number(&large["datagram_count"]));
    assert_eq!(
        HEXLOWER.encode(blake3::hash(&datagrams.concat()).as_bytes()),
        text(&large["blake3_of_all_datagrams_hex"])
    );
}
