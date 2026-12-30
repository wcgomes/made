# Resource Efficiency Specification

## Purpose

This specification owns Made's idle cost and responsiveness: an idle window runs no frames, every source that changes what is shown wakes the window promptly, hidden-tab output does not drive the window, an invisible window does not paint, the SSH transport and companion and background threads idle without short periodic wakeups, frames with an unchanged grid are cheap, and these properties are guarded by tests and recorded evidence. It applies to local and SSH workspaces and every integration. The frame-pacing and hidden-tab guarantees in `opencode-session-follow` and `ssh-remote-workspaces` remain owned there.

Definitions used in this specification. **Idle**: for the whole interval, no user input reaches the window, no workspace's terminal produces output, no background result is pending or delivered, no animation or progress indicator is shown, and no displayed timer expires. **Frame**: one egui pass that runs the app's logic and UI (eframe `EpiIntegration::update`); logic-only passes that eframe runs while the window is invisible are covered by RE-04. **Reference machine**: the macOS Apple silicon machine of the 2026-12-02 baseline, release build.

## Requirements

### Requirement: RE-01 An idle window runs no frames

<!-- specs/resource-efficiency.md -->
Once Made has been idle for one second, it MUST NOT run frames, except: (a) one frame per cursor blink phase while the window has OS focus and the focused pane reports a blinking cursor style, or the message field of a chat has the keyboard; (b) one frame at the deadline of a timer whose expiry changes what is shown; (c) while a subagent or a background command runs in the chat on screen, the frames in which its mark moves (CV-09), on average no more than 6 per second however many run. Periodic internal checks (shell root revalidation, Claude Code liveness and spool reads, git status debounce, SSH reconnect backoff, update checks, TUI detection) MUST NOT run frames unless their result changes application state. This MUST hold for local tabs, SSH tabs, tabs with OpenCode, Claude Code or Grok connected but idle, tabs in chat mode whose agent does not work, hidden tabs, and the Open workspace screen. On the reference machine, an idle Made with one local and one SSH tab SHOULD average below 0.5% CPU over 60 seconds with the window unfocused, and below 2% with the window focused and a blinking cursor.

#### Scenario: Idle local tab, window unfocused
- Given one local shell tab at a prompt and the window without OS focus
- When ten seconds pass idle after the first second
- Then Made runs no frames

#### Scenario: Idle local tab, window focused with blinking cursor
- Given one local shell tab whose terminal reports a blinking cursor style and the window with OS focus
- When ten seconds pass idle after the first second
- Then Made runs at most one frame per blink phase (at most 20 frames) and each frame lands on a phase boundary

#### Scenario: Idle SSH tab visible
- Given an attached SSH tab at a remote prompt, visible, window unfocused
- When ten seconds pass idle after the first second, with protocol heartbeats exchanged
- Then Made runs no frames

#### Scenario: Connected integrations idle
- Given a local tab with OpenCode connected and a tab with a live Claude Code session, both waiting for input, and a Grok session open in a third tab
- When ten seconds pass idle after the first second
- Then Made runs no frames, and the Claude Code liveness and spool checks keep running without frames

#### Scenario: Open workspace screen idle
- Given no workspace open and the Open workspace screen showing its lists after git state loaded
- When ten seconds pass idle
- Then Made runs no frames

#### Scenario: Timer with visible effect
- Given a notice shown with an 8-second lifetime and nothing else happening
- When the notice expires
- Then exactly one frame runs at its deadline and removes it, and no frame runs before it

### Requirement: RE-02 Every change wakes the window promptly
Every source that can change what is shown MUST wake the window when it delivers, without waiting for user input or another source. Output of the visible terminal after an idle period MUST be painted within the existing 50 ms budget and SHOULD be painted within 20 ms of arrival. Background results MUST appear within their existing budgets. The sources are: local PTY output, exit and errors; explorer tree loads, watcher events and file view loads; git status, diff, branch, discard and worktree results; bridge connections, snapshots and events; Claude Code and Grok follow changes; update events; TUI detection; file operation results; rendered document and media results; clipboard results; URL open requests; Open workspace screen results; SSH probes, staging, attach, reconnect, prompts, uploads; and every remote message kind (terminal output, root listing, file view, git, branches, discards, sessions, Claude Code and Grok state).

