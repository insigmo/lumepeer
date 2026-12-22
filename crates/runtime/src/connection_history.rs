//! Guest-side "hosts I have connected to" list (§21 punch-list item 5, ADR
//! 0015) — not `lumepeer_core::audit`'s §15/§16.1 audit log, which is a
//! separate, later-phase, retention/export-governed security feature keyed by
//! a one-way peer hash.
//!
//! This list belongs to the side that *dialed*. A host learns nothing durable
//! from having been connected to: it decided once, that decision ended with
//! the session, and remembering the guest would only build a record it never
//! asked for. The guest, on the other hand, chose that host on purpose and
//! wants to get back to it, so each row keeps the invite code it used and can
//! replay it — the host still decides again, every time (§2.3).
//!
//! Kept entirely in `apps/desktop/src-tauri` rather than `crates/core`: the
//! TCB stays storage-agnostic, exactly why `crates/core::audit::AuditSink`
//! is a trait rather than a concrete file/database writer.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use lumepeer_core::consent::Role;
use serde::{Deserialize, Serialize};

use crate::network::{PeerDevice, TransportKind};

/// How many remembered hosts the list keeps. Older entries fall off as new
/// ones arrive; this is a convenience list, not the audit trail, so a bound
/// this small is fine.
const MAX_ENTRIES: usize = 50;

/// One host this node has connected to, and how to get back to it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Pseudonymized host label — never a raw `NodeId` (§15). Unlike the
    /// per-run labels `session_status` hands out, this one is stable across
    /// restarts, which is the whole point of a remembered-hosts list.
    pub peer_label: String,
    /// Role the host last granted.
    pub role: Role,
    /// Unix seconds this row was last written — a connect or a disconnect,
    /// whichever happened most recently (docs/bugs/03-connection-list.md,
    /// task 4). Named for what it actually means now that a row is written
    /// at connect time as well as at disconnect: a value from a session still
    /// in progress is not an "end" and calling it one would be a lie the
    /// sidebar tells. `#[serde(alias)]` keeps a history file written before
    /// this rename loading correctly.
    #[serde(alias = "ended_at")]
    pub last_seen_at: u64,
    /// Invite code this node used to reach the host, replayed when the row is
    /// clicked. Stays in the Rust side: the webview asks to reconnect by label
    /// and never receives the code back (§13).
    #[serde(default)]
    pub code: String,
    /// Transport the last session with this host was carried over, when one is
    /// known (gap-tasks/23 task 1; ADR 0083).
    ///
    /// The next dial to this host tries it first. `#[serde(default)]` because
    /// a file written before this field existed has no answer, which is the
    /// same "nothing to go on" a host nobody has dialed yet presents.
    #[serde(default)]
    pub transport: Option<TransportKind>,
    /// Direct addresses the last session with this host was actually reached
    /// at, newest first (ADR 0093).
    ///
    /// Not where the host *says* it is — the invite code already carries that
    /// — but where it answered from, read off the live connection's own paths.
    /// The next dial offers them to iroh beside the ticket's, which is what
    /// gets back to a host whose published record has gone stale: a discovery
    /// answer can be minutes old or, when a publish failed, a whole run old,
    /// while a NAT binding that was carrying packets a moment ago is usually
    /// still open.
    ///
    /// Stored as strings so a value this build cannot parse is dropped rather
    /// than failing the whole file to load, the same way every other field
    /// here degrades. Empty for a row written before this existed, which reads
    /// as "nothing remembered" — the behaviour of every earlier build.
    #[serde(default)]
    pub addrs: Vec<String>,
    /// Whether a device password is remembered for this host (§8; ADR 0033).
    ///
    /// `#[serde(skip)]` on purpose: the OS keystore is the only thing that
    /// knows, and duplicating the answer into this file would let the two
    /// disagree after a keystore edit this app never saw. The actor fills it
    /// in when it answers `ActorCommand::History`; a row read off disk always
    /// starts `false`.
    #[serde(skip)]
    pub has_password: bool,
    /// Whether that host answered the last time this node reached for it:
    /// a presence check, or a connect (ADR 0127). `None` until something has
    /// asked.
    ///
    /// `#[serde(skip)]` like `has_password`: it is a fact about this run's
    /// network, and one read back after a restart would claim a machine is on
    /// because it was on yesterday. The actor fills it in when it answers
    /// `ActorCommand::History`.
    #[serde(skip)]
    pub online: Option<bool>,
    /// Whether this node knows a network card to wake that host through
    /// (ADR 0193). `#[serde(skip)]` like `has_password`: `crate::wake_store`
    /// is what knows, and the actor fills it in.
    #[serde(skip)]
    pub can_wake: bool,
    /// Whether this node may raise a **new** session with that host by itself
    /// after the link goes away — a machine restarting, most of the time
    /// (ADR 0084).
    ///
    /// Persisted, unlike `has_password`, because it is the only record of a
    /// decision the user made: nothing about connecting, being granted a role
    /// or saving a password sets it, exactly as `AddressBook`'s own trust flag
    /// is never earned by connecting (ADR 0034). It is one half of the
    /// precondition — the other half is a device password this node actually
    /// remembers, which the keystore answers — because an automatic retry that
    /// ends in a password prompt nobody is there to type is a retry loop, not
    /// a reconnection.
    ///
    /// It widens nothing. The session it eventually reaches is an ordinary
    /// one, decided by the host from scratch (§2.3): what this permits is the
    /// *asking*, on this side, without a human pressing the button.
    #[serde(default)]
    pub trusted: bool,
    /// What the host said its machine is, the last time it admitted this node
    /// (ADR 0121).
    ///
    /// Shown instead of the label, never used in its place: every command
    /// still names the host by `peer_label`. `None` for a host too old to say
    /// and for a row written before this existed, which is what
    /// `#[serde(default)]` reads a missing field as.
    #[serde(default)]
    pub device: Option<PeerDevice>,
}

