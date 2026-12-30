#!/usr/bin/env bash
# Run the staged Grok and Claude Code hooks as their agents do (one event,
# standard input left open), with every PATH entry that provides python or
# python3 removed: they must need no interpreter.
# Usage: TARGET=<triple> test-packaged-hooks.sh <folder with the staged plugins>
set -euo pipefail

target="${TARGET:?TARGET required}"
plugins="$(cd "${1:?folder of the staged plugins required}" && pwd)"
exe=""
case "$target" in *windows*) exe=".exe" ;; esac

# Built with the full PATH: linking needs the toolchain of the system. One by
# one, as they run below: together, cargo gives their dependencies other
# features, and would build again without a linker.
for package in made-grok-hook made-claude-hook; do
  cargo test -p "$package" --test packaged --locked --target "$target" --no-run
done

clean=""
IFS=':' read -r -a entries <<< "$PATH"
for entry in "${entries[@]}"; do
  [ -n "$entry" ] || continue
  if [ -e "$entry/python" ] || [ -e "$entry/python3" ] \
    || [ -e "$entry/python.exe" ] || [ -e "$entry/python3.exe" ]; then
    echo "removing from PATH: $entry"
    continue
  fi
  clean="${clean:+$clean:}$entry"
done
PATH="$clean" "$BASH" -c 'command -v python python3 >/dev/null 2>&1 && { echo "python is still on PATH" >&2; exit 1; }; exit 0'

run() {
  local package="$1" hook="$2"
  test -x "$hook"
  if [ "${RUNNER_OS:-}" = Windows ]; then hook="$(cygpath -w "$hook")"; fi
  MADE_PACKAGED_HOOK="$hook" PATH="$clean" \
    cargo test -p "$package" --test packaged --locked --target "$target" -- --nocapture
}
run made-grok-hook "$plugins/grok-made/hooks/bin/made-grok-status${exe}"
run made-claude-hook "$plugins/claude-code-made/bin/made-claude-status${exe}"
