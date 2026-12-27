# UniDoc Quality (vector formulas, OCR lines/tables, Mir routing) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Устранить конкретные дефекты UniDoc на `aerodynamics04.pdf`, `plan.pdf` и `Mir_Arktici_V-2.pdf` и закрепить результат тестами/аудитами.

**Architecture:** Правки в Rust-движке `unidoc-engine`: точная геометрия векторных сегментов для фонового слоя и формульных кластеров; устойчивый выбор OCR-кандидата строки; локальный поиск линий таблицы при наклоне скана. PdfToAll использует результат через существующий JSON-контракт; `auto` после Plan A всегда идёт в UniDoc.

**Tech Stack:** Rust workspace `vkust/unidoc-engine` (pdfium-render, ort, image), PdfToAll Python-тесты/аудит, Word COM на Windows для визуальной проверки.

**Spec:** `docs/superpowers/specs/2026-12-27-single-engine-quality-design.md`

## Global Constraints

- JSON-контракт `pdftoall-document/1` и структуры `Document/Page/Block/Table` не ломать.
- CPU-only, offline после установки; новые зависимости не добавлять без необходимости.
- `unidoc-layout`/`unidoc-types` не получают зависимость от PDFium/TLS.
- Регрессии: `Условия полетов...`, `document_1.pdf`, `Protokol_BD.pdf`, `quarterly-review.pdf` не ухудшать.
- Реальные PDF из `Downloads` не коммитить; синтетические фикстуры и ожидания — в тестах.

## Review Focus

- Формулы и рисунки: векторные кривые/наклонные линии не должны давать чёрные блямбы и не должны терять линии таблиц/форм.
- Формульный блок: вокруг формулы не должна исчезать соседняя проза/номер формулы; inline-формулы в предложении не должны разрывать предложение.
- OCR-строки: корректная строка не должна переворачиваться из-за низкой уверенности; действительно перевёрнутая строка (например, вертикальный штамп) должна читаться.
- Таблица при наклоне: тонкие серые линии и слегка наклонённые вертикали должны давать реальные колонки, но настоящее объединение ячеек (шапка/полноширинная строка) должно сохраняться.
- Большой файл Mir: удаление docling не должно приводить к падению/зависанию/потере страниц; таймаут и память остаются разумными.

---

### Task 1: Точная геометрия векторных примитивов и фоновый слой

**Files:**
- Modify: `../unidoc-engine/crates/unidoc-types/src/lib.rs`
- Modify: `../unidoc-engine/crates/unidoc-pdf/src/graphics.rs`
- Modify: `../unidoc-engine/crates/unidoc-engine/src/background.rs`
- Test: unit tests в `background.rs`, `graphics.rs`; обновить конструкторы `GraphicPrimitive` в `tables.rs`/тестах

**Interfaces:**
- Consumes: `GraphicPrimitive { kind, bbox, stroke_color, fill_color, stroke_width }`.
- Produces: `GraphicPrimitive` получает `pub polyline: Vec<[f64; 2]>` (точки сегмента в PDF points, top-left origin; пустой для Rect/старых фикстур). `render_background` рисует `Rect` как раньше, а `Line`/`Curve` — по `polyline`, если она непустая; без заливки bbox для не-Rect.

- [x] **Шаг 1: Написать падающие тесты в `background.rs`.**
  - `curve_fill_and_diagonal_line_do_not_fill_bbox`:
    - `GraphicKind::Curve`, bbox `[10,10,90,90]`, `fill_color="#000000"`, `stroke_color=""`, `polyline=[]` → `render_background` возвращает `None`/нет непрозрачных пикселей (или только ничего), а не залитый прямоугольник.
    - `GraphicKind::Line` с bbox `[10,10,90,90]`, `stroke_color="#000000"`, `stroke_width=1.0`, `polyline=[[10,10],[90,90]]`: пиксель в углу `(20,80)` прозрачен, пиксель около диагонали `(50,50)` непрозрачен.
  - `formula_like_curve_stroke_is_thin_and_local`: curve с bbox 40×60 и polyline из 4 точек не окрашивает внутренность bbox.
  - В `graphics.rs`: тест `segments_carry_exact_polyline_for_lines_and_curves` (Line → 2 точки, Curve → ≥4 точки, bbox соответствует точкам).
  - Обновить все литералы `GraphicPrimitive { ... }` в `tables.rs`/тестах, добавив `polyline: Vec::new()` или `..Default::default()` (сделать `#[derive(Default)]` или конструктор).

- [x] **Шаг 2: Запустить тесты и убедиться, что они падают.**

  Run: `cargo test -p unidoc-engine background::tests --locked` (из `../unidoc-engine`)
  Expected: FAIL (поля нет / curve заливает bbox).

