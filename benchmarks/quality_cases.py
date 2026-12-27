"""Lightweight quality cases for the single-engine UniDoc pipeline.

Run against the real user PDFs (needs UniDoc binary/models):

    python benchmarks/quality_cases.py \
        C:\\Users\\vkust\\Downloads\\aerodynamics04.pdf \
        C:\\Users\\vkust\\Downloads\\plan.pdf \
        C:\\Users\\vkust\\Downloads\\Mir_Arktici_V-2.pdf

The checks focus on the regressions fixed in Dec 2026: no black vector blobs and
exact display-formula blocks on aerodynamics04, no flipped/garbled OCR lines and
four-column tables on plan.pdf, and UniDoc auto-routing plus sane structure on
the 370-page Mir collection.
"""

# ruff: noqa: RUF001  (intentional Cyrillic/Latin confusable OCR garbage tokens)

from __future__ import annotations

import argparse
import io
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT / "src") not in sys.path:
    sys.path.insert(0, str(ROOT / "src"))

from pdftoall import parse  # noqa: E402
from pdftoall.engines import resolve_engine  # noqa: E402
from pdftoall.model import Document  # noqa: E402

PLAN_FORBIDDEN = (
    "^ddo",
    "иинәтноd",
    "хнноипd",
    "ә",
    "Председа W",
    "ЕНИЕ*М",
    "273-Ф3",
    "Директor",
    "Diректor",
    "приема|",
    "школы|",
    "[специалист",
)
PLAN_REQUIRED = (
    "предупреждение коррупционных правонарушений",
    "оптимизация и конкретизация",
    "коррупции»;",
    "Председатель профкома МАОУ СОШ № 1",
    "Четвертак О.В.",
    "Приказ № 306-А",
    "273-ФЗ",
)


def page_plain_text(page) -> str:
    parts: list[str] = []
    for block in page.blocks:
        if block.table is not None:
            parts.extend(
                cell
                for row in block.table.rows
                for cell in row
                if cell
            )
        if block.text:
            parts.append(block.text)
        for line in block.lines:
            if line.text:
                parts.append(line.text)
    return "\n".join(parts)


def doc_plain_text(doc: Document) -> str:
    return "\n".join(page_plain_text(page) for page in doc.pages)


def table_columns(table) -> int:
    if table.col_edges:
        return max(0, len(table.col_edges) - 1)
    return max((len(row) for row in table.rows), default=0)


def _opaque_background_pixels(page) -> int:
    background = getattr(page, "background", None)
    data = getattr(background, "data", b"") if background is not None else b""
    if not data:
        return 0
    try:
        from PIL import Image

        with Image.open(io.BytesIO(data)) as image:
            rgba = image.convert("RGBA")
            alpha = rgba.getchannel("A")
            histogram = alpha.histogram()
            return sum(histogram[1:])
    except Exception:
        return 0


def check_aerodynamics(doc: Document) -> list[str]:
    errors: list[str] = []
    if doc.page_count != 10:
        errors.append(f"expected 10 pages, got {doc.page_count}")
    if doc.page_count < 2:
        return errors
    page2 = doc.pages[1]
    formula_images = [
        block
        for block in page2.blocks
        if block.kind == "image"
        and block.image is not None
        and block.bbox[1] > 40
        and block.bbox[3] < 750
    ]
    if len(formula_images) < 2:
        errors.append(f"expected formula image blocks on page 2, got {len(formula_images)}")
    opaque = _opaque_background_pixels(page2)
    if opaque > 5000:
        errors.append(f"page 2 background has {opaque} opaque pixels (black-blob regression)")
    page2_text = page_plain_text(page2)
    for needle in ("следовательно", "Величина потребной скорости"):
        if needle not in page2_text:
            errors.append(f"page 2 prose missing: {needle!r}")
    return errors


