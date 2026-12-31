PdfToAll (portable CLI/API) — PDF & images to DOCX / XLSX / PPTX / Markdown, offline
=======================================================================================

Portable build: nothing to install, nothing is written outside the folder
except the files you ask for.

Quick start
-----------
  pdftoall.exe convert report.pdf -o out
  pdftoall.exe convert photo.png scan.jpg -o out
  pdftoall.exe convert report.pdf -f xlsx
  pdftoall.exe convert report.pdf -f md
  pdftoall.exe convert a.pdf b.pdf folder\ -o out --progress
  pdftoall.exe info report.pdf
  pdftoall.exe serve --port 8765
  pdftoall.exe --help

"serve" starts the local HTTP API on http://127.0.0.1:8765 for CLI/API
compatibility.

For the native Windows viewer (PDF/scan/image viewing, page organization, OCR
and conversions), use the Page2Bit installer Page2Bit_<version>_x64-setup.exe:
it installs into %LOCALAPPDATA%\Page2Bit, bundles pdfium.dll and downloads the
UniDoc pack only on explicit user action. Details are in docs/page2bit.md.

Third-party license texts are in THIRD_PARTY_LICENSES.txt next to this file;
the project itself is MIT (see LICENSE).

Windows SmartScreen may warn about an unsigned executable: the build is not
code-signed yet. "More info" -> "Run anyway", or build from source.

PDF and OCR conversion requires the UniDoc engine pack: install it in Page2Bit,
install the unidoc-engine binary on PATH, or set UNIDOC_ENGINE_BIN (or the
%LOCALAPPDATA%\PdfToAll\unidoc directory) for the portable CLI. Image inputs
support `-e native` without UniDoc.

Everything runs locally: no network access, no uploads, no telemetry.

Source and issues: https://github.com/vkust/Page2Bit