- [x] **Шаг 3: Реализовать геометрию.**
  - В `unidoc-types`: добавить `polyline: Vec<[f64; 2]>`; обновить derives; задокументировать, что это точная геометрия сегмента (для Curve — сглаженная полилиния кубической Безье).
  - В `graphics.rs`: `primitive(...)` заполняет `polyline`; Line → `[from, to]`; Curve → flatten cubic Bezier (`from`, `c1`, `c2`, `to`) в полилинию (8–12 сегментов); bbox из точек; для Rect polyline пустая.
  - В `background.rs`: для Rect — прежняя fill/stroke-логика; для Line/Curve — only stroke по `polyline` (если пусто — fallback только для axis-aligned отрезка/горизонтальной/вертикальной линии, но не заливать bbox); fill для Line/Curve игнорировать (не рисовать bbox).
  - Не менять `collect_segments`/векторные таблицы: они продолжают работать по bbox/kind.

- [x] **Шаг 4: Прогнать тесты Rust и визуально проверить `aerodynamics04.pdf`.**

  Run:
  - `cargo test --workspace --locked`
  - `cargo fmt --check`
  - `cargo clippy --workspace --locked -- -D warnings`
  - пересобрать debug `unidoc-engine.exe`, распарсить `aerodynamics04.pdf` с `UNIDOC_ENGINE_BIN=...`, сохранить `p2_bg.png` и убедиться, что нет крупных чёрных блобов (визуально + проверка максимальной площади компонент/нет прямоугольников > ~200 px).
  Expected: тесты/линтеры PASS; на стр. 2 фоновый слой содержит только тонкие линии/формулы без клякс.

- [x] **Шаг 5: Commit.**

  ```bash
  git -C ../unidoc-engine add crates/unidoc-types/src/lib.rs crates/unidoc-pdf/src/graphics.rs crates/unidoc-engine/src/background.rs
  git -C ../unidoc-engine commit -m "fix: render exact vector segment geometry in backgrounds"
  ```

---

### Task 2: Формульные кластеры как точные image-блоки (цифровые PDF)

**Files:**
- Modify: `../unidoc-engine/crates/unidoc-engine/src/pdf_pipeline.rs`
- Test: unit tests в `pdf_pipeline.rs` + реальная проверка `aerodynamics04.pdf`

**Interfaces:**
- Consumes: `PdfChar`, `GraphicPrimitive`, `PdfDoc::render_region(index, bbox, dpi)` и существующий `render_vector_figures`.
- Produces: `fn formula_regions(chars: &[PdfChar], graphics: &[GraphicPrimitive], table_boxes: &[BBox], width: f64, height: f64) -> Vec<BBox>`; регионы добавляются к `figure_boxes`, рендерятся в `BlockKind::Image` (`image_block`/`render_vector_figures`), их символы исключаются из `filtered_chars`; графические примитивы внутри регионов не попадают в background.

- [x] **Шаг 1: Написать падающие тесты для `formula_regions`.**
  - `formula_regions_detects_display_formula_with_math_fonts`: синтетические `PdfChar` с `SymbolMT`/малыми superscript-цифрами вокруг формулы (2 базлайна) → один регион, покрывающий формулу и номер `(4.3)`, но не соседнюю прозу с `TimesNewRoman` 10pt.
  - `formula_regions_ignores_plain_prose_and_inline_word`: обычный абзац без math-якорей → пусто; одиночный символ `=` в предложении без малого superscript/нескольких базлайнов не образует регион (или ограничен правилом).
  - `formula_regions_respects_tables_and_page_bounds`: символы внутри `table_boxes`/за границей не включаются (либо регион обрезается/отбрасывается).
  - Интеграционный тест на `aerodynamics04.pdf` (если файл доступен в `Downloads`, иначе skip): на стр. 2 есть ≥1 formula image block, число image-блоков не 0, в тексте прозы остаётся «следовательно»/«Величина потребной скорости».

- [x] **Шаг 2: Запустить тесты и убедиться, что они падают.**

  Run: `cargo test -p unidoc-engine formula_regions --locked`
  Expected: FAIL (функции нет / formula block не создаётся).

