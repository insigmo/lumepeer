//! Whether this machine would wake for a magic packet, as its own system
//! settings say (ADR 0193).
//!
//! Read and never written. The setting belongs to a driver or to the system,
//! changing it needs an administrator, and what it opens is a machine anybody
//! on the network can start: that is the person's to decide, so the panel says
//! what stands in the way and where to change it.

use serde::Serialize;

/// What the network cards of this machine say about waking it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CardReadiness {
    /// At least one card wakes the machine for a magic packet.
    Ready,
    /// Every card that says anything says it does not.
    Off,
    /// No card says either way.
    Unknown,
    /// There is no card to wake it through.
    None,
}

/// What stands between this machine and being woken over the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct WakeReadiness {
    /// What the network cards say.
    pub card: CardReadiness,
    /// Windows only: shutting down leaves the machine in the "fast startup"
    /// state, which a magic packet does not end. `false` elsewhere.
    pub fast_startup: bool,
    /// `windows`, `macos` or `linux`: where the setting is differs.
    pub os: &'static str,
}

/// Reads it. Asks the operating system, so not on a loop that must not wait.
pub fn read() -> WakeReadiness {
    let cards = lumepeer_net::wake::own_card_names();
    WakeReadiness {
        card: judge(cards.iter().map(|name| platform::card_wakes(name))),
        fast_startup: platform::fast_startup(),
        os: std::env::consts::OS,
    }
}

/// One verdict out of what each card says.
fn judge(cards: impl Iterator<Item = Option<bool>>) -> CardReadiness {
    let mut verdict = CardReadiness::None;
    for says in cards {
        verdict = match (says, verdict) {
            (Some(true), _) => return CardReadiness::Ready,
            (Some(false), _) | (None, CardReadiness::Off) => CardReadiness::Off,
            (None, _) => CardReadiness::Unknown,
        };
    }
    verdict
}

#[cfg(target_os = "windows")]
mod platform {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};

    /// The driver settings of every network card, one numbered key each.
    const NETWORK_CLASS: &str =
        r"SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}";
    const POWER: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Power";

    /// The card's "Wake on Magic Packet" driver property. `name` is the
    /// adapter's GUID, which is what the driver key calls it too.
    pub fn card_wakes(name: &str) -> Option<bool> {
        let class = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(NETWORK_CLASS, KEY_READ)
            .ok()?;
        let driver = class
            .enum_keys()
            .filter_map(Result::ok)
            .filter_map(|key| class.open_subkey_with_flags(key, KEY_READ).ok())
            .find(|driver| {
                driver
                    .get_value::<String, _>("NetCfgInstanceId")
                    .is_ok_and(|id| id.eq_ignore_ascii_case(name))
            })?;
        let value: String = driver.get_value("*WakeOnMagicPacket").ok()?;
        Some(value.trim() != "0")
    }

    pub fn fast_startup() -> bool {
        RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(POWER, KEY_READ)
            .and_then(|key| key.get_value::<u32, _>("HiberbootEnabled"))
            .is_ok_and(|on| on != 0)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::path::Path;

    /// Whether the kernel lets the card wake the machine. A driver sets this
    /// together with its Wake-on-LAN mode, and unlike the mode it can be read
    /// without the `ethtool` program or a privileged call.
    pub fn card_wakes(name: &str) -> Option<bool> {
        let file = Path::new("/sys/class/net")
            .join(name)
            .join("device/power/wakeup");
        match std::fs::read_to_string(file).ok()?.trim() {
            "enabled" => Some(true),
            "disabled" => Some(false),
            _ => None,
        }
    }

    pub fn fast_startup() -> bool {
        false
    }
}

#[cfg(target_os = "macos")]
mod platform {
    /// "Wake for network access", one setting for every card.
    pub fn card_wakes(_name: &str) -> Option<bool> {
        let out = std::process::Command::new("/usr/bin/pmset")
            .arg("-g")
            .output()
            .ok()?;
        super::womp(&String::from_utf8_lossy(&out.stdout))
    }

    pub fn fast_startup() -> bool {
        false
    }
}

/// The `womp` line of what `pmset -g` prints.
#[cfg(any(target_os = "macos", test))]
fn womp(pmset: &str) -> Option<bool> {
    pmset.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("womp")).then(|| words.next() == Some("1"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_card_that_wakes_is_enough_and_silence_is_not_a_no() {
        let judge = |cards: &[Option<bool>]| judge(cards.iter().copied());
        assert_eq!(judge(&[]), CardReadiness::None);
        assert_eq!(judge(&[None]), CardReadiness::Unknown);
        assert_eq!(judge(&[Some(false), None]), CardReadiness::Off);
        assert_eq!(judge(&[None, Some(false)]), CardReadiness::Off);
        assert_eq!(judge(&[Some(false), Some(true)]), CardReadiness::Ready);
    }

    #[test]
    fn womp_is_read_out_of_the_power_settings() {
        let settings = |womp| {
            format!("System-wide power settings:\nCurrently in use:\n standby 1\n womp {womp}\n")
        };
        assert_eq!(womp(&settings("                 1")), Some(true));
        assert_eq!(womp(&settings("0")), Some(false));
        assert_eq!(womp("Currently in use:\n standby 1\n"), None);
    }

    /// Whatever this machine answers, it answers without failing.
    #[test]
    fn this_machine_can_be_read() {
        let _ = read();
    }
}
