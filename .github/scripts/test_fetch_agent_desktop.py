#!/usr/bin/env python3
"""Tests for fetch-agent-desktop.py with a local folder of releases."""

from __future__ import annotations

import hashlib
import importlib.util
import io
import json
import os
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("fetch_agent_desktop", HERE / "fetch-agent-desktop.py")
fetch_agent_desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fetch_agent_desktop)

TARGET = "x86_64-unknown-linux-gnu"
FILES = {"tool": b"the pinned program", "helper": b"the pinned helper"}


def digest(content: bytes) -> str:
    return hashlib.sha256(content).hexdigest()


def regular(name: str, content: bytes) -> tuple[tarfile.TarInfo, bytes]:
    member = tarfile.TarInfo(name)
    member.size = len(content)
    return member, content


def link(name: str, to: str, kind: bytes = tarfile.SYMTYPE) -> tuple[tarfile.TarInfo, bytes]:
    member = tarfile.TarInfo(name)
    member.type = kind
    member.linkname = to
    return member, b""


class FetchAgentDesktopTest(unittest.TestCase):
    def setUp(self) -> None:
        self._dir = tempfile.TemporaryDirectory()
        self.addCleanup(self._dir.cleanup)
        self.tmp = Path(self._dir.name)
        self.archive = self.tmp / "releases/v1.2.3/tool.tar.gz"
        self.archive.parent.mkdir(parents=True)
        self.releases = (self.tmp / "releases").as_uri()
        self.pins = self.tmp / "pins.json"
        patched = mock.patch.object(fetch_agent_desktop, "PINS", self.pins)
        patched.start()
        self.addCleanup(patched.stop)
        self.out = self.tmp / "out/desktop"
        self.release([regular(name, content) for name, content in FILES.items()])

    def release(self, members: list) -> None:
        """An archive with these members, and the pins that fit it."""
        with tarfile.open(self.archive, "w:gz") as files:
            for member, content in members:
                files.addfile(member, io.BytesIO(content))
        self.pin(digest(self.archive.read_bytes()))

    def pin(self, archive: str) -> None:
        files = {name: digest(content) for name, content in FILES.items()}
        asset = {"name": "tool.tar.gz", "sha256": archive, "files": files}
        self.pins.write_text(json.dumps({"version": "1.2.3", "assets": {TARGET: asset}}))

    def fetch(self) -> None:
        fetch_agent_desktop.fetch(TARGET, self.out, self.releases)

    def assert_refused(self, message: str) -> None:
        with self.assertRaisesRegex(SystemExit, message):
            self.fetch()
        self.assertEqual([p for p in self.tmp.rglob("*") if p.is_file()], [self.pins, self.archive])

    def test_the_pinned_files_replace_others_and_are_kept(self) -> None:
        self.out.mkdir(parents=True)
        (self.out / "tool").write_bytes(b"an older one")
        self.fetch()
        self.assertEqual({p.name: p.read_bytes() for p in self.out.iterdir()}, FILES)
        if os.name != "nt":
            for name in FILES:
                self.assertTrue(os.access(self.out / name, os.X_OK))
        self.archive.unlink()
        self.fetch()

    def test_a_missing_helper_is_fetched_again(self) -> None:
        self.fetch()
        (self.out / "helper").unlink()
        self.fetch()
        self.assertEqual((self.out / "helper").read_bytes(), FILES["helper"])

    def test_an_archive_with_another_hash_is_refused(self) -> None:
        self.pin(digest(b"another archive"))
        self.assert_refused("hash mismatch for tool.tar.gz")

    def test_a_file_with_another_hash_is_refused_and_leaves_nothing(self) -> None:
        self.release([regular("tool", FILES["tool"]), regular("helper", b"something else")])
        self.assert_refused("hash mismatch for helper in tool.tar.gz")

    def test_a_missing_file_is_refused(self) -> None:
        self.release([regular("tool", FILES["tool"])])
        self.assert_refused("no regular file helper")

    def test_only_the_named_regular_files_are_taken(self) -> None:
        self.release([
            regular("README", b"extra"), regular("../outside", b"extra"), regular("folder/tool", b"extra"),
            regular(str(self.tmp / "absolute"), b"extra"), link("alias", "../outside"),
            *(regular(name, content) for name, content in FILES.items()),
        ])
        self.fetch()
        self.assertEqual(sorted(p.name for p in self.out.iterdir()), sorted(FILES))
        self.assertEqual(sorted(p.name for p in self.tmp.iterdir()), ["out", "pins.json", "releases"])
        self.assertEqual(sorted(p.name for p in self.out.parent.iterdir()), ["desktop"])

    def test_a_link_or_a_path_does_not_stand_for_a_named_file(self) -> None:
        # The bytes would be right, but not as what the pins name.
        for other in (link("helper", "other"), link("helper", "other", tarfile.LNKTYPE)):
            self.release([regular("tool", FILES["tool"]), regular("other", FILES["helper"]), other])
            self.assert_refused("no regular file helper")
        for name in ("./helper", "folder/helper", "../helper"):
            self.release([regular("tool", FILES["tool"]), regular(name, FILES["helper"])])
            self.assert_refused("no regular file helper")

    def test_a_target_without_a_pin_is_refused(self) -> None:
        with self.assertRaisesRegex(SystemExit, "no pinned"):
            fetch_agent_desktop.fetch("aarch64-unknown-linux-gnu", self.out, self.releases)


class PinsTest(unittest.TestCase):
    def test_every_desktop_target_has_a_pin_for_each_file(self) -> None:
        pins = json.loads((HERE / "agent-desktop.json").read_text(encoding="utf-8"))
        self.assertEqual(
            {target: list(asset["files"]) for target, asset in pins["assets"].items()},
            {
                "aarch64-apple-darwin": ["agent-desktop", "agent-desktop-macos-helper"],
                "x86_64-unknown-linux-gnu": ["agent-desktop", "agent-desktop-linux-clipboard-owner"],
                "x86_64-pc-windows-msvc": ["agent-desktop.exe"],
            },
        )
        for target, asset in pins["assets"].items():
            self.assertEqual(asset["name"], f"agent-desktop-v{pins['version']}-{target}.tar.gz")
            for value in (asset["sha256"], *asset["files"].values()):
                self.assertRegex(value, r"^[0-9a-f]{64}$")


if __name__ == "__main__":
    unittest.main()
