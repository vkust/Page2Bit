# PdfToAll Desktop (Tauri 2)

Десктоп-оболочка для локальной конвертации PDF и изображений в DOCX / PPTX / XLSX. Работает поверх локального HTTP API
`pdftoall.api` (по умолчанию `http://127.0.0.1:8765`) и не отправляет документы в сеть.

![PdfToAll Desktop](../docs/desktop.png)

## Что умеет

- drag & drop PDF и изображений (PNG, JPEG, WebP, BMP, TIFF, GIF) в окно и выбор нескольких файлов/каталога (пакетный режим);
- очередь файлов с прогрессом, стадией, отменой и повтором;
- выбор форматов (DOCX / PPTX / XLSX / MD) и режима DOCX (`flow`/`layout`); селектора движка и ручных
  установок движков нет — продуктовый движок один (`UniDoc`);
- автоматическая установка/обновление UniDoc при первом запуске: фронтенд после `/health` проверяет
  `/unidoc-pack` и при необходимости сам вызывает `/unidoc-pack/install` (HTTPS, закреплённый SHA-256,
  `%LOCALAPPDATA%\PdfToAll\unidoc`); во время загрузки показывается компактный статус, при ошибке — кнопка
  «Повторить»; после установки всё работает офлайн;
- предпросмотр исходного PDF (pdf.js) или изображения (тег `img` с размерами) и результата:
  - DOCX — собственный layout-рендерер (`desktop/web/layout-preview.js`) для точной вёрстки (VML-текстовые поля,
    плавающие таблицы, привязанные картинки, включая image-only документы), с откатом на `docx-preview` для потокового режима,
  - XLSX — собственный стилевой рендерер по OOXML (`xlsx-preview.js`, ширины/объединения/границы/шрифты/цвета/
    внедрённые рисунки из `xl/drawings`), с откатом на SheetJS (`xlsx`),
  - PPTX — собственный офлайн-рендерер (`pptx-preview.js`): слайды с текстом, картинками и таблицами
    (объединения, границы, заливки, многострочные ячейки, вертикальные заголовки), с откатом на список текста;
  - Markdown — собственный офлайн-рендерер (`markdown-preview.js`): заголовки, списки, inline-форматирование,
    HTML/pipe-таблицы, изображения data URI и разрывы страниц;
- сохранение файлов через нативный диалог Windows (Rust-команда `save_file`, `rfd`) и скачивание в браузерном режиме;
- настройки API URL, режима DOCX и форматов сохраняются в `localStorage`.

## Требования

- Windows 10/11 с WebView2 Runtime (в Windows 11 встроен);
- Локальный API-sidecar (`pdftoall-api.exe`) уже внутри установщика: приложение всегда запускает его на
  `127.0.0.1:8765` при старте (если порт свободен) и завершает при выходе; legacy-каталог
  `%LOCALAPPDATA%\PdfToAll\engines` удаляется best-effort. Внешний API (`pdftoall serve --port 8765` или
  `uvicorn pdftoall.api:app --host 127.0.0.1 --port 8765`) тоже поддерживается — если он уже слушает порт,
  sidecar не запускается;
- для первого запуска нужен интернет только для автоматического скачивания UniDoc-пакета (~41 МБ, SHA-256
  закреплён); после установки всё офлайн. Python-процесс (`python`/`pdftoall-api`) — это API и рендереры;
  Rust-UniDoc запускается отдельным бинарником и парсит PDF/сканы/изображения в JSON;
- для сборки из исходников: Python-зависимости API (`pip install -e ".[api]"`) + PyInstaller для sidecar;
- для сборки: Node.js 20+ и Rust (MSVC Build Tools на Windows или GNU-тулчейн + MinGW WinLibs).
  Проверено на Rust 1.100.1 `x86_64-pc-windows-gnu` + WinLibs 16.2.0 (POSIX/UCRT).

## Запуск и сборка

```powershell
# one-file API sidecar -> desktop/src-tauri/binaries/pdftoall-api-<triple>.exe
pwsh packaging/build-sidecar.ps1 -Triple x86_64-pc-windows-msvc
cd desktop
npm install
npm run dev                      # dev-сборка Tauri (sidecar уже в target/debug)
npm run build                    # release + NSIS + MSI установщики с API-sidecar внутри
```

Для `tauri dev` без установщика можно либо собрать sidecar скриптом выше (будет скопирован в `target/debug`),
либо запустить API отдельно.

## UniDoc-пакет

