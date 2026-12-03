"""Scenarios of the lumepeer e2e matrix, identical for every [guest, host] pair.

1. connect: the guest dials the host's invite, the host grants full
   control, and the host's picture reaches the guest's view window.
2. mouse: the guest moves the pointer in its view by what is 10 host pixels
   to the right; the host's own cursor has to move by exactly that.
3. cursor: the host's cursor lands where the guest points, all over the
   screen; the guest draws it itself, at its own pointer, and the picture no
   longer carries a second one a frame behind; it turns into an I-beam over
   text on a still screen; and it follows a sweep of the hand no later than
   the network makes it (ADR 0150).
3b. layouts: the same spot under the guest's pointer, under the host's own
   cursor and under the cursor the guest draws, in every layout of the view:
   fit in windows of other shapes and in one smaller than the host's screen,
   1:1, and zoomed past the window, centred and panned (ADR 0154).
3c. resize: the host's screen changes resolution mid-session, through the
   product's own switch or the machine's (the Mac VM); the picture has to take
   the new shape and the three spots of 3b have to stay one.
3d. still: the host's tracker changes colour on an otherwise still screen,
   one change at a time; each has to reach the guest's picture by itself, a
   network trip after it happened, not when the next change pushes it out.
4. keys: the guest types a line of text and a set of chords into its view;
   the host's tracker has to receive the same characters and every chord.
5. hotkeys (Windows guest): the same chords once more, pressed on the
   guest's own keyboard with its grab live, and Ctrl+A/C/V have to copy and
   paste on the host.
6. terminal: the guest reconnects to the host for the terminal alone, the
   way a person does from the remembered host's row; the shell's prompt has
   to show before anything is typed, a typed command has to answer, and
   Close has to end the shell on the host.

What the guest does in 1-4 is dispatched into its view window as DOM events,
key by key and in a person's rhythm, carrying the `key`, `code` and modifiers
a US keyboard produces. From there on everything is real: the view's own
handlers, the IPC, the network, the host's injection into its OS, and the
host's webview receiving the result. OS-level key injection through enigo was
tried and dropped: it types by the guest's *current* layout (Russian here
turned letters into VK_PACKET with no keyup).

That leaves the guest's keyboard grab out of 4, and on a Windows guest the
grab is what carries every chord a person presses (ADR 0107). So 5 clicks
into the view and presses scan codes through SendInput, marked so that the
grab of a pilot build takes them as a person's (agent.py `press_keys`).
"""

import json
import math
import re
import time

import pytest

from harness import (CURSOR_LAYER_JS, CURSOR_WATCH_JS, CURSOR_WATCH_READ_JS, GRAB_JS, KEYS_JS, PICTURE_BOX_JS,
                     POINTER_JS, SPY_MOVE_JS, SPY_READ_JS, STILL_PAINT_JS, STILL_WATCH_JS, STILL_WATCH_READ_JS,
                     SWEEP_JS, TERMINAL_CLOSE_JS, TERMINAL_SCREEN_JS, TERMINAL_TYPE_JS, VIEW_GEOMETRY_JS,
                     VIEW_GESTURE_JS, VIEW_STATE_JS, Refused, connect,
                     disconnect, expected, host_flags, label, os_events, parse, sessions_of, synthetic_events,
                     text_combos, with_logs)

TEXT = "Hello, lumepeer 42"
# Chords every host OS delivers to a focused webview and none of them acts
# on: no Win/Cmd (the shell and the menu bar take those first), nothing the
# guest keeps for itself (its hotkeys: Ctrl+Alt with Enter, M, 0, C, End, H,
# K or S unless rebound, ADR 0174), nothing that switches desktops
# or opens devtools.
CHORDS = ["Control+a", "Control+c", "Control+v", "Control+z", "Control+Shift+z", "Alt+x", "Control+Alt+j",
          "Shift+Left", "Control+Home", "Control+Enter"]
STEP = 10  # host pixels


def fail(msg):
    pytest.fail(msg, pytrace=False)


def note(request, text):
    request.node.user_properties.append(("note", text))


def live(session):
    if session.connect_error:
        pytest.skip("no session")
    return session


def guest_calls(spy, command):
    c = ((spy or {}).get("calls") or {}).get(command)
    if not c:
        return f"{command}: 0 calls"
    return f"{command} ok={c['ok']}/{c['n']}" + (f" errs={spy['errs']}" if c["err"] else "")


def with_log(msg, s, since):
    """`msg`, the host's view of the session, and what the host logged."""
    return with_logs(msg + host_flags(s.host, s.peer), [s.host], {s.host.name: since})


# ── 1 ───────────────────────────────────────────────────────────────────────


def test_connect(session, request):
    s = session
    if s.connect_error:
        fail(s.connect_error)
    if s.picture_error:
        fail(f"connected in {s.connect_secs:.1f}s ({s.path}) but {s.picture_error}")
    note(request, f"{s.connect_secs:.1f}s {s.path}")


# ── 2 ───────────────────────────────────────────────────────────────────────


def settle(host, before, timeout=3.0):
    """The host's cursor once it has moved away from `before` and stopped."""
    deadline = time.monotonic() + timeout
    now = host.cursor()
    while now == before and time.monotonic() < deadline:
        time.sleep(0.1)
        now = host.cursor()
    time.sleep(0.25)
    return host.cursor()


