"""What the TailRemote parity plan added (docs/tailremote-parity), for every
[guest, host] pair.

1. link: the guest's app is started by a `lumepeer://` link to the host. The
   code has to stand in the connect form and nothing may happen until Connect
   is pressed; then the host has to be asked (ADR 0192).
2. wake: the host's app is stopped, which is all a guest can see of a machine
   asleep. The guest sends the magic packet, the host's machine listens for
   it, and once the app is back the guest has to see the host (ADR 0193).
   Two machines of one network do it with "LAN and VPN only" on, where the
   port is always the same: a restarted host listens on another one
   otherwise, and only a relay or the DHT can tell the guest which.
3. lan_only: with "LAN and VPN only" on, an invite connects over a local path
   and no relay (ADR 0195). Machines whose e2e app shares its settings with an
   installed client are left in the ordinary mode.
4. codec: H.265 is what the session uses when both ends can do it, and is not
   once the guest says it cannot decode it (ADR 0190, ADR 0199).
5. virtual_display: the guest asks for a display of a size of its own, sees
   it, resizes it and gives it back (ADR 0197, ADR 0198). Only on a host with
   `virtual_display = true` in the hosts file: making one can install a
   driver or ask the person at the screen.

Each connects by itself, because most of them restart an app.
"""

import contextlib
import json
import time

import pytest

from conftest import CONFIG
from harness import TRACKER_JS, HostError, Refused, connect, disconnect, phase_of, reset, sessions_of
from test_matrix import misshapen

RUST_LOG = CONFIG["matrix"].get("rust_log", "info")
LINK_PREFIX = "https://insigmo.github.io/lumepeer/c#"
APP_LINK_PREFIX = "lumepeer://c#"

FORM_JS = """(() => {
  const input = document.getElementById('ticket-input');
  return { code: input ? input.value : null, noted: !!document.querySelector('[data-testid=link-filled]') };
})()"""
PRESS_CONNECT_JS = """(() => {
  const button = document.querySelector('form.connect-row button[type=submit]');
  if (button) button.click();
  return !!button;
})()"""
# The H.265 of `OPTIONAL_CODEC_CONFIGS` in view-decoder.ts.
DECODES_H265_JS = """(async () => typeof VideoDecoder !== 'undefined' &&
  (await VideoDecoder.isConfigSupported({ codec: 'hev1.1.6.L153.B0', optimizeForLatency: true })).supported === true)()"""
# `WireCodec.Av1`: every guest is sent AV1 or H.264 at least.
AV1 = 1

# Sizes of a virtual display: neither is a mode a monitor would come with, and
# a display is made in cells of eight pixels.
DISPLAY_SIZES = [(1368, 912), (1600, 720)]
CELL = 8


def fail(msg):
    pytest.fail(msg, pytrace=False)


def note(request, text):
    request.node.user_properties.append(("note", text))


def wait_for(check, timeout, step=0.5):
    deadline = time.monotonic() + timeout
    while True:
        value = check()
        if value or time.monotonic() > deadline:
            return value
        time.sleep(step)


def connected(guest, host, picture=False):
    """A session, or the failure of the test that needed it."""
    matrix = CONFIG["matrix"]
    s = connect(guest, host, matrix["wayland_picture_timeout"] if host.wayland else matrix["picture_timeout"])
    error = s.connect_error or (picture and s.picture_error)
    if error:
        disconnect(s)
        fail(error)
    return s


def link_stats(guest):
    rows = guest.ipc("connection_stats")
    return rows[0] if rows else {}


@contextlib.contextmanager
def lan_only(machines):
    """`machines` on "LAN and VPN only" while this lasts."""
    try:
        for machine in machines:
            machine.ipc("network_mode_set", {"args": {"lan_only": True}})
            if not machine.ipc("network_status")["lan_only"]:
                fail(f"{machine.name} took the switch and does not say so")
        yield
    finally:
        for machine in machines:
            machine.ipc("network_mode_set", {"args": {"lan_only": False}})


# ── 1 ───────────────────────────────────────────────────────────────────────


