# Rust-порт рендереров: `main` (бывшая ветка `feat/rust-port`)

Экспериментальная ветка от `b4bbe4f` (main, PdfToAll 0.1.43), влитая в `main` 31.12.2026 и
выпущенная как **Page2Bit 0.2.0** (репозиторий переименован в `vkust/Page2Bit`). Цель — перенести
Python-часть (рендереры/API/CLI) на Rust и объединить с нативным просмотрщиком Page2Bit.

## Page2Bit (нативный просмотрщик, Tasks 1–12)

Новый продукт **Page2Bit** (Windows-first, Rust/egui + PDFium) реализован в отдельных крейтах
workspace: `page2bit-render`, `page2bit-core`, `page2bit-api`, `page2bit-cli`,
`page2bit-platform`, `page2bit-viewer` (lib + бинарь `page2bit`). Tasks 1–12 завершены.

- **Ядро (`page2bit-core`)**: `PageSet` (страницы, повороты, undo/redo-снапшоты, OCR per-`PageId`),
  probe/render PDF и изображений через PDFium (координатный контракт с `/Rotate` и
  `effective_rotation`), текстовый слой/поиск/bbox, рендер области/экспорт, конвертация через
  `page2bit-render`, UniDoc-адаптер, установка/статус/удаление UniDoc-пака (0.2.8, закреплённые
  URL/SHA-256), поиск `pdfium.dll`, геометрия image-страниц, миграция legacy-пака
  `%LOCALAPPDATA%\PdfToAll\unidoc` → `%LOCALAPPDATA%\Page2Bit\unidoc`
  (`migrate::maybe_migrate_on_startup`, `PAGE2BIT_UNIDOC_DIR` → `PDFTOALL_UNIDOC_DIR` → default).
- **Viewer (`page2bit-viewer`)**: egui/eframe UI с вкладками, toolbar, миниатюрами и виртуализированным
  canvas (LRU-кэш текстур), три типа выделения (страницы/область/текст), операции со страницами и
  сохранение PDF, вставка изображений/файлов, OCR-панель и кэш OCR, конвертация выбранных/всего
  документа в DOCX/XLSX/PPTX/MD, печать, single-instance IPC, контекстное меню Windows,
  `--convert-to`, интеграция с дочерним процессом для OCR/конвертации, опциональная трассировка
  `PAGE2BIT_TRACE=1` (`start`/`window`/`first_page`).
- **Упаковка**: `packaging/page2bit.nsi` (per-user NSIS, `%LOCALAPPDATA%\Page2Bit`, ярлык, ключ
  удаления, `integrate install/uninstall`, без admin/WebView2) и `packaging/build-page2bit.ps1`
  (release-сборка `page2bit`, проверка/загрузка закреплённого `pdfium.dll`, сбор лицензий через
  `collect_rust_licenses.py` + PDFium BSD-3-Clause, stage из 4 файлов, portable zip, NSIS).
- **Тесты**: workspace `cargo test --locked --workspace` — 235 passed (226 из Tasks 1–11 + 7
  `tests/migrate.rs`, тест дефолтного пути/приоритета override'ов в `tests/unidoc_pack.rs`, тест
  `PAGE2BIT_TRACE`), fmt/clippy чистые; `python packaging/version.py --check` → 0.1.43.
