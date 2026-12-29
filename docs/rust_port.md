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

## Ограничения пилота

- API/CLI/jobs и упаковка ещё на Python.
- DOCX UniDoc flow на **цифровых** PDF: Python-рендер (`_render_flow_docx`) перед вёрсткой
  вызывает `attach_word_positions` (pdfplumber): добавляет `line.word_boxes`, восстанавливает
  потерянные пробелы и rise-стили из текстового слоя PDF. В Rust этот шаг не портирован
  (нет извлечения символов из PDF), поэтому для UniDoc-документов с текстовым слоем токенные
  интервалы/rise в flow могут отличаться от Python (структура, страницы, таблицы, текст
  сохраняются; для OCR-сканов без текстового слоя и для native парсера паритет полный).
- Rust-XLSX проверен через openpyxl; открытие именно Microsoft Excel для Rust-файла ещё не
  проверялось (тема/доп. свойства не генерируются — только обязательные части пакета).
- Rust-PPTX: визуальный предпросмотр `desktop/web/pptx-preview.js` на Rust-файлах отдельно не
  прогонялся (XML соответствует python-pptx-выводу, PowerPoint открывает); метаданные
  `docProps/core.xml`/`app.xml` минимальные (без даты/автора исходного PDF).
- DOCX: пакет не содержит `stylesWithEffects.xml`, `customXml/*` и `docProps/thumbnail.jpeg`
  (python-docx/Word открывают без них); фон `_flow_background_png` перекодируется в PNG
  (пиксели совпадают с PIL, байты/размер отличаются).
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
запустить `pdftoall-render markdown input.json out.md` / `pdftoall-render xlsx input.json out.xlsx` /
`pdftoall-render pptx input.json out.pptx` / `pdftoall-render docx input.json out.docx flow|layout` и
сравнить с `render_markdown()` / прочитать оба XLSX через `openpyxl` / оба PPTX через `python-pptx` /
сравнить DOM `word/document.xml` и media в DOCX.

## Следующие шаги

1. Перенести API/CLI/jobs/упаковку на Rust; UniDoc подключить как workspace-крейт вместо subprocess+JSON.
2. Портировать `attach_word_positions` (извлечение символов/word boxes из текстового слоя PDF) или
   получать word boxes из UniDoc, чтобы UniDoc-flow на цифровых PDF совпадал с Python.
3. Добавить cross-language parity-тест в CI и решить судьбу `native`/`ingest.py` (диагностический парсер).
