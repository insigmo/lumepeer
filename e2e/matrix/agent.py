#!/usr/bin/env python3
"""Per-machine helper of the lumepeer e2e matrix (e2e/matrix/README.md).

Runs on every machine of the matrix, either locally or at the far end of an
`ssh -T`, and answers one JSON request per stdin line with one JSON line on
stdout. The app's tauri-pilot socket is local to each machine (a Unix socket,
or a named pipe on Windows), so something local has to talk to it. That is
this file, and it is why a single pytest process on Windows can drive the
app on a Mac and a Linux box.

Standard library only, because this file is copied as-is to machines that
have nothing but python3.
"""

import glob
import json
import os
import plistlib
import re
import shutil
import socket
import subprocess
import sys
import threading
import time

IDENTIFIER = "io.insigmo.lumepeer"
WINDOWS = os.name == "nt"
MACOS = sys.platform == "darwin"
# `dwExtraInfo` of every key press_keys injects ("LUME"). A guest's keyboard
# grab leaves injected keys alone except these, and only in a pilot build
# (E2E_MARK in crates/guestkeys/src/windows_hook.rs).
E2E_MARK = 0x4C554D45
MAIN_TITLE = "Lumepeer"
VIEW_TITLE = "Lumepeer — remote screen"

# Variables that tie a process to the logged-in graphical session on Linux.
# An ssh login has none of them, and an app started without them has no
# display to open and no portal to ask.
SESSION_VARS = (
    "DISPLAY", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS",
    "XAUTHORITY", "XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP",
    "DESKTOP_SESSION", "KDE_FULL_SESSION", "KDE_SESSION_VERSION",
)
# `gsd-`/`csd-media-keys`: GNOME and Cinnamon on Wayland, whose compositors
# carry no display variables of their own; their settings daemons do.
SESSION_PROCESSES = ("plasmashell", "kwin_wayland", "gnome-shell", "xfce4-session", "labwc", "Xorg", "gsd-media-keys",
                     "csd-media-keys", "cinnamon")


class State:
    pid = None
    exe = None
    socket = None
    work = None
    wake_heard = []


def work_dir():
    base = os.environ.get("LOCALAPPDATA") if WINDOWS else os.path.expanduser("~")
    path = os.path.join(base, "lumepeer-e2e" if WINDOWS else ".lumepeer-e2e")
    os.makedirs(path, exist_ok=True)
    return path


def run(cmd, timeout=30):
    out = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    return out.stdout.strip()


# ── the graphical session ───────────────────────────────────────────────────


def windows_session_id():
    import ctypes

    sid = ctypes.c_ulong()
    ctypes.windll.kernel32.ProcessIdToSessionId(os.getpid(), ctypes.byref(sid))
    return sid.value


def linux_session_env():
    """The environment of a process in the user's graphical session."""
    uid = os.getuid()
    candidates = []
    for proc in glob.glob("/proc/[0-9]*"):
        try:
            if os.stat(proc).st_uid != uid:
                continue
            with open(os.path.join(proc, "comm")) as f:
                comm = f.read().strip()
            if comm not in SESSION_PROCESSES:
                continue
            with open(os.path.join(proc, "environ"), "rb") as f:
                raw = f.read().split(b"\0")
        except OSError:
            continue
        env = dict(item.decode(errors="replace").split("=", 1) for item in raw if b"=" in item)
        picked = {k: env[k] for k in SESSION_VARS if k in env}
        if "WAYLAND_DISPLAY" in picked or "DISPLAY" in picked:
            candidates.append((SESSION_PROCESSES.index(comm), picked))
    candidates.sort(key=lambda c: c[0])
    if candidates:
        return candidates[0][1]
    # Started from inside a session (a terminal there, or WSLg): this
    # process already has what it needs.
    own = {k: os.environ[k] for k in SESSION_VARS if k in os.environ}
    return own if "WAYLAND_DISPLAY" in own or "DISPLAY" in own else {}


def mac_screen_locked():
    """Whether the Mac's screen is locked. Its windows are hidden then, so a
    webview draws nothing, and the system refuses to capture the screen."""
    try:
        root = plistlib.loads(run(["ioreg", "-n", "Root", "-d1", "-a"]).encode())
    except (plistlib.InvalidFileException, ValueError, OSError):
        return None
    users = root.get("IOConsoleUsers", [])
    return any(u.get("CGSSessionScreenIsLocked", False) for u in users if u.get("kCGSSessionOnConsoleKey"))


def linux_screen_locked():
    """Whether this user's graphical session is locked, as logind has it. A
    Wayland compositor sends no frames to a window under the lock screen, so
    a webview there draws nothing, though its page still calls itself
    visible."""
    for line in run(["loginctl", "list-sessions", "--no-legend"]).splitlines():
        props = dict(kv.split("=", 1) for kv in run(
            ["loginctl", "show-session", line.split()[0], "-p", "Type", "-p", "User", "-p", "LockedHint"]
        ).splitlines() if "=" in kv)
        if props.get("Type") in ("wayland", "x11") and props.get("User") == str(os.getuid()):
            return props.get("LockedHint") == "yes"
    return None