#### Scenario: Local output after idle
- Given a visible local tab idle for ten seconds
- When the shell prints a line
- Then the line is painted within 50 ms, and within 20 ms on the reference machine

#### Scenario: Local background result after idle
- Given a visible local tab idle for ten seconds with the explorer showing its root
- When a file is created in the root from outside Made and git status changes
- Then the tree and git decorations update without any user input and within their existing budgets

#### Scenario: Remote non-terminal change after idle
- Given a visible SSH tab idle for ten seconds
- When a file is created in the remote root and a remote Claude Code session changes directory
- Then the remote tree and the explorer root update without any user input, within the two-second remote budget

#### Scenario: Integration status after idle
- Given a visible local tab with OpenCode connected, idle for ten seconds
- When OpenCode switches its active session
- Then the explorer root follows without any user input, within the existing session-follow budget

#### Scenario: Each source has a wake
- Given the automated test suite
- When each source listed above delivers a result into an otherwise idle app
- Then the app requests a frame without any other trigger

### Requirement: RE-03 Hidden-tab output does not drive the window
Output of a hidden tab, local or SSH, MUST keep being consumed with bounded queues and scrollback as already required: whenever output is queued, Made MUST drain some of it at least once every 300 ms, so a hidden child is never stalled by Made for longer than that (it MAY be slowed by backpressure, as today). Hidden-tab output MUST NOT cause more than 4 frames per second in total, MUST NOT paint the hidden tab's grid, and MUST NOT cause frames while the window is minimized or occluded. Switching to the tab MUST show its current state on the first frame.

#### Scenario: Busy hidden tab
- Given a visible idle local tab and a hidden tab running `yes`
- When ten seconds pass
- Then the hidden child keeps producing output throughout (never stalled longer than 300 ms), the window runs at most 40 frames, the hidden grid is never painted, and switching to that tab shows its latest output on the first frame

#### Scenario: Busy hidden SSH tab
- Given a visible idle local tab and a hidden SSH tab whose remote command prints continuously
- When ten seconds pass
- Then the window runs at most 40 frames and the remote output stays bounded and current

### Requirement: RE-04 An invisible window does not paint
While the window is minimized or fully occluded, Made MUST NOT present frames. Terminal output and background results MUST still be consumed within bounds, and the first frame after the window becomes visible MUST show current state. A headless test cannot present frames, so this is verified by measurement on the reference machine.

#### Scenario: Minimized with output
- Given the window minimized and a visible-tab shell printing continuously
- When ten seconds pass and the window is restored
- Then no frame was presented while minimized, output was consumed within bounds, and the restored window shows the latest output on its first frame

### Requirement: RE-05 The SSH transport idles without periodic wakeups
An idle SSH tab MUST NOT make the client wake on a fixed short period: the client transport MUST wait until remote data arrives, outgoing data is queued, or a protocol deadline (heartbeat, request timeout) is due. Thread wakeups in the client attributable to one idle SSH tab SHOULD average at most 5 per second outside heartbeats. The `made-remote` companion serving an idle tab MUST follow the same rule on the server and SHOULD average below 0.5% of one core. Remote latency budgets, heartbeat behavior, reconnect behavior and the wire protocol MUST NOT change.

#### Scenario: Idle SSH tab wakeups
- Given an attached idle SSH tab
- When thread wakeups of the client process and of the remote companion are measured for 60 seconds
- Then neither process shows a fixed-period wake of the transport, and the counts meet the targets above

#### Scenario: SSH responsiveness unchanged
- Given an attached SSH tab after an idle minute
- When the user types and the remote shell echoes
- Then echo latency and the remote budgets of `ssh-remote-workspaces` are unchanged from the baseline

