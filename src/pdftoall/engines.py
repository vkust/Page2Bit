"""Engine registry and adapters.

UniDoc (Rust, MIT) is the only product parser/OCR engine. `native` is retained
as an explicit diagnostic/test parser only: it is never selected by `auto` or
offered in the desktop UI. Third-party docling/marker adapters were removed.
Nothing here downloads models at import time.
"""

from __future__ import annotations

import base64
import json
import math
import os
import shutil
import subprocess
import sys
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

from .model import (
    Block,
    Document,
    ImageAsset,
    Page,
    Table,
    TableCell,
    TextLine,
    TextRun,
    sanitize_text,
)


class EngineError(RuntimeError):
    """Raised when an engine is missing or fails."""


@dataclass(frozen=True)
class EngineInfo:
    name: str
    label: str
    license: str
    kind: str            # "native" | "neural" | "office-bridge"
    notes: str
    parse: Callable[[str], Document] | None = None


REMOVED_ENGINES = frozenset({"docling", "marker"})


def available_engines() -> dict[str, bool]:
    return {
        "native": True,
        "unidoc": _unidoc_bin() is not None,
    }


def get_engine(name: str) -> EngineInfo:
    if name in REMOVED_ENGINES:
        raise EngineError(f"engine '{name}' was removed; PdfToAll uses UniDoc (unidoc)")
    if name not in ENGINES:
        raise EngineError(f"unknown engine '{name}'; known: {', '.join(ENGINES)}, auto")
    return ENGINES[name]


def select_auto_ocr_engine(available: dict[str, bool]) -> str | None:
    """Return UniDoc when installed; `auto` has no other OCR engine."""
    return "unidoc" if available.get("unidoc") else None


def resolve_engine(name: str, src: str) -> str:
    """Resolve an engine name.

    `auto` always selects UniDoc (digital PDFs, multi-column documents, scans
    and images). Missing UniDoc is an explicit error: the desktop app downloads
    it automatically, and tests/dev can point `UNIDOC_ENGINE_BIN` at a binary.
    `docling`/`marker` were removed. `native` stays available only when named
    explicitly for diagnostics/tests.
    """
    if name in REMOVED_ENGINES:
        raise EngineError(f"engine '{name}' was removed; PdfToAll uses UniDoc (unidoc)")
    if name != "auto":
        return name
    from .convert import detect  # local import: convert imports this module

    detect(src)
    if available_engines().get("unidoc"):
        return "unidoc"
    raise EngineError(
        "UniDoc engine is not installed; it is downloaded automatically when the "
        "desktop app starts, or set UNIDOC_ENGINE_BIN to the unidoc-engine binary"
    )


# ---------------------------------------------------------------- native
def _parse_native(path: str) -> Document:
    from .ingest import parse_pdf

    return parse_pdf(path, engine="native")


# ---------------------------------------------------------------- shared helpers
def _pdf_page_info(path: str) -> tuple[list[tuple[float, float]], str]:
    """Real PDF page sizes and document title; cheap fallback if pdfplumber fails."""
    try:
        import pdfplumber

        with pdfplumber.open(path) as pdf:
            sizes = [(float(p.width), float(p.height)) for p in pdf.pages]
            meta = pdf.metadata or {}
            title = sanitize_text(str(meta.get("Title") or "").strip())
        return sizes, title
    except Exception:
        return [], ""


# ---------------------------------------------------------------- unidoc
UNIDOC_SCHEMA = "pdftoall-document/1"
UNIDOC_TIMEOUT_DEFAULT = 600.0
_BLOCK_KINDS = {"heading", "paragraph", "bullet", "table", "caption", "image", "footer"}


def _unidoc_timeout() -> float:
    """Subprocess timeout in seconds from `UNIDOC_TIMEOUT` (default 600).

    A malformed/non-positive value falls back to the default instead of
    breaking conversion on a typo in the environment.
    """
    raw = os.environ.get("UNIDOC_TIMEOUT", "").strip()
    if not raw:
        return UNIDOC_TIMEOUT_DEFAULT
    try:
        value = float(raw)
    except ValueError:
        return UNIDOC_TIMEOUT_DEFAULT
    if not math.isfinite(value) or value <= 0:
        return UNIDOC_TIMEOUT_DEFAULT
    return value


