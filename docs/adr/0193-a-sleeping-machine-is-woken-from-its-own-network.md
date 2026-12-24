# ADR 0193 — A sleeping machine is woken from its own network

Status: accepted
Date: 2026-12-22

Builds on [ADR 0121](0121-a-peer-is-shown-by-its-machine-name.md) (a machine says
what it is once a session begins), [ADR 0127](0127-a-saved-host-shows-whether-it-is-there.md)
(the online dot) and [ADR 0167](0167-check-connection-on-a-saved-host.md)
(a check that asks the host for nothing).

## Context

A saved host that sleeps showed a red dot and nothing to do about it. Network
cards can start a machine when a "magic packet" with their hardware address
arrives, but two things have to be known: that address, which a sleeping
machine cannot say, and how to get a packet into its network, which broadcasts
do not leave.

## Decision

**A machine names its cards while it is awake.** `MessageKind::WakeTargets`
(protocol minor 26) carries up to eight `WakeTarget { mac, addr, prefix }`: the
hardware address, the IPv4 address the card had and the length of that
network's prefix. It is a message of its own and not a field of `DeviceInfo`:
the encoding is not self-describing, so a field added to an existing message is
a malformed frame for every older peer. An empty list, a group address, a zero
address and a prefix over 32 are malformed.

Only real cards that are up and on an IPv4 network are named. Loopback,
tunnels, bridges and the adapters of Hyper-V, VMware, VirtualBox, docker,
Tailscale, ZeroTier and WireGuard are left out, by type and by name: nothing
wakes through them, and their addresses describe networks nobody asked about.

**Who is told.** A host tells the guest it admitted, right beside the grant. A
guest tells only a host its person marked trusted. A guest that nobody has
admitted yet is not listened to. The last list heard replaces the one before
it; an empty one is never sent. The list is `wake.json` beside the connection
history, keyed by the same one-way label, at most 100 machines. Forgetting a
host, or removing a device from the address book, removes its cards too.

**The packet.** Six bytes of `FF` and the address sixteen times, over UDP to
port 9, from every real card of the sending machine, to 255.255.255.255 and to
the broadcast address of the network the machine was last on. Three times,
200 ms apart: nobody acknowledges a broadcast, and Wi-Fi drops some.

**Another node may send it.** The button also asks up to four saved hosts that
are online and that the person here trusts, or keeps a device password for, to
send the packet in their own network. The question travels over an ALPN of its
own, `rd/wake/1`, with one request and one answer. It needs no session, so
nothing appears on that machine's screen, and a node too old to know the ALPN
refuses it in the handshake and is none the worse.

`WakeRequest` names all the cards of the one machine rather than a single
address, because the node asked may have met it on a different card.

**The node decides, by two rules** (`lumepeer_core::wake::may_wake`):

1. the one asking is marked trusted in this node's own address book, and
2. the address belongs to a machine this node has met itself.

The first keeps strangers out. The second keeps a trusted device from turning
the node into a sender of packets for any hardware. A request in which no
address passes is refused, says which rule failed, and sends nothing.

A trusted device can teach a node an address by claiming it as its own. That is
accepted: it is trusted, the packet does nothing but start a machine, and it
never leaves the node's network.

**After the button.** The card checks the host every two seconds, the way
"Check connection" does, for up to 90 seconds, and then says that it woke up or
that it did not answer and what to check. Sending a packet proves nothing, so
the result is only ever read off the host.

**System settings are read, never written.** The settings panel says whether
this machine would wake: the "Wake on Magic Packet" driver property and fast
startup on Windows, `device/power/wakeup` on Linux, `womp` on macOS. Changing
them needs an administrator, belongs to a driver or a system panel, and lets
anybody on the network start the machine. That is for its owner to turn on, so
the panel names the setting and stops there.

On Linux the kernel's `wakeup` flag is read instead of the output of `ethtool`.
A driver sets it together with the Wake-on-LAN mode, and reading it needs no
program that may not be installed.

## Consequences

- A host has to have been connected to once with this version before it can be
  woken. Its card has no button until then.
- On Windows the machine is hosted by the `LocalSystem` session host
  (ADR 0169), and that process is the node that gets asked. It knows the cards
  of devices that connected to it, not of the hosts its own person connected
  to from the window, which is another process with another list. On Linux and
  macOS one process has both.
- A machine on Wi-Fi alone usually sleeps too deeply for the packet to reach
  it. The hint can still say "ready", because the driver says so.
- Waking from a full shutdown depends on the firmware, and on Windows also on
  fast startup being off.
- An IPv6-only network has no broadcast and is not served.
- A Windows machine whose real card is bound to an external Hyper-V switch has
  its address on the virtual adapter, which is left out. Such a machine names
  no card and gets no button.
- A machine that is itself a guest of VMware, VirtualBox, Xen or Parallels
  names its card and wakes its neighbours like any other. `netdev` counts such a
  card as virtual for the maker's prefix in its hardware address, and until
  2026-12-24 that was believed. The prefix is left out of it now: the adapters
  these programs add to the machine they run on are told apart by name.
- A Windows guest of Hyper-V is still left out. Its only card is called a
  Hyper-V adapter, which is also what the host's own virtual switch is called.
