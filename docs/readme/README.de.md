# Lumepeer

[English](../../README.md) · [Русский](README.ru.md) · **Deutsch** · [Français](README.fr.md) · [Español](README.es.md) · [Português](README.pt.md) · [日本語](README.ja.md) · [简体中文](README.zh.md) · [Українська](README.uk.md) · [Polski](README.pl.md) · [Türkçe](README.tr.md) · [Italiano](README.it.md) · [العربية](README.ar.md)

> Übersetzung der [englischen Fassung](../../README.md) vom 23. Dezember 2026. Bei Abweichungen gilt die englische.

**Ihr anderer Computer, direkt vor Ihnen. Kostenlos, direkt und schwer zu blockieren.**

* **Völlig kostenlos.** Keine Bezahlversion, keine Zeitlimits, kein Konto.
* **Direkt von Computer zu Computer.** Bildschirm, Ton, Dateien und Chat sind Ende-zu-Ende-verschlüsselt, kein Server kann sie lesen. Öffentliche Server helfen den beiden Computern nur, einander zu finden, oder reichen die verschlüsselten Daten weiter, wenn es keinen direkten Weg gibt.
* **Schwer zu blockieren.** Es gibt keinen zentralen Server, den man abschalten könnte. Direkter Datenverkehr ist getarnt, und wenn ein Weg versperrt ist, versucht Lumepeer einen anderen.
* **Moderne Codecs.** AV1 sowie H.265 und H.264 in Hardware für ein flüssiges, scharfes Bild, Opus für klaren Ton.

![Lumepeer im Einsatz: Verbindungsaufbau, Öffnen eines Dokuments, einer Webseite und einer Animation mit 60 FPS auf dem entfernten Desktop, danach Dateien, Terminal und Chat](../media/lumepeer-demo.webp)

Echte Aufnahme mit russischen Untertiteln. [Video herunterladen](https://github.com/insigmo/lumepeer/raw/master/docs/media/lumepeer-demo.mp4) in voller Qualität (1080p, 60 FPS, 6 MB).

Lumepeer ist eine einfache Remote-Desktop-App: Sie verbinden sich mit einem anderen Computer und benutzen ihn, als säßen Sie davor.

Damit können Sie:

* einen entfernten Bildschirm in Echtzeit sehen und steuern
* Dateien und den Inhalt der Zwischenablage austauschen
* während einer Sitzung Ton und Chat nutzen
* mit mehreren Bildschirmen und im Vollbild arbeiten
* die Qualität automatisch anpassen lassen, damit die Verbindung reaktionsschnell bleibt
* sich mit vertrauenswürdigen Geräten verbinden, ohne dass jemand am entfernten Computer sitzt
* sich mit einem Link oder QR-Code statt mit einem langen Code verbinden
* einen gespeicherten Computer im Ruhezustand über einen anderen in seinem Netzwerk aufwecken
* im eigenen Netzwerk oder VPN bleiben und keinen fremden Server ansprechen
* einem Computer ohne Monitor einen virtuellen Bildschirm in der Größe Ihres eigenen geben, wo sein System das zulässt

Wer am entfernten Computer sitzt, bestimmt immer, worauf die andere Seite zugreifen darf. Berechtigungen lassen sich während einer Sitzung ändern oder entziehen.

Lumepeer läuft unter **Windows, Linux und macOS**.

## Installation

Laden Sie die neueste Version von der Seite [Releases](https://github.com/insigmo/lumepeer/releases/latest) herunter.

### Linux

```sh
curl -fsSL https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.sh | bash
```

### Windows

```powershell
irm https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.ps1 | iex
```

## Befehlszeile

`lumepeer-cli` wird mit der App installiert und spricht mit der laufenden App:

```sh
# ist dieser Computer erreichbar, wer ist verbunden
lumepeer-cli status
# Link, Code und QR-Code, um sich hierher zu verbinden
lumepeer-cli invite --qr
# mit einem anderen Computer verbinden
lumepeer-cli connect '<Code oder Link>'
# die gespeicherten Computer
lumepeer-cli peers
# einen schlafenden aufwecken
lumepeer-cli wake <Name>
# alle Sitzungen beenden
lumepeer-cli stop
```

Mit `--json` wird die Ausgabe maschinenlesbar. Jemanden hereinlassen, Berechtigungen und Passwörter bleiben dem Fenster vorbehalten. [SKILL.md](../../SKILL.md) erklärt einem KI-Agenten Installation und Benutzung; Einzelheiten stehen in [ADR 0194](../adr/0194-a-command-line-that-asks-the-running-application.md).

Unter macOS liegt das Programm in der App; `install.sh` verlinkt es nach `/usr/local/bin` oder gibt den Befehl dafür aus.

## Aus dem Quellcode bauen

```sh
cd apps/desktop
npm install
npm run build
cd ../..

cargo build --workspace
cargo test --workspace
```

Unter Windows braucht ein Release-Build zusätzlich `ninja` im PATH (`winget install Ninja-build.Ninja`); ohne es würde libopus unoptimiert kompiliert ([ADR 0149](../adr/0149-libopus-is-built-with-ninja-on-windows.md)).

## Das Projekt unterstützen

Lumepeer ist für alle kostenlos. Wenn es Ihnen hilft, können Sie die Entwicklung über [GitHub Sponsors](https://github.com/sponsors/insigmo) oder [Buy Me a Coffee](https://buymeacoffee.com/insigmo) unterstützen. Eine Spende ist freiwillig und schaltet nichts frei.

## Lizenz

Proprietär, alle Rechte vorbehalten: siehe [LICENSE](../../LICENSE). Für die Nutzung gilt der Endbenutzer-Lizenzvertrag, die Datenschutzerklärung beschreibt die App; beide liegen auf Englisch und Russisch in [`legal/`](../../legal/), sind in jedem Installationspaket enthalten und stehen im Info-Bereich der App. Die Angaben zu den Parteien aus [`legal/legal.json`](../../legal/legal.json) werden beim Bauen eingesetzt (`ci/render-legal.mjs`, [ADR 0175](../adr/0175-the-legal-texts-ship-with-every-build.md)). Komponenten Dritter behalten ihre eigenen Lizenzen; die Hinweise werden für jeden Build erzeugt und dort angezeigt. Die Windows-Version enthält den Treiber USB Mobile Monitor Virtual Display von Amyuni Technologies.