def _unidoc_float(value, default: float = 0.0, what: str = "number") -> float:
    if value is None or value == "":
        return default
    try:
        number = float(value)
    except (TypeError, ValueError) as exc:
        raise EngineError(f"invalid unidoc {what}: {value!r}") from exc
    if not math.isfinite(number):
        raise EngineError(f"invalid unidoc {what}: non-finite value")
    return number


def _unidoc_int(value, default: int = 0, what: str = "integer", minimum: int | None = None) -> int:
    if value is None or value == "":
        number = default
    else:
        try:
            as_float = float(value)
        except (TypeError, ValueError, OverflowError) as exc:
            raise EngineError(f"invalid unidoc {what}: {value!r}") from exc
        if not math.isfinite(as_float):
            raise EngineError(f"invalid unidoc {what}: non-finite value")
        try:
            number = int(as_float)
        except (OverflowError, ValueError) as exc:
            raise EngineError(f"invalid unidoc {what}: out of range") from exc
    if minimum is not None and number < minimum:
        number = minimum
    return number


def _unidoc_json_constant(token: str):
    raise ValueError(f"non-finite JSON number: {token}")


def _unidoc_error_text(raw_err) -> str:
    stderr = raw_err.decode("utf-8", "replace") if isinstance(raw_err, (bytes, bytearray)) else str(raw_err or "")
    text = stderr.strip()
    if text.startswith("error:"):
        text = text[len("error:"):].strip()
    return text


def _unidoc_bin() -> str | None:
    """Locate the standalone Rust `unidoc-engine` binary.

    Order: explicit `UNIDOC_ENGINE_BIN`, the app-installed UniDoc pack directory
    (`%LOCALAPPDATA%\\PdfToAll\\unidoc` or `PDFTOALL_UNIDOC_DIR`), PATH, then
    next to the running Python/sidecar executable.
    """
    explicit = os.environ.get("UNIDOC_ENGINE_BIN", "").strip()
    if explicit and os.path.isfile(explicit):
        return explicit
    from .unidoc_pack import unidoc_engine_path

    installed = unidoc_engine_path()
    if installed and os.path.isfile(installed):
        return installed
    for name in ("unidoc-engine", "unidoc-engine.exe"):
        found = shutil.which(name)
        if found:
            return found
    if sys.executable:
        base = Path(sys.executable).parent
        for name in ("unidoc-engine.exe", "unidoc-engine"):
            candidate = base / name
            if candidate.is_file():
                return str(candidate)
    return None


def _unidoc_bbox(value, default: tuple[float, float, float, float] = (0.0, 0.0, 0.0, 0.0)):
    if value is None:
        return default
    if not isinstance(value, (list, tuple)) or len(value) != 4:
        raise EngineError(f"invalid unidoc bbox: {value!r}")
    try:
        coords = tuple(float(item) for item in value)
    except (TypeError, ValueError) as exc:
        raise EngineError(f"invalid unidoc bbox: {value!r}") from exc
    if not all(math.isfinite(coord) for coord in coords):
        raise EngineError("invalid unidoc bbox: non-finite value")
    return coords


def _unidoc_optional_bbox(value):
    if value is None:
        return None
    return _unidoc_bbox(value)


def _unidoc_run(raw: dict) -> TextRun:
    if not isinstance(raw, dict):
        raise EngineError("invalid unidoc text run")
    return TextRun(
        text=sanitize_text(str(raw.get("text", "") or "")),
        font_name=sanitize_text(str(raw.get("font_name", "") or "")),
        font_size=_unidoc_float(raw.get("font_size"), what="font_size"),
        bold=bool(raw.get("bold", False)),
        italic=bool(raw.get("italic", False)),
        underline=bool(raw.get("underline", False)),
        color=sanitize_text(str(raw.get("color", "") or "")),
    )