### Requirement: RE-06 Frames with an unchanged grid are cheap
The visible terminal grid MUST be drawn from per-cell data held on the GPU. A frame MUST NOT lay out text or tessellate geometry for grid cells. A frame MUST upload cell data only for rows whose cells, style or selection are new since the GPU last drew that pane; a row that only moved (scrolling, or a TUI redrawing shifted content in place) MUST keep its cell data on the GPU and change only its position, except a row containing block, shade or square graphics, whose snapped edges depend on its absolute row and which is rebuilt and uploaded for its new row; a frame in which no row is new MUST upload no cell data. Cursor position, shape and blink MUST NOT require cell uploads. Glyph and cell-graphic rasterization MUST happen only when a glyph or graphic is first needed at the current font size, scale and text options, not per frame. If a frame is not drawn (window minimized or occluded, pane culled, pass skipped), the next drawn frame MUST show current content. On the reference machine, a frame of an unchanged 200×60 full grid SHOULD take at most 2 ms of UI-thread CPU, and a frame with one changed row at most 3 ms, both including the renderer's GPU preparation on that thread. Existing frame-pacing targets under sustained output MUST still hold. Rendering fidelity is governed by RE-10, which replaces the pixel-identity rule and the "Rendering unchanged" scenario.

#### Scenario: Blink frame cost
- Given a focused, full 200×60 grid with a blinking cursor
- When blink frames run
- Then no cell data is uploaded, no glyph is rasterized, and the frame's UI-thread CPU meets the target

#### Scenario: One changed row
- Given a full 200×60 grid
- When the terminal changes one row
- Then only that row's cell data is uploaded and the frame's UI-thread CPU meets the target

#### Scenario: Scrolling output
- Given a full grid with no selection receiving one new line per frame
- When the grid scrolls
- Then only the new row's cell data is uploaded, no text layout or tessellation runs for grid cells, and glyphs already in the atlas are not rasterized again

#### Scenario: Moved block rows
- Given rows of block and shade characters at a pixels-per-point where the row height is fractional
- When they scroll or are redrawn one row higher
- Then they draw exactly what a pane writing the same rows in place draws

#### Scenario: Skipped frames
- Given a visible grid whose window is minimized while output continues
- When the window is restored
- Then the first drawn frame shows the current content, including rows changed while no frame was drawn

### Requirement: RE-07 Idle efficiency is guarded and evidenced
The automated suite MUST include tests that run each RE-01 idle configuration headlessly and fail if the app requests a frame, the per-source wake tests of RE-02, and the hidden-tab cap of RE-03. Release evidence MUST record idle CPU and frame counts for RE-01, RE-04, RE-05 and RE-08 and the RE-02 latency on the reference machine and label other platforms `UNVERIFIED` until measured.

#### Scenario: Regression caught
- Given a change that reintroduces an unconditional periodic repaint
- When the automated suite runs
- Then an idle-repaint test fails

### Requirement: RE-08 Background threads idle without short periodic wakeups
While Made is idle, its background threads on the client and on the companion MUST NOT wake periodically more often than once per second; they MUST block until data, a state change, or a real deadline. Claude Code spool reading is the one exception: it MAY run faster only while a Claude Code session is live in that workspace, and otherwise MUST be driven by spool changes or follow the once-per-second bound.

#### Scenario: Idle threads
- Given an idle Made with one local and one SSH tab, Claude Code installed but not running
- When thread wakeups are counted for 30 seconds on the client and the companion
- Then no thread wakes more often than once per second

#### Scenario: Live Claude Code session
- Given a live Claude Code session in a tab
- When its hooks write to the spool
- Then the explorer follows within the RE-02 budget

### Requirement: RE-09 Sustained terminal output is cheap
While the visible terminal animates or streams, Made's work MUST scale with the rows that change, not with the size of the grid. Taking the terminal's state for a frame MUST also scale with changed rows: rows the terminal reports undamaged, and rows that only moved, MUST NOT be converted again. Work is measured as instructions retired per second by Made's process (`proc_pid_rusage`), over 15 seconds with the committed harness at its default window size, median of three runs; cycles and CPU time are recorded beside it but are not the criterion, because on Apple silicon both vary with the core type and frequency the system picks (the same work measured 63% more cycles on an efficiency core). On the reference machine, Made SHOULD retire at least 35% fewer instructions per second than the pre-change renderer (main 0076d91) for the spinner at 20 Hz, streaming at 20 Hz and streaming at 100 Hz. A comparison with Ghostty at the same grid size (`scripts/perf/ghostty-cpu.sh`) MUST be recorded as a reference, not as a criterion. The harness, its workloads and the per-run before/after results MUST be committed so the measurement can be repeated; other platforms are labeled `UNVERIFIED` until measured. A missed target MUST be recorded with the measured cost split, not omitted.

