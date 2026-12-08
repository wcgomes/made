#!/usr/bin/env bash
# Measure Ghostty's CPU on the workload scripts/perf/terminal-cpu.sh uses, the
# same way (RE-09 comparison).
#
# Usage: scripts/perf/ghostty-cpu.sh <spinner|stream> <hz> [runs] [--cols N] [--rows M]
#
# macOS only, needs /Applications/Ghostty.app. For each run (default 3) starts
# an isolated Ghostty (private HOME and TMPDIR, no config files) running scripts/perf/tui_workload.py
# in a window of N x M cells (default 200 x 55; GHOSTTY_COLS and GHOSTTY_ROWS
# set them too), waits 6 s, then reads 15 s of instructions, cycles and CPU
# time with scripts/perf/rusage.py. Each run line also has the grid the
# workload found (the window may not get the size asked for) and the ticks per
# second achieved. Prints one line per run and the medians of the runs.
set -euo pipefail

usage='usage: ghostty-cpu.sh <spinner|stream> <hz> [runs] [--cols N] [--rows M]'
cols=${GHOSTTY_COLS:-200}
rows=${GHOSTTY_ROWS:-55}
args=()
while (($#)); do
    case $1 in
        --cols) cols=${2:?$usage}; shift 2 ;;
        --rows) rows=${2:?$usage}; shift 2 ;;
        *) args+=("$1"); shift ;;
    esac
done
workload=${args[0]:?$usage}
hz=${args[1]:?$usage}
runs=${args[2]:-3}
case $workload in spinner | stream) ;; *) echo "unknown workload: $workload" >&2; exit 2 ;; esac

root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/home" "$work/tmp"
stats="$work/stats"

# field <line> <key>: the value of key=value in a line.
field() { tr ' ' '\n' <<< "$1" | sed -n "s/^$2=//p"; }

instr=() cycles=() cpus=()
for run in $(seq 1 "$runs"); do
    rm -f "$stats"
    HOME="$work/home" TMPDIR="$work/tmp/" TUI_WORKLOAD_STATS="$stats" \
        /Applications/Ghostty.app/Contents/MacOS/ghostty \
        --config-default-files=false --window-width="$cols" --window-height="$rows" \
        --window-save-state=never --confirm-close-surface=false --quit-after-last-window-closed=true \
        -e python3 "$root/scripts/perf/tui_workload.py" "$workload" "$hz" > "$work/log" 2>&1 &
    pid=$!
    sleep 6
    before=$(cat "$stats" 2> /dev/null || true)
    m=$(python3 "$root/scripts/perf/rusage.py" "$pid" 15)
    after=$(cat "$stats" 2> /dev/null || true)
    kill "$pid"
    wait "$pid" 2> /dev/null || true
    ticks=$(awk -v a="$(field "$before" ticks)" -v b="$(field "$after" ticks)" \
        -v s="$(field "$before" elapsed)" -v e="$(field "$after" elapsed)" \
        'BEGIN { if (e > s) printf "%.1f", (b - a) / (e - s); else printf "?" }')
    echo "ghostty workload=$workload hz=$hz run=$run $m grid=$(field "$after" cols)x$(field "$after" rows) ticks_s=$ticks"
    instr+=("$(field "$m" ginstr_s)") cycles+=("$(field "$m" gcycles_s)") cpus+=("$(field "$m" cpu)")
done
median() { printf '%s\n' "$@" | sort -n | awk '{ v[n++] = $1 } END { print v[int(n / 2)] }'; }
echo "median_ginstr_s=$(median "${instr[@]}") median_gcycles_s=$(median "${cycles[@]}") median_cpu=$(median "${cpus[@]}")"
