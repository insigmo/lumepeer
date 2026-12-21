# 14 — iPhone и iPad

Волна 4 · `lumepeer` · ADR 0204 · нужны: 12 · блокер: Apple Developer Program

**Цель.** То же, что 12, для iOS и iPadOS. На iPad — поддержка
аппаратной клавиатуры и трекпада (Magic Keyboard) как у настольного гостя.

## До старта

Владелец оформляет Apple Developer Program; без него нет ни TestFlight,
ни установки на телефон дольше чем на 7 дней. Пачка не начинается без
аккаунта.

## Прочитать до первой правки

- ADR 0202 и код 12 — всё, что можно повторить.
- ADR 0128 — подпись macOS (сертификаты и секреты рядом).
- Tauri 2 iOS: `tauri ios init`, сборка на macOS — нужна Mac-машина с
  Xcode (Mac VM `macos_new` подходит только если в ней есть Xcode и
  хватает ресурсов; иначе — GitHub-раннер macOS).

## Задачи

1. Проект Tauri iOS, гостевая раскладка, iPad — раскладка как на десктопе
   при ширине ≥ 768.
2. QR-сканер, Universal Links (`apple-app-site-association` на Pages).
3. Указатель и клавиатура на iPad: `pointer` события, перехват сочетаний
   там, где система позволяет.
4. Звук, буфер обмена, файлы через Files.
5. Сборка в `release.yml` и выкладка в TestFlight; App Store — по решению
   владельца.

## Definition of done

- TestFlight-сборка на устройстве владельца: QR → сессия с beta.
- ADR 0204.
