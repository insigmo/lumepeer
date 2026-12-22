//! What this node knows about waking the machines it has met (ADR 0193).
//!
//! A machine that sleeps cannot say how to wake it, so what it said while it
//! was awake is kept: the network cards it has and the network each was on.
//! The same file answers two questions — how to wake a host on this node's own
//! list, and whether a machine a trusted device asks about is one this node
//! ever met (`lumepeer_core::wake::may_wake`).
//!
//! Kept beside the connection history and in its shape: keyed by the same
//! one-way label, never a `NodeId` (§15), and `None` for the path, or a file
//! that does not read, means an empty list rather than a failed start (§18).

use std::fs;
use std::path::{Path, PathBuf};

use lumepeer_core::constants::{MAX_WAKE_MACHINES, MAX_WAKE_TARGETS};
use lumepeer_core::wake::WakeTarget;
use serde::{Deserialize, Serialize};

/// Name of the file, beside the connection history.
const FILE_NAME: &str = "wake.json";

/// Where the file goes for a node whose connection history is `history`;
/// `None` for one that keeps nothing.
#[must_use]
pub fn beside(history: Option<&Path>) -> Option<PathBuf> {
    history.map(|path| path.with_file_name(FILE_NAME))
}

/// One machine and the network cards it said it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Machine {
    peer_label: String,
    targets: Vec<WakeTarget>,
}

/// The machines this node can name a network card of, most recent first.
#[derive(Debug, Default)]
pub struct WakeStore {
    path: Option<PathBuf>,
    machines: Vec<Machine>,
}

impl WakeStore {
    /// Loads what `path` holds.
    #[must_use]
    pub fn open(path: Option<PathBuf>) -> Self {
        let machines = path
            .as_deref()
            .and_then(|path| match fs::read(path) {
                Ok(bytes) => serde_json::from_slice::<Vec<Machine>>(&bytes)
                    .inspect_err(|error| {
                        tracing::warn!(%error, "the list of machines to wake does not read; starting empty");
                    })
                    .ok(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    tracing::warn!(%error, "cannot read the list of machines to wake");
                    None
                }
            })
            .unwrap_or_default();
        Self { path, machines }
    }

    /// Keeps what `peer_label` said about itself, in place of what it said
    /// before. An empty list says nothing and changes nothing: a machine on a
    /// VPN alone today still wakes through the card it had yesterday.
    pub fn learn(&mut self, peer_label: &str, targets: &[WakeTarget]) {
        let targets: Vec<WakeTarget> = targets
            .iter()
            .filter(|target| target.is_valid())
            .take(MAX_WAKE_TARGETS)
            .copied()
            .collect();
        if targets.is_empty()
            || self
                .machines
                .first()
                .is_some_and(|m| m.peer_label == peer_label && m.targets == targets)
        {
            return;
        }
        self.machines.retain(|m| m.peer_label != peer_label);
        self.machines.insert(
            0,
            Machine {
                peer_label: peer_label.to_owned(),
                targets,
            },
        );
        self.machines.truncate(MAX_WAKE_MACHINES);
        self.save();
    }

    /// The cards of one machine; empty when it never named any.
    #[must_use]
    pub fn targets_of(&self, peer_label: &str) -> &[WakeTarget] {
        self.machines
            .iter()
            .find(|m| m.peer_label == peer_label)
            .map_or(&[], |m| &m.targets)
    }

    /// Every card of every machine this node has met.
    pub fn all(&self) -> impl Iterator<Item = &WakeTarget> {
        self.machines.iter().flat_map(|m| &m.targets)
    }

    /// Drops one machine: the person is done with it.
    pub fn forget(&mut self, peer_label: &str) {
        let before = self.machines.len();
        self.machines.retain(|m| m.peer_label != peer_label);
        if self.machines.len() != before {
            self.save();
        }
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(parent) = path.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            tracing::warn!(%error, "cannot create the directory for the machines to wake");
            return;
        }
        match serde_json::to_vec(&self.machines) {
            Ok(bytes) => {
                if let Err(error) = fs::write(path, bytes) {
                    tracing::warn!(%error, "cannot keep the list of machines to wake");
                }
            }
            Err(error) => tracing::warn!(%error, "cannot serialize the machines to wake"),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed assumption must fail the test")]

    use super::*;

    fn card(last: u8) -> WakeTarget {
        WakeTarget {
            mac: [0x3c, 0x52, 0x82, 0, 0, last],
            addr: [192, 168, 1, last],
            prefix: 24,
        }
    }

    #[test]
    fn what_a_machine_said_survives_a_restart_and_its_next_word_replaces_it() {
        let dir = std::env::temp_dir().join(format!("lumepeer-wake-{}", std::process::id()));
        let path = dir.join(FILE_NAME);
        let _ = fs::remove_dir_all(&dir);

        let mut store = WakeStore::open(Some(path.clone()));
        store.learn("host-a", &[card(1)]);
        store.learn("host-b", &[card(2), card(3)]);
        store.learn("host-a", &[card(4)]);
        // Nothing said is not "I have no cards".
        store.learn("host-a", &[]);

        let store = WakeStore::open(Some(path.clone()));
        assert_eq!(store.targets_of("host-a"), [card(4)]);
        assert_eq!(store.targets_of("host-b"), [card(2), card(3)]);
        assert_eq!(store.targets_of("host-c"), []);
        assert_eq!(store.all().count(), 3);

        fs::write(&path, b"{ not json").unwrap();
        assert_eq!(WakeStore::open(Some(path)).all().count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_forgotten_machine_is_gone_and_the_list_is_bounded() {
        let mut store = WakeStore::open(None);
        for n in 0..=MAX_WAKE_MACHINES {
            store.learn(&format!("host-{n}"), &[card(1)]);
        }
        assert_eq!(store.targets_of("host-0"), []);
        assert_eq!(store.all().count(), MAX_WAKE_MACHINES);
        store.forget("host-1");
        assert_eq!(store.all().count(), MAX_WAKE_MACHINES - 1);

        let group = WakeTarget {
            mac: [0xff; 6],
            ..card(1)
        };
        store.learn("host-x", &[group]);
        assert_eq!(store.targets_of("host-x"), []);
    }
}
