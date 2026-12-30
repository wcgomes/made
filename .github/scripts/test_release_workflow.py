#!/usr/bin/env python3
"""Structure tests for the release workflows (add-release-auto-update task 7.6)."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

import yaml

WORKFLOWS = Path(__file__).resolve().parents[1] / "workflows"
PINNED = re.compile(r"^[^@\s]+@[0-9a-f]{40}$")


def load(name: str) -> dict:
    data = yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))
    # PyYAML reads the bare `on` key as boolean true.
    if True in data:
        data["on"] = data.pop(True)
    return data


def steps(job: dict) -> list[dict]:
    return job.get("steps", [])


def uses_of(workflow: dict) -> list[str]:
    found = []
    for job in workflow["jobs"].values():
        if "uses" in job:
            found.append(job["uses"])
        found.extend(step["uses"] for step in steps(job) if "uses" in step)
    return found


def needs(job: dict) -> set[str]:
    value = job.get("needs", [])
    return {value} if isinstance(value, str) else set(value)


class ReleaseWorkflowTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.release = load("release.yml")
        cls.upgrade = load("upgrade-check.yml")
        cls.companions = load("ci-ssh-remote.yml")
        cls.release_text = (WORKFLOWS / "release.yml").read_text(encoding="utf-8")

    def test_only_v_tags_trigger_a_release(self) -> None:
        self.assertEqual(self.release["on"], {"push": {"tags": ["v*"]}})

    def test_job_order_is_gate_build_smoke_publish_upgrade_check(self) -> None:
        jobs = self.release["jobs"]
        self.assertIn("gate", needs(jobs["build"]))
        self.assertIn("gate", needs(jobs["companions"]))
        self.assertEqual(needs(jobs["smoke"]), {"build"})
        self.assertEqual(needs(jobs["publish"]), {"gate", "build", "smoke"})
        self.assertEqual(needs(jobs["upgrade-check"]), {"publish"})
        self.assertEqual(jobs["upgrade-check"]["uses"], "./.github/workflows/upgrade-check.yml")

    def test_publish_needs_every_target_runs_in_release_environment_and_alone_writes(self) -> None:
        jobs = self.release["jobs"]
        self.assertEqual(self.release["permissions"], {"contents": "read"})
        publish = jobs["publish"]
        self.assertEqual(publish["environment"], "release")
        self.assertEqual(publish["permissions"], {"contents": "write"})
        for name, job in jobs.items():
            if name != "publish":
                self.assertNotEqual(job.get("permissions", {}).get("contents"), "write", name)
        channels = {entry["channel"] for entry in jobs["build"]["strategy"]["matrix"]["include"]}
        self.assertEqual(channels, {"win-x64", "osx-arm64", "linux-x64"})
        smoke = {(e["channel"], form) for e in jobs["smoke"]["strategy"]["matrix"]["include"] for form in e["forms"].split()}
        for expected in [("win-x64", "setup"), ("osx-arm64", "pkg"), ("osx-arm64", "zip"),
                         ("linux-x64", "appimage")]:
            self.assertIn(expected, smoke)

    def test_no_release_job_restores_a_cache(self) -> None:
        for name, job in self.release["jobs"].items():
            for step in steps(job):
                uses = step.get("uses", "")
                self.assertFalse(uses.startswith(("actions/cache", "Swatinem/rust-cache")), f"{name}: {uses}")
                self.assertNotIn("cache", step.get("with", {}), f"{name}: {step.get('name')}")
        self.assertEqual(self.release["jobs"]["companions"]["with"], {"release": True})
        for name, job in self.companions["jobs"].items():
            for step in steps(job):
                self.assertFalse(step.get("uses", "").startswith(("actions/cache", "Swatinem/rust-cache")), name)

    def test_every_third_party_action_is_pinned_to_a_commit(self) -> None:
        for workflow in (self.release, self.upgrade, self.companions):
            for uses in uses_of(workflow):
                if uses.startswith("./"):
                    continue
                self.assertRegex(uses.split(" ")[0], PINNED)

    def test_publish_rechecks_the_gate_and_serializes_across_tags(self) -> None:
        publish = self.release["jobs"]["publish"]
        self.assertEqual(publish["concurrency"], {"group": "release-publish", "cancel-in-progress": False})
        runs = [step.get("run", "") for step in steps(publish)]
        create = next(i for i, run in enumerate(runs) if "gh release create" in run)
        patch = next(i for i, run in enumerate(runs) if "make_latest=true" in run)
        gates = [
            i for i, run in enumerate(runs)
            if "release-gate.py" in run and "--delete-drafts" not in run and "--check-newest" not in run
        ]
        self.assertTrue(any(create < i < patch for i in gates), "full gate between draft creation and publish")
        self.assertTrue(any("--check-newest" in run for run in runs[patch + 1:]), "newest check after publish")

    def test_every_job_that_builds_stamps_the_tag_version_before_cargo(self) -> None:
        stamp = ".github/scripts/stamp-release-version.sh"

        def index_of(job: dict, needle: str) -> int | None:
            for i, step in enumerate(steps(job)):
                if needle in step.get("run", ""):
                    return i
            return None

        for name in ("gate", "build", "publish"):
            job = self.release["jobs"][name]
            stamped = index_of(job, stamp)
            self.assertIsNotNone(stamped, f"{name} stamps the tag's version")
            cargo = index_of(job, "cargo build")
            if cargo is not None:
                self.assertLess(stamped, cargo, f"{name}: stamp before any cargo build")
        for name in ("gate", "publish"):
            checkout = next(s for s in steps(self.release["jobs"][name]) if s.get("uses", "").startswith("actions/checkout"))
            self.assertEqual(checkout["with"], {"fetch-depth": 0}, f"{name} needs full history for the main ancestry check")
        # Every companion/askpass job compiles; the SSH smoke only runs a downloaded companion.
        for name in ("linux-companion", "macos-companion", "windows-askpass"):
            job = self.companions["jobs"][name]
            stamped = [i for i, step in enumerate(steps(job)) if stamp in step.get("run", "")]
            self.assertEqual(len(stamped), 1, name)
            self.assertEqual(steps(job)[stamped[0]]["if"], "${{ inputs.release }}", name)
            first_build = next(i for i, step in enumerate(steps(job)) if "build" in step.get("name", "").lower())
            self.assertLess(stamped[0], first_build, f"{name}: stamp before the first build step")
        self.assertFalse(any(stamp in step.get("run", "") for step in steps(self.companions["jobs"]["ssh-smoke"])))

    def test_the_release_never_commits_or_pushes_the_stamp(self) -> None:
        for name in ("release.yml", "ci-ssh-remote.yml"):
            text = (WORKFLOWS / name).read_text(encoding="utf-8")
            for forbidden in ("git commit", "git push", "git add", "git tag"):
                self.assertNotIn(forbidden, text, name)

    def test_container_images_are_digest_pinned(self) -> None:
        image = re.compile(r"\b(?:rust|ubuntu|debian|fedora|alpine|docker\.io/[\w./-]+):[\w.-]+(@sha256:[0-9a-f]{64})?")
        for name in ("release.yml", "upgrade-check.yml", "ci-ssh-remote.yml"):
            text = (WORKFLOWS / name).read_text(encoding="utf-8")
            for match in image.finditer(text):
                self.assertTrue(match.group(1), f"{name}: container image {match.group(0)} is not digest-pinned")
        self.assertRegex((WORKFLOWS / "ci-ssh-remote.yml").read_text(), r"rust:1-bullseye@sha256:[0-9a-f]{64}")

    def test_the_release_is_marked_latest_explicitly(self) -> None:
        publish = self.release["jobs"]["publish"]
        self.assertTrue(any("make_latest=true" in step.get("run", "") for step in steps(publish)))

    def test_the_upgrade_check_is_manual_and_callable_with_read_only_permissions(self) -> None:
        self.assertIn("workflow_dispatch", self.upgrade["on"])
        self.assertIn("workflow_call", self.upgrade["on"])
        self.assertEqual(self.upgrade["permissions"], {"contents": "read"})
        for job in self.upgrade["jobs"].values():
            self.assertNotIn("write", str(job.get("permissions", {})))

    def test_the_app_icon_reaches_every_platform_package(self) -> None:
        build_steps = {step.get("name"): step.get("run", "") for step in steps(self.release["jobs"]["build"])}
        icons = "crates/made-app/assets/app-icon"
        compose = build_steps["Compose the macOS bundle"]
        self.assertIn(f"--icon {icons}/made-icon.icns", compose)
        pack = build_steps["Pack with Velopack"]
        self.assertIn(f"icons={icons}\n", pack)
        pack = pack.replace("$icons", icons)
        cases = {os: line for os, line in re.findall(r"^\s*(Windows|Linux)\) (.*) ;;$", pack, re.MULTILINE)}
        self.assertIn(f'--icon "{icons}/made-icon.ico"', cases["Windows"])
        self.assertIn(f'--icon "{icons}/made-icon-512.png"', cases["Linux"])
        repo = WORKFLOWS.parents[1]
        for icon in re.findall(r'--icon "?([^\s")]+)', "\n".join([compose, *cases.values()])):
            self.assertTrue((repo / icon).is_file(), f"missing icon asset {icon}")

    def test_the_packages_carry_the_browser_and_the_release_checks_it(self) -> None:
        build = {step.get("name"): step.get("run", "") for step in steps(self.release["jobs"]["build"])}
        for name in ("Check the Linux baseline (glibc 2.35, NEEDED allowlist)", "Check the macOS minimum OS (12.0)",
                     "Check the Windows imports (static CRT)"):
            self.assertRegex(build[name], r"release[/\\]made-browser", name)
            self.assertRegex(build[name], r"browser[/\\]agent-browser", name)
        artifacts = steps(load("ci-artifacts.yml")["jobs"]["package"])
        stages = [build["Stage the release tree"], *(step["run"] for step in artifacts if "--stage " in step.get("run", ""))]
        for stage in (run for run in stages if "stage-desktop-package.py" in run):
            self.assertIn("--browser-helper ", stage)
            self.assertIn("--agent-browser ", stage)
        names = list(build)
        self.assertLess(names.index("Fetch agent-browser"), names.index("Stage the release tree"))

    def test_the_packages_carry_desktop_control_and_the_release_checks_it(self) -> None:
        build = {step.get("name"): step.get("run", "") for step in steps(self.release["jobs"]["build"])}
        for name, helpers in (
            ("Check the Linux baseline (glibc 2.35, NEEDED allowlist)", ("agent-desktop-linux-clipboard-owner",)),
            ("Check the macOS minimum OS (12.0)", ("agent-desktop-macos-helper",)),
            ("Check the Windows imports (static CRT)", ()),
        ):
            self.assertRegex(build[name], r"release[/\\]made-desktop", name)
            self.assertRegex(build[name], r"desktop[/\\]agent-desktop(\.exe)?\"", name)
            for helper in helpers:
                self.assertIn(f"dist/desktop/{helper}", build[name], name)
        artifacts = steps(load("ci-artifacts.yml")["jobs"]["package"])
        for runs in (list(build.values()), [step.get("run", "") for step in artifacts]):
            text = "\n".join(runs)
            self.assertRegex(text, r'fetch-agent-desktop\.py --target "\$TARGET" --out "?dist/desktop\b')
            self.assertRegex(text, r"cargo build [^\n]*-p made-platform --bin made-desktop "
                                   r"--no-default-features --features desktop-helper")
            stage = next(run for run in runs if "stage-desktop-package.py" in run)
            self.assertIn("--desktop-helper ", stage)
            self.assertIn("--agent-desktop dist/desktop", stage)
        names = list(build)
        self.assertLess(names.index("Fetch agent-desktop"), names.index("Check the Linux baseline (glibc 2.35, NEEDED allowlist)"))

    def test_the_live_browser_tests_run_on_every_platform_with_a_sandbox(self) -> None:
        source = (WORKFLOWS.parents[1] / "crates/made-app/src/browser/mod.rs").read_text(encoding="utf-8")
        for name, runs in (("macos", 1), ("windows", 1), ("linux", 2)):
            job = steps(load(f"ci-{name}.yml")["jobs"][name])
            live = [step for step in job if "TESTS" in step.get("env", {})]
            self.assertEqual(len(live), runs, name)
            # With CI set, agent-browser starts Chrome without its sandbox.
            for step in job:
                if step in live or 'agent-browser" open' in step.get("run", ""):
                    self.assertIn("unset CI\n", step["run"], step["name"])
            for step in live:
                self.assertIn("cargo test", step["run"])
                for test in step["env"]["TESTS"].split():
                    self.assertEqual(source.count(f"fn {test}"), 1, test)
        # On Linux once as Ubuntu is installed, and once without its restriction.
        restriction = [step["run"][-1] for step in job if "apparmor_restrict_unprivileged_userns=" in step.get("run", "")]
        self.assertEqual(restriction, ["1", "0"])
        names = [step["name"] for step in job]
        order = ["Restrict unprivileged user namespaces", "Check that the restriction stops a downloaded Chrome",
                 live[0]["name"], "Lift the restriction", live[1]["name"]]
        self.assertEqual([name for name in names if name in order], order)

    def test_the_live_desktop_tests_run_where_the_system_can_do_them(self) -> None:
        source = (WORKFLOWS.parents[1] / "crates/made-app/src/desktop/tests.rs").read_text(encoding="utf-8")
        existing = re.findall(r'#\[ignore = "[^"]+"\]\nfn (live_desktop_\w+)\(', source)
        self.assertEqual(source.count("fn live_desktop_"), len(existing))
        # Needs the permission, so a person runs it.
        existing.remove("live_desktop_two_conversations_write_apart")
        run = {name: set(re.findall(r"\blive_desktop_\w+", (WORKFLOWS / f"ci-{name}.yml").read_text(encoding="utf-8")))
               for name in ("macos", "windows", "linux")}
        self.assertEqual(set().union(*run.values()), set(existing))
        self.assertEqual(run["macos"], {"live_desktop_denied_permission_is_told"})
        self.assertEqual(run["windows"], {"live_desktop_editor_is_written_and_closed"})

    def test_a_pull_request_uses_two_machines_of_macos_and_two_of_windows(self) -> None:
        machines = {"macos": 0, "windows": 0}
        for path in WORKFLOWS.glob("*.yml"):
            workflow = load(path.name)
            if "pull_request" not in workflow["on"]:
                continue
            for job in workflow["jobs"].values():
                if job.get("if") in ("github.event_name == 'push'", "github.event_name != 'pull_request'"):
                    continue
                matrix = job.get("strategy", {}).get("matrix", {}).get("include", [{}])
                for entry in matrix:
                    system = entry.get("os", job["runs-on"]).split("-")[0]
                    if system in machines:
                        machines[system] += 1
        self.assertEqual(machines, {"macos": 2, "windows": 2})

    def test_only_main_fills_the_one_cache_of_each_system(self) -> None:
        for path in WORKFLOWS.glob("*.yml"):
            workflow = load(path.name)
            for name, job in workflow["jobs"].items():
                for step in steps(job):
                    self.assertFalse(step.get("uses", "").startswith("actions/cache"), f"{path.name} {name}")
                    if not step.get("uses", "").startswith("Swatinem/rust-cache"):
                        continue
                    self.assertEqual(step["with"]["shared-key"], "workspace", f"{path.name} {name}")
                    saves = step["with"].get("save-if", True)
                    self.assertEqual(saves, (path.name, name) == ("ci.yml", "cache"), f"{path.name} {name}")
                    # rust-cache makes these part of the key.
                    self.assertEqual(workflow["env"]["RUST_BACKTRACE"], 1, path.name)
                    self.assertEqual(workflow["env"]["CARGO_TERM_COLOR"], "always", path.name)
                    self.assertEqual(workflow["env"]["CARGO_PROFILE_DEV_DEBUG"], "line-tables-only", path.name)
        cache = load("ci.yml")["jobs"]["cache"]
        self.assertEqual(cache["if"], "github.event_name == 'push'")
        # REL-02 asks for it on every push to main too.
        self.assertTrue(any("check-versions.py" in step.get("run", "") for step in steps(cache)))

    def test_the_upgrade_check_covers_every_form_with_both_choices(self) -> None:
        job = self.upgrade["jobs"]["upgrade"]
        forms = {entry["os"]: entry["forms"] for entry in job["strategy"]["matrix"]["include"]}
        self.assertEqual(forms, {"windows-2025": "setup", "macos-15": "pkg zip", "ubuntu-24.04": "appimage"})
        check = next(step["run"] for step in steps(job) if "upgrade-check.py" in step.get("run", ""))
        self.assertIn("for form in $FORMS; do", check)
        self.assertIn("for automatic in on off; do", check)

    def test_no_release_build_enables_the_test_only_update_seam(self) -> None:
        for name in ("release.yml", "upgrade-check.yml", "ci-ssh-remote.yml"):
            text = (WORKFLOWS / name).read_text(encoding="utf-8")
            self.assertNotIn("update-test-seam", text, name)
        builds = [line for line in self.release_text.splitlines() if "cargo build" in line]
        self.assertTrue(builds)
        for line in builds:
            self.assertIn("--release", line)
            # The one feature of a release build: the desktop helper's own code.
            if "--bin made-desktop " in line:
                line = line.replace(" --features desktop-helper ", " ")
            self.assertNotIn("--features", line)
            self.assertNotIn("--all-features", line)


if __name__ == "__main__":
    unittest.main()