def op_hello(_):
    info = {"platform": sys.platform, "host": socket.gethostname(), "python": sys.version.split()[0]}
    if WINDOWS:
        info["os"] = "windows"
        info["version"] = "Windows " + run(["cmd", "/c", "ver"]).split("Version ")[-1].rstrip("]")
        info["session0"] = windows_session_id() == 0
    elif MACOS:
        info["os"] = "macos"
        info["version"] = "macOS " + run(["sw_vers", "-productVersion"]) + " " + os.uname().machine
        info["locked"] = mac_screen_locked()
    else:
        info["os"] = "linux"
        env = linux_session_env()
        info["session"] = env.get("XDG_SESSION_TYPE", "none")
        info["desktop"] = env.get("XDG_CURRENT_DESKTOP", "")
        info["version"] = run(["sh", "-c", ". /etc/os-release; echo $PRETTY_NAME"]) + " " + os.uname().machine
        info["locked"] = linux_screen_locked()
        if not env:
            info["error"] = "no graphical session found (nobody logged in at the screen?)"
    return info


# ── starting and stopping the app ───────────────────────────────────────────


def processes_of(exe):
    """Pids of processes running `exe` (an absolute path)."""
    if WINDOWS:
        path = exe.replace("'", "''")
        script = (
            "Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -eq '%s' } "
            "| ForEach-Object { $_.ProcessId }" % path
        )
        out = run(["powershell", "-NoProfile", "-NonInteractive", "-Command", script])
    else:
        out = run(["pgrep", "-f", exe.rstrip("/") + ("/Contents/MacOS/" if exe.endswith(".app") else "")])
    return [int(p) for p in out.split() if p.isdigit()]


def kill(pids):
    for pid in pids:
        if WINDOWS:
            run(["taskkill", "/PID", str(pid), "/T", "/F"])
        else:
            try:
                os.kill(pid, 15)
            except OSError:
                pass
    # taskkill returns before the process is gone, and until it is, its log
    # stays open and cannot be deleted.
    deadline = time.time() + 5
    while time.time() < deadline and any(alive(p) for p in pids):
        time.sleep(0.2)
    for pid in pids if not WINDOWS else ():
        try:
            os.kill(pid, 9)
        except OSError:
            pass


def alive(pid):
    if WINDOWS:
        return str(pid) in run(["tasklist", "/FI", "PID eq %d" % pid, "/NH"])
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return True


def spawn_windows(exe, env, stdout, args=()):
    # A debug build is a console program: detached, it gets no console window
    # and its log still reaches `stdout`.
    flags = subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP
    subprocess.Popen([exe, *args], env=env, stdout=open(stdout, "w"), stderr=subprocess.STDOUT,
                     stdin=subprocess.DEVNULL, creationflags=flags, cwd=os.path.dirname(exe))


def in_session(args, task, wait=0):
    """Runs this file with `args` in the logged-in user's session, elevated,
    through a scheduled task: the way out of sshd's session 0."""
    pythonw = os.path.join(os.path.dirname(sys.executable), "pythonw.exe")
    cmd = [pythonw if os.path.exists(pythonw) else sys.executable, os.path.abspath(__file__)] + args
    run(["schtasks", "/Create", "/F", "/TN", task, "/SC", "ONCE", "/ST", "23:59", "/RL", "HIGHEST", "/IT",
         "/TR", " ".join('"%s"' % part for part in cmd)])
    out = subprocess.run(["schtasks", "/Run", "/TN", task], capture_output=True, text=True)
    if out.returncode != 0:
        raise RuntimeError("schtasks /Run failed: " + (out.stderr or out.stdout).strip())
    time.sleep(wait)


def socket_path(env):
    if WINDOWS:
        return r"\\.\pipe\tauri-pilot-" + IDENTIFIER
    runtime = env.get("XDG_RUNTIME_DIR")
    if runtime and os.path.isdir(runtime) and os.stat(runtime).st_mode & 0o077 == 0:
        return os.path.join(runtime, "tauri-pilot-%s.sock" % IDENTIFIER)
    return "/tmp/tauri-pilot-%s.sock" % IDENTIFIER