- [x] **Шаг 3: Реализовать выделение формул.**
  - Правило якоря: `font_name` содержит `Symbol`/`Math`/`MTExtra`/`CambriaMath` или символ из математического набора (`=`, `+`, `−`, `×`, `÷`, `∫`, `∑`, `√`, `≤`, `≥`, `≈`, `∞`, греческие буквы, индексы/верхние индексы), при этом рядом есть малый кегль (<0.8 от медианы) или минимум два разных `baseline` в пределах ~2.5× кегля.
  - Расширить bbox: объединить соседние math-якоря и относящиеся к формуле символы (включая номер `(4.3)`) в пределах горизонтального зазора ~24pt и вертикального ~1.5× кегля; не включать обычные строки прозы (длинные строки обычного кегля без math-якорей), не пересекать таблицы.
  - В `pdf_pipeline.rs` после `table_boxes`/`figure_boxes` вычислить `formula_regions`, добавить к `figure_boxes`/`rendered_regions` (рендер через `pdf.render_region(index, region, 200.0)`), исключить их символы из `filtered_chars`; регионы формул добавить в `skipped_boxes` для `render_background`.
  - Если рендер формулы не удался — не удалять символы из текста (поведение как у `render_vector_figures`).

- [x] **Шаг 4: Проверить на `aerodynamics04.pdf` + регрессия.**

  Run:
  - `cargo test --workspace --locked`
  - пересобрать debug binary и `unidoc-engine parse C:\Users\vkust\Downloads\aerodynamics04.pdf --json -o <out>`; проверить, что формульные регионы стали image-блоками, чёрных блобов нет.
  - Прогнать `benchmarks/docx_audit.py` для `aerodynamics04.pdf` flow на UniDoc; сравнить с native: нет визуальных чёрных пятен, формулы читаемы, проза на месте, страниц 10.
  Expected: PASS/визуально приемлемо; регрессий на других PDF нет.

- [x] **Шаг 5: Commit.**

  ```bash
  git -C ../unidoc-engine add crates/unidoc-engine/src/pdf_pipeline.rs
  git -C ../unidoc-engine commit -m "feat: render display formulas as exact image regions"
  ```

---

### Task 3: Защита OCR-строк от ложного 180°-поворота

**Files:**
- Modify: `../unidoc-engine/crates/unidoc-ocr/src/ocr.rs`
- Test: unit tests в `ocr.rs` + реальная проверка `plan.pdf`

**Interfaces:**
- Consumes: `recognize_candidates`, `LINE_FLIP_RETRY_CONFIDENCE`, `LINE_FLIP_MARGIN`.
- Produces: чистая функция `fn choose_line_candidate(upright: Option<(String, f32)>, flipped: Option<(String, f32)>, upright_cyrillic: bool) -> Option<(String, f32)>` (или аналог) с оценкой правдоподобности `fn text_plausibility(text: &str, prefer_cyrillic: bool) -> f32`; `recognize_lines` использует её для решения о замене upright на flipped.

- [x] **Шаг 1: Написать падающие тесты.**
  - `plausibility_penalizes_mixed_script_and_symbol_garbage`: `text_plausibility("«ии^ddo", true) < text_plausibility("коррупции»;", true)`; `text_plausibility("иинәтноd хнноипd инәж", true) < text_plausibility("предупреждение коррупционных правонарушений;", true)`.
  - `choose_line_candidate_keeps_plausible_upright_over_gibberish_flip`: upright `("коррупции»;", 0.42)`, flipped `("«ии^ddo", 0.9)` → возвращается upright.
  - `choose_line_candidate_accepts_flip_for_upside_down_line`: upright пустой/0.1, flipped `("ОБРАЗЕЦ", 0.92)` с plausible → flipped.
  - `choose_line_candidate_requires_margin_and_plausibility`: flipped с небольшим преимуществом не выбирается.
  - `parse_plan_lines_are_not_flipped` (интеграционный, если `C:\Users\vkust\Downloads\plan.pdf` доступен; иначе skip): в JSON нет строк, содержащих `^ddo`/`иинәтноd`/`хнноипd`; есть «предупреждение коррупционных правонарушений» и «коррупции».

- [x] **Шаг 2: Запустить тесты и убедиться, что они падают.**

  Run: `cargo test -p unidoc-ocr --locked` (из `../unidoc-engine`)
  Expected: FAIL.

