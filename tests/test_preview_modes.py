"""Regression tests for DOCX preview mode classification and renderer markers."""

# ruff: noqa: RUF001  (Cyrillic test strings contain visually confusable letters)

from __future__ import annotations

import json
import shutil
import subprocess
import zipfile
from pathlib import Path

import pytest
from docx import Document as DocxDocument
from docx.enum.text import WD_ALIGN_PARAGRAPH, WD_TAB_ALIGNMENT
from docx.oxml import OxmlElement
from docx.oxml.ns import qn
from docx.shared import Pt

from pdftoall import convert

ROOT = Path(__file__).resolve().parents[1]


def _edge_path() -> Path | None:
    for candidate in (
        Path(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
        Path(r"C:\Program Files\Microsoft\Edge\Application\msedge.exe"),
    ):
        if candidate.is_file():
            return candidate
    found = shutil.which("msedge") or shutil.which("microsoft-edge")
    return Path(found) if found else None


def test_docx_core_category_marks_flow_and_layout(header_footer_pdf, tmp_path):
    flow = convert(
        header_footer_pdf, str(tmp_path), ("docx",), stem="flow", docx_mode="flow"
    )["docx"]
    layout = convert(
        header_footer_pdf, str(tmp_path), ("docx",), stem="layout", docx_mode="layout"
    )["docx"]
    assert DocxDocument(flow).core_properties.category == "PdfToAll DOCX flow"
    assert DocxDocument(layout).core_properties.category == "PdfToAll DOCX layout"


def test_layout_preview_does_not_claim_flow_with_furniture(header_footer_pdf, tmp_path):
    edge = _edge_path()
    if edge is None:
        pytest.skip("Microsoft Edge is required for the headless preview test")
    flow = Path(
        convert(
            header_footer_pdf, str(tmp_path), ("docx",), stem="flow", docx_mode="flow"
        )["docx"]
    )
    layout = Path(
        convert(
            header_footer_pdf,
            str(tmp_path),
            ("docx",),
            stem="layout",
            docx_mode="layout",
        )["docx"]
    )
    with zipfile.ZipFile(flow) as zf:
        flow_xml = zf.read("word/document.xml").decode("utf-8")
    assert "<w:pict" in flow_xml
    assert "<w:txbxContent" in flow_xml
    work = tmp_path / "preview"
    work.mkdir()
    shutil.copyfile(ROOT / "desktop/web/vendor/jszip.min.js", work / "jszip.min.js")
    shutil.copyfile(ROOT / "desktop/web/layout-preview.js", work / "layout-preview.js")
    shutil.copyfile(flow, work / "flow.docx")
    shutil.copyfile(layout, work / "layout.docx")
    html = """<!doctype html><html><head><meta charset="utf-8">
<script src="./jszip.min.js"></script></head><body>
<pre id="info"></pre>
<script type="module">
import { tryRenderLayoutDocx } from './layout-preview.js';
const out = {};
for (const name of ['flow', 'layout']) {
  const data = await (await fetch(`./${name}.docx`)).arrayBuffer();
  const host = document.createElement('div');
  try {
    out[name] = await tryRenderLayoutDocx(data, host);
  } catch (e) {
    out[name] = 'ERR:' + (e && e.message || e);
  }
}
document.getElementById('info').textContent = JSON.stringify(out);
</script></body></html>"""
    (work / "preview.html").write_text(html, encoding="utf-8")
    proc = subprocess.run(
        [
            str(edge),
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--disable-dev-shm-usage",
            "--allow-file-access-from-files",
            "--virtual-time-budget=8000",
            "--dump-dom",
            (work / "preview.html").as_uri(),
        ],
        capture_output=True,
        text=True,
        timeout=120,
    )
    dom = proc.stdout
    marker = '<pre id="info">'
    assert marker in dom, dom[-800:]
    raw = dom.split(marker, 1)[1].split("</pre>", 1)[0]
    result = json.loads(raw.replace("&quot;", '"'))
    assert result["flow"] is False, result
    assert result["layout"] is True, result


def test_flow_preview_restores_character_spacing_and_tab_stops(tmp_path):
    edge = _edge_path()
    if edge is None:
        pytest.skip("Microsoft Edge is required for the headless preview test")
    app_js = (ROOT / "desktop/web/app.js").read_text(encoding="utf-8")
    assert "from './flow-preview-fix.js'" in app_js
    assert "word/document.xml" in app_js

    document = DocxDocument()
    section = document.sections[0]
    section.page_width = Pt(595)
    section.page_height = Pt(842)
    section.left_margin = Pt(72)
    section.right_margin = Pt(24)
    heading = document.add_paragraph()
    heading.alignment = WD_ALIGN_PARAGRAPH.CENTER
    heading.paragraph_format.left_indent = Pt(38.65)
    heading.paragraph_format.right_indent = Pt(24.3)
    heading_run = heading.add_run(
        "МУНИЦИПАЛЬНОЕ АВТОНОМНОЕ ОБЩЕОБРАЗОВАТЕЛЬНОЕ УЧРЕЖДЕНИЕ"
    )
    heading_run.bold = True
    heading_run.font.name = "Arial"
    heading_run.font.size = Pt(12.5)
    spacing = OxmlElement("w:spacing")
    spacing.set(qn("w:val"), "-16")
    heading_run._r.get_or_add_rPr().append(spacing)
    row = document.add_paragraph()
    row.paragraph_format.tab_stops.add_tab_stop(Pt(93.55), WD_TAB_ALIGNMENT.LEFT)
    row.paragraph_format.tab_stops.add_tab_stop(Pt(343.0), WD_TAB_ALIGNMENT.LEFT)
    leading_tab = row.add_run()
    leading_tab._r.append(OxmlElement("w:tab"))
    for text in ("СОГЛАСОВАНО", "УТВЕРЖДЕНО"):
        run = row.add_run(text)
        run.font.name = "Arial"
        run.font.size = Pt(12.5)
        if text == "СОГЛАСОВАНО":
            tab_run = row.add_run()
            tab_run._r.append(OxmlElement("w:tab"))

    work = tmp_path / "flow-preview"
    work.mkdir()
    for name in ("jszip.min.js", "docx-preview.min.js"):
        shutil.copyfile(ROOT / "desktop/web/vendor" / name, work / name)
    shutil.copyfile(
        ROOT / "desktop/web/flow-preview-fix.js", work / "flow-preview-fix.js"
    )
    document.save(work / "preview.docx")
    html = """<!doctype html><html><head><meta charset="utf-8">
<script src="./jszip.min.js"></script>
<script src="./docx-preview.min.js"></script></head><body>
<pre id="info"></pre>
<script type="module">
import { fixFlowPreview } from './flow-preview-fix.js';
const out = {};
try {
  const buf = await (await fetch('./preview.docx')).arrayBuffer();
  const zip = await JSZip.loadAsync(buf);
  const xmlText = await zip.file('word/document.xml').async('string');
  const styleHost = document.createElement('div');
  styleHost.style.display = 'none';
  const bodyHost = document.createElement('div');
  document.body.appendChild(styleHost);
  document.body.appendChild(bodyHost);
  await window.docx.renderAsync(buf, bodyHost, styleHost, {
    className: 'docx', inWrapper: true, breakPages: true, experimental: true,
  });
  fixFlowPreview(bodyHost, styleHost, xmlText);
  const ps = [...bodyHost.querySelectorAll('section.docx > article > p')];
  const heading = ps[0];
  const row = ps[1];
  const headingSpans = [...heading.querySelectorAll('span[style*="font-family"]')];
  const rowSpans = [...row.querySelectorAll('span[style*="font-family"]')];
  const parentLeft = row.parentElement.getBoundingClientRect().left;
  out.headingLetterSpacing = headingSpans.length
    ? getComputedStyle(headingSpans[0]).letterSpacing : null;
  out.headingHeight = heading.getBoundingClientRect().height;
  out.headingLineHeight = parseFloat(getComputedStyle(heading).lineHeight);
  out.headingWidth = heading.getBoundingClientRect().width;
  out.headingSpanWidth = headingSpans[0]
    ? headingSpans[0].getBoundingClientRect().width : null;
  out.rowWhiteSpace = row.style.whiteSpace;
  out.rowTabs = [...row.children]
    .filter((child) => child.style.display === 'inline-block')
    .map((child) => child.style.width);
  out.firstLeft = rowSpans[0]
    ? rowSpans[0].getBoundingClientRect().left - parentLeft : null;
  out.secondLeft = rowSpans[1]
    ? rowSpans[1].getBoundingClientRect().left - parentLeft : null;
  out.ok = true;
} catch (error) {
  out.error = String(error && error.stack || error);
}
document.getElementById('info').textContent = JSON.stringify(out);
</script></body></html>"""
    (work / "preview.html").write_text(html, encoding="utf-8")
    proc = subprocess.run(
        [
            str(edge),
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--disable-dev-shm-usage",
            "--allow-file-access-from-files",
            "--virtual-time-budget=8000",
            "--dump-dom",
            (work / "preview.html").as_uri(),
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=120,
    )
    dom = proc.stdout
    marker = '<pre id="info">'
    assert marker in dom, dom[-800:]
    raw = dom.split(marker, 1)[1].split("</pre>", 1)[0]
    result = json.loads(raw.replace("&quot;", '"'))
    assert result.get("ok") is True, result
    assert result["headingLetterSpacing"].startswith("-1.0666"), result
    assert result["headingHeight"] < result["headingLineHeight"] * 1.5, result
    assert result["headingSpanWidth"] <= result["headingWidth"] + 1.0, result
    assert result["rowWhiteSpace"] == "nowrap", result
    assert len(result["rowTabs"]) == 2, result
    assert abs(result["firstLeft"] - 93.55 * 96 / 72) < 2.0, result
    assert abs(result["secondLeft"] - 343.0 * 96 / 72) < 2.0, result
