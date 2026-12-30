# Место на диске и в памяти

Замерено 13.11.2026 на чистой Linux-машине с Python 3.14 (зависимости ставились с нуля).

## Конфигурации

| Набор | Диск | Минимум RAM | Примечание |
|---|---|---|---|
| репозиторий (код, тесты, тестовый PDF) | < 5 МБ | — | ~1.4 тыс. строк Python |
| native-рантайм (`pip install -e .`) | 172 МБ (venv) | ~120 МБ | pdfplumber + 3 рендерера + FastAPI |
| + мост LibreOffice | +186 МБ скачать / +765 МБ установить | ~250 МБ на процесс soffice | `libreoffice-{writer,impress,draw,calc}-nogui` + `python3-uno` + unoserver |
| + docling | +~2 ГБ | ~2–4 ГБ | wheel torch 539 МБ + модели 530 МБ |
| + marker | +~3–4 ГБ | ~4 ГБ | surya layout 250 МБ + веса распознавания + torch |
| + OCR (PaddleOCR PP-Structure) | +~1 ГБ | ~1.5 ГБ | инференс на CPU медленный, но работает |
| PDF-Extract-Kit (все модели) | +15.1 ГБ | ~6 ГБ | не входит в поставку, только серверная сторона |
| сборка Page2Bit (Rust target + NSIS; Node.js/Tauri/WebView2 не нужны) | `page2bit.exe` 36,3 МБ + `pdfium.dll` 7,4 МБ в поставке; Cargo target — несколько ГБ (можно вынести в `CARGO_TARGET_DIR`) | — | только машина разработчика, в поставку идёт 4 файла |

## Page2Bit — нативный просмотрщик (31.12.2026)

- `page2bit.exe` (release, GNU x86_64, `egui/eframe` + `glow` + `pdfium-render`): **36 348 808 Б** (~34,7 MiB).
- `pdfium.dll` (UniDoc 0.2.8, pinned): **7 380 992 Б** (~7,0 MiB) — поставляется рядом с exe.
- `LICENSE` 1 099 Б, `THIRD_PARTY_LICENSES.txt` 432 236 Б (лицензии Rust-крейтов +
  PDFium BSD-3-Clause, собирается `packaging/collect_rust_licenses.py`).
- `Page2Bit_0.1.43_x64-setup.exe` (per-user NSIS): **10 628 148 Б** (~10,1 MiB);
  `Page2Bit-0.1.43-windows-x64.zip` (portable, ровно 4 файла): **15 292 698 Б** (~14,6 MiB).
- Сборка: Rust 1.100.1 (GNU или MSVC), Python 3 для сбора лицензий, NSIS 3. Node.js, Tauri и WebView2
  не используются; `node_modules`/`src-tauri/target` отсутствуют, Cargo target (~несколько ГБ) можно держать
  вне репозитория через `CARGO_TARGET_DIR`.

## Каким получается релизный установщик

| Вариант поставки | Размер |
|---|---|
| только native (без моделей и LibreOffice) | ~120–180 МБ |
| + мост LibreOffice | ~1.4–1.8 ГБ |
| + встроенные модели docling | ~2.5–3 ГБ |
| + модели OCR | ~3.5–4 ГБ |

Рекомендация: в базовый установщик класть **native + LibreOffice**, а нейродвижок догружать при первом
столкновении со сканом (~600 МБ один раз) — так загрузка остаётся меньше 2 ГБ, но после установки всё
работает офлайн.

## Стоимость native-движка в работе

~50 мс на страницу на одном ядре, ~120 МБ RSS на документ в 100 страниц — потому что pdfplumber это
чистый Python и никакая модель не загружается. Именно поэтому native-путь остаётся путём по умолчанию
на десктопе.
