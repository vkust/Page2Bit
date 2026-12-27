# Single-Engine Shell (UniDoc only + auto-install + clean UI) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Сделать UniDoc единственным продуктовым движком PdfToAll, автоматически скачивать его при первом запуске, убрать docling/marker/engine pack и лишние элементы UI.

**Architecture:** Продуктовый путь: `Document` → UniDoc JSON (`pdftoall-document/1`) → Python-рендереры (DOCX/XLSX/PPTX/MD). `native` остаётся скрытым диагностическим/тестовым парсером. Оболочка Tauri всегда запускает Python-сайдкар; фронтенд после `/health` сам проверяет `/unidoc-pack` и при необходимости запускает `POST /unidoc-pack/install`.

**Tech Stack:** Python 3.12 (FastAPI, pytest, urllib), Rust/Tauri 2 (main.rs), статический JS/HTML/CSS без сборщика.

**Spec:** `docs/superpowers/specs/2026-12-27-single-engine-quality-design.md`

## Global Constraints

- UniDoc JSON-контракт `pdftoall-document/1` и модель `Document/Page/Block/Table` не ломать.
- `auto` всегда означает UniDoc; `docling` и `marker` удалить из продуктового кода, UI, зависимостей и сборки.
- `native` не выбирается в UI и не используется `auto`; его unit-тесты могут работать только при явном `engine="native"`.
- SHA-256 UniDoc-пакета остаётся закреплённым в `unidoc_pack.py`; автоустановка идёт только через `unidoc_pack.install_unidoc_pack`/API.
- Процесс `python`/`pdftoall-api` — это API и рендереры, а не Rust-движок; это отражается в сообщениях/доках.
- Русский — основной язык UI/сообщений/доков; не менять версию без отдельного решения.

## Review Focus

- Первый запуск без UniDocs: приложение не должно падать и не должно пытаться конвертировать до окончания автоустановки; ошибка сети должна давать понятное сообщение и повтор.
- Повторный запуск с уже установленным UniDoc: автоустановка не запускается повторно, статус не мигает.
- Устаревший UniDoc (`version != expected_version`): автообновление запускается один раз, ручных кнопок в обычном UI нет.
- Прямой API/CLI вызов `engine=auto` без UniDoc: ошибка с подсказкой про автоустановку, без тихого отката на native/docling/marker.
- Старый `%LOCALAPPDATA%\PdfToAll\engines` после обновления: не используется для запуска и удаляется (best effort), чтобы не занимать ~2 ГБ.

---

### Task 1: Single-engine routing (`engines.py`, `convert.py`)

**Files:**
- Modify: `src/pdftoall/engines.py`
- Modify: `src/pdftoall/convert.py`
- Modify: `src/pdftoall/cli.py` (defaults/help if needed)
- Test: `tests/test_engines.py`, `tests/test_unidoc_engine.py`

**Interfaces:**
- Consumes: existing `EngineError`, `get_engine`, `available_engines`, `resolve_engine`, `parse`, `detect`.
- Produces: `available_engines() -> {"native": bool, "unidoc": bool}`; `ENGINES` only `native`, `unidoc`; `resolve_engine("auto", src)` returns `"unidoc"` or raises `EngineError`; `detect()["recommended_engine"] == "unidoc"`; `resolve_engine("docling"|"marker", src)` raises `EngineError`.

- [x] **Шаг 1: Написать падающие тесты маршрутизации.** В `tests/test_engines.py` заменить тесты docling/marker-адаптеров/матриц на:
  - `test_available_engines_and_registry_exclude_third_party`: `available_engines()` не содержит `docling`/`marker`, `ENGINES` содержит только `native` и `unidoc`.
  - `test_resolve_engine_auto_always_unidoc_when_installed`: для digital, multi-column, scanned (мок `detect`) возвращает `"unidoc"`, даже если `dominant_merged_table=True`.
  - `test_resolve_engine_auto_requires_unidoc`: при `_unidoc_bin/lambda: None` (или `available_engines()["unidoc"]=False`) бросает `EngineError` с текстом про UniDoc и установку.
  - `test_removed_engines_rejected`: `resolve_engine("docling", ...)`/`resolve_engine("marker", ...)` и `get_engine("docling")` бросают `EngineError` с `удалён`/`removed` и `unidoc`.
  - `test_detect_recommends_unidoc`: `detect()` на sample/two-column/scan возвращает `recommended_engine == "unidoc"`.
  В `tests/test_unidoc_engine.py` обновить ожидания, где `auto` без UniDoc раньше давал native, на явную ошибку (или явный `engine="native"` для тестов native-ветки).

