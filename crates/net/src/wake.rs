//! Wake-on-LAN: the magic packet, the network cards it applies to, and the
//! question one node asks another over `rd/wake/1` (ADR 0193).
//!
//! Whether a node answers that question with a packet is not decided here:
//! `lumepeer_core::wake::may_wake` is (§2.3).

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::Duration;

use lumepeer_core::constants::{
    MAX_WAKE_TARGETS, WAKE_MESSAGE_MAX_BYTES, WAKE_PACKET_GAP_MS, WAKE_PACKET_REPEATS,
    WAKE_UDP_PORT,
};
use lumepeer_core::wake::{WakeRefusal, WakeTarget, is_card_address};
use netdev::MacAddr;
use netdev::net::db::oui::is_virtual_mac;
use serde::{Deserialize, Serialize};

use crate::error::{NetError, Result};
use crate::peer_connection::PeerConnection;

/// How many times a magic packet repeats the card's address.
const MAC_REPEATS: usize = 16;

/// Length of a magic packet: six bytes of `FF`, then the address sixteen times.
const MAGIC_PACKET_BYTES: usize = 6 + 6 * MAC_REPEATS;

/// Words in the name of a card that only exists in software. A virtual
/// switch, a VPN or a container bridge cannot be woken through, and naming one
/// would tell the other side about a network that is nobody's business.
const VIRTUAL_NAMES: [&str; 17] = [
    "hyper-v",
    "vethernet",
    "vmware",
    "vmnet",
    "virtualbox",
    "vboxnet",
    // Parallels, on the Mac it runs on.
    "vnic",
    "docker",
    "veth",
    "virbr",
    "tailscale",
    "zerotier",
    "wireguard",
    "wintun",
    "tap-windows",
    "bridge",
    "virtual adapter",
];

/// What one node asks another over `rd/wake/1`: send a magic packet for this
/// machine into your network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeRequest {
    /// The network cards of the one machine to start, at most
    /// [`MAX_WAKE_TARGETS`]. All of them, because the node asked may have met
    /// the machine on a different one.
    pub macs: Vec<[u8; 6]>,
}

/// What came of a [`WakeRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WakeAnswer {
    /// The packet is out. Whether a machine heard it, nobody can tell.
    Sent,
    /// The node will not do it for this device or for this address.
    Refused(WakeRefusal),
    /// It would have, but no network card took the packet.
    Failed,
}

/// The packet that starts the machine whose card is `mac`.
#[must_use]
pub fn magic_packet(mac: [u8; 6]) -> [u8; MAGIC_PACKET_BYTES] {
    let mut packet = [0xff; MAGIC_PACKET_BYTES];
    for repeat in packet[6..].as_chunks_mut::<6>().0 {
        *repeat = mac;
    }
    packet
}

/// The address every machine on `addr`'s network listens to, or `None` for a
/// network too small to have one.
#[must_use]
pub fn directed_broadcast(addr: Ipv4Addr, prefix: u8) -> Option<Ipv4Addr> {
    if prefix == 0 || prefix >= 31 {
        return None;
    }
    let hosts = u32::MAX >> prefix;
    Some(Ipv4Addr::from_bits(addr.to_bits() | hosts))
}

/// Where a packet for `targets` goes from any one card: everybody on the
/// card's own network, and everybody on each network the machine was last on.
///
/// The second reaches a network behind a router that forwards directed
/// broadcasts, which most do not; the first is what works at home.
#[must_use]
pub fn destinations(targets: &[WakeTarget]) -> Vec<Ipv4Addr> {
    let mut out = vec![Ipv4Addr::BROADCAST];
    for target in targets {
        if let Some(addr) = directed_broadcast(Ipv4Addr::from(target.addr), target.prefix)
            && !out.contains(&addr)
        {
            out.push(addr);
        }
    }
    out
}