def check_plan(doc: Document) -> list[str]:
    errors: list[str] = []
    all_text = doc_plain_text(doc)
    for token in PLAN_FORBIDDEN:
        if token in all_text:
            errors.append(f"garbled OCR token present: {token!r}")
    for needle in PLAN_REQUIRED:
        if needle not in all_text:
            errors.append(f"expected text missing: {needle!r}")
    if doc.page_count < 6:
        errors.append(f"expected 6 pages, got {doc.page_count}")
        return errors

    items: set[int] = set()
    for page_number in (4, 5, 6):
        page = doc.pages[page_number - 1]
        tables = [block.table for block in page.blocks if block.table is not None]
        if not tables:
            errors.append(f"page {page_number}: table missing")
            continue
        table = tables[0]
        cols = table_columns(table)
        if cols != 4:
            errors.append(f"page {page_number}: expected 4 columns, got {cols}")
        if table.cells:
            for row_cells in table.cells:
                for cell in row_cells or []:
                    if not cell or not cell.text:
                        continue
                    text = cell.text
                    if any(ch in text for ch in "|[]"):
                        errors.append(
                            f"page {page_number}: border artifact in cell {text!r}"
                        )
                    for word in re.findall(r"[A-Za-zА-Яа-яЁё]+", text):
                        has_latin = any("A" <= ch <= "Z" or "a" <= ch <= "z" for ch in word)
                        has_cyrillic = any("А" <= ch <= "я" or ch in "Ёё" for ch in word)
                        if has_latin and has_cyrillic:
                            errors.append(
                                f"page {page_number}: mixed-script cell token {word!r}"
                            )
        for row in table.rows:
            joined = " ".join(cell for cell in row if cell)
            for cell in row:
                if not cell:
                    continue
                match = re.match(r"^\s*(\d{1,2})\.", cell)
                if match:
                    items.add(int(match.group(1)))
            if "7." in row[0] and "Директор" in joined:
                # The time/director columns must not have collapsed into the first cell.
                nonfirst = " ".join(cell for cell in row[1:] if cell)
                if "Директор" not in nonfirst:
                    errors.append("page 5: item 7 director column collapsed into first cell")
    missing = sorted(set(range(1, 19)) - items)
    if missing:
        errors.append(f"table items missing: {missing}")
    return errors


def check_mir(doc: Document) -> list[str]:
    errors: list[str] = []
    if doc.page_count != 370:
        errors.append(f"expected 370 pages, got {doc.page_count}")
    if doc.char_count < 650_000:
        errors.append(f"expected >650000 chars, got {doc.char_count}")
    table_count = len(doc.tables)
    if table_count < 100:
        errors.append(f"expected >=100 tables, got {table_count}")
    return errors


def run_checks(paths: dict[str, Path]) -> dict[str, list[str]]:
    results: dict[str, list[str]] = {}
    for name, path in paths.items():
        if not path.is_file():
            results[name] = [f"file not found: {path}"]
            continue
        try:
            if name == "mir":
                resolved = resolve_engine("auto", str(path))
                if resolved != "unidoc":
                    results[name] = [f"auto routed Mir to {resolved!r}, expected 'unidoc'"]
                    continue
            doc = parse(str(path), engine="unidoc")
            if name == "aerodynamics":
                results[name] = check_aerodynamics(doc)
            elif name == "plan":
                results[name] = check_plan(doc)
            elif name == "mir":
                results[name] = check_mir(doc)
        except Exception as exc:
            results[name] = [f"{type(exc).__name__}: {exc}"]
    return results


def _parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", nargs="*", type=Path)
    parser.add_argument("--downloads", type=Path, default=Path.home() / "Downloads")
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = _parse_args(argv)
    explicit = list(args.paths)
    paths: dict[str, Path] = {}
    if explicit:
        for path in explicit:
            stem = path.stem.lower()
            if "aero" in stem:
                paths["aerodynamics"] = path
            elif "plan" in stem:
                paths["plan"] = path
            elif "mir" in stem or "arktic" in stem:
                paths["mir"] = path
            else:
                paths[stem] = path
    else:
        paths = {
            "aerodynamics": args.downloads / "aerodynamics04.pdf",
            "plan": args.downloads / "plan.pdf",
            "mir": args.downloads / "Mir_Arktici_V-2.pdf",
        }
    results = run_checks(paths)
    failed = False
    for name, errors in results.items():
        status = "OK" if not errors else "FAIL"
        print(f"{name}: {status}")
        for error in errors:
            print(f"  - {error}")
            failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
