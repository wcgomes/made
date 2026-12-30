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

    def test_nothing_is_removed_outside_a_runner(self) -> None:
        with mock.patch.dict(os.environ, {"GITHUB_ACTIONS": ""}), \
                mock.patch.object(upgrade, "start_over") as start_over, \
                mock.patch.object(upgrade.smoke, "install", side_effect=SystemExit), \
                mock.patch.object(upgrade.sys, "argv", ["upgrade-check.py", "--form", "zip", "--assets", ".", "--previous",
                                                        "1.0.0", "--latest", "1.0.1", "--automatic", "on"]):
            self.assertRaises(SystemExit, upgrade.main)
        start_over.assert_not_called()


if __name__ == "__main__":
    unittest.main()
