#!/usr/bin/env python3
"""Tests for compose-macos-bundle.py with a fake stage."""

from __future__ import annotations

import importlib.util
import json
import os
import stat
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("compose_macos_bundle", HERE / "compose-macos-bundle.py")
compose = importlib.util.module_from_spec(spec)
spec.loader.exec_module(compose)

AGENTS = json.loads((HERE.parents[1] / "plugins/made-browser/agents.json").read_text(encoding="utf-8"))
HELPERS = [f"plugins/{agent['folder']}/skills/made-browser/bin/made-browser" for agent in AGENTS]
DESKTOP_SKILLS = [f"plugins/{agent['folder']}/skills/made-desktop" for agent in AGENTS]
DESKTOP_HELPERS = [f"{skill}/bin/made-desktop" for skill in DESKTOP_SKILLS]
DESKTOP_FILES = [f"{skill}/{name}" for skill in DESKTOP_SKILLS for name in ("SKILL.md", "bin/agent")]
RESOURCES = [
    "LICENSE", "THIRD-PARTY-NOTICES.md", "third-party/agent-browser.txt", "third-party/agent-desktop.txt", "plugins/opencode-made/package.json",
    "plugins/grok-made/plugin.json", "plugins/antigravity-made/plugin.json",
    "plugins/codex-made/.agents/plugins/marketplace.json", "remote/aarch64-apple-darwin/made-remote",
]
REMOTE = ["remote/aarch64-apple-darwin/agent-browser", *(f"remote/aarch64-apple-darwin/{helper}" for helper in HELPERS)]


@unittest.skipIf(os.name == "nt", "a macOS bundle needs symbolic links and executable bits")
class ComposeMacosBundleTest(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.tmp = Path(directory.name)
        self.stage = self.tmp / "stage"
        for name in [*compose.EXECUTABLES, *RESOURCES, *HELPERS, *DESKTOP_HELPERS, *DESKTOP_FILES, *REMOTE]:
            path = self.stage / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(name)
            path.chmod(0o644)
        self.icon = self.tmp / "icon.icns"
        self.icon.write_bytes(b"icon")

    def composed(self) -> Path:
        bundle = self.tmp / "Made.app"
        compose.compose(self.stage, bundle, "1.2.3", self.icon)
        return bundle / "Contents"

    def test_the_browser_sits_beside_the_app_and_its_helpers_can_run(self) -> None:
        contents = self.composed()
        self.assertFalse((contents / "Resources/agent-browser").exists())
        self.assertEqual(len(HELPERS), 5)
        for path in [contents / "MacOS/agent-browser", *(contents / "Resources" / helper for helper in HELPERS + REMOTE)]:
            self.assertTrue(path.is_file(), path)
            self.assertTrue(path.stat().st_mode & stat.S_IXUSR, path)
        self.assertTrue((contents / "Resources/third-party/agent-browser.txt").is_file())

    def test_the_desktop_tool_and_its_helper_sit_beside_the_app_and_can_run(self) -> None:
        contents = self.composed()
        programs = [contents / "MacOS" / name for name in ("agent-desktop", "agent-desktop-macos-helper")]
        for path in [*programs, *(contents / "Resources" / helper for helper in DESKTOP_HELPERS)]:
            self.assertTrue(path.is_file(), path)
            self.assertTrue(path.stat().st_mode & stat.S_IXUSR, path)
        self.assertFalse((contents / "Resources/agent-desktop").exists())
        self.assertTrue((contents / "Resources/third-party/agent-desktop.txt").is_file())

    def test_a_stage_without_a_part_of_the_browser_or_desktop_control_is_refused(self) -> None:
        for name in ("agent-browser", "THIRD-PARTY-NOTICES.md", "third-party/agent-browser.txt", HELPERS[-1],
                     "agent-desktop", "agent-desktop-macos-helper", "third-party/agent-desktop.txt",
                     DESKTOP_HELPERS[-1], f"{DESKTOP_SKILLS[-1]}/SKILL.md", f"{DESKTOP_SKILLS[0]}/bin/agent"):
            with self.subTest(missing=name):
                (self.stage / name).rename(self.tmp / "kept")
                with self.assertRaises(SystemExit):
                    compose.compose(self.stage, self.tmp / name.replace("/", "-"), "1.2.3", self.icon)
                (self.tmp / "kept").rename(self.stage / name)


if __name__ == "__main__":
    unittest.main()