UniDoc-пакет (~41 МБ: `unidoc-engine.exe`, ORT/PDFium DLL, ONNX-модели) устанавливается автоматически из
десктоп-приложения в `%LOCALAPPDATA%\PdfToAll\unidoc` (или `PDFTOALL_UNIDOC_DIR`). За проверку/скачивание
отвечает `src/pdftoall/unidoc_pack.py` и API `/unidoc-pack` (GET статус, POST install, DELETE удалить);
URL и SHA-256 версии закреплены в `unidoc_pack.py` (`PDFTOALL_UNIDOC_PACK_URL`/`SHA256` — override для
тестов/dev). После установки backend перезапускать не нужно: путь к бинарнику проверяется при каждом парсинге.
NSIS-uninstaller очищает `unidoc` и legacy `engines` через `desktop/src-tauri/installer-hooks.nsh`.

## Если API недоступен на чистом ПК

При первом запуске приложение несколько секунд показывает «Запускаем локальный API…» — sidecar
распаковывается PyInstaller и может проверяться антивирусом. Если статус так и не стал «API на связи»:

```powershell
# 1. Файлы установки и процессы
Get-ChildItem "$env:LOCALAPPDATA\PdfToAll" | Select-Object Name, Length
Get-Process pdftoall-desktop, pdftoall-api -ErrorAction SilentlyContinue | Select-Object Id, ProcessName, Path

# 2. Логи приложения и sidecar (v0.1.23+)
Get-Content "$env:LOCALAPPDATA\PdfToAll\logs\api.log" -Tail 40 -ErrorAction SilentlyContinue
Get-Content "$env:LOCALAPPDATA\PdfToAll\logs\api-server.log" -Tail 40 -ErrorAction SilentlyContinue

# 3. Порт и ответ API
Get-NetTCPConnection -LocalPort 8765 -ErrorAction SilentlyContinue |
  Select-Object LocalAddress, LocalPort, State, OwningProcess
try { Invoke-RestMethod http://127.0.0.1:8765/health -TimeoutSec 3 | ConvertTo-Json } catch { $_.Exception.Message }

# 4. Ручной запуск sidecar (должен напечатать ошибку, если дело в нём)
& "$env:LOCALAPPDATA\PdfToAll\pdftoall-api.exe" serve --host 127.0.0.1 --port 8765
```

Если порт 8765 занят другим процессом (`OwningProcess` не `pdftoall-*`), закройте его или запустите API
вручную на другом порту и укажите адрес в поле «Адрес локального API». Если `pdftoall-api.exe` отсутствует
или Defender его удалил, проверьте `Get-MpThreatDetection` и добавьте исключение для `%LOCALAPPDATA%\PdfToAll`.

Готовые установщики:

```
desktop/src-tauri/target/release/bundle/nsis/PdfToAll_<version>_x64-setup.exe
desktop/src-tauri/target/release/bundle/msi/PdfToAll_<version>_x64_en-US.msi
```

Версия берётся из `desktop/src-tauri/Cargo.toml` (в `tauri.conf.json` поле `version` намеренно отсутствует);
`python packaging/version.py --check --tag <version>` сверяет её с `src/pdftoall/__init__.py`.

Фронтенд статический (`desktop/web/`), без сборщика: Tauri встраивает файлы из `../web` (`frontendDist`).
Сторонние библиотеки лежат в `desktop/web/vendor/` вместе с текстами лицензий (`vendor/licenses/`):
pdf.js (Apache-2.0), docx-preview (Apache-2.0), JSZip (MIT/GPLv3), SheetJS (`xlsx`, Apache-2.0), fflate (MIT).

## Ограничения текущей итерации

- API-sidecar — `PyInstaller --onefile`: при выходе Rust убивает дерево процессов (`taskkill /T /F`), чтобы
  bootloader и Python-потомок не оставляли порт 8765 занятым; при аварийном завершении приложения процесс может остаться.
  Engine pack запускается как `python.exe -m pdftoall serve` и гасится тем же `taskkill /T /F`.
- Предпросмотр PDF ограничен первыми 60 страницами; визуальный PPTX-предпросмотр рисует до 120 слайдов
  (fallback-список — первые 40 слайдов).
- `save_file` передаёт файл через base64 (достаточно для офисных документов; для очень больших файлов позже
  стоит перейти на Tauri IPC `Response`/потоковую запись).
- Установщик несёт Python API-sidecar; UniDoc-пакет (~41 МБ) скачивается автоматически при первом запуске.
  Если пакет ещё не установлен или сеть недоступна, `auto` возвращает понятную ошибку про UniDoc и предлагает
  повторить установку; явный `native` (только через CLI/API, не UI) вставит скан/изображение как картинку без OCR.
- NSIS-uninstaller очищает `%LOCALAPPDATA%\PdfToAll\unidoc` и legacy `%LOCALAPPDATA%\PdfToAll\engines`
  через хук `desktop/src-tauri/installer-hooks.nsh`.