def op_start(req):
    exe = os.path.abspath(os.path.expanduser(req["exe"]))
    if not os.path.exists(exe):
        raise RuntimeError("no app at %s: run e2e/matrix/deploy.sh first" % exe)
    args = req.get("args") or []
    if args and MACOS:
        # A Mac hands a link over as an event, not as an argument.
        raise RuntimeError("the app takes no command line arguments on macOS")
    kill(processes_of(exe))
    work = State.work = work_dir()
    logs = os.path.join(work, "logs")
    shutil.rmtree(logs, ignore_errors=True)
    os.makedirs(logs, exist_ok=True)
    # A test identity of its own, so the e2e node never publishes the NodeId
    # of the client installed on the same machine; and permission to run
    # beside that client (both exist only in a pilot build).
    env = {
        "LUMEPEER_ALLOW_SECOND_INSTANCE": "1",
        "LUMEPEER_KEYSTORE": "file",
        "LUMEPEER_KEYSTORE_PATH": os.path.join(work, "identity.keystore"),
        "LUMEPEER_LOG_DIR": logs,
        "RUST_LOG": req.get("rust_log", "info"),
        "NO_COLOR": "1",
    }
    extra = req.get("env") or {}
    env.update(extra)
    stdout = os.path.join(logs, "stdout.txt")

    if WINDOWS and windows_session_id() == 0:
        # sshd hands out session 0, which has no desktop: nothing started from
        # here could capture a screen or show a window. A scheduled task runs
        # this file again in the logged-in user's session, elevated like the
        # shipped client (ADR 0057), and that starts the app.
        spec = os.path.join(work, "launch.json")
        with open(spec, "w") as f:
            json.dump({"exe": exe, "env": env, "stdout": stdout, "args": args}, f)
        in_session(["--launch", spec], "LumepeerE2E")
    elif WINDOWS:
        # Beside the installed client, which runs elevated and cannot be
        # stopped from an unelevated shell: no UAC prompt nobody is there to
        # accept. A host injecting into its own window needs no elevation.
        spawn_windows(exe, dict(os.environ, __COMPAT_LAYER="RunAsInvoker", **env), stdout, args)
    elif MACOS and exe.endswith(".app"):
        # Through LaunchServices, so the app is its own "responsible process"
        # and the Screen Recording / Accessibility grants given to it apply.
        # Started straight from sshd, TCC would attribute it to sshd.
        cmd = ["open", "-n", exe, "--stdout", stdout, "--stderr", stdout]
        for key, value in env.items():
            cmd += ["--env", "%s=%s" % (key, value)]
        subprocess.run(cmd, check=True, timeout=30)
    else:
        full = dict(os.environ, **env)
        if not MACOS:
            session = linux_session_env()
            if not session:
                raise RuntimeError("no graphical session to start the app in")
            full.update(session)
            # Its own data and config, so it does not share the history or
            # the address book of an installed client. XDG_RUNTIME_DIR stays
            # the session's: the Wayland socket and the portal live there.
            for var, sub in (("XDG_DATA_HOME", "data"), ("XDG_CONFIG_HOME", "config"), ("XDG_CACHE_HOME", "cache")):
                full[var] = os.path.join(work, sub)
                os.makedirs(full[var], exist_ok=True)
            full.update(extra)
            full = {k: v for k, v in full.items() if v != ""}
        subprocess.Popen([exe, *args], env=full, stdout=open(stdout, "w"), stderr=subprocess.STDOUT,
                         stdin=subprocess.DEVNULL, start_new_session=True, cwd=os.path.dirname(exe))
        env = full

    State.exe = exe
    State.socket = socket_path(env)
    deadline = time.time() + 20
    while time.time() < deadline:
        pids = processes_of(exe)
        if pids:
            State.pid = pids[0]
            return {"pid": State.pid, "socket": State.socket}
        time.sleep(0.5)
    raise RuntimeError("the app did not start; %s" % tail_text(stdout, 5))


def op_stop(_):
    if State.exe:
        kill(processes_of(State.exe))
    return {"stopped": True}


def op_alive(_):
    return {"alive": bool(State.exe and processes_of(State.exe))}


def click(x, y):
    """A left click at screen pixel x, y; False if the cursor would not go there."""
    import ctypes

    user32 = ctypes.windll.user32
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))  # physical pixels
    moved = user32.SetCursorPos(x, y)
    user32.mouse_event(2, 0, 0, 0, 0)
    user32.mouse_event(4, 0, 0, 0, 0)
    return bool(moved)



def foreground(_):
    """Title, pid and executable of the window that has the keyboard."""
    import ctypes
    from ctypes import wintypes

    user32, kernel32 = ctypes.windll.user32, ctypes.windll.kernel32
    hwnd = user32.GetForegroundWindow()
    title = ctypes.create_unicode_buffer(256)
    user32.GetWindowTextW(hwnd, title, 256)
    pid = wintypes.DWORD()
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    exe = ctypes.create_unicode_buffer(1024)
    size = wintypes.DWORD(1024)
    process = kernel32.OpenProcess(0x1000, False, pid.value)  # PROCESS_QUERY_LIMITED_INFORMATION
    if process:
        kernel32.QueryFullProcessImageNameW(process, 0, exe, ctypes.byref(size))
        kernel32.CloseHandle(process)
    return {"title": title.value, "pid": pid.value, "exe": os.path.basename(exe.value)}


def taken_hotkeys(chords):
    """Which of `chords` ([MOD_* mask, virtual key]) another program holds as
    a global hotkey. Windows hands such a chord's keydown to that program
    and nothing else, so no window, the app's included, ever sees it."""
    import ctypes

    user32 = ctypes.windll.user32
    taken = []
    for mods, vk in chords:
        free = user32.RegisterHotKey(None, 1, mods | 0x4000, vk)  # MOD_NOREPEAT
        if free:
            user32.UnregisterHotKey(None, 1)
        taken.append(not free)
    return taken


def app_window(pids, title):
    """The largest visible top-level window of `pids` titled exactly `title`,
    or None. Largest, because the host's session bar is titled "Lumepeer"
    just like the main window."""
    import ctypes
    from ctypes import wintypes

    user32 = ctypes.windll.user32
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def each(hwnd, _):
        pid = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        text = ctypes.create_unicode_buffer(256)
        user32.GetWindowTextW(hwnd, text, 256)
        if pid.value in pids and user32.IsWindowVisible(hwnd) and text.value == title:
            rect = wintypes.RECT()
            user32.GetWindowRect(wintypes.HWND(hwnd), ctypes.byref(rect))
            found.append(((rect.right - rect.left) * (rect.bottom - rect.top), hwnd))
        return True

    user32.EnumWindows(each, 0)
    return max(found)[1] if found else None


