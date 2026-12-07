#!/usr/bin/env bash
# Measure Made's CPU while its terminal runs a TUI-like workload (RE-09).
#
# Usage: scripts/perf/terminal-cpu.sh <spinner|stream> <hz> [runs]
#
# macOS only. Builds the release app, then for each run starts
# an isolated Made (private HOME and TMPDIR, default window size) whose shell
# runs scripts/perf/tui_workload.py, waits 6 s, then reads 15 s of instructions,
# cycles and CPU time with scripts/perf/rusage.py. The workload reports its grid
# size and ticks (TUI_WORKLOAD_STATS), so each run line also has the grid and
# the ticks per second achieved over the measured interval. Prints one line per
# run and the medians of the runs (default 3). Set MADE_PERF_SAMPLE=1 to also
# save a 5 s `sample` of the last run next to the printed path.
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
stats="$work/stats"
for rc in .zshrc .bashrc; do
    printf 'export TUI_WORKLOAD_STATS=%q\nexec python3 %q %q %q\n' \
        "$stats" "$root/scripts/perf/tui_workload.py" "$workload" "$hz" > "$work/home/$rc"
done

# field <line> <key>: the value of key=value in a line.
field() { tr ' ' '\n' <<< "$1" | sed -n "s/^$2=//p"; }

instr=() cycles=() cpus=()
for run in $(seq 1 "$runs"); do
    rm -f "$stats"
    HOME="$work/home" TMPDIR="$work/tmp/" SHELL=/bin/zsh "$app" --workspace "$work/ws" > "$work/app.log" 2>&1 &
    pid=$!
    sleep 6
    before=$(cat "$stats" 2> /dev/null || true)
    m=$(python3 "$root/scripts/perf/rusage.py" "$pid" 15)
    after=$(cat "$stats" 2> /dev/null || true)
    if [[ ${MADE_PERF_SAMPLE:-0} == 1 && $run == "$runs" ]]; then
        out="$root/target/perf-sample-$workload-$hz.txt"
        sample "$pid" 5 -file "$out" > /dev/null 2>&1 && echo "sample=$out"
    fi
    kill "$pid"
    wait "$pid" 2> /dev/null || true
    ticks=$(awk -v a="$(field "$before" ticks)" -v b="$(field "$after" ticks)" \
        -v s="$(field "$before" elapsed)" -v e="$(field "$after" elapsed)" \
        'BEGIN { if (e > s) printf "%.1f", (b - a) / (e - s); else printf "?" }')
    echo "workload=$workload hz=$hz run=$run $m grid=$(field "$after" cols)x$(field "$after" rows) ticks_s=$ticks"
    instr+=("$(field "$m" ginstr_s)") cycles+=("$(field "$m" gcycles_s)") cpus+=("$(field "$m" cpu)")
done
median() { printf '%s\n' "$@" | sort -n | awk '{ v[n++] = $1 } END { print v[int(n / 2)] }'; }
echo "median_ginstr_s=$(median "${instr[@]}") median_gcycles_s=$(median "${cycles[@]}") median_cpu=$(median "${cpus[@]}")"
