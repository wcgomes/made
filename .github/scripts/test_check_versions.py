#!/usr/bin/env python3
"""Tests for check-versions.py (add-release-auto-update task 2.1)."""

from __future__ import annotations

import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCRIPT = HERE / "check-versions.py"
spec = importlib.util.spec_from_file_location("check_versions", SCRIPT)
check_versions = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_versions)


def write_fixture(root: Path, version: str = "0.2.0", **overrides: str) -> None:
    def pick(key: str) -> str:
        return overrides.get(key, version)

    (root / "plugins/opencode-made/src").mkdir(parents=True)
    (root / "plugins/grok-made").mkdir(parents=True)
    (root / "plugins/antigravity-made").mkdir(parents=True)
    (root / "plugins/codex-made/plugins/made-codex/plugin.json").parent.mkdir(parents=True)
    (root / ".github/scripts").mkdir(parents=True)
    (root / "third-party").mkdir()
    (root / "THIRD-PARTY-NOTICES.md").write_text(
        "| [agent-browser](x/agent-browser/tree/v1.2.3) | 1.2.3 | L |\n"
        "| [agent-desktop](x/agent-desktop/tree/v{0}) | {0} | L |\n".format(overrides.get("listed", "4.5.6"))
    )
    (root / ".github/scripts/agent-browser.json").write_text('{"version": "1.2.3"}')
    (root / "third-party/agent-browser.txt").write_text(
        "Third-party notices for agent-browser %s\n\nmore\n" % overrides.get("notices", "1.2.3")
    )
    (root / ".github/scripts/agent-desktop.json").write_text('{"version": "4.5.6"}')
    (root / "third-party/agent-desktop.txt").write_text(
        "Third-party notices for agent-desktop %s\n\nmore\n" % overrides.get("desktop_notices", "4.5.6")
    )
    (root / "Cargo.toml").write_text(
        '[workspace]\nmembers = []\n\n[workspace.package]\nversion = "%s"\nedition = "2021"\n'
        '\n[dependencies]\nversion = "9.9.9"\n' % pick("cargo")
    )
    (root / "plugins/opencode-made/package.json").write_text(
        json.dumps({"name": "opencode-made", "version": pick("package")}, indent=2)
    )
    (root / "plugins/opencode-made/package-lock.json").write_text(
        json.dumps(
            {
                "name": "opencode-made",
                "version": pick("lock"),
                "lockfileVersion": 3,
                "packages": {"": {"name": "opencode-made", "version": pick("lock_root")}},
            },
            indent=2,
        )
    )
    (root / "plugins/opencode-made/src/protocol.ts").write_text(
        'export const PROTOCOL = 1;\nexport const PLUGIN_VERSION = "%s";\n' % pick("protocol")
    )
    (root / "plugins/grok-made/plugin.json").write_text(
        json.dumps({"name": "grok-made", "version": pick("grok")}, indent=2)
    )
    (root / "plugins/antigravity-made/plugin.json").write_text(
        json.dumps({"name": "antigravity-made", "version": pick("antigravity")}, indent=2)
    )
    (root / "plugins/codex-made/plugins/made-codex/plugin.json").write_text(
        json.dumps({"name": "made-codex", "version": pick("codex")}, indent=2)
    )


