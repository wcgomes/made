# Resource Efficiency Specification

## Purpose

This specification owns Made's idle cost and responsiveness: an idle window runs no frames, every source that changes what is shown wakes the window promptly, hidden-tab output does not drive the window, an invisible window does not paint, the SSH transport and companion and background threads idle without short periodic wakeups, frames with an unchanged grid are cheap, and these properties are guarded by tests and recorded evidence. It applies to local and SSH workspaces and every integration. The frame-pacing and hidden-tab guarantees in `opencode-session-follow` and `ssh-remote-workspaces` remain owned there.

Definitions used in this specification. **Idle**: for the whole interval, no user input reaches the window, no workspace's terminal produces output, no background result is pending or delivered, no animation or progress indicator is shown, and no displayed timer expires. **Frame**: one egui pass that runs the app's logic and UI (eframe `EpiIntegration::update`); logic-only passes that eframe runs while the window is invisible are covered by RE-04. **Reference machine**: the macOS Apple silicon machine of the 2026-12-02 baseline, release build.

## Requirements

### Requirement: RE-01 An idle window runs no frames
Once Made has been idle for one second, it MUST NOT run frames, except: (a) one frame per cursor blink phase while the window has OS focus and the focused pane reports a blinking cursor style; (b) one frame at the deadline of a timer whose expiry changes what is shown. Periodic internal checks (shell root revalidation, Claude Code liveness and spool reads, git status debounce, SSH reconnect backoff, update checks, TUI detection) MUST NOT run frames unless their result changes application state. This MUST hold for local tabs, SSH tabs, tabs with OpenCode, Claude Code or Grok connected but idle, hidden tabs, and the Open workspace screen. On the reference machine, an idle Made with one local and one SSH tab SHOULD average below 0.5% CPU over 60 seconds with the window unfocused, and below 2% with the window focused and a blinking cursor.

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
A frame in which the visible terminal grid did not change MUST NOT redo text layout for its rows; a frame in which some rows changed MUST redo layout only for those rows. On the reference machine, a frame of an unchanged 200×60 full grid SHOULD take at most 2 ms of UI-thread CPU, and a frame with one changed row at most 3 ms. Existing frame-pacing targets under sustained output MUST still hold, and rendering output MUST be pixel-identical to the current renderer.

#### Scenario: Blink frame cost
- Given a focused, full 200×60 grid with a blinking cursor
- When blink frames run
- Then no row is laid out again and the frame's UI-thread CPU meets the target

#### Scenario: Rendering unchanged
- Given the existing renderer image tests
- When they run against the new renderer
- Then every image matches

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
