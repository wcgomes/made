#!/usr/bin/env python3
"""Put the files of the pinned agent-desktop release for a target in a folder.

Usage: fetch-agent-desktop.py --target TRIPLE --out DIR

The version, the files and the hashes are in agent-desktop.json beside this
script. Files that are there already and have the pinned hashes are kept. Of the
archive only the regular files that the pins name are read, nothing else.
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

PINS = Path(__file__).with_name("agent-desktop.json")
RELEASES = "https://github.com/vercel-labs/agent-desktop/releases/download"


def sha256(content: bytes) -> str:
    return hashlib.sha256(content).hexdigest()


def pinned(target: str) -> tuple[str, dict]:
    """The pinned version, and the name, hash and files of its archive for `target`."""
    pins = json.loads(PINS.read_text(encoding="utf-8"))
    asset = pins["assets"].get(target)
    if asset is None:
        raise SystemExit(f"no pinned agent-desktop for {target}")
    return pins["version"], asset


def unpack(archive: bytes, asset: dict) -> dict[str, bytes]:
    """The files that the pins name, each with its pinned hash."""
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as files:
        members = {member.name: member for member in files if member.isreg()}
        found = {}
        for name, digest in asset["files"].items():
            if name not in members:
                raise SystemExit(f"no regular file {name} in {asset['name']}")
            found[name] = files.extractfile(members[name]).read()
            if sha256(found[name]) != digest:
                raise SystemExit(f"hash mismatch for {name} in {asset['name']}")
    return found


def fetch(target: str, out: Path, releases: str = RELEASES) -> None:
    version, asset = pinned(target)
    if not all((out / name).is_file() and sha256((out / name).read_bytes()) == digest
               for name, digest in asset["files"].items()):
        with urllib.request.urlopen(f"{releases}/v{version}/{asset['name']}", timeout=60) as reply:
            archive = reply.read()
        if sha256(archive) != asset["sha256"]:
            raise SystemExit(f"hash mismatch for {asset['name']} {version}")
        found = unpack(archive, asset)
        out.mkdir(parents=True, exist_ok=True)
        for name, content in found.items():
            handle, partial = tempfile.mkstemp(dir=out, prefix="download.")
            try:
                with os.fdopen(handle, "wb") as file:
                    file.write(content)
                Path(partial).replace(out / name)
            finally:
                Path(partial).unlink(missing_ok=True)
    for name in asset["files"]:
        (out / name).chmod(0o755)
    print(f"agent-desktop {version} for {target} at {out}")


def main(argv: list[str]) -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--target", required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args(argv)
    fetch(args.target, args.out)


if __name__ == "__main__":
    main(sys.argv[1:])
