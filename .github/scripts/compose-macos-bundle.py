#!/usr/bin/env python3
"""Compose the macOS Made.app from an assembled desktop stage (probe 1.3).

Usage: compose-macos-bundle.py --stage DIR --bundle OUT/Made.app --version X.Y.Z --icon Made.icns

Velopack packs a prebuilt `.app` as is. Mach-O executables (`made-app`,
`made-askpass`, `made-open`, `agent-browser`, `agent-desktop` and its helper) go to
`Contents/MacOS`; everything else (plugins, LICENSE,
the notices of the browser and of the desktop tool, README, version.json, the companion tree) goes to `Contents/Resources`,
because files that are not Mach-O lose their code signature in Velopack's
update package when they live in `Contents/MacOS`. `Contents/MacOS/remote` is a
relative symlink to `../Resources/remote`, so companions still resolve beside
the executable while `AppPaths` resolves plugins from `Contents/Resources`.
`vpk pack --icon` is ignored for a prebuilt `.app`, so the `.icns` is installed
here as `Contents/Resources/Made.icns` and named by `CFBundleIconFile`.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import stat
import sys
from pathlib import Path

EXECUTABLES = ("made-app", "made-askpass", "made-open", "agent-browser", "agent-desktop", "agent-desktop-macos-helper")
BUNDLE_ID = "io.github.wcgomes.made"
ICON_NAME = "Made"
AGENTS = Path(__file__).resolve().parents[2] / "plugins/made-browser/agents.json"


def fail(message: str) -> None:
    print(f"bundle failed: {message}", file=sys.stderr)
    raise SystemExit(1)


def info_plist(version: str) -> str:
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleExecutable</key><string>made-app</string>
  <key>CFBundleIconFile</key><string>{ICON_NAME}</string>
  <key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>Made</string>
  <key>CFBundleDisplayName</key><string>Made</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{version}</string>
  <key>CFBundleVersion</key><string>{version}</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"""


def compose(stage: Path, bundle: Path, version: str, icon: Path) -> None:
    if bundle.exists():
        fail(f"refusing to overwrite {bundle}")
    if not icon.is_file():
        fail(f"icon {icon} is not a file")
    for name in EXECUTABLES:
        if not (stage / name).is_file():
            fail(f"stage is missing {name}")
    macos = bundle / "Contents" / "MacOS"
    resources = bundle / "Contents" / "Resources"
    macos.mkdir(parents=True)
    resources.mkdir(parents=True)
    (bundle / "Contents" / "Info.plist").write_text(info_plist(version), encoding="utf-8")
    for entry in sorted(stage.iterdir()):
        destination = (macos if entry.name in EXECUTABLES else resources) / entry.name
        if entry.is_dir():
            shutil.copytree(entry, destination, symlinks=False)
        else:
            shutil.copy2(entry, destination)
    if not (resources / "remote").is_dir():
        fail("stage has no remote/ companion tree")
    os.symlink("../Resources/remote", macos / "remote")
    shutil.copy2(icon, resources / f"{ICON_NAME}.icns")
    agents = json.loads(AGENTS.read_text(encoding="utf-8"))
    packages = [resources / "plugins" / agent["folder"] / "skills" for agent in agents]
    helpers = [skills / tool / "bin" / tool for skills in packages for tool in ("made-browser", "made-desktop")]
    desktop = [skills / "made-desktop" / name for skills in packages for name in ("SKILL.md", "bin/agent")]
    for path in helpers + desktop:
        if not path.is_file():
            fail(f"bundle is missing {path.relative_to(bundle)}")
    for path in [macos / name for name in EXECUTABLES] + helpers + list((resources / "remote").rglob("made-remote")) + list(
        (resources / "remote").rglob("made-grok-status")
    ) + list((resources / "plugins").rglob("made-grok-status")) + list(
        (resources / "remote").rglob("made-antigravity-status")
    ) + list((resources / "plugins").rglob("made-antigravity-status")) + list(
        (resources / "remote").rglob("made-codex-status")
    ) + list((resources / "remote").rglob("made-browser")) + list((resources / "remote").rglob("agent-browser")
    ) + list((resources / "plugins").rglob("made-codex-status")):
        path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    for required in ("plugins/opencode-made/package.json", "plugins/grok-made/plugin.json", "plugins/antigravity-made/plugin.json", "plugins/codex-made/.agents/plugins/marketplace.json", "LICENSE", "THIRD-PARTY-NOTICES.md", "third-party/agent-browser.txt", "third-party/agent-desktop.txt"):
        if not (resources / required).is_file():
            fail(f"bundle is missing Contents/Resources/{required}")
    print(f"composed {bundle}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--stage", type=Path, required=True)
    parser.add_argument("--bundle", type=Path, required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--icon", type=Path, required=True)
    args = parser.parse_args()
    compose(args.stage, args.bundle, args.version, args.icon)
    return 0


if __name__ == "__main__":
    sys.exit(main())