def test_link(pair, request):
    guest, host = pair
    if guest.os == "macos":
        pytest.skip("a Mac hands a link to the app as an event, which the agent cannot send")
    reset(host)
    code = host.slow_ipc("invite_create", {"args": {"role": "full_control"}})["code"]
    qr = host.ipc("invite_qr", {"args": {"code": code}})
    if qr["link"] != LINK_PREFIX + code:
        fail("the QR code holds another link than the invite's")
    if "<svg" not in qr["svg"]:
        fail("the QR code is no picture")

    guest.restart(RUST_LOG, args=[APP_LINK_PREFIX + code])
    try:
        form = wait_for(lambda: (lambda f: f if f["code"] else None)(guest.js(FORM_JS)), 15) or guest.js(FORM_JS)
        if form["code"] != code:
            fail(f"the link's code is not in the connect form (it holds {len(form['code'] or '')} characters)")
        if not form["noted"]:
            fail("the form does not say that the code came from a link")
        # A link alone dials nobody.
        time.sleep(3)
        phase, asked = phase_of(guest).get("phase"), sessions_of(host)
        if phase != "idle" or asked:
            fail(f"the link connected by itself: guest is '{phase}', the host has {len(asked)} request(s)")
        if not guest.js(PRESS_CONNECT_JS):
            fail("the connect form has no Connect button")
        t0 = time.monotonic()
        if not wait_for(lambda: any(x.get("state") == "pending" for x in sessions_of(host)), 60):
            fail(f"Connect was pressed and the host was never asked: guest connect_status={phase_of(guest)}")
        note(request, f"the form was filled, nothing dialed, the host was asked {time.monotonic() - t0:.1f}s "
                      f"after Connect")
    finally:
        reset(host)
        reset(guest)


# ── 2 ───────────────────────────────────────────────────────────────────────


def remembered_row(guest, label):
    return next((r for r in guest.ipc("connection_history") if r["peer_label"] == label), {})


def test_wake(pair, request):
    guest, host = pair
    neighbours = guest.cfg.get("lan") and guest.cfg.get("lan") == host.cfg.get("lan")
    # The host first: the port is its own even when both nodes are one machine.
    with lan_only([host, guest] if neighbours and guest.own_settings and host.own_settings else []):
        wake(guest, host, neighbours, request)


def wake(guest, host, neighbours, request):
    s = connected(guest, host)
    label = guest.js("new URLSearchParams(location.search).get('host')", window=s.view)
    disconnect(s)
    if not wait_for(lambda: remembered_row(guest, label).get("can_wake"), 15):
        fail(f"{host.name} never named a network card to wake it through")

    host.agent.call("stop", timeout=30)
    deaf = None
    try:
        try:
            host.agent.call("wake_listen")
        except HostError as error:
            deaf = str(error)
        gone = guest.slow_ipc("history_check", {"args": {"peer": label}})
        if gone["outcome"] != "offline":
            fail(f"{host.name}'s app is stopped and the check says '{gone['outcome']}'")
        if not guest.slow_ipc("history_wake", {"args": {"peer": label}}):
            fail(f"{guest.name} sent the packet nowhere")
        macs = {"heard": [], "own": []}
        if not deaf:
            def heard():
                macs.update(host.agent.call("wake_heard"))
                return set(macs["heard"]) & set(macs["own"])

            wait_for(heard, 5)
    finally:
        # A new agent as well: the old one still holds the port.
        host.restart(RUST_LOG)
    if deaf:
        arrival = f"arrival unchecked ({deaf[:100]})"
    elif set(macs["heard"]) & set(macs["own"]):
        arrival = f"{len(macs['heard'])} packets for its own card reached {host.name}"
    elif neighbours:
        fail(f"no packet for {host.name}'s cards {macs['own']} arrived on their common network; heard {macs['heard']}")
    else:
        arrival = f"nothing arrived at {host.name}: not known to share a network with {guest.name}"
    t0 = time.monotonic()
    back = wait_for(lambda: guest.slow_ipc("history_check", {"args": {"peer": label}})["outcome"] == "online", 60)
    if not back:
        fail(f"{host.name} is back and {guest.name} still does not see it | {arrival}")
    note(request, f"{arrival}; seen again {time.monotonic() - t0:.1f}s after it was back")


# ── 3 ───────────────────────────────────────────────────────────────────────


def test_lan_only(pair, request):
    guest, host = pair
    switched = [m for m in (host, guest) if m.own_settings]
    if not switched:
        pytest.skip("both e2e apps share their settings with an installed client, which the switch would change too")
    with lan_only(switched):
        s = connected(guest, host)
        try:
            stats = link_stats(guest)
            want = "lan" if guest in switched else "direct"
            if stats.get("path") != want or stats.get("relay_region"):
                fail(f"path '{stats.get('path')}' (relay {stats.get('relay_region')}), want '{want}' and no relay")
            note(request, f"{' and '.join(m.name for m in switched)} on LAN and VPN only: connected in "
                          f"{s.connect_secs:.1f}s, path {stats['path']}/{stats.get('transport')}")
        finally:
            disconnect(s)


