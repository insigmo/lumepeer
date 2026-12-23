# ADR 0195 — A machine can keep to its LAN and VPN

Status: accepted
Date: 2026-12-22

Builds on [ADR 0113](0113-the-obfuscated-transport-meets-its-host-through-the-dht.md) and
[ADR 0116](0116-the-rendezvous-pushes-through-nostr-relays.md) (how machines find each other through
public servers), [ADR 0148](0148-a-host-restarting-into-an-update-says-so.md) (the close
that means "dial again"), [ADR 0169](0169-the-host-is-a-system-process-in-the-session-and-the-client-runs-unelevated.md) (the
session host) and [ADR 0190](0190-h265-comes-back-through-the-hardware-both-ends-already-have.md) (a person's switch that the session
host keeps too).

## Context

Lumepeer finds the other machine with the help of public servers: relays, a
distributed hash table, Nostr relays, STUN. None of them sees a picture or a
key, but all of them see that this machine exists. In a company network, in one
without internet, or between two machines of one Tailscale or ZeroTier network,
they are not needed, and some people may not use them at all.

## Decision

**One switch, off by default: "LAN and VPN only".** While it is on, the
endpoint is bound without a relay, without DHT, DNS lookup, STUN, Nostr and
port mapping on the router. The obfuscated transport, which is found through
those servers, is not offered. Machines find each other by the addresses in the
invite and by multicast DNS, whose group address routers do not forward.

**What counts as local** is a fixed list (`lumepeer_net::lan`): the private
IPv4 ranges, 100.64.0.0/10 (Tailscale and other VPNs), link-local, loopback,
and unique local IPv6. ZeroTier's usual ranges are among them. A VPN that uses
public ranges inside, such as 25.0.0.0/8, is not: such an address cannot be told
from one on the internet, and the promise of the mode is worth more than that
VPN.

**The invite says so by what it carries.** Local addresses, VPN ones included,
and no relay and no obfuscated address: `InviteTicket::is_lan_only` reads
exactly that. No field was added, so older versions read the invite too. A
guest in the ordinary mode with such an invite makes no detour over a relay the
host is not on.

An invite that names no relay is brought up to date whenever it lacks an
address the machine has now, in either mode and under the same id. Until
2026-12-23 the ordinary mode did that only once a relay had been reached. Where
none can be, the invite kept the port from before a restart or from before the
switch, and guests did not reach the host. The e2e scenarios `lan_only` and
`link` found it.

**A host listens on UDP port 47811** in this mode. With nobody to ask where a
machine is now, the addresses in an invite have to stay true after a restart;
the port is part of them. If something else has it, any free port is used and
the log says so. A guest that is in this mode too also tries that port on every
local address it remembers of a host. A guest in the ordinary mode does not:
an address may have gone to another machine since, and then that machine's
Lumepeer answers first, with the wrong key, and ends a dial that would have
reached the right host. The first version tried it always, and the test suite
showed exactly that. Such a guest needs the invite as it reads after the switch.

**One round, then a reason.** A connect in this mode, or with such an invite,
tries once through its budget and then fails with `LAN_UNREACHABLE`: "in LAN
mode it has to be on the same network or the same VPN". The endless rounds of
the ordinary mode wait for a server to learn the host's new address; here there
is none. A session that drops still waits for its host, as always.

**In use at once, without a restart of the application.** The endpoint is bound
anew, every running session is closed with "dial again", and the running
invite stays the same invite: its id does not change, so codes handed out
before still claim, and the code shown next carries the new addresses.

**The setting is a marker file, `lan-only`,** beside the account's other
settings, not a key in `config.toml`: that file is the person's to write, and
the application never rewrites it. A file that cannot be written is an error
shown to the person, not a mode that is gone after the next start.

**Every host of the machine follows it.**

- The Windows session host has its own switch, set over the panel channel by
  `Request::LanOnly`. Its effect is a kind of its own, `Reach`: it changes over
  which networks the host is reached, and neither admits anybody nor raises
  anything, so it needs no elevation. The window asks the session host first
  and changes itself only when that succeeded, so it never claims a machine is
  off the public servers while its host is not.
- The logon host on Windows reads the same directory as the session host. On
  Linux the flag is part of the copy handed to the supervisor, handed over
  again when the switch moves. On macOS it is read beside the owner's keystore.

**Windows Firewall.** In the ordinary mode both sides send first, so the
firewall takes a guest's packets for answers. Without a server to introduce
them, the guest's first packet is unasked for and dropped, and a service gets
no dialog about it. The session host, which runs as `LocalSystem`, therefore
adds one inbound rule while the mode is on: this program, UDP, from the local
ranges only. It is removed with the mode and by the uninstaller. On Linux a
firewall that drops incoming packets needs UDP 47811 opened by its owner.

**Updates.** The check at launch and the session host's scheduled check ask a
public server, so neither runs in this mode. The button still works: pressing
it is a decision.

**What the window says.** The status line reads "Ready, LAN and VPN only", and
the connection panel's path is "LAN or VPN only" (`PathKind::Lan`).

## Consequences

- `ci/check-lan-only-contacts.py` runs a host and a guest in this mode, from the
  invite to a running session, under `strace`, and fails on any address outside
  the local ranges and on any DNS query. CI runs it on Linux.
- Two machines need the same network or VPN, and multicast DNS does not cross
  VPNs: over Tailscale the addresses in the invite are what works.
- iroh 1.3 has no filter for single destinations. When a peer in the ordinary
  mode names its public address inside an established connection, iroh may send
  a path probe to that address. It reaches that peer and no server. With both
  sides in this mode there is no such address to name.
- The donate buttons open the browser, which is not subject to this switch.
