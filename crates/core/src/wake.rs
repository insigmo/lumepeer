//! Waking a machine over its local network, and who may ask this one to do it
//! (ADR 0193).
//!
//! A magic packet does one thing — it starts a machine — and only on the
//! network it is sent into. So a guest elsewhere asks a node of its own that
//! is on that network. Whether that node does it is decided here, like every
//! other thing one machine does because another asked (§2.3).

use serde::{Deserialize, Serialize};

use crate::NodeId;
use crate::address_book::AddressBook;

/// Longest prefix an IPv4 network has.
const IPV4_BITS: u8 = 32;

/// One network card a machine can be woken through: its hardware address and
/// the IPv4 network it was last on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WakeTarget {
    /// The card's hardware address.
    pub mac: [u8; 6],
    /// The IPv4 address it had.
    pub addr: [u8; 4],
    /// The length of that network's prefix, at most 32.
    pub prefix: u8,
}

impl WakeTarget {
    /// Whether this can be the address of one card: neither a group address
    /// nor nothing, on a network that exists.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        is_card_address(self.mac) && self.prefix <= IPV4_BITS
    }
}

/// Whether `mac` can name one network card: not a group address, not zero.
#[must_use]
pub fn is_card_address(mac: [u8; 6]) -> bool {
    mac[0] & 1 == 0 && mac != [0; 6]
}

/// Why a node will not wake a machine for somebody.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum WakeRefusal {
    /// The one asking is not a trusted device in this node's address book.
    #[error("only a trusted device may ask this machine to wake another")]
    NotTrusted,
    /// This node has never met a machine with that hardware address.
    #[error("this machine does not know the one to be woken")]
    UnknownMachine,
}

/// Whether this node sends a magic packet for `mac` because `requester` asked.
///
/// Both have to hold: the person at this node marked the requester trusted,
/// and the address belongs to a machine this node met itself. Without the
/// second, a trusted device would turn this node into a sender of packets for
/// anybody's hardware.
///
/// `known` is every target this node keeps, whoever it learned it from.
///
/// # Errors
/// [`WakeRefusal`] naming which of the two did not.
pub fn may_wake<'a>(
    book: &AddressBook,
    known: impl IntoIterator<Item = &'a WakeTarget>,
    requester: &NodeId,
    mac: [u8; 6],
) -> Result<(), WakeRefusal> {
    if !book.is_trusted(requester) {
        return Err(WakeRefusal::NotTrusted);
    }
    if is_card_address(mac) && known.into_iter().any(|target| target.mac == mac) {
        Ok(())
    } else {
        Err(WakeRefusal::UnknownMachine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_book::AddressEntry;

    const MAC: [u8; 6] = [0x3c, 0x52, 0x82, 0x11, 0x22, 0x33];

    fn target(mac: [u8; 6]) -> WakeTarget {
        WakeTarget {
            mac,
            addr: [192, 168, 1, 20],
            prefix: 24,
        }
    }

    fn node(seed: u8) -> NodeId {
        iroh_base::SecretKey::from_bytes(&[seed; 32]).public()
    }

    fn book(peer: &NodeId, trusted: bool) -> AddressBook {
        let mut book = AddressBook::default();
        book.upsert(
            peer,
            AddressEntry {
                label: "laptop".to_owned(),
                tags: Vec::new(),
                notes: String::new(),
                trusted,
            },
        );
        book
    }

    #[test]
    fn a_trusted_device_wakes_a_machine_this_node_met() {
        let laptop = node(1);
        assert_eq!(
            may_wake(&book(&laptop, true), &[target(MAC)], &laptop, MAC),
            Ok(())
        );
    }

    #[test]
    fn a_machine_this_node_never_met_is_not_woken_for_anybody() {
        let laptop = node(1);
        let stranger = [0x3c, 0x52, 0x82, 0x44, 0x55, 0x66];
        assert_eq!(
            may_wake(&book(&laptop, true), &[target(MAC)], &laptop, stranger),
            Err(WakeRefusal::UnknownMachine)
        );
        assert_eq!(
            may_wake(&book(&laptop, true), &[], &laptop, MAC),
            Err(WakeRefusal::UnknownMachine)
        );
    }

    #[test]
    fn a_device_nobody_trusted_wakes_nothing() {
        let laptop = node(1);
        assert_eq!(
            may_wake(&book(&laptop, false), &[target(MAC)], &laptop, MAC),
            Err(WakeRefusal::NotTrusted)
        );
        assert_eq!(
            may_wake(&book(&laptop, true), &[target(MAC)], &node(2), MAC),
            Err(WakeRefusal::NotTrusted)
        );
    }

    #[test]
    fn group_addresses_and_impossible_networks_are_not_targets() {
        assert!(target(MAC).is_valid());
        assert!(!target([0xff; 6]).is_valid());
        assert!(!target([0x01, 0, 0x5e, 0, 0, 1]).is_valid());
        assert!(!target([0; 6]).is_valid());
        assert!(
            !WakeTarget {
                prefix: 33,
                ..target(MAC)
            }
            .is_valid()
        );
    }
}
