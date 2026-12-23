# Lumepeer

[English](../../README.md) · [Русский](README.ru.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · [Español](README.es.md) · [Português](README.pt.md) · [日本語](README.ja.md) · [简体中文](README.zh.md) · [Українська](README.uk.md) · **Polski** · [Türkçe](README.tr.md) · [Italiano](README.it.md) · [العربية](README.ar.md)

> Tłumaczenie [wersji angielskiej](../../README.md) z 23 grudnia 2026 r. W razie rozbieżności rozstrzyga wersja angielska.

**Twój drugi komputer, tuż przed Tobą. Za darmo, bezpośrednio i trudno go zablokować.**

* **Całkowicie za darmo.** Bez wersji płatnej, bez limitów czasu, bez konta.
* **Prosto z komputera na komputer.** Ekran, dźwięk, pliki i czat są szyfrowane od końca do końca i żaden serwer nie może ich odczytać. Serwery publiczne tylko pomagają dwóm komputerom się odnaleźć albo przekazują zaszyfrowane dane, gdy nie ma bezpośredniej drogi.
* **Trudno zablokować.** Nie ma centralnego serwera, który można wyłączyć. Ruch bezpośredni jest zamaskowany, a jeśli jedna droga jest zamknięta, Lumepeer próbuje innej.
* **Nowoczesne kodeki.** AV1 oraz sprzętowe H.265 i H.264 dla płynnego, ostrego obrazu, Opus dla czystego dźwięku.

![Lumepeer w działaniu: połączenie, otwarcie dokumentu, strony i animacji 60 FPS na zdalnym pulpicie, a potem pliki, terminal i czat](../media/lumepeer-demo.webp)

Prawdziwe nagranie, napisy po rosyjsku. [Pobierz film](https://github.com/insigmo/lumepeer/raw/master/docs/media/lumepeer-demo.mp4) w pełnej jakości (1080p, 60 FPS, 6 MB).

Lumepeer to prosta aplikacja zdalnego pulpitu: łączysz się z innym komputerem i używasz go tak, jakbyś przy nim siedział.

Pozwala:

* widzieć zdalny ekran i sterować nim w czasie rzeczywistym
* przesyłać pliki i zawartość schowka
* korzystać z dźwięku i czatu podczas sesji
* pracować na wielu ekranach i na pełnym ekranie
* automatycznie dopasowywać jakość, aby połączenie reagowało szybko
* łączyć się z zaufanymi urządzeniami, gdy przy zdalnym komputerze nikogo nie ma
* łączyć się za pomocą linku lub kodu QR zamiast długiego kodu
* wybudzić zapisany, uśpiony komputer przez inny komputer w jego sieci
* pozostać we własnej sieci lub VPN i nie łączyć się z żadnym zewnętrznym serwerem
* dać komputerowi bez monitora wirtualny ekran w rozmiarze Twojego, o ile pozwala na to jego system

Osoba przy zdalnym komputerze zawsze decyduje, do czego druga strona ma dostęp. Uprawnienia można zmienić lub cofnąć w trakcie sesji.

Lumepeer działa w systemach **Windows, Linux i macOS**.

## Instalacja

Pobierz najnowszą wersję ze strony [Releases](https://github.com/insigmo/lumepeer/releases/latest).

### Linux

```sh
curl -fsSL https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.sh | bash
```

### Windows

```powershell
irm https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.ps1 | iex
```

## Wiersz poleceń

`lumepeer-cli` instaluje się razem z aplikacją i rozmawia z tą, która działa:

```sh
# czy ten komputer jest osiągalny i kto jest połączony
lumepeer-cli status
# link, kod i kod QR do połączenia się tutaj
lumepeer-cli invite --qr
# połącz z innym komputerem
lumepeer-cli connect '<kod lub link>'
# zapisane komputery
lumepeer-cli peers
# wybudź uśpiony
lumepeer-cli wake <nazwa>
# zakończ wszystkie sesje
lumepeer-cli stop
```

Dodaj `--json`, aby wynik mógł odczytać program. Wpuszczanie kogoś, uprawnienia i hasła pozostają w oknie. [SKILL.md](../../SKILL.md) wyjaśnia agentowi AI, jak zainstalować program i z niego korzystać; szczegóły są w [ADR 0194](../adr/0194-a-command-line-that-asks-the-running-application.md).

W systemie macOS program znajduje się wewnątrz aplikacji; `install.sh` tworzy do niego dowiązanie w `/usr/local/bin` albo wypisuje polecenie, które to zrobi.

## Kompilacja ze źródeł

```sh
cd apps/desktop
npm install
npm run build
cd ../..

cargo build --workspace
cargo test --workspace
```

W systemie Windows kompilacja wydania wymaga też `ninja` w PATH (`winget install Ninja-build.Ninja`); bez niego libopus zostałby skompilowany bez optymalizacji ([ADR 0149](../adr/0149-libopus-is-built-with-ninja-on-windows.md)).

## Wesprzyj projekt

Lumepeer jest darmowy dla wszystkich. Jeśli Ci pomaga, możesz wesprzeć jego rozwój w [GitHub Sponsors](https://github.com/sponsors/insigmo) lub [Buy Me a Coffee](https://buymeacoffee.com/insigmo). Darowizna jest dobrowolna i niczego nie odblokowuje.

## Licencja

Własnościowa, wszelkie prawa zastrzeżone: zobacz [LICENSE](../../LICENSE). Z aplikacji korzysta się na podstawie umowy licencyjnej użytkownika końcowego, a opisuje ją polityka prywatności; oba teksty są w [`legal/`](../../legal/), po angielsku i rosyjsku, i trafiają do każdego instalatora oraz na ekran „Informacje”. Dane stron z [`legal/legal.json`](../../legal/legal.json) są wstawiane podczas kompilacji (`ci/render-legal.mjs`, [ADR 0175](../adr/0175-the-legal-texts-ship-with-every-build.md)). Komponenty firm trzecich zachowują własne licencje; noty są generowane dla każdej kompilacji i pokazywane w tym samym miejscu. Wersja dla Windows zawiera sterownik USB Mobile Monitor Virtual Display firmy Amyuni Technologies.
