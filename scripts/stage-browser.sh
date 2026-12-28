#!/usr/bin/env bash
# Put the browser and the desktop tool beside a local build of Made, for all
# that needs real ones: the pinned agent-browser and agent-desktop releases for
# this host, checked by hash, and the plugin packages with the skills of both.
# Without them Made shows no browser and no desktop control. Linux on Arm gets
# only the browser: Made has no desktop package for it.
# Build the workspace with the same profile first.
# Usage: scripts/stage-browser.sh [debug|release]
set -euo pipefail

profile="${1:-debug}"
root="$(cd "$(dirname "$0")/.." && pwd)"
build="${CARGO_TARGET_DIR:-$root/target}/$profile"
exe=""
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) target="aarch64-apple-darwin" ;;
  Linux-x86_64) target="x86_64-unknown-linux-gnu" ;;
  Linux-aarch64) target="aarch64-unknown-linux-gnu" ;;
  # Git Bash.
  MINGW*-x86_64|MSYS*-x86_64) target="x86_64-pc-windows-msvc" exe=".exe" ;;
  *)
    echo "no pinned agent-browser for $(uname -s)-$(uname -m)" >&2
    exit 1 ;;
esac

# Windows runners provide `python`, not `python3`.
py=python3
command -v python3 >/dev/null 2>&1 || py=python

mkdir -p "$build/browser"
"$py" "$root/.github/scripts/fetch-agent-browser.py" --target "$target" --out "$build/browser/agent-browser$exe"

desktop=()
if [ "$target" != "aarch64-unknown-linux-gnu" ]; then
  "$py" "$root/.github/scripts/fetch-agent-desktop.py" --target "$target" --out "$build/desktop"
  desktop=(--desktop-helper "$build/made-desktop$exe")
fi

stage="$(mktemp -d "$build/stage.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
"$py" "$root/.github/scripts/stage-desktop-package.py" --profile "$profile" --target "$target" \
  --app "$build/made-app$exe" --hook "$build/made-grok-status$exe" --claude-hook "$build/made-claude-status$exe" \
  --antigravity-hook "$build/made-antigravity-status$exe" --codex-hook "$build/made-codex-status$exe" \
  --browser-helper "$build/made-browser$exe" ${desktop[@]+"${desktop[@]}"} --stage "$stage/package" >/dev/null
rm -rf "$build/plugins"
mv "$stage/package/plugins" "$build/plugins"
echo "staged the tools and the plugin packages at $build"