def test_mouse(session, request):
    s = live(session)
    g, h = s.guest, s.host
    if s.picture_error:
        fail(f"no picture to aim at ({s.picture_error})")
    mark = h.log_mark()
    g.js(SPY_READ_JS, window=s.view)
    v = g.js(VIEW_STATE_JS, window=s.view)
    mon = h.monitor
    width, height = mon["size"]["width"], mon["size"]["height"]
    k = v["width"] / width  # view CSS pixels per host pixel
    cx, cy = v["left"] + v["width"] / 2, v["top"] + v["height"] / 2
    aim = (mon["position"]["x"] + width // 2, mon["position"]["y"] + height // 2)

    def move(x):
        g.js(POINTER_JS % (json.dumps("pointermove"), x, cy), window=s.view)

    before = h.cursor()
    move(cx - 4 * STEP * k)  # somewhere else first, so the next move is a move
    before = settle(h, before)
    move(cx)
    p0 = settle(h, before)
    move(cx + STEP * k)
    p1 = settle(h, p0)
    spy = g.js(SPY_READ_JS, window=s.view)

    where = (f"view {v['width']:.0f}x{v['height']:.0f}css of frame {v['w']}x{v['h']} for host {width}x{height}"
             f"@{mon['scaleFactor']}")
    if p0 is None or p0 == before:
        how = "Wayland tracker saw no pointer" if h.wayland else "cursor stayed at " + str(p0)
        fail(with_log(f"host cursor never moved ({how}) | guest {guest_calls(spy, 'input_pointer_move')} | {where}",
                      s, mark))
    dx, dy = p1[0] - p0[0], p1[1] - p0[1]
    landed = f"center landed {p0} want~{aim}"
    if abs(dx - STEP) > 1 or abs(dy) > 1:
        fail(with_log(f"moved dx={dx} dy={dy}, want dx={STEP}+-1 dy=0+-1 | {landed} | {where} | "
                      f"guest {guest_calls(spy, 'input_pointer_move')}", s, mark))
    note(request, f"dx={dx} dy={dy} ({landed})")


# ── 3 ───────────────────────────────────────────────────────────────────────

# Host pixels the pointer is aimed at, as fractions of the screen: near each
# corner and in the middle. A size the host read once and kept, or a picture
# scaled by another factor than it was drawn at, is right at the origin and
# ever further off towards the far corner.
AIMS = [(0.08, 0.1), (0.92, 0.1), (0.5, 0.5), (0.08, 0.9), (0.92, 0.9)]
# The sweep: a hand moving the mouse for about a second.
SWEEP_MOVES = 60
SWEEP_INTERVAL_MS = 16
# How long after the network's one-way delay the host's cursor may arrive,
# and how much later the last moves of the sweep may arrive than the first:
# a host that takes moves slower than they come falls further behind with
# each one, and that is the cursor that crawls after the hand.
LAG_BUDGET_MS = 150
LAG_GROWTH_MS = 150
# Picture pixels under the host's cursor that may change when it moves away
# — compression noise — before the cursor counts as part of the picture.
PICTURE_CURSOR_PIXELS = 6


def layer(g, view, differs_from=None, timeout=3.0):
    """The guest's cursor layer once it shows (and, given `differs_from`,
    draws something else than that), or as it is when `timeout` runs out.
    The view asks for a changed shape four times a second."""
    deadline = time.monotonic() + timeout
    while True:
        now = g.js(CURSOR_LAYER_JS, window=view) or {}
        if now.get("shown") and (differs_from is None or now.get("sum") != differs_from.get("sum")):
            return now
        if time.monotonic() > deadline:
            return now
        time.sleep(0.2)


def changed_pixels(a, b):
    """Pixels of two RGB boxes that differ by more than noise in any channel."""
    return sum(1 for i in range(0, min(len(a), len(b)), 3) if max(abs(a[i + j] - b[i + j]) for j in range(3)) > 64)


def test_cursor(session, request):
    s = live(session)
    g, h = s.guest, s.host
    if s.picture_error:
        fail(f"no picture to aim at ({s.picture_error})")
    mark = h.log_mark()
    v = g.js(VIEW_STATE_JS, window=s.view)
    mon = h.monitor
    ox, oy = mon["position"]["x"], mon["position"]["y"]
    width, height = mon["size"]["width"], mon["size"]["height"]
    k = v["w"] / width  # picture pixels per host pixel
    # One picture pixel on the host's screen, and one more for rounding.
    tol = math.ceil(1 / k) + 1
    problems, said = [], []

    def aim_at(x, y):
        x, y = s.view_point(x, y)
        g.js(POINTER_JS % (json.dumps("pointermove"), x, y), window=s.view)

    # Where it lands: everywhere on the screen, not only by how much it moved.
    worst, before = 0, h.cursor()
    for fx, fy in AIMS:
        aim = (ox + round(fx * width), oy + round(fy * height))
        aim_at(*aim)
        got = settle(h, before)
        before = got
        off = None if got is None else max(abs(got[0] - aim[0]), abs(got[1] - aim[1]))
        if off is None or off > tol:
            problems.append(f"aimed at {aim}, the host's cursor went to {got}")
        else:
            worst = max(worst, off)
    said.append(f"landed within {worst}px (tol {tol}) at {len(AIMS)} points")

    # Who draws it. Wayland's compositor burns the cursor into the picture and
    # hands nobody its shape, so there it stays in the picture (ADR 0038).
    text = h.tracker_point()  # the host's tracker: a text box, an I-beam over it
    if h.wayland:
        said.append("cursor in the picture (Wayland)")
    else:
        aim_at(ox + 4, oy + 4)
        settle(h, before)
        arrow = layer(g, s.view)
        if not arrow.get("shown"):
            problems.append(f"the guest draws no cursor of the host's own (layer {arrow}): the host's cursor "
                            f"travels in the picture, a frame behind the pointer")
        else:
            aim_at(*text)
            beam = layer(g, s.view, differs_from=arrow)
            if beam.get("sum") == arrow.get("sum"):
                problems.append(f"over the host's text box the guest's cursor stayed the {arrow['w']}x{arrow['h']} "
                                f"it was in the corner: a cursor that changes on a still screen never reached it")
            # Nothing of the cursor left in the picture: the picture under it
            # stays the same when it moves away.
            box = (round((text[0] - ox) * k) - 2, round((text[1] - oy) * k) - 2,
                   max(8, round(24 * k)), max(8, round(36 * k)))
            time.sleep(1.0)
            under = g.js(PICTURE_BOX_JS % box, window=s.view)
            aim_at(text[0] + max(60, 4 * tol), text[1])
            time.sleep(1.0)
            after = g.js(PICTURE_BOX_JS % box, window=s.view)
            moved = changed_pixels(under, after)
            if moved > PICTURE_CURSOR_PIXELS:
                problems.append(f"the host's cursor is in the picture as well: {moved} pixels under it changed when "
                                f"it moved away, while the guest draws its own")
            said.append(f"drawn by the guest ({arrow['w']}x{arrow['h']}, {beam['w']}x{beam['h']} over text), "
                        f"{moved}px of it in the picture")

    # How far behind: a sweep along the text box's row, the host's cursor
    # watched by its own clock against the guest's.
    if h.wayland:
        said.append("lag unmeasured (no global cursor position on Wayland)")
    else:
        spacing = 2 * tol + 2
        moves = min(SWEEP_MOVES, int(width * 0.8) // spacing)
        x0 = max(ox + 10, min(text[0] - moves * spacing // 2, ox + width - 10 - moves * spacing))
        targets = [(x0 + i * spacing, text[1]) for i in range(moves)]
        points = [s.view_point(x, y) for x, y in targets]
        host_off, host_err = h.clock_offset()
        guest_off, guest_err = g.clock_offset(window=s.view)
        watch_ms = moves * SWEEP_INTERVAL_MS + 3000
        h.js(CURSOR_WATCH_JS % watch_ms)
        sent = g.js(SWEEP_JS % (json.dumps(points), SWEEP_INTERVAL_MS), window=s.view, timeout=60)
        h.wait(lambda: (h.js(CURSOR_WATCH_READ_JS) or {}).get("done"), watch_ms / 1000 + 10,
               "the host's cursor watch never finished")
        rows = h.js(CURSOR_WATCH_READ_JS)["rows"]
        arrived = {}
        for t, x, y in rows:
            near = min(range(moves), key=lambda i: abs(targets[i][0] - x))
            lag = (t - host_off) - (sent[near] - guest_off)
            # A cursor already there before the move was sent is not an arrival.
            if abs(targets[near][0] - x) <= tol and abs(targets[near][1] - y) <= tol and near not in arrived \
                    and lag > -(host_err + guest_err):
                arrived[near] = lag
        lags = sorted(arrived.values())
        rows_stats = g.ipc("connection_stats") or [{}]
        rtt = rows_stats[0].get("rtt_ms") or 0
        err = host_err + guest_err
        if len(lags) < moves // 2:
            problems.append(f"the host's cursor followed {len(lags)} of {moves} moves of a sweep")
        else:
            p50, growth = lags[len(lags) // 2], lags[int(len(lags) * 0.9)] - lags[0]
            if p50 > rtt / 2 + LAG_BUDGET_MS + err:
                problems.append(f"the host's cursor runs {p50:.0f}ms behind the pointer (+-{err:.0f}), with the "
                                f"network's one-way delay ~{rtt / 2:.0f}ms")
            if growth > LAG_GROWTH_MS:
                problems.append(f"the host's cursor fell {growth:.0f}ms further behind over a one-second sweep: it "
                                f"takes moves slower than they come")
            said.append(f"followed {len(lags)}/{moves} moves {p50:.0f}ms after (+-{err:.0f}, rtt {rtt}ms), "
                        f"{growth:.0f}ms further behind by the end")
    if problems:
        fail(with_log(" | ".join(problems) + f" | view frame {v['w']}x{v['h']} for host {width}x{height}", s, mark))
    note(request, "; ".join(said))


# ── 3b, 3c ──────────────────────────────────────────────────────────────────

# The layouts the guest's view shows the host's screen in, each reached the
# way a person reaches it: the window's own fit at its size and at other
# shapes (bars above and below, bars at the sides, smaller than the host's
# screen so the host scales the picture down for it), 1:1, and zoomed in past
# the window, centred and panned into a corner (ADR 0154).
LAYOUTS = [
    ("fit", {}),
    ("fit-narrow", {"area": (50, None)}),
    ("fit-flat", {"area": (None, 45)}),
    ("fit-small", {"area": (35, 35)}),
    ("1:1", {"modes": 1}),
    ("zoomed", {"modes": 2, "zoom": True}),
    ("zoomed-panned", {"modes": 2, "zoom": True, "pan": True}),
]
# Spots of the part of the picture the window shows, as fractions of it.
SPOTS = [(0.1, 0.12), (0.9, 0.12), (0.5, 0.5), (0.1, 0.88), (0.9, 0.88)]
# How much wider than the window the zoomed layouts draw the picture.
ZOOM_PAST = 1.6
# Screens a host is switched to mid-session where nothing offers a list of
# its own (the Mac VM): a shape unlike the usual window first, then 4:3.
RESIZES = [(1280, 800), (1024, 768)]
# What goes wrong, in the order it happens on the way from the hand to the
# screen, for the report.
MISSES = {"sent": "the guest sent another spot than it pointed at",
          "host": "the host's cursor is not where the guest pointed",
          "layer": "the guest drew the host's cursor away from its own pointer",
          "drawn": "the cursor the guest drew is not where the host's is"}


def misshapen(frame, screen):
    """Picture pixels by which a picture is off the shape of the screen it
    shows. Rounding both sides down to an even size accounts for up to 3; a
    letterboxed or stretched picture is off by tens."""
    (fw, fh), (hw, hh) = frame, screen
    return abs(fh - fw * hh / hw) if fw > 1 and hw else float("inf")


def gesture(s, kind, a=None, b=None):
    s.guest.js(VIEW_GESTURE_JS % (json.dumps(kind), json.dumps(a), json.dumps(b)), window=s.view)


def settled(s, timeout=10.0):
    """The view's geometry once the picture has stopped changing size and
    place: a fitted window asks the host for a new size a quarter of a second
    after it last changed, and frames of that size come a network trip later."""
    deadline = time.monotonic() + timeout
    time.sleep(0.8)
    last = None
    while True:
        geo = s.guest.js(VIEW_GEOMETRY_JS, window=s.view)
        key = (tuple(geo["frame"]), tuple(round(v) for v in geo["pic"]))
        if key == last or time.monotonic() > deadline:
            return geo
        last = key
        time.sleep(0.7)


def lay_out(s, modes=0, area=None, zoom=False, pan=False):
    """The guest's view in one layout, from fit over the whole window."""
    gesture(s, "area")
    gesture(s, "chord", "0", "Digit0")
    if area:
        gesture(s, "area", *area)
    for _ in range(modes):
        gesture(s, "chord", "M", "KeyM")
    if zoom:
        geo = settled(s)
        # From 1:1 a quarter a notch, until the picture is wider than the
        # window: where the page puts it is then its own decision.
        want = min(4.0, ZOOM_PAST * geo["view"][2] * geo["dpr"] / max(1, geo["frame"][0]))
        gesture(s, "zoom", max(1, math.ceil((want - 1.0) / 0.25)))
    if pan:
        geo = settled(s)
        # As far as it goes: the picture's top-left corner into the window's.
        gesture(s, "pan", geo["pic"][2], geo["pic"][3])
    return settled(s)


def check_layout(s, geo, layout):
    """Points at SPOTS of the part of the picture the window shows. Each time
    the host pixel the guest pointed at, the host's own cursor and the cursor
    the guest drew have to be one spot, and the picture has to have the
    shape of the host's screen. Where they part, what the guest sent and
    where it drew the cursor against its own pointer say which side it is.

    Problems found, and a summary of the layout for the report."""
    g, h = s.guest, s.host
    mon = h.monitor
    ox, oy = mon["position"]["x"], mon["position"]["y"]
    hw, hh = mon["size"]["width"], mon["size"]["height"]
    fw, fh = geo["frame"]
    pl, pt, pw, ph = geo["pic"]
    vl, vt, vw, vh = geo["view"]
    if fw <= 1 or pw <= 0:
        return [f"{layout}: no picture"], f"{layout} no picture"
    problems = []
    if misshapen((fw, fh), (hw, hh)) > 3.5:
        problems.append(f"{layout}: a {fw}x{fh} picture of a {hw}x{hh} screen")
    if abs(pw / fw - ph / fh) * max(fw, fh) > 1.5:
        problems.append(f"{layout}: a {fw}x{fh} picture drawn {pw:.0f}x{ph:.0f}")
    # One picture pixel and one CSS pixel, in host pixels, and one for rounding.
    tol = math.ceil(hw / fw + hw / pw) + 1
    left, right = max(pl, vl) + 8, min(pl + pw, vl + vw) - 8
    top, bottom = max(pt, vt) + 8, min(pt + ph, vt + vh) - 8
    # None until a step could be measured at all: a host that sends no
    # cursor shape leaves nothing drawn to compare.
    worst = dict.fromkeys(MISSES)
    missed = {kind: [] for kind in MISSES}

    def miss(kind, off, what):
        worst[kind] = max(worst[kind] or 0.0, off)
        if off > tol:
            missed[kind].append(what)

    aimed, before = 0, h.cursor()
    for fx, fy in SPOTS:
        # The host pixel under the spot, and its middle on the guest's screen.
        px = min(hw - 1, max(0, int((left + fx * (right - left) - pl) / pw * hw)))
        py = min(hh - 1, max(0, int((top + fy * (bottom - top) - pt) / ph * hh)))
        x, y = pl + (px + 0.5) / hw * pw, pt + (py + 0.5) / hh * ph
        if g.js(POINTER_JS % (json.dumps("pointermove"), x, y), window=s.view) != "screen":
            continue  # the toolbar is over it
        aimed += 1
        aim = (ox + px, oy + py)
        got = settle(h, before)
        before = got
        sent = g.js(SPY_MOVE_JS, window=s.view)
        if sent:
            at = (ox + sent[0] / 65535 * hw, oy + sent[1] / 65535 * hh)
            miss("sent", max(abs(at[0] - aim[0] - 0.5), abs(at[1] - aim[1] - 0.5)),
                 f"{aim} sent as {at[0]:.0f},{at[1]:.0f}")
        if got is not None:
            miss("host", max(abs(got[0] - aim[0]), abs(got[1] - aim[1])), f"{aim} went to {got}")
        now = g.js(VIEW_GEOMETRY_JS, window=s.view)
        if now["shape"] and now["layer"]:
            sw, sh, hx, hy = now["shape"]
            ll, lt, lw, lh = now["layer"]
            hot = (ll + hx * lw / sw, lt + hy * lh / sh)
            miss("layer", max(abs(hot[0] - x), abs(hot[1] - y)) * hw / pw,
                 f"pointer {x:.0f},{y:.0f} drawn at {hot[0]:.0f},{hot[1]:.0f} (CSS px)")
            if got is not None:
                drawn = (ox + (hot[0] - pl) / pw * hw, oy + (hot[1] - pt) / ph * hh)
                miss("drawn", max(abs(drawn[0] - got[0]), abs(drawn[1] - got[1])),
                     f"drawn at {drawn[0]:.0f},{drawn[1]:.0f}, the host's at {got}")
        elif now["shape"] and not h.wayland:
            missed["layer"].append(f"the guest drew no cursor at {x:.0f},{y:.0f}")
    if not aimed:
        problems.append(f"{layout}: nothing of the picture to point at outside the toolbar")
    for kind, what in MISSES.items():
        if missed[kind]:
            problems.append(f"{layout}: {what} {len(missed[kind])}/{aimed}x, worst {worst[kind]:.0f}px "
                            f"(tol {tol}): {missed[kind][0]}")
    summary = (f"{layout} {fw}x{fh} drawn {pw:.0f}x{ph:.0f}: "
               + " ".join(f"{kind} {'-' if worst[kind] is None else f'{worst[kind]:.0f}'}" for kind in MISSES)
               + f" (tol {tol})")
    return problems, summary


def test_layouts(session, request):
    s = live(session)
    if s.picture_error:
        fail(f"no picture to aim at ({s.picture_error})")
    mark = s.host.log_mark()
    problems, said = [], []
    try:
        for layout, how in LAYOUTS:
            found, summary = check_layout(s, lay_out(s, **how), layout)
            problems += found
            said.append(summary)
    finally:
        lay_out(s)
    mon = s.host.monitor["size"]
    if problems:
        fail(with_log(" | ".join(problems) + f" | host {mon['width']}x{mon['height']}", s, mark))
    note(request, "; ".join(said))


def screen_of(h):
    size = h.refresh_monitor()["size"]
    return size["width"], size["height"]


def switches(s, original):
    """How to change the host's screen mid-session, as [(width, height,
    apply)]: the product's own switch where the host offers one (ADR 0048),
    else the machine's own way (agent.py `set_resolution`), else none."""
    peer = s.view_peer()
    try:
        offered = (s.view_ipc("host_display_modes", {"peer": peer}) or {}).get("modes") or []
    except Refused:
        offered = []
    if offered:
        by_size = {}
        for mode in offered:
            size = (mode["width"], mode["height"])
            if size not in by_size or mode["refresh_hz"] > by_size[size]["refresh_hz"]:
                by_size[size] = mode
        shape = original[0] / original[1]
        # Other shapes than the screen's own, the largest no wider than it
        # first: a mode past the screen's own is a virtual adapter's guess.
        picks = sorted((m for size, m in by_size.items() if size != original and size[0] >= 800
                        and abs(size[0] / size[1] - shape) > 0.05),
                       key=lambda m: (m["width"] > original[0], -m["width"]))
        chosen, shapes = [], set()
        for mode in picks:
            if round(mode["width"] / mode["height"], 2) not in shapes:
                shapes.add(round(mode["width"] / mode["height"], 2))
                chosen.append(mode)
        back = by_size.get(original)

        def apply(mode):
            return lambda: s.view_ipc("host_display_set_mode", {"args": {"peer": peer, "mode_id": mode["id"]}})

        steps = [(m["width"], m["height"], apply(m)) for m in chosen[:2]]
        return steps, (apply(back) if back else None)
    if s.host.set_resolution(*original):
        steps = [(w, h, lambda w=w, h=h: s.host.set_resolution(w, h)) for w, h in RESIZES if (w, h) != original]
        return steps, lambda: s.host.set_resolution(*original)
    return [], None


def test_resize(session, request):
    s = live(session)
    h = s.host
    if s.picture_error:
        fail(f"no picture to aim at ({s.picture_error})")
    if not h.cfg.get("resize", True):
        pytest.skip(f"{h.name}'s screen is somebody's desk (hosts.toml resize = false)")
    original = screen_of(h)
    steps, restore = switches(s, original)
    if not steps:
        pytest.skip(f"no way to change {h.name}'s resolution: no display modes offered, no agent switch")
    mark = h.log_mark()
    problems, said = [], []
    lay_out(s)
    try:
        for width, height, switch in steps:
            was = screen_of(h)
            switch()
            deadline = time.monotonic() + 20
            screen = was
            while screen != (width, height) and time.monotonic() < deadline:
                time.sleep(0.5)
                screen = screen_of(h)
            if screen == was:
                problems.append(f"{width}x{height}: the host's screen stayed {screen[0]}x{screen[1]}")
                continue
            # A screen settles before its picture does; give it a moment more.
            time.sleep(1.0)
            screen = screen_of(h)
            # The picture follows the screen: the guest gets frames of its new
            # shape within a few seconds, or never.
            deadline = time.monotonic() + 15
            geo = settled(s)
            while misshapen(geo["frame"], screen) > 3.5 and time.monotonic() < deadline:
                geo = settled(s)
            found, summary = check_layout(s, geo, f"{screen[0]}x{screen[1]}")
            problems += found
            said.append(summary)
    finally:
        if restore:
            restore()
        deadline = time.monotonic() + 20
        while screen_of(h) != original and time.monotonic() < deadline:
            time.sleep(0.5)
        settled(s)
    if problems:
        fail(with_log(" | ".join(problems) + f" | host {original[0]}x{original[1]} at the start", s, mark))
    note(request, "; ".join(said))


# ── 3d ──────────────────────────────────────────────────────────────────────

# What the host's tracker is painted, in turn: its own colour and one far from
# it in every channel. An even number of changes leaves it as it was.
STILL_COLOURS = ["#202020", "#fffbe6"]
STILL_CHANGES = 6
# How long the host's screen is left alone before each change: nothing of the
# last one may still be on its way, or a held picture would be pushed out by it.
STILL_REST_S = 1.5
# How long after the network's one-way delay a change may take to show, and
# how long the guest watches for one before it counts as never shown.
STILL_BUDGET_MS = 250
STILL_TIMEOUT_MS = 4000


def rgb(colour):
    return [int(colour[i:i + 2], 16) for i in (1, 3, 5)]


def test_still(session, request):
    """One change on a still screen, shown by itself: a picture a decoder
    holds until the next one pushes it out shows every keystroke one
    keystroke late, and the last one not at all (ADR 0154, ADR 0155)."""
    s = live(session)
    g, h = s.guest, s.host
    if s.picture_error:
        fail(f"no picture to watch ({s.picture_error})")
    mark = h.log_mark()
    v = g.js(VIEW_STATE_JS, window=s.view)
    mon = h.monitor
    ox, oy = mon["position"]["x"], mon["position"]["y"]
    k = v["w"] / mon["size"]["width"]  # picture pixels per host pixel
    tx, ty = h.tracker_point()
    side = max(8, round(40 * k))
    box = (round((tx - ox) * k) - side // 2, round((ty - oy) * k) - side // 2, side, side)
    host_off, host_err = h.clock_offset()
    guest_off, guest_err = g.clock_offset(window=s.view)
    err = host_err + guest_err
    lags, problems = [], []

    def shown():
        r = g.js(STILL_WATCH_READ_JS, window=s.view)
        return r if r and r["done"] else None

    # The tracker has to be what the picture shows there, or nothing painted
    # on it can be seen.
    g.js(STILL_WATCH_JS % (*box, json.dumps(rgb(STILL_COLOURS[-1])), 1000), window=s.view)
    if not g.wait(shown, 5, "the guest's watch never answered")["at"]:
        fail(with_log(f"the picture at the host's tracker ({box}) is not the tracker's colour: something covers it",
                      s, mark))
    try:
        for i in range(STILL_CHANGES):
            colour = STILL_COLOURS[i % len(STILL_COLOURS)]
            time.sleep(STILL_REST_S)
            g.js(STILL_WATCH_JS % (*box, json.dumps(rgb(colour)), STILL_TIMEOUT_MS), window=s.view)
            painted = h.js(STILL_PAINT_JS % json.dumps(colour))
            seen = g.wait(shown, STILL_TIMEOUT_MS / 1000 + 5, "the guest's watch never finished")
            if seen["at"] is None:
                problems.append(f"change {i + 1} ({colour}) not shown within {STILL_TIMEOUT_MS}ms")
            else:
                lags.append((seen["at"] - guest_off) - (painted - host_off))
    finally:
        h.js(STILL_PAINT_JS % json.dumps(STILL_COLOURS[-1]))
    # Read now: right after a connect the path has no round trip measured yet.
    rtt = (g.ipc("connection_stats") or [{}])[0].get("rtt_ms") or 0
    budget = rtt / 2 + STILL_BUDGET_MS + err
    late = [lag for lag in lags if lag > budget]
    if late:
        problems.append(f"{len(late)} of {len(lags)} changes shown later than {budget:.0f}ms "
                        f"(rtt {rtt}ms, +-{err:.0f}): {', '.join(f'{lag:.0f}' for lag in late)}ms")
    said = (f"{len(lags)}/{STILL_CHANGES} changes shown, "
            + (f"{min(lags):.0f}/{sorted(lags)[len(lags) // 2]:.0f}/{max(lags):.0f}ms min/p50/max " if lags else "")
            + f"(rtt {rtt}ms, +-{err:.0f}) {s.stats()}")
    if problems:
        fail(with_log(" | ".join(problems) + f" | {said}", s, mark))
    note(request, said)


# ── 4 ───────────────────────────────────────────────────────────────────────


def is_modifier(code):
    return code.startswith(("Control", "Shift", "Alt", "Meta"))


def mods_of(downs, code, key):
    """Modifier sets `downs` pressed the key of a chord with ('-' for none).
    A machine that types by character rather than by position reports no
    `code`, so the character stands in for it."""
    return [m or "-" for k, c, m in downs if c == code or (not c and k.lower() == key)]


def type_combos(guest, view, combos):
    """Types `combos` into the guest's view; returns how many key events that was."""
    count = 0
    for combo in combos:
        events = synthetic_events(combo)
        guest.js(KEYS_JS % json.dumps(events), window=view)
        count += len(events)
        time.sleep(0.05)
    return count


def app_on_top(h):
    """Whether the app's own window has the host's keyboard, as the host's
    desktop says (Windows); True where the agent cannot tell."""
    return (h.foreground() or {}).get("app", True)


def focus_tracker(s):
    """Gives the host's tracker the host's keyboard: raised by tauri-pilot,
    else clicked by the host's agent (Windows, where a raised WebView2 still
    lacks the keyboard), else clicked through the session like a person
    would. The page's own `hasFocus()` is not trusted alone: under another
    program's window it goes on answering true."""
    g, h = s.guest, s.host
    if h.focus_tracker() and app_on_top(h):
        return True
    if h.os_click().get("at"):
        time.sleep(0.4)
        if h.tracker_reset(block=False) and app_on_top(h):
            return True
    point = None if s.picture_error else s.view_point(*h.tracker_point())
    if point is None:
        return False
    for kind in ("pointermove", "pointerdown", "pointerup"):
        g.js(POINTER_JS % (json.dumps(kind), *point), window=s.view)
    time.sleep(0.6)
    return h.tracker_reset(block=False) and app_on_top(h)


def tracker_or_fail(s, mark):
    """Gives the host's tracker the keyboard, or fails the test saying why not."""
    h = s.host
    if not focus_tracker(s):
        fg = h.foreground()
        on_top = f"; {h.name}'s keyboard is with '{fg['title']}' ({fg['exe']})" if fg and not fg["app"] else ""
        fail(with_log(f"host tracker never got the keyboard focus: neither raising it on {h.os} nor a click "
                      f"gave it one{on_top}; keys untestable", s, mark))


def missing_chords(events, taken):
    """The chords of CHORDS that the tracker's `events` do not show with
    their modifiers, each with what it did see."""
    downs = [(k, c, m) for kind, k, c, m in events if kind == "d" and not is_modifier(c)]
    missing = []
    for combo in CHORDS:
        if combo in taken:
            continue
        code, mods = expected(combo)
        seen = mods_of(downs, code, parse(combo)[1].lower())
        if mods not in seen:
            missing.append(f"{label(combo)}(saw {','.join(seen) or 'nothing'})")
    return missing


def test_keys(session, request):
    s = live(session)
    g, h = s.guest, s.host
    mark = h.log_mark()
    tracker_or_fail(s, mark)
    # A chord another program holds as a global hotkey reaches no window
    # at all, so its absence says nothing about lumepeer.
    taken = h.taken_hotkeys(CHORDS)
    g.js(GRAB_JS % "false", window=s.view)
    g.js(SPY_READ_JS, window=s.view)

    sent_text = type_combos(g, s.view, text_combos(TEXT))
    deadline = time.monotonic() + 8
    got = ""
    while time.monotonic() < deadline:
        got = (h.tracker() or {}).get("text") or ""
        if len(got) >= len(TEXT):
            break
        time.sleep(0.3)
    spy_text = g.js(SPY_READ_JS, window=s.view) or {}

    h.tracker_reset(block=True)
    sent_chords = type_combos(g, s.view, CHORDS)
    time.sleep(1.5)
    events = (h.tracker() or {}).get("keys") or []
    spy_chords = g.js(SPY_READ_JS, window=s.view) or {}
    h.tracker_reset(block=False)

    missing = missing_chords(events, taken)
    problems = []
    if got != TEXT:
        problems.append(f'text want "{TEXT}" got "{got}"')
    tested = len(CHORDS) - len(taken)
    if missing:
        problems.append(f"chords missing {len(missing)}/{tested}: " + " ".join(missing))
    untested = (f" | untested, global hotkeys of another program on {h.name}: " + " ".join(label(c) for c in taken)
                if taken else "")
    if problems:
        guest = (f"guest sent {guest_calls(spy_text, 'input_press')} for {sent_text} key events (text), "
                 f"{guest_calls(spy_chords, 'input_press')} for {sent_chords} (chords)")
        fail(with_log(" | ".join(problems + [guest]) + untested, s, mark))
    note(request, f"text ok, {tested} chords ok{untested}")


# ── 5 ───────────────────────────────────────────────────────────────────────

PASTE = "lumepeer"
# Select all, copy, to the end, paste: the tracker's text doubles only if the
# host acted on the chords as the commands they are, not merely saw keys.
COPY_PASTE = ["Control+a", "Control+c", "Control+End", "Control+v"]


def test_hotkeys(session, request):
    s = live(session)
    g, h = s.guest, s.host
    if g.os != "windows":
        pytest.skip(f"no keyboard grab on a {g.os} guest")
    if s.picture_error:
        fail(f"no picture to click into ({s.picture_error})")
    mark, gmark = h.log_mark(), g.log_mark()
    tracker_or_fail(s, mark)
    taken = h.taken_hotkeys(CHORDS)
    # On, as it is by default: the keys test released it for the whole app.
    g.js(GRAB_JS % "true", window=s.view)
    # A person's click into the picture, on the host's tracker, is what gives
    # the view the keyboard and puts the grab in charge of it.
    x, y = s.view_point(*h.tracker_point())
    dpr = g.js(VIEW_STATE_JS, window=s.view)["dpr"]
    click = g.os_click(view=True, x=x * dpr, y=y * dpr)
    if not click.get("focused"):
        fail(f"a click into {g.name}'s view window did not give it the keyboard: {click}")
    time.sleep(0.5)
    if not g.grab_live():
        fail(with_logs(f"{g.name}'s keyboard grab is not live after a click into its view", [g], {g.name: gmark}))

    h.tracker_reset(block=True)
    g.js(SPY_READ_JS, window=s.view)
    pressed = g.press_keys(CHORDS)
    time.sleep(1.5)
    events = (h.tracker() or {}).get("keys") or []
    spy = g.js(SPY_READ_JS, window=s.view) or {}
    missing = missing_chords(events, taken)
    grab_after = "live" if g.grab_live() else "NOT live"

    h.tracker_reset(block=False, text=PASTE)
    pasted = g.press_keys(COPY_PASTE)
    deadline = time.monotonic() + 5
    got = ""
    while time.monotonic() < deadline:
        got = (h.tracker() or {}).get("text") or ""
        if got == PASTE * 2:
            break
        time.sleep(0.3)
    h.tracker_reset(block=False)

    problems = []
    if missing:
        problems.append(f"chords missing {len(missing)}/{len(CHORDS) - len(taken)}: " + " ".join(missing))
    if got != PASTE * 2:
        problems.append(f'Ctrl+A,C,End,V on "{PASTE}" left "{got}", want "{PASTE * 2}"')
    untested = (f" | untested, global hotkeys of another program on {h.name}: " + " ".join(label(c) for c in taken)
                if taken else "")
    if problems:
        on_top = (pressed.get("foreground") or {}).get("title")
        guest = (f"guest pressed {pressed.get('pressed')}/{sum(len(os_events(c)) for c in CHORDS)} key events "
                 f"(copy/paste {pasted.get('pressed')}/{sum(len(os_events(c)) for c in COPY_PASTE)}), its grab "
                 f"is {grab_after}, '{on_top}' has its keyboard; the view forwarded "
                 f"{guest_calls(spy, 'input_press')} itself (the grab sends chords; Ctrl/Alt/Shift are "
                 f"the view's to see and drop)")
        fail(with_logs(" | ".join(problems + [guest]) + host_flags(h, s.peer) + untested, [g, h],
                       {g.name: gmark, h.name: mark}))
    note(request, f"{len(CHORDS) - len(taken)} chords ok through the grab, copy/paste ok{untested}")


# ── 6 ───────────────────────────────────────────────────────────────────────

# A sum in the host's own shell, `%COMSPEC%` on Windows and `$SHELL`
# elsewhere (ADR 0079): the answer is nowhere in what was typed, so seeing it
# means the shell ran the line.
SUM = {"windows": "set /a 4200+37", "unix": "echo $((4200+37))"}
ANSWER = "4237"
PROMPT_WAIT = 10  # seconds


def terminal_screen(guest, view):
    """What the guest's terminal window shows: `text`, `state`, `hidden`."""
    screen = guest.js(TERMINAL_SCREEN_JS, window=view) or {}
    return {"text": screen.get("text") or "", "state": screen.get("state"), "hidden": screen.get("hidden")}


def arrived(guest, view):
    """What the terminal's polls brought the window since the spy was last read."""
    return guest.js("(window.__e2eSpy || {}).termText || ''", window=view) or ""


def screen_tail(text):
    text = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07", "", text)  # what a terminal draws, not its escapes
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    return " / ".join(lines[-2:])[:160] or "blank"


def terminal_calls(spy):
    term = (spy or {}).get("term") or {}
    return (f"{guest_calls(spy, 'terminal_poll')}, polls brought {term.get('output', 0)} output bytes, "
            f"opened={term.get('opened', 0)} closed={term.get('closed', 0)} refused={term.get('refused', 0)}")


def terminal_active(host, peer):
    """The host's own account: whether this guest has a shell running there."""
    row = next((x for x in sessions_of(host) if x.get("peer_label") == peer), None)
    return row and row.get("terminal_active")


def test_terminal(session, request):
    s = live(session)
    g, h = s.guest, s.host
    # Connecting for the terminal is reconnecting to a remembered host
    # (ADR 0101), and the guest remembers the host once this session's view
    # closes: the session ends here, which is why this test comes last.
    remembered = g.js("new URLSearchParams(location.search).get('host')", window=s.view)
    disconnect(s)
    if not remembered:
        fail(f"{g.name}'s view window names no remembered host to reconnect to")
    g.wait(lambda: any(r["peer_label"] == remembered for r in g.ipc("connection_history")), 15,
           "never remembered the host after the session")
    t = connect(g, h, 0, remembered=remembered)
    if t.connect_error:
        fail(f"connect for the terminal: {t.connect_error}")
    mark = h.log_mark()
    # What reached the window and what it drew are checked apart: a window
    # that is hidden, or under a lock screen, draws nothing, whatever it got.
    locked = g.screen_locked()
    try:
        # The shell speaks first; nothing is typed until it has.
        start = time.monotonic()
        while True:
            got, screen = arrived(g, t.view), terminal_screen(g, t.view)
            drawn = screen["text"].strip()
            if ((got or drawn) and (drawn or screen["hidden"] or locked)) or time.monotonic() - start > PROMPT_WAIT:
                break
            time.sleep(0.3)
        prompt_secs = time.monotonic() - start
        spy_prompt = g.js(SPY_READ_JS, window=t.view) or {}
        # The spy goes in once the window exists, so a very quick prompt can
        # be past it and only on the screen.
        prompt_arrived = spy_prompt.get("termText") or screen["text"]
        prompt_screen = screen
        active = terminal_active(h, t.peer)

        command = SUM["windows" if h.os == "windows" else "unix"]
        typed = g.js(TERMINAL_TYPE_JS % json.dumps(command + "\r"), window=t.view)
        deadline = time.monotonic() + 10
        while True:
            got, screen = arrived(g, t.view), terminal_screen(g, t.view)
            if ANSWER in got and (ANSWER in screen["text"] or screen["hidden"] or locked):
                break
            if time.monotonic() > deadline:
                break
            time.sleep(0.3)
        spy_command = g.js(SPY_READ_JS, window=t.view) or {}
        answer_arrived = ANSWER in (spy_command.get("termText") or "")

        g.js(TERMINAL_CLOSE_JS, window=t.view)
        deadline = time.monotonic() + 10
        while terminal_active(h, t.peer) and time.monotonic() < deadline:
            time.sleep(0.3)
        still = terminal_active(h, t.peer)

        problems = []
        if not prompt_arrived.strip():
            problems.append(f"the terminal stayed blank for {PROMPT_WAIT}s with nothing typed: no output reached "
                            f"the window (status '{prompt_screen['state']}'; {terminal_calls(spy_prompt)})")
        elif not prompt_screen["text"].strip() and not prompt_screen["hidden"] and not locked:
            problems.append(f"the window got the shell's prompt ({screen_tail(prompt_arrived)}) but its terminal "
                            f"showed nothing for {PROMPT_WAIT}s")
        if not active:
            problems.append(f"the host's session had no shell running (terminal_active={active}) once it opened")
        if not answer_arrived:
            problems.append(f"'{command}' typed ({typed} keys): {ANSWER} never reached the window (status "
                            f"'{screen['state']}'; {guest_calls(spy_command, 'terminal_input')}; "
                            f"{terminal_calls(spy_command)}); it got: {screen_tail(spy_command.get('termText') or '')}")
        elif ANSWER not in screen["text"] and not screen["hidden"] and not locked:
            problems.append(f"{ANSWER} reached the window but its terminal never showed it; screen: "
                            f"{screen_tail(screen['text'])}")
        if still:
            problems.append("the host still ran the shell 10s after Close")
        blind = "screen locked" if locked else "window hidden" if prompt_screen["hidden"] or screen["hidden"] else ""
        untested = f" | drawing untested, {g.name}: {blind}" if blind else ""
        if problems:
            fail(with_log(" | ".join(problems) + untested, t, mark))
        shown = prompt_screen["text"] if prompt_screen["text"].strip() else prompt_arrived
        note(request, f"prompt after {prompt_secs:.1f}s ({screen_tail(shown)}), {command} -> {ANSWER}, "
                      f"Close ended the shell{untested}")
    finally:
        disconnect(t)