def focus_window(arg):
    """A person's click into the app's window titled `title`, at client pixel
    x, y (the middle when not given), the window raised first. Only a click
    gives a WebView2 page the keyboard, and on a guest it is what arms the
    keyboard grab."""
    import ctypes
    from ctypes import wintypes

    user32 = ctypes.windll.user32
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))  # physical pixels
    user32.GetForegroundWindow.restype = wintypes.HWND
    hwnd = app_window(arg["pids"], arg["title"])
    if not hwnd:
        return {"focused": False, "why": "no window titled %r" % arg["title"]}
    # To the top of the z-order without asking to be activated, which Windows
    # refuses a process that is not in the foreground; another program's
    # window (a VM's, say) would take the click otherwise.
    flags = 0x0001 | 0x0002 | 0x0010  # SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE
    for after in (-1, -2):  # HWND_TOPMOST, then HWND_NOTOPMOST
        user32.SetWindowPos(wintypes.HWND(hwnd), wintypes.HWND(after), 0, 0, 0, 0, flags)
    if arg.get("x") is None:
        client = wintypes.RECT()
        user32.GetClientRect(wintypes.HWND(hwnd), ctypes.byref(client))
        point = wintypes.POINT(client.right // 2, client.bottom // 2)
    else:
        point = wintypes.POINT(int(arg["x"]), int(arg["y"]))
    user32.ClientToScreen(wintypes.HWND(hwnd), ctypes.byref(point))
    time.sleep(0.2)
    answer = {"at": [point.x, point.y]}
    if not click(point.x, point.y):
        # VMware Workstation holding its input grab: the cursor is frozen for
        # every program, the click lands in the VM, and nothing short of a
        # real Ctrl+Alt at that machine lets go (an injected one does not).
        answer["cursor"] = "frozen, a VM's input grab?"
    time.sleep(0.5)
    answer["focused"] = user32.GetForegroundWindow() == hwnd
    return answer


def press_keys(arg):
    """Presses `events` ([scan code, extended, up]) on this desktop's keyboard,
    marked so the guest's grab takes them as a person's, while the view window
    has the keyboard. By scan code, so this machine's layout makes of each
    position what it would of a real key."""
    import ctypes
    from ctypes import wintypes

    class KEYBDINPUT(ctypes.Structure):
        _fields_ = [("wVk", wintypes.WORD), ("wScan", wintypes.WORD), ("dwFlags", wintypes.DWORD),
                    ("time", wintypes.DWORD), ("dwExtraInfo", ctypes.c_size_t)]

    class MOUSEINPUT(ctypes.Structure):  # only for the size of INPUT's union
        _fields_ = [("dx", wintypes.LONG), ("dy", wintypes.LONG), ("mouseData", wintypes.DWORD),
                    ("dwFlags", wintypes.DWORD), ("time", wintypes.DWORD), ("dwExtraInfo", ctypes.c_size_t)]

    class UNION(ctypes.Union):
        _fields_ = [("ki", KEYBDINPUT), ("mi", MOUSEINPUT)]

    class INPUT(ctypes.Structure):
        _fields_ = [("type", wintypes.DWORD), ("u", UNION)]

    user32 = ctypes.windll.user32
    user32.GetForegroundWindow.restype = wintypes.HWND
    hwnd = app_window(arg["pids"], VIEW_TITLE)
    if not hwnd or user32.GetForegroundWindow() != hwnd:
        return {"pressed": 0, "foreground": foreground(None)}
    pressed = 0
    for scan, extended, up in arg["events"]:
        key = INPUT(type=1)  # INPUT_KEYBOARD
        # KEYEVENTF_SCANCODE, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP
        key.u.ki = KEYBDINPUT(0, scan, 0x0008 | (0x0001 if extended else 0) | (0x0002 if up else 0), 0, E2E_MARK)
        pressed += user32.SendInput(1, ctypes.byref(key), ctypes.sizeof(INPUT))
        time.sleep(0.04)  # a person's rhythm
    return {"pressed": pressed, "foreground": foreground(None)}


def raise_exe(arg):
    """Puts the largest visible window of image `exe` (`vmware.exe`, say) on
    top of this desktop, restored if it was minimized, and says where it is
    in physical screen pixels: `rect` [left, top, right, bottom], or `None`
    when no such window is up."""
    import ctypes
    from ctypes import wintypes

    user32, kernel32 = ctypes.windll.user32, ctypes.windll.kernel32
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))  # physical pixels
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def each(hwnd, _):
        if not user32.IsWindowVisible(hwnd) or user32.GetWindow(wintypes.HWND(hwnd), 4):  # GW_OWNER
            return True
        pid = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        exe = ctypes.create_unicode_buffer(1024)
        size = wintypes.DWORD(1024)
        process = kernel32.OpenProcess(0x1000, False, pid.value)  # PROCESS_QUERY_LIMITED_INFORMATION
        if process:
            kernel32.QueryFullProcessImageNameW(process, 0, exe, ctypes.byref(size))
            kernel32.CloseHandle(process)
        if os.path.basename(exe.value).lower() == arg["exe"].lower():
            rect = wintypes.RECT()
            user32.GetWindowRect(wintypes.HWND(hwnd), ctypes.byref(rect))
            found.append(((rect.right - rect.left) * (rect.bottom - rect.top), hwnd))
        return True

    user32.EnumWindows(each, 0)
    if not found:
        return {"rect": None}
    hwnd = wintypes.HWND(max(found)[1])
    if arg.get("minimize"):
        # Out of the way again: a VM left in front keeps the keyboard, and the
        # tests after this one type into the app's own tracker.
        user32.ShowWindow(hwnd, 6)  # SW_MINIMIZE
        return {"rect": None, "minimized": True}
    if user32.IsIconic(hwnd):
        user32.ShowWindow(hwnd, 9)  # SW_RESTORE
    flags = 0x0001 | 0x0002 | 0x0010  # SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE
    for after in (-1, -2):  # HWND_TOPMOST, then HWND_NOTOPMOST
        user32.SetWindowPos(hwnd, wintypes.HWND(after), 0, 0, 0, 0, flags)
    time.sleep(0.3)
    rect = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(rect))
    user32.GetKeyboardLayout.restype = ctypes.c_void_p
    layout = user32.GetKeyboardLayout(user32.GetWindowThreadProcessId(hwnd, None)) or 0
    return {"rect": [rect.left, rect.top, rect.right, rect.bottom], "foreground": foreground(None),
            "layout": "%08x" % (layout & 0xFFFFFFFF)}


