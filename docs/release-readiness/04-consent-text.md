# 04 — Полное управление: без проброса портов и честный текст согласия

**Риск безопасности и мёртвая функция из аудита** (бывшие пачки 04 и 06).
**Зависит от:** ничего. **Волна 1** — вместе с 02 и 03. **Конфликты:**
`locales/*`, `i18n.ts`.

## Решения владельца (2026-11-08)

- Проброс портов к выпуску **убрать**: право не выдаётся, мёртвый интерфейс
  удаляется, механизм в Rust остаётся, чтобы вернуть.
- Окно согласия: **только текст**, кнопки те же; отдельных переключателей прав
  не добавлять.

## Что есть (проверено 2026-11-08 на `b97a6c9`)

- `apps/desktop/src/locales/en.ts` около строк 7–8, `consent.request.body`:
  «Granting view lets them see this screen. Input, clipboard, files and
  recording stay off until you enable each one separately.» **Отдельных
  переключателей нет**: `session-status.ts`, комментарий у `setGrant` (около
  строки 327) — «The host no longer has a switch per grant».
- `crates/core/src/consent.rs`, `Grants::from_role` (около строк 224–260):
  `FullControl` включает `input`, `clipboard_read`, `clipboard_write`,
  `file_transfer`, `file_browse`, `recording`, `display_mode`, `tunnel`,
  `terminal` (ADR 0079), `secure_desktop_input` (ввод в окне UAC, ADR 0061) и
  `reboot` (ADR 0084). `secure_desktop` (видеть экран UAC) — у всех ролей.
- Проброс портов (ADR 0078, `crates/net/src/tunnel.rs`) работает в Rust, но:
  хостовая панель `apps/desktop/src/tunnels.ts` (`tunnelPanel`) не
  импортируется никем, кроме своего теста; гостевой `tunnel_open`
  (`commands.rs` около строки 3673) и хостовый `tunnel_status` (около 3759)
  интерфейс не вызывает. Право само ничего не открывает: хост должен назначить
  адрес, а назначить негде.
- Кнопки окна — `apps/desktop/src/consent-dialog.ts` около строк 63–100: Deny,
  Allow terminal, Allow view only, Allow full control.

## Задача 1 — перестать выдавать `tunnel`

**Файлы:** `crates/core/src/consent.rs`, тесты `consent.rs`,
`tests/integration/tests/*` (grep `tunnel`), ADR

1. `Grants::from_role`: `tunnel: false` для всех ролей. В `match` нет
   `_`-ветки намеренно — не добавлять.
2. Тесты, которые ждали `tunnel` у полного управления, поправить; новый тест:
   ни одна роль не даёт `tunnel`.
3. ADR — поправка к ADR 0078: к выпуску право не выдаётся, пока нет
   интерфейса; механизм, ALPN `rd/tunnel/1` и IPC-команды остаются.
4. `session_set_grant` с `tunnel` — проверить, не может ли хост или гость
   включить его другим путём. Если может — закрыть тем же ADR.

## Задача 2 — убрать мёртвый интерфейс проброса

**Файлы:** `apps/desktop/src/tunnels.ts`, `tunnels.test.ts`, `locales/*.ts`,
`i18n.ts`

1. Удалить `tunnels.ts` и `tunnels.test.ts`; ключи `tunnel.*` (в `en.ts` их
   10) — из 13 словарей и `TranslationKey`.
2. Rust-команды туннеля (`tunnel_open`, `tunnel_status`, `tunnel_set_target`,
   `tunnel_close_all`) **оставить**: без права они ничего не сделают, а
   вернуть функцию будет дешевле. Записать это в ADR из задачи 1.
3. `grep -rni "tunnel\|port forward" README* docs/*.md` — пользовательские
   тексты и описание продукта не обещают проброс (ADR и задания не трогать).

## Задача 3 — текст окна согласия

**Файлы:** `locales/*.ts` (13), `i18n.ts`, `consent-dialog.ts`,
`consent-dialog.test.ts`

1. Переписать `consent.request.body`: что даёт «только просмотр» (видеть
   экран, включая запросы UAC) и что даёт «полное управление».
2. В окне — короткий список того, что включает полное управление, словами
   человека: управлять мышью и клавиатурой, в том числе в окнах
   администратора; открыть командную строку; перезагрузить или выключить
   компьютер (с предупреждением на экране); передавать файлы и просматривать
   папки; буфер обмена; записывать сессию; менять разрешение экрана. Без
   проброса портов (задача 1).
3. Список строится из одного источника и не расходится с `from_role`:
   массив ключей рядом с `consent-dialog.ts` и Rust-тест в `consent.rs`, который
   перечисляет поля `Grants` и падает на новом поле, пока его не учли в окне
   (комментарий в тесте: «обновить вместе со списком в consent-dialog.ts»).
4. Ничего не обещать про «включить по одному».
5. Список — `<ul>` внутри описания окна (`aria-describedby`), чтобы экранный
   диктор прочитал его до кнопок; axe (`accessibility.test.ts`) зелёный.

## Не делать

- Не добавлять переключатели прав в окно согласия.
- Не удалять сетевой механизм туннеля и его тесты в `crates/net`.

## Приёмка

- Сессия с полным управлением не получает `tunnel` (тест).
- В `apps/desktop/src` нет `tunnels.ts` и ключей `tunnel.*`.
- Текст окна не содержит обещания «enable each one separately» ни на одном из
  13 языков; перечень совпадает с `from_role`, тест падает на новом праве.
- Скриншот окна согласия в панели браузера (светлая и тёмная тема).

## Проверки

```bash
cd apps/desktop && npx tsc --noEmit && npx vitest run && npm run ipc-contract
cargo fmt --all -- --check
CARGO_INCREMENTAL=0 __COMPAT_LAYER=RunAsInvoker NASM="C:/Users/beta_win/AppData/Local/bin/NASM/nasm.exe" cargo test -p lumepeer-core -p lumepeer-integration-tests
```
