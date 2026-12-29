"""Render packaging/nfpm.yaml.in for a given version/architecture."""

from __future__ import annotations

import argparse
import os
import pathlib
import platform

ARCH_MAP = {"x86_64": "amd64", "AMD64": "amd64", "aarch64": "arm64", "arm64": "arm64"}


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("version")
    ap.add_argument("--arch", default=platform.machine())
    ap.add_argument("--template", default="packaging/nfpm.yaml.in")
    args = ap.parse_args()

    arch = ARCH_MAP.get(args.arch, args.arch)
    dist_dir = os.environ.get("PDFTOALL_DIST_DIR", "dist").replace("\\", "/")
    tpl = pathlib.Path(args.template).read_text(encoding="utf-8")
    rendered = (
        tpl.replace("@@VERSION@@", args.version)
        .replace("@@ARCH@@", arch)
        .replace("@@DIST@@", dist_dir.rstrip("/"))
    )
    print(rendered, end="")


if __name__ == "__main__":
    main()