def _unidoc_line(raw: dict) -> TextLine:
    if not isinstance(raw, dict):
        raise EngineError("invalid unidoc text line")
    return TextLine(
        text=sanitize_text(str(raw.get("text", "") or "")),
        bbox=_unidoc_bbox(raw.get("bbox")),
        baseline=_unidoc_float(raw.get("baseline"), what="baseline"),
        marker_body_x=_unidoc_float(raw.get("marker_body_x"), what="marker_body_x"),
        font_size=_unidoc_float(raw.get("font_size"), what="font_size"),
        font_name=sanitize_text(str(raw.get("font_name", "") or "")),
        bold=bool(raw.get("bold", False)),
        italic=bool(raw.get("italic", False)),
        color=sanitize_text(str(raw.get("color", "") or "")),
        runs=[_unidoc_run(run) for run in (raw.get("runs") or [])],
    )


def _unidoc_image(raw: dict) -> ImageAsset:
    if not isinstance(raw, dict):
        raise EngineError("invalid unidoc image")
    encoded = raw.get("data_b64", "")
    if not isinstance(encoded, str):
        raise EngineError("invalid unidoc image data: expected a base64 string")
    try:
        data = base64.b64decode(encoded, validate=True)
    except Exception as exc:
        raise EngineError(f"invalid unidoc image data: {exc}") from exc
    return ImageAsset(
        data=data,
        ext=sanitize_text(str(raw.get("ext", "") or "png")),
        width=_unidoc_int(raw.get("width", 0) or 0, what="image width"),
        height=_unidoc_int(raw.get("height", 0) or 0, what="image height"),
    )


def _unidoc_cell(raw: dict) -> TableCell:
    if not isinstance(raw, dict):
        raise EngineError("invalid unidoc table cell")
    return TableCell(
        text=sanitize_text(str(raw.get("text", "") or "")),
        bbox=_unidoc_optional_bbox(raw.get("bbox")),
        rowspan=_unidoc_int(raw.get("rowspan", 1) or 1, 1, "rowspan", minimum=1),
        colspan=_unidoc_int(raw.get("colspan", 1) or 1, 1, "colspan", minimum=1),
        fill=sanitize_text(str(raw.get("fill", "") or "")),
        color=sanitize_text(str(raw.get("color", "") or "")),
        font_name=sanitize_text(str(raw.get("font_name", "") or "")),
        font_size=_unidoc_float(raw.get("font_size"), what="font_size"),
        bold=bool(raw.get("bold", False)),
        italic=bool(raw.get("italic", False)),
        align=sanitize_text(str(raw.get("align", "") or "")),
        pad_left=_unidoc_float(raw.get("pad_left"), what="pad_left"),
        pad_right=_unidoc_float(raw.get("pad_right"), what="pad_right"),
        pad_top=_unidoc_float(raw.get("pad_top"), what="pad_top"),
        pad_bottom=_unidoc_float(raw.get("pad_bottom"), what="pad_bottom"),
        valign=sanitize_text(str(raw.get("valign", "") or "")),
        line_pitch=_unidoc_float(raw.get("line_pitch"), what="line_pitch"),
        rotation=_unidoc_float(raw.get("rotation"), what="rotation"),
        runs=[_unidoc_run(run) for run in (raw.get("runs") or [])],
    )


def _unidoc_table(raw: dict) -> Table:
    if not isinstance(raw, dict):
        raise EngineError("invalid unidoc table")
    cells = [
        [None if cell is None else _unidoc_cell(cell) for cell in row]
        for row in (raw.get("cells") or [])
    ]
    return Table(
        rows=[[sanitize_text(str(cell)) for cell in row] for row in (raw.get("rows") or [])],
        bbox=_unidoc_optional_bbox(raw.get("bbox")),
        col_edges=[_unidoc_float(edge, what="col_edges") for edge in (raw.get("col_edges") or [])],
        row_edges=[_unidoc_float(edge, what="row_edges") for edge in (raw.get("row_edges") or [])],
        cells=cells,
        border_color=sanitize_text(str(raw.get("border_color", "") or "")),
        border_width=_unidoc_float(raw.get("border_width"), what="border_width"),
    )