/// In-memory list backed by a best-effort-persisted JSON file.
#[derive(Debug, Default)]
pub struct ConnectionHistory {
    path: Option<PathBuf>,
    /// Newest first.
    entries: Vec<HistoryEntry>,
}

impl ConnectionHistory {
    /// Loads existing history from `path`. `path` is `None` in tests and
    /// whenever the app data directory cannot be resolved: the feature
    /// degrades to in-memory-only for that run rather than failing startup
    /// (§18's "degrade, never fail" spirit).
    #[must_use]
    pub fn open(path: Option<PathBuf>) -> Self {
        let entries = path.as_deref().map(Self::load).unwrap_or_default();
        Self { path, entries }
    }

    fn load(path: &Path) -> Vec<HistoryEntry> {
        let Ok(bytes) = fs::read(path) else {
            // Missing on first run, or the directory doesn't exist yet;
            // either way there is nothing to recover.
            return Vec::new();
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            tracing::warn!(
                %error,
                path = %path.display(),
                "connection history file is unreadable; starting fresh"
            );
            Vec::new()
        })
    }

    /// Every remembered host, most recently connected first.
    #[must_use]
    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    /// Invite code remembered for `peer_label`, if that host is still listed.
    #[must_use]
    pub fn code_of(&self, peer_label: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| entry.peer_label == peer_label)
            .map(|entry| entry.code.as_str())
    }

    /// Transport remembered for `peer_label`, if that host is still listed and
    /// a session with it ever said which one carried it (gap-tasks/23 task 1).
    #[must_use]
    pub fn transport_of(&self, peer_label: &str) -> Option<TransportKind> {
        self.entries
            .iter()
            .find(|entry| entry.peer_label == peer_label)
            .and_then(|entry| entry.transport)
    }

    /// Addresses remembered for `peer_label`, newest first — empty for a host
    /// that is not listed or whose sessions never reported one (ADR 0093).
    #[must_use]
    pub fn addrs_of(&self, peer_label: &str) -> Vec<String> {
        self.entries
            .iter()
            .find(|entry| entry.peer_label == peer_label)
            .map(|entry| entry.addrs.clone())
            .unwrap_or_default()
    }

    /// Records one host visit — at connect time or at disconnect, both call
    /// this — and persists the list.
    ///
    /// One row per host, not per session: this is a list of places to go back
    /// to, so connecting to the same host ten times leaves one row that moves
    /// to the front, carrying the code and role of the most recent visit.
    ///
    /// `trusted` is the one field a visit does **not** rewrite. Rebuilding the
    /// row on every connect and disconnect would otherwise clear a decision
    /// the user made deliberately, which is the rule `AddressBook::upsert`
    /// already follows for the flag on its own side (ADR 0034): saving a
    /// device and trusting it are separate operations, and the ordinary one
    /// must never be able to move the other.
    ///
    /// `transport` is `None` when the caller cannot say which one carried the
    /// session — a visit recorded after the dialer has already been dropped,
    /// say. That leaves the remembered transport alone rather than forgetting
    /// it: the next dial would otherwise lose what worked last time to a
    /// bookkeeping detail of when the row happened to be written
    /// (gap-tasks/23 task 1).
    pub fn record(
        &mut self,
        peer_label: String,
        role: Role,
        code: String,
        transport: Option<TransportKind>,
        addrs: Vec<String>,
    ) {
        let last_seen_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let trusted = self.is_trusted(&peer_label);
        let transport = transport.or_else(|| self.transport_of(&peer_label));
        // Same rule as `transport`: nothing to say leaves what is remembered
        // alone. A visit recorded after the connection has already been
        // dropped knows no addresses, and forgetting the ones that worked over
        // a bookkeeping detail of when the row happened to be written is
        // exactly the case this list exists to survive.
        let addrs = if addrs.is_empty() {
            self.addrs_of(&peer_label)
        } else {
            addrs
        };
        // A visit says nothing about the machine's name — the host says that
        // itself, through `set_device` — so the one the row has stays.
        let device = self
            .entries
            .iter()
            .find(|entry| entry.peer_label == peer_label)
            .and_then(|entry| entry.device.clone());
        self.entries.retain(|entry| entry.peer_label != peer_label);
        self.entries.insert(
            0,
            HistoryEntry {
                peer_label,
                role,
                last_seen_at,
                code,
                transport,
                addrs,
                // Answered by the keystore when the actor reads the list, not
                // by whatever wrote this row.
                has_password: false,
                // Answered by the actor from this run's own evidence, for the
                // same reason.
                online: None,
                can_wake: false,
                trusted,
                device,
            },
        );
        self.entries.truncate(MAX_ENTRIES);
        self.save();
    }

    /// Writes what the host behind `peer_label` said its machine is
    /// (ADR 0121), and persists the list when that changed anything.
    ///
    /// Nothing is created, for the reason [`Self::remember_addrs`] gives: a
    /// name for a host that is not in the list has no row to belong to.
    /// Returns whether a row was there to write to.
    pub fn set_device(&mut self, peer_label: &str, device: PeerDevice) -> bool {
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.peer_label == peer_label)
        else {
            return false;
        };
        if entry.device.as_ref() != Some(&device) {
            entry.device = Some(device);
            self.save();
        }
        true
    }

    /// Replaces the addresses remembered for `peer_label` with what a
    /// background lookup just found (ADR 0099).
    ///
    /// Replaces rather than merges, and that is the point: this is the answer
    /// to "where is that host *now*", and keeping last week's answer beside it
    /// would put an address on the next dial that is known to be out of date.
    /// What a live session reported is written by [`Self::record`] and wins
    /// the same way — whichever of the two spoke most recently is the one
    /// worth dialing.
    ///
    /// Nothing is created: a lookup for a host that has since been forgotten
    /// has nowhere to land, and inventing a row for it would put a host back
    /// in a list the user cleared it out of.
    ///
    /// Returns whether a row was there to write to, and `false` for an empty
    /// answer — a lookup that found nothing has learnt nothing, and must not
    /// be allowed to erase addresses that were working.
    pub fn remember_addrs(&mut self, peer_label: &str, addrs: Vec<String>) -> bool {
        if addrs.is_empty() {
            return false;
        }
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.peer_label == peer_label)
        else {
            return false;
        };
        if entry.addrs == addrs {
            return false;
        }
        entry.addrs = addrs;
        self.save();
        true
    }

    /// Whether `peer_label` is a host this node may dial again on its own
    /// (ADR 0084). A host that is not listed is not trusted, like every other
    /// deny-by-default answer here.
    #[must_use]
    pub fn is_trusted(&self, peer_label: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.peer_label == peer_label && entry.trusted)
    }

    /// Marks `peer_label` as a host this node may dial again on its own, or
    /// takes the mark away (ADR 0084).
    ///
    /// Returns whether a row was there to change, so the caller can tell a
    /// real decision from one aimed at a host that has since been forgotten.
    /// Nothing is created: trusting a host that is not in the list would be
    /// trusting a machine this node has never reached.
    pub fn set_trusted(&mut self, peer_label: &str, trusted: bool) -> bool {
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.peer_label == peer_label)
        else {
            return false;
        };
        if entry.trusted == trusted {
            return true;
        }
        entry.trusted = trusted;
        self.save();
        true
    }

    /// Removes the row for `peer_label`, if there is one, and persists the
    /// list (docs/bugs/03-connection-list.md, task 5).
    ///
    /// Returns whether a row was actually removed, so the caller can tell a
    /// real deletion from a no-op on a label that was never there.
    pub fn remove(&mut self, peer_label: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.peer_label != peer_label);
        let removed = self.entries.len() != before;
        if removed {
            self.save();
        }
        removed
    }

    /// Takes in rows this list was kept in somewhere else — the admin tree a
    /// Windows session host serves from, before the client kept its guest
    /// stores in the profile (ADR 0169 §3) — and persists the list.
    ///
    /// A host already listed here keeps its own row: it is the one this
    /// client has been using, trust flag and all. The rest join it in order
    /// of when they were last seen, newest first, within the list's bound.
    ///
    /// Returns whether the list is on disk with them: `false` with no path to
    /// keep it at, or for a write that did not land. The caller must then not
    /// let the other copy go.
    pub fn adopt(&mut self, rows: Vec<HistoryEntry>) -> bool {
        let Some(path) = self.path.clone() else {
            return false;
        };
        let before = self.entries.len();
        for row in rows {
            if !self
                .entries
                .iter()
                .any(|entry| entry.peer_label == row.peer_label)
            {
                self.entries.push(row);
            }
        }
        if self.entries.len() == before {
            return true;
        }
        self.entries
            .sort_by_key(|entry| std::cmp::Reverse(entry.last_seen_at));
        self.entries.truncate(MAX_ENTRIES);
        self.save();
        Self::load(&path).len() == self.entries.len()
    }

    /// Best-effort: a write failure here must never take the session down
    /// with it, only leave the sidebar's history stale until the next
    /// successful save.
    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(parent) = path.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            tracing::warn!(%error, "cannot create the connection history directory");
            return;
        }
        match serde_json::to_vec(&self.entries) {
            Ok(bytes) => {
                if let Err(error) = fs::write(path, bytes) {
                    tracing::warn!(%error, "cannot persist connection history");
                }
            }
            Err(error) => tracing::warn!(%error, "cannot serialize connection history"),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_history_with_no_path_stays_in_memory_only() {
        let mut history = ConnectionHistory::open(None);
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            Vec::new(),
        );
        assert_eq!(history.entries().len(), 1);
    }

    /// ADR 0093: the addresses a session was actually carried over are kept
    /// with the row, so the next dial has somewhere to go when discovery
    /// answers with a stale record.
    #[test]
    fn a_visit_remembers_where_the_host_answered_from() {
        let mut history = ConnectionHistory::open(None);
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            vec!["85.173.126.211:21966".to_owned()],
        );
        assert_eq!(history.addrs_of("host-ab12"), vec!["85.173.126.211:21966"]);
    }

    /// The disconnect write happens after the connection is gone and has no
    /// addresses to report. Treating that as "forget them" would throw away
    /// what the connect-time write learned, which is the whole point of
    /// keeping them.
    #[test]
    fn a_visit_with_nothing_to_report_keeps_the_addresses_already_known() {
        let mut history = ConnectionHistory::open(None);
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            vec!["85.173.126.211:21966".to_owned()],
        );
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            Vec::new(),
        );
        assert_eq!(history.addrs_of("host-ab12"), vec!["85.173.126.211:21966"]);
    }

    /// ADR 0099: a background lookup writes where the host is *now* over the
    /// row it belongs to, so the next dial starts from a fresh address rather
    /// than the one the last session happened to end on.
    #[test]
    fn a_background_lookup_replaces_the_addresses_of_a_saved_host() {
        let mut history = ConnectionHistory::open(None);
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            vec!["85.173.126.211:21966".to_owned()],
        );
        assert!(history.remember_addrs("host-ab12", vec!["203.0.113.9:4433".to_owned()]));
        assert_eq!(history.addrs_of("host-ab12"), vec!["203.0.113.9:4433"]);

        // A lookup that found nothing has learnt nothing, and must not be able
        // to erase an address that was working.
        assert!(!history.remember_addrs("host-ab12", Vec::new()));
        assert_eq!(history.addrs_of("host-ab12"), vec!["203.0.113.9:4433"]);

        // The same answer twice is not a write: the file is only rewritten
        // when the host actually moved.
        assert!(!history.remember_addrs("host-ab12", vec!["203.0.113.9:4433".to_owned()]));

        // A host the user has removed from the list stays removed. A lookup
        // must never be able to put one back.
        assert!(!history.remember_addrs("host-never-seen", vec!["203.0.113.9:4433".to_owned()]));
        assert_eq!(history.entries().len(), 1);
    }

    /// A newer session that did reach the host somewhere else replaces them:
    /// this is a memory of the last route, not a growing list of every one.
    #[test]
    fn a_later_visit_replaces_the_addresses_with_its_own() {
        let mut history = ConnectionHistory::open(None);
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            vec!["85.173.126.211:21966".to_owned()],
        );
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            vec!["176.208.57.14:9415".to_owned()],
        );
        assert_eq!(history.addrs_of("host-ab12"), vec!["176.208.57.14:9415"]);
    }

    /// A host nobody has reached has nothing to offer a dial, and says so
    /// rather than making something up.
    #[test]
    fn an_unknown_host_remembers_no_addresses() {
        let history = ConnectionHistory::open(None);
        assert!(history.addrs_of("host-nobody").is_empty());
    }

    #[test]
    fn newest_entries_come_first_and_old_ones_fall_off_the_cap() {
        let mut history = ConnectionHistory::open(None);
        for n in 0..MAX_ENTRIES + 5 {
            history.record(
                format!("host-{n}"),
                Role::ViewOnly,
                format!("code-{n}"),
                None,
                Vec::new(),
            );
        }
        assert_eq!(history.entries().len(), MAX_ENTRIES);
        assert_eq!(
            history.entries()[0].peer_label,
            format!("host-{}", MAX_ENTRIES + 4)
        );
    }

    /// A list of places to go back to, not a session log: reconnecting to the
    /// same host must not grow a second row, and the row that stays has to
    /// carry the code of the most recent visit or the reconnect replays a
    /// stale invite.
    #[test]
    fn connecting_to_the_same_host_twice_keeps_one_row_with_the_newer_code() {
        let mut history = ConnectionHistory::open(None);
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            Vec::new(),
        );
        history.record(
            "host-cd34".to_owned(),
            Role::ViewOnly,
            "code-2".to_owned(),
            None,
            Vec::new(),
        );
        history.record(
            "host-ab12".to_owned(),
            Role::FullControl,
            "code-3".to_owned(),
            None,
            Vec::new(),
        );

        assert_eq!(history.entries().len(), 2);
        assert_eq!(history.entries()[0].peer_label, "host-ab12");
        assert_eq!(history.entries()[0].role, Role::FullControl);
        assert_eq!(history.code_of("host-ab12"), Some("code-3"));
        assert_eq!(history.code_of("host-zz99"), None);
    }

    /// docs/bugs/03-connection-list.md, task 5.
    #[test]
    fn removing_a_row_drops_it_and_leaves_the_rest_alone() {
        let mut history = ConnectionHistory::open(None);
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            Vec::new(),
        );
        history.record(
            "host-cd34".to_owned(),
            Role::ViewOnly,
            "code-2".to_owned(),
            None,
            Vec::new(),
        );

        assert!(history.remove("host-ab12"));
        assert_eq!(history.entries().len(), 1);
        assert_eq!(history.entries()[0].peer_label, "host-cd34");
        assert_eq!(history.code_of("host-ab12"), None);
    }

    /// ADR 0084: trusting a host is a decision, so an ordinary visit must not
    /// clear it and a host nobody trusted must not acquire it by connecting.
    #[test]
    fn trust_is_a_separate_decision_that_survives_the_next_visit() {
        let mut history = ConnectionHistory::open(None);
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            Vec::new(),
        );
        assert!(!history.is_trusted("host-ab12"));

        assert!(history.set_trusted("host-ab12", true));
        assert!(history.is_trusted("host-ab12"));

        // A second visit rewrites the row; the decision stays.
        history.record(
            "host-ab12".to_owned(),
            Role::FullControl,
            "code-2".to_owned(),
            None,
            Vec::new(),
        );
        assert!(history.is_trusted("host-ab12"));
        assert_eq!(history.code_of("host-ab12"), Some("code-2"));

        assert!(history.set_trusted("host-ab12", false));
        assert!(!history.is_trusted("host-ab12"));
    }

    /// A host that was never dialed cannot be trusted: there would be nothing
    /// to dial, and a row invented here would claim a visit that never was.
    #[test]
    fn trusting_a_host_that_is_not_listed_creates_nothing() {
        let mut history = ConnectionHistory::open(None);
        assert!(!history.set_trusted("host-never-connected", true));
        assert!(history.entries().is_empty());
        assert!(!history.is_trusted("host-never-connected"));
    }

    /// The flag has to outlive the process, or "reconnect by itself" would
    /// only ever work until the next restart of *this* machine.
    #[test]
    fn trust_persists_across_a_reload() {
        let dir =
            std::env::temp_dir().join(format!("lumepeer-history-trust-{}", std::process::id()));
        let path = dir.join("connection_history.json");

        let mut history = ConnectionHistory::open(Some(path.clone()));
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            Vec::new(),
        );
        history.record(
            "host-cd34".to_owned(),
            Role::ViewOnly,
            "code-2".to_owned(),
            None,
            Vec::new(),
        );
        assert!(history.set_trusted("host-ab12", true));

        let reloaded = ConnectionHistory::open(Some(path));
        assert!(reloaded.is_trusted("host-ab12"));
        assert!(!reloaded.is_trusted("host-cd34"));

        let _ = fs::remove_dir_all(dir);
    }

    /// A history file written before this flag existed loads with nobody
    /// trusted, which is the safe reading of a file that cannot say.
    #[test]
    fn a_history_file_from_before_the_trust_flag_trusts_nobody() {
        let dir =
            std::env::temp_dir().join(format!("lumepeer-history-untrust-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("connection_history.json");
        fs::write(
            &path,
            br#"[{"peer_label":"host-ab12","role":"ViewOnly","last_seen_at":1234,"code":"code-1"}]"#,
        )
        .unwrap();

        let history = ConnectionHistory::open(Some(path));
        assert_eq!(history.entries().len(), 1);
        assert!(!history.is_trusted("host-ab12"));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn removing_a_label_that_was_never_there_changes_nothing() {
        let mut history = ConnectionHistory::open(None);
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            Vec::new(),
        );

        assert!(!history.remove("host-never-connected"));
        assert_eq!(history.entries().len(), 1);
    }

    #[test]
    fn a_removal_persists_across_a_reload() {
        let dir =
            std::env::temp_dir().join(format!("lumepeer-history-remove-{}", std::process::id()));
        let path = dir.join("connection_history.json");

        let mut history = ConnectionHistory::open(Some(path.clone()));
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            Vec::new(),
        );
        history.record(
            "host-cd34".to_owned(),
            Role::ViewOnly,
            "code-2".to_owned(),
            None,
            Vec::new(),
        );
        assert!(history.remove("host-ab12"));

        let reloaded = ConnectionHistory::open(Some(path));
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(reloaded.entries()[0].peer_label, "host-cd34");

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_saved_history_reloads_from_disk() {
        let dir =
            std::env::temp_dir().join(format!("lumepeer-history-test-{}", std::process::id()));
        let path = dir.join("connection_history.json");

        let mut history = ConnectionHistory::open(Some(path.clone()));
        history.record(
            "host-ab12".to_owned(),
            Role::FullControl,
            "code-1".to_owned(),
            None,
            Vec::new(),
        );
        history.record(
            "host-cd34".to_owned(),
            Role::ViewOnly,
            "code-2".to_owned(),
            None,
            Vec::new(),
        );

        let reloaded = ConnectionHistory::open(Some(path));
        assert_eq!(reloaded.entries().len(), 2);
        assert_eq!(reloaded.entries()[0].peer_label, "host-cd34");
        assert_eq!(reloaded.entries()[1].role, Role::FullControl);
        // The code has to survive the round trip, or a remembered host is only
        // a label and the row cannot dial anything.
        assert_eq!(reloaded.code_of("host-ab12"), Some("code-1"));

        let _ = fs::remove_dir_all(dir);
    }

    /// gap-tasks/23 task 1: the transport that actually worked is what the next
    /// dial to this host tries first, so it has to survive a restart.
    #[test]
    fn the_transport_of_the_last_visit_is_remembered_across_a_reload() {
        let dir =
            std::env::temp_dir().join(format!("lumepeer-history-transport-{}", std::process::id()));
        let path = dir.join("connection_history.json");

        let mut history = ConnectionHistory::open(Some(path.clone()));
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            Some(TransportKind::Obfuscated),
            Vec::new(),
        );

        let reloaded = ConnectionHistory::open(Some(path));
        assert_eq!(
            reloaded.transport_of("host-ab12"),
            Some(TransportKind::Obfuscated)
        );
        // A host nobody has dialed has nothing to remember, which is what puts
        // the next dial on the default order rather than on a guess.
        assert_eq!(reloaded.transport_of("host-never-connected"), None);

        let _ = fs::remove_dir_all(dir);
    }

    /// gap-tasks/23 task 1: a row is written twice per session — once when the
    /// grant lands and once when it ends — and the second write can happen
    /// after the dialer has already gone. That must not erase what worked.
    #[test]
    fn a_visit_that_cannot_name_its_transport_keeps_the_remembered_one() {
        let mut history = ConnectionHistory::open(None);
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            Some(TransportKind::Obfuscated),
            Vec::new(),
        );
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            None,
            Vec::new(),
        );

        assert_eq!(history.entries().len(), 1);
        assert_eq!(
            history.transport_of("host-ab12"),
            Some(TransportKind::Obfuscated)
        );
        // A later visit that *can* name one still replaces it: the memory is
        // of the most recent session that said anything, not the first.
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-1".to_owned(),
            Some(TransportKind::Iroh),
            Vec::new(),
        );
        assert_eq!(history.transport_of("host-ab12"), Some(TransportKind::Iroh));
    }

    #[test]
    fn a_corrupt_history_file_is_treated_as_empty_rather_than_failing() {
        let dir =
            std::env::temp_dir().join(format!("lumepeer-history-corrupt-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("connection_history.json");
        fs::write(&path, b"not json").unwrap();

        let history = ConnectionHistory::open(Some(path));
        assert!(history.entries().is_empty());

        let _ = fs::remove_dir_all(dir);
    }

    /// docs/bugs/03-connection-list.md, task 4: `ended_at` became
    /// `last_seen_at`, but a history file an older build already wrote still
    /// has the old key, and must not be discarded.
    #[test]
    fn a_history_file_from_before_the_rename_still_loads() {
        let dir =
            std::env::temp_dir().join(format!("lumepeer-history-old-key-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("connection_history.json");
        fs::write(
            &path,
            br#"[{"peer_label":"host-ab12","role":"ViewOnly","ended_at":1234,"code":"code-1"}]"#,
        )
        .unwrap();

        let history = ConnectionHistory::open(Some(path));
        assert_eq!(history.entries().len(), 1);
        assert_eq!(history.entries()[0].last_seen_at, 1234);
        assert_eq!(history.code_of("host-ab12"), Some("code-1"));
        // Written before hosts named themselves (ADR 0121): no name, not an
        // unreadable file.
        assert_eq!(history.entries()[0].device, None);

        let _ = fs::remove_dir_all(dir);
    }

    /// ADR 0121: the host's name is the host's to say. A visit, at connect or
    /// at disconnect, leaves it alone, it outlives a restart, and it lands on
    /// no row that is not already there.
    #[test]
    fn a_host_name_survives_visits_and_restarts_and_invents_no_row() {
        let dir =
            std::env::temp_dir().join(format!("lumepeer-history-device-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("connection_history.json");
        let beta = PeerDevice {
            name: "BETA-PC".to_owned(),
            os: Some("windows".to_owned()),
        };

        let mut history = ConnectionHistory::open(Some(path.clone()));
        assert!(!history.set_device("host-ab12", beta.clone()));
        assert!(history.entries().is_empty());

        history.record(
            "host-ab12".to_owned(),
            Role::FullControl,
            "code-1".to_owned(),
            None,
            Vec::new(),
        );
        assert!(history.set_device("host-ab12", beta.clone()));
        history.record(
            "host-ab12".to_owned(),
            Role::ViewOnly,
            "code-2".to_owned(),
            None,
            Vec::new(),
        );
        assert_eq!(history.entries()[0].device.as_ref(), Some(&beta));

        let reopened = ConnectionHistory::open(Some(path));
        assert_eq!(reopened.entries()[0].device.as_ref(), Some(&beta));

        let _ = fs::remove_dir_all(dir);
    }

    /// ADR 0169 §3: rows kept elsewhere join the list newest first, a host
    /// already listed keeps its own row, and the result is on disk — with no
    /// path to keep it at, nothing is said to be kept.
    #[test]
    fn adopted_rows_join_the_list_and_never_replace_a_row_here() {
        let dir =
            std::env::temp_dir().join(format!("lumepeer-history-adopt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("connection_history.json");
        let row = |label: &str, code: &str, last_seen_at: u64, trusted: bool| HistoryEntry {
            peer_label: label.to_owned(),
            role: Role::ViewOnly,
            last_seen_at,
            code: code.to_owned(),
            transport: None,
            addrs: Vec::new(),
            has_password: false,
            online: None,
            can_wake: false,
            trusted,
            device: None,
        };

        let mut history = ConnectionHistory::open(Some(path.clone()));
        history.record(
            "host-here".to_owned(),
            Role::FullControl,
            "code-here".to_owned(),
            None,
            Vec::new(),
        );
        assert!(history.adopt(vec![
            row("host-old", "code-old", 10, true),
            row("host-here", "code-elsewhere", u64::MAX, false),
            row("host-older", "code-older", 5, false),
        ]));

        let reopened = ConnectionHistory::open(Some(path));
        let labels: Vec<&str> = reopened
            .entries()
            .iter()
            .map(|entry| entry.peer_label.as_str())
            .collect();
        assert_eq!(labels, ["host-here", "host-old", "host-older"]);
        assert_eq!(reopened.code_of("host-here"), Some("code-here"));
        assert!(
            reopened.is_trusted("host-old"),
            "the user's decision travels"
        );

        assert!(!ConnectionHistory::open(None).adopt(vec![row("h", "c", 1, false)]));
        let _ = fs::remove_dir_all(dir);
    }
}
