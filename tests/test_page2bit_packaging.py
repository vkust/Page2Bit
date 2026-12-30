"""Static checks that the native Page2Bit release has no WebView2/Tauri left."""

from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def _read(relative: str) -> str:
    return (ROOT / relative).read_text(encoding="utf-8")


def _cargo_lock_packages(lock_text: str) -> list[str]:
    names: list[str] = []
    for block in lock_text.split("[[package]]")[1:]:
        match = re.search(r'(?m)^name = "([^"]+)"', block)
        if match:
            names.append(match.group(1))
    return names


def test_legacy_webview_shell_is_gone():
    assert not (ROOT / "desktop").exists()
    assert not (ROOT / "packaging" / "build-sidecar.ps1").exists()
    cargo_toml = _read("Cargo.toml")
    assert not re.search(r'exclude\s*=\s*\[[^\]]*"desktop"', cargo_toml)


def test_page2bit_installer_has_native_integration_and_no_webview():
    nsi = _read("packaging/page2bit.nsi")
    assert 'integrate install' in nsi
    assert 'integrate uninstall' in nsi
    assert 'RMDir /r "$INSTDIR"' in nsi
    assert 'RMDir /r "$LOCALAPPDATA\\Page2Bit"' in nsi
    assert "LogicLib.nsh" in nsi
    assert "ExecWait" in nsi and "$0" in nsi and "Abort" in nsi
    assert not re.search(r"(?im)^\s*(?:RMDir|Delete)[^\n]*PdfToAll", nsi)
    lowered = nsi.lower()
    assert "webview2" not in lowered
    assert "tauri" not in lowered


def test_version_tooling_has_no_tauri_metadata():
    version_py = _read("packaging/version.py")
    lowered = version_py.lower()
    for forbidden in ("tauri.conf.json", "src-tauri", "@tauri-apps", "desktop/src-tauri"):
        assert forbidden not in lowered
    assert "page2bit-core" in lowered
    assert "page2bit-viewer" in lowered


def test_version_check_fails_when_workspace_package_missing_from_lock(tmp_path, monkeypatch):
    import importlib.util

    spec = importlib.util.spec_from_file_location(
        "page2bit_version_tool", ROOT / "packaging" / "version.py"
    )
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    version = module.canonical_version()
    blocks = [
        f'[[package]]\nname = "{name}"\nversion = "{version}"\n'
        for name in module.WORKSPACE_PACKAGES
        if name != "page2bit-viewer"
    ]
    lock = tmp_path / "Cargo.lock"
    lock.write_text("\n".join(blocks), encoding="utf-8")
    monkeypatch.setattr(module, "WORKSPACE_LOCK", lock)
    errors = module.check()
    assert any(
        "page2bit-viewer" in error and "missing" in error for error in errors
    ), errors


def test_release_workflow_builds_page2bit_only():
    workflow = _read(".github/workflows/release.yml")
    lowered = workflow.lower()
    assert "tauri" not in lowered
    assert "desktop-installers" not in lowered
    assert not re.search(r"(?m)^  desktop:\s*$", workflow)
    assert re.search(r"(?m)^  page2bit:\s*$", workflow)
    assert "build-page2bit.ps1" in workflow
    assert "needs: [linux, windows, page2bit]" in workflow
    assert "page2bit-package" in workflow
    assert "dist/page2bit/Page2Bit_*_x64-setup.exe" in workflow
    assert "dist/page2bit/Page2Bit-*-windows-x64.zip" in workflow
    assert "actions/setup-node" not in workflow
    assert not re.search(r"\bnpm\s+(?:ci|install|run|exec|publish)\b", lowered)


def test_cargo_workspace_has_no_webview_dependencies():
    packages = _cargo_lock_packages(_read("Cargo.lock"))
    assert packages
    forbidden = [name for name in packages if re.match(r"^(tauri|wry|webview2)", name.lower())]
    assert forbidden == []
    for required in (
        "page2bit-core",
        "page2bit-render",
        "page2bit-api",
        "page2bit-cli",
        "page2bit-platform",
        "page2bit-viewer",
    ):
        assert required in packages


def test_ci_guard_rejects_tauri_dependencies():
    ci = _read(".github/workflows/ci.yml")
    assert "cargo tree --locked --workspace" in ci
    assert "tauri|wry|webview2" in ci.lower()
    guard = re.search(r"if .*cargo tree[^\n]*;\s*then.*?exit 1", ci, re.DOTALL)
    assert guard is not None


def test_readmes_describe_page2bit_without_legacy_build_steps():
    for name in ("README.md", "README.en.md"):
        text = _read(name)
        lowered = text.lower()
        assert "Page2Bit" in text, name
        assert "docs/page2bit.md" in text, name
        assert "packaging\\build-page2bit.ps1" in text or "packaging/build-page2bit.ps1" in text, name
        assert "npm run build" not in lowered, name
        assert "tauri build" not in lowered, name
        assert not re.search(
            r"desktop/(?:src-tauri|web|package\.json|readme)", lowered
        ), name
        assert "десктоп-оболочка (tauri" not in lowered, name
        assert "desktop shell (tauri" not in lowered, name
