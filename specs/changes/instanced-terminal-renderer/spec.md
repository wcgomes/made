# Change Spec: instanced-terminal-renderer

## MODIFIED Requirements

### Requirement: RE-06 Frames with an unchanged grid are cheap
The visible terminal grid MUST be drawn from per-cell data held on the GPU. A frame MUST NOT lay out text or tessellate geometry for grid cells. A frame MUST upload cell data only for rows whose cells, style or selection are new since the GPU last drew that pane; a row that only moved (scrolling) MUST keep its cell data on the GPU and change only its position, and a frame in which no row is new MUST upload no cell data. Cursor position, shape and blink MUST NOT require cell uploads. Glyph and cell-graphic rasterization MUST happen only when a glyph or graphic is first needed at the current font size, scale and text options, not per frame. If a frame is not drawn (window minimized or occluded, pane culled, pass skipped), the next drawn frame MUST show current content. On the reference machine, a frame of an unchanged 200×60 full grid SHOULD take at most 2 ms of UI-thread CPU, and a frame with one changed row at most 3 ms, both including the renderer's GPU preparation on that thread. Existing frame-pacing targets under sustained output MUST still hold. Rendering fidelity is governed by RE-10, which replaces the pixel-identity rule and the "Rendering unchanged" scenario.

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

#### Scenario: Skipped frames
- Given a visible grid whose window is minimized while output continues
- When the window is restored
- Then the first drawn frame shows the current content, including rows changed while no frame was drawn

## ADDED Requirements

### Requirement: RE-09 Sustained terminal output is cheap
While the visible terminal animates or streams, Made's work MUST scale with the rows that change, not with the size of the grid. Taking the terminal's state for a frame MUST also scale with changed rows: rows the terminal reports undamaged, and rows that only moved, MUST NOT be converted again. Work is measured as CPU cycles retired per second by Made's process (`proc_pid_rusage`), averaged over 15 seconds with the committed harness at its default window size, median of three runs; %CPU is not used because on Apple silicon it varies with the core type and frequency the system picks. On the reference machine, Made SHOULD retire at least 30% fewer cycles per second than the pre-change renderer (main 0076d91) for streaming at 100 Hz, and SHOULD stay within 15% of Ghostty's cycles per second (measured with the same workload and method, `scripts/perf/ghostty-cpu.sh`) for the spinner at 20 Hz, streaming at 20 Hz and streaming at 100 Hz. The harness, its workloads and the before/after results MUST be committed so the measurement can be repeated; other platforms are labeled `UNVERIFIED` until measured. A missed target MUST be recorded with the measured cost split, not omitted.

#### Scenario: Streaming at 100 Hz versus the old renderer
- Given release builds of the pre-change renderer and of this change, the committed harness and the 100 Hz streaming workload on the reference machine
- When each runs three times, interleaved
- Then the change's median cycles per second is at least 30% below the old renderer's, and the results are recorded

#### Scenario: Comparable to Ghostty
- Given the change's release build and Ghostty on the reference machine
- When the spinner 20 Hz, stream 20 Hz and stream 100 Hz workloads run three times each, interleaved
- Then each of the change's medians is within 15% of Ghostty's, and the results are recorded

#### Scenario: Harness reproducible
- Given a clean checkout on the reference machine
- When the documented harness command runs a workload
- Then it builds the release app, starts an isolated Made, runs the workload, and reports cycles, instructions and CPU time for that run without manual setup beyond the documented command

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