/// Whether a card with this name and description exists only in software.
fn is_virtual(names: &[Option<&str>]) -> bool {
    names.iter().flatten().any(|name| {
        let name = name.to_ascii_lowercase();
        VIRTUAL_NAMES.iter().any(|word| name.contains(word))
    })
}

/// Whether the system has hardware behind this card, or what a virtual machine
/// has for hardware.
///
/// `netdev` also calls a card virtual for an address from the range of `VMware`,
/// `VirtualBox`, Xen or Parallels. Inside such a machine that is the only card
/// there is: its hypervisor starts it over the network, and its neighbours hear
/// what it broadcasts. The adapters those programs add to the machine they run
/// on are told apart by [`is_virtual`], so the address is left out of it.
fn is_hardware(card: &netdev::Interface) -> bool {
    let mut card = card.clone();
    if card.mac_addr.as_ref().is_some_and(is_virtual_mac) {
        card.mac_addr = Some(MacAddr::from_octets([2, 0, 0, 0, 0, 1]));
    }
    card.is_physical()
}

/// The network cards of this machine that are on an IPv4 network now, by
/// system name.
fn cards() -> Vec<(String, WakeTarget)> {
    let mut out = Vec::new();
    for card in netdev::get_interfaces() {
        let names = [
            Some(card.name.as_str()),
            card.friendly_name.as_deref(),
            card.description.as_deref(),
        ];
        if !card.is_up() || card.is_loopback() || !is_hardware(&card) || is_virtual(&names) {
            continue;
        }
        let Some(mac) = card.mac_addr.map(|mac| mac.octets()) else {
            continue;
        };
        if !is_card_address(mac) {
            continue;
        }
        for net in &card.ipv4 {
            let target = WakeTarget {
                mac,
                addr: net.addr().octets(),
                prefix: net.prefix_len(),
            };
            if !net.addr().is_link_local() && target.is_valid() {
                out.push((card.name.clone(), target));
            }
        }
    }
    out
}

/// What this machine can be woken through: its real network cards and the
/// IPv4 network each is on, at most [`MAX_WAKE_TARGETS`].
///
/// Asks the operating system, so it belongs off a loop that must not wait.
#[must_use]
pub fn own_targets() -> Vec<WakeTarget> {
    let mut out: Vec<WakeTarget> = cards().into_iter().map(|(_, target)| target).collect();
    out.truncate(MAX_WAKE_TARGETS);
    out
}

/// The system names of the cards [`own_targets`] speaks of, each once.
#[must_use]
pub fn own_card_names() -> Vec<String> {
    let mut out: Vec<String> = cards().into_iter().map(|(name, _)| name).collect();
    out.dedup();
    out
}

/// Sends the magic packet for every card in `targets` from every real network
/// card of this machine, and answers how many cards took at least one.
///
/// Blocks for [`WAKE_PACKET_REPEATS`] rounds of [`WAKE_PACKET_GAP_MS`]: a
/// broadcast is not acknowledged and a Wi-Fi access point drops some, so the
/// packet is said more than once.
#[must_use]
pub fn send_magic_packets(targets: &[WakeTarget]) -> usize {
    let sockets: Vec<UdpSocket> = cards()
        .into_iter()
        .filter_map(|(_, card)| sender_on(Ipv4Addr::from(card.addr)))
        .collect();
    let destinations = destinations(targets);
    let mut macs: Vec<[u8; 6]> = targets.iter().map(|target| target.mac).collect();
    macs.sort_unstable();
    macs.dedup();
    let mut took = vec![false; sockets.len()];
    for round in 0..WAKE_PACKET_REPEATS {
        if round > 0 {
            std::thread::sleep(Duration::from_millis(WAKE_PACKET_GAP_MS));
        }
        for (socket, took) in sockets.iter().zip(&mut took) {
            for mac in &macs {
                let packet = magic_packet(*mac);
                for addr in &destinations {
                    *took |= socket
                        .send_to(&packet, SocketAddrV4::new(*addr, WAKE_UDP_PORT))
                        .is_ok();
                }
            }
        }
    }
    took.into_iter().filter(|took| *took).count()
}

