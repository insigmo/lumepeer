//! Whether this machine uses H.265 (ADR 0190).
//!
//! It does not until the person turns it on, with the switch in the settings
//! (ADR 0216). The update channel can say no to that, with the `h265` field of the
//! manifest every client already fetches. The channel can only turn H.265
//! off. `true` there takes its own earlier "off" back and nothing more: it
//! does not turn on what the person turned off, nor put H.265 into a build
//! that has none.
//!
//! Each of the two is a file in the account's directory whose presence is the whole
//! answer, so it holds offline and across restarts, and there is nothing in it
//! to be damaged. A manifest that does not arrive, does not parse or does not
//! name H.265 changes nothing: the last word heard stands.
//!
//! The actor reads the answer when a session begins, on the host for what it
//! offers and on the guest for what it declares, so a session that is running
//! keeps the codec it has.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Says the person turned H.265 on. Off is what a machine starts with since
/// ADR 0216; `h265-off` of the versions before it says nothing any more.
const ON_BY_PERSON_FILE: &str = "h265-on";

/// Says the update channel turned H.265 off.
const OFF_BY_CHANNEL_FILE: &str = "h265-off-by-channel";

/// The manifest field the channel speaks through.
const MANIFEST_FIELD: &str = "h265";

/// Whether this build has H.265 in it at all.
pub const BUILT: bool = cfg!(feature = "h265");

/// What the update manifest says about H.265: `Some(false)` is off,
/// `Some(true)` lifts an earlier off, and `None` — no such field, or one that
/// is not a boolean — says nothing.
#[must_use]
pub fn word_in(manifest: &serde_json::Value) -> Option<bool> {
    manifest.get(MANIFEST_FIELD)?.as_bool()
}

/// What the person and the channel said about H.265, kept on disk.
#[derive(Debug, Default)]
pub struct H265Switch {
    directory: Option<PathBuf>,
    state: Mutex<State>,
}

#[derive(Debug, Default, Clone, Copy)]
struct State {
    on_by_person: bool,
    off_by_channel: bool,
    /// The last word the channel gave, as far as this process knows.
    channel: Option<bool>,
}

impl H265Switch {
    /// The switch kept in `directory`; with `None` it lasts as long as this
    /// process.
    #[must_use]
    pub fn open(directory: Option<PathBuf>) -> Self {
        let said = |file: &str| {
            directory
                .as_ref()
                .is_some_and(|dir| dir.join(file).exists())
        };
        let off_by_channel = said(OFF_BY_CHANNEL_FILE);
        let state = State {
            on_by_person: said(ON_BY_PERSON_FILE),
            off_by_channel,
            channel: off_by_channel.then_some(false),
        };
        Self {
            directory,
            state: Mutex::new(state),
        }
    }

    /// Whether the next session may use H.265.
    #[must_use]
    pub fn in_use(&self) -> bool {
        let state = self.state();
        BUILT && state.on_by_person && !state.off_by_channel
    }

    /// Where the person's own switch stands; off until they turn it on.
    #[must_use]
    pub fn on_by_person(&self) -> bool {
        self.state().on_by_person
    }

    /// Whether the update channel has turned H.265 off.
    #[must_use]
    pub fn off_by_channel(&self) -> bool {
        self.state().off_by_channel
    }

    /// The last word the channel gave, for a client that learns it from its
    /// session host rather than from the channel (ADR 0169 §8).
    #[must_use]
    pub fn channel(&self) -> Option<bool> {
        self.state().channel
    }

    /// The person's switch. `false` when it could not be kept on disk; it
    /// still holds for this run.
    pub fn set_by_person(&self, on: bool) -> bool {
        if let Ok(mut state) = self.state.lock() {
            state.on_by_person = on;
        }
        tracing::info!(on, "H.265 switched in the settings");
        self.keep(ON_BY_PERSON_FILE, on)
    }