- [x] **Шаг 2: Запустить новые тесты и убедиться, что они падают.**

  Run: `& "$env:USERPROFILE\.venvs\pdftoall\Scripts\python.exe" -m pytest tests/test_engines.py -k "exclude_third_party or always_unidoc or requires_unidoc or removed_engines or recommends_unidoc" -q`

  Expected: FAIL (сейчас есть docling/marker, auto возвращает их/native).

- [x] **Шаг 3: Упростить `engines.py`.**
  - Удалить адаптеры `docling`/`marker` (импорты, `_document_from_docling`, `_document_from_marker_*`, `_marker_*`, `_docling_*`, записи `ENGINES` и `available_engines`).
  - `available_engines()` возвращает только `native: True` и `unidoc: _unidoc_bin() is not None`.
  - `resolve_engine(name, src)`: если `name in {"docling","marker"}` — `EngineError("engine '...' removed; PdfToAll uses UniDoc (unidoc)")`; если `name != "auto"` — вернуть `name`; для `auto` — `detect(src)` только для валидации/диагностики, затем вернуть `"unidoc"` при наличии бинарника, иначе `EngineError("UniDoc engine is not installed; it is downloaded automatically on application start, or set UNIDOC_ENGINE_BIN")`.
  - Удалить `select_auto_ocr_engine` или заменить на возврат `"unidoc"` при наличии (если функция экспортируется тестами — обновить тесты).
  - Обновить тексты `_parse_unidoc`/`_unidoc_bin` про автоустановку, не упоминать engine pack/docling/marker.
  - `enumerate`/`get_engine`: `native` и `unidoc`; docling/marker явно отклоняются с понятной ошибкой.

- [x] **Шаг 4: Упростить `convert.py`.**
  - В `detect()`: `recommended_engine = "unidoc"` для всех PDF/изображений (для изображения вернуть `"unidoc"` вместо `"marker"`), оставить `columns/multi_column/scanned/dominant_merged_table` как диагностику.
  - В `parse()` для изображений и PDF: ветка `auto` → `resolve_engine` → unidoc; убрать текст про engine pack; `native` только по явному запросу.
  - Проверить CLI/API значения по умолчанию: `engine` по умолчанию `auto`/`unidoc`, не `native` (если это ломает внутренние unit-тесты, передать `engine="native"` явно в соответствующих тестах).
  - Удалить/обновить упоминания docling/marker в сообщениях об ошибках.

- [x] **Шаг 5: Запустить тесты и линтер.**

  Run: `& "$env:USERPROFILE\.venvs\pdftoall\Scripts\python.exe" -m pytest tests/test_engines.py tests/test_unidoc_engine.py -q; & "$env:USERPROFILE\.venvs\pdftoall\Scripts\python.exe" -m ruff check src/pdftoall/engines.py src/pdftoall/convert.py src/pdftoall/cli.py`
  Expected: PASS; ruff чистый.

- [x] **Шаг 6: Commit.**

  ```bash
  git add src/pdftoall/engines.py src/pdftoall/convert.py src/pdftoall/cli.py tests/test_engines.py tests/test_unidoc_engine.py
  git commit -m "refactor: make UniDoc the only product engine"
  ```

---

### Task 2: Remove docling/marker dependencies and engine-pack build artifacts

**Files:**
- Modify: `pyproject.toml`
- Delete: `packaging/build_engine_pack.py`, `packaging/warm_engine_pack_models.py`, `.github/workflows/engine-pack.yml`
- Delete: `tests/test_engine_pack.py`
- Modify: `tests/test_ocr_quality.py`, `tests/test_public_benchmark.py`, `tests/test_image_input.py` (только docling/marker-зависимые проверки/маршруты)
- Modify: `README.md`, `README.en.md`, `desktop/README.md` (раздел про engine pack — в Task 5/7)

