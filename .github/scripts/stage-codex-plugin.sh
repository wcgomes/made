#!/usr/bin/env bash
# Stage the shipped Codex local marketplace with its target-native hook.
# Usage: stage-codex-plugin.sh <target> <hook-binary> <out>
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
source_dir="${MADE_CODEX_PLUGIN_SOURCE:-$root/plugins/codex-made}"

target="${1:?target required}"
hook="${2:?hook binary required}"
out="${3:?output directory required}"

hook_name="made-codex-status"
case "$target" in
  x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu|aarch64-apple-darwin) ;;
  x86_64-pc-windows-msvc) hook_name="made-codex-status.exe" ;;
  *)
    echo "unsupported codex-made target: $target" >&2
    exit 1
    ;;
esac

if [ ! -f "$hook" ] || [ -L "$hook" ] || [ ! -s "$hook" ]; then
  echo "hook binary missing or empty: $hook" >&2
  exit 1
fi
plugin="plugins/made-codex"
marketplace=".agents/plugins/marketplace.json"
for name in "$marketplace" "$plugin/plugin.json" "$plugin/hooks/hooks.json"; do
  if [ ! -f "$source_dir/$name" ] || [ -L "$source_dir/$name" ] || [ ! -s "$source_dir/$name" ]; then
    echo "plugin source file missing: $source_dir/$name" >&2
    exit 1
  fi
done

version="$(awk '
  { sub(/\r$/, "") }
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
mkdir -p "$out/.agents/plugins" "$out/$plugin/bin" "$out/$plugin/hooks"

cp "$source_dir/$marketplace" "$out/$marketplace"
sed -E 's/^([[:space:]]*"version"[[:space:]]*:[[:space:]]*")[^"]*(")/\1'"$version"'\2/' \
  "$source_dir/$plugin/plugin.json" > "$out/$plugin/plugin.json"
if [ "$(grep -c "\"version\"[[:space:]]*:[[:space:]]*\"$version\"" "$out/$plugin/plugin.json")" -ne 1 ]; then
  echo "plugin.json must carry exactly one version field" >&2
  exit 1
fi
cp "$source_dir/$plugin/hooks/hooks.json" "$out/$plugin/hooks/hooks.json"
cp "$hook" "$out/$plugin/bin/$hook_name"
chmod 644 "$out/$marketplace" "$out/$plugin/plugin.json" "$out/$plugin/hooks/hooks.json"
chmod 755 "$out/$plugin/bin/$hook_name"

echo "staged codex-made $version for $target at $out"