    /// Takes in what the channel said; `None` changes nothing.
    pub fn heard(&self, word: Option<bool>) {
        let Some(allowed) = word else {
            return;
        };
        let changed = match self.state.lock() {
            Ok(mut state) => {
                state.channel = Some(allowed);
                let changed = state.off_by_channel == allowed;
                state.off_by_channel = !allowed;
                changed
            }
            Err(_) => return,
        };
        if changed {
            tracing::info!(allowed, "the update channel switched H.265");
            self.keep(OFF_BY_CHANNEL_FILE, !allowed);
        }
    }

    fn state(&self) -> State {
        // A poisoned lock says "off": H.265 is never needed for a picture.
        self.state.lock().map_or(
            State {
                on_by_person: false,
                off_by_channel: true,
                channel: None,
            },
            |state| *state,
        )
    }

    /// Writes or removes `file`; whether the disk now says what was asked.
    fn keep(&self, file: &str, present: bool) -> bool {
        let Some(directory) = &self.directory else {
            return true;
        };
        let kept = write_marker(directory, file, present);
        if let Err(error) = &kept {
            tracing::warn!(%error, file, "the H.265 switch was not kept; it holds until this process ends");
        }
        kept.is_ok()
    }
}

fn write_marker(directory: &Path, file: &str, present: bool) -> std::io::Result<()> {
    let path = directory.join(file);
    if present {
        std::fs::create_dir_all(directory)?;
        return std::fs::write(path, b"");
    }
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A directory of its own, removed when dropped.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("lumepeer-h265-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn manifest(text: &str) -> Option<bool> {
        word_in(&serde_json::from_str(text).unwrap())
    }

    /// Only a boolean `h265` is a word; every manifest published before this
    /// field existed says nothing.
    #[test]
    fn a_manifest_speaks_only_through_a_boolean() {
        assert_eq!(manifest(r#"{"version":"1.0.0","h265":false}"#), Some(false));
        assert_eq!(manifest(r#"{"version":"1.0.0","h265":true}"#), Some(true));
        for silent in [
            r#"{"version":"1.0.0"}"#,
            r#"{"h265":"off"}"#,
            r#"{"h265":null}"#,
            "[]",
        ] {
            assert_eq!(manifest(silent), None, "{silent}");
        }
    }

    /// The channel's "off" outlives the process and every silent or missing
    /// manifest after it, until the channel itself says otherwise.
    #[test]
    fn the_channels_off_is_kept_until_the_channel_lifts_it() {
        let directory = Scratch::new();
        let open = || H265Switch::open(Some(directory.path().to_path_buf()));
        assert!(!open().in_use(), "off until the person turns it on");
        assert!(open().set_by_person(true));
        assert_eq!(open().in_use(), BUILT);

        open().heard(Some(false));
        let restarted = open();
        assert!(restarted.off_by_channel());
        assert!(!restarted.in_use());
        assert_eq!(restarted.channel(), Some(false));
        restarted.heard(None);
        assert!(!open().in_use());

        restarted.heard(Some(true));
        assert!(!open().off_by_channel());
        assert_eq!(open().in_use(), BUILT);
    }

    /// The channel can only turn H.265 off: its "on" leaves the person's own
    /// switch where they put it.
    #[test]
    fn the_channel_cannot_turn_on_what_the_person_turned_off() {
        let directory = Scratch::new();
        let open = || H265Switch::open(Some(directory.path().to_path_buf()));
        assert!(open().set_by_person(false));
        open().heard(Some(false));
        open().heard(Some(true));
        let switch = open();
        assert!(!switch.on_by_person());
        assert!(!switch.in_use());

        assert!(switch.set_by_person(true));
        assert_eq!(open().in_use(), BUILT);
    }

    /// The person's switch cannot undo the channel's "off" either.
    #[test]
    fn the_person_cannot_lift_the_channels_off() {
        let switch = H265Switch::default();
        switch.heard(Some(false));
        assert!(switch.set_by_person(true));
        assert!(!switch.in_use());
    }
}