**Interfaces:**
- Produces: `pip install -e .[api,dev]` не тянет docling/marker; в репозитории нет workflow/скриптов сборки engine pack.

- [x] **Шаг 1: Проверить, где встречаются docling/marker/engine-pack в продуктовых файлах.**

  Run: `rg -n "docling|marker|engine.pack|engine_pack" src packaging .github pyproject.toml`
  Expected: список для удаления/чистки.

- [x] **Шаг 2: Обновить `pyproject.toml`.** Удалить extras `docling`, `marker`, `ocr` (surya/OCR относится к сторонним движкам); оставить `api`, `dev`.

- [x] **Шаг 3: Удалить engine-pack артефакты и адаптерные тесты.**
  - Удалить `packaging/build_engine_pack.py`, `packaging/warm_engine_pack_models.py`, `.github/workflows/engine-pack.yml`, `tests/test_engine_pack.py`.
  - В `tests/test_ocr_quality.py`/`test_public_benchmark.py`/`test_image_input.py` убрать/переписать тесты, требующие docling/marker; маршруты `auto` теперь проверяют UniDoc/`EngineError`.

- [x] **Шаг 4: Запустить оставшиеся тесты и убедиться, что нет импортов удалённых модулей.**

  Run: `& "$env:USERPROFILE\.venvs\pdftoall\Scripts\python.exe" -m pytest tests/test_ocr_quality.py tests/test_public_benchmark.py tests/test_image_input.py -q; rg -n "docling|marker|engine_pack|engine-pack" src packaging pyproject.toml .github || $true`
  Expected: PASS (или только не относящиеся к продукту исторические docs), в `src/packaging/pyproject/.github` упоминаний нет.

- [x] **Шаг 5: Commit.**

  ```bash
  git add -A pyproject.toml packaging .github tests
  git commit -m "build: remove docling/marker and engine pack pipeline"
  ```

---

### Task 3: Tauri backend always uses Python sidecar; drop engine-pack commands

**Files:**
- Modify: `desktop/src-tauri/src/main.rs`
- Modify: `desktop/src-tauri/installer-hooks.nsh` (оставить очистку legacy `engines` и `unidoc`)
- Test: `tests/test_ui_single_engine.py` (новый статический тест)

**Interfaces:**
- Produces: backend всегда запускается `pdftoall-api.exe serve --host 127.0.0.1 --port <port>`; Rust не содержит команд `engine_pack_status/install_engine_pack/remove_engine_pack`; `start_backend` не ищет `pack\python\python.exe`; legacy `%LOCALAPPDATA%\PdfToAll\engines` удаляется best-effort при старте.

- [x] **Шаг 1: Написать падающий статический тест `tests/test_ui_single_engine.py`.** Проверить:
  - `main.rs` не содержит `ENGINE_PACK_`, `install_engine_pack`, `remove_engine_pack`, `engine_pack_status`, `pack\\python\\python.exe`;
  - `start_backend` содержит запуск `pdftoall-api` и не содержит `engine_pack_dir`;
  - `desktop/web/index.html` не содержит `engine-select`, `engine-pack-block`, `unidoc-pack-block`, `docling`, `marker`;
  - `desktop/web/app.js` не содержит `ENGINE_HINTS`, `engine-pack-install`, `unidoc-pack-install`, `unidoc-pack-remove`, `docling`, `marker`.

- [x] **Шаг 2: Запустить тест и убедиться, что он падает.**

  Run: `& "$env:USERPROFILE\.venvs\pdftoall\Scripts\python.exe" -m pytest tests/test_ui_single_engine.py -q`
  Expected: FAIL.

- [x] **Шаг 3: Изменить `desktop/src-tauri/src/main.rs`.**
  - Удалить `ENGINE_PACK_VERSION`, `ENGINE_PACK_URL`, `engine_root`, `engine_pack_dir`, `engine_pack_url`, `engine_pack_status_inner`, `install_engine_pack*`, `remove_engine_pack*`, `EnginePackStatus`, `emit_pack_progress` и регистрацию команд.
  - В `start_backend` удалить ветку `if let Some(pack) = engine_pack_dir()`; всегда запускать sidecar `pdftoall-api` (как сейчас fallback).
  - В `setup`/`start_backend` добавить best-effort удаление legacy `%LOCALAPPDATA%\PdfToAll\engines` (или `PDFTOALL_ENGINE_PACK_DIR`) после выбора порта, не блокируя запуск при ошибке.
  - Убедиться, что `installer-hooks.nsh` по-прежнему чистит `engines` и `unidoc` при удалении (для старых установок).

