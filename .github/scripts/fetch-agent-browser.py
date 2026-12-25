#!/usr/bin/env python3
"""Put the pinned agent-browser release for a target at a path.

Usage: fetch-agent-browser.py --target TRIPLE --out PATH

The version and the hashes are in agent-browser.json beside this script. A file
that is there already and has the pinned hash is kept.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
import tempfile
import urllib.request
from pathlib import Path

PINS = Path(__file__).with_name("agent-browser.json")
RELEASES = "https://github.com/vercel-labs/agent-browser/releases/download"


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        while block := file.read(1 << 20):
            digest.update(block)
    return digest.hexdigest()


def pinned(target: str) -> tuple[str, dict]:
    """The pinned version, and the name and hash of its file for `target`."""
    pins = json.loads(PINS.read_text(encoding="utf-8"))
    asset = pins["assets"].get(target)
    if asset is None:
        raise SystemExit(f"no pinned agent-browser for {target}")
    return pins["version"], asset


def fetch(target: str, out: Path, releases: str = RELEASES) -> None:
    version, asset = pinned(target)
    out.parent.mkdir(parents=True, exist_ok=True)
    if not (out.is_file() and sha256(out) == asset["sha256"]):
        handle, name = tempfile.mkstemp(dir=out.parent, prefix="download.")
        partial = Path(name)
        try:
            address = f"{releases}/v{version}/{asset['name']}"
            with os.fdopen(handle, "wb") as file, urllib.request.urlopen(address, timeout=60) as reply:
                while block := reply.read(1 << 20):
                    file.write(block)
            if sha256(partial) != asset["sha256"]:
                raise SystemExit(f"hash mismatch for {asset['name']} {version}")
            partial.replace(out)
        finally:
            partial.unlink(missing_ok=True)
    out.chmod(0o755)
    print(f"agent-browser {version} for {target} at {out}")


def main(argv: list[str]) -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--target", required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args(argv)
    fetch(args.target, args.out)


if __name__ == "__main__":
    main(sys.argv[1:])