def keyboard_layout(arg):
    """Switches the app's view window to keyboard layout `klid` ("00000409"
    for US English, "00000419" for Russian) and says what it was: the guest's
    view makes `key` of every plain keystroke by the layout of its own
    thread, which is whatever the person last switched to."""
    import ctypes
    from ctypes import wintypes

    user32 = ctypes.windll.user32
    user32.GetKeyboardLayout.restype = ctypes.c_void_p
    user32.LoadKeyboardLayoutW.restype = ctypes.c_void_p
    hwnd = app_window(arg["pids"], VIEW_TITLE)
    if not hwnd:
        return {"switched": False, "why": "no view window"}

    class GUITHREADINFO(ctypes.Structure):
        _fields_ = [("cbSize", wintypes.DWORD), ("flags", wintypes.DWORD), ("hwndActive", wintypes.HWND),
                    ("hwndFocus", wintypes.HWND), ("hwndCapture", wintypes.HWND), ("hwndMenuOwner", wintypes.HWND),
                    ("hwndMoveSize", wintypes.HWND), ("hwndCaret", wintypes.HWND), ("rcCaret", wintypes.RECT)]

    # The page's keystrokes are made by the thread of the window that has
    # the keyboard focus, which is WebView2's own, in its own process: that
    # is the one to switch, not the frame's.
    info = GUITHREADINFO(cbSize=ctypes.sizeof(GUITHREADINFO))
    user32.GetGUIThreadInfo(0, ctypes.byref(info))
    target = info.hwndFocus or hwnd
    thread = user32.GetWindowThreadProcessId(wintypes.HWND(target), None)
    before = user32.GetKeyboardLayout(thread) or 0
    layout = user32.LoadKeyboardLayoutW(arg["klid"], 0)
    user32.PostMessageW(wintypes.HWND(target), 0x0050, 0, ctypes.c_void_p(layout))  # WM_INPUTLANGCHANGEREQUEST
    time.sleep(0.5)
    after = user32.GetKeyboardLayout(thread) or 0
    return {"switched": (after & 0xFFFF) == (layout & 0xFFFF), "before": "%08x" % (before & 0xFFFFFFFF),
            "after": "%08x" % (after & 0xFFFFFFFF)}


def tone_wav(path, hz, secs, rate=48000, channels=2):
    """A 16-bit WAV of a sine at `hz` on every one of `channels`, -9 dBFS,
    faded in and out over 10 ms so it starts and ends without a click."""
    import math
    import struct
    import wave

    n, fade = int(rate * secs), rate // 100
    frames = bytearray()
    for i in range(n):
        gain = min(1.0, i / fade, (n - i) / fade)
        v = int(11500 * gain * math.sin(2 * math.pi * hz * i / rate))
        frames += struct.pack("<h", v) * channels
    with wave.open(path, "wb") as w:
        w.setnchannels(channels)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(bytes(frames))


def macos_output_channels():
    """Output channels of the Mac's default output device, 2 when unknown."""
    devices = [{}]
    for line in run(["system_profiler", "SPAudioDataType"]).splitlines():
        key, _, value = line.strip().partition(":")
        if value:
            devices[-1][key] = value.strip()
        elif key and key not in ("Audio", "Devices"):
            devices.append({})  # the next device's block
    for device in devices:
        if device.get("Default Output Device") == "Yes" and device.get("Output Channels", "").isdigit():
            return int(device["Output Channels"])
    return 2


def play_tone(arg):
    """Plays a `secs`-long tone of `hz` on this machine's default output and
    returns once it has played: what the app's desktop-audio capture has to
    pick up (ADR 0147). `secs` in the answer is how long playing took, which
    a player that found no device makes far shorter than the tone."""
    path = os.path.join(work_dir(), "tone-%d.wav" % arg["hz"])
    # On every channel of a Mac's output: ScreenCaptureKit hands the app a
    # stereo downmix of the device, and a stereo tone on a 64-channel output
    # (BlackHole on the test VM) comes out 30 dB under (ADR 0156).
    tone_wav(path, arg["hz"], arg["secs"], channels=macos_output_channels() if MACOS else 2)
    started = time.time()
    if WINDOWS:
        import winsound

        winsound.PlaySound(path, winsound.SND_FILENAME)
        player = "winsound"
    elif MACOS:
        out = subprocess.run(["afplay", path], capture_output=True, text=True, timeout=arg["secs"] + 30)
        if out.returncode != 0:
            raise RuntimeError("afplay: " + (out.stderr or out.stdout).strip()[-200:])
        player = "afplay"
    else:
        # The user's sound server lives in their session, which an ssh login
        # does not have.
        env = dict(os.environ, **linux_session_env())
        errors = []
        for cmd in (["pw-play", path], ["paplay", path], ["aplay", "-q", path]):
            if not shutil.which(cmd[0]):
                continue
            out = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=arg["secs"] + 30)
            if out.returncode == 0:
                player = cmd[0]
                break
            errors.append("%s: %s" % (cmd[0], (out.stderr or out.stdout).strip()[-120:]))
        else:
            raise RuntimeError("no player played the tone: " + ("; ".join(errors) or "none installed"))
    return {"player": player, "secs": round(time.time() - started, 2)}


