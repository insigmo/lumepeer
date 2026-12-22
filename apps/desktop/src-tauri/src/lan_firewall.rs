//! The Windows Firewall rule of the LAN/VPN-only mode (ADR 0195).
//!
//! In the public mode a guest and this host learn each other's addresses from
//! a relay and both send first, so the firewall takes the guest's packets for
//! answers. In the LAN/VPN-only mode there is nobody to introduce them: the
//! guest's first packet arrives unasked, and Windows drops it. A host that
//! runs as a service gets no question about it on screen either, so the
//! session host, which may, adds the one rule this mode needs and takes it
//! away with the mode.
//!
//! The rule is as narrow as the mode: this program, UDP, and only from the
//! ranges [`lumepeer_net::lan::is_lan_ip`] calls local.

use std::os::windows::process::CommandExt as _;
use std::path::PathBuf;

/// The rule's name; the uninstaller deletes it under the same one
/// (`installer-hooks.nsh`).
const RULE_NAME: &str = "Lumepeer (LAN and VPN only)";

/// Where a guest may come from: [`lumepeer_net::lan::is_lan_ip`], in the form
/// the firewall takes, without this machine itself, which it never filters.
const FROM: &str = "10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,100.64.0.0/10,169.254.0.0/16,\
                    fc00::/7,fe80::/10";

/// `CREATE_NO_WINDOW`: `netsh` is a console program.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Lets guests on the local network and VPNs in, or stops doing so. Blocks;
/// what fails is logged, and a host that could not add the rule still answers
/// guests the firewall lets through for another reason.
pub fn allow(lan_only: bool) {
    // Deleted first either way, so there is never a second copy of it.
    let _ = netsh(&["delete", "rule", &format!("name={RULE_NAME}")]);
    if !lan_only {
        return;
    }
    let Ok(program) = std::env::current_exe() else {
        tracing::warn!("cannot name this program to the firewall");
        return;
    };
    let added = netsh(&[
        "add",
        "rule",
        &format!("name={RULE_NAME}"),
        "dir=in",
        "action=allow",
        "protocol=UDP",
        &format!("program={}", program.display()),
        &format!("remoteip={FROM}"),
    ]);
    if added {
        tracing::info!("the firewall lets guests on the local network and VPNs in");
    } else {
        tracing::warn!("cannot add the firewall rule: guests on the LAN may not get through");
    }
}

fn netsh(rule: &[&str]) -> bool {
    let root = std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from);
    std::process::Command::new(root.join("System32").join("netsh.exe"))
        .args(["advfirewall", "firewall"])
        .args(rule)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|output| output.status.success())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed assumption must fail the test")]

    use super::*;

    /// The rule and the mode agree on what "local" is, at both ends of every
    /// range.
    #[test]
    fn the_rule_covers_only_what_the_mode_calls_local() {
        for range in FROM.split(',') {
            let (first, prefix) = range.split_once('/').unwrap();
            let first: std::net::IpAddr = first.parse().unwrap();
            let prefix: u32 = prefix.parse().unwrap();
            let last: std::net::IpAddr = match first {
                std::net::IpAddr::V4(ip) => {
                    std::net::Ipv4Addr::from_bits(ip.to_bits() | (u32::MAX >> prefix)).into()
                }
                std::net::IpAddr::V6(ip) => {
                    std::net::Ipv6Addr::from_bits(ip.to_bits() | (u128::MAX >> prefix)).into()
                }
            };
            assert!(lumepeer_net::lan::is_lan_ip(first), "{range}");
            assert!(lumepeer_net::lan::is_lan_ip(last), "{range}");
        }
    }
}