- [x] **Шаг 3: Реализовать оценку и выбор.**
  - `text_plausibility`: учитывать долю букв выбранного алфавита; штраф за смешение кириллицы и латиницы внутри одного слова; штраф за редкие/служебные символы (`^`, `|`, `[`, `]`, обратные кавычки) и за долю не-букв; бонус за пробелы/обычную пунктуацию и наличие типичных окончаний/длинных слов (без внешних словарей, чтобы не менять модели).
  - `choose_line_candidate`: заменять upright на flipped только если:
    - upright отсутствует/пустой, ИЛИ
    - flipped confidence ≥ upright + LINE_FLIP_MARGIN **и** `text_plausibility(flipped) >= text_plausibility(upright) + 0.15`, ИЛИ
    - upright явно неправдоподобен (<0.35) и flipped существенно правдоподобнее (≥ +0.25).
  - Не использовать per-line 180-ретрай, если upright confidence ≥ LINE_FLIP_RETRY_CONFIDENCE (как сейчас) — сохранить порог, но добавить plausibility.
  - Проверить также page-level orientation sampling: не переворачивать страницу по 1–2 шумным строкам (если нужно, потребовать ≥2/3 голосов или ≥3 строк).

- [x] **Шаг 4: Проверить `plan.pdf` и синтетический перевёрнутый текст.**

  Run:
  - `cargo test --workspace --locked`
  - пересобрать debug binary, `unidoc-engine parse plan.pdf --json -o <out>`, скрипт проверяет отсутствие мусора и наличие ключевых фраз на стр. 1–3.
  Expected: PASS, мусорных строк нет.

- [x] **Шаг 5: Commit.**

  ```bash
  git -C ../unidoc-engine add crates/unidoc-ocr/src/ocr.rs
  git -C ../unidoc-engine commit -m "fix(ocr): reject implausible flipped line candidates"
  ```

---

### Task 4: Устойчивые таблицы сканов при наклоне (`plan.pdf`)

**Files:**
- Modify: `../unidoc-engine/crates/unidoc-layout/src/ocr_tables.rs`
- Test: unit tests в `ocr_tables.rs` + реальная проверка `plan.pdf`

**Interfaces:**
- Consumes: `GridInfo`, `Masks`, `vertical_rule_present`, `horizontal_rule_span`, `build_table`.
- Produces: `vertical_rule_present` использует адаптивное горизонтальное окно вокруг `grid.col_edges[edge]` (ограниченное половиной расстояния до соседних колонок), чтобы находить сдвинутую/наклонную линию в пределах полосы строки; `horizontal_rule_span` аналогично допускает небольшой наклон по y.

- [x] **Шаг 1: Написать падающие тесты.**
  - `slanted_vertical_rule_is_found_within_band`: собрать `Masks` с `v_line` на x = edge + 10..12 px в пределах полосы строки (смещение больше старого ±3) → `vertical_rule_present == true`; при отсутствии линии в широком окне → false.
  - `skewed_grid_keeps_columns_in_build_table`: синтетическая таблица/`GridInfo` с 4 колонками, где внутренние линии в верхней строке смещены на >3 px, но присутствуют в окне; после `build_table`/`detect_raster_tables` строка не склеивается в одну ячейку, текст попадает в соответствующие колонки.
  - `genuinely_merged_cells_remain_merged`: если внутренней линии нет во всей полосе (шапка/полноширинная строка), colspan/rowspan сохраняется.
  - `plan_tables_keep_four_columns` (интеграционный, если `plan.pdf` доступен; иначе skip): стр. 4–6 содержат таблицы с 4 колонками; в стр. 5/6 пункты 7–18 распределены по колонкам (например, `7.` в первой, `в течение года` во второй, `Директор` в третьей/четвёртой); нет ячейки, содержащей одновременно `7.` и `Директор`.

- [x] **Шаг 2: Запустить тесты и убедиться, что они падают.**

  Run: `cargo test -p unidoc-layout --locked` (из `../unidoc-engine`)
  Expected: FAIL.

- [x] **Шаг 3: Реализовать локальный поиск линий.**
  - В `Masks` добавить метод `vertical_rule_coverage_window(y0, y1, x_center, half_window)`: для каждого y в полосе искать `v_line` в `x_center ± half_window`, покрытие = доля y.
  - В `vertical_rule_present`: `half_window = max(RULE_PROBE_TOL, (band_height * 0.25).round())`, ограничить соседними col_edges (не залезать на соседнюю линию): `min(edge - prev_edge, next_edge - edge) / 3`; использовать окно.
  - Аналогично для `horizontal_rule_span`: допускать отклонение по y в пределах `max(RULE_PROBE_TOL, (span_width * 0.01).round())` (или по локальным строкам), не ослабляя порог COVERAGE_MIN.
  - Убедиться, что `col_edges`/`row_edges` и grid-детекция не теряют настоящие merged-ячейки (проверить существующие тесты).

- [x] **Шаг 4: Проверить `plan.pdf` полностью.**

  Run:
  - `cargo test --workspace --locked`
  - `unidoc-engine parse plan.pdf --json -o <out>`; Python-скрипт печатает таблицы стр. 4–6: 4 колонки, все 18 пунктов, нет склеенных ячеек; строки стр. 2–3 без мусора.
  - PdfToAll `parse(plan.pdf, engine="unidoc")` + DOCX flow через рендерер; проверить количество секций/таблиц и текст.
  Expected: PASS.