# VMware Tools' own resolution switch inside a macOS guest: how the matrix's
# Mac, a VM, changes its screen mid-session the way a resized or full-screen
# VMware window does. macOS gives the app no display modes to switch (the
# product's own switch, ADR 0048, is Windows and X11 only).
VMWARE_RESOLUTION = "/Library/Application Support/VMware Tools/vmware-resolutionSet"


def op_set_resolution(req):
    """Sets the screen to `width` x `height` where this machine has a way to
    that the app does not offer; `supported` is false everywhere else and
    nothing changes."""
    if MACOS and os.path.exists(VMWARE_RESOLUTION):
        subprocess.run([VMWARE_RESOLUTION, str(int(req["width"])), str(int(req["height"]))], check=True,
                       capture_output=True, timeout=30)
        return {"supported": True}
    return {"supported": False}


def motion(arg):
    """Starts a moving picture on this desktop for `secs` seconds and answers
    at once: content for the encoder to work on, the same on every run
    (media_ab.py, ADR 0189). Detached, so the query that started it ends."""
    pythonw = os.path.join(os.path.dirname(sys.executable), "pythonw.exe")
    cmd = [pythonw if os.path.exists(pythonw) else sys.executable, os.path.abspath(__file__),
           "--motion", str(float(arg.get("secs", 60)))]
    flags = subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP if WINDOWS else 0
    subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                     creationflags=flags, start_new_session=not WINDOWS)
    return {"started": True}


def run_motion(secs):
    """A 1600x900 window of moving, colour-changing squares over a shifting
    background and a running counter, about 60 frames a second, for `secs`."""
    import math
    import tkinter as tk

    root = tk.Tk()
    root.title("lumepeer e2e motion")
    w, h = 1600, 900
    root.geometry("%dx%d+0+0" % (w, h))
    root.attributes("-topmost", True)
    canvas = tk.Canvas(root, width=w, height=h, highlightthickness=0)
    canvas.pack()
    squares = [canvas.create_rectangle(0, 0, 80, 80, outline="") for _ in range(80)]
    label = canvas.create_text(w / 2, h / 2, font=("Segoe UI", 64, "bold"))
    start = time.time()
    frame = [0]

    def tick():
        t = time.time() - start
        if t > secs:
            root.destroy()
            return
        frame[0] += 1
        n = frame[0]
        canvas.configure(bg="#%02x%02x%02x" % (int(127 + 120 * math.sin(t)), int(127 + 120 * math.sin(t * 1.3 + 2)),
                                               int(127 + 120 * math.sin(t * 0.7 + 4))))
        for i, square in enumerate(squares):
            x = (i * 97 + t * (150 + i * 7)) % w
            y = (i * 53 + t * (90 + i * 5)) % h
            canvas.coords(square, x, y, x + 80, y + 80)
            canvas.itemconfigure(square, fill="#%02x%02x%02x" % ((i * 37 + n * 3) % 256, (i * 91 + n * 5) % 256,
                                                                 (i * 13 + n * 7) % 256))
        canvas.itemconfigure(label, text="frame %d   %.2f s" % (n, t))
        root.after(16, tick)

    tick()
    root.mainloop()


QUERIES = {"foreground": foreground, "hotkeys": taken_hotkeys, "focus_window": focus_window, "press_keys": press_keys,
           "raise_exe": raise_exe, "keyboard_layout": keyboard_layout, "play_tone": play_tone, "motion": motion}


def on_desktop(name, arg):
    """Answers query `name` on the logged-in desktop: here, or from sshd's
    session 0 through a scheduled task, where both answers would be about a
    desktop nobody sees."""
    if windows_session_id() != 0:
        return QUERIES[name](arg)
    # By name only: the task's command line has to fit schtasks' 261 characters.
    out = os.path.join(work_dir(), name + ".json")
    try:
        os.remove(out)
    except OSError:
        pass
    with open(out + ".in", "w") as f:
        json.dump(arg, f)
    in_session(["--query", name], "LumepeerE2EQuery")
    deadline = time.time() + 15
    while time.time() < deadline:
        try:
            with open(out) as f:
                return json.load(f)
        except (OSError, ValueError):
            time.sleep(0.2)
    raise RuntimeError("the %s query on the desktop never answered" % name)


def op_foreground(_):
    if not WINDOWS:
        return {}
    answer = on_desktop("foreground", None)
    answer["app"] = bool(State.exe) and answer["pid"] in processes_of(State.exe)
    return answer


