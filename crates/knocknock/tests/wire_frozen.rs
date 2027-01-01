//! What products already installed store through this crate, where only its
//! source can show it. `golden/wire.json` records the values and is not edited
//! to make a test pass.

#![cfg(not(target_family = "wasm"))]
#![allow(clippy::unwrap_used)]

use serde_json::Value;

/// The platform stores are compiled one per system and reach the real
/// keystore, so that each of them files secrets under the names it is handed
/// is checked in the source, on every system.
#[test]
fn wire_frozen_keystore_platform_stores() {
    let golden: Value = serde_json::from_str(include_str!("../golden/wire.json")).unwrap();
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
            golden["keystore"]["content_type"].as_str().unwrap()
        ),
    ] {
        assert!(source.contains(&declaration), "missing: {declaration}");
    }
}
