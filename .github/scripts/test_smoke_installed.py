#!/usr/bin/env python3
"""Tests for the browser and desktop checks of smoke-installed.py with fake programs."""

from __future__ import annotations

import contextlib
import hashlib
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
        (self.root / "third-party").mkdir()
        (self.root / "third-party/agent-browser.txt").write_text(f"Notices for agent-browser {VERSION}\n")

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
            ("old notices", lambda: (self.root / "third-party/agent-browser.txt").write_text("for 0.0.1\n")),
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


DESKTOP_VERSION = json.loads((HERE / "agent-desktop.json").read_text(encoding="utf-8"))["version"]
TARGET = {"darwin": "aarch64-apple-darwin", "linux": "x86_64-unknown-linux-gnu"}
HELPER = {"darwin": "agent-desktop-macos-helper", "linux": "agent-desktop-linux-clipboard-owner"}
DESKTOP_SKILL = f"plugins/{AGENTS[0]['folder']}/skills/made-desktop"


@unittest.skipIf(os.name == "nt", "the fake programs are shell scripts")
class CheckDesktopTest(unittest.TestCase):
    program = CheckBrowserTest.program

    def setUp(self) -> None:
        self.build("linux")

    def build(self, platform: str) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.platform = platform
        self.calls = self.root / "calls"
        self.tool(DESKTOP_VERSION)
        self.program(HELPER[platform], "exit 0")
        for agent in AGENTS:
            skill = f"plugins/{agent['folder']}/skills/made-desktop"
            self.program(f"{skill}/bin/made-desktop", "echo 'it needs a running Made' >&2; exit 77")
            (self.root / skill / "SKILL.md").write_text("skill")
            (self.root / skill / "bin/agent").write_text("agent")
        (self.root / "third-party").mkdir()
        (self.root / "third-party/agent-desktop.txt").write_text(
            f"Third-party notices for agent-desktop {DESKTOP_VERSION}\n")
        files = {name: hashlib.sha256((self.root / name).read_bytes()).hexdigest()
                 for name in ("agent-desktop", HELPER[platform])}
        self.pins = self.root / "pins.json"
        self.pins.write_text(json.dumps({"version": DESKTOP_VERSION,
                                         "assets": {TARGET[platform]: {"files": files}}}))

    def tool(self, version: str, clipboard: str = '{"ok":true,"data":{"found":false}}') -> None:
        self.program("agent-desktop", f"""echo "$* home=$AGENT_DESKTOP_HOME left=$AGENT_DESKTOP_SESSION" >> '{self.calls}'
[ "$1" = version ] && echo '{{"ok":true,"data":{{"version":"{version}"}}}}' && exit 0
echo '{clipboard}'""")

    def failures(self, ci: str = "true") -> tuple[list, str]:
        found: list = []
        printed = io.StringIO()
        with mock.patch.object(smoke, "FAILURES", found), mock.patch.object(smoke.sys, "platform", self.platform), \
                mock.patch.object(smoke, "DESKTOP_PINS", self.pins), \
                mock.patch.dict(os.environ, AGENT_DESKTOP_SESSION="the user's", CI=ci):
            with contextlib.redirect_stdout(printed), contextlib.redirect_stderr(printed):
                smoke.check_desktop(self.root, self.root)
        return found, printed.getvalue()

    def test_a_complete_layout_passes_with_a_private_home(self) -> None:
        self.assertEqual(self.failures()[0], [])
        calls = self.calls.read_text().splitlines()
        self.assertEqual([call.split(" home=")[0] for call in calls], ["version"])
        home, left = calls[0].split(" home=")[1].split(" left=")
        self.assertEqual(left, "")
        self.assertTrue(Path(home).is_absolute())
        self.assertFalse(Path(home).exists(), "the temporary folder is removed")
        self.assertNotEqual(Path(home), Path.home() / ".agent-desktop")

    def test_on_macos_one_command_runs_the_helper_and_prints_no_clipboard(self) -> None:
        self.build("darwin")
        self.tool(DESKTOP_VERSION, '{"ok":true,"data":{"found":true,"file_urls":["private-file"]}}')
        found, printed = self.failures()
        self.assertEqual(found, [])
        self.assertIn("clipboard-get --format file-urls home=", self.calls.read_text())
        self.assertNotIn("private-file", printed)
        self.tool(DESKTOP_VERSION, '{"ok":false,"error":{"message":"The helper is missing or invalid"}}')
        self.assertEqual(self.failures()[0], ["agent-desktop accepts the helper beside it"])

    def test_the_clipboard_of_a_person_is_not_read(self) -> None:
        self.build("darwin")
        self.assertEqual(self.failures(ci="")[0], [])
        self.assertNotIn("clipboard", self.calls.read_text())

    def test_each_missing_or_wrong_part_fails(self) -> None:
        for label, action in (
            ("no program", lambda: (self.root / "agent-desktop").unlink()),
            ("another version", lambda: self.tool("0.0.1")),
            ("no answer", lambda: self.program("agent-desktop", "exit 1")),
            ("no tool helper", lambda: (self.root / HELPER["linux"]).unlink()),
            ("a tool helper that cannot run", lambda: (self.root / HELPER["linux"]).chmod(0o644)),
            ("another tool helper", lambda: self.program(HELPER["linux"], "exit 1")),
            ("no skill", lambda: (self.root / DESKTOP_SKILL / "SKILL.md").unlink()),
            ("no agent file", lambda: (self.root / DESKTOP_SKILL / "bin/agent").unlink()),
            ("a broken helper", lambda: self.program(f"{DESKTOP_SKILL}/bin/made-desktop", "exit 1")),
            ("no notices", lambda: (self.root / "third-party/agent-desktop.txt").unlink()),
            ("old notices", lambda: (self.root / "third-party/agent-desktop.txt").write_text("for 0.0.1\n")),
        ):
            with self.subTest(label):
                self.build("linux")
                action()
                self.assertTrue(self.failures()[0])


if __name__ == "__main__":
    unittest.main()