#### Scenario: Fewer instructions than the old renderer
- Given release builds of the pre-change renderer and of this change, the committed harness and the spinner 20 Hz, stream 20 Hz and stream 100 Hz workloads on the reference machine
- When each runs three times, interleaved, at the same grid size and achieved tick rate
- Then each of the change's medians is at least 35% below the old renderer's, and the per-run results are recorded

#### Scenario: Ghostty reference recorded
- Given Ghostty sized to Made's grid on the reference machine
- When the same workloads run three times each, interleaved with Made
- Then instructions, cycles and CPU time for both are recorded

#### Scenario: Harness reproducible
- Given a clean checkout on the reference machine
- When the documented harness command runs a workload
- Then it builds the release app, starts an isolated Made, runs the workload, and reports instructions, cycles, CPU time, grid size and achieved tick rate for that run without manual setup beyond the documented command

### Requirement: RE-10 Terminal rendering fidelity is preserved
The new renderer MUST draw what the current grid renderer draws, with the same geometry: cell size and grid layout, with cell edges snapped to device pixels as today at fractional pixels-per-point; the bundled terminal faces and the same fallback order, including system fallback and color glyphs, and the replacement glyph inside the emulator's cell width when no face has one; non-ASCII glyphs centered in their cells, shrunk when wider, and on the primary face's baseline; double-width glyphs over two cells; box drawing, block elements, shades, braille and the other ranges drawn as cell geometry, snapped to the device pixel, joined across cells and clipped as today (including the background-colored gap of double lines); synthetic bold, dim, underline, strikethrough and hidden cells as today (italic stays undrawn, and blank runs draw no underline or strikethrough, as today); cell backgrounds only where they differ from the terminal background, as today; truecolor, 256-color and palette colors; selection; every cursor shape (block, underline, bar, hollow block, hidden) with the blink and focus rules of `made-ui-ux`; the terminal background and its transparency over the window background. It MUST stay correct when the pixels-per-point, font size, text options or window size change and when the glyph atlas grows, fills or is rebuilt. Visual acceptance: reference screens (shell prompt, OpenCode, Claude Code, box drawing, blocks and braille, colors and attributes, double-width and fallback glyphs, multi-row selection, each cursor shape focused and unfocused, CJK and emoji, a glyph no face contains) at pixels-per-point 1.0, 1.5 and 2.0 MUST be captured with the old and the new renderer; the user approves the new images side by side before the old renderer is removed, and they are committed as the reference images that later changes MUST match on macOS with a per-pixel color threshold of 0.6 (`egui_kittest` default) and at most 0.1% differing pixels per image. Other platforms skip the comparison with a logged reason and are labeled `UNVERIFIED`.

#### Scenario: Reference screens
- Given the reference screens rendered by the new renderer on macOS
- When they are compared with the approved reference images
- Then every image matches within the threshold and differing-pixel limit

#### Scenario: Missing glyph
- Given a character that no bundled or system face contains
- When it is drawn
- Then the replacement glyph appears inside the cells the emulator assigned and the following columns do not move

#### Scenario: Box drawing joins
- Given a TUI frame drawn with box-drawing lines at pixels-per-point 1.5
- When it is drawn
- Then adjacent line segments join without gaps or overlaps, exactly as the old renderer's snapped geometry

#### Scenario: Scale change
- Given a visible terminal with text drawn
- When the window moves to a display with a different pixels-per-point or the font size changes
- Then the next drawn frame shows every glyph rasterized for the new scale and text options, and cell geometry matches the new metrics

#### Scenario: Atlas growth
- Given a glyph atlas with no free space
- When a frame needs a glyph not yet in it
- Then the atlas grows or is rebuilt and that frame and later frames draw every glyph correctly

#### Scenario: Selection and cursor
- Given a selection spanning several rows and a focused pane with a blinking block cursor
- When frames run
- Then the selection highlight and cursor match the approved reference images and the `made-ui-ux` blink rules
