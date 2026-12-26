#!/usr/bin/env python3
"""Add the made-browser skill and its helper to staged plugin packages.

Usage: stage-browser-skill.py --helper PATH --plugins DIR [--exe .exe]

The desktop package and the SSH companions get the same skill; each has the
helper built for its own target.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def stage_browser_skill(root: Path, helper: Path, exe: str, plugins: Path) -> None:
    """Add the browser skill to every plugin package."""
    if not helper.is_file() or helper.stat().st_size <= 0:
        raise SystemExit(f"staging failed: browser helper missing or empty: {helper}")
    source = root / "plugins/made-browser"
    for entry in json.loads((source / "agents.json").read_text(encoding="utf-8")):
        package = plugins / entry["folder"]
        if not package.is_dir():
            raise SystemExit(f"staging failed: no {entry['folder']} package for the browser skill")
        binaries = package / "skills/made-browser/bin"
        binaries.mkdir(parents=True)
        shutil.copyfile(source / "SKILL.md", binaries.parent / "SKILL.md")
        program = binaries / f"made-browser{exe}"
        shutil.copyfile(helper, program)
        if os.name != "nt":
            program.chmod(0o755)
        # The helper reads which agent it belongs to.
        (binaries / "agent").write_bytes(f"{entry['agent']} {entry['variable']}\n".encode())


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--helper", type=Path, required=True)
    parser.add_argument("--plugins", type=Path, required=True)
    parser.add_argument("--exe", default="")
    args = parser.parse_args()
    stage_browser_skill(ROOT, args.helper, args.exe, args.plugins)


if __name__ == "__main__":
    main()