def _unidoc_block(raw: dict) -> Block:
    if not isinstance(raw, dict):
        raise EngineError("invalid unidoc block")
    if "kind" not in raw:
        raise EngineError("invalid unidoc block: missing kind")
    kind = raw.get("kind")
    if not isinstance(kind, str) or kind not in _BLOCK_KINDS:
        raise EngineError(f"unsupported unidoc block kind '{kind}'")
    raw_ocr_line = raw.get("ocr_line", False)
    if raw_ocr_line is True:
        raise EngineError("invalid unidoc contract: block.ocr_line must never be true")
    if raw_ocr_line is not False and raw_ocr_line is not None:
        raise EngineError(f"invalid unidoc ocr_line: {raw_ocr_line!r}")
    raw_table = raw.get("table")
    raw_image = raw.get("image")
    return Block(
        kind=kind,
        text=sanitize_text(str(raw.get("text", "") or "")),
        bbox=_unidoc_bbox(raw.get("bbox")),
        level=_unidoc_int(raw.get("level", 0) or 0, 0, "level"),
        font_size=_unidoc_float(raw.get("font_size"), what="font_size"),
        bold=bool(raw.get("bold", False)),
        table=_unidoc_table(raw_table) if isinstance(raw_table, dict) else None,
        marker=sanitize_text(str(raw.get("marker", "") or "")),
        image=_unidoc_image(raw_image) if isinstance(raw_image, dict) else None,
        font_name=sanitize_text(str(raw.get("font_name", "") or "")),
        italic=bool(raw.get("italic", False)),
        color=sanitize_text(str(raw.get("color", "") or "")),
        align=sanitize_text(str(raw.get("align", "") or "")),
        background=sanitize_text(str(raw.get("background", "") or "")),
        lines=[_unidoc_line(line) for line in (raw.get("lines") or [])],
        runs=[_unidoc_run(run) for run in (raw.get("runs") or [])],
        marker_bbox=_unidoc_optional_bbox(raw.get("marker_bbox")),
        marker_body_bbox=_unidoc_optional_bbox(raw.get("marker_body_bbox")),
        marker_font=sanitize_text(str(raw.get("marker_font", "") or "")),
        marker_size=_unidoc_float(raw.get("marker_size"), what="marker_size"),
        rotation=_unidoc_float(raw.get("rotation"), what="rotation"),
        ocr_line=False,
        space_before=_unidoc_float(raw.get("space_before"), what="space_before"),
        space_after=_unidoc_float(raw.get("space_after"), what="space_after"),
        first_line_indent=_unidoc_float(raw.get("first_line_indent"), what="first_line_indent"),
        tab_stop=_unidoc_float(raw.get("tab_stop"), what="tab_stop"),
    )


def _unidoc_page(raw: dict, fallback_number: int) -> Page:
    if not isinstance(raw, dict):
        raise EngineError("invalid unidoc page")
    raw_background = raw.get("background")
    return Page(
        number=_unidoc_int(raw.get("number") or fallback_number, fallback_number, "page number"),
        width=_unidoc_float(raw.get("width"), what="page width"),
        height=_unidoc_float(raw.get("height"), what="page height"),
        blocks=[_unidoc_block(block) for block in (raw.get("blocks") or [])],
        furniture=[_unidoc_block(block) for block in (raw.get("furniture") or [])],
        background=_unidoc_image(raw_background) if isinstance(raw_background, dict) else None,
    )


def _document_from_unidoc_payload(payload: dict) -> Document:
    """Map the `pdftoall-document/1` JSON contract from unidoc-engine to our model."""
    if not isinstance(payload, dict):
        raise EngineError("unsupported unidoc schema: payload is not an object")
    schema = payload.get("schema")
    if schema != UNIDOC_SCHEMA:
        raise EngineError(f"unsupported unidoc schema '{schema}'")
    pages = [
        _unidoc_page(page, index)
        for index, page in enumerate(payload.get("pages") or [], start=1)
    ]
    return Document(
        pages=pages,
        source=str(payload.get("source", "") or ""),
        engine="unidoc",
        title=sanitize_text(str(payload.get("title", "") or "")),
        scanned=bool(payload.get("scanned", False)),
    )


