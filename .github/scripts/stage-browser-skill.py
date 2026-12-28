#!/usr/bin/env python3
"""Add a skill and its helper to staged plugin packages.

Usage: stage-browser-skill.py [--skill made-browser|made-desktop] --helper PATH
       --plugins DIR [--exe .exe]

The desktop package and the SSH companions get the same made-browser skill, the
default; each has the helper built for its own target. Only the desktop package
gets made-desktop.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SKILLS = ("made-browser", "made-desktop")
# The agents of every skill, in one table.
AGENTS = "plugins/made-browser/agents.json"


def stage_skill(root: Path, skill: str, helper: Path, exe: str, plugins: Path) -> None:
    """Add the skill to every plugin package."""
    if not helper.is_file() or helper.stat().st_size <= 0:
        raise SystemExit(f"staging failed: {skill} helper missing or empty: {helper}")
    for entry in json.loads((root / AGENTS).read_text(encoding="utf-8")):
        package = plugins / entry["folder"]
        if not package.is_dir():
            raise SystemExit(f"staging failed: no {entry['folder']} package for the {skill} skill")
        binaries = package / "skills" / skill / "bin"
        binaries.mkdir(parents=True)
        shutil.copyfile(root / "plugins" / skill / "SKILL.md", binaries.parent / "SKILL.md")
        program = binaries / f"{skill}{exe}"
        shutil.copyfile(helper, program)
        if os.name != "nt":
            program.chmod(0o755)
        # The helper reads which agent it belongs to.
        (binaries / "agent").write_bytes(f"{entry['agent']} {entry['variable']}\n".encode())


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--skill", choices=SKILLS, default=SKILLS[0])
    parser.add_argument("--helper", type=Path, required=True)
    parser.add_argument("--plugins", type=Path, required=True)
    parser.add_argument("--exe", default="")
    args = parser.parse_args()
    stage_skill(ROOT, args.skill, args.helper, args.exe, args.plugins)


if __name__ == "__main__":
    main()
