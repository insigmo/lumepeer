//! Which addresses the LAN/VPN-only mode may reach (ADR 0195).
//!
//! The list is of address ranges nobody on the public internet can own: what
//! a home or office network hands out, what a VPN gives its members, and this
//! machine itself. It is a fixed list rather than "whatever a local interface
//! is on", so that a machine with a public address of its own does not turn
//! its provider's network into a LAN.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Whether `ip` is inside a local network or a VPN.
///
/// Private IPv4 (10/8, 172.16/12, 192.168/16), the shared range Tailscale and
/// other VPNs use (100.64/10), link-local, loopback, and unique local IPv6
/// (`fc00::/7`).
#[must_use]
pub fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_lan_v4(ip),
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or_else(|| is_lan_v6(ip), is_lan_v4),
    }
}

fn is_lan_v4(ip: Ipv4Addr) -> bool {
    let [first, second, ..] = ip.octets();
    let shared = first == 100 && (64..128).contains(&second);
    ip.is_private() || shared || ip.is_link_local() || ip.is_loopback()
}

const fn is_lan_v6(ip: Ipv6Addr) -> bool {
    ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
}

/// Whether an invite may carry `addr` in the LAN/VPN-only mode: a LAN address
/// that means the same thing on another machine, which loopback and link-local
/// IPv6 (an address without its interface) do not.
#[must_use]
pub fn is_lan_addr_for_others(addr: &SocketAddr) -> bool {
    let ip = addr.ip();
    let unscoped = matches!(ip, IpAddr::V6(ip) if ip.is_unicast_link_local());
    is_lan_ip(ip) && !ip.is_loopback() && !unscoped
}

/// `addr` with everything outside the local network taken out: public
/// addresses and every relay.
#[must_use]
pub fn only_lan(mut addr: iroh::EndpointAddr) -> iroh::EndpointAddr {
    addr.addrs
        .retain(|addr| matches!(addr, iroh::TransportAddr::Ip(ip) if is_lan_ip(ip.ip())));
    addr
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed assumption must fail the test")]

    use super::*;

    #[test]
    fn private_and_vpn_ranges_are_lan_and_nothing_else_is() {
        for lan in [
            "10.0.0.1",
            "10.255.255.254",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.5",
            "100.64.0.1",
            "100.127.255.254",
            "169.254.7.7",
            "127.0.0.1",
            "::1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "::ffff:192.168.1.5",
        ] {
            assert!(is_lan_ip(lan.parse().unwrap()), "{lan}");
        }
        for public in [
            "8.8.8.8",
            "9.255.255.255",
            "11.0.0.0",
            "172.15.0.1",
            "172.32.0.1",
            "192.167.1.1",
            "100.63.255.255",
            "100.128.0.0",
            "0.0.0.0",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
            "::",
        ] {
            assert!(!is_lan_ip(public.parse().unwrap()), "{public}");
        }
    }

    #[test]
    fn an_invite_leaves_out_what_only_this_machine_understands() {
        for (addr, fit) in [
            ("192.168.1.5:1", true),
            ("100.64.0.1:1", true),
            ("[fd7a:115c:a1e0::1]:1", true),
            ("127.0.0.1:1", false),
            ("[fe80::1]:1", false),
            ("8.8.8.8:1", false),
        ] {
            assert_eq!(
                is_lan_addr_for_others(&addr.parse().unwrap()),
                fit,
                "{addr}"
            );
        }
    }

    #[test]
    fn a_dial_keeps_only_the_local_addresses() {
        let id = iroh::SecretKey::from_bytes(&[1; 32]).public();
        let addr = iroh::EndpointAddr::new(id)
            .with_ip_addr("192.168.1.5:7".parse().unwrap())
            .with_ip_addr("8.8.8.8:7".parse().unwrap())
            .with_relay_url("https://relay.example.com".parse().unwrap());
        assert_eq!(
            only_lan(addr).addrs.into_iter().collect::<Vec<_>>(),
            [iroh::TransportAddr::Ip("192.168.1.5:7".parse().unwrap())]
        );
    }
}