/// A socket whose broadcasts leave through the card that has `addr`.
fn sender_on(addr: Ipv4Addr) -> Option<UdpSocket> {
    let socket = UdpSocket::bind(SocketAddrV4::new(addr, 0)).ok()?;
    socket.set_broadcast(true).ok()?;
    Some(socket)
}

/// Asks the node at the other end of `connection` to wake the machine that has
/// the cards `macs`, and closes the connection with the answer read.
///
/// # Errors
/// [`NetError`] when the connection ends, or says something that is not an
/// answer, before one arrives.
pub async fn ask(connection: &PeerConnection, macs: Vec<[u8; 6]>) -> Result<WakeAnswer> {
    let (mut send, mut recv) = connection.open_bi().await.map_err(io)?;
    write(&mut send, &WakeRequest { macs }).await?;
    let bytes = recv.read_to_end(WAKE_MESSAGE_MAX_BYTES).await.map_err(io)?;
    connection.close(
        crate::connection::CLOSE_NORMAL.into(),
        crate::error::close_code::NORMAL.as_bytes(),
    );
    postcard::from_bytes(&bytes).map_err(|_| malformed())
}

/// A [`WakeRequest`] that arrived, and the way to answer it.
#[derive(Debug)]
pub struct WakeAsked {
    /// What was asked.
    pub request: WakeRequest,
    send: iroh::endpoint::SendStream,
    connection: PeerConnection,
}

impl WakeAsked {
    /// Reads the one request a connection on `rd/wake/1` carries.
    ///
    /// # Errors
    /// [`NetError`] when it ends early or is not one.
    pub async fn read(connection: PeerConnection) -> Result<Self> {
        let (send, mut recv) = connection.accept_bi().await.map_err(io)?;
        let bytes = recv.read_to_end(WAKE_MESSAGE_MAX_BYTES).await.map_err(io)?;
        let request: WakeRequest = postcard::from_bytes(&bytes).map_err(|_| malformed())?;
        if request.macs.is_empty() || request.macs.len() > MAX_WAKE_TARGETS {
            return Err(malformed());
        }
        Ok(Self {
            request,
            send,
            connection,
        })
    }

    /// Sends the answer, and waits for the asker to have read it. The caller
    /// bounds that wait: an asker need not ever close.
    ///
    /// # Errors
    /// [`NetError`] when the connection ended first.
    pub async fn answer(mut self, answer: WakeAnswer) -> Result<()> {
        write(&mut self.send, &answer).await?;
        // The asker closes once it has read; closing first would drop the
        // answer with whatever of it is still in flight.
        self.connection.closed().await;
        Ok(())
    }
}

async fn write<T: Serialize>(send: &mut iroh::endpoint::SendStream, message: &T) -> Result<()> {
    let bytes = postcard::to_allocvec(message).map_err(|_| malformed())?;
    send.write_all(&bytes).await.map_err(io)?;
    send.finish().map_err(io)
}

fn io(error: impl std::fmt::Display) -> NetError {
    NetError::Io(error.to_string())
}

