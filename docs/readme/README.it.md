# Lumepeer

[English](../../README.md) · [Русский](README.ru.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · [Español](README.es.md) · [Português](README.pt.md) · [日本語](README.ja.md) · [简体中文](README.zh.md) · [Українська](README.uk.md) · [Polski](README.pl.md) · [Türkçe](README.tr.md) · **Italiano** · [العربية](README.ar.md)

> Traduzione della [versione inglese](../../README.md) del 23 dicembre 2026. In caso di differenze vale quella inglese.

**L'altro tuo computer, proprio davanti a te. Gratuito, diretto e difficile da bloccare.**

* **Completamente gratuito.** Nessuna versione a pagamento, nessun limite di tempo, nessun account.
* **Direttamente da un computer all'altro.** Schermo, audio, file e chat sono cifrati da un capo all'altro e nessun server può leggerli. I server pubblici aiutano solo i due computer a trovarsi, o inoltrano i dati cifrati quando non esiste un percorso diretto.
* **Difficile da bloccare.** Non c'è un server centrale da spegnere. Il traffico diretto è camuffato e, se una strada è chiusa, Lumepeer ne prova un'altra.
* **Codec moderni.** AV1, più H.265 e H.264 hardware, per un'immagine fluida e nitida, Opus per un audio chiaro.

![Lumepeer in azione: connessione, apertura di un documento, di una pagina e di un'animazione a 60 FPS sul desktop remoto, poi file, terminale e chat](../media/lumepeer-demo.webp)

Ripresa reale, sottotitoli in russo. [Scarica il video](https://github.com/insigmo/lumepeer/raw/master/docs/media/lumepeer-demo.mp4) a piena qualità (1080p, 60 FPS, 6 MB).

Lumepeer è una semplice app di desktop remoto: ti connetti a un altro computer e lo usi come se ci fossi davanti.

Permette di:

* vedere e controllare uno schermo remoto in tempo reale
* condividere file e il contenuto degli appunti
* usare audio e chat durante una sessione
* lavorare con più schermi e a schermo intero
* adattare automaticamente la qualità perché la connessione resti reattiva
* connettersi a dispositivi attendibili senza che ci sia qualcuno al computer remoto
* connettersi con un link o un codice QR invece di un codice lungo
* riattivare un computer salvato in sospensione, tramite un altro della sua rete
* restare nella propria rete o VPN senza contattare alcun server esterno
* dare a un computer senza monitor uno schermo virtuale delle dimensioni del vostro, dove il suo sistema lo consente

Chi è al computer remoto decide sempre a che cosa può accedere l'altra parte. Le autorizzazioni si possono cambiare o revocare durante la sessione.

Lumepeer funziona su **Windows, Linux e macOS**.

## Installazione

Scarica l'ultima versione dalla pagina [Releases](https://github.com/insigmo/lumepeer/releases/latest).

### Linux

```sh
curl -fsSL https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.sh | bash
```

### Windows

```powershell
irm https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.ps1 | iex
```

## Riga di comando

`lumepeer-cli` si installa con l'app e parla con quella in esecuzione:

```sh
# se questo computer è raggiungibile e chi è connesso
lumepeer-cli status
# un link, un codice e un codice QR per connettersi qui
lumepeer-cli invite --qr
# connettersi a un altro computer
lumepeer-cli connect '<codice o link>'
# i computer salvati
lumepeer-cli peers
# riattivarne uno in sospensione
lumepeer-cli wake <nome>
# terminare tutte le sessioni
lumepeer-cli stop
```

Aggiungi `--json` per un output leggibile da un programma. Far entrare qualcuno, le autorizzazioni e le password restano nella finestra. [SKILL.md](../../SKILL.md) spiega a un agente di IA come installarlo e usarlo; i dettagli sono nell'[ADR 0194](../adr/0194-a-command-line-that-asks-the-running-application.md).

Su macOS il programma è dentro l'app; `install.sh` crea un collegamento in `/usr/local/bin` o mostra il comando che lo fa.

## Compilare dai sorgenti

```sh
cd apps/desktop
npm install
npm run build
cd ../..

cargo build --workspace
cargo test --workspace
```

Su Windows una build di rilascio richiede anche `ninja` nel PATH (`winget install Ninja-build.Ninja`); senza, libopus verrebbe compilata senza ottimizzazioni ([ADR 0149](../adr/0149-libopus-is-built-with-ninja-on-windows.md)).

## Sostenere il progetto

Lumepeer è gratuito per tutti. Se ti è utile, puoi sostenerne lo sviluppo su [GitHub Sponsors](https://github.com/sponsors/insigmo) o [Buy Me a Coffee](https://buymeacoffee.com/insigmo). La donazione è volontaria e non sblocca nulla.

## Licenza

Proprietaria, tutti i diritti riservati: vedi [LICENSE](../../LICENSE). L'app si usa secondo il contratto di licenza per l'utente finale ed è descritta dall'informativa sulla privacy; entrambi sono in [`legal/`](../../legal/), in inglese e in russo, e accompagnano ogni installer e la schermata «Informazioni». I dati delle parti, da [`legal/legal.json`](../../legal/legal.json), vengono inseriti in fase di compilazione (`ci/render-legal.mjs`, [ADR 0175](../adr/0175-the-legal-texts-ship-with-every-build.md)). I componenti di terzi mantengono le proprie licenze; le note vengono generate per ogni build e mostrate nello stesso punto. La versione per Windows contiene il driver USB Mobile Monitor Virtual Display di Amyuni Technologies.
