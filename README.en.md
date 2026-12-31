# Page2Bit

[![ci](https://github.com/vkust/Page2Bit/actions/workflows/ci.yml/badge.svg)](https://github.com/vkust/Page2Bit/actions/workflows/ci.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)

PDF & images → **DOCX · XLSX · PPTX · Markdown**, converted **on your machine**. No uploads, no accounts, no per-file limits.

*Русская версия: [README.md](README.md)*

The project exists because the PDF-to-Office space is either closed (Adobe, ABBYY, Wondershare) or
cloud-only (Smallpdf, iLovePDF, ConvertAPI) — and cloud means your contracts, medical records and
financial statements leave your laptop. Even the strongest open-source PDF app, Stirling-PDF, is a
server product: your document still travels.

**Native Page2Bit and single engine UniDoc (31.12.2026):** the whole product UI is the native Rust viewer
**Page2Bit** (`page2bit.exe`, `egui/eframe` + PDFium, with no WebView2/Tauri/Chromium/Node.js).
Parsing/OCR uses only our Rust **UniDoc** engine (`unidoc-engine`, `pdftoall-document/1` JSON); third-party
`docling`/`marker` and the engine pack were removed, `auto` always selects UniDoc. Page2Bit downloads the
UniDoc package (~43 MB, pinned SHA-256; currently UniDoc 0.2.8) only on an explicit user action into
`%LOCALAPPDATA%\Page2Bit\unidoc` (an existing pack in `%LOCALAPPDATA%\PdfToAll\unidoc` is migrated on first
launch). Python (`python`/`pdftoall`, `pdftoall-api`) remains the compatible CLI/API and reference
DOCX/XLSX/PPTX/MD renderers; the Rust port (`crates/page2bit-*`) carries the core, renderers, CLI/API and the
Page2Bit viewer. Design/plan: `docs/superpowers/specs/2026-12-27-single-engine-quality-design.md`,
`docs/superpowers/plans/2026-12-27-*.md`.

**Status:** v0.2.0 — native Page2Bit viewer (Windows 10/11 x64) and the compatible Python CLI/API; single
UniDoc 0.2.8 engine; the old Tauri/WebView2 shell is removed and the release workflow builds
`Page2Bit_0.2.0_x64-setup.exe` and `Page2Bit-0.2.0-windows-x64.zip`. In v0.2.0 the repository was renamed to
Page2Bit, the Rust-port branch was merged into `main`, and Ctrl+C copying of selected text was fixed.
Versions 0.1.36–0.1.43 improved
DOCX/OCR quality: OCR scan backgrounds preserve the blue stamp, handwritten signatures and horizontal rules
(including those crossing text) as a transparent behindDoc layer behind editable text in flow and layout DOCX;
flow DOCX anchors lines to the source baseline and leading, uses real PDF word x-positions (uneven
justification gaps, compressed spaces, nested indents), super/subscript shifts, anchored image blocks for
stacked inline formulas (fractions, radicals) and explicit tab-stop positions; digital PDF lines are grouped
by glyph origin baseline (tightly spaced lines and sidebars no longer merge, scripts stay on their line) and
sparse two-column pages split at their gutter; OCR lists keep separate bullet items with markers and indents,
bold numbered section lines become headings, OCR tables get a uniform cell/table font size and measured line
pitch so rows are not clipped, and common OCR mistakes are corrected. DOCX defaults to layout-faithful output
driven by PDF coordinates, while the editable flow mode (`--docx-mode flow`) anchors lines to the source
baseline and leading. Inputs include PDF and images (PNG, JPEG, WebP, BMP, TIFF, GIF): each image becomes an
A4 page (landscape/portrait by orientation); native embeds the original picture in DOCX/PPTX/XLSX “Документ”,
while UniDoc OCRs its text; multipage TIFF produces several pages. Markdown (`.md`) output is supported with
headings, paragraphs, lists, inline formatting, tables (GFM pipe tables and HTML tables with rowspan/colspan,
fills, widths and alignment), data-URI embedded images, centred headings/paragraphs and page breaks. PPTX
tables preserve merges, borders, multiline cells and rotated headers; long tables (>16 rows) continue on new
slides with a repeated header, and lines of one paragraph/heading are grouped into a single editable text box.
UniDoc is the only product parser/OCR engine; `auto` always selects it (`native` stays as a hidden
diagnostic/test parser). The CLI supports batch mode (files/directories) and `pdftoall serve` (local HTTP API
for CLI/API compatibility, included in Windows/Linux builds); the API has background jobs with progress and
cancellation. Packages include `THIRD_PARTY_LICENSES.txt` and `LICENSE`; the version comes from one source
(`packaging/version.py`).

```bash
# for the CLI, install the UniDoc binary and models first (Page2Bit installs the pack on demand)
pip install -e .[dev]
pdftoall convert report.pdf -o out/            # -> report.docx, report.pptx, report.xlsx, report.md
pdftoall convert report.pdf -f md -o out/      # Markdown only (report.md)
pdftoall convert photo.png scan.jpg -o out/    # images: DOCX/PPTX/XLSX/MD with the picture
pdftoall convert report.pdf --docx-mode flow -o out/  # linear editable DOCX with Word styles
pdftoall convert scan.pdf -e auto -o out/      # auto always selects UniDoc (digital PDF, scan, image)
pdftoall convert a.pdf b.pdf folder/ -o out/ --progress  # batch mode (directories recursively)
pdftoall serve --port 8765                     # local HTTP API (CLI/API compatibility)
pdftoall info report.pdf                       # scanned? how many tables? which engine?
pdftoall engines                               # what is installed
```

## Install from releases

Prebuilt artifacts live in [Releases](https://github.com/vkust/Page2Bit/releases); the binary is
self-contained, no Python required.

```bash
# Debian / Ubuntu
sudo dpkg -i pdftoall_0.2.0_amd64.deb

# Fedora / RHEL / openSUSE
sudo rpm -i pdftoall-0.2.0-1.x86_64.rpm

# any Linux without a package manager
tar -xzf pdftoall-0.2.0-linux-x86_64.tar.gz && ./pdftoall/pdftoall --version
```

Windows: unzip `pdftoall-0.2.0-windows-x64.zip` and run `pdftoall.exe` — no installation step (includes
`pdftoall.exe serve` for the local API and `THIRD_PARTY_LICENSES.txt`). Native Page2Bit viewer: the
`Page2Bit_0.2.0_x64-setup.exe` per-user NSIS installer (no admin rights) and the portable
`Page2Bit-0.2.0-windows-x64.zip` (`page2bit.exe`, `pdfium.dll`, `LICENSE`, `THIRD_PARTY_LICENSES.txt`).
Builds are not code-signed yet: expect a SmartScreen prompt and an rpm GPG warning.
Checksums are published as `SHA256SUMS.txt` next to the files.

Size (Rust build): Linux packages `~4 MB`, Windows zip `~6 MB`; Page2Bit NSIS `~10 MB` / portable zip `~15 MB`
(`page2bit.exe` ~36 MB + `pdfium.dll` 7.4 MB). Python packages include the local API (`pdftoall serve`),
renderers, `THIRD_PARTY_LICENSES.txt` and `LICENSE`; Page2Bit downloads the UniDoc package (~43 MB) on explicit
user action.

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
returns a clear error (Page2Bit downloads the pack on explicit user action). Explicit `native` embeds the
picture without OCR.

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
crates/
  page2bit-render/   Document model and DOCX/XLSX/PPTX/MD renderers (Rust)
  page2bit-core/     conversion, UniDoc adapter/pack, PDFium, PageSet, image pages
  page2bit-api/      local HTTP API (compatible endpoints/status codes)
  page2bit-cli/      CLI `pdftoall`/`page2bit` (compatible binaries)
  page2bit-platform/ processes, single-instance IPC, printing, Windows context menu
  page2bit-viewer/   egui Page2Bit viewer (product binary `page2bit`)
src/pdftoall/
  model.py        Document/Page/Block/Table — the intermediate representation
  ingest.py       native engine: pdfplumber -> model (lines, blocks, headings, bullets, tables)
  image_input.py  PNG/JPEG/WebP/BMP/TIFF/GIF -> native image pages or temporary PDF for OCR/LibreOffice
  engines.py      registry (diagnostic native + UniDoc), UniDoc JSON adapter
  convert.py      one-call facade + LibreOffice fallback path
  render/         docx.py (layout + flow), docx_layout.py, pptx.py, xlsx.py, markdown.py
  api.py          local FastAPI HTTP API (127.0.0.1) for CLI/API compatibility
  cli.py          `pdftoall` command
packaging/
  build-page2bit.ps1, page2bit.nsi   native Page2Bit build (release build, NSIS + zip)
```

## Engines

| Engine | Install | License | Use when |
|---|---|---|---|
| **UniDoc (Rust)** | Page2Bit downloads the package (~43 MB, pinned SHA-256) on explicit user action; CLI uses `UNIDOC_ENGINE_BIN` + models | MIT | **only product engine**: digital PDFs, multi-column documents, scans, images, tables, background/formulas; `auto` always selects it |
| native (pdfplumber) | included in the Python package | MIT | hidden diagnostics/unit tests; explicit `--engine native`, not selectable in the UI |
| `--engine auto` | — | — | always UniDoc; missing binary gives a clear `EngineError` with install guidance |
| LibreOffice | LibreOffice (`soffice`) and/or apt + unoserver | MPL-2.0 | **experimental** (own CI job): layout-preserving path, `--libreoffice` — see `docs/libreoffice.md` |

Deliberately **not** used: PyMuPDF (AGPL-3.0) — see `docs/licensing.md` before adding it.

## Local HTTP API (CLI/API compatibility)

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
powershell -File packaging\build-page2bit.ps1 -Version 0.2.0
# -> dist\page2bit\Page2Bit_0.2.0_x64-setup.exe  (NSIS, installs into %LOCALAPPDATA%\Page2Bit)
# -> dist\page2bit\Page2Bit-0.2.0-windows-x64.zip (portable: page2bit.exe, pdfium.dll, LICENSE, THIRD_PARTY_LICENSES.txt)
```

Requirements: Windows 10/11 x64; Node.js/WebView2/Tauri are not needed (Rust and NSIS are only
required to build). Architecture, coordinate contract, install/uninstall, context menu, v1
limitations, performance numbers and Windows acceptance evidence are in
[docs/page2bit.md](docs/page2bit.md).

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

- code, tests and documentation: **~10 MB**
- `pip install -e .[dev]`: **172 MB** (venv, incl. FastAPI)
- LibreOffice bridge: **186 MB download / ~765 MB installed**
- UniDoc package (downloaded by Page2Bit on explicit user action): **~43 MB** (models included)
- native Page2Bit: `page2bit.exe` **~36 MB** (release) + `pdfium.dll` **7.4 MB**; built with the Rust toolchain + NSIS (no Node/Tauri/WebView2)

Page2Bit installer: **~10 MB** (NSIS, `pdfium.dll` inside), portable zip **~15 MB**; UniDoc (**~43 MB**) is downloaded on explicit user action. The optional LibreOffice bridge needs its own files (~1.5 GB).

## Roadmap

- [x] native engine + three renderers + CLI + local API + tests
- [x] `--engine auto`: `detect()` selects native / docling (2+ columns) / marker (scans); with the UniDoc package installed — `unidoc` for simple digital PDFs and as fallback (forms → native, no auto-downloads)
- [x] quality/speed benchmark on a reproducible corpus (`benchmarks/corpus`, `docs/benchmark.md`)
- [x] native Page2Bit viewer (Rust/egui + PDFium): view/organize PDFs/scans/images, three selection types,
  UniDoc OCR, DOCX/XLSX/PPTX/MD export, Windows context menu, NSIS + portable zip; the old Tauri/WebView2
  shell is removed and the release switched to `packaging/build-page2bit.ps1`
- [x] raster image extraction and placement (native → DOCX/PPTX)
- [x] vector graphics: native renders clusters of vector objects (charts/diagrams) to PNG → DOCX/PPTX
- [x] public PDF corpus (`benchmarks/public_corpus.json`, fetcher, `docs/public_benchmark.md`)
- [x] extended auto-routing rules based on the public corpus (vertical-gutter column detector)
- [x] LibreOffice comparison on the public corpus (`docs/libreoffice_benchmark.md`, direct `soffice --infilter` fallback)
- [x] Stirling-PDF comparison on the public corpus (`docs/stirling_benchmark.md`, API `/api/v1/convert/pdf/word`)
- [x] release on native Page2Bit (NSIS + portable zip, CI dependency-graph guard without WebView2/Tauri)
- [x] UniDoc 0.2.8 OCR package downloaded by Page2Bit on explicit user action, offline afterwards
- [x] OCR quality across languages and scan types (en/ru/fr/es, `docs/ocr_benchmark.md`)
- [x] degraded scans: skew/noise/JPEG en/ru/fr/es (`docs/dirty_scan_benchmark.md`)
- [x] real public scans from Wikimedia Commons (`docs/real_scan_benchmark.md`, `benchmarks/real_scan_corpus.json`)
- [x] camera scans: perspective/shadows en/ru/fr/es (`docs/camera_scan_benchmark.md`)
- [x] handwritten text with reference transcription: Gettysburg Address (`docs/handwriting_benchmark.md`)
- [x] UniDoc (Rust) engine: separate package (~41 MB) and `auto` participation (simple digital PDFs, fallback for columns/scans/images; forms → `native`)
- [ ] signed builds (Authenticode/GPG), macOS dmg, arm64

## License

MIT. See `docs/licensing.md` for the third-party license matrix.
