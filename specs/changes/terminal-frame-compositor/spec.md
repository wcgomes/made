# Change Spec: terminal-frame-compositor

## ADDED Requirements

### Requirement: RE-11 Terminal-only frames skip the UI pass
When the only change since the last drawn frame is the content of visible terminal grids, Made MUST draw the frame without running the egui UI pass and without uploading UI geometry; it MUST draw the grid changes over the last frame's UI. Input of any kind, an egui repaint request, a due timer, a change to terminal state the UI shows (title, scroll position, grid size, cursor shape or visibility, selection), a window resize, a scale change and a change of focus or visibility MUST each cause a full frame. History growing under output that scrolls is an exception: while the scrollbar is hidden it changes nothing on screen and MUST NOT cause a full frame; while the scrollbar is shown, output alone MUST cause a full frame at most every 250 ms, so the scrollbar trails the content by at most 250 ms and then shows it. Apart from that bounded scrollbar lag, a terminal-only frame MUST be pixel-identical to the full frame drawn for the same state. Frames per second for terminal output MUST stay as today (paced, never above the display's refresh), and RE-01..RE-04 MUST keep holding.

#### Scenario: Spinner frames skip the UI pass
- Given a visible pane running a TUI that redraws one row in place, with no input and nothing else changing
- When its output arrives
- Then the frame drawn runs no UI pass and uploads no UI geometry, and the row shows the new content

#### Scenario: Input runs a full frame
- Given a terminal-only frame is due
- When a key, mouse or scroll event arrives before it
- Then the frame runs the UI pass

#### Scenario: UI-visible terminal change runs a full frame
- Given a pane whose title, scrollbar, size or cursor shape changes with the output
- When the output arrives
- Then the frame runs the UI pass

#### Scenario: Output scrolling into history
- Given a pane on the main screen whose output scrolls into history, with no input
- When lines keep arriving
- Then frames are terminal-only while the scrollbar is hidden, and while it is shown a full frame updates it at most every 250 ms and at least once within 250 ms of the last change

#### Scenario: Pixel equality
- Given panes after a sequence of terminal-only frames
- When a full frame is drawn for the same state
- Then the two frames are pixel-identical

### Requirement: RE-12 The spinner costs no more than in Ghostty
On the reference machine, with the harness from RE-09 at the same grid size, Made SHOULD retire at most as many instructions per second as Ghostty for the spinner at 20 Hz, and its instructions per second for streaming at 20 Hz and 100 Hz SHOULD NOT exceed the values recorded before this change by more than 5%. Per-run results MUST be committed; other platforms are labeled `UNVERIFIED` until measured. A missed target MUST be recorded with the measured cost split.

#### Scenario: Spinner versus Ghostty
- Given release builds of Made after this change and Ghostty sized to Made's grid
- When the spinner at 20 Hz runs three times each, interleaved
- Then Made's median instructions per second is at most Ghostty's, and the results are recorded

#### Scenario: No stream regression
- Given release builds before and after this change
- When the stream workloads at 20 Hz and 100 Hz run three times each, interleaved
- Then each median after the change is at most 5% above the one before, and the results are recorded

### Requirement: RE-13 The window behaves as before the loop change
Replacing the run loop MUST NOT change observable window behavior on any platform: window size limits, icon, title, translucent backdrop, macOS full-size content view with hidden titlebar and positioned traffic lights, Windows DX12 composition swapchain, borderless Windows and Linux windows with Made's own chrome (drag, resize, minimize, maximize, close), close and cancelled close, clipboard, IME preedit and commit, minimized or occluded windows running logic without painting (RE-04), the `--smoke-test` run and the start-up refusal window. Platforms not run are labeled `UNVERIFIED`.

#### Scenario: Smoke run
- Given the release build on each CI platform
- When it runs with `--smoke-test`
- Then it creates the real window, draws frames, prints the smoke marker and exits successfully

#### Scenario: Occluded window does not paint
- Given a window that is minimized or fully occluded
- When terminal output arrives
- Then no frame is painted and logic still runs as RE-04 requires
