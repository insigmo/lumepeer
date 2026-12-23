# Lumepeer

**English** · [Русский](docs/readme/README.ru.md) · [Deutsch](docs/readme/README.de.md) · [Français](docs/readme/README.fr.md) · [Español](docs/readme/README.es.md) · [Português](docs/readme/README.pt.md) · [日本語](docs/readme/README.ja.md) · [简体中文](docs/readme/README.zh.md) · [Українська](docs/readme/README.uk.md) · [Polski](docs/readme/README.pl.md) · [Türkçe](docs/readme/README.tr.md) · [Italiano](docs/readme/README.it.md) · [العربية](docs/readme/README.ar.md)

**Your other computer, right in front of you. Free, direct and hard to block.**

* **Completely free.** No paid version, no time limits, no account.
* **Straight from computer to computer.** Screen, sound, files and chat are encrypted end to end, and no server can read them. Public servers only help the two computers find each other, or pass the encrypted data along when no direct path exists.
* **Hard to block.** There is no central server to switch off. Direct traffic is disguised, and if one route is closed, Lumepeer tries another.
* **Modern codecs.** AV1, plus H.265 and H.264 in hardware, for a smooth, sharp picture, Opus for clear sound.

![Lumepeer in action: connecting, opening a document, a page and a 60 FPS animation from the remote desktop, then files, terminal and chat](docs/media/lumepeer-demo.webp)

Real footage, captions in Russian. [Download the video](https://github.com/insigmo/lumepeer/raw/master/docs/media/lumepeer-demo.mp4) in full quality (1080p, 60 FPS, 6 MB).

Lumepeer is a simple remote desktop app for connecting to another computer and using it as if you were there.

It lets you:

* View and control a remote screen in real time
* Share files and clipboard content
* Use audio and chat during a session
* Work with multiple monitors and fullscreen mode
* Adjust quality automatically to keep the connection responsive
* Connect to trusted devices without someone being at the remote computer
* Connect with a link or a QR code instead of a long code
* Wake a saved computer that is asleep, through another one on its network
* Stay inside your own network or VPN and contact no outside server
* Give a computer without a monitor a virtual screen that fits yours, where its system allows it

The person on the remote computer always controls what the other side can access, and permissions can be changed or revoked during a session.

Lumepeer works on **Windows, Linux, and macOS**.

## Install

Download the latest version from the [Releases](https://github.com/insigmo/lumepeer/releases/latest) page.

### Linux

```sh
curl -fsSL https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.sh | bash
```

### Windows

```powershell
irm https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.ps1 | iex
```

## Command line

`lumepeer-cli` is installed with the application and talks to the one that is
running:

```sh
lumepeer-cli status                    # is this computer reachable, who is connected
lumepeer-cli invite --qr               # a link, a code and a QR code to connect here
lumepeer-cli connect '<code or link>'  # connect to another computer
lumepeer-cli peers                     # the saved computers
lumepeer-cli wake <name>               # wake a sleeping one
lumepeer-cli stop                      # end every session
```

Add `--json` for output a program can read. Letting somebody in, permissions
and passwords stay in the window. [SKILL.md](SKILL.md) tells an AI agent how to
install and use it; the details are in
[ADR 0194](docs/adr/0194-a-command-line-that-asks-the-running-application.md).

On macOS the program is inside the application; `install.sh` links it into
`/usr/local/bin` or prints the command that does.

## Build from source

```sh
cd apps/desktop
npm install
npm run build
cd ../..

cargo build --workspace
cargo test --workspace
```

On Windows, a release build also needs `ninja` on PATH (`winget install
Ninja-build.Ninja`); without it libopus would be compiled unoptimised
([ADR 0149](docs/adr/0149-libopus-is-built-with-ninja-on-windows.md)).

## Support the project

Lumepeer is free for everyone. If it helps you, you can support its
development on [GitHub Sponsors](https://github.com/sponsors/insigmo) or
[Buy Me a Coffee](https://buymeacoffee.com/insigmo). A donation is voluntary
and unlocks nothing.

## License

Proprietary, all rights reserved: see [LICENSE](LICENSE). The application is
used under the End User License Agreement and described by the Privacy Policy
in [`legal/`](legal/), in English and Russian; both ship with every installer
and in the app's About screen, with the party details of
[`legal/legal.json`](legal/legal.json) filled in at build time
(`ci/render-legal.mjs`, [ADR 0175](docs/adr/0175-the-legal-texts-ship-with-every-build.md)).
Third-party components keep their own licenses; the notices are generated for
each build and shown in About. The Windows version carries the USB Mobile Monitor Virtual Display
driver by Amyuni Technologies.