- [x] **Шаг 4: Проверить компиляцию Rust.**

  Run из `desktop/src-tauri`: `cargo check --locked` (использовать существующий `CARGO_TARGET_DIR`/PATH MinGW, как в AGENTS).
  Expected: компиляция успешна.

- [x] **Шаг 5: Запустить статический тест и `node --check` (после Task 4 для JS).**

  Run: `& "$env:USERPROFILE\.venvs\pdftoall\Scripts\python.exe" -m pytest tests/test_ui_single_engine.py -q`
  Expected: часть про main.rs PASS (JS-часть закроется в Task 4).

- [x] **Шаг 6: Commit.**

  ```bash
  git add desktop/src-tauri/src/main.rs desktop/src-tauri/installer-hooks.nsh tests/test_ui_single_engine.py
  git commit -m "refactor(desktop): run Python sidecar without engine pack"
  ```

---

### Task 4: Clean UI and automatic UniDoc installation

**Files:**
- Modify: `desktop/web/index.html`
- Modify: `desktop/web/app.js`
- Modify: `desktop/web/styles.css`
- Test: `tests/test_ui_single_engine.py`, `tests/test_unidoc_engine.py`

**Interfaces:**
- Consumes: `GET /health`, `GET /unidoc-pack`, `POST /unidoc-pack/install` (существующие).
- Produces: `ensureUnidocPack()` в `app.js`; при `!installed || update_available` один раз вызывает install; UI-элемент `#unidoc-bootstrap` (статус) и `#unidoc-bootstrap-retry` (только при ошибке); все `/jobs` отправляют `engine=unidoc`.

- [x] **Шаг 1: Расширить падающие тесты UI.**
  В `tests/test_ui_single_engine.py` добавить проверки:
  - `index.html` содержит `id="unidoc-bootstrap"` и не содержит `id="engine-select"`, `id="engine-pack-block"`, `id="unidoc-pack-block"`, `id="unidoc-pack-install"`, `id="unidoc-pack-remove"`, `id="engine-pack-install"`.
  - `app.js` содержит `async function ensureUnidocPack`, `POST` на `/unidoc-pack/install`, вызов после `checkHealth`, `engine: 'unidoc'`, и не содержит `docling`, `marker`, `engine-pack`.
  - `tests/test_unidoc_engine.py::test_ui_unidoc_pack_block_buttons_and_api_routes`: обновить/удалить ожидания ручных кнопок; проверить наличие авто-вызова и API-маршрутов `/unidoc-pack`, `/unidoc-pack/install`, `DELETE /unidoc-pack`.

- [x] **Шаг 2: Запустить тесты и убедиться, что они падают.**

  Run: `& "$env:USERPROFILE\.venvs\pdftoall\Scripts\python.exe" -m pytest tests/test_ui_single_engine.py tests/test_unidoc_engine.py -q`
  Expected: FAIL.

- [x] **Шаг 3: Очистить `index.html`.**
  - Удалить `<section>` с `engine-select`, `engine-pack-block`, `unidoc-pack-block` и подсказки про движки.
  - Добавить минимальный блок статуса движка (например, в боковой панели после DOCX-режима):
    ```html
    <section class="side-block" id="unidoc-bootstrap" hidden>
      <div class="side-label">Движок распознавания</div>
      <p id="unidoc-bootstrap-status" class="hint"></p>
      <button id="unidoc-bootstrap-retry" class="btn btn-side-ghost btn-block" type="button" hidden>Повторить</button>
    </section>
    ```
  - Оставить DOCX-режим, форматы, очередь, настройки API.

