"""Single-engine routing: UniDoc is the only product parser/OCR engine."""

from __future__ import annotations

import importlib

import pytest

from pdftoall import engines
from pdftoall.engines import EngineError, available_engines, get_engine, resolve_engine


def _mock_detect(monkeypatch, **fields):
    convert_mod = importlib.import_module("pdftoall.convert")
    info = {
        "scanned": False,
        "multi_column": False,
        "dominant_merged_table": False,
        "recommended_engine": "unidoc",
    }
    info.update(fields)
    monkeypatch.setattr(convert_mod, "detect", lambda src: dict(info))


def _mock_available(monkeypatch, **flags):
    available = {"native": True, "unidoc": False}
    available.update(flags)
    monkeypatch.setattr(engines, "available_engines", lambda: dict(available))


def test_available_engines_and_registry_exclude_third_party(monkeypatch):
    monkeypatch.setattr(engines, "_unidoc_bin", lambda: "unidoc-engine.exe")
    available = available_engines()
    assert available == {"native": True, "unidoc": True}
    assert set(engines.ENGINES) == {"native", "unidoc"}
    assert "docling" not in engines.ENGINES and "marker" not in engines.ENGINES


@pytest.mark.parametrize(
    "fields",
    [
        {"scanned": False, "multi_column": False, "dominant_merged_table": False},
        {"scanned": False, "multi_column": True, "dominant_merged_table": False},
        {"scanned": False, "multi_column": False, "dominant_merged_table": True},
        {"scanned": True, "multi_column": False, "dominant_merged_table": False},
    ],
)
def test_resolve_engine_auto_always_unidoc_when_installed(monkeypatch, fields):
    _mock_detect(monkeypatch, **fields)
    _mock_available(monkeypatch, unidoc=True)
    assert resolve_engine("auto", "input.pdf") == "unidoc"


def test_resolve_engine_auto_does_not_duplicate_parse_via_detect(monkeypatch):
    convert_mod = importlib.import_module("pdftoall.convert")

    def fail_detect(src):
        raise AssertionError("resolve_engine(auto) must not run the diagnostic native detect()")

    monkeypatch.setattr(convert_mod, "detect", fail_detect)
    _mock_available(monkeypatch, unidoc=True)
    assert resolve_engine("auto", "large.pdf") == "unidoc"
    _mock_available(monkeypatch, unidoc=False)
    with pytest.raises(EngineError, match="UniDoc"):
        resolve_engine("auto", "large.pdf")


def test_resolve_engine_auto_requires_unidoc(monkeypatch):
    _mock_detect(monkeypatch, scanned=True)
    _mock_available(monkeypatch, unidoc=False)
    with pytest.raises(EngineError, match="UniDoc") as excinfo:
        resolve_engine("auto", "scan.pdf")
    assert "install" in str(excinfo.value).lower() or "установ" in str(excinfo.value).lower()


@pytest.mark.parametrize("name", ["docling", "marker"])
def test_removed_engines_rejected(name, monkeypatch):
    _mock_available(monkeypatch)
    with pytest.raises(EngineError, match=r"removed|удал"):
        resolve_engine(name, "input.pdf")
    with pytest.raises(EngineError, match=r"removed|удал"):
        get_engine(name)


def test_detect_recommends_unidoc(sample_pdf, two_column_pdf):
    from pdftoall.convert import detect

    sample_info = detect(sample_pdf)
    assert sample_info["recommended_engine"] == "unidoc"
    assert sample_info["scanned"] is False
    assert sample_info["tables"] >= 2

    column_info = detect(two_column_pdf)
    assert column_info["columns"] == 2
    assert column_info["multi_column"] is True
    assert column_info["recommended_engine"] == "unidoc"


def test_parse_auto_on_digital_pdf_requires_unidoc(sample_pdf, monkeypatch):
    from pdftoall import parse

    monkeypatch.setattr(engines, "_unidoc_bin", lambda: None)
    with pytest.raises(EngineError, match="UniDoc"):
        parse(sample_pdf, engine="auto")


def test_parse_auto_on_digital_pdf_uses_unidoc_when_installed(sample_pdf, monkeypatch):
    import json
    import subprocess

    from pdftoall import parse

    payload = {
        "schema": "pdftoall-document/1",
        "source": sample_pdf,
        "title": "Auto UniDoc",
        "scanned": False,
        "pages": [
            {
                "number": 1,
                "width": 595.0,
                "height": 842.0,
                "blocks": [{"kind": "heading", "text": "Auto UniDoc", "bbox": [10, 10, 200, 30]}],
            }
        ],
    }
    calls = []

    def run(cmd, **kwargs):
        calls.append(cmd)
        return subprocess.CompletedProcess(cmd, 0, stdout=json.dumps(payload).encode(), stderr=b"")

    monkeypatch.setattr(engines, "_unidoc_bin", lambda: "unidoc-engine.exe")
    monkeypatch.setattr(engines.subprocess, "run", run)
    doc = parse(sample_pdf, engine="auto")
    assert doc.engine == "unidoc"
    assert doc.title == "Auto UniDoc"
    assert calls and calls[0][:3] == ["unidoc-engine.exe", "parse", sample_pdf]
