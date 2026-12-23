# Lumepeer

[English](../../README.md) · [Русский](README.ru.md) · [Deutsch](README.de.md) · **Français** · [Español](README.es.md) · [Português](README.pt.md) · [日本語](README.ja.md) · [简体中文](README.zh.md) · [Українська](README.uk.md) · [Polski](README.pl.md) · [Türkçe](README.tr.md) · [Italiano](README.it.md) · [العربية](README.ar.md)

> Traduction de la [version anglaise](../../README.md) du 23 décembre 2026. En cas de divergence, la version anglaise fait foi.

**Votre autre ordinateur, juste devant vous. Gratuit, direct et difficile à bloquer.**

* **Entièrement gratuit.** Pas de version payante, pas de limite de temps, pas de compte.
* **Directement d'un ordinateur à l'autre.** L'écran, le son, les fichiers et la discussion sont chiffrés de bout en bout, et aucun serveur ne peut les lire. Des serveurs publics aident seulement les deux ordinateurs à se trouver, ou relaient les données chiffrées quand il n'existe pas de chemin direct.
* **Difficile à bloquer.** Il n'y a pas de serveur central à éteindre. Le trafic direct est déguisé, et si une route est fermée, Lumepeer en essaie une autre.
* **Codecs modernes.** AV1, ainsi que H.265 et H.264 matériels, pour une image fluide et nette, Opus pour un son clair.

![Lumepeer en action : connexion, ouverture d'un document, d'une page et d'une animation à 60 FPS sur le bureau distant, puis fichiers, terminal et discussion](../media/lumepeer-demo.webp)

Images réelles, sous-titres en russe. [Télécharger la vidéo](https://github.com/insigmo/lumepeer/raw/master/docs/media/lumepeer-demo.mp4) en pleine qualité (1080p, 60 FPS, 6 Mo).

Lumepeer est une application simple de bureau à distance : connectez-vous à un autre ordinateur et utilisez-le comme si vous étiez devant.

Elle permet de :

* voir et contrôler un écran distant en temps réel
* partager des fichiers et le contenu du presse-papiers
* utiliser le son et la discussion pendant une session
* travailler avec plusieurs écrans et en plein écran
* ajuster automatiquement la qualité pour que la connexion reste réactive
* se connecter à des appareils fiables sans que personne soit devant l'ordinateur distant
* se connecter avec un lien ou un code QR au lieu d'un long code
* réveiller un ordinateur enregistré en veille, par un autre ordinateur de son réseau
* rester dans son propre réseau ou VPN sans contacter aucun serveur extérieur
* donner à un ordinateur sans moniteur un écran virtuel à la taille du vôtre, là où son système le permet

La personne devant l'ordinateur distant décide toujours de ce à quoi l'autre a accès. Les autorisations peuvent être modifiées ou retirées pendant la session.

Lumepeer fonctionne sous **Windows, Linux et macOS**.

## Installation

Téléchargez la dernière version sur la page [Releases](https://github.com/insigmo/lumepeer/releases/latest).

### Linux

```sh
curl -fsSL https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.sh | bash
```

### Windows

```powershell
irm https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.ps1 | iex
```

## Ligne de commande

`lumepeer-cli` est installé avec l'application et s'adresse à celle qui est en cours d'exécution :

```sh
# cet ordinateur est-il joignable, qui est connecté
lumepeer-cli status
# un lien, un code et un code QR pour se connecter ici
lumepeer-cli invite --qr
# se connecter à un autre ordinateur
lumepeer-cli connect '<code ou lien>'
# les ordinateurs enregistrés
lumepeer-cli peers
# réveiller un ordinateur en veille
lumepeer-cli wake <nom>
# mettre fin à toutes les sessions
lumepeer-cli stop
```

Ajoutez `--json` pour une sortie lisible par un programme. Laisser entrer quelqu'un, les autorisations et les mots de passe restent dans la fenêtre. [SKILL.md](../../SKILL.md) explique à un agent d'IA comment l'installer et l'utiliser ; les détails sont dans l'[ADR 0194](../adr/0194-a-command-line-that-asks-the-running-application.md).

Sous macOS, le programme se trouve dans l'application ; `install.sh` crée un lien dans `/usr/local/bin` ou affiche la commande qui le fait.

## Compiler depuis les sources

```sh
cd apps/desktop
npm install
npm run build
cd ../..

cargo build --workspace
cargo test --workspace
```

Sous Windows, une compilation de publication demande aussi `ninja` dans le PATH (`winget install Ninja-build.Ninja`) ; sans lui, libopus serait compilé sans optimisation ([ADR 0149](../adr/0149-libopus-is-built-with-ninja-on-windows.md)).

## Soutenir le projet

Lumepeer est gratuit pour tous. S'il vous est utile, vous pouvez soutenir son développement sur [GitHub Sponsors](https://github.com/sponsors/insigmo) ou [Buy Me a Coffee](https://buymeacoffee.com/insigmo). Un don est volontaire et ne débloque rien.

## Licence

Propriétaire, tous droits réservés : voir [LICENSE](../../LICENSE). L'application s'utilise selon le contrat de licence utilisateur final et est décrite par la politique de confidentialité, tous deux dans [`legal/`](../../legal/), en anglais et en russe ; ils accompagnent chaque installateur et l'écran « À propos » de l'application. Les coordonnées des parties, dans [`legal/legal.json`](../../legal/legal.json), sont insérées à la compilation (`ci/render-legal.mjs`, [ADR 0175](../adr/0175-the-legal-texts-ship-with-every-build.md)). Les composants tiers gardent leurs propres licences ; les mentions sont générées pour chaque version et affichées au même endroit. La version Windows contient le pilote USB Mobile Monitor Virtual Display de Amyuni Technologies.