const fn malformed() -> NetError {
    NetError::Framing(lumepeer_core::CoreError::Malformed)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed assumption must fail the test")]

    use super::*;

    const MAC: [u8; 6] = [0x3c, 0x52, 0x82, 0x11, 0x22, 0x33];

    #[test]
    fn a_magic_packet_is_six_ff_and_the_address_sixteen_times() {
        let packet = magic_packet(MAC);
        assert_eq!(packet.len(), 102);
        assert_eq!(packet[..6], [0xff; 6]);
        assert_eq!(packet[6..], MAC.repeat(16));
    }

    #[test]
    fn the_broadcast_of_a_network_is_its_last_address() {
        let at = |a: [u8; 4], prefix| directed_broadcast(Ipv4Addr::from(a), prefix);
        assert_eq!(
            at([192, 168, 1, 20], 24),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(at([10, 1, 2, 3], 8), Some(Ipv4Addr::new(10, 255, 255, 255)));
        assert_eq!(at([10, 0, 5, 9], 22), Some(Ipv4Addr::new(10, 0, 7, 255)));
        // Two machines, one, and "the whole internet" have none.
        assert_eq!(at([10, 0, 0, 1], 31), None);
        assert_eq!(at([10, 0, 0, 1], 32), None);
        assert_eq!(at([10, 0, 0, 1], 0), None);
    }

    #[test]
    fn a_packet_goes_to_this_network_and_to_each_one_the_machine_was_on() {
        let on = |addr, prefix| WakeTarget {
            mac: MAC,
            addr,
            prefix,
        };
        assert_eq!(
            destinations(&[
                on([192, 168, 1, 20], 24),
                on([192, 168, 1, 21], 24),
                on([10, 0, 0, 1], 32),
            ]),
            vec![Ipv4Addr::BROADCAST, Ipv4Addr::new(192, 168, 1, 255)]
        );
        assert_eq!(destinations(&[]), vec![Ipv4Addr::BROADCAST]);
    }

    #[test]
    fn a_card_that_is_only_software_is_told_apart_by_its_name() {
        for name in [
            "Hyper-V Virtual Ethernet Adapter",
            "vEthernet (WSL)",
            "VMware Virtual Ethernet Adapter for VMnet8",
            "docker0",
            "tailscale0",
            "Tailscale Tunnel",
            "bridge0",
            "vnic0",
        ] {
            assert!(is_virtual(&[None, Some(name)]), "{name}");
        }
        for name in [
            "Intel(R) Wi-Fi 6 AX200 160MHz",
            "Realtek PCIe GbE Family Controller",
            "eth0",
            "en0",
            "wlp2s0",
            "vmxnet3 Ethernet Adapter",
        ] {
            assert!(!is_virtual(&[Some(name), None]), "{name}");
        }
    }

    /// A machine that is itself a guest of `VMware` named no card and could wake
    /// nobody, because of the first three bytes of its card's address.
    #[test]
    fn a_card_is_not_told_apart_by_the_maker_of_its_address() {
        for mut card in netdev::get_interfaces() {
            if !card.is_physical() {
                continue;
            }
            for mac in [
                [0x00, 0x0c, 0x29, 0x11, 0x22, 0x33],
                [0x08, 0x00, 0x27, 0x11, 0x22, 0x33],
                [0x00, 0x1c, 0x42, 0x11, 0x22, 0x33],
            ] {
                card.mac_addr = Some(MacAddr::from_octets(mac));
                assert!(!card.is_physical(), "netdev no longer looks at the address");
                assert!(is_hardware(&card), "{}", card.name);
            }
        }
    }

    /// Whatever this machine has, what it says about itself is inside the
    /// bounds a peer checks.
    #[test]
    fn what_this_machine_says_of_itself_is_within_bounds() {
        let targets = own_targets();
        assert!(targets.len() <= MAX_WAKE_TARGETS);
        assert!(targets.iter().all(WakeTarget::is_valid));
    }

    /// The longest question and every answer fit the bound both are read with.
    #[test]
    fn every_message_fits_its_bound() {
        let request = WakeRequest {
            macs: vec![[0xfe; 6]; MAX_WAKE_TARGETS],
        };
        assert!(postcard::to_allocvec(&request).unwrap().len() <= WAKE_MESSAGE_MAX_BYTES);
        for answer in [
            WakeAnswer::Sent,
            WakeAnswer::Failed,
            WakeAnswer::Refused(WakeRefusal::NotTrusted),
            WakeAnswer::Refused(WakeRefusal::UnknownMachine),
        ] {
            assert!(postcard::to_allocvec(&answer).unwrap().len() <= WAKE_MESSAGE_MAX_BYTES);
        }
    }
}
