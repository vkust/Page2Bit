# Page2Bit

[![ci](https://github.com/vkust/Page2Bit/actions/workflows/ci.yml/badge.svg)](https://github.com/vkust/Page2Bit/actions/workflows/ci.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)

PDF и изображения → **DOCX · XLSX · PPTX · Markdown** прямо **на твоей машине**. Без загрузки на сервер, без аккаунтов, без лимитов на размер файла.

*English version: [README.en.md](README.en.md)*

Проект появился потому, что рынок «PDF → Office» либо закрытый (Adobe, ABBYY, Wondershare), либо облачный
(Smallpdf, iLovePDF, ConvertAPI) — а облако означает, что договоры, медицинские карты и финансовые отчёты
покидают ноутбук. Даже самый сильный open-source PDF-проект, Stirling-PDF, — серверный продукт: документ
всё равно куда-то едет.

**Нативный Page2Bit и единый движок UniDoc (31.12.2026):** вся UI продукта — нативный Rust-просмотрщик **Page2Bit** (`page2bit.exe`, `egui/eframe` + PDFium, без WebView2/Tauri/Chromium/Node.js). Разбор/OCR выполняет только собственный Rust-движок **UniDoc** (`unidoc-engine`, JSON-контракт `pdftoall-document/1`); сторонние `docling` и `marker`, а также engine pack удалены, `auto` всегда выбирает UniDoc. Page2Bit скачивает UniDoc-пакет (~43 МБ, HTTPS + закреплённый SHA-256; закреплён UniDoc 0.2.8) только по явному действию пользователя в `%LOCALAPPDATA%\Page2Bit\unidoc` (существующий пакет из `%LOCALAPPDATA%\PdfToAll\unidoc` мигрирует при первом запуске). Python (`python`/`pdftoall`, `pdftoall-api`) остаётся совместимым CLI/API и эталонными рендерерами DOCX/XLSX/PPTX/MD; Rust-порт (`crates/page2bit-*`) содержит ядро, рендереры, CLI/API и просмотрщик Page2Bit. Дизайн и план: `docs/superpowers/specs/2026-12-27-single-engine-quality-design.md`, `docs/superpowers/plans/2026-12-27-*.md`.

**Статус:** v0.2.0 — нативный просмотрщик Page2Bit (Windows 10/11 x64) и совместимый Python CLI/API; единый движок UniDoc 0.2.8; старая Tauri/WebView2-оболочка удалена, релизный workflow собирает `Page2Bit_0.2.0_x64-setup.exe` и `Page2Bit-0.2.0-windows-x64.zip`. В v0.2.0 репозиторий переименован в Page2Bit, ветка Rust-порта влита в `main`, исправлено копирование выделенного текста по Ctrl+C. В 0.1.36–0.1.43 улучшено качество DOCX/OCR: фоновый слой OCR-сканов сохраняет синюю печать, рукописные подписи и горизонтальные линейки (включая пересекающие текст) прозрачной подложкой `behindDoc` за редактируемым текстом в flow- и layout-DOCX; flow-DOCX привязан к baseline и интерлиньяжу исходника, использует реальные x-позиции слов (неравномерные пробелы обоснования, сжатые пробелы, вложенные отступы), надстрочные/подстрочные сдвиги, якорные image-блоки стопочных inline-формул (дроби, радикалы) и точные позиции табуляции; строки цифровых PDF группируются по origin baseline (плотные строки и сайдбары не сливаются, индексы остаются на строке), разреженные двухколоночные страницы разделяются по gutter; OCR-списки сохраняют маркеры `•`, отступы и каждый пункт отдельным блоком, жирные нумерованные строки становятся заголовками; OCR-таблицы получают единый кегль, измеренный шаг строк и не обрезаются снизу; исправлены типовые ошибки OCR (`отдельныхг`, `МАОУ СОШ`, `осуществляет директор школы`, `повышение эффективности управления`, пропуски пробелов после запятых). DOCX по умолчанию собирается в точной вёрстке по координатам PDF, а редактируемый потоковый режим (`--docx-mode flow`) привязан к baseline и интерлиньяжу исходника. На вход принимаются PDF и изображения (PNG, JPEG, WebP, BMP, TIFF, GIF): изображение становится страницей A4 (альбом/портрет по ориентации), native сохраняет оригинал картинкой в DOCX/PPTX/XLSX «Документ», а UniDoc распознаёт текст на изображении; многостраничный TIFF даёт несколько страниц. Поддерживается сохранение в **Markdown (`.md`)** с заголовками, абзацами, списками, inline-форматированием, таблицами (GFM pipe и HTML с rowspan/colspan, заливками, ширинами и выравниванием), data-URI изображениями, центрированием и разрывами страниц. PPTX-таблицы переносят объединения, границы, многострочные ячейки и повёрнутые заголовки, длинные таблицы (>16 строк) делятся с повтором шапки, а строки одного абзаца/заголовка собираются в один редактируемый текстовый блок. Единственный продуктовый движок разбора/OCR — UniDoc; `auto` всегда идёт в UniDoc, а `native` оставлен скрытым диагностическим/тестовым парсером. CLI умеет пакетный режим (файлы/каталоги) и команду `pdftoall serve` (локальный HTTP API для совместимости CLI/API, входит в Windows/Linux сборки), API — фоновые задания с прогрессом и отменой. В пакетах лежат `THIRD_PARTY_LICENSES.txt` и `LICENSE`, версия берётся из одного источника (`packaging/version.py`).

```bash
# Для CLI сначала установите UniDoc-бинарник и модели (Page2Bit ставит пакет по кнопке).
pip install -e .[dev]
pdftoall convert report.pdf -o out/            # -> report.docx, report.pptx, report.xlsx, report.md
pdftoall convert report.pdf -f md -o out/      # только Markdown (report.md)
pdftoall convert photo.png scan.jpg -o out/    # изображения: DOCX/PPTX/XLSX/MD (UniDoc OCR)
pdftoall convert report.pdf --docx-mode flow -o out/  # линейный редактируемый DOCX со стилями Word
pdftoall convert scan.pdf -e auto -o out/      # auto всегда выбирает UniDoc (цифровой PDF, скан, изображение)
pdftoall convert a.pdf b.pdf folder/ -o out/ --progress  # пакетный режим (каталоги рекурсивно)
pdftoall serve --port 8765                     # локальный HTTP API (совместимость CLI/API)
pdftoall info report.pdf                       # скан? сколько таблиц? рекомендуемый движок?
pdftoall engines                               # доступность UniDoc (и диагностического native)
```

## Установка из релизов

Готовые сборки лежат в [Releases](https://github.com/vkust/Page2Bit/releases) — бинарник самодостаточный,
Python ставить не нужно.

```bash
# Debian / Ubuntu
sudo dpkg -i pdftoall_0.2.0_amd64.deb

# Fedora / RHEL / openSUSE
sudo rpm -i pdftoall-0.2.0-1.x86_64.rpm

# любой Linux без пакетного менеджера
tar -xzf pdftoall-0.2.0-linux-x86_64.tar.gz && ./pdftoall/pdftoall --version
```

Windows: распаковать `pdftoall-0.2.0-windows-x64.zip` и запустить `pdftoall.exe` — установка не требуется
(внутри `pdftoall.exe serve` для локального API и `THIRD_PARTY_LICENSES.txt`). Нативный просмотрщик Page2Bit:
установщик `Page2Bit_0.2.0_x64-setup.exe` (per-user NSIS, без прав администратора) и портативный
`Page2Bit-0.2.0-windows-x64.zip` (`page2bit.exe`, `pdfium.dll`, `LICENSE`, `THIRD_PARTY_LICENSES.txt`).
Сборки пока не подписаны: SmartScreen покажет предупреждение («Подробнее» → «Выполнить в любом случае»),
а `rpm` ругнётся на отсутствие GPG-подписи. Контрольные суммы — в `SHA256SUMS.txt` рядом с файлами.

Размер (Rust-сборка): Linux-пакеты `~4 МБ`, Windows zip `~6 МБ`; Page2Bit — NSIS `~10 МБ` / portable zip `~15 МБ`
(внутри `page2bit.exe` ~36 МБ и `pdfium.dll` 7,4 МБ). Внутри Python-пакетов — локальный API (`pdftoall serve`),
рендереры, `THIRD_PARTY_LICENSES.txt` и `LICENSE`; UniDoc-пакет (~43 МБ) скачивается в Page2Bit по явному
действию пользователя.

## Что реально получается на выходе

| Формат | Результат |
|---|---|
| DOCX | **Точная вёрстка по умолчанию**: страница/ориентация из PDF; текст — редактируемые абзацы в позиционированных текстовых полях (шрифт, кегль, жирность, курсив, цвет, обоснование строк); таблицы — нативные плавающие таблицы с координатами, ширинами/высотами ячеек, заливками, границами, объединениями и выравниванием; картинки и векторные диаграммы — привязанные картинки по bbox; линии форм, плашки и подчёркивания — фоновый векторный слой; колонтитулы/номера страниц сохраняются на местах. `--docx-mode flow` — классический линейный DOCX со стилями Word (`Heading 1..4`, `List Bullet`, `List Number`, `Table Grid`) |
| PPTX | Один слайд на страницу PDF, **геометрия сохранена** (блоки и строки держат позиции PDF), шрифты/кегли/цвета из native, один редактируемый текстовый блок на абзац/заголовок (мягкие переносы строк внутри абзаца), нативные таблицы с объединениями/границами/заливками/ширинами/выравниванием, многострочными ячейками и повёрнутыми заголовками; длинные таблицы (>16 строк) продолжаются на новых слайдах с повтором шапки; векторный слой форм на фоне |
| XLSX | Отдельный лист на каждую найденную таблицу, оформленная шапка, заливки/шрифты/цвета/выравнивание ячеек из PDF (native), числа остаются числами, плюс лист-индекс; лист «Документ» печатает весь документ и содержит внедрённые изображения |
| MD | Markdown (`.md`): заголовки `#…######` по уровням (центрированные/правые — HTML с `align`), абзацы, списки (`-`, `1.`, буквенные маркеры сохраняются), жирный/курсив/подчёркивание/цвет/моноширинный код, простые таблицы GFM pipe, сложные таблицы HTML (`rowspan`/`colspan`, заливки, ширины колонок, выравнивание, многострочные ячейки), изображения data URI (один самодостаточный файл), разрывы страниц `<div class="md-page-break">`; экранирование Markdown-символов |

**Изображения на входе:** PNG, JPEG, WebP, BMP, TIFF (включая многостраничный) и GIF. Явный `native` не перекодирует исходный PNG/JPEG и вставляет его в DOCX (layout/flow) и PPTX по центру A4-страницы (альбомной для горизонтальных, книжной для вертикальных изображений), а также в XLSX «Документ»; EXIF-поворот учитывается. `auto` распознаёт изображение через UniDoc и делает текст редактируемым; UniDoc разбирает исходный файл изображения напрямую. Если UniDoc ещё не установлен, auto возвращает понятную ошибку (Page2Bit скачивает пакет по явному действию пользователя). Явный `native` вставляет изображение как картинку без OCR.

UniDoc извлекает растровые изображения и рендерит кластеры векторной графики; формулы цифровых PDF сохраняются отдельными точными image-блоками (дроби, корни, индексы), а векторные линии/плашки рисуются тонким точным фоновым слоем. Всё вставляется в DOCX/PPTX (в XLSX — отметка в индексе). У сканов (OCR) синяя печать, рукописные подписи и длинные горизонтальные линейки (линии для подписей, жирная линейка под шапкой) сохраняются прозрачным фоновым слоем под редактируемым текстом в flow- и layout-DOCX; области таблиц исключаются. Ограничения: на сканах без текстового слоя шрифт подставляется (Arial), кегль оценивается по bbox; возможны мелкие OCR-артефакты вроде `|`/`[` на границах ячеек; стопочные inline-формулы (дроби, радикалы) в flow-DOCX вставляются якорными image-блоками на своих координатах, сохраняя текст строки по обе стороны; простые inline-надстрочные остаются текстом; для свободного переформатирования используйте `--docx-mode flow`. Подробности — `docs/layout_fidelity.md`, `docs/superpowers/specs/2026-12-27-single-engine-quality-design.md`. Экспериментальный мост в LibreOffice (`--libreoffice`) по-прежнему даёт максимально близкий к PDF результат ценой редактируемости, см. `docs/libreoffice.md`.

## Архитектура

```
PDF/изображение ──▶ UniDoc (Rust) ──▶ JSON pdftoall-document/1 ──▶ Document ──▶ Рендереры (Rust-порт; Python-эталон) ──▶ .docx/.pptx/.xlsx/.md
```

Модель документа — контракт продукта; рендереры получают готовый `Document` и работают одинаково для цифровых PDF, сканов и изображений. UniDoc — единственный продуктовый движок разбора/OCR; `native` (pdfplumber) остаётся скрытым диагностическим/тестовым парсером.

```
crates/
  page2bit-render/   модель Document и рендереры DOCX/XLSX/PPTX/MD (Rust)
  page2bit-core/     конвертация, UniDoc-адаптер/пак, PDFium, PageSet, image-страницы
  page2bit-api/      локальный HTTP API (совместимость endpoint'ов/статусов)
  page2bit-cli/      CLI `pdftoall`/`page2bit` (совместимые бинарники)
  page2bit-platform/ процессы, single-instance IPC, печать, контекстное меню Windows
  page2bit-viewer/   egui-просмотрщик Page2Bit (продуктовый бинарь `page2bit`)
src/pdftoall/
  model.py        Document/Page/Block/Table — промежуточное представление
  ingest.py       native-движок: pdfplumber -> модель (строки, блоки, заголовки, списки, таблицы)
  image_input.py  PNG/JPEG/WebP/BMP/TIFF/GIF -> native-страницы или временный PDF для OCR/LibreOffice
  engines.py      реестр (native-диагностика + UniDoc), адаптер UniDoc JSON
  convert.py      фасад «одна функция» + резервный путь через LibreOffice
  render/         docx.py (layout + flow), docx_layout.py, pptx.py, xlsx.py, markdown.py
  api.py          локальный HTTP API FastAPI (127.0.0.1) для совместимости CLI/API
  cli.py          команда `pdftoall`
packaging/
  build-page2bit.ps1, page2bit.nsi   сборка нативного Page2Bit (release-сборка, NSIS + zip)
```

## Движки

| Движок | Установка | Лицензия | Когда использовать |
|---|---|---|---|
| **UniDoc (Rust)** | Page2Bit скачивает пакет по явному действию (~43 МБ, pinned SHA-256); для CLI — `UNIDOC_ENGINE_BIN`/бинарник и модели | MIT | **единственный продуктовый движок**: цифровые PDF, многоколоночные документы, сканы, изображения, таблицы, фон/формулы; `auto` всегда выбирает его |
| native (pdfplumber) | входит в Python-пакет | MIT | скрытая диагностика/unit-тесты; явный `--engine native`, в UI не выбирается |
| `--engine auto` | — | — | всегда UniDoc; при отсутствии бинарника — понятная `EngineError` с подсказкой про автоустановку |
| LibreOffice | LibreOffice (`soffice`) и/или apt + unoserver | MPL-2.0 | **экспериментально** (проверяется отдельным job'ом в CI): сохранение вёрстки, `--libreoffice` — см. `docs/libreoffice.md` |

Сознательно **не** используется: PyMuPDF (AGPL-3.0) — см. `docs/licensing.md`, прежде чем его добавлять.

## Локальный HTTP API (совместимость CLI/API)

```bash
pdftoall serve --port 8765
# один файл: синхронный /convert (конвертация вне event loop, temp-папка чистится после ответа)
curl -F file=@report.pdf -F formats=docx,pptx -F docx_mode=flow http://127.0.0.1:8765/convert -o out.zip
# задания: пакетная загрузка, прогресс, отмена и результат (zip)
curl -F files=@a.pdf -F files=@b.pdf -F formats=docx,pptx http://127.0.0.1:8765/jobs
curl http://127.0.0.1:8765/jobs                     # список заданий
curl http://127.0.0.1:8765/jobs/<id>                # статус: progress, stage, status, download_url
curl -X POST http://127.0.0.1:8765/jobs/<id>/cancel
curl http://127.0.0.1:8765/jobs/<id>/result -o out.zip
curl -X DELETE http://127.0.0.1:8765/jobs/<id>      # удалить задание и его временные файлы
```

Задания живут в памяти процесса: локальный сервис запускайте в один worker (uvicorn по умолчанию).
Отмена кооперативная — проверяется между стадиями разбора/рендера и между файлами пакета.

## Page2Bit — нативный просмотрщик PDF (Rust/egui)

**Page2Bit** — новый нативный просмотрщик (Windows 10/11 x64): один Rust-бинарник `page2bit.exe`
с UI на `egui/eframe` и PDFium (`pdfium.dll` рядом с exe), без WebView2, Tauri, Chromium и
Node.js.

- Просмотр PDF, сканов и изображений (PNG/JPEG/WebP/BMP/TIFF/GIF): миниатюры, масштаб, поворот,
  текстовый слой и поиск; три типа выделения — страницы, прямоугольная область, текст.
- Организация страниц (удалить, переместить, повернуть, дублировать, вставить файлы/изображения,
  undo/redo) и сохранение в новый PDF; экспорт выбранных страниц, области (PNG/JPEG) и текста.
- OCR через UniDoc (выбранные страницы или весь документ), кэш OCR на вкладку, экспорт
  DOCX/XLSX/PPTX/Markdown; контекстное меню Windows «Открыть в Page2Bit» и «Конвертировать в
  DOCX/XLSX/PPTX/MD»; single-instance (повторный запуск передаёт файл в открытое окно).
- UniDoc-пак (~43 МБ) скачивается только по явному действию пользователя в
  `%LOCALAPPDATA%\Page2Bit\unidoc`; при первом запуске существующий пакет из
  `%LOCALAPPDATA%\PdfToAll\unidoc` автоматически мигрирует в новый каталог (старый не изменяется).
  Без пака PDF открывается и рендерится — PDFium поставляется вместе с приложением.
- Установщик per-user (NSIS, без прав администратора, `%LOCALAPPDATA%\Page2Bit`, ярлык, ключ
  удаления, контекстное меню) и портативный zip из 4 файлов; `pdfium.dll` (UniDoc 0.2.8) входит в
  поставку, лицензии — в `THIRD_PARTY_LICENSES.txt`.

```powershell
powershell -File packaging\build-page2bit.ps1 -Version 0.2.0
# -> dist\page2bit\Page2Bit_0.2.0_x64-setup.exe  (NSIS, ставится в %LOCALAPPDATA%\Page2Bit)
# -> dist\page2bit\Page2Bit-0.2.0-windows-x64.zip (portable: page2bit.exe, pdfium.dll, LICENSE, THIRD_PARTY_LICENSES.txt)
```

Требования: Windows 10/11 x64; Node.js/WebView2/Tauri не нужны (Rust и NSIS — только для сборки).
Архитектура, координатный контракт, установка/удаление, контекстное меню, ограничения v1, замеры
производительности и приёмка Windows — в [docs/page2bit.md](docs/page2bit.md).

## Бенчмарки

- `docs/benchmark.md` — синтетический воспроизводимый корпус (7 PDF с эталонными текстом/таблицами):
  text F1, порядок слов, table recall и время движков.
- `docs/public_benchmark.md` — реальные публичные PDF (`benchmarks/public_corpus.json`: статьи arXiv,
  форма IRS W-9, документы ООН на английском и русском, производный русский скан). PDF не коммитятся:
  `python benchmarks/fetch_public_corpus.py` скачивает и проверяет SHA-256, затем
  `python benchmarks/run_public_benchmark.py` строит отчёт по native/docling/marker и авто-роутингу.
  Для сравнения с LibreOffice добавьте `--engines native,libreoffice` (нужен `unoconvert`).
- `docs/ocr_benchmark.md` — OCR-качество на производных сканах UDHR четырёх языков (en/ru/fr/es):
  `benchmarks/ocr_corpus.json`, язык OCR задаётся у документа (`ocr_lang` → `PDFTOALL_OCR_LANG` для docling),
  сравнение native/docling/marker по text F1 и порядку слов.
- `docs/ocr_quality.md` — исследование качества распознавания: разбор ошибок docling/marker по всем корпусам,
  `--check`/`quality_gate` в бенчмарке, тесты `tests/test_ocr_quality.py` и направление развития (Surya VLM,
  языки OCR, предобработка, пакет моделей).
- `docs/dirty_scan_benchmark.md` — OCR на деградированных сканах UDHR (наклон, размытие, шум, JPEG-артефакты):
  `benchmarks/dirty_corpus.json` и параметр `degrade` в `fetch_public_corpus.py`, сравнение тех же движков.
- `docs/libreoffice_benchmark.md` — сравнение native и LibreOffice на публичном корпусе:
  `benchmarks/libreoffice_results.json`; мост использует `unoconvert` или прямой `soffice --headless --infilter`.
- `docs/stirling_benchmark.md` — сравнение native и Stirling-PDF (API `/api/v1/convert/pdf/word`) на публичном корпусе:
  `benchmarks/stirling_results.json`; бенчмарк поддерживает `--engines native,stirling` (`STIRLING_URL`).
- `docs/real_scan_benchmark.md` — OCR на реальных публичных сканах Wikimedia Commons (public domain):
  `benchmarks/real_scan_corpus.json`, без синтетической деградации и без эталонной транскрипции (символы/время).
- `docs/camera_scan_benchmark.md` — «камерные» сканы UDHR en/ru/fr/es с перспективой и тенями:
  `benchmarks/camera_corpus.json`, деградация `perspective`/`shadow` в `fetch_public_corpus.py`.
- `docs/handwriting_benchmark.md` - рукописный Gettysburg Address (Bliss copy, Wikimedia Commons, public domain)
  с эталонной транскрипцией (`benchmarks/handwriting_corpus.json`, `benchmarks/gettysburg_address.txt`).
- `docs/layout_fidelity.md` - точная вёрстка DOCX (layout mode): архитектура (VML-текстовые поля, плавающие
  таблицы, привязанные картинки, фоновый векторный слой, обогащение из текстового слоя), замеры визуального
  сравнения через LibreOffice и ограничения; `--docx-mode flow` и `docx_mode=flow` для потокового режима.

## Место на диске

Замерено на тестовой машине этого репозитория (разбивка — в `docs/footprint.md`):

- код, тесты и документация: **~10 МБ**
- `pip install -e .[dev]`: **172 МБ** (venv, включая FastAPI)
- мост LibreOffice: **186 МБ скачать / ~765 МБ установить**
- UniDoc-пакет (скачивается в Page2Bit по явному действию): **~43 МБ** (модели уже внутри)
- нативный Page2Bit: `page2bit.exe` **~36 МБ** (release) + `pdfium.dll` **7,4 МБ**; сборка — Rust-тулчейн + NSIS (Node/Tauri/WebView2 не нужны)

Установщик Page2Bit — **~10 МБ** (NSIS, `pdfium.dll` внутри), портативный zip — **~15 МБ**;
UniDoc (**~43 МБ**) скачивается по явному действию пользователя. Дополнительный мост LibreOffice требует отдельных файлов (~1.5 ГБ).

## План

- [x] native-движок + три рендерера + CLI + локальный API + тесты
- [x] `--engine auto`: `detect()` выбирает native / docling (2+ колонок) / marker (сканы); с установленным UniDoc-пакетом — `unidoc` для простых цифровых PDF и fallback (формы → native, автоскачивания нет)
- [x] бенчмарк качества и скорости на воспроизводимом корпусе (`benchmarks/corpus`, `docs/benchmark.md`)
- [x] нативный просмотрщик Page2Bit (Rust/egui + PDFium): просмотр/организация PDF/сканов/изображений,
  три типа выделения, OCR UniDoc, экспорт DOCX/XLSX/PPTX/MD, контекстное меню Windows, NSIS + portable zip;
  старая Tauri/WebView2-оболочка удалена, релиз переведён на `packaging/build-page2bit.ps1`
- [x] извлечение и размещение растровых изображений (native → DOCX/PPTX)
- [x] векторная графика: native рендерит кластеры векторных объектов (графики/диаграммы) в PNG → DOCX/PPTX
- [x] публичный корпус PDF (`benchmarks/public_corpus.json`, загрузчик, `docs/public_benchmark.md`)
- [x] расширение правил авто-роутинга по публичному корпусу (детектор колонок по вертикальным разрывам)
- [x] сравнение с LibreOffice на публичном корпусе (`docs/libreoffice_benchmark.md`, прямой `soffice --infilter` fallback)
- [x] сравнение со Stirling-PDF на публичном корпусе (`docs/stirling_benchmark.md`, API `/api/v1/convert/pdf/word`)
- [x] релиз на нативном Page2Bit (NSIS + portable zip, CI-проверка графа зависимостей без WebView2/Tauri)
- [x] OCR-пакет UniDoc 0.2.8 скачивается в Page2Bit по явному действию пользователя и работает офлайн
- [x] OCR-качество на корпусе сканов разных языков (en/ru/fr/es, `docs/ocr_benchmark.md`)
- [x] «грязные» сканы: наклон/шум/JPEG en/ru/fr/es (`docs/dirty_scan_benchmark.md`)
- [x] реальные публичные сканы Wikimedia Commons (`docs/real_scan_benchmark.md`, `benchmarks/real_scan_corpus.json`)
- [x] «камерные» сканы: перспектива/тени en/ru/fr/es (`docs/camera_scan_benchmark.md`)
- [x] рукописный текст с эталонной транскрипцией: Gettysburg Address (`docs/handwriting_benchmark.md`)
- [x] UniDoc (Rust) движок: отдельный пакет (~41 МБ) и участие в `auto` (простые цифровые PDF, fallback для колонок/сканов/изображений; формы → `native`)
- [ ] подпись сборок (Authenticode/GPG), macOS dmg, arm64

## Лицензия

MIT. Матрица лицензий сторонних компонентов — `docs/licensing.md`.

Продолжаешь работу над проектом (человек или агент)? Начни с `AGENTS.md`: состояние, проверенное и
непроверенное, найденные грабли.