class CheckVersionsTest(unittest.TestCase):
    def setUp(self) -> None:
        self._dir = tempfile.TemporaryDirectory()
        self.root = Path(self._dir.name)

    def tearDown(self) -> None:
        self._dir.cleanup()

    def run_cli(self, *args: str) -> subprocess.CompletedProcess:
        return subprocess.run(
            [sys.executable, str(SCRIPT), "--root", str(self.root), *args],
            capture_output=True,
            text=True,
        )

    def test_notices_of_another_browser_version_fail(self) -> None:
        write_fixture(self.root, notices="1.2.2")
        problems = check_versions.check(self.root)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("agent-browser 1.2.2, not the pinned 1.2.3", problems[0])

    def test_a_list_with_another_version_fails(self) -> None:
        write_fixture(self.root, listed="4.5.5")
        problems = check_versions.check(self.root)
        self.assertEqual(problems, ["THIRD-PARTY-NOTICES.md does not list agent-desktop 4.5.6"])

    def test_notices_of_another_desktop_tool_version_fail(self) -> None:
        write_fixture(self.root, desktop_notices="4.5.5")
        problems = check_versions.check(self.root)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("agent-desktop 4.5.5, not the pinned 4.5.6", problems[0])

    def test_all_sites_equal_passes(self) -> None:
        write_fixture(self.root)
        self.assertEqual(check_versions.check(self.root), [])
        result = self.run_cli()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("0.2.0", result.stdout)

    def test_each_site_mismatch_names_site_and_versions(self) -> None:
        cases = {
            "package": "plugins/opencode-made/package.json",
            "lock": "plugins/opencode-made/package-lock.json (version)",
            "lock_root": 'plugins/opencode-made/package-lock.json (packages[""].version)',
            "protocol": "plugins/opencode-made/src/protocol.ts (PLUGIN_VERSION)",
            "grok": "plugins/grok-made/plugin.json",
            "codex": "plugins/codex-made/plugins/made-codex/plugin.json",
        }
        for key, label in cases.items():
            with self.subTest(site=key), tempfile.TemporaryDirectory() as raw:
                root = Path(raw)
                write_fixture(root, **{key: "0.2.1"})
                problems = check_versions.check(root)
                self.assertEqual(len(problems), 1, problems)
                self.assertIn(label, problems[0])
                self.assertIn("0.2.1", problems[0])
                self.assertIn("workspace version 0.2.0", problems[0])
                result = subprocess.run(
                    [sys.executable, str(SCRIPT), "--root", raw], capture_output=True, text=True
                )
                self.assertEqual(result.returncode, 1)
                self.assertIn(label, result.stderr)

    def test_hand_edit_of_only_the_workspace_fails_for_every_site(self) -> None:
        write_fixture(self.root, version="0.1.0", cargo="0.2.0")
        problems = check_versions.check(self.root)
        self.assertEqual(len(problems), 7, problems)
        for problem in problems:
            self.assertIn("version 0.1.0 differs from the workspace version 0.2.0", problem)

    def test_tag_mismatch_fails_naming_both_versions(self) -> None:
        write_fixture(self.root, version="0.1.0")
        result = self.run_cli("--tag", "v0.2.0")
        self.assertEqual(result.returncode, 1)
        self.assertIn("0.2.0", result.stderr)
        self.assertIn("0.1.0", result.stderr)

    def test_matching_tag_passes(self) -> None:
        write_fixture(self.root)
        result = self.run_cli("--tag", "v0.2.0")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_invalid_semver_fails(self) -> None:
        for bad in ("0.2", "01.2.0", "0.2.0.1", "x.y.z", ""):
            with self.subTest(version=bad), tempfile.TemporaryDirectory() as raw:
                root = Path(raw)
                write_fixture(root, version=bad)
                problems = check_versions.check(root)
                self.assertTrue(any("not a valid semantic version" in p for p in problems), problems)
        write_fixture(self.root)
        self.assertNotEqual(self.run_cli("--tag", "v0.2").returncode, 0)
        self.assertNotEqual(self.run_cli("--tag", "0.2.0").returncode, 0)

    def test_the_development_placeholder_agrees_but_is_not_a_release(self) -> None:
        write_fixture(self.root, version="0.0.0-dev")
        self.assertEqual(check_versions.check(self.root), [])
        self.assertEqual(self.run_cli().returncode, 0)
        for tag in ("v0.2.0", "v0.0.0-dev"):
            with self.subTest(tag=tag):
                result = self.run_cli("--tag", tag)
                self.assertEqual(result.returncode, 1)
        unstamped = self.run_cli("--tag", "v0.2.0")
        self.assertIn("not stamped", unstamped.stderr)
        self.assertIn("0.0.0-dev", unstamped.stderr)

    def test_a_stamped_checkout_matches_its_stable_tag(self) -> None:
        write_fixture(self.root, version="9.9.9")
        self.assertEqual(self.run_cli("--tag", "v9.9.9").returncode, 0)

    def test_prerelease_tag_is_refused(self) -> None:
        write_fixture(self.root, version="0.3.0-beta.1")
        result = self.run_cli("--tag", "v0.3.0-beta.1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("prerelease", result.stderr)

    def test_repository_versions_agree(self) -> None:
        self.assertEqual(check_versions.check(HERE.parents[1]), [])


if __name__ == "__main__":
    unittest.main()
