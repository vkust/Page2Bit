#!/usr/bin/env python3
"""Cross-language parity check: Python PdfToAll vs the Rust `pdftoall` binary.

Compares DOCX (layout strict, flow reported unless --strict-flow), Markdown,
XLSX (openpyxl) and PPTX (python-pptx) outputs for PDFs/images.

Usage:
    python crates/page2bit-core/scripts/parity_check.py --rust-bin <pdftoall.exe> [files...]

Without files it checks `samples/quarterly-review.pdf` and a generated PNG.
Python outputs are rendered one format per call so Python-side mutations of a
shared Document (attach_word_positions, layout cell font_size fallback) do not
leak between formats.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "src"))

from lxml import etree  # noqa: E402

FORMATS = ("docx", "xlsx", "pptx", "md")


def compare_el(a, b, path="root"):
    if etree.QName(a).localname != etree.QName(b).localname:
        return f"{path}: tag {etree.QName(a).localname} != {etree.QName(b).localname}"
    if dict(a.attrib) != dict(b.attrib):
        ka, kb = dict(a.attrib), dict(b.attrib)
        diffs = {k: (ka.get(k), kb.get(k)) for k in sorted(set(ka) | set(kb)) if ka.get(k) != kb.get(k)}
        return f"{path}: attrs differ {diffs}"
    ta, tb = (a.text or "").strip(), (b.text or "").strip()
    if ta != tb:
        return f"{path}: text {ta[:80]!r} != {tb[:80]!r}"
    ca, cb = list(a), list(b)
    if len(ca) != len(cb):
        return f"{path}: children {len(ca)} != {len(cb)}"
    for i, (x, y) in enumerate(zip(ca, cb)):
        diff = compare_el(x, y, f"{path}/{etree.QName(x).localname}[{i}]")
        if diff:
            return diff
    return None


def media_parts(path):
    with zipfile.ZipFile(path) as zf:
        return {
            name.rsplit("/", 1)[-1]: zf.read(name)
            for name in zf.namelist()
            if "/media/" in name
        }


def compare_docx(py_path, rs_path):
    parts = ("word/document.xml", "word/styles.xml", "word/numbering.xml", "docProps/core.xml")
    with zipfile.ZipFile(py_path) as zp, zipfile.ZipFile(rs_path) as zr:
        diffs = []
        for part in parts:
            if part not in zp.namelist() or part not in zr.namelist():
                diffs.append(f"missing {part}")
                continue
            ep = etree.fromstring(zp.read(part))
            er = etree.fromstring(zr.read(part))
            diff = compare_el(ep, er)
            if diff:
                diffs.append(f"{part}: {diff[:240]}")
    mp, mr = media_parts(py_path), media_parts(rs_path)
    if sorted(mp) != sorted(mr):
        diffs.append(f"media names {sorted(mp)} != {sorted(mr)}")
    elif mp != mr:
        diffs.append("media bytes differ")
    return diffs


def cell_sig(cell):
    font = cell.font
    fill = cell.fill
    border = cell.border

    def color(obj):
        return str(obj.rgb) if obj is not None and obj.type == "rgb" else None

    return (
        cell.value,
        font.name,
        font.sz,
        bool(font.b),
        bool(font.i),
        color(font.color),
        fill.fill_type,
        color(fill.fgColor) if fill.fill_type else None,
        cell.alignment.horizontal,
        cell.alignment.vertical,
        bool(cell.alignment.wrap_text),
        cell.number_format,
        tuple(
            (getattr(border, side).style, color(getattr(border, side).color))
            for side in ("left", "right", "top", "bottom")
        ),
    )


def compare_xlsx(py_path, rs_path):
    from openpyxl import load_workbook

    wa, wb = load_workbook(py_path), load_workbook(rs_path)
    diffs = []
    if wa.sheetnames != wb.sheetnames:
        return [f"sheets {wa.sheetnames} != {wb.sheetnames}"]
    for name in wa.sheetnames:
        sa, sb = wa[name], wb[name]
        if (sa.max_row, sa.max_column) != (sb.max_row, sb.max_column):
            diffs.append(f"{name}: dims {(sa.max_row, sa.max_column)} != {(sb.max_row, sb.max_column)}")
            continue
        if sorted(map(str, sa.merged_cells.ranges)) != sorted(map(str, sb.merged_cells.ranges)):
            diffs.append(f"{name}: merges differ")
        widths_a = {k: v.width for k, v in sa.column_dimensions.items()}
        widths_b = {k: v.width for k, v in sb.column_dimensions.items()}
        if widths_a != widths_b:
            diffs.append(f"{name}: column widths differ")
        for row in range(1, sa.max_row + 1):
            for col in range(1, sa.max_column + 1):
                if cell_sig(sa.cell(row, col)) != cell_sig(sb.cell(row, col)):
                    diffs.append(f"{name}: R{row}C{col} differs")
                    if len(diffs) >= 8:
                        return diffs
    if sorted(p for p in media_parts(py_path)) != sorted(media_parts(rs_path)):
        diffs.append("media names differ")
    return diffs


def shape_sig(shape):
    if shape.has_table:
        table = [[cell.text for cell in row.cells] for row in shape.table.rows]
    else:
        table = None
    return (
        str(shape.shape_type),
        shape.left,
        shape.top,
        shape.width,
        shape.height,
        shape.text if shape.has_text_frame else None,
        table,
    )


def compare_pptx(py_path, rs_path):
    from pptx import Presentation

    pa, pb = Presentation(py_path), Presentation(rs_path)
    diffs = []
    if len(pa.slides) != len(pb.slides):
        return [f"slides {len(pa.slides)} != {len(pb.slides)}"]
    for index, (sa, sb) in enumerate(zip(pa.slides, pb.slides), start=1):
        sha, shb = list(sa.shapes), list(sb.shapes)
        if len(sha) != len(shb):
            diffs.append(f"slide {index}: shapes {len(sha)} != {len(shb)}")
            continue
        for k, (xa, xb) in enumerate(zip(sha, shb)):
            if shape_sig(xa) != shape_sig(xb):
                diffs.append(f"slide {index}: shape {k} differs")
                if len(diffs) >= 8:
                    return diffs
    if sorted(media_parts(py_path)) != sorted(media_parts(rs_path)):
        diffs.append("media names differ")
    return diffs


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--rust-bin", required=True)
    parser.add_argument("--strict-flow", action="store_true")
    parser.add_argument("--engine", default="auto")
    parser.add_argument("files", nargs="*")
    args = parser.parse_args()

    from pdftoall.convert import convert as py_convert

    rust_bin = str(Path(args.rust_bin).resolve())
    files = [Path(p) for p in args.files]
    if not files:
        sample = ROOT / "samples" / "quarterly-review.pdf"
        if sample.is_file():
            files.append(sample)
        tmp = Path(tempfile.mkdtemp(prefix="pdftoall-parity-"))
        try:
            from PIL import Image

            image = tmp / "photo.png"
            Image.new("RGB", (320, 200), (230, 240, 250)).save(image)
            files.append(image)
        except Exception:
            pass
    else:
        tmp = Path(tempfile.mkdtemp(prefix="pdftoall-parity-"))

    failures = 0
    try:
        for source in files:
            engine = "native" if source.suffix.lower() in (".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tif", ".tiff", ".gif") else args.engine
            print(f"== {source} (engine={engine})")
            for mode in ("layout", "flow"):
                work = tmp / f"{source.stem}-{mode}"
                py_dir, rs_dir = work / "py", work / "rs"
                py_dir.mkdir(parents=True)
                rs_dir.mkdir(parents=True)
                for fmt in FORMATS:
                    py_convert(str(source), str(py_dir), (fmt,), engine=engine, docx_mode=mode)
                proc = subprocess.run(
                    [
                        rust_bin,
                        "convert",
                        str(source),
                        "-o",
                        str(rs_dir),
                        "-f",
                        ",".join(FORMATS),
                        "-e",
                        engine,
                        "--docx-mode",
                        mode,
                    ],
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                    errors="replace",
                )
                if proc.returncode != 0:
                    print(f"  {mode}: RUST FAILED rc={proc.returncode} {proc.stderr[:400]}")
                    failures += 1
                    continue
                stem = source.stem
                results = {}
                results["docx"] = compare_docx(py_dir / f"{stem}.docx", rs_dir / f"{stem}.docx")
                py_md = (py_dir / f"{stem}.md").read_bytes()
                rs_md = (rs_dir / f"{stem}.md").read_bytes()
                # Python Path.write_text uses CRLF on Windows; compare text content.
                py_md = py_md.replace(b"\r\n", b"\n")
                rs_md = rs_md.replace(b"\r\n", b"\n")
                results["md"] = [] if py_md == rs_md else [f"bytes differ ({len(py_md)} != {len(rs_md)})"]
                try:
                    results["xlsx"] = compare_xlsx(py_dir / f"{stem}.xlsx", rs_dir / f"{stem}.xlsx")
                except Exception as exc:
                    results["xlsx"] = [f"compare error: {exc}"]
                try:
                    results["pptx"] = compare_pptx(py_dir / f"{stem}.pptx", rs_dir / f"{stem}.pptx")
                except Exception as exc:
                    results["pptx"] = [f"compare error: {exc}"]
                for fmt in FORMATS:
                    diffs = results[fmt]
                    strict = not (fmt == "docx" and mode == "flow" and not args.strict_flow)
                    if not diffs:
                        print(f"  {mode} {fmt}: EQUAL")
                    elif strict:
                        print(f"  {mode} {fmt}: DIFF {diffs[:3]}")
                        failures += 1
                    else:
                        print(
                            f"  {mode} {fmt}: KNOWN-DIFF (flow PDFium vs pdfplumber word boxes) {diffs[:1]}"
                        )
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    print("PARITY OK" if failures == 0 else f"PARITY FAILURES: {failures}")
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
