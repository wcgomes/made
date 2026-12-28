#!/usr/bin/env python3
"""Tests for stage-desktop-package.py with fake build outputs (task 3.1)."""

from __future__ import annotations

import contextlib
import hashlib
import importlib.util
import io
import json
import os
import shutil
import re
import stat
import subprocess
import tempfile
import unittest
from unittest import mock
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
spec = importlib.util.spec_from_file_location("stage_desktop_package", HERE / "stage-desktop-package.py")
stage_desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stage_desktop)

GROK_FILES = ["README.md", "hooks/bin/made-grok-status", "hooks/hooks.json", "plugin.json"]
CLAUDE_FILES = [".claude-plugin/plugin.json", "README.md", "bin/made-claude-status", "hooks/hooks.json"]


CODEX_FILES = [
    ".agents/plugins/marketplace.json",
    "plugins/made-codex/bin/made-codex-status",
    "plugins/made-codex/hooks/hooks.json",
    "plugins/made-codex/plugin.json",
]


def workspace_version() -> str:
    return stage_desktop.workspace_version(REPO)


class StageDesktopPackageTest(unittest.TestCase):
    def setUp(self) -> None:
        self._dir = tempfile.TemporaryDirectory()
        self.tmp = Path(self._dir.name)
        self.app = self.tmp / "build" / "made-app"
        self.hook = self.tmp / "build" / "made-grok-status"
        self.claude_hook = self.tmp / "build" / "made-claude-status"
        self.codex_hook = self.tmp / "build" / "made-codex-status"
        self.app.parent.mkdir()
        self.app.write_bytes(b"\x7fELF fake app")
        self.hook.write_bytes(b"\x7fELF fake hook")
        self.claude_hook.write_bytes(b"\x7fELF fake claude hook")
        self.codex_hook.write_bytes(b"\x7fELF fake codex hook")
        self.codex_source = self.tmp / "codex-source"
        for name, text in (
            (CODEX_FILES[0], '{"name": "fixture-marketplace"}\n'),
            (CODEX_FILES[2], '{"hooks": {}}\n'),
            (CODEX_FILES[3], '{\n  "name": "made-codex",\n  "version": "9.9.9"\n}\n'),
        ):
            path = self.codex_source / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        os.environ["MADE_CODEX_PLUGIN_SOURCE"] = str(self.codex_source)
        # A plugin source whose version differs proves the stamped version.
        source = self.tmp / "grok-source"
        (source / "hooks").mkdir(parents=True)
        (source / "plugin.json").write_text('{\n  "name": "grok-made",\n  "version": "9.9.9"\n}\n')
        (source / "README.md").write_text("fixture\n")
        (source / "hooks/hooks.json").write_text('{"command": "bin/made-grok-status"}\n')
        (source / "hooks/stale.py").write_text("print('never shipped')\n")
        os.environ["MADE_GROK_PLUGIN_SOURCE"] = str(source)
        self.claude_source = self.tmp / "claude-source"
        (self.claude_source / ".claude-plugin").mkdir(parents=True)
        (self.claude_source / "hooks").mkdir()
        (self.claude_source / ".claude-plugin/plugin.json").write_text(
            '{\n  "name": "claude-code-made",\n  "version": "9.9.9"\n}\n'
        )
        (self.claude_source / "README.md").write_text("fixture\n")
        (self.claude_source / "hooks/hooks.json").write_text('{"command": "bin/made-claude-status"}\n')
        os.environ["MADE_CLAUDE_PLUGIN_SOURCE"] = str(self.claude_source)
        node_modules = REPO / "plugins/opencode-made/node_modules"
        self.made_node_modules = not node_modules.exists()
        if self.made_node_modules:
            (node_modules / "fake").mkdir(parents=True)

    def tearDown(self) -> None:
        os.environ.pop("MADE_GROK_PLUGIN_SOURCE", None)
        os.environ.pop("MADE_CLAUDE_PLUGIN_SOURCE", None)
        os.environ.pop("MADE_CODEX_PLUGIN_SOURCE", None)
        if self.made_node_modules:
            shutil.rmtree(REPO / "plugins/opencode-made/node_modules")
        self._dir.cleanup()

    def staged(self, profile: str) -> Path:
        out = self.tmp / f"stage-{profile}"
        stage_desktop.stage(
            stage_desktop.parse(
                ["--profile", profile, "--target", "x86_64-unknown-linux-gnu", "--app", str(self.app),
                 "--hook", str(self.hook), "--claude-hook", str(self.claude_hook),
                 "--codex-hook", str(self.codex_hook), "--stage", str(out)]
            )
        )
        return out

    def test_both_profiles_stage_the_complete_tree(self) -> None:
        for profile in ("debug", "release"):
            with self.subTest(profile=profile):
                out = self.staged(profile)
                self.assertEqual((out / "made-app").read_bytes(), self.app.read_bytes())
                self.assertTrue((out / "plugins/opencode-made/package.json").is_file())
                self.assertFalse((out / "plugins/opencode-made/node_modules").exists())
                self.assertTrue((out / "LICENSE").is_file())
                self.assertEqual((out / "LICENSE").read_text(), (REPO / "LICENSE").read_text())
                self.assertTrue((out / "THIRD-PARTY-NOTICES.md").is_file())
                grok = out / "plugins/grok-made"
                files = sorted(p.relative_to(grok).as_posix() for p in grok.rglob("*") if p.is_file())
                self.assertEqual(files, GROK_FILES)
                manifest = json.loads((grok / "plugin.json").read_text())
                self.assertEqual(manifest["version"], workspace_version())
                self.assertEqual((grok / "hooks/bin/made-grok-status").read_bytes(), self.hook.read_bytes())
                claude = out / "plugins/claude-code-made"
                files = sorted(p.relative_to(claude).as_posix() for p in claude.rglob("*") if p.is_file())
                self.assertEqual(files, CLAUDE_FILES)
                manifest = json.loads((claude / ".claude-plugin/plugin.json").read_text())
                self.assertEqual(manifest["version"], workspace_version())
                self.assertEqual((claude / "bin/made-claude-status").read_bytes(), self.claude_hook.read_bytes())
                codex = out / "plugins/codex-made"
                files = sorted(p.relative_to(codex).as_posix() for p in codex.rglob("*") if p.is_file())
                self.assertEqual(files, CODEX_FILES)
                self.assertEqual((codex / CODEX_FILES[1]).read_bytes(), self.codex_hook.read_bytes())
                self.assertEqual(json.loads((codex / CODEX_FILES[3]).read_text())["version"], workspace_version())
                self.assertFalse((out / "plugin").exists())

    def browser_arguments(self) -> tuple:
        """The helper, and the arguments of a complete package with it."""
        helper = self.tmp / "build" / "made-browser"
        helper.write_bytes(b"\x7fELF fake helper")
        antigravity_hook = self.tmp / "build" / "made-antigravity-status"
        antigravity_hook.write_bytes(b"\x7fELF fake antigravity hook")
        return helper, [
            "--profile", "release", "--target", "x86_64-unknown-linux-gnu", "--app", str(self.app),
            "--hook", str(self.hook), "--claude-hook", str(self.claude_hook), "--codex-hook", str(self.codex_hook),
            "--browser-helper", str(helper), "--antigravity-hook", str(antigravity_hook)]

    def test_only_the_pinned_browser_is_staged_with_its_notices(self) -> None:
        browser = self.tmp / "build" / "downloaded"
        browser.write_bytes(b"the pinned program")
        pins = self.tmp / "pins.json"
        asset = {"name": "tool", "sha256": hashlib.sha256(b"the pinned program").hexdigest()}
        pins.write_text(json.dumps({"version": "1.2.3", "assets": {"x86_64-unknown-linux-gnu": asset}}))
        _, arguments = self.browser_arguments()
        arguments += ["--agent-browser", str(browser), "--stage"]
        out = self.tmp / "stage-pinned"
        with mock.patch.object(stage_desktop.fetch_agent_browser, "PINS", pins):
            stage_desktop.stage(stage_desktop.parse([*arguments, str(out)]))
            browser.write_bytes(b"another program")
            with self.assertRaises(SystemExit):
                stage_desktop.stage(stage_desktop.parse([*arguments, str(self.tmp / "stage-other")]))
        self.assertEqual((out / "agent-browser").read_bytes(), b"the pinned program")
        if os.name != "nt":
            self.assertTrue((out / "agent-browser").stat().st_mode & stat.S_IXUSR)
        notices = (out / "third-party/agent-browser.txt").read_bytes()
        self.assertEqual(notices, (REPO / "third-party/agent-browser.txt").read_bytes())

    def test_the_browser_skill_joins_every_plugin_package(self) -> None:
        helper, arguments = self.browser_arguments()
        out = self.tmp / "stage-browser"
        with self.assertRaises(SystemExit):
            # A package that is not staged would miss the skill unnoticed.
            stage_desktop.stage(stage_desktop.parse([*arguments[:-2], "--stage", str(self.tmp / "incomplete")]))
        stage_desktop.stage(stage_desktop.parse([*arguments, "--stage", str(out)]))
        # Only a package for users carries the CLI and its notices.
        self.assertFalse((out / "agent-browser").exists())
        agents = json.loads((REPO / "plugins/made-browser/agents.json").read_text())
        self.assertEqual(len(agents), 5)
        for entry in agents:
            skill = out / "plugins" / entry["folder"] / "skills/made-browser"
            files = sorted(p.relative_to(skill).as_posix() for p in skill.rglob("*") if p.is_file())
            self.assertEqual(files, ["SKILL.md", "bin/agent", "bin/made-browser"])
            self.assertEqual((skill / "bin/made-browser").read_bytes(), helper.read_bytes())
            self.assertEqual((skill / "bin/agent").read_text(), f"{entry['agent']} {entry['variable']}\n")
            if os.name != "nt":
                self.assertTrue((skill / "bin/made-browser").stat().st_mode & stat.S_IXUSR)

    def desktop_arguments(self) -> tuple:
        """A checkout with a desktop skill of its own, the helper, and the
        arguments of a complete package with both tools' helpers."""
        root = self.tmp / "checkout"
        shutil.copytree(REPO / "plugins", root / "plugins", ignore=shutil.ignore_patterns("node_modules"))
        shutil.copytree(HERE, root / ".github/scripts")
        for name in ("Cargo.toml", "README.md", "LICENSE", "THIRD-PARTY-NOTICES.md"):
            shutil.copy2(REPO / name, root / name)
        shutil.copytree(REPO / "third-party", root / "third-party")
        skill = root / "plugins/made-desktop/SKILL.md"
        skill.parent.mkdir(exist_ok=True)
        skill.write_text("the desktop skill\n")
        helper = self.tmp / "build" / "made-desktop"
        helper.write_bytes(b"\x7fELF fake desktop helper")
        _, arguments = self.browser_arguments()
        return root, helper, [*arguments, "--desktop-helper", str(helper)]

    def test_the_desktop_skill_joins_every_plugin_package(self) -> None:
        root, helper, arguments = self.desktop_arguments()
        out = self.tmp / "stage-desktop"
        stage_desktop.stage(stage_desktop.parse([*arguments, "--stage", str(out)]), root)
        self.assertFalse((out / "agent-desktop").exists())
        self.assertFalse((out / "third-party/agent-desktop.txt").exists())
        agents = json.loads((REPO / "plugins/made-browser/agents.json").read_text())
        for entry in agents:
            skills = out / "plugins" / entry["folder"] / "skills"
            self.assertEqual(sorted(p.name for p in skills.iterdir()), ["made-browser", "made-desktop"])
            skill = skills / "made-desktop"
            files = sorted(p.relative_to(skill).as_posix() for p in skill.rglob("*") if p.is_file())
            self.assertEqual(files, ["SKILL.md", "bin/agent", "bin/made-desktop"])
            self.assertEqual((skill / "SKILL.md").read_text(), "the desktop skill\n")
            self.assertEqual((skill / "bin/made-desktop").read_bytes(), helper.read_bytes())
            self.assertEqual((skill / "bin/agent").read_text(), f"{entry['agent']} {entry['variable']}\n")
            if os.name != "nt":
                self.assertTrue((skill / "bin/made-desktop").stat().st_mode & stat.S_IXUSR)

    def test_only_the_pinned_desktop_tool_is_staged_with_its_notices(self) -> None:
        tool = self.tmp / "fetched"
        tool.mkdir()
        files = {"agent-desktop": b"the pinned program", "its-helper": b"the pinned helper"}
        for name, content in files.items():
            (tool / name).write_bytes(content)
        (tool / "extra").write_bytes(b"never shipped")
        hashes = {name: hashlib.sha256(content).hexdigest() for name, content in files.items()}
        asset = {"name": "tool.tar.gz", "sha256": "0" * 64, "files": hashes}
        pins = self.tmp / "desktop-pins.json"
        pins.write_text(json.dumps({"version": "1.2.3", "assets": {"x86_64-unknown-linux-gnu": asset}}))
        root, _, arguments = self.desktop_arguments()
        arguments += ["--agent-desktop", str(tool), "--stage"]
        out = self.tmp / "stage-pinned-desktop"
        with mock.patch.object(stage_desktop.fetch_agent_desktop, "PINS", pins):
            stage_desktop.stage(stage_desktop.parse([*arguments, str(out)]), root)
            (tool / "its-helper").write_bytes(b"another helper")
            with self.assertRaises(SystemExit):
                stage_desktop.stage(stage_desktop.parse([*arguments, str(self.tmp / "stage-other")]), root)
            (tool / "its-helper").unlink()
            with self.assertRaises(SystemExit):
                stage_desktop.stage(stage_desktop.parse([*arguments, str(self.tmp / "stage-without")]), root)
        self.assertFalse((out / "extra").exists())
        for name, content in files.items():
            self.assertEqual((out / name).read_bytes(), content)
            if os.name != "nt":
                self.assertTrue((out / name).stat().st_mode & stat.S_IXUSR)
        notices = (out / "third-party/agent-desktop.txt").read_bytes()
        self.assertEqual(notices, (REPO / "third-party/agent-desktop.txt").read_bytes())

    def test_the_desktop_tool_needs_its_helper(self) -> None:
        _, arguments = self.browser_arguments()
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            stage_desktop.parse([*arguments, "--agent-desktop", str(self.tmp), "--stage", str(self.tmp / "out")])

    def test_servers_get_only_the_browser_skill(self) -> None:
        if os.name == "nt":
            self.skipTest("companions are staged on Linux and macOS")
        helper, _ = self.browser_arguments()
        build = helper.parent
        out = self.tmp / "companion"
        hooks = [build / f"made-{name}-status" for name in ("grok", "claude", "antigravity", "codex")]
        subprocess.run(
            [shutil.which("bash") or "bash", str(HERE / "stage-companion.sh"), "aarch64-apple-darwin", str(self.app),
             *map(str, hooks), str(helper), str(out)],
            check=True,
            env=dict(os.environ, LINKAGE_KIND="macos", LINKAGE_DEPLOYMENT_TARGET="12.0", LINKAGE_MINOS="12.0"),
        )
        self.assertEqual(len(json.loads((out / "manifest.json").read_text())["files"]), 37)
        self.assertEqual([p for p in out.rglob("*") if p.is_dir() and p.name == "made-desktop"], [])
        self.assertEqual(len([p for p in out.rglob("*") if p.is_dir() and p.name == "made-browser"]), 5)

    def test_executable_bits_on_unix(self) -> None:
        if os.name == "nt":
            self.skipTest("no executable bit on Windows")
        out = self.staged("release")
        for path in (
            out / "made-app",
            out / "plugins/grok-made/hooks/bin/made-grok-status",
            out / "plugins/claude-code-made/bin/made-claude-status",
            out / "plugins/codex-made" / CODEX_FILES[1],
        ):
            self.assertTrue(path.stat().st_mode & stat.S_IXUSR, path)

    def test_codex_windows_hook_name(self) -> None:
        out = self.tmp / "windows-codex"
        subprocess.run(
            [shutil.which("bash") or "bash", str(HERE / "stage-codex-plugin.sh"),
             "x86_64-pc-windows-msvc", str(self.codex_hook), str(out)],
            check=True,
        )
        self.assertEqual((out / f"{CODEX_FILES[1]}.exe").read_bytes(), self.codex_hook.read_bytes())
        self.assertFalse((out / CODEX_FILES[1]).exists())
        self.assertEqual((out / CODEX_FILES[2]).read_bytes(), (self.codex_source / CODEX_FILES[2]).read_bytes())

    def test_fails_when_a_claude_plugin_source_file_is_missing(self) -> None:
        for name in (".claude-plugin/plugin.json", "README.md", "hooks/hooks.json"):
            with self.subTest(missing=name):
                (self.claude_source / name).rename(self.claude_source / (name + ".off"))
                with self.assertRaises((SystemExit, subprocess.CalledProcessError)):
                    self.staged(name.replace("/", "-"))
                (self.claude_source / (name + ".off")).rename(self.claude_source / name)

    def test_fails_when_the_claude_hook_is_missing_or_empty(self) -> None:
        for label, content in (("missing", None), ("empty", b"")):
            with self.subTest(hook=label):
                if content is None:
                    self.claude_hook.unlink()
                else:
                    self.claude_hook.write_bytes(content)
                with self.assertRaises((SystemExit, subprocess.CalledProcessError)):
                    self.staged(label)

    def test_fails_when_the_claude_hook_lacks_its_executable_bit(self) -> None:
        if os.name == "nt":
            self.skipTest("no executable bit on Windows")
        real_run = subprocess.run

        def strip_bit(command, *args, **kwargs):
            result = real_run(command, *args, **kwargs)
            if "stage-claude-plugin.sh" in str(command[1]):
                (Path(command[-1]) / "bin/made-claude-status").chmod(0o644)
            return result

        with mock.patch.object(stage_desktop.subprocess, "run", strip_bit):
            with self.assertRaises(SystemExit):
                self.staged("release")

    def test_release_metadata(self) -> None:
        out = self.staged("release")
        data = json.loads((out / "version.json").read_text())
        self.assertEqual(data["profile"], "release")
        self.assertEqual(data["version"], workspace_version())
        self.assertNotEqual(data.get("installer"), "none")
        self.assertNotEqual(data.get("auto_update"), "none")
        self.assertEqual(data["auto_update"]["repository"], "wcgomes/made")
        self.assertFalse((out / "Cargo.toml").exists())

    def test_debug_metadata_keeps_the_development_contents(self) -> None:
        out = self.staged("debug")
        data = json.loads((out / "version.json").read_text())
        self.assertEqual(data["profile"], "debug")
        self.assertEqual(data["installer"], "none")
        self.assertEqual(data["auto_update"], "none")
        for name in ("README.md", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml"):
            self.assertTrue((out / name).is_file(), name)

    def test_refuses_to_overwrite_a_stage(self) -> None:
        self.staged("debug")
        with self.assertRaises(SystemExit):
            self.staged("debug")

    def test_workspace_version_is_semver(self) -> None:
        # A release checkout is stamped X.Y.Z; main carries the placeholder X.Y.Z-dev.
        self.assertRegex(workspace_version(), re.compile(r"^\d+\.\d+\.\d+(-dev)?$"))


if __name__ == "__main__":
    unittest.main()
