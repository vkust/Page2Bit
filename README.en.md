# PdfToAll

[![ci](https://github.com/vkust/PdfToAll/actions/workflows/ci.yml/badge.svg)](https://github.com/vkust/PdfToAll/actions/workflows/ci.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)

PDF & images → **DOCX · XLSX · PPTX · Markdown**, converted **on your machine**. No uploads, no accounts, no per-file limits.

*Русская версия: [README.md](README.md)*

The project exists because the PDF-to-Office space is either closed (Adobe, ABBYY, Wondershare) or
cloud-only (Smallpdf, iLovePDF, ConvertAPI) — and cloud means your contracts, medical records and
financial statements leave your laptop. Even the strongest open-source PDF app, Stirling-PDF, is a
server product: your document still travels.

**Single engine (27.12.2026):** product parsing/OCR now uses only our Rust **UniDoc** engine
(`unidoc-engine`, `pdftoall-document/1` JSON). Third-party `docling`/`marker` and the engine pack were
removed; `auto` always selects UniDoc. The desktop app checks and downloads the UniDoc package (~41 MB,
pinned SHA-256; currently UniDoc 0.2.8) on first launch into `%LOCALAPPDATA%\PdfToAll\unidoc`; the UI keeps only files,
formats, DOCX mode and preview (bootstrap shows only during download/error). The desktop API sidecar is a
Rust binary (`crates/pdftoall`: local API, jobs, DOCX/XLSX/PPTX/MD renderers, CLI); Rust UniDoc parses
PDFs/scans/images into JSON (the Python implementation stays as the reference while the port is in progress).
The 27.12.2026 work also fixes vector background blobs and exact formula blocks (`aerodynamics04.pdf`),
page-orientation/table-skew OCR (`plan.pdf`) and large multi-column routing (`Mir_Arktici_V-2.pdf`).
Design/plan: `docs/superpowers/specs/2026-12-27-single-engine-quality-design.md`,
`docs/superpowers/plans/2026-12-27-*.md`.

**Status:** v0.1.43 — product parsing/OCR uses only UniDoc with automatic installation of the pinned UniDoc 0.2.8 (see the block above); OCR scan backgrounds preserve the blue stamp, handwritten signatures and horizontal rules (including those crossing text) as a transparent behindDoc layer behind editable text in flow and layout DOCX; the flow DOCX preview honours character tracking and explicit tab-stop positions (headings and columns on `plan.pdf` p.1 match Word); flow DOCX anchors stacked inline formulas (fractions, radicals) into their source line without splitting the sentence, OCR lists keep separate bullet items with markers and indents, bold numbered section lines become headings, OCR tables get a uniform cell/table font size and measured line pitch so rows are not clipped, and common OCR mistakes are corrected; scan OCR no longer captures blue stamps/signatures or justified line fragments, tables are cleaned and aligned, OCR font sizes are closer to the source, flow DOCX avoids letter collisions, and the footer shows the live API version; digital PDF lines are grouped by glyph origin baseline (tightly spaced lines and sidebars no longer merge, super/subscripts stay on their line) and sparse two-column pages split at their gutter; DOCX defaults to layout-faithful output driven by PDF coordinates, while the editable
flow mode (`--docx-mode flow`) anchors lines to the source baseline and leading. Version 0.1.36 uses real
PDF word x-positions in flow DOCX: uneven justification gaps, compressed spaces and nested indents are
reproduced per word, superscript/subscript shifts are preserved, blocks with variable line pitch are split
into per-line paragraphs, table cells get exact horizontal/vertical offsets, and simple background
horizontal rules (e.g. the imprint lines on page 2) become native paragraph borders instead of a picture.
Flow/layout preview classification is fixed (flow DOCX with VML furniture falls back to docx-preview), and
`benchmarks/docx_audit.py` adds a Word-COM/pixel audit. Inputs include
images (PNG, JPEG, WebP, BMP, TIFF, GIF): each image becomes an A4 page (landscape/portrait by orientation);
native embeds the original picture in DOCX/PPTX/XLSX “Документ”, while UniDoc OCRs its text; multipage TIFF produces several pages. Markdown (`.md`) output is supported with
structure and formatting preserved: headings, paragraphs, bullet/ordered/lettered lists, inline formatting
(bold, italic, underline, colour, monospace code), tables (GFM pipe tables for simple grids and HTML tables
with rowspan/colspan, fills, column widths and alignment for complex ones), embedded images (data URIs in one
self-contained file), centred headings/paragraphs and page breaks; the desktop shell has its own Markdown
preview. The desktop preview matches the produced
files: source images render in the left pane, the printable XLSX “Документ” sheet reproduces the whole
document (tables, merges, fills, signatures, embedded pictures), OCR paragraphs and inline bold/italic runs
render as in the editable DOCX; sheet order is “Документ”, tables, `Index`; PPTX is rendered by a visual
offline preview (slides with text, pictures and tables including merges, borders and vertical headers)
instead of a text list. PPTX tables preserve merges, borders, multiline cells and rotated headers; long
tables (>16 rows) continue on new slides with a repeated header, and lines of one paragraph/heading are
grouped into a single editable text box (soft line breaks inside the paragraph) instead of a separate box per
line. Historically 0.1.35–0.1.36 updated OCR engines via engine pack 1.0.13; since 27.12.2026 only UniDoc remains (see the block above). Version 0.1.35 makes flow-DOCX geometrically faithful: lines follow the PDF baseline and leading (no vertical drift), list markers are not duplicated, centred headings are not shifted, tables honour the source x (tblInd includes the first cell's left padding), rotated headers and page headers/footers stay in place; UniDoc 0.2.2 uses loose glyph bounds, line baselines, multi-line rotated headers and accurate cell alignment. Version 0.1.34 fixed the OCR engine remove/update button staying disabled after an install or removal (until reload) and duplicate table graphics from the flow-DOCX background layer: table regions are erased from the layer while decorations outside tables are kept. The native pipeline works
end to end and is covered by tests; XLSX numbers, PPTX geometry, lists, headers/footers and broken-PDF errors
are fixed. Formatting detection is improved: paragraphs with first-line indents and justification, inline
bold/italic runs, semantic heading levels (chapters/subsections), lettered and numbered lists with restarted
numbering, dot-leader TOCs, rotated table headers (vertical text in DOCX/XLSX and their previews), filtering of
white background rectangles (phantom tables/images), and keeping text over background shape layers. Neural
UniDoc is the only product parser/OCR engine; `auto` always selects it (`native` stays as a hidden diagnostic/test parser). The CLI supports batch mode
(files/directories) and `pdftoall serve` (the local API is included in Windows/Linux builds); the API has
background jobs with progress and cancellation. Tauri 2 desktop shell (`desktop/`): drag & drop, batch queue,
PDF/image/DOCX/XLSX/PPTX preview (layout-DOCX, XLSX and PPTX use custom offline renderers), NSIS and MSI installers; the API
sidecar is bundled and started/stopped automatically by the app. On first launch the status shows “Запускаем
локальный API…” instead of a false error, and sidecar diagnostics are written to
`%LOCALAPPDATA%\PdfToAll\logs\api.log` / `api-server.log`; if port 8765 is busy in another app, the local API
automatically picks a free port 8766–8799 and the UI follows it. Packages include `THIRD_PARTY_LICENSES.txt` and
`LICENSE`; the version comes from one source (`packaging/version.py`).

```bash
# for the CLI without the desktop app, install UniDoc first
# (the desktop app downloads it automatically on first launch)
pip install -e .[dev]
pdftoall convert report.pdf -o out/            # -> report.docx, report.pptx, report.xlsx, report.md
pdftoall convert report.pdf -f md -o out/      # Markdown only (report.md)
pdftoall convert photo.png scan.jpg -o out/    # images: DOCX/PPTX/XLSX/MD with the picture
pdftoall convert report.pdf --docx-mode flow -o out/  # linear editable DOCX with Word styles
pdftoall convert scan.pdf -e auto -o out/      # auto always selects UniDoc (digital PDF, scan, image)
pdftoall convert a.pdf b.pdf folder/ -o out/ --progress  # batch mode (directories recursively)
pdftoall serve --port 8765                     # local API for the desktop shell
pdftoall info report.pdf                       # scanned? how many tables? which engine?
pdftoall engines                               # what is installed
```

## Install from releases

Prebuilt artifacts live in [Releases](https://github.com/vkust/PdfToAll/releases); the binary is
self-contained, no Python required.

```bash
# Debian / Ubuntu
sudo dpkg -i pdftoall_0.1.43_amd64.deb

# Fedora / RHEL / openSUSE
sudo rpm -i pdftoall-0.1.43-1.x86_64.rpm

# any Linux without a package manager
tar -xzf pdftoall-0.1.43-linux-x86_64.tar.gz && ./pdftoall/pdftoall --version
```

Windows: unzip `pdftoall-0.1.43-windows-x64.zip` and run `pdftoall.exe` — no installation step (includes
`pdftoall.exe serve` for the local API and `THIRD_PARTY_LICENSES.txt`). Desktop shell: `PdfToAll_0.1.43_x64-setup.exe`
(NSIS) and `PdfToAll_0.1.43_x64_en-US.msi` are self-contained — the API sidecar (`pdftoall-api.exe`) is bundled and
started by the app when port 8765 is free; an external API (`pdftoall serve --port 8765` or
`uvicorn pdftoall.api:app --port 8765`) is also supported.
Builds are not code-signed yet: expect a SmartScreen prompt and an rpm GPG warning.
Checksums are published as `SHA256SUMS.txt` next to the files.

Size (Rust build): Linux packages `~4 MB`, Windows zip `~6 MB`, desktop installers (with Rust API sidecar) NSIS `~9 MB` / MSI `~13 MB`.
Includes the local API (`pdftoall serve`), renderers, `THIRD_PARTY_LICENSES.txt` and `LICENSE`; the desktop app downloads the UniDoc package (~41 MB) automatically on first launch.

## What it actually does

| Output | What you get |
|---|---|
| DOCX | **Layout-faithful by default**: page size/orientation from the PDF; text as editable Word paragraphs inside positioned text boxes (font, size, weight, italic, colour, justified lines); native floating tables with coordinates, cell widths/heights, fills, borders, merges and alignment; pictures and vector charts anchored at their bbox; form rules, banners and underlines as a background vector layer; headers/footers/page numbers kept in place. `--docx-mode flow` gives the classic linear DOCX with Word styles (`Heading 1..4`, `List Bullet`, `List Number`, `Table Grid`) |
| PPTX | One slide per PDF page, **geometry preserved** (blocks and individual lines keep PDF positions), fonts/sizes/colours from native, one editable text block per paragraph/heading (soft line breaks inside the paragraph), native tables with merges/borders/fills/widths/alignment, multiline cells and rotated headers; long tables (>16 rows) continue on new slides with a repeated header; vector form layer behind content |
| XLSX | One worksheet per detected table, styled header, cell fills/fonts/colours/alignment from the PDF (native), numbers stored as numbers, plus an index sheet; the “Документ” sheet prints the whole document and embeds images |
| MD | Markdown (`.md`): `#…######` headings by level (centred/right via HTML `align`), paragraphs, lists (`-`, `1.`, lettered markers kept), bold/italic/underline/colour/monospace code, GFM pipe tables for simple grids and HTML tables for complex ones (`rowspan`/`colspan`, fills, column widths, alignment, multiline cells), data-URI embedded images (one self-contained file), page breaks `<div class="md-page-break">`, Markdown escaping |

**Image inputs:** PNG, JPEG, WebP, BMP, TIFF (including multipage) and GIF. Native keeps the original
PNG/JPEG bytes and embeds the picture in DOCX (layout/flow) and PPTX centred on an A4 page (landscape for wide
images, portrait for tall ones), as well as in XLSX “Документ”; EXIF rotation is applied. With `engine=auto`
UniDoc parses the original image file directly and makes the text editable; if UniDoc is not installed, auto
returns a clear error (the desktop app downloads it automatically). Explicit `native` embeds the picture
without OCR.

UniDoc extracts raster images and renders vector graphic clusters; display formulas in digital PDFs are
preserved as exact image blocks (fractions, radicals, scripts), and vector lines/fills are drawn as thin
exact background strokes. Everything is placed in DOCX/PPTX (XLSX gets a note in the index). For scanned (OCR) pages a blue stamp, handwritten signatures and long horizontal rules (signature lines, the thick rule under the header) are kept as a transparent background layer behind editable text in flow and layout DOCX; table regions are excluded. Layout
limitations: scans use a fallback font (Arial) and bbox-estimated size; occasional OCR artifacts `|`/`[`
at cell borders remain; stacked inline formulas (fractions, radicals) are anchored as exact images at their source coordinates in flow DOCX while surrounding text stays editable; simple inline superscripts remain text; use
`--docx-mode flow` for free reflow. See `docs/layout_fidelity.md` and
`docs/superpowers/specs/2026-12-27-single-engine-quality-design.md`. The experimental LibreOffice bridge
(`--libreoffice`) remains a close-to-PDF path at the cost of editability, see `docs/libreoffice.md`.

## Architecture

```
PDF/image ──▶ UniDoc (Rust) ──▶ pdftoall-document/1 JSON ──▶ Document ──▶ Renderers (Rust port; Python reference) ──▶ .docx/.pptx/.xlsx/.md
```

The model is the product's contract; renderers consume `Document` identically for digital PDFs, scans and
images. UniDoc is the only product parser/OCR engine; `native` (pdfplumber) stays a hidden diagnostic/test parser.

```
src/pdftoall/
  model.py        Document/Page/Block/Table — the intermediate representation
  ingest.py       native engine: pdfplumber -> model (lines, blocks, headings, bullets, tables)
  image_input.py  PNG/JPEG/WebP/BMP/TIFF/GIF -> native image pages or temporary PDF for OCR/LibreOffice
  engines.py      registry (diagnostic native + UniDoc), UniDoc JSON adapter and auto-install helpers
  convert.py      one-call facade + LibreOffice fallback path
  render/         docx.py (layout + flow), docx_layout.py, pptx.py, xlsx.py, markdown.py
  api.py          local FastAPI service (127.0.0.1) — the bridge for a Tauri/Electron UI
  cli.py          `pdftoall` command
```

## Engines

| Engine | Install | License | Use when |
|---|---|---|---|
| **UniDoc (Rust)** | desktop app downloads ~41 MB automatically (pinned SHA-256); CLI uses `UNIDOC_ENGINE_BIN` + models | MIT | **only product engine**: digital PDFs, multi-column documents, scans, images, tables, background/formulas; `auto` always selects it |
| native (pdfplumber) | included in the Python package | MIT | hidden diagnostics/unit tests; explicit `--engine native`, not selectable in the UI |
| `--engine auto` | — | — | always UniDoc; missing binary gives a clear `EngineError` with install guidance |
| LibreOffice | LibreOffice (`soffice`) and/or apt + unoserver | MPL-2.0 | **experimental** (own CI job): layout-preserving path, `--libreoffice` — see `docs/libreoffice.md` |

Deliberately **not** used: PyMuPDF (AGPL-3.0) — see `docs/licensing.md` before adding it.

## API (for the desktop shell)

```bash
pdftoall serve --port 8765
# single file: synchronous /convert (runs off the event loop, temp dir cleaned after response)
curl -F file=@report.pdf -F formats=docx,pptx -F docx_mode=flow http://127.0.0.1:8765/convert -o out.zip
# jobs: batch upload, progress, cancel and zip result
curl -F files=@a.pdf -F files=@b.pdf -F formats=docx,pptx http://127.0.0.1:8765/jobs
curl http://127.0.0.1:8765/jobs                     # list jobs
curl http://127.0.0.1:8765/jobs/<id>                # status: progress, stage, status, download_url
curl -X POST http://127.0.0.1:8765/jobs/<id>/cancel
curl http://127.0.0.1:8765/jobs/<id>/result -o out.zip
curl -X DELETE http://127.0.0.1:8765/jobs/<id>      # delete job and its temp files
```

Jobs are process-local in memory: run the local service with one worker (uvicorn default).
Cancellation is cooperative — checked between parse/render stages and between batch files.

## Page2Bit — native PDF viewer (Rust/egui)

**Page2Bit** is the new native viewer (Windows 10/11 x64): a single Rust binary `page2bit.exe` with
an `egui/eframe` UI and PDFium (`pdfium.dll` next to the exe), with no WebView2, Tauri, Chromium or
Node.js.

- Views PDFs, scans and images (PNG/JPEG/WebP/BMP/TIFF/GIF): thumbnails, zoom, rotation, text layer
  and search; three selection types — pages, rectangular region, text.
- Page organization (delete, move, rotate, duplicate, insert files/images, undo/redo) and saving to
  a new PDF; export of selected pages, regions (PNG/JPEG) and text.
- UniDoc OCR (selected pages or the whole document), per-tab OCR cache, export to
  DOCX/XLSX/PPTX/Markdown; Windows context menu “Открыть в Page2Bit” and “Конвертировать в
  DOCX/XLSX/PPTX/MD”; single-instance (a second launch hands the file to the open window).
- The UniDoc pack (~43 MB) is downloaded only on an explicit user action into
  `%LOCALAPPDATA%\Page2Bit\unidoc`; on first launch an existing pack in
  `%LOCALAPPDATA%\PdfToAll\unidoc` is migrated automatically without modifying the old directory.
  Without the pack PDFs still open and render — PDFium is bundled with the app.
- Per-user NSIS installer (no admin rights, `%LOCALAPPDATA%\Page2Bit`, Start Menu shortcut,
  uninstall key, context menu) and a portable zip of 4 files; `pdfium.dll` (UniDoc 0.2.8) is
  bundled and licenses are in `THIRD_PARTY_LICENSES.txt`.

```powershell
powershell -File packaging\build-page2bit.ps1 -Version 0.1.43
# -> dist\page2bit\Page2Bit_0.1.43_x64-setup.exe  (NSIS, installs into %LOCALAPPDATA%\Page2Bit)
# -> dist\page2bit\Page2Bit-0.1.43-windows-x64.zip (portable: page2bit.exe, pdfium.dll, LICENSE, THIRD_PARTY_LICENSES.txt)
```

Requirements: Windows 10/11 x64; Node.js/WebView2/Tauri are not needed (Rust and NSIS are only
required to build). Architecture, coordinate contract, install/uninstall, context menu, v1
limitations, performance numbers and Windows acceptance evidence are in
[docs/page2bit.md](docs/page2bit.md). The old Tauri shell (section below) remains until Task 13.

## Desktop shell (Tauri 2)

> **Deprecated:** superseded by the native [Page2Bit](docs/page2bit.md) viewer (section above); the
> `desktop/` shell and WebView2/Tauri dependencies are removed in Task 13.

![PdfToAll Desktop](docs/desktop.png)

`desktop/` contains a Tauri 2 window with a static offline frontend (`desktop/web`): PDF/image drag & drop,
batch queue, format and DOCX-mode selection, progress/cancel via `/jobs`, source PDF/image preview (pdf.js)
and result preview (DOCX layout renderer + docx-preview for flow, XLSX OOXML style renderer with SheetJS
fallback, visual PPTX slide renderer, offline `markdown-preview.js`), saving via the native Windows dialog.
There is no engine selector and no manual engine-install buttons.
The installer bundles the Rust API sidecar (`crates/pdftoall`, binary `pdftoall-api`); on first launch the app checks
`%LOCALAPPDATA%\PdfToAll\unidoc` and automatically downloads/updates the UniDoc package (~41 MB, pinned
SHA-256) with a small status message; on network failure a Retry button appears. Everything works offline
afterwards; the NSIS uninstaller removes `unidoc` and the legacy `engines` folder. `auto` and the UI always
use UniDoc; `native` remains an explicit CLI/API diagnostic only.

```bash
cd desktop
npm install
npm run build     # NSIS + MSI in desktop/src-tauri/target/release/bundle/
```

Requirements (Rust, WebView2, running API) are in `desktop/README.md`.

## Benchmarks

- `docs/benchmark.md` — reproducible synthetic corpus (7 PDFs with expected text/tables): text F1,
  word order, table recall and engine timings.
- `docs/public_benchmark.md` — real public PDFs (`benchmarks/public_corpus.json`: arXiv papers,
  IRS Form W-9, UN documents in English and Russian, derived Russian scan). PDFs are not committed:
  `python benchmarks/fetch_public_corpus.py` downloads and verifies SHA-256, then
  `python benchmarks/run_public_benchmark.py` builds the native/docling/marker and auto-routing report.
  Add `--engines native,libreoffice` for the LibreOffice comparison (requires `unoconvert`).
- `docs/ocr_benchmark.md` — OCR quality on derived UDHR scans in four languages (en/ru/fr/es):
  `benchmarks/ocr_corpus.json`, per-document OCR language (`ocr_lang` → `PDFTOALL_OCR_LANG` for docling),
  native/docling/marker comparison by text F1 and word order.
- `docs/ocr_quality.md` — OCR quality investigation: error analysis for docling/marker across all corpora,
  benchmark `--check`/`quality_gate`, `tests/test_ocr_quality.py`, and the forward plan (Surya VLM, OCR
  languages, preprocessing, model packaging).
- `docs/dirty_scan_benchmark.md` — OCR on degraded UDHR scans (skew, blur, noise, JPEG artifacts):
  `benchmarks/dirty_corpus.json` and `degrade` options in `fetch_public_corpus.py`.
- `docs/libreoffice_benchmark.md` — native vs LibreOffice comparison on the public corpus:
  `benchmarks/libreoffice_results.json`; the bridge uses `unoconvert` or direct `soffice --headless --infilter`.
- `docs/stirling_benchmark.md` — native vs Stirling-PDF (API `/api/v1/convert/pdf/word`) on the public corpus:
  `benchmarks/stirling_results.json`; run with `--engines native,stirling` (`STIRLING_URL`).
- `docs/real_scan_benchmark.md` — OCR on real public scans from Wikimedia Commons (public domain):
  `benchmarks/real_scan_corpus.json`, with no synthetic degradation and no reference transcription (chars/time).
- `docs/camera_scan_benchmark.md` — camera-degraded UDHR scans en/ru/fr/es with perspective and shadows:
  `benchmarks/camera_corpus.json`, `perspective`/`shadow` options in `fetch_public_corpus.py`.
- `docs/handwriting_benchmark.md` - handwritten Gettysburg Address (Bliss copy, Wikimedia Commons, public domain)
- `docs/layout_fidelity.md` - layout-faithful DOCX (layout mode): architecture (VML text boxes, floating tables,
  anchored pictures, background vector layer, PDF text-layer enrichment), LibreOffice visual comparison
  measurements and limitations; `--docx-mode flow` / `docx_mode=flow` for linear output.
  with reference transcription (`benchmarks/handwriting_corpus.json`, `benchmarks/gettysburg_address.txt`).

## Disk footprint

Measured on this repo's test machine (`docs/footprint.md` has the breakdown):

- code, tests and vendored UI libraries (pdf.js/docx-preview/SheetJS): **~10 MB**
- `pip install -e .[dev]`: **172 MB** (venv, incl. FastAPI)
- LibreOffice bridge: **186 MB download / ~765 MB installed**
- UniDoc package (auto-downloaded): **~41 MB** (plus models inside the package)
- desktop shell (Tauri + Rust toolchain): **~2.5 GB** build-only

Shipping a desktop build: the core installer is ~48 MB; UniDoc (~41 MB) is downloaded on first launch. The optional LibreOffice bridge needs its own files (~1.5 GB).

## Roadmap

- [x] native engine + three renderers + CLI + local API + tests
- [x] `--engine auto`: `detect()` selects native / docling (2+ columns) / marker (scans); with the UniDoc package installed — `unidoc` for simple digital PDFs and as fallback (forms → native, no auto-downloads)
- [x] quality/speed benchmark on a reproducible corpus (`benchmarks/corpus`, `docs/benchmark.md`)
- [x] Tauri 2 desktop shell (drag & drop, batch mode, previews, NSIS/MSI)
- [x] raster image extraction and placement (native/docling → DOCX/PPTX)
- [x] vector graphics: native renders clusters of vector objects (charts/diagrams) to PNG → DOCX/PPTX
- [x] public PDF corpus (`benchmarks/public_corpus.json`, fetcher, `docs/public_benchmark.md`)
- [x] extended auto-routing rules based on the public corpus (vertical-gutter column detector)
- [x] LibreOffice comparison on the public corpus (`docs/libreoffice_benchmark.md`, direct `soffice --infilter` fallback)
- [x] Stirling-PDF comparison on the public corpus (`docs/stirling_benchmark.md`, API `/api/v1/convert/pdf/word`)
- [x] API sidecar inside the Tauri installer (the app starts `pdftoall-api.exe serve` and stops it on exit)
- [x] OCR engine pack (docling + marker + models) installable from the app, offline afterwards
- [x] OCR quality across languages and scan types (en/ru/fr/es, `docs/ocr_benchmark.md`)
- [x] degraded scans: skew/noise/JPEG en/ru/fr/es (`docs/dirty_scan_benchmark.md`)
- [x] real public scans from Wikimedia Commons (`docs/real_scan_benchmark.md`, `benchmarks/real_scan_corpus.json`)
- [x] camera scans: perspective/shadows en/ru/fr/es (`docs/camera_scan_benchmark.md`)
- [x] handwritten text with reference transcription: Gettysburg Address (`docs/handwriting_benchmark.md`)
- [x] UniDoc (Rust) engine: separate package (~41 MB) and `auto` participation (simple digital PDFs, fallback for columns/scans/images; forms → `native`)
- [ ] signed builds (Authenticode/GPG), macOS dmg, arm64

## License

MIT. See `docs/licensing.md` for the third-party license matrix.
