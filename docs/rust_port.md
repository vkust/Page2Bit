# Rust-порт рендереров: ветка `feat/rust-port`

Экспериментальная ветка от `b4bbe4f` (main, PdfToAll 0.1.43). Цель — перенести Python-часть
(рендереры/API/CLI) на Rust и объединить ветку только после достижения приемлемого паритета.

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
  - `src/main.rs` — CLI `pdftoall-render [markdown|xlsx] <document.json> <output>` (2-аргументный
    вызов определяет формат по расширению `.xlsx`, иначе Markdown).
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

## Ограничения пилота

- PPTX и DOCX (flow/layout) и API/CLI/jobs/упаковка ещё на Python.
- Rust-XLSX проверен через openpyxl; открытие именно Microsoft Excel для Rust-файла ещё не
  проверялось (тема/доп. свойства не генерируются — только обязательные части пакета).
- `native`-парсер (`ingest.py`) остаётся в Python как диагностический; UniDoc уже на Rust.

## Команды

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
$env:CARGO_TARGET_DIR = "$env:TEMP\opencode\pdftoall-rust-target"
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Для сравнения с Python: сериализовать `Document` (`dataclasses.fields`, `bytes` → `data_b64`) в JSON,
запустить `pdftoall-render markdown input.json out.md` / `pdftoall-render xlsx input.json out.xlsx` и
сравнить с `render_markdown()` / прочитать оба XLSX через `openpyxl`.

## Следующие шаги

1. Портировать PPTX (608 стр.), DOCX (flow + layout, самый большой объём).
2. Перенести API/CLI/jobs/упаковку на Rust; UniDoc подключить как workspace-крейт вместо subprocess+JSON.
3. Добавить cross-language parity-тест в CI и решить судьбу `native`/`ingest.py` (диагностический парсер).