- [x] **Шаг 4: Упростить `app.js`.**
  - Удалить `ENGINE_HINTS`, `updateEngineHint`, `updateEngineAvailability` (или оставить только health-статус без селектора), все функции `initEnginePack/installEnginePack/removeEnginePack/onEnginePackClick/updateEnginePackStatus/refreshUnidocPack/onUnidocInstallClick/onUnidocRemoveClick/updateUnidocPackStatus/humanizeUnidocPackError` заменить на:
    - `engine = 'unidoc'` во всех запросах `startItem`/`startConversion` (убрать чтение `$('engine-select')`).
    - `async function ensureUnidocPack({force=false}={})`: показать блок статуса, `GET /unidoc-pack`; если `installed && !update_available` → скрыть/готово; иначе `POST /unidoc-pack/install` (один раз при `state.unidocAutoInstalling=true`), обновить health/`state.unidocReady`; при ошибке показать текст и `#unidoc-bootstrap-retry`.
    - обработчик retry вызывает `ensureUnidocPack({force:true})`.
    - в `checkHealth` при переходе offline→online вызывать `ensureUnidocPack()`; на старте после первого health тоже.
    - обновить `humanizeJobError` без упоминаний engine pack: ошибка UniDoc → «Движок распознавания ещё не готов / установится автоматически…» + retry.
  - Убедиться, что при `state.engines?.unidoc === false` можно нажать конвертацию (или блокировать с подсказкой); после автоустановки `state.unidocReady` становится true.

- [x] **Шаг 5: CSS для bootstrap-блока** — минимальные стили (`.hint`, существующие классы), без новых зависимостей.

- [x] **Шаг 6: Проверить JS и тесты.**

  Run: `node --check desktop/web/app.js; & "$env:USERPROFILE\.venvs\pdftoall\Scripts\python.exe" -m pytest tests/test_ui_single_engine.py tests/test_unidoc_engine.py -q`
  Expected: PASS.

- [x] **Шаг 7: Commit.**

  ```bash
  git add desktop/web/index.html desktop/web/app.js desktop/web/styles.css tests/test_ui_single_engine.py tests/test_unidoc_engine.py
  git commit -m "feat(ui): auto-install UniDoc and remove engine controls"
  ```

---

### Task 5: Docs, AGENTS, full verification

**Files:**
- Modify: `README.md`, `README.en.md`, `desktop/README.md`, `AGENTS.md`
- Modify: `src/pdftoall/unidoc_pack.py` docstring (если требует автоустановки)
- Test: full suite

- [x] **Шаг 1: Обновить документацию.**
  - README/README.en: UniDoc — единственный движок; автоустановка при первом запуске; удалить инструкции engine pack/docling/marker; пояснить роль Python (API/рендереры) и Rust (парсинг/OCR).
  - desktop/README: backend всегда `pdftoall-api.exe`; при старте проверяется/скачивается UniDoc; логи/диагностика.
  - AGENTS: добавить раздел «Единый движок и автоустановка UniDoc» с решениями и ссылками на spec/plans; исправить устаревшие инструкции про engine pack как основной путь.

- [x] **Шаг 2: Полный прогон проверок.**

  Run:
  ```powershell
  & "$env:USERPROFILE\.venvs\pdftoall\Scripts\python.exe" -m pytest -q
  & "$env:USERPROFILE\.venvs\pdftoall\Scripts\python.exe" -m ruff check src tests packaging benchmarks
  node --check desktop/web/app.js
  node --check desktop/web/layout-preview.js
  node --check desktop/web/xlsx-preview.js
  node --check desktop/web/pptx-preview.js
  node --check desktop/web/markdown-preview.js
  ```
  Expected: все тесты PASS, линтеры/синтаксис чистые.

- [x] **Шаг 3: Commit.**

  ```bash
  git add README.md README.en.md desktop/README.md AGENTS.md src/pdftoall/unidoc_pack.py
  git commit -m "docs: document single-engine UniDoc architecture and auto-install"
  ```

---

## Self-Review (Plan A)

- Spec coverage: разделы 3.1–3.3, 2.1, 7 (UI/движок/автоустановка/Python) закрыты Task 1–5.
- Types/signatures: `available_engines`, `resolve_engine`, `ensureUnidocPack`, API routes согласованы между Task 1/3/4.
- Review Focus: отсутствие UniDoc, повторный запуск, устаревший пакет, прямой API без UniDoc, legacy `engines` — покрыты тестами Task 1/3/4.
- Uncovered by plan: качество OCR/таблиц/формул и Mir — отдельный план `2026-12-27-unidoc-quality-plan.md`.
