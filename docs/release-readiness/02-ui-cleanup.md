# 02 — Убрать из интерфейса то, что пользователю не нужно

**Правки интерфейса из аудита.** **Зависит от:** ничего. **Волна 1** — вместе
с 03 и 04. **Конфликты:** `locales/*` и `i18n.ts` со всеми пачками
интерфейса, `commands.rs`/`build.rs`/capabilities с 06 и 07 — вливать по
одной.

Принцип: в выпущенном продукте нет надписей «скоро», жаргона и контролов,
которые работают только при ручном конфиге.

## Решения владельца (2026-11-08)

- Выбор кодировщика — **убрать совсем** (не за флагом разработчика).
- Хост, у которого уже сохранена роль «ограниченное управление», видит её
  **как есть**, сохранённое значение не меняется само.

## Задача 1 — выбор кодировщика: убрать совсем

**Файлы:** `apps/desktop/src/toolbar.ts`, `toolbar.test.ts`, `locales/*.ts`,
`i18n.ts`, `apps/desktop/src-tauri/src/commands.rs`, `main.rs`, `build.rs`,
`capabilities/*.json`, `capabilities-pilot/*.json`, ADR

- Интерфейс: `ENCODER_CHOICES`/`EncoderChoice`/`CODEC_ENCODERS` (около строк
  64–80), строка выбора в настройках тулбара (около строк 732–762),
  `pickEncoder` (около 628 и 1371), загрузка `hostEncoders` (около 1174),
  вызовы `host_encoders` и `host_encoder_select` (около 260 и 264). Тесты
  `toolbar.test.ts` около строк 849–928.
- Ключи `toolbar.settings.encoder`, `toolbar.encoder.*` (`locales/en.ts`
  около строк 393–400) — из 13 словарей и `TranslationKey`.
- Tauri-команды гостя `host_encoders` (`commands.rs` около строки 4452) и
  `host_encoder_select` (около 4487) — удалить вместе с регистрацией в
  `main.rs`, `COMMANDS` в `build.rs` и правами в обоих наборах capabilities.
- **Протокол не трогать.** `MessageKind::EncoderSelect` (`crates/core/src/
  protocol.rs` около строки 1477, гость → хост) и его обработка на хосте
  остаются: старый гость ещё может прислать выбор, а хост должен его принять.
  Хост по-прежнему выбирает кодировщик сам (`auto`).
- `EncoderChoice::H264Software` в рантайме никогда не выбирается: openh264
  убран (`network.rs` около строки 10363, ADR 0162). Вычищать рантайм не
  нужно — это протокол.
- ADR: поправка к ADR 0143 (раздел Amendments или новый ADR): гостевой выбор
  убран из интерфейса 2026-11-08, протокол оставлен ради совместимости.
- Если статистика (Ctrl+Alt+Shift+S, `view-stats.ts`) показывает
  кодировщик — оставить: это инструмент поддержки.

## Задача 2 — заглушка «More settings are on the way.»

**Файлы:** `toolbar.ts` (около строки 804), `locales/*.ts`, `i18n.ts`

Удалить `<p class="toolbar-pop-note">` с `toolbar.settings.placeholder` и ключ.

## Задача 3 — метка «Serverless»

**Файлы:** `main.ts` (около строки 352), `locales/*.ts`, `i18n.ts`, CSS, если
у метки свой класс

Не нажимается, жаргон и неточно: соединения идут через ретрансляторы, DHT и
Nostr. Удалить метку и ключ `sidebar.serverless`.

## Задача 4 — роль «ограниченное управление» из доступа без присмотра

**Файлы:** `unattended-settings.ts` (`ROLE_OPTIONS`, около строк 121–127),
`unattended-settings.test.ts`, `locales/*.ts`

- Роль `control_limited` разрешает только то, что перечислено в
  `config/control_policy.toml`, а там `allow = []`: запрет по умолчанию, UI
  для правки нет.
- Убрать вариант из выпадающего списка. **Не трогать** `Role::ControlLimited`
  в `crates/core` и `consent.rs`: роль остаётся в протоколе.
- Если сохранённая роль — `control_limited`: список показывает её отдельной
  строкой «как сейчас» (новый ключ, например «Limited control (current)»),
  выбранной, но недоступной для повторного выбора после смены. Значение
  само не меняется. Тест на этот случай.
- Ключ `status.role.controlLimited` **не удалять**: он нужен карточке сессии
  (`session-status.ts` около строки 594) и панели хоста (`hostbar.ts` около
  строки 41).

## Задача 5 — мёртвая IPC-команда `clipboard_push`

**Файлы:** `commands.rs` (около строки 2984), `main.rs`, `build.rs`,
capabilities обоих наборов

Интерфейс её не вызывает: гость отдаёт буфер обмена сам (комментарий в
`toolbar.ts` около строк 118–124, ADR 0046). Проверить, что её не зовут
pilot и `e2e/` (`grep -rn clipboard_push e2e tests apps`), и удалить так же,
как команды задачи 1. Метод рантайма `clipboard_push`, если его зовёт ещё
кто-то, оставить.

## Задача 6 — мёртвые ключи перевода

**Файлы:** `i18n.ts`, `locales/*.ts` (13 файлов)

Нигде не используются (перепроверить grep’ом по `apps/desktop/src` без
`locales/` и `i18n.ts`, с учётом ключей, собранных шаблоном):
`invite.heading`, `invite.connecting` (ключи `invite.connecting.*` живые — не
задеть), `fileManager.folder`.

Ключи `book.*` удаляет пачка 05, `tunnel.*` — пачка 04. Здесь не трогать.

## Не делать

- Не трогать статистику видео, «Разрешение хоста» и его предупреждение.
- `field-label` со строчными (`app.css`) — стиль редизайна, не опечатка.

## Приёмка

- В настройках тулбара нет выбора кодировщика и заглушки; в боковой панели нет
  «Serverless»; в списке ролей две роли, сохранённая третья показана честно.
- `grep -rn "toolbar.settings.placeholder\|sidebar.serverless\|toolbar.encoder\|host_encoder\|clipboard_push\|'invite.heading'\|'invite.connecting'\|fileManager.folder'" apps/desktop`
  находит только протокольные упоминания в Rust, если они есть, и ничего в
  `apps/desktop/src`.
- Тесты прав в `commands.rs` зелёные (команды ушли из `COMMANDS` и
  capabilities вместе).
- Скриншот настроек тулбара и боковой панели в панели браузера.

## Проверки

```bash
cd apps/desktop && npx tsc --noEmit && npx vitest run && npm run ipc-contract
cargo fmt --all -- --check
CARGO_INCREMENTAL=0 __COMPAT_LAYER=RunAsInvoker NASM="C:/Users/beta_win/AppData/Local/bin/NASM/nasm.exe" cargo test -p lumepeer-desktop
```
