#!/usr/bin/env python3
"""Proves the LAN/VPN-only mode contacts nobody outside (ADR 0195).

Runs the command after `--` under strace and reads every address its processes
connect or send to. Fails on one outside the local ranges, and on any DNS
query, whose local resolver would carry it outside.

    python3 ci/check-lan-only-contacts.py -- \\
        cargo test --offline -p lumepeer-runtime --lib -- --exact \\
        network::tests::a_lan_only_pair_runs_a_session
"""

import ipaddress
import pathlib
import re
import subprocess
import sys
import tempfile

# `lumepeer_net::lan::is_lan_ip`, and the multicast DNS groups, which routers
# do not forward.
LOCAL = [
    ipaddress.ip_network(net)
    for net in (
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "100.64.0.0/10",
        "169.254.0.0/16",
        "127.0.0.0/8",
        "224.0.0.251/32",
        "::1/128",
        "fc00::/7",
        "fe80::/10",
        "ff02::fb/128",
    )
]
DNS_PORT = 53
ADDRESS = re.compile(
    r'sin6?_port=htons\((\d+)\).*?(?:inet_addr\("([^"]+)"\)|inet_pton\(AF_INET6, "([^"]+)")'
)


def is_local(text):
    address = ipaddress.ip_address(text)
    address = getattr(address, "ipv4_mapped", None) or address
    return any(address.version == net.version and address in net for net in LOCAL)


def main():
    if "--" not in sys.argv:
        sys.exit(__doc__)
    command = sys.argv[sys.argv.index("--") + 1 :]
    with tempfile.TemporaryDirectory() as directory:
        log = pathlib.Path(directory, "strace.log")
        calls = "trace=connect,sendto,sendmsg,sendmmsg"
        run = subprocess.run(["strace", "-f", "-qq", "-e", calls, "-o", str(log), *command])
        lines = log.read_text(errors="replace").splitlines()
    if run.returncode != 0:
        sys.exit(f"the command failed with {run.returncode}")

    seen, outside = set(), []
    for line in lines:
        for port, v4, v6 in ADDRESS.findall(line):
            address = v4 or v6
            seen.add(address)
            if int(port) == DNS_PORT or not is_local(address):
                outside.append(line)
    print(f"{len(seen)} addresses contacted: {', '.join(sorted(seen))}")
    if not seen:
        sys.exit("no address seen at all: the trace did not work, so this proves nothing")
    if outside:
        print("\n".join(outside[:20]))
        sys.exit(f"{len(outside)} calls to an address outside the local network")
    print("nothing outside the local network was contacted")


if __name__ == "__main__":
    main()