def op_hotkeys(req):
    if not WINDOWS:
        return {"taken": [False] * len(req["chords"])}
    return {"taken": on_desktop("hotkeys", req["chords"])}


def op_focus_window(req):
    if not WINDOWS:
        return {"focused": False, "why": "only on Windows"}
    title = VIEW_TITLE if req.get("view") else MAIN_TITLE
    return on_desktop("focus_window", {"pids": processes_of(State.exe), "title": title,
                                       "x": req.get("x"), "y": req.get("y")})


def op_press_keys(req):
    if not WINDOWS:
        return {"pressed": 0}
    return on_desktop("press_keys", {"pids": processes_of(State.exe), "events": req["events"]})


def op_raise_exe(req):
    if not WINDOWS:
        return {"rect": None}
    return on_desktop("raise_exe", {"exe": req["exe"], "minimize": bool(req.get("minimize"))})


def op_keyboard_layout(req):
    if not WINDOWS:
        return {"switched": False, "why": "only on Windows"}
    return on_desktop("keyboard_layout", {"pids": processes_of(State.exe), "klid": req["klid"]})


def op_motion(req):
    arg = {"secs": float(req.get("secs", 60))}
    # On Windows from the logged-in desktop: nothing drawn from sshd's
    # session 0 would be on the screen that is captured.
    return on_desktop("motion", arg) if WINDOWS else motion(arg)


def op_play_tone(req):
    arg = {"hz": int(req.get("hz", 880)), "secs": float(req.get("secs", 3))}
    # On Windows from the logged-in desktop: sshd's session 0 has no sound
    # of the user's to play into.
    return on_desktop("play_tone", arg) if WINDOWS else play_tone(arg)


# ── tauri-pilot ─────────────────────────────────────────────────────────────


REQUEST_ID = [0]


def op_pilot(req):
    """One JSON-RPC call on the app's tauri-pilot socket (plugin 0.7.2)."""
    REQUEST_ID[0] += 1
    line = json.dumps({"jsonrpc": "2.0", "id": REQUEST_ID[0], "method": req["method"],
                       "params": req.get("params") or {}}).encode() + b"\n"
    path = State.socket or socket_path(os.environ)
    if WINDOWS:
        deadline = time.time() + 5
        while True:
            try:
                pipe = open(path, "r+b", buffering=0)
                break
            except OSError as error:
                # 231: every instance of the pipe is busy; 2: not created yet.
                if time.time() > deadline or getattr(error, "winerror", None) not in (2, 231):
                    return {"error": {"code": "NO_PILOT", "message": "pilot pipe: %s" % error}}
                time.sleep(0.1)
        with pipe:
            pipe.write(line)
            data = b""
            while not data.endswith(b"\n"):
                chunk = pipe.read(65536)
                if not chunk:
                    break
                data += chunk
    else:
        try:
            conn = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            conn.settimeout(req.get("timeout", 30))
            conn.connect(path)
        except OSError as error:
            return {"error": {"code": "NO_PILOT", "message": "pilot socket %s: %s" % (path, error)}}
        with conn:
            conn.sendall(line)
            data = b""
            while not data.endswith(b"\n"):
                chunk = conn.recv(65536)
                if not chunk:
                    break
                data += chunk
    if not data:
        return {"error": {"code": "NO_PILOT", "message": "pilot closed the connection without answering"}}
    answer = json.loads(data)
    if "error" in answer:
        return {"error": answer["error"]}
    return {"result": answer.get("result")}


# ── the app's log ───────────────────────────────────────────────────────────


def newest_log():
    # A debug build (the only kind with pilot) logs to stdout, not to a file.
    logs = os.path.join(State.work or work_dir(), "logs")
    files = glob.glob(os.path.join(logs, "*.log")) or glob.glob(os.path.join(logs, "stdout.txt"))
    return max(files, key=os.path.getmtime) if files else None


def tail_text(path, n):
    try:
        with open(path, errors="replace") as f:
            return " | ".join(f.read().splitlines()[-n:])
    except OSError:
        return "(no output)"


def op_log(req):
    """Lines of the newest app log from byte `since`, optionally only those
    containing one of `grep` (case-insensitive). Opened and sought rather than
    stat'ed: a live log on Windows lists as 0 bytes."""
    path = newest_log()
    if not path:
        return {"size": 0, "lines": []}
    with open(path, "rb") as f:
        f.seek(0, 2)
        size = f.tell()
        start = req.get("since", 0)
        start = start if start <= size else 0
        cap = req.get("max_bytes", 4 << 20)
        f.seek(max(start, size - cap))
        text = f.read().decode(errors="replace")
    lines = text.splitlines()
    words = [w.lower() for w in req.get("grep", [])]
    if words:
        # `after` lines follow each match: a panic's message is on the next one.
        after = req.get("after", 0)
        hits = [i for i, l in enumerate(lines) if any(w in l.lower() for w in words)]
        keep = sorted({j for i in hits for j in range(i, min(i + after + 1, len(lines)))})
        lines = [lines[j] for j in keep]
    return {"size": size, "path": path, "lines": lines[-req.get("limit", 100000):]}