# ── 4 ───────────────────────────────────────────────────────────────────────


def codec_of(guest, host):
    s = connected(guest, host, picture=True)
    try:
        return wait_for(lambda: link_stats(guest).get("codec"), 10)
    finally:
        disconnect(s)


def test_codec(pair, request):
    guest, host = pair
    cannot = []
    for machine in (guest, host):
        status = machine.ipc("h265_status")
        if not status["built"]:
            fail(f"{machine.name}'s e2e build has no H.265, and every release has it: run deploy.sh")
        if not status["on"] or status["off_by_channel"]:
            cannot.append(f"{machine.name} has it switched off")
    if not guest.js(DECODES_H265_JS):
        cannot.append(f"{guest.name}'s WebView does not decode it")
    if not host.cfg.get("h265_encoder"):
        cannot.append(f"{host.name} has no known H.265 encoder")

    codec = codec_of(guest, host)
    if cannot:
        if codec == "h265" and host.cfg.get("h265_encoder"):
            fail(f"the session is in H.265 although {', '.join(cannot)}")
        if not codec:
            fail("a picture arrived and the session names no codec")
        note(request, f"{codec} ({', '.join(cannot)})")
        return
    if codec != "h265":
        fail(f"both ends can do H.265 and the session is in {codec}")
    try:
        guest.ipc("report_decoder_codecs", {"args": {"codecs": [AV1]}})
        other = codec_of(guest, host)
    finally:
        # The page reports what it really decodes when it loads.
        guest.restart(RUST_LOG)
    if other in (None, "h265"):
        fail(f"the guest said it cannot decode H.265 and got {other}")
    note(request, f"h265, and {other} for a guest that cannot decode it")


# ── 5 ───────────────────────────────────────────────────────────────────────


def test_virtual_display(pair, request):
    guest, host = pair
    may = host.cfg.get("virtual_display", False)
    s = connected(guest, host, picture=True)
    try:
        peer = s.view_peer()

        def status():
            return s.view_ipc("host_virtual_display", {"peer": peer})

        def frame():
            v = guest.js("(() => { const c = document.getElementById('screen'); return [c.width, c.height]; })()",
                         window=s.view)
            return tuple(v)

        first = wait_for(status, 10)
        if not first:
            fail("the host never said whether it can make a virtual display")
        if first["state"] == "unavailable":
            if may:
                fail(f"{host.name} is listed as able to make one and says '{first['reason']}'")
            note(request, f"the host says it cannot: {first['reason']}")
            return
        if not may:
            pytest.skip(f"{host.name} offers one; `virtual_display` is not set for it in the hosts file")

        before, said = frame(), []
        for width, height in DISPLAY_SIZES:
            s.view_ipc("host_virtual_display_request",
                       {"args": {"peer": peer, "width": width, "height": height, "scale_percent": 100}})

            def made():
                now = status()
                if now["state"] == "unavailable":
                    fail(f"asked for {width}x{height}, refused: {now['reason']}")
                near = now["state"] == "ready" and 0 <= width - now["width"] < CELL \
                    and 0 <= height - now["height"] < CELL
                return now if near else None

            ready = wait_for(made, 30)
            if not ready:
                fail(f"asked for {width}x{height}, still {status()} after 30s")
            size = (ready["width"], ready["height"])
            if ready["monitor_id"] not in [m["id"] for m in s.view_ipc("monitors_list", {"peer": peer})]:
                fail(f"the display of {size} is not among the host's monitors")
            if not wait_for(lambda: misshapen(frame(), size) <= 3.5, 15):
                fail(f"the display is {size[0]}x{size[1]} and the picture stayed {frame()}")
            said.append(f"{size[0]}x{size[1]} shown as {frame()[0]}x{frame()[1]}")
        s.view_ipc("host_virtual_display_remove", {"args": {"peer": peer}})
        if not wait_for(lambda: status()["state"] == "offered", 15):
            fail(f"given back, and the host still says {status()}")
        if not wait_for(lambda: misshapen(frame(), before) <= 3.5, 15):
            fail(f"the display is gone and the picture is {frame()}, not the {before} it was")
        note(request, "; ".join(said) + "; given back")
    finally:
        disconnect(s)
