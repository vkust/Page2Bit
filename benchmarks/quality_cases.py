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
    "отдельныхг",
    "МАОУ СОш",
    "осуществляетдиректор",
    "ШКОЛЫ",
    "эффективности у управления",
    "работников,направленных",
)
PLAN_REQUIRED = (
    "предупреждение коррупционных правонарушений",
    "оптимизация и конкретизация",
    "коррупции»;",
    "Председатель профкома МАОУ СОШ № 1",
    "Четвертак О.В.",
    "Приказ № 306-А",
    "273-ФЗ",
    "осуществляет директор школы",
    "повышение эффективности управления",
    "работников, направленных",
    "должностными лицами школы",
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
    for page_number in (4, 6, 7, 8, 9):
        if page_number > doc.page_count:
            continue
        text = page_plain_text(doc.pages[page_number - 1])
        for forbidden in ("dVdV", "dNn"):
            if forbidden in text:
                errors.append(f"page {page_number}: broken formula text {forbidden!r}")
    if doc.page_count >= 4:
        page4 = doc.pages[3]
        for block in page4.blocks:
            if (block.text or "").strip() in ("V =", "V=") or (
                block.kind == "heading" and (block.text or "").strip().startswith("V =")
            ):
                errors.append(f"page 4: assignment split from formula: {block.text!r}")
    if doc.page_count >= 6:
        page6 = doc.pages[5]
        if "Интервал вторых режимов" not in page_plain_text(page6):
            errors.append("page 6: inline formula line prose missing")
        bottom_images = [
            block
            for block in _image_blocks(page6)
            if block.bbox[1] > 700.0 and block.bbox[3] < 780.0
        ]
        if len(bottom_images) < 2:
            errors.append(
                f"page 6: expected 2 inline ratio images, got {len(bottom_images)}"
            )
    if doc.page_count >= 7:
        page7 = doc.pages[6]
        text7 = page_plain_text(page7)
        if "которой устанавливается равенство" not in text7:
            errors.append("page 7: prose before inline formula missing")
        if "Полет самолета на первых режимах" not in text7:
            errors.append("page 7: paragraph after inline formula merged/missing")
        if not any(block.bbox[1] < 130.0 and block.bbox[3] < 140.0 for block in _image_blocks(page7)):
            errors.append("page 7: inline ratio image missing")
    if doc.page_count >= 8:
        page8 = doc.pages[7]
        if "пропорционально" not in page_plain_text(page8):
            errors.append("page 8: inline radical line word missing")
        if not any(
            150.0 <= block.bbox[0] <= 170.0 and 410.0 <= block.bbox[1] <= 430.0
            for block in _image_blocks(page8)
        ):
            errors.append("page 8: inline radical image missing")
    if doc.page_count >= 9:
        page9 = doc.pages[8]
        text9 = page_plain_text(page9)
        for needle in ("Однако отношение", "для всех высот"):
            if needle not in text9:
                errors.append(f"page 9: prose around inline formula missing: {needle!r}")
        images9 = _image_blocks(page9)
        if not any(180.0 <= block.bbox[0] <= 200.0 and 285.0 <= block.bbox[1] <= 300.0 for block in images9):
            errors.append("page 9: inline fraction image missing")
    return errors


def check_plan(doc: Document) -> list[str]:
    errors: list[str] = []
    all_text = " ".join(doc_plain_text(doc).split())
    for token in PLAN_FORBIDDEN:
        if token in all_text:
            errors.append(f"garbled OCR token present: {token!r}")
    for needle in PLAN_REQUIRED:
        if needle in all_text:
            continue
        errors.append(f"expected text missing: {needle!r}")
    if doc.page_count < 6:
        errors.append(f"expected 6 pages, got {doc.page_count}")
        return errors
    page1_background = doc.pages[0].background
    if page1_background is None or not page1_background.data:
        errors.append("page 1: scan decoration background (stamp/signatures/rules) missing")
    for page_number in range(2, 7):
        background = doc.pages[page_number - 1].background
        if background is not None and background.data:
            errors.append(f"page {page_number}: unexpected decoration background")

    page2_bullets = [
        block for block in doc.pages[1].blocks if block.kind == "bullet"
    ]
    if len(page2_bullets) < 10 or not all(block.marker == "•" for block in page2_bullets):
        errors.append(
            f"page 2: expected >=10 bullet blocks with marker, got {len(page2_bullets)}"
        )
    if not any(
        block.kind == "heading" and (block.text or "").strip().startswith("2. Цели и задачи")
        for block in doc.pages[1].blocks
    ):
        errors.append("page 2: numbered section heading 2. Цели и задачи missing/not heading")
    page3_payload = doc.pages[2].blocks
    page3_bullets = [block for block in page3_payload if block.kind == "bullet"]
    if len(page3_bullets) < 12 or not all(block.marker == "•" for block in page3_bullets):
        errors.append(
            f"page 3: expected >=12 bullet blocks with marker, got {len(page3_bullets)}"
        )
    if not any(
        block.kind == "heading"
        and (block.text or "").strip().startswith("3. Ожидаемые результаты")
        for block in page3_payload
    ):
        errors.append("page 3: numbered section heading 3. Ожидаемые результаты missing")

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
                    if "\n" in text and len(text.splitlines()) > 1 and cell.line_pitch <= 0:
                        errors.append(
                            f"page {page_number}: multiline cell without line pitch {text[:30]!r}"
                        )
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


def _cell_texts(table) -> list[str]:
    texts: list[str] = []
    for row in table.cells or []:
        for cell in row or []:
            if cell and cell.text:
                texts.append(cell.text)
    for row in table.rows or []:
        texts.extend(cell for cell in row if cell)
    return texts


def _page_tables(page):
    return [block.table for block in page.blocks if block.table is not None]


def _image_blocks(page):
    return [block for block in page.blocks if block.kind == "image" and block.image]


def check_mir(doc: Document) -> list[str]:
    errors: list[str] = []
    if doc.page_count != 370:
        errors.append(f"expected 370 pages, got {doc.page_count}")
    if doc.char_count < 650_000:
        errors.append(f"expected >650000 chars, got {doc.char_count}")
    table_count = len(doc.tables)
    # Logical tables after merging full-width section rows and rejecting
    # chart grids; historical fragment splitting produced 112+ pseudo-tables.
    if not 55 <= table_count <= 80:
        errors.append(f"expected 55..80 logical tables, got {table_count}")
    if doc.page_count < 370:
        return errors

    # /Rotate 270 pages must be normalized to the upright raw landscape box,
    # not placed into the portrait display box (which shifted and clipped them).
    for page_number in (100, 165, 166, 322, 323):
        page = doc.pages[page_number - 1]
        if page.width <= page.height:
            errors.append(
                f"page {page_number}: expected landscape canonical page, "
                f"got {page.width:.1f}x{page.height:.1f}"
            )
        if abs(page.width - 595.32) > 1.5 or abs(page.height - 419.52) > 1.5:
            errors.append(
                f"page {page_number}: unexpected canonical size "
                f"{page.width:.1f}x{page.height:.1f}"
            )

    page100 = doc.pages[99]
    text100 = page_plain_text(page100)
    for needle in ("\u0414\u0438\u043d\u0430\u043c\u0438\u043a\u0430", "\u0422\u0430\u0431\u043b\u0438\u0446\u0430 3", "354,0"):
        if needle not in text100:
            errors.append(f"page 100: missing {needle!r}")
    tables100 = _page_tables(page100)
    if len(tables100) != 2:
        errors.append(f"page 100: expected 2 tables, got {len(tables100)}")
    elif [table_columns(t) for t in tables100] != [13, 14]:
        errors.append(
            f"page 100: expected 13/14 columns, got {[table_columns(t) for t in tables100]}"
        )

    page165 = doc.pages[164]
    tables165 = _page_tables(page165)
    if len(tables165) != 1:
        errors.append(f"page 165: expected 1 table, got {len(tables165)}")
    else:
        table = tables165[0]
        if table_columns(table) != 15:
            errors.append(f"page 165: expected 15 columns, got {table_columns(table)}")
        text = "\n".join(_cell_texts(table))
        for needle in (
            "\u0437\u0434\u0440\u0430\u0432\u043e\u043e\u0445\u0440\u0430\u043d\u0435\u043d\u0438\u0435",
            "\u0441\u0435\u0440\u0432\u0438\u0441\u043d\u044b\u0439 \u0441\u0435\u043a\u0442\u043e\u0440",
        ):
            if needle not in text:
                errors.append(f"page 165: header missing {needle!r}")
        rotated = [
            cell
            for row in table.cells or []
            for cell in row or []
            if cell and abs(float(cell.rotation or 0.0) - 90.0) < 1.0
        ]
        if not any(
            "\u0437\u0434\u0440\u0430\u0432\u043e\u043e\u0445\u0440\u0430\u043d\u0435\u043d\u0438\u0435" in cell.text
            for cell in rotated
        ):
            errors.append("page 165: vertical header rotation/text mismatch")

    page322 = doc.pages[321]
    tables322 = _page_tables(page322)
    if len(tables322) != 1:
        errors.append(f"page 322: expected 1 merged table, got {len(tables322)}")
    else:
        table = tables322[0]
        if len(table.rows or []) != 10 or table_columns(table) != 13:
            errors.append(
                f"page 322: expected 10x13 table, got {len(table.rows or [])}x{table_columns(table)}"
            )
        if "\u041f\u0440\u043e\u0444\u0438\u043b\u044c I" not in "\n".join(_cell_texts(table)):
            errors.append("page 322: missing Profile I section row")

    page323 = doc.pages[322]
    tables323 = _page_tables(page323)
    if len(tables323) != 1:
        errors.append(f"page 323: expected 1 merged table, got {len(tables323)}")
    else:
        table = tables323[0]
        if len(table.rows or []) != 19 or table_columns(table) != 13:
            errors.append(
                f"page 323: expected 19x13 table, got {len(table.rows or [])}x{table_columns(table)}"
            )
        text = "\n".join(_cell_texts(table))
        for needle in ("\u041f\u0440\u043e\u0444\u0438\u043b\u044c II", "\u041f\u0440\u043e\u0444\u0438\u043b\u044c V"):
            if needle not in text:
                errors.append(f"page 323: missing section {needle!r}")

    # Full-width section rows must stay inside one logical table on these pages.
    expected_shapes = {
        69: (25, 11),
        200: (13, 7),
        207: (8, 5),
        221: (8, 2),
        257: (10, 2),
        264: (14, 4),
    }
    for page_number, (rows, cols) in expected_shapes.items():
        tables = _page_tables(doc.pages[page_number - 1])
        if len(tables) != 1:
            errors.append(f"page {page_number}: expected 1 table, got {len(tables)}")
            continue
        table = tables[0]
        if len(table.rows or []) != rows or table_columns(table) != cols:
            errors.append(
                f"page {page_number}: expected {rows}x{cols} table, "
                f"got {len(table.rows or [])}x{table_columns(table)}"
            )
    for page_number, needles in (
        (69, ("\u0410\u043c\u0443\u0440\u0441\u043a\u0430\u044f \u043e\u0431\u043b\u0430\u0441\u0442\u044c", "\u0421\u0430\u0445\u0430\u043b\u0438\u043d\u0441\u043a\u0430\u044f \u043e\u0431\u043b\u0430\u0441\u0442\u044c")),
        (207, ("\u0423\u0440\u043e\u0432\u0435\u043d\u044c \u0431\u044e\u0434\u0436\u0435\u0442\u0430",)),
        (257, ("\u0420\u043e\u0441\u0430\u0442\u043e\u043c", "\u0410\u0420\u041c\u0417", "\u0422\u0412\u042d\u041b")),
    ):
        tables = _page_tables(doc.pages[page_number - 1])
        if tables:
            text = "\n".join(_cell_texts(tables[0]))
            for needle in needles:
                if needle not in text:
                    errors.append(f"page {page_number}: table missing {needle!r}")

    # Header background fill split into strips must still register on the cell.
    page225_tables = _page_tables(doc.pages[224])
    if page225_tables:
        first = page225_tables[0].cells[0][0] if page225_tables[0].cells else None
        if not first or (first.fill or "").upper() != "#8DB3E2":
            errors.append(f"page 225: header fill lost ({(first.fill if first else None)!r})")

    # Figure/chart pages.
    page81 = doc.pages[80]
    if _page_tables(page81):
        errors.append("page 81: chart grid was extracted as a table")
    images81 = _image_blocks(page81)
    if len(images81) != 1:
        errors.append(f"page 81: expected 1 chart image, got {len(images81)}")
    elif images81[0].bbox[1] > 125.0 or images81[0].bbox[3] < 300.0:
        errors.append(f"page 81: chart crop clips labels ({images81[0].bbox})")
    if "1%188000000" in page_plain_text(page81):
        errors.append("page 81: chart value labels leaked into paragraphs")

    for page_number in (83, 101):
        images = _image_blocks(doc.pages[page_number - 1])
        if len(images) != 1:
            errors.append(f"page {page_number}: expected 1 chart image, got {len(images)}")
            continue
        try:
            from PIL import Image

            with Image.open(io.BytesIO(images[0].image.data)) as image:
                corner = image.convert("RGB").getpixel((0, 0))
            if not all(channel > 245 for channel in corner):
                errors.append(
                    f"page {page_number}: transparent chart background is not white: {corner}"
                )
        except Exception as exc:
            errors.append(f"page {page_number}: image decode failed: {exc}")

    if len(_image_blocks(doc.pages[83])) != 1:
        errors.append(f"page 84: expected 1 merged chart image, got {len(_image_blocks(doc.pages[83]))}")

    page170 = doc.pages[169]
    images170 = _image_blocks(page170)
    if len(images170) != 1:
        errors.append(f"page 170: expected 1 in-page image, got {len(images170)}")
    elif images170[0].bbox[1] < -0.5 or images170[0].bbox[3] > page170.height + 0.5:
        errors.append(f"page 170: off-page image leaked ({images170[0].bbox})")

    images251 = _image_blocks(doc.pages[250])
    if len(images251) != 1:
        errors.append(f"page 251: expected 1 chart image, got {len(images251)}")
    elif images251[0].bbox[0] > 61.0 or images251[0].bbox[2] < 354.0:
        errors.append(f"page 251: chart labels were not absorbed ({images251[0].bbox})")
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