- **Приёмка Windows (31.12.2026)**: собраны `Page2Bit-0.1.43-windows-x64.zip` (15 292 938 Б) и
  `Page2Bit_0.1.43_x64-setup.exe` (10 628 448 Б); чистая установка `/S` (файлы, ярлык, ключ
  удаления, 45 verb'ов контекстного меню), первый запуск смигрировал legacy UniDoc 0.2.8
  (`VERSION=0.2.8`, SHA-256 файлов совпали, legacy не изменён), офлайн-рендер без UniDoc-пака
  подтверждён trace+скриншотом, отсутствие PDFium даёт читаемый диалог ошибки без падения,
  single-instance handoff и `--convert-to` (DOCX/MD + суффикс ` (2)`) проверены, удаление `/S`
  полностью очистило `%LOCALAPPDATA%\Page2Bit`, реестр и контекстное меню; старый
  `%LOCALAPPDATA%\PdfToAll` не тронут. Замеры: окно 136 мс (3 стр.) / 124 мс (370 стр.),
  первая страница 193 мс (3 стр.) / 815 мс (370 стр.), RSS `WorkingSet64` 121.2 MiB (3 стр.) /
  129.2 MiB (370 стр.) / 121.5 MiB (20 стр.); цель <120 MB по `WorkingSet64` номинально не
  выполнена на ~1% (private memory 68.6 MiB). Интерактивные GUI-сценарии (кнопки, загрузка пака из
  UI, OCR-диалоги, сохранение/ошибки) headless не автоматизировались и перечислены в
  `docs/page2bit.md` как ручные.
- **Подробности**: `docs/page2bit.md` (архитектура, координатный контракт, сборка/упаковка,
  контекстное меню, ограничения, производительность, приёмка), разделы Page2Bit в `README.md` /
  `README.en.md`.

## Page2Bit и отказ от WebView2/Tauri (Task 12–13)

**Task 13 (31.12.2026):** старая Tauri/WebView2-оболочка полностью удалена из репозитория и релиза.

- Удалены `desktop/` целиком (Tauri `src-tauri/`, JS-фронтенд `desktop/web/` с vendor, `package.json`/lock,
  README, иконки, installer hooks — 56 tracked-файлов), `packaging/build-sidecar.ps1`, Python-тесты
  удалённого JS-UI (`tests/test_ui_single_engine.py`, `tests/test_preview_modes.py`), 3 UI-wiring теста
  `test_desktop_*` и Tauri-специфичные тесты в `tests/test_unidoc_engine.py`/`tests/test_unidoc_pack.py`.
- `Cargo.toml`: убран `exclude = ["desktop"]`; `.gitignore`: убрана секция Node/Tauri (оставлен `target/`).
- `packaging/version.py`: каноническая версия по-прежнему в `src/pdftoall/__init__.py`; удалены Tauri-части
  (`CARGO`/`TAURI_CONF`/`PACKAGE_JSON`/`cargo_version`/`cargo_lock_version`/`json`); остались проверка
  `[workspace.package]`, `Cargo.lock` для `page2bit-*`, `pyproject.toml` dynamic version и manpage;
  `--write`/`--check --tag 0.1.43` работают без `desktop/`.
- CORS: `crates/page2bit-api/src/api.rs` и `src/pdftoall/api.py` разрешают только
  `http://localhost[:port]` и `http://127.0.0.1[:port]`; `http://tauri.localhost`, `tauri://localhost` и
  внешние origin отклоняются без `Access-Control-Allow-Origin` (Rust-тест `api_end_to_end` и Python-тест
  `test_cors_allows_localhost_only`).
- Релиз: `.github/workflows/release.yml` — job `desktop` (Node/npm/Tauri CLI/NSIS+MSI/`desktop-installers`)
  заменён на job `page2bit` (`windows-latest`: checkout, Python 3.12 x64, Rust stable, установка NSIS при
  отсутствии `makensis`, `pwsh -File packaging/build-page2bit.ps1 -Version "$env:GITHUB_REF_NAME".TrimStart("v")`,
  артефакт `page2bit-package` с `dist/page2bit/Page2Bit_*_x64-setup.exe` и
  `dist/page2bit/Page2Bit-*-windows-x64.zip`); `publish.needs: [linux, windows, page2bit]`;
  `SHA256SUMS.txt` и GitHub Release включают Page2Bit-ассеты; jobs `linux`/`windows` совместимого CLI
  остаются.
- CI: в job `rust` добавлен guard `cargo tree --locked --workspace | grep -Eiq '(^| )(tauri|wry|webview2)'`
  → ошибка «unexpected WebView2/Tauri dependency».
- Статические проверки: `tests/test_page2bit_packaging.py` (7 тестов) — нет `desktop/`/`build-sidecar.ps1`;
  `page2bit.nsi` содержит `integrate install`/`integrate uninstall`/`RMDir /r "$INSTDIR"` и не содержит
  webview2/tauri; `version.py` без desktop/tauri; `release.yml` без tauri/desktop-installers и с job
  `page2bit`/`build-page2bit.ps1`; `Cargo.lock` без пакетов `tauri*`/`wry`/`webview2*`; README/README.en
  описывают Page2Bit и не содержат старых инструкций; guard в `ci.yml`.
- Пересборка/приёмка Windows (31.12.2026, GNU, NSIS 3.13, `CARGO_TARGET_DIR=%TEMP%\opencode\p2b-target`,
  HEAD `d8c2d60` после фикса Ctrl+C):
  `packaging/build-page2bit.ps1 -Version 0.1.43` → `Page2Bit-0.1.43-windows-x64.zip` 15 288 986 Б SHA-256
  `d22c4798befa8b941ab7b1b48e3b7607c887ab1215f3dfefe41cb1fa3a068433` (ровно 4 файла: `page2bit.exe`
  36 342 454 Б `1cfbdc8f…`, `pdfium.dll` 7 380 992 Б `d42c452a…`, `LICENSE`, `THIRD_PARTY_LICENSES.txt`),
  `Page2Bit_0.1.43_x64-setup.exe` 10 630 117 Б SHA-256
  `da9a5b9a64ddf209e99b42899740e90f4079e13068f2f748d35182ff6bf99789`. Предыдущие размеры/хэши
  (`31f02fb3…`/`c9df0497…`/`cea772c6…`) относятся к сборке после фикс-волны `3ee73ab` до фикса Ctrl+C.
  Фикс `d8c2d60`: `egui-winit` превращает Ctrl+C в `egui::Event::Copy` без `Key::C`, из-за чего выделенный
  текст не копировался; `handle_hotkeys` теперь принимает оба события (`copy_requested`), тест
  `copy_shortcut_accepts_egui_copy_event_and_key`. Фикс-волна `3ee73ab`: dirty referencing-вкладки
  не перезагружаются молча (предупреждение), OCR переносится по позициям при save-over-source, закрытие
  отменяет/ждёт фоновые задачи и чистит temp, миграция legacy UniDoc работает и в CLI/совместимых
  бинарниках, error-модалка рисуется последней, цели `--convert-to` резервируются, NSIS проверяет
  `ExecWait` и удаляет `%LOCALAPPDATA%\Page2Bit` при кастомном `$INSTDIR`, дубли путей экспорта
  отклоняются, `settings.json` — задокументированное ограничение v1.
- Нет WebView2/Tauri в поставке: `cargo tree --locked --workspace | Select-String 'tauri|wry|webview2'`
  пусто; PE-импорты `page2bit.exe` (`objdump -p`, 40 DLL) — только системные DLL (KERNEL32/USER32/GDI32/
  SHELL32/ole32/ws2_32/OPENGL32/dwmapi/…), без `WebView2Loader.dll`; `git grep -n -i -E 'tauri|webview2|wry'`
  (кроме docs/tests/README/AGENTS/Cargo.lock/ci.yml) — только negative-assertions CORS-теста
  `crates/page2bit-api/tests/api.rs`.
- Чистая установка/запуск/удаление (31.12.2026): `Page2Bit_0.1.43_x64-setup.exe /S` → exit 0 (файлы
  совпали по SHA, ярлык, ключ удаления, 45 verb'ов); запуск `page2bit.exe samples\quarterly-review.pdf` с
  `PAGE2BIT_TRACE=1`: процесс жив, trace `start 1798662147966`, `window 1798662148219` (+253 мс),
  `first_page 1798662148280` (+314 мс), stderr `migrated legacy UniDoc pack to
  C:\Users\vkust\AppData\Local\Page2Bit\unidoc` (`VERSION=0.2.8`), legacy `%LOCALAPPDATA%\PdfToAll\unidoc`
  не изменён (19 файлов, 0 отличий SHA-256 до/во время/после); новых процессов `msedgewebview2`
  не появилось (те же 6 системных PID до/во время/после, новых 0; дочерние процессы `page2bit` — только
  `conhost.exe`), закрытие штатное (`CloseMainWindow`). CLI: `page2bit.exe --version` → `page2bit 0.1.43`,
  `integrate status` → `installed`, `page2bit.exe convert samples\quarterly-review.pdf -o <temp> -f md
  -e native` → exit 0 (`quarterly-review.md` 2 868 Б, `# Quarterly Operations Review`).
  `%LOCALAPPDATA%\Page2Bit\uninstall.exe /S` → exit 0: каталог `%LOCALAPPDATA%\Page2Bit`, ярлык, ключи
  `Uninstall\Page2Bit`/`Software\Page2Bit` и все 45 verb'ов удалены, процессов `page2bit` нет, legacy
  `%LOCALAPPDATA%\PdfToAll` не тронут (0 отличий).
- Тесты: `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings` —
  чисто; `cargo test --locked --workspace -j 1` — **245 passed** (+ тест Ctrl+C; флейк `api_end_to_end` при `-j 4` —
  старый снимок temp-каталогов параллельных test-бинарников; изолированно проходит); Python `pytest -q` —
  **233 passed, 5 skipped** (238 collected; удалено 11 старых JS-UI/UI-wiring тестов);
  `ruff` чистый; `python packaging/version.py --check --tag 0.1.43` → `version ok: 0.1.43`;
  `tests/test_page2bit_packaging.py` — 8 passed.
- Ручная headed-приёмка установленного release (31.12.2026): проверены зум/поворот/страницы/темы/миниатюры,
  операции страниц (удалить/undo/redo/поворот/дублировать/добавить PDF/извлечь PDF), dirty-диалоги, Save/Save As,
  выделение текста и Ctrl+C (фикс `d8c2d60`), Ctrl+F-поиск, экспорт текста, панель «Текст» с OCR и поиском,
  область (копировать/PNG/OCR с модалкой результата), установка UniDoc 0.2.8 из UI с реальной загрузкой,
  конвертация выбранных страниц в Markdown и экспорт страниц в PNG, single-instance второй запуск и прокрутка
  370-стр. `Mir_Arktici_V-2.pdf`, реальные Explorer-verb'ы через Shell COM («Открыть в Page2Bit» и
  «Конвертировать в MD (Page2Bit)»), `integrate status`/45 verb'ов. Единственный сбой окружения: печать через
  `ShellExecuteW("print")` вернула code 31/OS error 1155 на машине с YandexPDF без print-verb — приложение
  показало понятную модалку ошибки и очистило temp. Подробности и скриншоты — `docs/page2bit.md`
  (`%TEMP%\opencode\ui-accept\`).

**Исторические разделы ниже** (Tasks 1–11, старые отчёты про Tauri/WebView2/`desktop/` и JS-фронтенд)
описывают уже удалённую оболочку и оставлены только как история.

## Сделано (пилот 1: Markdown + OCR flow)

- Удалён мёртвый `src/pdftoall/ocr_layout.py` и `tests/test_ocr_layout.py` (остатки marker/docling,
  в `src` не импортировались).
- Добавлен корневой Cargo-workspace (`Cargo.toml`, `desktop` в `exclude`, чтобы не ломать сборку Tauri)
  и крейт `crates/pdftoall-render`:
  - `src/model.rs` — serde-модель `Document/Page/Block/Table/TableCell/TextLine/TextRun/ImageAsset`,
    совпадающая с `src/pdftoall/model.py` (изображения — base64 в `data_b64`), плюс `sanitize_text`,
    `cell_visual_lines`, `Table::normalized/cell_grid`;
  - `src/markdown.rs` — порт `src/pdftoall/render/markdown.py`: заголовки/параграфы/списки/подписи,
    inline Markdown и HTML, GFM pipe-таблицы и HTML-таблицы с объединениями/заливками, data-URI
    изображения, разрывы страниц, TOC с отточиями, экранирование;
  - `src/flow.rs` — порт `_prepare_flow_blocks`/`_group_ocr_lines` из `render/docx.py`:
    слияние OCR-фрагментов в визуальные строки и абзацы, склейка переносов, маркированные/
    нумерованные пункты, табуляция разнесённых фрагментов (`tab_stop`), `first_line_indent`,
    `justify`, слияние заголовка-продолжения и вертикальные интервалы `space_before/after`;
  - `src/main.rs` — CLI `pdftoall-render [markdown|xlsx|pptx] <document.json> <output>` (2-аргументный
    вызов определяет формат по расширению `.xlsx`/`.pptx`, иначе Markdown).
- Тесты: `tests/markdown_parity.rs` + фикстуры `tests/fixtures/rich.{json,md}` (из
  `_rich_document()` в `tests/test_markdown.py`) и `ocr.{json,md}` (синтетические `ocr_line`-блоки);
  вывод Rust совпадает с Python побайтно (кроме CRLF/LF: Python на Windows пишет CRLF через
  `Path.write_text`, Rust — LF). `cargo test` — 3 passed.
- Проверен паритет вне фикстуры (временный скрипт, JSON из `dataclasses`):
  `samples/quarterly-review.pdf` (native), `plan.pdf` (UniDoc OCR) и случайные PDF (`dummy`,
  `somatosensory`, `arxiv_gan`, `drylab`, UniDoc 0.2.8) — Markdown-вывод Rust и Python совпал
  посимвольно после нормализации переводов строк (размеры 2868, 10957, 19, 661574, 996285,
  10429695 байт).

## Сделано (пилот 2: XLSX)

- `src/xlsx.rs` (крейт `pdftoall-render`, зависимость `zip` с deflate) — порт `render/xlsx.py`
  прямой генерацией OOXML без openpyxl:
  - `StyleTable` (fonts/fills/borders/cellXfs/numFmts, поворот текста, rich inline strings `<is><r>`);
  - лист «Документ»: 40-колоночная сетка, группировка строк, переносы/объединения, таблицы с
    `owner`-картой merge-ячеек, картинки (oneCellAnchor + media + drawing rels), разрывы страниц
    по страницам PDF, `print_area`, `fitToPage`, ориентация/поля/центрирование, колонтитулы
    `Page.furniture`, OCR-flow через `prepare_flow_blocks`;
  - листы таблиц (`P{page}_T{n}`): числовой парсинг en/континентальной записи, форматы чисел
    (`#,##0.##`, `0%`, `0.0%`, native-форматы `0.0`), объединения, ширины/высоты из `col_edges`/
    `row_edges`, шрифты/заливки/границы/выравнивание, `showGridLines=0`, `fitToPage`, ориентация;
  - лист `Index` (Page/Block/Type/Text), ширины колонок, закрепление `A2`, шапка;
  - `render_xlsx_bytes()` / `render_xlsx(doc, path)`; CLI `pdftoall-render xlsx in.json out.xlsx`.
- Тесты: `tests/xlsx_smoke.rs` (структура ZIP и ключевые узлы `workbook/sheet/styles/drawing`);
  `cargo test` — **5 passed** (3 Markdown/OCR + 2 XLSX), fmt/clippy чистые.
- Паритет с Python проверен через `openpyxl.load_workbook` (оба файла): `rich`-документ,
  `samples/quarterly-review.pdf` (native), `dummy`/`somatosensory`/`arxiv_gan`/`irs_f1040` (UniDoc)
  и `plan.pdf` (UniDoc OCR) — **0 отличий** по значениям/rich-text, объединениям, шрифтам/заливкам/
  границам/выравниванию/числовым форматам, ширине колонок и высоте строк, закреплению, gridlines,
  ориентации/fitToPage, `row_breaks`, `print_area`, количеству картинок; для rich-документа также
  совпали anchor col/row и ext картинки.

## Сделано (пилот 3: PPTX)

- `src/pptx.rs` (крейт `pdftoall-render`) — порт `render/pptx.py` прямой генерацией OOXML
  через `zip`; в `assets/pptx/` лежат статические части шаблона python-pptx (slideMaster1 +
  11 slideLayout + тема + presProps/viewProps/tableStyles/defaultTextStyle), поэтому пакет
  открывается PowerPoint и Python-превью без python-pptx:
  - `render_pptx_bytes(doc, title_slides)` / `render_pptx(doc, path, title_slides)`; CLI
    `pdftoall-render pptx in.json out.pptx`;
  - геометрия: единый масштаб `min(13.333/w, 7.5/h)`, центрирование страницы, титульный слайд
    (`doc.title`, «Converted from PDF · N pages»), `Page.background` первым `p:pic`, затем
    `Page.blocks + Page.furniture`;
  - текстовые блоки: одиночная строка (свой textbox по bbox строки, `wrap="none"`), многострочные
    абзацы одним textbox с мягкими `<a:br/>` (равномерные продолжения — один `<a:p>` c `marL`/
    `indent`, неоднородные/TOC — отдельные `<a:p>`), маркеры bullet-блоков, `estimate_font_size`
    для OCR-блоков без строк, `run`-стили (шрифт/кегль/цвет/жирный/курсив/подчёркивание);
  - таблицы: `a:tbl` с `gridCol`/`tr`, ширины/высоты из `col_edges`/`row_edges` (плюс пересчёт
    `p:xfrm/a:ext` как суммы колонок/строк, как в python-pptx) или равномерное деление с
    остатком в последней колонке/строке; merge `rowSpan`/`gridSpan`/`hMerge`/`vMerge`;
    `tableStyleId` (default или No Style при `border_color`), границы `a:lnL/R/T/B`, заливки
    `solidFill`/`noFill`, поворот `vert`/`vert270`, поля ячеек `marL/R/T/B`/`anchor`;
    длинные таблицы (>16 строк) режутся на новые слайды с повтором шапки;
  - картинки: `p:pic` + `a:blip`, `oneCellAnchor`-подобные позиции, ext/тип по magic bytes
    (png/jpg/gif/bmp/tiff), дедупликация одинаковых media-частей и отдельные rels на слайд;
  - упаковка: `[Content_Types].xml`, `_rels/.rels`, `docProps/{app,core}.xml`,
    `ppt/presentation.xml` + rels, `presProps/viewProps/tableStyles/theme`, master+11 layouts,
    `ppt/slides/slideN.xml` + rels, `ppt/media/*`.
- Тесты: `tests/pptx_smoke.rs` (структура пакета, обложка, merge/поворот/границы/заливка/
  картинка, разбиение длинной таблицы, `title_slides=false`) и unit-тесты в `src/pptx.rs`
  (`py_round` half-even, `estimate_font_size`, `_layout`); `cargo test` — **11 passed**
  (3 Markdown/OCR + 2 XLSX + 3 PPTX smoke + 3 unit), fmt/clippy чистые.
- Паритет с Python через `python-pptx` (сравнение каждого слайда/фигуры: позиции/размеры EMU,
  `bodyPr`/`pPr`/`rPr`, текст/раны/стили, таблицы с merge/границами/заливками/поворотом/
  ширинами колонок и высотами строк, картинки/байты, media-имена): `rich`-фикстура, кастомный
  документ (runs/таблица/merge/поворот/картинка), `samples/quarterly-review.pdf` (native),
  `arxiv_gan`/`irs_f1040`/`plan` (UniDoc) — **0 отличий**; также 0 отличий на крайних случаях:
  длинная 18-строчная таблица (16+3 с повтором шапки), таблица без `cells` + фон страницы +
  невалидный fill, повторы PNG/JPEG и дедупликация media (`image1.jpg`, `image2.png`), TOC/
  неоднородные/равномерные многострочные абзацы, пустой title, `title_slides=false` (через
  smoke-тест).
- Проверено открытием в Microsoft PowerPoint 16 через COM (readonly) Rust-файлов: sample
  (4 слайда, экспорт в PDF 60 431 Б), сложные таблицы/merge/поворот, длинная таблица,
  картинки — открываются без ошибок.

## Сделано (пилот 4: DOCX layout + flow)

- `src/docx/` (крейт `pdftoall-render`) — порт `render/docx.py` и `render/docx_layout.py`
  прямой генерацией OOXML через `zip`; статические части шаблона python-docx (styles,
  numbering, settings, webSettings, fontTable, theme, app.xml, заголовок document.xml)
  лежат в `assets/docx/`:
  - `mod.rs` — `render_docx_mode_bytes(doc, mode)` / CLI `pdftoall-render docx in.json out.docx
    [layout|flow]`; `package.rs` — сборщик пакета: `[Content_Types].xml`, root rels,
    `docProps/{app,core}.xml` (title/comments/category), `word/document.xml` с секциями
    (`pgSz`/`pgMar`/`cols`/`docGrid`, section-break параграфы), rels (`rId2` numbering,
    `rId3` styles, `rId5` settings, `rId6` webSettings, `rId7` fontTable, `rId8` theme,
    картинки с `rId9+`), дедупликация media, патч `styles.xml` (Normal + Heading1–4, в flow
    также `HeadingNChar`) и `numbering.xml` (клоны `List Number` с `startOverride`, numId
    с 10), inline/anchor DrawingML-картинки;
  - `common.rs` — общие хелперы (round-half-even, twips/EMU, цвета, TOC-регэкспы,
    `split_bullet_runs`, `split_trailing_number_runs`, baseline offset, estimate_font_size);
  - `metrics.rs` — метрики TTF через `ttf-parser` с воспроизведением PIL/FreeType
    `ImageFont.getlength(..., 1000)`: целочисленный advance из 26.6 fixed-point
    (`(round(units*ppem*64/upem)+32)>>6`), собственный разбор OpenType `kern` v0 format 0 с
    ограничением числа пар длиной субтаблицы (важно для Calibri), кернинг/advance-фолбэки;
    используется для `_measure_word_width`/`_measure_line_width`/`_fit_line_spacing`/
    `_fit_cell_font_size`/exact-планов;
  - `layout.rs` — порт layout-рендерера: VML-текстбоксы (`v:shape` + `w:txbxContent`,
    стили/цвета/повороты/подчёркивания/rise/spacing, TOC-блоки с отдельными номерами страниц
    и отточиями, bullet-овалы ZapfDingbats/символов), плавающие таблицы `w:tblpPr` с
    merge (`gridSpan`/`vMerge`), заливками, границами, вертикальным текстом, ширинами/высотами
    из `col_edges`/`row_edges`, `_fit_cell_font_size`; якорные картинки (`wp:anchor`,
    `behindDoc=1`), фоновая страница и `Page.furniture`, многоколоночные секции;
  - `flow/` — порт flow-рендерера:
    - `flow/mod.rs`: `FlowPara` (python-docx-совместимые `pPr`: pStyle, keepNext,
      pageBreakBefore, numPr, pBdr, tabs, spacing, ind, contextualSpacing, jc), runs
      (`rFonts/b/i/color/spacing/position/sz/u`, `xml:space`), `_append_styled_specs`,
      `_exact_line_plan`/`_line_spacing_plan`/`_flow_line_char_spacing`, flow-таблицы
      (`tblPr/tblGrid/trPr/trHeight/cantSplit`, merge, tcMar/shd/textDirection/vAlign,
      `_fill_flow_cell`, fit-font, drop trailing <4.5pt empty rows, `_set_flow_table_cell_widths`),
      OCR-flow (`_prepare_flow_blocks` из `flow.rs`, heading/bullet/caption/image/table,
      Normal + Heading Char styles, page_break_before);
    - `flow/native.rs`: `_render_flow_docx` — margins по классам размеров страниц, секции,
      anchor-параграф с page-anchored VML-колонтитулами, фоновые горизонтальные правила
      (`pBdr`) или anchor-картинка, позиционные строки (`_group_flow_rows`, табы, exact-планы,
      проза/абзацы/маркированные и нумерованные списки без авто-глифа, Heading/keepNext), TOC,
      разбиение блоков с плавающим baseline (`_flow_lines_need_split`), merge фрагментов строк
      (`_merge_flow_row_fragments`), inline-формулы как якорные картинки
      (`_flow_inline_image_ids`), inline-картинки, numbering override;
    - `flow/background.rs`: анализ альфа-слоя фонового PNG (`_background_horizontal_rules`)
      и стирание прямоугольников таблиц с перекодированием PNG (`_flow_background_png`,
      crate `png`; пиксели совпадают с PIL, байты PNG отличаются).
- Тесты: `tests/docx_smoke.rs` (4 smoke-теста: layout VML/таблица/якоря/секции; flow
  стили/списки/numbering/inline-картинка/таблица; OCR-flow + удаление хвостовой пустой
  строки таблицы; валидация режима) и 2 unit-теста метрик; `cargo test` — **17 passed**
  (5 unit + 3 Markdown/OCR + 2 XLSX + 3 PPTX + 4 DOCX), fmt/clippy чистые.
- Паритет с Python (структурное сравнение DOM `word/document.xml`, `styles.xml`,
  `numbering.xml`, `docProps/core.xml`, media-имён/байт):
  - layout: синтетический rich-документ (2 страницы, landscape-секция, картинки/фон/таблица/
    колонтитул), `samples/quarterly-review.pdf`, `dummy`, `arxiv_gan`, `irs_f1040`, `plan`,
    `document_1`, `aerodynamics04`, `somatosensory`, `drylab` — **все EQUAL** (media байты
    совпадают);
  - flow: синтетический sample, `document_1` (document.xml/styles/numbering/core EQUAL,
    media PNG пиксельно равен), `aerodynamics04`, `plan` (UniDoc, скан), 76-страничная книга
    «Условия полетов в арктике 2022 год.pdf» (TOC/таблицы/картинки/numbering, media байты
    совпадают), OCR-фикстура и синтетический OCR-документ (heading/bullets/caption/image/
    таблица/furniture), JPEG-картинка в layout и flow — **все EQUAL**.
  - Word 16 COM открывает Rust layout (2 стр.) и flow (3 стр.) файлы и экспортирует в PDF с
    ожидаемым числом страниц; python-docx открывает все проверенные Rust-файлы.

## Сделано (пилот 5: pipeline, CLI, API, jobs, UniDoc pack, image input)

- Добавлен крейт `crates/pdftoall` (библиотека `pdftoall`, бинарники `pdftoall` и `pdftoall-api`):
  - `unidoc.rs` — адаптер UniDoc: поиск `unidoc-engine` (`UNIDOC_ENGINE_BIN` → установленный
    pack → PATH → рядом с exe), запуск `unidoc-engine parse <path> --json` с таймаутом
    `UNIDOC_TIMEOUT` (600 с), строгий маппинг контракта `pdftoall-document/1` в `Document`
    с теми же проверками, что `engines.py` (`schema`, `kind`, `ocr_line`, bbox/float/int,
    base64 изображений, non-finite/overflow, обязательные поля, `source`-fallback);
    exit 2 → `Input` (422), прочие ошибки → `Engine` (501), таймаут/запуск/невалидный JSON —
    с теми же текстами;
  - `engines.rs` — `available_engines()`, `resolve_engine("auto"→unidoc)`, удалённые
    `docling`/`marker`, `which`, `unoconvert_path`, `soffice_path` (env/PATH/Program Files,
    `.exe`→`.com` на Windows);
  - `unidoc_pack.rs` — порт `unidoc_pack.py`: константы v0.2.8 (SHA-256 `dfd9d847…`, лимиты
    100 MiB / 300 MiB / 100 записей), `unidoc_status` (включая `update_available`,
    `install_available`, неполные установки), `install_unidoc_pack` / `remove_unidoc_pack`:
    проверка URL (`https` или `file://` только через env override), pinned SHA-256 до сети,
    потоковая загрузка (ureq + native-tls на Windows / `file://`), проверка архива (zip-slip,
    абсолютные пути/диск, `..`/`.`/пустые сегменты, обратные слэши, symlink/encrypted/duplicate
    записи, обязательные файлы, манифест моделей с bytes/SHA-256), безопасная распаковка с
    лимитами, staging `.unidoc-work-*`, атомарная замена с backup `.unidoc-backup-*` и
    восстановлением при ошибке, прогресс-события `download/verify/extract/install/done`;
  - `image_input.rs` — PNG/JPEG/WebP/BMP/TIFF/GIF: EXIF-ориентация (`image` decoder), много-
    кадровые TIFF (`tiff` crate) и GIF, сохранение исходных байт PNG/JPEG когда безопасно,
    конвертация прозрачности, страницы A4 (ландшафт/портрет, поля 18pt, bbox по центру),
    `image_to_document`, `image_page_count`, `image_to_pdf` (минимальный PDF с DCTDecode
    JPEG-кадрами для LibreOffice-моста) и `image_as_pdf` (temp-dir);
  - `pipeline.rs` — `parse`/`convert`/`detect` с прогрессом и отменой: `auto` требует UniDoc,
    `native` для изображений вставляет оригинальные картинки, для PDF в Rust использует
    встроенный UniDoc-пайплайн (pdfplumber-диагностика осталась в Python); рендеры вызывают
    `pdftoall-render` (DOCX layout/flow, XLSX, PPTX, Markdown); `detect` считает
    pages/chars/tables/scanned/dominant_merged_table/columns/multi_column/recommended_engine
    по UniDoc-документу (колонки — occupancy-проекция слов, приближённых делением строки
    пропорционально длинам слов; на `02_two_column.pdf`/`07_three_column.pdf` даёт 2/3,
    на `document_1.pdf` `dominant_merged_table=true`, на `sample` columns=1);
  - `libreoffice.rs` — мост LibreOffice: `UNO_INPUT_FILTERS` (docx/odt/rtf/pptx/odp),
    `unoconvert` (с авто-запуском `unoserver` и проверкой порта) или прямой `soffice`
    (`--headless --infilter=… --outdir`, временный профиль, таймаут 240 с), валидация
    результата (размер ≥200 Б, маркер `encrypted and can` в XML/RTF/fallback-байтах);
  - `jobs.rs` — потоковый `JobManager`: `submit` (санитизация имён загрузок, дедупликация,
    форматы/режим), фоновый поток с прогрессом `{name}: {stage}`, кооперативная отмена
    (`cancelling`→`cancelled`), упаковка результатов в `result.zip` (с дедупликацией имён),
    snapshots с теми же полями/`download_url`/`result_ready`, `get/list/cancel/result_path/delete`,
    очистка workspace при отмене/ошибке/удалении;
  - `api.rs` — локальный HTTP/1.1 сервер без фреймворков (по соединению на запрос):
    `/health`, `/detect`, `/convert` (multipart, несколько файлов/форматов, одиночный файл
    или zip, `Content-Disposition`, `docx_mode`/`engine`/`libreoffice`, очистка temp),
    `/jobs` (POST/GET, `{id}`, `/cancel`, `/result`, DELETE 204), `/unidoc-pack`
    (GET/POST install/DELETE с busy-lock 409, ошибки 400/502); статусы и тексты ошибок как
    FastAPI (422/501/500/404/409), CORS только для `localhost`/`127.0.0.1`/`tauri.localhost`
    и `tauri://localhost`, multipart с повторяющимися `files`, `filename*`, urlencoded,
    chunked и `Expect: 100-continue`; ответы — только после чтения в память, temp-каталоги
    удаляются;
  - `cli.rs` + `src/bin/{pdftoall,pdftoall-api}.rs` — порт `cli.py`: `--version`,
    `convert` (файлы/каталоги рекурсивно, дедупликация stem `-2`, `--json`, `--progress`,
    `--libreoffice` с пропуском неподдерживаемых форматов, `--docx-mode`, exit 2 при ошибках
    пакета/отдельного файла), `info`, `engines`, `serve [--host --port --log-level]`;
    Ctrl+C на Windows печатает `cancelled` и завершает с кодом 130; `pdftoall-api` — тот же
    CLI (нужен для sidecar `serve`/`--version`).
- Тесты: `tests/unidoc_mapping.rs` (4), `tests/unidoc_pack.rs` (7), `tests/image_input.rs` (5),
  `tests/pipeline.rs` (8, включая проверку читаемости `image_to_pdf` через UniDoc),
  `tests/api.rs` (1 сквозной: health/CORS/OPTIONS, detect, convert single/zip/markdown/flow,
  ошибки 422, очистка temp, jobs single/batch/result/delete/404, UniDoc sample PDF, fake pack
  install/health/remove/ошибки 400/502), `tests/cli.rs` (6: version/engines + `pdftoall-api
  --version`, info/convert, batch с одноимёнными stem, рекурсивный каталог с ошибкой,
  progress/broken image, аргументы/каталог по умолчанию). `cargo test --workspace` —
  **48 passed** (17 в `pdftoall-render` + 31 в `pdftoall`), fmt/clippy чистые.
- Паритет пайплайна (Rust CLI/API vs Python `convert(..., engine="unidoc")`):
  - layout DOCX: DOM `word/document.xml`/`styles.xml`/`numbering.xml`/`docProps/core.xml`
    совпадает для `samples/quarterly-review.pdf`, `document_1.pdf`, `aerodynamics04.pdf`,
    `plan.pdf` (скан), плюс ранее проверенные документы пилота 4;
  - flow DOCX: совпадает для OCR-скана `plan.pdf` и изображений; для цифровых PDF
    (`sample`, `document_1`, `aerodynamics04`) текст/страницы/таблицы совпадают, но
    различаются разбиение на раны и `w:ind` из-за отсутствия `attach_word_positions`
    (см. ограничения);
  - XLSX/PPTX/Markdown: `openpyxl`/`python-pptx`/побайтовое сравнение — совпадение на всех
    четырёх PDF в flow и на `sample`/`aerodynamics04` в layout; в layout для
    `document_1`/`plan` Python-рендер DOCX мутирует `cell.font_size` пустых ячеек, и
    последующий XLSX в том же вызове получает 9.8/11.3 вместо fallback 9/10 (Rust-рендеры
    принимают `&Document` и не мутируют документ; при отдельной конвертации XLSX совпадение);
  - изображения (PNG/JPEG, native): DOCX layout/flow DOM EQUAL, Markdown равен, PPTX —
    те же слайды/фигуры, XLSX — те же листы/размеры/картинки; media-имена/байты совпадают
    (в XLSX `jpg` нормализуется в `jpeg`, как у openpyxl).
- Кросс-языковая проверка паритета: `crates/pdftoall/scripts/parity_check.py --rust-bin
  <pdftoall.exe> [files...]` (по умолчанию `samples/quarterly-review.pdf` + сгенерированный PNG).
  Python-выводы рендерятся по одному формату за вызов, чтобы мутации общего `Document`
  (`attach_word_positions`, fallback `cell.font_size` в layout-DOCX) не влияли на сравнение;
  сравниваются DOCX (DOM `document/styles/numbering/core` + media), XLSX (`openpyxl`),
  PPTX (`python-pptx`), Markdown (с нормализацией CRLF→LF: Python `Path.write_text` на Windows
  пишет CRLF, Rust — LF). Flow-DOCX на цифровых PDF помечается как `KNOWN-DIFF`, с `--strict-flow`
  считается ошибкой. Прогон: `samples/quarterly-review.pdf`, `plan.pdf`, `document_1.pdf`,
  `aerodynamics04.pdf`, PNG — `PARITY OK`.
- `docs/rust_port.md`, `Cargo.toml`/`Cargo.lock` обновлены; desktop-сборка пока использует
  Python-sidecar (`build-sidecar.ps1`/PyInstaller) — переключение sidecar на Rust-бинарник
  `pdftoall-api` и удаление Python-реализации планируются после приёмки паритета.

## Сделано (пилот 6: desktop-sidecar на Rust, CI/версия)

- `packaging/build-sidecar.ps1` теперь собирает Rust-sidecar:
  `cargo build --release --locked -p pdftoall --bin pdftoall-api --target <triple>` и копирует
  `pdftoall-api[.exe]` в `desktop/src-tauri/binaries/pdftoall-api-<triple>[.exe]`; проверяет
  `--version`. Python/PyInstaller sidecar-сборка удалена.
- `.github/workflows/release.yml` (job `desktop`): убраны setup-python/PyInstaller/`pip install
  .[api]`; Rust-sidecar собирается `packaging/build-sidecar.ps1` до `tauri build`.
- `.github/workflows/ci.yml`: добавлен job `rust` (ubuntu-latest: `cargo fmt --all -- --check`,
  `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked
  --workspace`, release-сборка Linux-бинарника и image-смоук; ставится `pkg-config`/`libssl-dev`
  для native-tls); CI запускается и для ветки `feat/rust-port` (run `52599963371` — все jobs,
  включая `rust`, зелёные на Ubuntu; run `52600352873` — `rust` с release-сборкой Linux-бинарника
  и image-смоуком зелёный).
- `packaging/version.py`: `--write`/`--check` синхронизируют и проверяют версию root
  `Cargo.toml` (`[workspace.package].version`) и записи `pdftoall`/`pdftoall-render` в корневом
  `Cargo.lock` (вместе с прежними `src/pdftoall/__init__.py`, `desktop/src-tauri/Cargo.toml`/
  `Cargo.lock`). `python packaging/version.py --check` — `version ok: 0.1.43`.
- `desktop/src-tauri/src/main.rs`: добавлен необязательный env-hook `PDFTOALL_API_PORT`
  (предпочитаемый порт sidecar; без переменной поведение прежнее — 8765/8766–8799); комментарий
  `stop_backend` обновлён под одиночный Rust-процесс (taskkill дерева сохранён для старых сборок).
- Проверка запуском (локально, GNU-тулчейн + MinGW, установленное приложение 0.1.43 не трогалось):
  `build-sidecar.ps1 -Triple x86_64-pc-windows-gnu` собрал `pdftoall-api-x86_64-pc-windows-gnu.exe`
  (16 006 438 Б); Tauri debug-приложение собрано с этим sidecar; запуск с `PDFTOALL_API_PORT=18766`
  поднял `pdftoall-api.exe` из `target/debug`, `/health` → `status=ok, version=0.1.43,
  engines.native=true, engines.unidoc=true`, `/unidoc-pack` → `installed=true, version=0.2.8`;
  закрытие окна (`CloseMainWindow`) завершило и desktop, и sidecar, порт 18766 освободился.
  Принудительное `Stop-Process` без штатного выхода оставляет sidecar (как и раньше для PyInstaller).
- Релизные NSIS/MSI локально с Rust-sidecar не пересобирались (на машине запущено установленное
  приложение 0.1.43); workflow обновлён, сборка проверится на CI. Портативные zip/CLI-пакеты
  (`build-windows.ps1`/`build-linux.sh`) пока собираются из Python до удаления Python-реализации.

## Сделано (пилот 7: портативные CLI-сборки на Rust)

- `packaging/build-windows.ps1` собирает Rust-бинарник `pdftoall.exe` (`cargo build --release
  --locked -p pdftoall --bin pdftoall --target <triple>`) вместо PyInstaller `--onedir`;
  смоук: `--version`, `info docs/desktop.png`, конвертация изображения `-e native` во все
  4 формата (PDF/OCR требуют UniDoc, который десктоп-приложение ставит автоматически),
  `pdftoall serve --port 18765` → `/health`; в zip кладутся `pdftoall.exe`, `README.txt`,
  `LICENSE`, `THIRD_PARTY_LICENSES.txt` (Rust-крейты).
- `packaging/build-linux.sh` аналогично собирает `target/release/pdftoall`, копирует в
  `dist/pdftoall/pdftoall`, тот же image-смоук и API-смоук, лицензии Rust-крейтов, затем
  `nfpm` (deb/rpm) и tar.gz.
- Новый `packaging/collect_rust_licenses.py`: обходит граф зависимостей workspace через
  `cargo metadata --locked`, читает LICENSE*/NOTICE* из registry-исходников (fallback — SPDX
  expression), детерминированно пишет `THIRD_PARTY_LICENSES.txt` (после пилота 8 — 96 872 Б).
- `.github/workflows/release.yml`: в jobs `linux`/`windows` добавлен Rust toolchain; убраны
  `pip install pyinstaller` и `pip install -e ".[api]"`; на Linux добавлены `pkg-config`/
  `libssl-dev` для native-tls; Python остаётся только для `version.py`, сборщика лицензий и
  `render_nfpm.py`.
- Проверено локально (GNU-тулчейн, `-OutputRoot` в temp): `build-windows.ps1 -Version 0.1.43
  -Triple x86_64-pc-windows-gnu` → `pdftoall.exe` 19 630 011 Б (с `pdfium-render` и TLS-фиксом
  после пилотов 8/10), image-смоук (docx/pptx/xlsx/md), API-смоук, zip
  `pdftoall-0.1.43-windows-x64.zip` — 6 122 094 Б (вместо ~47 МБ PyInstaller).
- `README.md`/`README.en.md`/`desktop/README.md` обновлены под Rust-sidecar и Rust-сборки.

## Сделано (пилот 8: word positions через PDFium для flow-DOCX)

- `crates/pdftoall/src/word_positions.rs` — порт `ingest.attach_word_positions` на Rust с
  динамической загрузкой PDFium (`pdfium-render = "=0.9.4"`, та же версия/ABI, что у UniDoc):
  - поиск библиотеки: `PDFIUM_PATH` → рядом с `unidoc-engine` → каталог UniDoc-пака →
    рядом с исполняемым файлом; если библиотеки нет — шаг молча пропускается;
  - извлечение символов PDFium (`text.chars()`: unicode, loose/tight bounds, `origin`,
    `scaled_font_size`, `angle_degrees`, `font_name`, `is_generated`), поворот в top-left
    координаты страницы; `x0` берётся из origin, а `x1` для горизонтального текста — из origin
    следующего символа на той же строке (если между ними нет сгенерированного PDFium пробела):
    это совпадает с границами символов pdfminer/pdfplumber, тогда как loose-bounds PDFium
    включает боковые свесы глифов (`r`, `f`); сгенерированные пробелы исключаются из
    `space_chars`, чтобы не разрезать слова в обоснованном тексте;
  - перенесены `_line_space_flags`, `_has_space_glyph_between`, `_rebuild_line_runs_with_spaces`,
    `_apply_char_rises_to_runs`, `_enrich_line_from_chars` (word_boxes, восстановление пробелов,
    rise-стили), `_lines_from_chars`/повёрнутые строки для ячеек таблиц, `cell.text_top_offset`,
    `cell.line_word_boxes`; строки/картинки/таблицы и rotated-страницы обрабатываются как в Python;
  - хук в `pipeline::convert`: для `docx` + `flow`, если `engine != "native"`, `source` — файл и
    есть непустые строки без `word_boxes`, документ клонируется и перед рендером вызывается
    `attach_word_positions` (как `render_docx` в Python; остальные форматы не затрагиваются).
- Тесты `tests/pipeline.rs::word_positions_are_attached_via_pdfium` (пропускается без UniDoc/PDFium;
  на `samples/quarterly-review.pdf` проверяются word boxes и их число в заголовке) и
  `detect_counts_two_and_three_columns_on_corpus` (2/3 колонки на `benchmarks/corpus`), плюс
  `/detect` битого PDF в API-тесте. `cargo test --workspace` — **50 passed** (17 render + 33
  pdftoall), fmt/clippy чистые.
- Сравнение с Python (`parity_check.py`, UniDoc + установленный UniDoc-пак с `pdfium.dll`):
  - `plan.pdf` (скан) — flow-DOCX по-прежнему **EQUAL**; layout/XLSX/PPTX/MD всех проверенных
    файлов EQUAL;
  - `sample/quarterly-review.pdf` flow: все абзацы и таблицы совпадают, кроме 3 строк
    маркированных списков (Rust сопоставил ZapfDingbats-буллет через PDFium и строит точный
    word-box план с трекингом, Python pdfplumber видит глиф `l` вместо `●`, не привязывает
    word boxes и ставит таб);
  - `document_1.pdf` flow: DOM отличается только одним `w:position` (rise 1 vs 2 из-за
    несовпадения bbox PDFium/pdfplumber) и байтами фонового PNG (перекодирование, пиксели равны);
  - `aerodynamics04.pdf` flow: 215/215 абзацев с одинаковым текстом; остались только
    run-level отличия `w:spacing`/`w:position` в word-box планах (первое — `p[1]/r[2]/rPr`),
    прежнее структурное расхождение (216 vs 184/197 элементов) ушло.
- `parity_check.py` по-прежнему помечает flow-DOCX цифровых PDF как `KNOWN-DIFF` (числовые
  отличия PDFium vs pdfplumber), с `--strict-flow` — ошибка.

## Сделано (пилот 9: локальная сборка релизных NSIS/MSI с Rust-sidecar)

- Пересобран Rust-sidecar под GNU-тулчейн (`build-sidecar.ps1`, с учётом `pdfium-render` и
  TLS-фикса пилота 10): `pdftoall-api-x86_64-pc-windows-gnu.exe` — 19 630 061 Б.
- `tauri build --bundles nsis,msi` (release, внешний `CARGO_TARGET_DIR`) собрал установщики:
  `PdfToAll_0.1.43_x64-setup.exe` — **9 355 424 Б** (SHA-256
  `badaaa17016d43811ccbd728e1894a029dec82b3fa1b4857a3fea6ce1f35f048`),
  `PdfToAll_0.1.43_x64_en-US.msi` — **13 377 536 Б** (SHA-256
  `552974da18f9837b81b10e1efe36801e21a621dce0b7a276bc1d1d0ee9d08e36`) — вместо ~48,5/49,7 МБ
  с Python-sidecar.
- MSI проверен безопасным административным извлечением (`msiexec /a ... TARGETDIR=temp`):
  внутри `PFiles/PdfToAll/pdftoall-api.exe` (19 630 061 Б, SHA-256 совпадает с собранным
  Rust-sidecar) и `pdftoall-desktop.exe` (22 522 130 Б). Извлечённая пара запущена с
  `PDFTOALL_API_PORT=18767`: desktop поднял sidecar, `/health` → `0.1.43` (`native:true,
  unidoc:true`), `/unidoc-pack` → `installed:true, 0.2.8`; `POST /convert` для
  `samples/quarterly-review.pdf` (`docx`, `unidoc`, `flow`) вернул DOCX с `w:spacing`/`w:position`;
  штатное закрытие окна завершило оба процесса.
- `README.md`/`README.en.md`: размеры обновлены на Rust-сборку (zip ~6 МБ, NSIS ~9 МБ,
  MSI ~13 МБ).

## Сделано (пилот 10: чистая установка NSIS, исправление HTTPS-загрузки UniDoc-пака)

- Полная проверка на этой машине (с разрешения пользователя):
  - старое установленное приложение 0.1.43 (Python-sidecar) закрыто, удалено через
    `%LOCALAPPDATA%\PdfToAll\uninstall.exe /S` (exit 0), остатки `PdfToAll` и
    `%LOCALAPPDATA%\com.pdftoall.desktop` очищены;
  - новый NSIS `PdfToAll_0.1.43_x64-setup.exe /S` установлен с exit 0 в `%LOCALAPPDATA%\PdfToAll`:
    `pdftoall-api.exe` (19 630 061 Б, SHA-256 совпал с собранным), `pdftoall-desktop.exe`,
    `uninstall.exe`, `WebView2Loader.dll`.
- **Найден и исправлен баг HTTPS:** при первом запуске UI показал «Не удалось установить движок
  UniDoc: Failed to fetch», в `api-server.log` — паника `ureq`:
  `uri scheme is https, provider is Rustls but feature is not enabled: rustls` (поток с
  `pack_lock` падал, мьютекс отравлялся → последующие POST давали 409). Причина: в `ureq 3.6`
  фича `native-tls` не включает провайдер по умолчанию, нужен явный
  `Config::builder().tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).build())
  .build().new_agent()`. Исправлено в `crates/pdftoall/src/unidoc_pack.rs`, sidecar и установщики
  пересобраны.
- После чистой переустановки обновлённого NSIS:
  - первый запуск приложения: sidecar стартует на 8765 с `unidoc:false`, UI сам вызывает
    `POST /unidoc-pack/install`; Rust-sidecar скачал реальный GitHub-ассет `unidoc-engine-0.2.8-
    windows-x64.zip` (~43,5 МБ) по HTTPS через native-tls (за ~5 с: 7,5 → 27,5 МБ → установлено),
    проверил закреплённый SHA-256 `dfd9d847…`, распаковал 10 файлов в
    `%LOCALAPPDATA%\PdfToAll\unidoc` (`VERSION=0.2.8`); `/health` → `unidoc:true`;
  - проверка UI через WebView2 CDP (порт 9223): страница загрузилась, «API на связи · 0.1.43»,
    ошибок установки движка нет; загружен `samples/quarterly-review.pdf` через `#file-input`,
    нажата «Конвертировать» → вкладки `DOCX/XLSX/PPTX/MD`, ошибок нет, flow-DOCX предпросмотр
    показал заголовок/текст и 1 таблицу (10 абзацев в `section.docx`), скриншот сохранён в
    `%TEMP%\opencode\installed-rust-verify\ui.png`;
  - приложение закрыто, порты 8765/9223 свободны; новая версия оставлена установленной в
    `%LOCALAPPDATA%\PdfToAll`, UniDoc-пак 0.2.8 на месте.
- Портативный Windows zip пересобран (`pdftoall.exe` 19 630 011 Б, zip 6 122 094 Б).
- CI: в job `rust` добавлены установка `nfpm` и полная сборка Linux-пакетов
  (`build-linux.sh 0.1.43`, проверка `.deb`/`.rpm`/`.tar.gz` и содержимого `.deb`); шаблон
  `nfpm.yaml.in`/`render_nfpm.py` теперь поддерживают `PDFTOALL_DIST_DIR` (`@@DIST@@`).
  Прогон `52611524636` (Ubuntu) — все jobs зелёные, собраны:
  `pdftoall_0.1.43_amd64.deb` — 4 023 324 Б, `pdftoall-0.1.43-1.x86_64.rpm` — 4 007 429 Б,
  `pdftoall-0.1.43-linux-x86_64.tar.gz` — 3 901 572 Б; `dpkg-deb -c` подтвердил
  `usr/lib/pdftoall/pdftoall`; image/API-смоуки и `THIRD_PARTY_LICENSES.txt` (94 829 Б) прошли.

## Ограничения пилота

- `native`-парсер (`ingest.py`, pdfplumber) остаётся в Python как диагностический. В Rust для
  PDF `native` — алиас встроенного UniDoc-пайплайна; `detect()` в Rust также использует UniDoc,
  поэтому на сканах он видит OCR-текст/таблицы (`plan.pdf`: chars 7784, tables 3, scanned=true
  против 0/0/true у Python pdfplumber), а счётчик символов цифровых PDF может отличаться
  (`aerodynamics04`: 21956 против 22901) — остальные поля (`pages`, `tables`, `scanned`,
  `columns`, `multi_column`, `dominant_merged_table`, `recommended_engine`) совпадают.
- DOCX UniDoc flow на **цифровых** PDF: `attach_word_positions` портирован (PDFium из
  `PDFIUM_PATH`/UniDoc-пака); при отсутствии `pdfium.dll` шаг пропускается (как Python без
  pdfplumber). Точный побайтовый DOM flow-DOCX на цифровых PDF не гарантируется: остаются
  отличия `w:spacing`/`w:position` из-за bbox/шрифтовых метрик PDFium vs pdfplumber и буллеты
  ZapfDingbats (PDFium распознаёт `●`, pdfplumber — `l`), поэтому `parity_check.py
  --strict-flow` на таких файлах сообщает отличия; для OCR-сканов и изображений flow-DOCX
  совпадает полностью.
- Rust-XLSX проверен через openpyxl; открытие именно Microsoft Excel для Rust-файла ещё не
  проверялось (тема/доп. свойства не генерируются — только обязательные части пакета).
- Rust-PPTX: визуальный предпросмотр `desktop/web/pptx-preview.js` на Rust-файлах отдельно не
  прогонялся (XML соответствует python-pptx-выводу, PowerPoint открывает); метаданные
  `docProps/core.xml`/`app.xml` минимальные (без даты/автора исходного PDF).
- DOCX: пакет не содержит `stylesWithEffects.xml`, `customXml/*` и `docProps/thumbnail.jpeg`
  (python-docx/Word открывают без них); фон `_flow_background_png` перекодируется в PNG
  (пиксели совпадают с PIL, байты/размер отличаются).
- Rust-API: HTTPS-загрузка UniDoc-пака реализована через `ureq`+`native-tls`, но вживую
  проверена только `file://`-установка (fake pack) и реальный установленный UniDoc; заголовки
  `Content-Type`/`Content-Disposition` и коды ответов проверены сквозным тестом. Сервер
  однопоточный по соединению (один запрос на соединение, `Connection: close`), без TLS и
  access-логов uvicorn.
- Rust-CLI/упаковка: `build-sidecar.ps1`, `build-windows.ps1` и `build-linux.sh` собирают
  Rust-бинарники; Python в build-скриптах остался только для `version.py`,
  `collect_rust_licenses.py` и `render_nfpm.py`. Linux-пакеты проверены сборкой в CI/Ubuntu
  (run `52611524636`), Windows NSIS — чистой установкой на этой машине (пилот 10), MSI —
  административным извлечением; релизные артефакты с Rust-бинарниками ещё не публиковались.
- Portable Rust CLI, как и раньше Python CLI без десктопа, для PDF/OCR требует установленный
  UniDoc-пакет (`auto` без него возвращает понятную ошибку); `-e native` для изображений работает
  без UniDoc, а для PDF в Rust использует UniDoc-пайплайн.

## Команды

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
$env:CARGO_TARGET_DIR = "$env:TEMP\opencode\pdftoall-rust-target"
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Для сравнения с Python: сериализовать `Document` (`dataclasses.fields`, `bytes` → `data_b64`) в JSON,
запустить `pdftoall-render markdown input.json out.md` / `pdftoall-render xlsx input.json out.xlsx` /
`pdftoall-render pptx input.json out.pptx` / `pdftoall-render docx input.json out.docx flow|layout` и
сравнить с `render_markdown()` / прочитать оба XLSX через `openpyxl` / оба PPTX через `python-pptx` /
сравнить DOM `word/document.xml` и media в DOCX.

## Следующие шаги

1. Собрать релизные артефакты с Rust-бинарниками (NSIS/MSI + Windows zip + Linux deb/rpm/tar.gz),
   проверить установку на чистой машине; затем решить вопрос удаления Python-реализации
   рендереров/API/CLI/jobs из поставки (сейчас Python остаётся эталоном и набором parity-тестов).
2. Устранить остаточные отличия flow-DOCX на цифровых PDF (PDFium vs pdfplumber bbox/rise/буллеты)
   или получать word boxes напрямую из UniDoc; сейчас `attach_word_positions` уже портирован через
   PDFium и даёт близкий, но не побайтовый DOM.
3. Решить судьбу `native`/`ingest.py` (диагностический парсер) и `detect()` на pdfplumber; включить
   `crates/pdftoall/scripts/parity_check.py` в CI как отдельный job с UniDoc-бинарником.
