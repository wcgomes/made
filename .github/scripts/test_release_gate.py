#!/usr/bin/env python3
"""Tests for release-gate.py with a fake GitHub API (task 7.4)."""

from __future__ import annotations

import importlib.util
import io
import os
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
spec = importlib.util.spec_from_file_location("release_gate", HERE / "release-gate.py")
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)
fixture_spec = importlib.util.spec_from_file_location("test_check_versions", HERE / "test_check_versions.py")
fixtures = importlib.util.module_from_spec(fixture_spec)
fixture_spec.loader.exec_module(fixtures)


class FakeGitHub:
    def __init__(self, releases: list[dict]) -> None:
        self._releases = releases
        self.deleted: list[int] = []

    def releases(self) -> list[dict]:
        return [r for r in self._releases if r["id"] not in self.deleted]

    def delete_release(self, release_id: int) -> None:
        self.deleted.append(release_id)


def no_ancestry(tag: str, root: Path, main_ref: str) -> list[str]:
    """Stands in for the git ancestry check, which the tests below cover on a real repository."""
    return []


def release(release_id: int, tag: str, draft: bool = False, prerelease: bool = False) -> dict:
    return {"id": release_id, "tag_name": tag, "draft": draft, "prerelease": prerelease}


class ReleaseGateTest(unittest.TestCase):
    def setUp(self) -> None:
        self._dir = tempfile.TemporaryDirectory()
        self.root = Path(self._dir.name)

    def tearDown(self) -> None:
        self._dir.cleanup()

    def run_gate(self, tag: str, github: FakeGitHub, *extra: str) -> tuple[int, str]:
        err, out = io.StringIO(), io.StringIO()
        with redirect_stderr(err), redirect_stdout(out):
            code = gate.main(["--tag", tag, *extra], github=github, root=self.root, ancestry=no_ancestry)
        return code, err.getvalue() + out.getvalue()

    def test_a_newer_stable_tag_with_agreeing_versions_passes(self) -> None:
        fixtures.write_fixture(self.root, version="0.3.0")
        github = FakeGitHub([release(1, "v0.2.0"), release(2, "v0.9.0", prerelease=True)])
        code, text = self.run_gate("v0.3.0", github)
        self.assertEqual(code, 0, text)
        self.assertEqual(self.run_gate("v0.1.0", FakeGitHub([]))[0], 1, "workspace is 0.3.0")

    def test_first_release_passes_with_no_published_release(self) -> None:
        fixtures.write_fixture(self.root, version="0.1.0")
        self.assertEqual(self.run_gate("v0.1.0", FakeGitHub([]))[0], 0)

    def test_prerelease_tags_are_refused(self) -> None:
        fixtures.write_fixture(self.root, version="0.3.0-beta.1")
        code, text = self.run_gate("v0.3.0-beta.1", FakeGitHub([]))
        self.assertEqual(code, 1)
        self.assertIn("prerelease", text)

    def test_versions_not_greater_than_the_newest_stable_release_are_refused(self) -> None:
        for tag, version in (("v0.2.1", "0.2.1"), ("v0.3.0", "0.3.0")):
            with self.subTest(tag=tag), tempfile.TemporaryDirectory() as raw:
                root = Path(raw)
                fixtures.write_fixture(root, version=version)
                github = FakeGitHub([release(1, "v0.3.0"), release(2, "v0.2.0")])
                err = io.StringIO()
                with redirect_stderr(err), redirect_stdout(io.StringIO()):
                    code = gate.main(["--tag", tag], github=github, root=root, ancestry=no_ancestry)
                self.assertEqual(code, 1)
                self.assertIn("v0.3.0", err.getvalue())

    def test_an_already_published_tag_is_refused(self) -> None:
        fixtures.write_fixture(self.root, version="0.2.0")
        code, text = self.run_gate("v0.2.0", FakeGitHub([release(1, "v0.2.0")]))
        self.assertEqual(code, 1)
        self.assertIn("already published", text)

    def test_any_version_site_disagreement_is_refused(self) -> None:
        fixtures.write_fixture(self.root, version="0.2.0", package="0.1.0")
        code, text = self.run_gate("v0.2.0", FakeGitHub([]))
        self.assertEqual(code, 1)
        self.assertIn("plugins/opencode-made/package.json", text)
        with tempfile.TemporaryDirectory() as raw:
            fixtures.write_fixture(Path(raw), version="0.1.0")
            err = io.StringIO()
            with redirect_stderr(err), redirect_stdout(io.StringIO()):
                code = gate.main(["--tag", "v0.2.0"], github=FakeGitHub([]), root=Path(raw), ancestry=no_ancestry)
            self.assertEqual(code, 1)
            self.assertIn("0.2.0", err.getvalue())
            self.assertIn("0.1.0", err.getvalue())

    def test_an_unstamped_checkout_is_refused_and_a_stamped_one_passes(self) -> None:
        fixtures.write_fixture(self.root, version="0.0.0-dev")
        code, text = self.run_gate("v0.2.0", FakeGitHub([]))
        self.assertEqual(code, 1)
        self.assertIn("not stamped", text)
        stamped = Path(tempfile.mkdtemp(dir=self.root))
        fixtures.write_fixture(stamped, version="0.2.0")
        err, out = io.StringIO(), io.StringIO()
        with redirect_stderr(err), redirect_stdout(out):
            code = gate.main(["--tag", "v0.2.0"], github=FakeGitHub([]), root=stamped, ancestry=no_ancestry)
        self.assertEqual(code, 0, err.getvalue())

    def test_a_tag_not_on_main_is_refused_but_drafts_and_newest_checks_skip_the_ancestry(self) -> None:
        fixtures.write_fixture(self.root, version="0.2.0")
        err, out = io.StringIO(), io.StringIO()

        def off_main(tag: str, root: Path, main_ref: str) -> list[str]:
            return [f"{tag} is not on {main_ref}"]

        with redirect_stderr(err), redirect_stdout(out):
            code = gate.main(["--tag", "v0.2.0"], github=FakeGitHub([]), root=self.root, ancestry=off_main)
            drafts = gate.main(["--tag", "v0.2.0", "--delete-drafts"], github=FakeGitHub([]), root=self.root,
                               ancestry=off_main)
            newest = gate.main(["--tag", "v0.2.0", "--check-newest"], github=FakeGitHub([release(1, "v0.2.0")]),
                               root=self.root, ancestry=off_main)
        self.assertEqual(code, 1)
        self.assertIn("v0.2.0 is not on origin/main", err.getvalue())
        self.assertEqual((drafts, newest), (0, 0))

    def test_a_draft_left_by_a_failed_run_does_not_block_and_is_deleted(self) -> None:
        fixtures.write_fixture(self.root, version="0.2.0")
        github = FakeGitHub([release(7, "v0.2.0", draft=True), release(8, "v0.1.0"), release(9, "v0.1.5", draft=True)])
        self.assertEqual(self.run_gate("v0.2.0", github)[0], 0, "an unpublished draft is not a published release")
        code, text = self.run_gate("v0.2.0", github, "--delete-drafts")
        self.assertEqual(code, 0)
        self.assertEqual(github.deleted, [7], "only the draft for this tag is removed")
        self.assertIn("7", text)

    def test_the_publish_time_gate_refuses_after_a_newer_release_appeared(self) -> None:
        fixtures.write_fixture(self.root, version="0.2.0")
        github = FakeGitHub([release(1, "v0.1.0")])
        self.assertEqual(self.run_gate("v0.2.0", github)[0], 0, "the start-of-run gate passes")
        # Another tag published while this run built and smoke-tested.
        github._releases.append(release(2, "v0.3.0"))
        github._releases.append(release(3, "v0.2.0", draft=True))
        code, text = self.run_gate("v0.2.0", github)
        self.assertEqual(code, 1, "the gate re-run before publishing refuses")
        self.assertIn("v0.3.0", text)

    def test_check_newest_after_publishing(self) -> None:
        github = FakeGitHub([release(1, "v0.1.0"), release(2, "v0.2.0"), release(3, "v0.9.0", prerelease=True)])
        self.assertEqual(self.run_gate("v0.2.0", github, "--check-newest")[0], 0)
        github._releases.append(release(4, "v0.3.0"))
        code, text = self.run_gate("v0.2.0", github, "--check-newest")
        self.assertEqual(code, 1)
        self.assertIn("v0.3.0 is newer", text)
        self.assertEqual(self.run_gate("v0.4.0", github, "--check-newest")[0], 1, "unpublished tag")

    def test_published_releases_are_never_deleted(self) -> None:
        github = FakeGitHub([release(1, "v0.2.0")])
        self.run_gate("v0.2.0", github, "--delete-drafts")
        self.assertEqual(github.deleted, [])


