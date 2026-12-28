#!/usr/bin/env python3
"""Stage one desktop package tree for a development artifact or a release.

Usage: stage-desktop-package.py --profile debug|release --target TRIPLE
       --app PATH --hook PATH --claude-hook PATH [--codex-hook PATH]
       [--browser-helper PATH [--agent-browser PATH]]
       [--desktop-helper PATH [--agent-desktop DIR]] --stage DIR

The tree holds made-app, the app-owned `plugins/opencode-made` package without
`node_modules`, the shipped `plugins/grok-made` package staged only through
`stage-grok-plugin.sh`, the shipped `plugins/claude-code-made` package staged
only through stage-claude-plugin.sh, the Codex marketplace when its hook is supplied,
the `made-browser` and `made-desktop` skills inside each plugin package when
their helpers are supplied, the pinned `agent-browser` and `agent-desktop`
releases with their notices when they are supplied,
README.md, LICENSE, THIRD-PARTY-NOTICES.md, and version.json. Debug artifacts also carry Cargo metadata
and toolchain files.
Companions and askpass are added afterwards by assemble-desktop-package.py.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import re
import shutil
import stat
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
UPDATE_REPO = "wcgomes/made"
BROWSER_NOTICES = "third-party/agent-browser.txt"
DESKTOP_NOTICES = "third-party/agent-desktop.txt"


def sibling(name: str):
    """Another script of this folder, as a module."""
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), Path(__file__).with_name(f"{name}.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


fetch_agent_browser = sibling("fetch-agent-browser")
fetch_agent_desktop = sibling("fetch-agent-desktop")
stage_skill = sibling("stage-browser-skill").stage_skill

COMPANION_TARGETS = [
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
]


def fail(message: str) -> None:
    print(f"staging failed: {message}", file=sys.stderr)
    raise SystemExit(1)


def workspace_version(root: Path) -> str:
    in_section = False
    for line in (root / "Cargo.toml").read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            in_section = stripped == "[workspace.package]"
        elif in_section:
            match = re.match(r'^version\s*=\s*"([^"]+)"', stripped)
            if match:
                return match.group(1)
    return "unknown"


def tool_version(command: list[str]) -> str:
    try:
        return subprocess.run(command, capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return "unknown"


def make_executable(path: Path) -> None:
    if os.name != "nt":
        path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def metadata(root: Path, profile: str, target: str, windows: bool) -> dict:
    plugin = json.loads((root / "plugins/opencode-made/package.json").read_text(encoding="utf-8"))
    data = {
        "name": "made",
        "version": workspace_version(root),
        "profile": profile,
        "target": target,
        "runner_os": os.environ.get("RUNNER_OS"),
        "runner_arch": os.environ.get("RUNNER_ARCH"),
        "commit": os.environ.get("GITHUB_SHA"),
        "ref": os.environ.get("GITHUB_REF_NAME"),
        "rustc": tool_version(["rustc", "--version"]),
        "cargo": tool_version(["cargo", "--version"]),
        "plugin": {"name": plugin.get("name"), "version": plugin.get("version")},
        "signing": "none",
        "notarization": "none",
        "companions": {
            "layout": "remote/<target>/made-remote",
            "targets": COMPANION_TARGETS,
            "askpass": "made-askpass.exe" if windows else "made-askpass",
            "runtime_download": "none",
        },
    }
    if profile == "release":
        data["installer"] = "velopack"
        data["auto_update"] = {"source": "github-releases", "repository": UPDATE_REPO}
    else:
        data["installer"] = "none"
        data["auto_update"] = "none"
    return data


def stage_notices(root: Path, name: str, out: Path) -> None:
    (out / name).parent.mkdir(exist_ok=True)
    shutil.copyfile(root / name, out / name)


def stage_agent_browser(root: Path, browser: Path, target: str, exe: str, out: Path) -> None:
    """Add the browser CLI, only the pinned one, and the notices it needs."""
    version, asset = fetch_agent_browser.pinned(target)
    if not browser.is_file():
        fail(f"agent-browser missing: {browser}")
    program = out / f"agent-browser{exe}"
    shutil.copyfile(browser, program)
    if fetch_agent_browser.sha256(program) != asset["sha256"]:
        fail(f"hash mismatch: {browser} is not {asset['name']} {version}")
    make_executable(program)
    stage_notices(root, BROWSER_NOTICES, out)


def stage_agent_desktop(root: Path, desktop: Path, target: str, out: Path) -> None:
    """Add the desktop CLI with its own helper, only the pinned ones, and the
    notices they need."""
    version, asset = fetch_agent_desktop.pinned(target)
    for name, digest in asset["files"].items():
        if not (desktop / name).is_file():
            fail(f"agent-desktop missing: {desktop / name}")
        program = out / name
        shutil.copyfile(desktop / name, program)
        if fetch_agent_desktop.sha256(program.read_bytes()) != digest:
            fail(f"hash mismatch: {desktop / name} is not from {asset['name']} {version}")
        make_executable(program)
    stage_notices(root, DESKTOP_NOTICES, out)


def stage(args: argparse.Namespace, root: Path = ROOT) -> Path:
    windows = args.target.endswith("-windows-msvc")
    exe = ".exe" if windows else ""
    out: Path = args.stage
    if out.exists():
        fail(f"refusing to overwrite an existing stage: {out}")
    if not args.app.is_file() or args.app.stat().st_size <= 0:
        fail(f"made-app binary missing or empty: {args.app}")
    out.mkdir(parents=True)
    app = out / f"made-app{exe}"
    shutil.copy2(args.app, app)
    make_executable(app)

    extras = ["README.md", "LICENSE", "THIRD-PARTY-NOTICES.md"]
    if args.profile == "debug":
        extras += ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"]
    for name in extras:
        shutil.copy2(root / name, out / name)

    # Release AppPaths resolves the app-owned plugin at
    # <install_root>/plugins/opencode-made, never the obsolete singular directory.
    shutil.copytree(
        root / "plugins/opencode-made",
        out / "plugins/opencode-made",
        ignore=shutil.ignore_patterns("node_modules"),
    )
    if not (out / "plugins/opencode-made/package.json").is_file():
        fail("plugins/opencode-made/package.json was not staged")

    # The shipped grok-made package is staged only by the shared script, so the
    # local copy and the remote copies are byte-for-byte the same package.
    bash = shutil.which("bash") or "bash"
    subprocess.run(
        [bash, str(root / ".github/scripts/stage-grok-plugin.sh"), args.target, str(args.hook),
         str(out / "plugins/grok-made")],
        check=True,
    )
    hook = out / "plugins/grok-made/hooks/bin" / f"made-grok-status{exe}"
    for required in ("plugin.json", "hooks/hooks.json"):
        if not (out / "plugins/grok-made" / required).is_file():
            fail(f"plugins/grok-made/{required} was not staged")
    if not hook.is_file() or hook.stat().st_size <= 0:
        fail(f"native hook missing or empty: {hook}")
    if any((out / "plugins/grok-made").rglob("*.py")):
        fail("plugins/grok-made must not contain a Python file")
    # The shipped claude-code-made package follows the same rule.
    subprocess.run(
        [bash, str(root / ".github/scripts/stage-claude-plugin.sh"), args.target, str(args.claude_hook),
         str(out / "plugins/claude-code-made")],
        check=True,
    )
    claude = out / "plugins/claude-code-made"
    claude_hook = claude / "bin" / f"made-claude-status{exe}"
    for required in (".claude-plugin/plugin.json", "README.md", "hooks/hooks.json"):
        if not (claude / required).is_file():
            fail(f"plugins/claude-code-made/{required} was not staged")
    if not claude_hook.is_file() or claude_hook.stat().st_size <= 0:
        fail(f"native Claude Code hook missing or empty: {claude_hook}")
    if os.name != "nt" and not claude_hook.stat().st_mode & stat.S_IXUSR:
        fail(f"native Claude Code hook is not executable: {claude_hook}")
    if args.antigravity_hook is not None:
        subprocess.run(
            [bash, str(root / ".github/scripts/stage-antigravity-plugin.sh"), args.target,
             str(args.antigravity_hook), str(out / "plugins/antigravity-made")],
            check=True,
        )
        agy = out / "plugins/antigravity-made"
        agy_hook = agy / "bin" / f"made-antigravity-status{exe}"
        for required in ("plugin.json", "README.md", "hooks.json"):
            if not (agy / required).is_file():
                fail(f"plugins/antigravity-made/{required} was not staged")
        if not agy_hook.is_file() or agy_hook.stat().st_size <= 0:
            fail(f"native Antigravity hook missing or empty: {agy_hook}")
        if os.name != "nt" and not agy_hook.stat().st_mode & stat.S_IXUSR:
            fail(f"native Antigravity hook is not executable: {agy_hook}")
    if args.codex_hook is not None:
        subprocess.run(
            [bash, str(root / ".github/scripts/stage-codex-plugin.sh"), args.target,
             str(args.codex_hook), str(out / "plugins/codex-made")],
            check=True,
        )

    if args.browser_helper is not None:
        stage_skill(root, "made-browser", args.browser_helper, exe, out / "plugins")
    if args.agent_browser is not None:
        stage_agent_browser(root, args.agent_browser, args.target, exe, out)
    if args.desktop_helper is not None:
        stage_skill(root, "made-desktop", args.desktop_helper, exe, out / "plugins")
    if args.agent_desktop is not None:
        stage_agent_desktop(root, args.agent_desktop, args.target, out)

    if (out / "plugin").exists():
        fail("stage contains the obsolete plugin/ path")

    (out / "version.json").write_text(
        json.dumps(metadata(root, args.profile, args.target, windows), indent=2) + "\n", encoding="utf-8"
    )
    for path in sorted(p for p in out.rglob("*") if p.is_file()):
        print(path.relative_to(out).as_posix())
    return out


def parse(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--profile", choices=["debug", "release"], required=True)
    parser.add_argument("--target", required=True)
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--hook", type=Path, required=True)
    parser.add_argument("--claude-hook", type=Path, required=True)
    parser.add_argument("--antigravity-hook", type=Path, default=None)
    parser.add_argument("--codex-hook", type=Path, default=None)
    parser.add_argument("--browser-helper", type=Path, default=None)
    parser.add_argument("--agent-browser", type=Path, default=None)
    parser.add_argument("--desktop-helper", type=Path, default=None)
    parser.add_argument("--agent-desktop", type=Path, default=None)
    parser.add_argument("--stage", type=Path, required=True)
    args = parser.parse_args(argv)
    if args.agent_browser is not None and args.browser_helper is None:
        parser.error("--agent-browser needs --browser-helper: no agent could use it")
    if args.agent_desktop is not None and args.desktop_helper is None:
        parser.error("--agent-desktop needs --desktop-helper: no agent could use it")
    return args


if __name__ == "__main__":
    stage(parse())
