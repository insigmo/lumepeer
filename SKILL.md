---
name: lumepeer
description: Install Lumepeer, a free peer-to-peer remote desktop for Windows, Linux and macOS, and use it from the command line. Use it to check that a computer is reachable, to give a person an invite (code, link or QR code) so they can connect to this computer, to connect to another computer, to wake a sleeping one, or to end sessions.
---

# Lumepeer

Lumepeer lets one person see and control another computer. The two connect
directly, encrypted end to end, with no account. `lumepeer-cli` talks to the
Lumepeer application running on the same computer under the same user.

## Rules

- An invite lets its holder ask to control this computer. Give it only to the
  person the user named, and do not write it to logs, issues or commits.
- You cannot let somebody in, change permissions or enter a password from the
  command line. The person at the computer does that in the Lumepeer window.
  Tell them what to press; do not look for a way around it.
- `stop` ends the sessions of everybody who is connected. If you are working
  through a Lumepeer session yourself, it ends that one too.

## 1. Install

Skip this if `lumepeer-cli --version` already works.

Linux (deb and rpm systems, asks for sudo) and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.sh | bash
```

Windows, in PowerShell (asks for administrator rights):

```powershell
irm https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.ps1 | iex
```

Then open a new terminal, so that it has the new `PATH`. If `lumepeer-cli` is
still not found, call it by its full path:

- Windows: `C:\Program Files\Lumepeer\lumepeer-cli.exe`
- Linux: `/usr/bin/lumepeer-cli`
- macOS: `/Applications/Lumepeer.app/Contents/MacOS/lumepeer-cli`

## 2. Start

The application needs the user's desktop session, not a bare SSH login.

- Windows: `Start-Process "C:\Program Files\Lumepeer\lumepeer-desktop.exe"`
- Linux: `setsid -f lumepeer-desktop >/dev/null 2>&1`, with `DISPLAY` or
  `WAYLAND_DISPLAY` set as in the user's session
- macOS: `open -a Lumepeer`

On macOS the first start asks for permission to record the screen and to
control the computer. Only the user can give it, in System Settings.

## 3. Check

```sh
lumepeer-cli status
```

`Reachable: yes` means others can connect. Right after the start it says that
no relay answers yet; ask again after a few seconds. If it stays that way, the
network here blocks the relays: a direct connection may still work, so go on.

## 4. Use

| Command | What it does |
|---|---|
| `lumepeer-cli invite` | Prints the link and the code for connecting to this computer, and how long they are valid |
| `lumepeer-cli invite --qr` | The same, with a QR code for a phone or another screen |
| `lumepeer-cli invite --renew` | Issues a new invite; the old one stops working |
| `lumepeer-cli connect '<code or link>'` | Connects to another computer. The picture opens in a Lumepeer window here. Waits up to 120 seconds for the answer there; `--wait <seconds>` changes that |
| `lumepeer-cli peers` | Lists the saved computers: name, system, whether they answer, id |
| `lumepeer-cli wake <name or id>` | Wakes a sleeping saved computer and waits until it answers |
| `lumepeer-cli display add --width <px> --height <px>` | Gives this computer an extra screen that exists only in software, for one with no monitor or a wrong size; run it again to resize. Linux and macOS; the system may ask the person at the screen first |
| `lumepeer-cli display remove` | Takes the extra screen away. It also goes when Lumepeer closes |
| `lumepeer-cli stop` | Ends every session, both ways |
| `lumepeer-cli stop --quit` | The same, and closes Lumepeer |

Quote a link in a shell: it contains `#`.

Add `--json` to any command for one JSON object with `schema`, `ok`, `command`
and the result, or `ok: false` and `error.code`.

To give somebody access to this computer: run `status`, then `invite`, and pass
the link on. Tell the user that a request will appear on their screen when the
other person connects, and that they have to accept it.

## When it does not work

| Exit code | Meaning | What to do |
|---|---|---|
| 2 | The command, the invite or the name is wrong | Read the message. An invite is a whole `lumepeer1:` code or a whole link |
| 3 | Lumepeer is not running for this user | Start it (step 2). As root or with sudo you are another user |
| 4 | Refused, here or by the other computer | Do not retry on your own; tell the user |
| 5 | The other computer cannot be reached | It must be on and running Lumepeer; ask its owner for a new invite, or try `wake` |
| 6 | Nobody has answered yet, or another connect is still under way | The request still stands in the window. Ask the person there to accept it |
| 1 | Something else | Read the message. `UNSUPPORTED` means the running application is older: restart it after an update |
