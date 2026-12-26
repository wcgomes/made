#!/usr/bin/env python3
"""Tests for fetch-agent-browser.py with a local folder of releases."""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("fetch_agent_browser", HERE / "fetch-agent-browser.py")
fetch_agent_browser = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fetch_agent_browser)

TARGET = "x86_64-unknown-linux-gnu"


class FetchAgentBrowserTest(unittest.TestCase):
    def setUp(self) -> None:
        self._dir = tempfile.TemporaryDirectory()
        self.addCleanup(self._dir.cleanup)
        tmp = Path(self._dir.name)
        self.asset = tmp / "releases/v1.2.3/tool"
        self.asset.parent.mkdir(parents=True)
        self.asset.write_bytes(b"the pinned program")
        self.releases = (tmp / "releases").as_uri()
        pins = tmp / "pins.json"
        digest = hashlib.sha256(b"the pinned program").hexdigest()
        pins.write_text(
            json.dumps({"version": "1.2.3", "assets": {TARGET: {"name": "tool", "sha256": digest}}})
        )
        patched = mock.patch.object(fetch_agent_browser, "PINS", pins)
        patched.start()
        self.addCleanup(patched.stop)
        self.out = tmp / "out/agent-browser"
        self.out.parent.mkdir()

    def test_the_pinned_file_replaces_another_one_and_is_kept(self) -> None:
        self.out.write_bytes(b"an older one")
        fetch_agent_browser.fetch(TARGET, self.out, self.releases)
        self.assertEqual(self.out.read_bytes(), b"the pinned program")
        if os.name != "nt":
            self.assertTrue(os.access(self.out, os.X_OK))
        self.asset.unlink()
        fetch_agent_browser.fetch(TARGET, self.out, self.releases)

    def test_another_content_is_refused_and_leaves_nothing(self) -> None:
        self.asset.write_bytes(b"something else")
        with self.assertRaisesRegex(SystemExit, "hash mismatch"):
            fetch_agent_browser.fetch(TARGET, self.out, self.releases)
        self.assertEqual(list(self.out.parent.iterdir()), [])

    def test_a_target_without_a_pin_is_refused(self) -> None:
        with self.assertRaisesRegex(SystemExit, "no pinned"):
            fetch_agent_browser.fetch("sparc", self.out, self.releases)


class PinsTest(unittest.TestCase):
    def test_every_desktop_and_server_target_has_a_pin(self) -> None:
        pins = json.loads((HERE / "agent-browser.json").read_text(encoding="utf-8"))
        self.assertEqual(
            sorted(pins["assets"]),
            [
                "aarch64-apple-darwin",
                "aarch64-unknown-linux-gnu",
                "x86_64-pc-windows-msvc",
                "x86_64-unknown-linux-gnu",
            ],
        )


if __name__ == "__main__":
    unittest.main()
