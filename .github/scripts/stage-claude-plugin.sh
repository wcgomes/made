#!/usr/bin/env bash
# Stage the shipped claude-code-made package: the repository's source files
# plus the built session-event hook. Usage: stage-claude-plugin.sh <target>
# <hook-binary> <out>, where <out> becomes the package directory
# (`plugins/claude-code-made`).
#
# The staged package holds exactly .claude-plugin/plugin.json, README.md,
# hooks/hooks.json and bin/<hook> (mode 755); plugin.json carries the workspace
# version, which Claude Code's validator asks for. The Windows target gets a
# hooks.json whose command names the `.exe`, because nothing documents that
# Claude Code on Windows resolves `bin/<name>` to `<name>.exe`.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
source_dir="${MADE_CLAUDE_PLUGIN_SOURCE:-$root/plugins/claude-code-made}"

target="${1:?target required}"
hook="${2:?hook binary required}"
out="${3:?output directory required}"

hook_name="made-claude-status"
case "$target" in
  x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu|x86_64-apple-darwin|aarch64-apple-darwin) ;;
  x86_64-pc-windows-msvc) hook_name="made-claude-status.exe" ;;
  *)
    echo "unsupported claude-code-made target: $target" >&2
    exit 1
    ;;
esac

if [ ! -f "$hook" ] || [ -L "$hook" ] || [ ! -s "$hook" ]; then
  echo "hook binary missing or empty: $hook" >&2
  exit 1
fi
for name in .claude-plugin/plugin.json README.md hooks/hooks.json; do
  if [ ! -f "$source_dir/$name" ]; then
    echo "plugin source file missing: $source_dir/$name" >&2
    exit 1
  fi
done

version="$(awk '
  /^\[/ { in_section = ($0 == "[workspace.package]") }
  in_section && /^version[[:space:]]*=/ {
    gsub(/^version[[:space:]]*=[[:space:]]*"|"[[:space:]]*$/, "")
    print
    exit
  }' "$root/Cargo.toml")"
# X.Y.Z, or the development placeholder X.Y.Z-dev that main builds carry.
if ! printf '%s' "$version" | grep -Eq '^(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}(-[0-9A-Za-z-]*[0-9A-Za-z][0-9A-Za-z-]*(\.[0-9A-Za-z-]*[0-9A-Za-z][0-9A-Za-z-]*)*)?$'; then
  echo "workspace version is not a plain semantic version: '$version'" >&2
  exit 1
fi

rm -rf "$out"
mkdir -p "$out/.claude-plugin" "$out/hooks" "$out/bin"

sed -E 's/^([[:space:]]*"version"[[:space:]]*:[[:space:]]*")[^"]*(")/\1'"$version"'\2/' \
  "$source_dir/.claude-plugin/plugin.json" > "$out/.claude-plugin/plugin.json"
if [ "$(grep -c "\"version\"[[:space:]]*:[[:space:]]*\"$version\"" "$out/.claude-plugin/plugin.json")" -ne 1 ]; then
  echo "plugin.json must carry exactly one version field" >&2
  exit 1
fi
cp "$source_dir/README.md" "$out/README.md"
if [ "$hook_name" = "made-claude-status.exe" ]; then
  sed 's#bin/made-claude-status#bin/made-claude-status.exe#g' "$source_dir/hooks/hooks.json" > "$out/hooks/hooks.json"
else
  cp "$source_dir/hooks/hooks.json" "$out/hooks/hooks.json"
fi
cp "$hook" "$out/bin/$hook_name"
chmod 644 "$out/.claude-plugin/plugin.json" "$out/README.md" "$out/hooks/hooks.json"
# Claude Code starts the hook directly, so the executable bit must survive packaging.
chmod 755 "$out/bin/$hook_name"

echo "staged claude-code-made for $target at $out"
