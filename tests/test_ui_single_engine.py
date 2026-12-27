"""Static guards for the single-engine desktop shell (no engine pack, clean UI)."""

from __future__ import annotations

from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def test_desktop_backend_has_no_engine_pack():
    main_rs = (ROOT / "desktop/src-tauri/src/main.rs").read_text(encoding="utf-8")
    for needle in (
        "ENGINE_PACK_",
        "EnginePackStatus",
        "engine_pack_status",
        "install_engine_pack",
        "remove_engine_pack",
        "engine_pack_dir",
        "emit_pack_progress",
        "engine-pack-progress",
        r"pack\python\python.exe",
        'join("pack")',
    ):
        assert needle not in main_rs, needle
    # Backend always starts the bundled Python sidecar.
    assert "find_sidecar" in main_rs
    assert '"pdftoall-api.exe"' in main_rs
    hooks = (ROOT / "desktop/src-tauri/installer-hooks.nsh").read_text(encoding="utf-8")
    assert 'RMDir /r "$LOCALAPPDATA\\PdfToAll\\engines"' in hooks
    assert 'RMDir /r "$LOCALAPPDATA\\PdfToAll\\unidoc"' in hooks


def test_ui_has_no_engine_controls_and_bootstrap_status():
    html = (ROOT / "desktop/web/index.html").read_text(encoding="utf-8")
    for forbidden in (
        'id="engine-select"',
        'id="engine-hint"',
        'id="engine-pack-block"',
        'id="engine-pack-install"',
        'id="engine-pack-status"',
        'id="unidoc-pack-block"',
        'id="unidoc-pack-status"',
        'id="unidoc-pack-install"',
        'id="unidoc-pack-remove"',
        "docling",
        "marker",
        "engine pack",
    ):
        assert forbidden not in html, forbidden
    for required in (
        'id="unidoc-bootstrap"',
        'id="unidoc-bootstrap-status"',
        'id="unidoc-bootstrap-retry"',
        'id="docx-mode-select"',
        'id="fmt-docx"',
        'id="sidebar-footer"',
    ):
        assert required in html, required
    assert "v0.1.36" not in html


def test_app_js_auto_installs_unidoc_and_uses_unidoc_jobs():
    js = (ROOT / "desktop/web/app.js").read_text(encoding="utf-8")
    for forbidden in (
        "ENGINE_HINTS",
        "updateEngineHint",
        "engine-pack",
        "enginePack",
        "unidoc-pack-install",
        "unidoc-pack-remove",
        "onUnidocInstallClick",
        "onUnidocRemoveClick",
        "docling",
        "marker",
    ):
        assert forbidden not in js, forbidden
    for required in (
        "async function ensureUnidocPack",
        "/unidoc-pack",
        "/unidoc-pack/install",
        "unidoc-bootstrap-status",
        "unidoc-bootstrap-retry",
        "engine = 'unidoc'",
        "fd.append('engine', engine)",
        "ensureUnidocPack(",
        "$('sidebar-footer')",
    ):
        assert required in js, required
