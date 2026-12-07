"""TUI-like terminal workload for scripts/perf/terminal-cpu.sh.

usage: tui_workload.py <spinner|stream> <hz>

Each tick redraws a status box with a spinner in place, inside synchronized
output (mode 2026), on the alternate screen. `stream` also appends one line
per tick above the box, so the grid scrolls every tick.
"""

import os
import sys
import time

FRAMES = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"
PAYLOAD = "streaming line with some text payload abcdefghijklmnopqrstuvwxyz 0123456789"


def main() -> None:
    mode, hz = sys.argv[1], float(sys.argv[2])
    stream = mode == "stream"
    cols, rows = os.get_terminal_size()
    out = sys.stdout
    out.write("\x1b[?1049h\x1b[?25l\x1b[2J")
    lines: list[str] = []
    tick = 0
    while True:
        tick += 1
        parts = ["\x1b[?2026h"]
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
        time.sleep(1.0 / hz)


if __name__ == "__main__":
    main()
