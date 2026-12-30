#!/usr/bin/env python3
"""Single source of truth for the project version.

Canonical version lives in src/pdftoall/__init__.py (`__version__`).
pyproject.toml reads it dynamically and the man page carries no version.
`--write` syncs the workspace Cargo.toml and Cargo.lock of the page2bit-*
crates from the canonical value; `--check` validates all places (and an
optional --tag value).
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
INIT = ROOT / "src" / "pdftoall" / "__init__.py"
PYPROJECT = ROOT / "pyproject.toml"
WORKSPACE_CARGO = ROOT / "Cargo.toml"
WORKSPACE_LOCK = ROOT / "Cargo.lock"
MANPAGE = ROOT / "packaging" / "pdftoall.1"
WORKSPACE_PACKAGES = (
    "page2bit-core",
    "page2bit-render",
    "page2bit-api",
    "page2bit-cli",
    "page2bit-platform",
    "page2bit-viewer",
)


def canonical_version() -> str:
    match = re.search(r'^__version__\s*=\s*"([^"]+)"', INIT.read_text(encoding="utf-8"), re.MULTILINE)
    if not match:
        raise SystemExit(f"cannot find __version__ in {INIT}")
    return match.group(1)


def workspace_version() -> str | None:
    match = re.search(
        r'(?ms)^\[workspace\.package\]\s*$.*?^version\s*=\s*"([^"]+)"',
        WORKSPACE_CARGO.read_text(encoding="utf-8"),
    )
    return match.group(1) if match else None


def workspace_lock_versions() -> dict[str, str]:
    if not WORKSPACE_LOCK.exists():
        return {}
    text = WORKSPACE_LOCK.read_text(encoding="utf-8")
    versions: dict[str, str] = {}
    for name in WORKSPACE_PACKAGES:
        match = re.search(rf'(?ms)^name = "{re.escape(name)}"\s*$.*?^version = "([^"]+)"', text)
        if match:
            versions[name] = match.group(1)
    return versions


def write_cargo(version: str) -> None:
    workspace_text = WORKSPACE_CARGO.read_text(encoding="utf-8")
    workspace_new, workspace_count = re.subn(
        r'(?ms)(^\[workspace\.package\]\s*$.*?^version\s*=\s*")[^"]+(")',
        rf"\g<1>{version}\g<2>",
        workspace_text,
        count=1,
    )
    if workspace_count != 1:
        raise SystemExit(f"cannot find [workspace.package] version in {WORKSPACE_CARGO}")
    WORKSPACE_CARGO.write_text(workspace_new, encoding="utf-8")
    if WORKSPACE_LOCK.exists():
        lock_text = WORKSPACE_LOCK.read_text(encoding="utf-8")
        for name in WORKSPACE_PACKAGES:
            lock_text = re.sub(
                rf'(?ms)(^name = "{re.escape(name)}"\s*$.*?^version = ")[^"]+(")',
                rf"\g<1>{version}\g<2>",
                lock_text,
                count=1,
            )
        WORKSPACE_LOCK.write_text(lock_text, encoding="utf-8")


def check(expected: str | None = None) -> list[str]:
    version = canonical_version()
    errors: list[str] = []
    if expected and version != expected.lstrip("v"):
        errors.append(f"tag/expected version '{expected}' != canonical '{version}'")
    if workspace_version() != version:
        errors.append(f"workspace Cargo.toml version '{workspace_version()}' != canonical '{version}'")
    lock_versions = workspace_lock_versions()
    for name in WORKSPACE_PACKAGES:
        if name not in lock_versions:
            errors.append(f"Cargo.lock is missing workspace package '{name}'")
    for name, lock_version in lock_versions.items():
        if lock_version != version:
            errors.append(f"Cargo.lock {name} version '{lock_version}' != canonical '{version}'")
    pyproject = PYPROJECT.read_text(encoding="utf-8")
    project_block = pyproject.split("[project]", 1)[1].split("\n[", 1)[0] if "[project]" in pyproject else ""
    if re.search(r'^version\s*=', project_block, re.MULTILINE):
        errors.append("pyproject.toml must not contain a static [project] version (use dynamic ['version'])")
    if "dynamic" not in project_block or '"version"' not in project_block:
        errors.append('pyproject.toml must declare dynamic = ["version"]')
    if 'version = {attr = "pdftoall.__version__"}' not in pyproject:
        errors.append('pyproject.toml must point [tool.setuptools.dynamic] version to pdftoall.__version__')
    manpage = MANPAGE.read_text(encoding="utf-8")
    if re.search(r"pdftoall\s+\d+\.\d+", manpage):
        errors.append("packaging/pdftoall.1 must not duplicate the version")
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify all metadata against canonical __version__")
    parser.add_argument("--write", action="store_true", help="sync workspace Cargo.toml/Cargo.lock from canonical __version__")
    parser.add_argument("--tag", default=None, help="expected version (tag without leading v) for --check")
    args = parser.parse_args(argv)
    version = canonical_version()
    if args.write:
        write_cargo(version)
        print(f"synced Cargo.toml/Cargo.lock to {version}")
    if args.check or not args.write:
        errors = check(args.tag)
        if errors:
            for error in errors:
                print(f"version error: {error}", file=sys.stderr)
            return 1
        print(f"version ok: {version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
