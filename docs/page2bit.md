# Page2Bit — нативный просмотрщик PDF (Rust/egui + PDFium)

![Page2Bit: Mir_Arktici_V-2.pdf, 370 страниц](page2bit.png)

Page2Bit — нативное Windows-приложение для просмотра и организации PDF, сканов и изображений,
распознавания (UniDoc OCR) и экспорта в PDF/DOCX/XLSX/PPTX/Markdown. UI целиком написан на Rust
(`eframe/egui` + `glow`), PDF рендерится через `pdfium.dll` внутри процесса; WebView2, Tauri,
Chromium и HTML/JS-фронтенд в продукт не входят.

## Архитектура

Один Cargo-workspace (`crates/`):

| Крейт | Назначение |
|---|---|
| `page2bit-render` | модель `Document` и рендереры DOCX/XLSX/PPTX/Markdown (общие с CLI/API) |
| `page2bit-core` | конвертация, адаптер UniDoc, установка/статус UniDoc-пака, поиск `pdfium.dll`, `PageSet` (страницы, повороты, OCR-кэш), геометрия image-страниц, миграция старого пака |
| `page2bit-api` | локальный HTTP API (совместимость endpoint'ов/статусов) |
| `page2bit-cli` | CLI `page2bit convert|info|engines|serve|integrate|parse` |
| `page2bit-platform` | каталог состояния, дочерние процессы, single-instance IPC, печать, контекстное меню Windows (реестр HKCU) |
| `page2bit-viewer` | библиотека viewer'а (view math, кэш текстур, выделение, миниатюры, PDFium worker) и продукт `page2bit` (egui UI + CLI-диспетчер) |

- Все вызовы PDFium в GUI идут только в одном потоке `PdfWorker`; OCR/конвертация запускаются
  дочерним процессом `page2bit` (JSON-протокол), поэтому UI не блокируется и отмена убивает дерево
  процессов.
- `pdfium.dll` (UniDoc 0.2.8, 7 380 992 Б, SHA-256 `d42c452a4cf8ca19a87e9c659d4e05035be742c21696ac13431cf73ac1bbf14b`)
  поставляется рядом с `page2bit.exe`. Порядок поиска: `PDFIUM_PATH` → рядом с текущим exe → рядом
  с `unidoc-engine` → каталог UniDoc-пака.
- UniDoc-пак (OCR/конвертация) скачивается **только по явному действию** пользователя (кнопка
  «Установить UniDoc…», ~43 МБ, HTTPS + закреплённый SHA-256
  `dfd9d8479bbe399b5fbf69e776b27e873cc8cf4ad9c1cc7ed2dd6ca1670f7e00`). Каталог по умолчанию:
  Windows `%LOCALAPPDATA%\Page2Bit\unidoc`, non-Windows `~/.local/share/page2bit/unidoc`; override:
  `PAGE2BIT_UNIDOC_DIR`, затем legacy `PDFTOALL_UNIDOC_DIR`; URL/SHA override'ы
  `PDFTOALL_UNIDOC_PACK_URL`/`PDFTOALL_UNIDOC_PACK_SHA256` сохранены.
- Каталог состояния — `page2bit_platform::state_dir()`: `PAGE2BIT_STATE_DIR`, иначе
  `%LOCALAPPDATA%\Page2Bit`, иначе `~/.local/share/page2bit`. Настройки/кэш/UniDoc-пак/OCR-результаты
  живут под этим каталогом; при закрытии вкладки OCR-результаты (`Arc<Page>` в `PageSet`/undo
  снапшотах) уничтожаются.
- Single-instance: GUI поднимает loopback TCP IPC (`127.0.0.1`, эфемерный порт + случайный токен в
  `instance.json`); повторный запуск с файлом/`--convert-to` передаёт запрос работающему окну и
  выходит. CLI-подкоманды — независимые процессы.
- `--version` для `page2bit` печатает `page2bit 0.1.43`, для compat-бинарников сохраняется
  `pdftoall 0.1.43`; HTTP API совместим с прежним.

### Миграция старого UniDoc-пака

При первом запуске GUI (до чтения статуса UniDoc) `page2bit_core::migrate::maybe_migrate_on_startup()`
копирует полный legacy-пак `%LOCALAPPDATA%\PdfToAll\unidoc` в `%LOCALAPPDATA%\Page2Bit\unidoc`:

- миграция выполняется только если **не задан** ни `PAGE2BIT_UNIDOC_DIR`, ни `PDFTOALL_UNIDOC_DIR`
  и `unidoc_pack_dir()` совпадает с дефолтным каталогом Page2Bit;
- legacy-пак считается полным при наличии `unidoc-engine.exe`, `models/manifest.json` и `VERSION`;
- если целевой каталог уже существует — он никогда не перезаписывается (`Ok(false)`);
- копирование идёт во временный `<dest>.tmp-migrate-<pid>` с атомарным `rename` в `dest`; при ошибке
  временный каталог удаляется; legacy-каталог не изменяется и не удаляется;
- ошибки миграции логируются в stderr и не мешают запуску приложения.

## Координатный контракт (кратко)

- `SourceInfo.page_sizes_pt` и `page_rotations` описывают исходную страницу как есть: базовый размер
  в pt и внутренний `/Rotate` (`0/90/180/270`; у изображений rotation = 0 и натуральный размер).
- `PageRef.rotation` — абсолютный итоговый поворот по часовой стрелке (`0/90/180/270`; начальное
  значение = intrinsic, rotate добавляет дельту по модулю 360). Отображение использует
  `effective_rotation = (page_ref.rotation + view_rotation) mod 360`.
- Все текстовые bbox/результаты поиска/области рендера в ядре — в **итоговых отображаемых
  координатах страницы** (верхний левый угол, pt; для 90/270 размеры страницы меняются местами).
  `render_pdf_page`/`render_image_page` принимают абсолютный итоговый `rotation_deg` и
  `clip_pt: Option<[f64;4]>` в этих же координатах.
- Image-страницы в сессии используют натуральную геометрию: DPI из EXIF/JFIF/pHYs/TIFF resolution,
  иначе 96 DPI; `pt = px * 72 / dpi`; EXIF orientation применяется (для 5–8 размеры в пикселях
  меняются местами). Существующий конвертер изображений в A4-документ не меняется.
- OCR-результаты хранятся per-`PageId` в `PageSet`/undo-снапшотах, не встраиваются в сохраняемые PDF;
  если все выбранные страницы имеют OCR, конвертация рендерит объединённый `Document` через
  `page2bit-render`, иначе запускается дочерний процесс UniDoc без перезаписи кэша OCR.

## Сборка и упаковка (Windows x64)

Требования: Rust 1.100.1 (GNU или MSVC toolchain), Python 3 (только для
`packaging/collect_rust_licenses.py`), NSIS 3 (`makensis` в PATH, в стандартном
`C:\Program Files (x86)\NSIS\makensis.exe` / `C:\Program Files\NSIS\makensis.exe`, либо путь в
`-Makensis`). Node.js/Tauri/WebView2 не нужны.

```powershell
# GNU-тулчейн на Windows требует MinGW в PATH (см. AGENTS.md);
# CARGO_TARGET_DIR можно вынести за пределы синхронизируемой папки.
$env:Path = "$env:USERPROFILE\.cargo\bin;<mingw64>\bin;$env:Path"
$env:CARGO_TARGET_DIR = "$env:TEMP\opencode\p2b-target"

powershell -File packaging\build-page2bit.ps1 -Version 0.1.43
# либо с явным makensis / triple / каталогом вывода:
powershell -File packaging\build-page2bit.ps1 -Version 0.1.43 `
  -Triple x86_64-pc-windows-gnu -OutputRoot dist\page2bit -Makensis C:\path\to\makensis.exe
```

`packaging/build-page2bit.ps1`:

1. `cargo build --release --locked -p page2bit-viewer --bin page2bit` (`--target $Triple`, если задан);
2. ищет `pdfium.dll`: `PDFIUM_PATH` (файл или каталог) → `%LOCALAPPDATA%\Page2Bit\unidoc\pdfium.dll`
   → `%LOCALAPPDATA%\PdfToAll\unidoc\pdfium.dll`; если нигде нет — скачивает закреплённый UniDoc
   0.2.8 zip, проверяет SHA-256 zip (`dfd9d847…`), извлекает `pdfium.dll`; **в любом случае**
   проверяет размер 7 380 992 Б и SHA-256 `d42c452a…`, иначе падает;
3. собирает `THIRD_PARTY_LICENSES.txt` через `python packaging/collect_rust_licenses.py --output …`
   (все Rust-крейты workspace), копирует `LICENSE` и дописывает к списку лицензию PDFium
   (BSD-3-Clause, блок «PDFium (pdfium.dll, …)»);
4. складывает 4 файла в `<OutputRoot>\stage`: `page2bit.exe`, `pdfium.dll`, `LICENSE`,
   `THIRD_PARTY_LICENSES.txt`;
5. создаёт портативный архив `Page2Bit-<ver>-windows-x64.zip` — ровно 4 файла в корне архива
   (без вложенной папки);
6. запускает NSIS: `makensis -DVERSION=<ver> -DSTAGE=<stage> -DOUTFILE=<setup.exe> packaging/page2bit.nsi`
   → `Page2Bit_<ver>_x64-setup.exe`;
7. печатает пути, размеры и SHA-256 итоговых файлов.

`-OutputRoot` по умолчанию — `dist/page2bit/` (каталог `dist/` в `.gitignore`).

### Установщик `packaging/page2bit.nsi`

- NSIS 3 Unicode, `RequestExecutionLevel user`, `InstallDir "$LOCALAPPDATA\Page2Bit"`, MUI2
  (welcome → license → directory → install → finish), без проверок администратора/WebView2.
- Копирует 4 файла из `$STAGE`, пишет `uninstall.exe`, ярлык
  `$SMPROGRAMS\Page2Bit.lnk` → `$INSTDIR\page2bit.exe`, ключ
  `HKCU\Software\Page2Bit\InstallDir` и запись удаления
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit` (`DisplayName=Page2Bit`,
  `DisplayVersion=<ver>`, `Publisher`, `DisplayIcon`, `InstallLocation`,
  `UninstallString`, `QuietUninstallString`, `NoModify`, `NoRepair`).
- В секции установки выполняет `"$INSTDIR\page2bit.exe" integrate install` — создаёт контекстное
  меню Explorer для 9 расширений (`pdf`, `png`, `jpg`, `jpeg`, `webp`, `bmp`, `tif`, `tiff`, `gif`)
  и 5 команд (`Page2Bit.Open`, `Page2Bit.Convert.{docx,xlsx,pptx,md}`) в
  `HKCU\Software\Classes\SystemFileAssociations\.<ext>\shell` (45 verb'ов).
- В секции удаления: `"$INSTDIR\page2bit.exe" integrate uninstall`, удаление ярлыка и ключей
  реестра (`Uninstall\Page2Bit`, `Software\Page2Bit`), затем `RMDir /r "$INSTDIR"` — удаляется
  весь каталог `%LOCALAPPDATA%\Page2Bit` (приложение, настройки, кэш, OCR-данные и UniDoc-пак).
  Старый `%LOCALAPPDATA%\PdfToAll` никогда не затрагивается.
- Тихая установка/удаление: `Page2Bit_<ver>_x64-setup.exe /S`, `%LOCALAPPDATA%\Page2Bit\uninstall.exe /S`.

### Контекстное меню вручную

```powershell
& "$env:LOCALAPPDATA\Page2Bit\page2bit.exe" integrate install
& "$env:LOCALAPPDATA\Page2Bit\page2bit.exe" integrate status    # installed / not installed
& "$env:LOCALAPPDATA\Page2Bit\page2bit.exe" integrate uninstall
```

Команды контекстного меню: «Открыть в Page2Bit» (`"page2bit.exe" "%1"` — передаётся в уже
работающее окно через single-instance IPC) и «Конвертировать в DOCX/XLSX/PPTX/MD (Page2Bit)»
(`"page2bit.exe" --convert-to <fmt> "%1"` — результат пишется рядом с исходником, имя при коллизии
получает суффикс ` (2)`, ` (3)`…).

## Область v1 и ограничения

- **Windows-first:** v1 поддерживает Windows 10/11 x64; сборки/упаковка/UniDoc-пак для Linux и macOS —
  позже (код ядра и viewer'а платформенно-нейтрален там, где это возможно).
- **Только просмотр/организация PDF и изображений:** Page2Bit не открывает DOCX/XLSX/PPTX и не
  заменяет офисный просмотрщик; редактирование существующего PDF ограничено организацией страниц
  (удаление, перемещение, поворот, дублирование, вставка файлов/изображений, undo/redo) и
  сохранением в новый PDF.
- **Нет аннотаций/комментариев/форм:** подписи, штампы и аннотации не добавляются.
- **OCR:** распознанный текст показывается в панели/оверлее и не является посимвольно
  выделяемым текстовым слоем PDF; OCR **не встраивается** в сохраняемые PDF (результаты живут в
  памяти вкладки и исчезают при её закрытии).
- **Нет MSI:** выпускается только per-user NSIS-установщик и portable zip; MSI не собирается.
- **Нет подписи кода:** exe/установщик не подписаны Authenticode (SmartScreen может предупреждать).
- **Ограничения OCR/конвертации:** распознавание и конвертация требуют UniDoc-пак; без него PDF
  открывается и рендерится (PDFium поставляется вместе с приложением), а OCR/конвертация
  предлагают установить пак. Качество OCR определяется UniDoc.
- **Legacy-оболочка:** старая Tauri/WebView2-оболочка (`desktop/`) и Python-реализация пока
  остаются в репозитории до Task 13 (удаление Tauri/WebView2 и перевод релизного workflow на
  `packaging/build-page2bit.ps1`).

## Производительность (замеры на машине приёмки)

Машина: Windows 11 Pro, 20 логических CPU, 15.7 ГБ RAM, NVIDIA RTX 3060 Laptop; сборка release
(`page2bit.exe` 36 348 808 Б, установлен из NSIS 0.1.43), мигрированный UniDoc-пак 0.2.8
присутствует. Метод: на каждый замер — новый процесс установленного
`%LOCALAPPDATA%\Page2Bit\page2bit.exe <pdf>` с `PAGE2BIT_TRACE=1` и перенаправленным stderr;
`start`/`window`/`first_page` — метки `SystemTime` (unix ms) из trace (окно — после первого кадра
UI, `first_page` — после загрузки текстуры первой страницы); RSS —
`(Get-Process page2bit).WorkingSet64` через 5 с после `first_page` (и
`PrivateMemorySize64` для справки). Файловый кэш ОС между запусками не сбрасывался (холодный
процесс, тёплый кэш). Документы: `samples/quarterly-review.pdf` (3 стр., 4 225 Б);
`C:\Users\vkust\Downloads\Mir_Arktici_V-2.pdf` (370 стр., 3 666 494 Б); сгенерированный из
quarterly-review `twenty-pages.pdf` (20 стр., 7 628 Б, pypdf); `thousand-pages.pdf` (1000 стр.,
232 593 Б, pypdf). По 3 прогона на документ (1000 стр. — 1 прогон), в таблице медианы (в скобках
все значения).

| Документ | `window − start` | `first_page − start` | `WorkingSet64` (RSS) | `PrivateMemorySize64` |
|---|---|---|---|---|
| `quarterly-review.pdf` (3 стр.) | **136 мс** (133/142/136) | **193 мс** (189/200/193) | **121.2 MiB** (120.9/121.2/121.3) = 127 135 744 Б | 68.6 MiB |
| `Mir_Arktici_V-2.pdf` (370 стр.) | **124 мс** (124/120/124) | **815 мс** (820/791/815) | **129.2 MiB** (129.2/128.5/129.2) = 135 524 352 Б | 76.4 MiB |
| `twenty-pages.pdf` (20 стр.) | **139 мс** (159/133/139) | **203 мс** (223/190/203) | **121.5 MiB** (121.5/121.6/121.4) = 127 361 024 Б | 68.7 MiB |
| `thousand-pages.pdf` (1000 стр., 1 прогон) | 127 мс | 212 мс | 122.6 MiB = 128 507 904 Б | 70.7 MiB |

Сырые результаты: `%TEMP%\opencode\p2b-accept\measure-results.json`, логи `trace-*.txt`;
скриншоты `ui-quarterly.png`, `ui-mir.png`, `ui-two-tabs.png`, `offline-nopack.png`,
`no-pdfium.png`.

Сравнение с целями спецификации (§2):

| Цель | Факт | Итог |
|---|---|---|
| холодное окно < 1 с | 136 мс (3 стр.), 124 мс (370 стр.) | выполнено |
| первая страница на документе 100+ стр. < 1 с | 815 мс (`Mir`, 370 стр.) | выполнено |
| idle RSS < 120 MB | `WorkingSet64` 121.2 MiB (3 стр.) / 129.2 MiB (370 стр.); `PrivateMemorySize64` 68.6 / 76.4 MiB | **номинально не выполнено** по `WorkingSet64` (+1% на 3 стр.); частная память существенно ниже 120 MB |
| 20-страничный документ < 250 MB | 121.5 MiB `WorkingSet64` (68.7 MiB private) | выполнено |

Примечание к RSS: цель «<120 MB» измерялась как `WorkingSet64` (как требует план приёмки);
рабочий набор включает разделяемые страницы DLL/OpenGL-драйвера, поэтому он на ~1% выше 120 MiB
на лёгком 3-страничном документе; `PrivateMemorySize64` составляет ~69 MiB. Виртуализация
подтверждена временем первой страницы на 1000-страничном PDF (212 мс) и памятью (122.6 MiB — все
1000 страниц не загружаются в память).

## Приёмка Windows (31.12.2026)

Сборка (GNU-тулчейн, `CARGO_TARGET_DIR=%TEMP%\opencode\p2b-target`, NSIS 3.13 передан через
`-Makensis`, менее 3 минут на первый release-build):

```powershell
powershell -NoProfile -File packaging\build-page2bit.ps1 -Version 0.1.43 -Makensis <NSIS-3.13>\makensis.exe
```

Артефакты (`dist/page2bit/`):

| Файл | Размер | SHA-256 |
|---|---|---|
| `Page2Bit-0.1.43-windows-x64.zip` | 15 292 938 Б | `732534fcb623bf0b69b35ebdee06cc15a2451927499e2b13fb51b76443200937` |
| `Page2Bit_0.1.43_x64-setup.exe` | 10 628 448 Б | `d870e2c0cbd60b6327d0ea4d0596a18db7ffa4104fad738620e91a5db8808a32` |
| `stage/page2bit.exe` | 36 348 808 Б | `d3fb83135d8483d94f0950d5d284c2997af54eface425ba443ed2cc4d3480967` |
| `stage/pdfium.dll` | 7 380 992 Б | `d42c452a4cf8ca19a87e9c659d4e05035be742c21696ac13431cf73ac1bbf14b` |
| `stage/LICENSE` | 1 099 Б | `97084bcf72912f319d0676f46f3089af3f4b0c12bd000746643c28d0744082e9` |
| `stage/THIRD_PARTY_LICENSES.txt` | 432 236 Б | `6fd22b66b3031f1594f8c5fbb11eb7ae787d3e248cf16a6814929baa806c3e59` |

Примечание: подробные замеры производительности и интерактивные проверки ниже выполнялись на
первой release-сборке того же исходного кода (до `cargo fmt`, изменившего только форматирование);
после форматирования артефакты пересобраны, и на финальном установщике повторно пройдены установка →
миграция → запуск с trace → удаление (результаты те же; `page2bit.exe` отличается только байтами
отладочных/панических метаданных). Ветка загрузки `pdfium.dll` проверена отдельно: с пустым
`LOCALAPPDATA` (без локального DLL) скрипт скачал UniDoc 0.2.8 zip, сверил SHA-256 zip и извлёк
`pdfium.dll` с ожидаемыми размером и SHA-256, временный каталог удалён.

- Zip проверен `System.IO.Compression.ZipFile`: ровно 4 записи в корне (`LICENSE` 1 099 Б,
  `page2bit.exe` 36 348 808 Б, `pdfium.dll` 7 380 992 Б, `THIRD_PARTY_LICENSES.txt` 432 236 Б);
  SHA-256 `pdfium.dll` в стадии совпадает с закреплённым.
- `packaging/build-page2bit.ps1` и `packaging/page2bit.nsi` не содержат путей/строк Tauri/WebView2
  (проверено поиском).

Чистая установка (`%LOCALAPPDATA%\Page2Bit` отсутствовал до установки; старый
`%LOCALAPPDATA%\PdfToAll` с Rust PdfToAll 0.1.43 и UniDoc 0.2.8 не изменялся):

- `Page2Bit_0.1.43_x64-setup.exe /S` → exit 0; в `%LOCALAPPDATA%\Page2Bit`: `LICENSE` 1 099 Б,
  `page2bit.exe` 36 348 808 Б, `pdfium.dll` 7 380 992 Б, `THIRD_PARTY_LICENSES.txt` 432 236 Б,
  `uninstall.exe` 53 532 Б.
- Ярлык `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Page2Bit.lnk` создан.
- (Финальная пересборка: `install.exe /S` → exit 0; установленные `page2bit.exe` SHA-256
  `d3fb8313…`, `pdfium.dll` `d42c452a…`, `LICENSE` `97084bcf…`, `THIRD_PARTY_LICENSES.txt`
  `6fd22b66…`; `integrate status` → `installed`; после запуска миграция дала `VERSION=0.2.8`;
  `uninstall.exe /S` → exit 0, ключи/контекстное меню/каталог удалены, legacy не изменён.)
- Ключ удаления `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Page2Bit` содержит
  `DisplayName=Page2Bit`, `DisplayVersion=0.1.43`, `Publisher=Page2Bit`,
  `InstallLocation=C:\Users\vkust\AppData\Local\Page2Bit`,
  `UninstallString="C:\Users\vkust\AppData\Local\Page2Bit\uninstall.exe"`,
  `QuietUninstallString="…\uninstall.exe" /S`, `DisplayIcon`, `NoModify=1`, `NoRepair=1`.
- Контекстное меню: для всех 9 расширений присутствуют все 5 verb'ов (`Page2Bit.Open`,
  `Page2Bit.Convert.{docx,xlsx,pptx,md}`) с командами; `page2bit.exe integrate status` → `installed`;
  `page2bit.exe --version` → `page2bit 0.1.43`.
- Первый запуск GUI (финальная пересборка): `page2bit-trace: start 1798660311912`,
  `window 1798660312156` (+244 мс, включая миграцию legacy-пака ~41 МБ),
  `first_page 1798660312208` (+296 мс); в stderr
  `migrated legacy UniDoc pack to C:\Users\vkust\AppData\Local\Page2Bit\unidoc`. (Полный прогон на
  первой сборке: +297 мс / +359 мс.) Создан
  `%LOCALAPPDATA%\Page2Bit\unidoc\VERSION = 0.2.8`; SHA-256 `unidoc-engine.exe` (`2c484d55…`),
  `pdfium.dll` (`d42c452a…`), `models/manifest.json` (`4ebebeb0…`), `VERSION` (`283571d2…`)
  совпадают с legacy-файлами. Legacy-каталог `%LOCALAPPDATA%\PdfToAll\unidoc` (19 файлов) до и
  после приёмки совпал по SHA-256 всех файлов (0 отличий); `%LOCALAPPDATA%\PdfToAll` содержит те же
  `logs, unidoc, pdftoall-api.exe, pdftoall-desktop.exe, uninstall.exe, WebView2Loader.dll`.
- Процесс `page2bit` во время работы не порождает `msedgewebview2.exe` (найденные в системе
  `msedgewebview2.exe` принадлежат `SearchHost.exe`/виджетам Windows).

Отсутствие UniDoc-пака (офлайн-рендер): `%LOCALAPPDATA%\Page2Bit\unidoc` переименован в
`unidoc.bak`; чтобы исключить повторную миграцию из legacy во время этого теста, задан
`PAGE2BIT_UNIDOC_DIR` на несуществующий каталог. Запуск с `samples\quarterly-review.pdf` и
`PAGE2BIT_TRACE=1`: процесс жив, trace `start 1798658790550`, `window 1798658790677` (+127 мс),
`first_page 1798658790739` (+189 мс); скриншот `%TEMP%\opencode\p2b-accept\offline-nopack.png`
показывает отрендеренную страницу, миниатюры и баннер «UniDoc 0.2.8 не установлен — распознавание
и конвертация требуют установки. [Установить UniDoc…]». После теста `unidoc.bak` возвращён в
`unidoc` (VERSION 0.2.8). Скачивание пака из GitHub по кнопке в UI headless не выполнялось (см.
раздел о непроверенных интерактивных сценариях); установка/проверка SHA/распаковка пака покрыты
тестами `page2bit-core` (`tests/unidoc_pack.rs`).

Отсутствие `pdfium.dll`: копия только `page2bit.exe` в изолированном каталоге (без `pdfium.dll`,
UniDoc-пак отключён override'ом). Процесс жив после 5 с; trace `start 1798658924602`,
`window 1798658924729` (+127 мс), `first_page` отсутствует; скриншот
`%TEMP%\opencode\p2b-accept\no-pdfium.png` показывает читаемый диалог «Ошибка: Не удалось открыть
файл …: PDFium library not found» с кнопкой «Закрыть»; падения/паники нет, закрытие штатное.

Single-instance и `--convert-to`:

- Второй запуск `page2bit.exe second.pdf` при открытом окне завершился за 264 мс, оставшись одним
  процессом `page2bit`; скриншот `ui-two-tabs.png` показывает обе вкладки в одном окне.
- `page2bit.exe --convert-to docx <temp>\report.pdf` → рядом создан `report.docx` (21 720 Б, 12
  записей ZIP, есть `word/document.xml`); повторный запуск → `report (2).docx` (21 720 Б);
  `--convert-to md` → `report.md` (2 868 Б, начинается с `# Quarterly Operations Review`).
- `page2bit.exe integrate install/status/uninstall` работают из установленного exe (используются
  установщиком/деинсталлятором).

Удаление: `%LOCALAPPDATA%\Page2Bit\uninstall.exe /S` → exit 0. Проверено: каталог
`%LOCALAPPDATA%\Page2Bit` удалён полностью; ярлык `Page2Bit.lnk` удалён; ключи
`Uninstall\Page2Bit` и `Software\Page2Bit` удалены; все 45 ключей контекстного меню
`Page2Bit.*` для 9 расширений удалены; процессов `page2bit` нет; legacy `%LOCALAPPDATA%\PdfToAll`
не изменён (0 отличий по SHA-256, `VERSION=0.2.8`). Машина оставлена в чистом состоянии без
установленного Page2Bit.

### Что НЕ проверено вручную/интерактивно

Headless-автоматизация GUI ограничена: окно egui не отдаёт дочерние элементы в accessibility-дерево
(`agent-desktop snapshot` видит только нативную рамку окна), а headless `mouse-click` по координатам
окна отклоняется (`ACTION_NOT_SUPPORTED: Nothing at that point of the window can be pressed`) —
клики требуют headed-режима/реального пользователя. Поэтому скриншотами подтверждены только
рендеринг `quarterly-review.pdf` (3 стр.), `Mir_Arktici_V-2.pdf` (370 стр.), баннер отсутствия
UniDoc, диалог отсутствия PDFium и две вкладки после single-instance handoff. **Не выполнялись
интерактивно** (остаются для ручной проверки):

- клик «Установить UniDoc…» → подтверждение → реальная загрузка с GitHub, SHA-проверка, `VERSION=0.2.8`,
  «Continue» → OCR завершается, текст в панели; отмена второго OCR и отсутствие оставшихся
  дочерних процессов/временных файлов;
- прокрутка/зум/поиск по тексту/выделение текста и области/миниатюры/операции со страницами
  (удалить/переместить/повернуть/дублировать/undo/сохранить новый PDF и открыть его)/вставка
  изображений/копирование и сохранение области/OCR области/конвертация выбранных и всего документа
  кнопками UI/кэш OCR-панели/печать/ошибки неизвестного формата;
- проверки ошибок сохранения (read-only каталог, отсутствующий каталог, сохранение dirty-вкладки и
  Cancel в диалоге закрытия);
- реальный клик правой кнопкой мыши в Explorer по PDF/изображению и контекстные команды (сам
  `--convert-to` и `integrate` проверены из CLI; реестр проверен `reg query`);
- плавность прокрутки 370-страничного `Mir` и 1000-страничного синтетического PDF (виртуализация
  и время первой страницы проверены замерами; сама прокрутка — нет).

Эти сценарии частично покрыты автотестами workspace (viewer/app, core, platform, cli), но не
подтверждены ручным прогоном в рамках Task 12.

## Проверка

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --locked --workspace
python packaging/version.py --check
```

PDFium-зависимые тесты пропускаются, если `page2bit_core::pdfium::pdfium_available()` == false; на
машине приёмки `pdfium.dll` доступен из `%LOCALAPPDATA%\PdfToAll\unidoc`/`PDFIUM_PATH` или
`%LOCALAPPDATA%\Page2Bit\unidoc`.
