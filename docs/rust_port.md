# Rust-порт рендереров: ветка `feat/rust-port`

Экспериментальная ветка от `b4bbe4f` (main, PdfToAll 0.1.43). Цель — перенести Python-часть
(рендереры/API/CLI) на Rust и объединить ветку только после достижения приемлемого паритета.

## Сделано (пилот 1)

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
  - `src/main.rs` — CLI `pdftoall-render <document.json> <output.md>`.
- Тесты: `tests/markdown_parity.rs` + фикстуры `tests/fixtures/rich.{json,md}` (из
  `_rich_document()` в `tests/test_markdown.py`) и `ocr.{json,md}` (синтетические `ocr_line`-блоки);
  вывод Rust совпадает с Python побайтно (кроме CRLF/LF: Python на Windows пишет CRLF через
  `Path.write_text`, Rust — LF). `cargo test` — 3 passed.
- Проверен паритет вне фикстуры (временный скрипт, JSON из `dataclasses`):
  `samples/quarterly-review.pdf` (native), `plan.pdf` (UniDoc OCR) и случайные PDF (`dummy`,
  `somatosensory`, `arxiv_gan`, `drylab`, UniDoc 0.2.8) — Markdown-вывод Rust и Python совпал
  посимвольно после нормализации переводов строк (размеры 2868, 10957, 19, 661574, 996285,
  10429695 байт).

## Ограничения пилота

- Остальные рендереры (XLSX, PPTX, DOCX flow/layout) и API/CLI/jobs/упаковка ещё на Python.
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
запустить `pdftoall-render input.json out.md` и сравнить с `pdftoall.render.markdown.render_markdown()`.

## Следующие шаги

1. Портировать XLSX (946 стр.), PPTX (608 стр.), DOCX (flow + layout, самый большой объём).
2. Перенести API/CLI/jobs/упаковку на Rust; UniDoc подключить как workspace-крейт вместо subprocess+JSON.
3. Добавить cross-language parity-тест в CI и решить судьбу `native`/`ingest.py` (диагностический парсер).
