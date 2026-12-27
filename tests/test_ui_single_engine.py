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
