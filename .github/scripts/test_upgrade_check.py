#!/usr/bin/env python3
"""Tests for the clean start of upgrade-check.py, in a home of their own."""

from __future__ import annotations

import importlib.util
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

spec = importlib.util.spec_from_file_location("upgrade_check", Path(__file__).resolve().parent / "upgrade-check.py")
upgrade = importlib.util.module_from_spec(spec)
spec.loader.exec_module(upgrade)


@unittest.skipIf(os.name == "nt", "the folders are those of Unix")
class StartOverTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.home = Path(directory.name)
        env = {"HOME": str(self.home), "RUNNER_TEMP": str(self.home / "runner")}
        patch = mock.patch.dict(os.environ, env)
        patch.start()
        self.addCleanup(patch.stop)
        os.environ.pop("XDG_DATA_HOME", None)

    def left(self, system: str, names: list[str]) -> None:
        other = self.home / "Applications/Other.app/file"
        for path in [*(self.home / name / "file" for name in names), other]:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("x")
        with mock.patch.object(upgrade.sys, "platform", system):
            upgrade.start_over()
        for name in names:
            self.assertFalse((self.home / name).exists(), name)
        self.assertTrue(other.is_file(), "only what belongs to Made is removed")

    def test_macos(self) -> None:
        self.left("darwin", ["Applications/Made.app", "Library/Application Support/Made",
                             "Library/Caches/velopack/Made", "runner/made-upgraded"])

    def test_linux(self) -> None:
        self.left("linux", ["Applications/made-1.2.3-linux-x64.AppImage", ".local/share/made", ".cache/made",
                            "runner/made-upgraded"])

    def test_windows(self) -> None:
        local, roaming = self.home / "Local", self.home / "Roaming"
        shortcut = "Roaming/Microsoft/Windows/Start Menu/Programs/Made.lnk"
        (self.home / shortcut).parent.mkdir(parents=True)
        (self.home / shortcut).write_text("x")
        env = {"LOCALAPPDATA": str(local), "APPDATA": str(roaming)}
        with mock.patch.dict(os.environ, env), mock.patch.object(upgrade.subprocess, "run") as run:
            self.left("win32", ["Local/Made", "Roaming/Made", "runner/made-upgraded"])
        self.assertFalse((self.home / shortcut).exists())
        commands = [call.args[0] for call in run.call_args_list]
        self.assertEqual({command[-1] for command in commands if command[0] == "taskkill"},
                         {"made-app.exe", "agent-browser.exe", "Update.exe"})
        self.assertTrue(any(command[:2] == ["reg", "delete"] and command[2].endswith(r"\Uninstall\Made") for command in commands))

    def test_only_a_runner_starts_over(self) -> None:
        for value, calls in (("true", 1), ("", 0)):
            with self.subTest(value):
                self.start(value, calls)

    def start(self, value: str, calls: int) -> None:
        with mock.patch.dict(os.environ, {"GITHUB_ACTIONS": value}), \
                mock.patch.object(upgrade, "start_over") as start_over, \
                mock.patch.object(upgrade.smoke, "install", side_effect=SystemExit), \
                mock.patch.object(upgrade.sys, "argv", ["upgrade-check.py", "--form", "zip", "--assets", ".", "--previous",
                                                        "1.0.0", "--latest", "1.0.1", "--automatic", "on"]):
            self.assertRaises(SystemExit, upgrade.main)
        self.assertEqual(start_over.call_count, calls)


if __name__ == "__main__":
    unittest.main()
