#!/usr/bin/env python3
"""Tests for the browser checks of smoke-installed.py with fake programs."""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("smoke_installed", HERE / "smoke-installed.py")
smoke = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke)

VERSION = json.loads((HERE / "agent-browser.json").read_text(encoding="utf-8"))["version"]
AGENTS = json.loads((HERE.parents[1] / "plugins/made-browser/agents.json").read_text(encoding="utf-8"))
SKILL = f"plugins/{AGENTS[0]['folder']}/skills/made-browser"


@unittest.skipIf(os.name == "nt", "the fake programs are shell scripts")
class CheckBrowserTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.program("agent-browser", f"echo agent-browser {VERSION}")
        for agent in AGENTS:
            skill = f"plugins/{agent['folder']}/skills/made-browser"
            self.program(f"{skill}/bin/made-browser", "echo 'it needs a running Made' >&2; exit 77")
            (self.root / skill / "SKILL.md").write_text("skill")
            (self.root / skill / "bin/agent").write_text("agent")
        (self.root / "THIRD-PARTY-NOTICES-browser.txt").write_text(f"Notices for agent-browser {VERSION}\n")

    def program(self, name: str, script: str) -> None:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"#!/bin/sh\n{script}\n")
        path.chmod(0o755)

    def failures(self) -> list:
        found: list = []
        # Only macOS signs the file again; a script never has the pinned hash.
        with mock.patch.object(smoke, "FAILURES", found), mock.patch.object(smoke.sys, "platform", "darwin"):
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                smoke.check_browser(self.root, self.root)
        return found

    def test_a_complete_layout_passes(self) -> None:
        self.assertEqual(self.failures(), [])

    def test_each_missing_or_wrong_part_fails(self) -> None:
        def change(action) -> list:
            self.setUp()
            action()
            return self.failures()

        for label, action in (
            ("no program", lambda: (self.root / "agent-browser").unlink()),
            ("another version", lambda: self.program("agent-browser", "echo agent-browser 0.0.1")),
            ("no skill", lambda: (self.root / SKILL / "SKILL.md").unlink()),
            ("a broken helper", lambda: self.program(f"{SKILL}/bin/made-browser", "exit 1")),
            ("old notices", lambda: (self.root / "THIRD-PARTY-NOTICES-browser.txt").write_text("for 0.0.1\n")),
            ("a Chrome", lambda: (self.root / "chrome-150.0").mkdir()),
        ):
            with self.subTest(label):
                self.assertTrue(change(action))

    def test_another_file_with_the_pinned_version_fails_where_it_is_not_signed(self) -> None:
        found: list = []
        with mock.patch.object(smoke, "FAILURES", found), mock.patch.object(smoke.sys, "platform", "linux"):
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                smoke.check_browser(self.root, self.root)
        self.assertEqual(found, ["agent-browser is the pinned file"])


if __name__ == "__main__":
    unittest.main()