class AncestryTest(unittest.TestCase):
    """The tagged commit must already be on main, checked against a real repository."""

    def setUp(self) -> None:
        self._dir = tempfile.TemporaryDirectory()
        self.root = Path(self._dir.name)
        self.env = {**os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
                    "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t"}
        self.git("init", "-q", "-b", "main")
        self.commit("main-1")

    def tearDown(self) -> None:
        self._dir.cleanup()

    def git(self, *args: str) -> str:
        return subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True,
                              text=True, env=self.env).stdout.strip()

    def commit(self, name: str) -> None:
        (self.root / name).write_text(name)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", name)

    def test_a_tag_on_main_passes_for_lightweight_and_annotated_tags(self) -> None:
        self.git("tag", "v0.1.0")
        self.git("tag", "-a", "v0.1.1", "-m", "release")
        self.commit("main-2")
        for tag in ("v0.1.0", "v0.1.1"):
            self.assertEqual(gate.ancestry_problems(tag, self.root, "main"), [], tag)

    def test_a_tag_on_a_side_branch_is_refused(self) -> None:
        self.git("checkout", "-q", "-b", "side")
        self.commit("side-1")
        self.git("tag", "v0.2.0")
        self.git("checkout", "-q", "main")
        self.commit("main-2")
        problems = gate.ancestry_problems("v0.2.0", self.root, "main")
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("is not on main", problems[0])

    def test_a_missing_tag_or_main_ref_is_refused(self) -> None:
        self.assertIn("is not in the checkout", gate.ancestry_problems("v0.3.0", self.root, "main")[0])
        self.git("tag", "v0.3.0")
        self.assertIn("origin/main is not in the checkout", gate.ancestry_problems("v0.3.0", self.root)[0])


if __name__ == "__main__":
    unittest.main()
