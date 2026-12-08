"""TUI-like terminal workload for scripts/perf/terminal-cpu.sh.

usage: tui_workload.py <spinner|stream> <hz>

Each tick redraws a status box with a spinner in place, inside synchronized
output (mode 2026), on the alternate screen. `stream` also appends one line
per tick above the box, so the grid scrolls every tick.

When TUI_WORKLOAD_STATS names a file, the workload writes it at start and then
every second, replacing its content with one line,
`cols=<n> rows=<n> ticks=<n> elapsed=<seconds>`: the terminal size it draws for
and the ticks it achieved so far, which is how a run is checked to have kept up.

The size is read every tick: a terminal can start the program at a default size
and resize its window afterwards (Ghostty does), and the box has to follow.
"""

import os
import sys
import time

FRAMES = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"
PAYLOAD = "streaming line with some text payload abcdefghijklmnopqrstuvwxyz 0123456789"
STATS_EVERY = 1.0


def write_stats(path: str, cols: int, rows: int, tick: int, elapsed: float) -> None:
    tmp = f"{path}.tmp"
    with open(tmp, "w") as file:
        file.write(f"cols={cols} rows={rows} ticks={tick} elapsed={elapsed:.3f}\n")
    os.replace(tmp, path)


def main() -> None:
    mode, hz = sys.argv[1], float(sys.argv[2])
    stream = mode == "stream"
    cols, rows = size = os.get_terminal_size()
    stats = os.environ.get("TUI_WORKLOAD_STATS")
    start = last_stats = time.monotonic()
    if stats:
        write_stats(stats, cols, rows, 0, 0.0)
    out = sys.stdout
    out.write("\x1b[?1049h\x1b[?25l\x1b[2J")
    lines: list[str] = []
    tick = 0
    while True:
        tick += 1
        parts = ["\x1b[?2026h"]
        current = os.get_terminal_size()
        if current != size:
            size = current
            cols, rows = size
            parts.append("\x1b[2J")
        if stream:
            lines.append(f"[{tick:06d}] {PAYLOAD}"[:cols])
            lines = lines[-(rows - 4):]
            for i, line in enumerate(lines):
                parts.append(f"\x1b[{i + 1};1H{line}\x1b[K")
        top = rows - 2
        status = f" {FRAMES[tick % len(FRAMES)]} Working… tick {tick}"
        parts.append(f"\x1b[{top};1H┌{'─' * (cols - 2)}┐")
        parts.append(f"\x1b[{top + 1};1H│{status:<{cols - 2}}│")
        parts.append(f"\x1b[{top + 2};1H└{'─' * (cols - 2)}┘")
        parts.append("\x1b[?2026l")
        out.write("".join(parts))
        out.flush()
        now = time.monotonic()
        if stats and now - last_stats >= STATS_EVERY:
            last_stats = now
            write_stats(stats, cols, rows, tick, now - start)
        time.sleep(1.0 / hz)


if __name__ == "__main__":
    main()
