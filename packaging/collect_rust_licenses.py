#!/usr/bin/env python3
"""Collect third-party license texts of the Rust workspace dependencies.

Uses `cargo metadata --locked` to find the crates reachable from the workspace
members and reads their license files from the cargo registry sources.
Deterministically sorted; no timestamps.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LICENSE_FILE_RE = re.compile(r"^(LICENSE|LICENCE|COPYING|NOTICE)(\.[^/]+)?$", re.IGNORECASE)


def _cargo_metadata() -> dict:
    proc = subprocess.run(
        [
            "cargo",
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--manifest-path",
            str(ROOT / "Cargo.toml"),
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    if proc.returncode != 0:
        raise SystemExit(f"cargo metadata failed: {proc.stderr.strip()[:800]}")
    return json.loads(proc.stdout)


def _reachable_package_ids(metadata: dict) -> set[str]:
    nodes = {node["id"]: node for node in metadata.get("resolve", {}).get("nodes", [])}
    stack = list(metadata.get("workspace_members", []))
    seen: set[str] = set()
    while stack:
        package_id = stack.pop()
        if package_id in seen:
            continue
        seen.add(package_id)
        node = nodes.get(package_id)
        if not node:
            continue
        for dep in node.get("deps", []):
            stack.append(dep["pkg"])
    return seen


def _license_texts(package: dict) -> list[str]:
    manifest_dir = Path(package["manifest_path"]).parent
    candidates: list[Path] = []
    license_file = package.get("license_file")
    if license_file:
        candidates.append(manifest_dir / license_file)
    try:
        children = sorted(manifest_dir.iterdir(), key=lambda path: path.name)
    except OSError:
        children = []
    for child in children:
        if child.is_file() and LICENSE_FILE_RE.match(child.name):
            candidates.append(child)
    texts: list[str] = []
    for candidate in candidates:
        try:
            text = candidate.read_text(encoding="utf-8", errors="replace").strip()
        except OSError:
            continue
        if text and text not in texts:
            texts.append(text)
    if not texts:
        expression = (package.get("license") or "").strip()
        if expression:
            texts.append(expression)
    return texts


def collect(metadata: dict | None = None) -> str:
    meta = metadata if metadata is not None else _cargo_metadata()
    reachable = _reachable_package_ids(meta)
    entries: list[tuple[str, str, dict, list[str]]] = []
    for package in meta.get("packages", []):
        if package.get("id") not in reachable:
            continue
        if package.get("source") is None:
            continue  # workspace crates themselves
        entries.append(
            (
                str(package.get("name", "")).lower(),
                str(package.get("version", "")),
                package,
                _license_texts(package),
            )
        )
    entries.sort(key=lambda item: (item[0], item[1]))

    chunks = [
        "THIRD-PARTY SOFTWARE NOTICES",
        "=" * 78,
        "PdfToAll bundles the following third-party Rust crates.",
        "License texts are reproduced from the cargo registry sources.",
        "",
    ]
    for _key, version, package, texts in entries:
        name = package.get("name", "unknown")
        chunks.append("=" * 78)
        chunks.append(f"{name} {version}")
        license_expr = (package.get("license") or "").strip()
        if license_expr:
            chunks.append(f"License: {license_expr}")
        authors = ", ".join(package.get("authors") or [])
        if authors:
            chunks.append(f"Authors: {authors}")
        source = package.get("repository") or package.get("homepage") or ""
        if source:
            chunks.append(f"Source: {source}")
        chunks.append("-" * 78)
        if texts:
            chunks.extend(texts)
        else:
            chunks.append("(No license file or metadata text was found in this crate.)")
        chunks.append("")
    return "\n".join(chunks).rstrip() + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, help="path to write THIRD_PARTY_LICENSES.txt")
    args = parser.parse_args(argv)
    output = Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(collect(), encoding="utf-8")
    print(f"wrote {output} ({output.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
