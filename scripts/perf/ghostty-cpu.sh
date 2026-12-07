#!/usr/bin/env bash
# Usage: scripts/perf/ghostty-cpu.sh <spinner|stream> <hz> [runs]  — same method as scripts/perf/terminal-cpu.sh, for Ghostty.
set -euo pipefail
workload=$1 hz=$2 runs=${3:-3}
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
mkdir -p "$work/home/.config/ghostty" "$work/tmp"
cat > "$work/home/.config/ghostty/config" <<CFG
window-width = 200
window-height = 55
confirm-close-surface = false
quit-after-last-window-closed = true
CFG
results=()
for run in $(seq 1 "$runs"); do
  HOME="$work/home" TMPDIR="$work/tmp/" /Applications/Ghostty.app/Contents/MacOS/ghostty -e python3 "$root/scripts/perf/tui_workload.py" "$workload" "$hz" > "$work/log" 2>&1 &
  pid=$!
  sleep 6
  m=$(python3 "$root/scripts/perf/rusage.py" "$pid" 15)
    cpu=${m##*cpu=}
  kill "$pid"; wait "$pid" 2>/dev/null || true
  echo "ghostty workload=$workload hz=$hz run=$run $m"
  v=${m%% *}; results+=("${v#ginstr_s=}")
done
printf '%s\n' "${results[@]}" | sort -n | awk '{ v[n++] = $1 } END { printf "median_ginstr_s=%s\n", v[int(n / 2)] }'
