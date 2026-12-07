#!/usr/bin/env bash
# Measure Made's CPU while its terminal runs a TUI-like workload (RE-09).
#
# Usage: scripts/perf/terminal-cpu.sh <spinner|stream> <hz> [runs]
#
# macOS only (uses `top -l`). Builds the release app, then for each run starts
# an isolated Made (private HOME and TMPDIR, default window size) whose shell
# runs scripts/perf/tui_workload.py, waits 6 s, samples `top -l 4 -s 5` and
# takes the mean of the last three samples. Prints one line per run and the
# median of the runs (default 3). Set MADE_PERF_SAMPLE=1 to also save a 5 s
# `sample` of the last run next to the printed path.
set -euo pipefail

workload=${1:?usage: terminal-cpu.sh <spinner|stream> <hz> [runs]}
hz=${2:?usage: terminal-cpu.sh <spinner|stream> <hz> [runs]}
runs=${3:-3}
case $workload in spinner | stream) ;; *) echo "unknown workload: $workload" >&2; exit 2 ;; esac

root=$(cd "$(dirname "$0")/../.." && pwd)
cargo build --release -p made-app --manifest-path "$root/Cargo.toml" >&2
app="$root/target/release/made-app"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/home" "$work/tmp" "$work/ws"
printf 'exec python3 %q %q %q\n' "$root/scripts/perf/tui_workload.py" "$workload" "$hz" > "$work/home/.zshrc"
printf 'exec python3 %q %q %q\n' "$root/scripts/perf/tui_workload.py" "$workload" "$hz" > "$work/home/.bashrc"

results=()
for run in $(seq 1 "$runs"); do
    HOME="$work/home" TMPDIR="$work/tmp/" SHELL=/bin/zsh "$app" --workspace "$work/ws" > "$work/app.log" 2>&1 &
    pid=$!
    sleep 6
    cpu=$(top -l 4 -s 5 -pid "$pid" -stats pid,cpu | awk -v pid="$pid" '$1 == pid { v[n++] = $2 } END { printf "%.1f", (v[1] + v[2] + v[3]) / 3 }')
    if [[ ${MADE_PERF_SAMPLE:-0} == 1 && $run == "$runs" ]]; then
        out="$root/target/perf-sample-$workload-$hz.txt"
        sample "$pid" 5 -file "$out" > /dev/null 2>&1 && echo "sample=$out"
    fi
    kill "$pid"
    wait "$pid" 2> /dev/null || true
    echo "workload=$workload hz=$hz run=$run cpu=$cpu"
    results+=("$cpu")
done
printf '%s\n' "${results[@]}" | sort -n | awk '{ v[n++] = $1 } END { printf "median=%s\n", v[int(n / 2)] }'
