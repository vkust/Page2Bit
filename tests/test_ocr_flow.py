"""Regression tests for OCR-derived flow blocks (plan scans)."""

from __future__ import annotations

import pytest

from pdftoall.model import Block, TableCell, TextLine, TextRun, cell_visual_lines


def _ocr_cell() -> TableCell:
    style = {"font_name": "Arial", "font_size": 11.0, "color": "#000000"}
    return TableCell(
        text=(
            "Разработка и утверждение\n"
            "«Плана работы по\n"
            "противодействию коррупции\n"
            "на 2027 год»"
        ),
        bbox=(113.6, 166.2, 290.1, 223.4),
        font_name="Arial",
        font_size=11.0,
        align="left",
        pad_left=9.16,
        pad_right=2.0,
        runs=[
            TextRun(text="Разработка и утверждение", **style),
            TextRun(text="\n"),
            TextRun(text="«Плана работы по", **style),
            TextRun(text="\n"),
            TextRun(text="противодействию коррупции", **style),
            TextRun(text="\n"),
            TextRun(text="на 2027 год»", **style),
        ],
    )


def test_cell_visual_lines_splits_newline_runs_from_unidoc():
    cell = _ocr_cell()
    lines = cell_visual_lines(cell)
    assert ["".join(run.text for run in line) for line in lines] == [
        "Разработка и утверждение",
        "«Плана работы по",
        "противодействию коррупции",
        "на 2027 год»",
    ]


def test_fit_cell_font_size_uses_visual_lines_not_joined_cell_text(monkeypatch):
    from pdftoall.render import docx_layout

    monkeypatch.setattr(
        docx_layout,
        "_measure_word_width",
        lambda text, font, size, bold, italic: len(text) * size * 0.54,
    )
    cell = _ocr_cell()
    # Cell width 176.5 - 9.16/3/0.8 padding leaves ~163.5pt; the widest visual
    # line fits at 11pt instead of shrinking the whole cell to the 7pt floor.
    assert docx_layout._fit_cell_font_size(cell, "Arial", 11.0, 163.5) == 11.0


def test_ocr_cell_pitch_caps_engine_pitch_to_fixed_row_height():
    from pdftoall.render.docx import _cell_line_pitch

    cell = _ocr_cell()
    cell.bbox = (113.6, 166.2, 290.1, 206.2)  # 40pt row
    cell.line_pitch = 14.03
    pitch = _cell_line_pitch(cell, 4, 11.0)
    assert pitch == pytest.approx((40.0 - 1.5) / 4.0)


def test_flow_table_drops_trailing_tiny_empty_row(tmp_path):
    from docx import Document as Docx

    from pdftoall.model import Document, Page, Table
    from pdftoall.render import render_docx

    header = TableCell(text="Header", bbox=(10.0, 10.0, 210.0, 30.0))
    table = Table(
        rows=[["Header"], [""]],
        col_edges=[10.0, 210.0],
        row_edges=[10.0, 30.0, 32.0],
        cells=[[header], [None]],
    )
    block = Block(kind="table", bbox=(10.0, 10.0, 210.0, 32.0), table=table)
    doc = Document(
        pages=[Page(number=1, width=300.0, height=200.0, blocks=[block])],
        engine="unidoc",
    )
    out = tmp_path / "tiny-row.docx"
    render_docx(doc, str(out), mode="flow")
    rendered = Docx(str(out))
    assert len(rendered.tables) == 1
    assert len(rendered.tables[0].rows) == 1


def test_flow_docx_anchors_ocr_decoration_background(tmp_path):
    import io
    import zipfile

    from docx import Document as Docx
    from PIL import Image

    from pdftoall.model import Document, ImageAsset, Page
    from pdftoall.render import render_docx

    image = Image.new("RGBA", (40, 40), (0, 0, 0, 0))
    for y in range(10, 20):
        for x in range(10, 20):
            image.putpixel((x, y), (40, 90, 200, 255))
    buffer = io.BytesIO()
    image.save(buffer, format="PNG")
    page = Page(
        number=1,
        width=595.0,
        height=842.0,
        blocks=[Block(kind="paragraph", text="Text", bbox=(40.0, 60.0, 300.0, 80.0))],
        background=ImageAsset(data=buffer.getvalue(), ext="png", width=40, height=40),
    )
    path = tmp_path / "ocr-background.docx"
    render_docx(Document(pages=[page], engine="unidoc"), str(path), mode="flow")
    rendered = Docx(str(path))
    assert len(rendered.inline_shapes) == 0
    with zipfile.ZipFile(path) as archive:
        media = [name for name in archive.namelist() if name.startswith("word/media/")]
    assert len(media) == 1
    xml = rendered.element.xml
    assert xml.count("<wp:anchor") == 1
    assert 'behindDoc="1"' in xml


def test_ocr_line_baseline_skips_positive_space_stretching(monkeypatch):
    from pdftoall.render import docx as docx_render
    from pdftoall.render import docx_layout

    monkeypatch.setattr(
        docx_layout, "_measure_line_width", lambda *args, **kwargs: 100.0
    )
    runs = [TextRun(text="A B C", font_name="Arial", font_size=12.0)]
    line = TextLine(
        text="A B C",
        bbox=(50.0, 10.0, 150.0, 22.0),
        baseline=0.0,
        font_name="Arial",
        font_size=12.0,
        runs=runs,
    )
    block = Block(
        kind="paragraph",
        text="A B C",
        bbox=(50.0, 10.0, 150.0, 22.0),
        font_name="Arial",
        font_size=12.0,
        lines=[line],
    )
    # OCR boxes are wider than glyphs (detector padding); positive tracking
    # would stretch word spaces into huge gaps. Digital lines keep the plan.
    assert docx_render._line_spacing_plan(
        line, block, runs, "Arial", 12.0, target_width=150.0
    ) == (0, None)
    line.baseline = 20.0
    char_spacing, space_spacing = docx_render._line_spacing_plan(
        line, block, runs, "Arial", 12.0, target_width=150.0
    )
    assert char_spacing > 0 or space_spacing is not None
