#!/usr/bin/env bash
# Stage the shipped antigravity-made package: the repository's source files
# plus the built session-status hook. Usage:
#   stage-antigravity-plugin.sh <target> <hook-binary> <out>
# where <out> becomes the package directory (`plugins/antigravity-made`).
#
# The staged package holds exactly plugin.json, README.md, hooks.json (at the
# plugin root; Antigravity CLI ignores hooks/hooks.json) and bin/<hook> (mode
# 755). plugin.json carries the workspace version. On Windows, hooks.json
# points at the `.exe` binary name.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
source_dir="${MADE_ANTIGRAVITY_PLUGIN_SOURCE:-$root/plugins/antigravity-made}"

target="${1:?target required}"
hook="${2:?hook binary required}"
out="${3:?output directory required}"

hook_name="made-antigravity-status"
case "$target" in
  x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu|aarch64-apple-darwin) ;;
  x86_64-pc-windows-msvc) hook_name="made-antigravity-status.exe" ;;
  *)
    echo "unsupported antigravity-made target: $target" >&2
    exit 1
    ;;
esac

if [ ! -f "$hook" ] || [ -L "$hook" ] || [ ! -s "$hook" ]; then
  echo "hook binary missing or empty: $hook" >&2
  exit 1
fi
for name in plugin.json README.md hooks.json; do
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
if ! printf '%s' "$version" | grep -Eq '^(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}(-[0-9A-Za-z-]*[0-9A-Za-z][0-9A-Za-z-]*(\.[0-9A-Za-z-]*[0-9A-Za-z][0-9A-Za-z-]*)*)?$'; then
  echo "workspace version is not a plain semantic version: '$version'" >&2
  exit 1
fi

rm -rf "$out"
mkdir -p "$out/bin"

sed -E 's/^([[:space:]]*"version"[[:space:]]*:[[:space:]]*")[^"]*(")/\1'"$version"'\2/' \
  "$source_dir/plugin.json" > "$out/plugin.json"
if [ "$(grep -c "\"version\"[[:space:]]*:[[:space:]]*\"$version\"" "$out/plugin.json")" -ne 1 ]; then
  echo "plugin.json must carry exactly one version field" >&2
  exit 1
fi
cp "$source_dir/README.md" "$out/README.md"
if [ "$hook_name" = "made-antigravity-status.exe" ]; then
  sed 's#bin/made-antigravity-status"#bin/made-antigravity-status.exe"#g' "$source_dir/hooks.json" > "$out/hooks.json"
else
  cp "$source_dir/hooks.json" "$out/hooks.json"
fi
cp "$hook" "$out/bin/$hook_name"
chmod 644 "$out/plugin.json" "$out/README.md" "$out/hooks.json"
chmod 755 "$out/bin/$hook_name"

echo "staged antigravity-made $version for $target at $out"