def _parse_unidoc(path: str) -> Document:
    """Run `unidoc-engine parse <path> --json` and decode the JSON contract."""
    binary = _unidoc_bin()
    if not binary:
        raise EngineError(
            "unidoc engine binary not found: it is downloaded automatically when the "
            "desktop app starts; set UNIDOC_ENGINE_BIN to override"
        )
    timeout = _unidoc_timeout()
    cmd = [binary, "parse", path, "--json"]
    try:
        proc = subprocess.run(
            cmd,
            capture_output=True,
            timeout=timeout,
            check=False,
            env=os.environ.copy(),
        )
    except subprocess.TimeoutExpired as exc:
        raise EngineError(f"unidoc engine timed out after {timeout:g}s") from exc
    except OSError as exc:
        raise EngineError(f"unidoc engine failed to start: {exc}") from exc
    if proc.returncode != 0:
        stderr = _unidoc_error_text(proc.stderr)
        if proc.returncode == 2:
            # Exit code 2 is the CLI contract for a bad input file (corrupt or
            # encrypted PDF, unsupported/broken image): report it like native's
            # PDFInputError so the API returns 422 and the UI can localize it.
            from .convert import PDFInputError

            detail = stderr[-800:] if stderr else "unidoc rejected the input file (exit 2)"
            raise PDFInputError(detail)
        raise EngineError(f"unidoc failed (exit {proc.returncode}): {stderr[-800:]}")
    raw_out = proc.stdout or b""
    stdout = raw_out.decode("utf-8", "replace") if isinstance(raw_out, bytes) else str(raw_out)
    try:
        payload = json.loads(stdout, parse_constant=_unidoc_json_constant)
    except (json.JSONDecodeError, ValueError) as exc:
        raise EngineError(f"unidoc returned invalid JSON: {exc}") from exc
    try:
        document = _document_from_unidoc_payload(payload)
    except EngineError:
        raise
    except (TypeError, ValueError, KeyError) as exc:
        raise EngineError(f"invalid unidoc payload: {exc}") from exc
    if not document.source or not os.path.isfile(document.source):
        document.source = path
    return document


# ---------------------------------------------------------------- registry
ENGINES: dict[str, EngineInfo] = {
    "native": EngineInfo(
        name="native",
        label="Native (pdfplumber)",
        license="MIT",
        kind="native",
        notes="Zero model downloads, ~50 ms/page, best for born-digital PDFs with simple layout.",
        parse=_parse_native,
    ),
    "unidoc": EngineInfo(
        name="unidoc",
        label="UniDoc (Rust)",
        license="MIT",
        kind="hybrid",
        notes="Product engine: digital PDFs, scans and images with compact ONNX OCR; installed/updated automatically by the desktop app.",
        parse=_parse_unidoc,
    ),
}


def unoconvert_path() -> str | None:
    """unoconvert (from unoserver) drives UNO with an explicit PDF import filter."""
    return shutil.which("unoconvert")


def soffice_path() -> str | None:
    """Locate LibreOffice CLI (soffice.com is preferred on Windows for captured I/O)."""
    candidates: list[str] = []
    explicit = os.environ.get("PDFTOALL_SOFFICE", "").strip()
    if explicit:
        candidates.append(explicit)
    names = ("soffice.com", "soffice") if os.name == "nt" else ("soffice",)
    for name in names:
        found = shutil.which(name)
        if found:
            candidates.append(found)
    if os.name == "nt":
        for base in (
            os.environ.get("PROGRAMFILES"),
            os.environ.get("PROGRAMFILES(X86)"),
            os.environ.get("LOCALAPPDATA"),
        ):
            if base:
                candidates.append(os.path.join(base, "LibreOffice", "program", "soffice.com"))
                candidates.append(os.path.join(base, "Programs", "LibreOffice", "program", "soffice.com"))
    for candidate in candidates:
        if not candidate or not os.path.isfile(candidate):
            continue
        if os.name == "nt" and candidate.lower().endswith(".exe"):
            com = candidate[:-4] + ".com"
            if os.path.isfile(com):
                return com
        return candidate
    return None