# System processes whose crash takes the user's session with it. A feature can
# pass every assertion about itself while killing one of these (v0.0.138 crashed
# WindowServer on the Mac VM and logged out 5 of 5 sessions), so a run also reads
# the host's own crash record for its window.
SYSTEM_PROCESSES = ("WindowServer", "loginwindow", "Dock", "SystemUIServer", "dwm.exe", "explorer.exe",
                    "winlogon.exe", "LogonUI.exe", "csrss.exe", "Xorg", "Xwayland", "gnome-shell",
                    "kwin_x11", "kwin_wayland", "plasmashell", "mutter", "cinnamon")


def op_crashes(req):
    """{"now": epoch} without "since"; with "since": system-process crashes recorded after it."""
    now = time.time()
    since = req.get("since")
    if since is None:
        return {"now": now, "crashes": []}
    found = []
    if WINDOWS:
        ms = int((now - since) * 1000) + 1000
        text = run(["wevtutil", "qe", "Application", "/f:text", "/c:200", "/rd:true",
                    "/q:*[System[(EventID=1000) and TimeCreated[timediff(@SystemTime) <= %d]]]" % ms], timeout=60)
        for block in text.split("Event["):
            for proc in SYSTEM_PROCESSES:
                if proc.endswith(".exe") and ("Faulting application name: " + proc).lower() in block.lower():
                    found.append("%s (Application Error 1000)" % proc)
    elif MACOS:
        for d in (os.path.expanduser("~/Library/Logs/DiagnosticReports"), "/Library/Logs/DiagnosticReports"):
            for path in glob.glob(os.path.join(d, "*")):
                name = os.path.basename(path)
                try:
                    newer = os.path.getmtime(path) > since
                except OSError:
                    continue
                if newer and any(name.startswith(p) for p in SYSTEM_PROCESSES):
                    found.append(path)
    else:
        if shutil.which("coredumpctl"):
            text = run(["coredumpctl", "list", "--no-pager", "-q", "--since", "@%d" % int(since)], timeout=60)
            for line in text.splitlines():
                if any(p in line for p in SYSTEM_PROCESSES):
                    found.append(line.strip())
        for path in glob.glob("/var/crash/*.crash"):
            name = os.path.basename(path)
            if os.path.getmtime(path) > since and any(p in name for p in SYSTEM_PROCESSES):
                found.append(path)
    return {"now": now, "crashes": found}


# ── waking (ADR 0193) ───────────────────────────────────────────────────────

WAKE_PORT = 9


def own_macs():
    """The hardware addresses of this machine's network cards."""
    if WINDOWS:
        out = run(["getmac", "/FO", "CSV", "/NH"])
    elif MACOS:
        out = "\n".join(line for line in run(["ifconfig"]).splitlines() if "ether " in line)
    else:
        out = ""
        for path in glob.glob("/sys/class/net/*/address"):
            with open(path) as f:
                out += f.read()
    found = re.findall(r"(?i)\b(?:[0-9a-f]{2}[:-]){5}[0-9a-f]{2}\b", out)
    return sorted({m.lower().replace("-", ":") for m in found} - {"00:00:00:00:00:00"})


def op_wake_listen(_):
    """Notes every magic packet that reaches this machine from now on, in the
    background and without the app, which is stopped meanwhile. A port below
    1024 is root's on Linux."""
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind(("", WAKE_PORT))
    heard = State.wake_heard = []

    def listen():
        while True:
            packet = sock.recv(2048)
            mac = packet[6:12]
            if packet[:6] == b"\xff" * 6 and packet[6:102] == mac * 16:
                heard.append(":".join("%02x" % b for b in mac))

    threading.Thread(target=listen, daemon=True).start()
    return {"port": WAKE_PORT}


def op_wake_heard(_):
    return {"heard": list(State.wake_heard), "own": own_macs()}


OPS = {"hello": op_hello, "crashes": op_crashes, "start": op_start, "stop": op_stop, "alive": op_alive,
       "foreground": op_foreground, "hotkeys": op_hotkeys, "focus_window": op_focus_window,
       "press_keys": op_press_keys, "raise_exe": op_raise_exe, "keyboard_layout": op_keyboard_layout,
       "play_tone": op_play_tone, "set_resolution": op_set_resolution, "pilot": op_pilot, "log": op_log,
       "motion": op_motion, "wake_listen": op_wake_listen, "wake_heard": op_wake_heard}


def main():
    for raw in sys.stdin:
        if not raw.strip():
            continue
        req = json.loads(raw)
        try:
            answer = {"id": req.get("id"), "ok": OPS[req["op"]](req)}
        except Exception as error:  # reported to the runner, never fatal here
            answer = {"id": req.get("id"), "err": "%s: %s" % (type(error).__name__, error)}
        sys.stdout.write(json.dumps(answer) + "\n")
        sys.stdout.flush()


if __name__ == "__main__":
    # The things in_session() runs on the desktop of a Windows machine.
    if sys.argv[1:2] == ["--launch"]:
        with open(sys.argv[2]) as f:
            spec = json.load(f)
        spawn_windows(spec["exe"], dict(os.environ, **spec["env"]), spec["stdout"], spec.get("args") or [])
    elif sys.argv[1:2] == ["--motion"]:
        run_motion(float(sys.argv[2]))
    elif sys.argv[1:2] == ["--query"]:
        out = os.path.join(work_dir(), sys.argv[2] + ".json")
        with open(out + ".in") as f:
            arg = json.load(f)
        with open(out + ".tmp", "w") as f:
            json.dump(QUERIES[sys.argv[2]](arg), f)
        os.replace(out + ".tmp", out)
    else:
        main()