- [x] **Шаг 5: Commit.**

  ```bash
  git -C ../unidoc-engine add crates/unidoc-layout/src/ocr_tables.rs
  git -C ../unidoc-engine commit -m "fix(tables): follow skewed grid rules when assigning OCR cells"
  ```

---

### Task 5: Аудит Mir и финальная регрессия качества

**Files:**
- Modify: `benchmarks/docx_audit.py` (при необходимости: поддержка выборки страниц/сканов)
- Create: `benchmarks/quality_cases.py` (лёгкие проверки plan/aerodynamics/Mir через парсер/JSON, без Word COM в CI)
- Test: `tests/test_quality_cases.py` (без обязательного наличия Downloads — skip при отсутствии)
- Modify: `AGENTS.md` (результаты)

**Interfaces:**
- Consumes: UniDoc binary via `UNIDOC_ENGINE_BIN`/installed pack; PdfToAll `parse`.
- Produces: `benchmarks/quality_cases.py` CLI, возвращающий ненулевой код при регрессии; тесты-проверки.

- [x] **Шаг 1: Написать проверки качества.**
  - `aerodynamics04.pdf`: parse UniDoc; page count 10; на стр. 2 есть formula image block(ы); фоновая PNG не содержит крупных сплошных blobs (проверка площади/bbox); проза содержит ключевые слова.
  - `plan.pdf`: parse UniDoc; нет мусорных строк (`^ddo`, `иинәтноd`, `хнноипd`); таблицы стр. 4–6 имеют 4 колонки; все пункты 1–18 присутствуют; пункты 7–18 в правильных колонках.
  - `Mir_Arktici_V-2.pdf`: `resolve_engine("auto", path) == "unidoc"`; parse (или существующий JSON) — 370 страниц, 2 колонки/порядок на выборке страниц (проверка, что текст первой/второй колонки не перемешан); нет падения и укладывается в разумное время (< 180 с parse на debug/release при наличии).
  - `tests/test_quality_cases.py`: юнит-тесты функций проверки/фильтрации плюс skip, если файлов нет.

- [x] **Шаг 2: Запустить на реальных файлах и разобрать расхождения.**
  - `python benchmarks/quality_cases.py --downloads C:\Users\vkust\Downloads` (или пути аргументами).
  - Для Mir сделать выборку 6–10 страниц (первая, страницы с таблицами/рисунками, последняя) через `docx_audit.py`/рендер DOCX → PDF/визуально; зафиксировать замечания и исправить критичные (порядок колонок, таблицы, разрывы).
  - Прогнать регрессию: `Условия полетов...`, `document_1.pdf`, `Protokol_BD.pdf` (parse/аудит/визуал), `quarterly-review.pdf`.

- [x] **Шаг 3: Записать результаты в `AGENTS.md` и spec/plan.**
  - Добавить в `AGENTS.md` раздел с датой, командами, цифрами (время, страницы, таблицы, ключевые проверки), известными остатками.
  - Обновить чекбоксы планов и статус spec.

- [x] **Шаг 4: Финальные гейты.**

  Run:
  - From `../unidoc-engine`: `cargo test --workspace --locked`, `cargo fmt --check`, `cargo clippy --workspace --locked -- -D warnings`
  - From PdfToAll: `pytest`, `ruff check src tests packaging benchmarks`, `node --check` для web-файлов
  Expected: всё зелёное; отчёты сохранены.

- [x] **Шаг 5: Commit (PdfToAll/доки и при необходимости unidoc-engine).**

  ```bash
  git add benchmarks/quality_cases.py tests/test_quality_cases.py AGENTS.md docs/superpowers
  git commit -m "test: add quality regression cases for plan, formulas and Mir"
  ```

---

## Self-Review (Plan B)

- Spec coverage: разделы 4.1 (фон/формулы), 4.2 (OCR строки/таблицы), 4.3 (Mir), 5 (инструменты), 7 (критерии) покрыты Task 1–5.
- Типы: `GraphicPrimitive.polyline`, `formula_regions`, `choose_line_candidate`, `Masks::vertical_rule_coverage_window` согласованы по задачам.
- Review Focus: кляксы/точные кривые, границы формульных регионов, ложный flip, наклон таблиц, Mir — у каждой строки есть тест или интеграционная проверка.
- Вне рамок: полный OMML-редактор формул, GPU-OCR, перенос рендереров на Rust.
