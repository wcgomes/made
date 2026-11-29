# Tasks: tab-groups-integrated-titlebar

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec. Implementation handoffs carry `Contract ref: specs/changes/tab-groups-integrated-titlebar/` (archived as `specs/changes/archive/20261129-tab-groups-integrated-titlebar/`).

Two ordered groups, run one after the other: Group 1 (phases 1 to 4, tabs: A reorder and B groups) first, then Group 2 (phases 5 to 8, title bar: C). Group 2 needs no artifact from Group 1, but both edit `crates/made-app/src/ui.rs` and the strip layout, so Group 2 starts after Group 1 has merged and rebases on its strip changes. Tasks marked `[P]` have no ordering constraint with their siblings. Test names carry a prefix so a filter selects them: `tab_strip_` (unit), `tab_groups_` and `title_bar_` (`ui_model`), `window_chrome_` (unit). Wrap each new `ui_model` test in `isolated(...)` like its neighbors.

Verification commands used by the checkpoints:
- Format and lint: `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings`
- Group 1 unit: `cargo test -p made-app --lib tab_strip --locked`
- Group 1 egui: `cargo test -p made-app --test ui_model --locked tab_groups_`
- Group 2 unit: `cargo test -p made-app --lib window_chrome --locked` and `cargo test -p made-app --lib native_options --locked`
- Group 2 egui: `cargo test -p made-app --test ui_model --locked title_bar_`
- Platform: `cargo test -p made-platform --test contract --locked` and `cargo build -p made-platform --locked`
- Regression of unchanged and modified scenarios: `cargo test -p made-app --test ui_model --locked` and `cargo test -p made-app --test workspace_tabs --locked` and `cargo test -p made-app --test open_workspace --locked`
- Neutrality pins (AIA-02): `cargo test -p made-app --test integration_modules --locked`
- Whole workspace, as CI runs it: `cargo test --workspace --locked --no-fail-fast`
- Other targets, when installed (otherwise left to CI): `cargo check -p made-app --locked --target x86_64-pc-windows-msvc` and `cargo check -p made-app --locked --target x86_64-unknown-linux-gnu`

# Group 1: Tabs (A reorder, B groups)

## 1. Pure strip model
- [x] 1.1 Write failing unit tests `tab_strip_*` for slot order and the open-at-end rule, `reorder` (before and after, onto itself), `group` (target members first; merge of two groups; focus rule: selected member else target's focused), `extract`, `remove_from_group`, `ungroup`, `focus`, dissolution of a one-member group, every row of the close table in `design.md` (rotation with wrapping, non-focused member, plain selected tab selecting the following else preceding slot, empty strip), the group id (monotonic; the group tab keeps its id across a focus swap, closing or removing another member and being a merge target; a merged-away source group's id disappears; a dissolve returns the survivor to its workspace id; plain tabs keep their workspace id) and the invariants (each workspace once; selected member of a group is its focused member) (path: crates/made-app/src/tab_strip.rs)
- [x] 1.2 Implement `TabStrip`, `Slot` and the outcome values until 1.1 passes (path: crates/made-app/src/tab_strip.rs)
- [x] 1.3 Declare the module and export what `ui.rs` and the tests need (path: crates/made-app/src/lib.rs)

## Checkpoint
- [x] run `cargo test -p made-app --lib tab_strip --locked`
- [x] verify Order is not persisted (model starts empty and fills in opening order)

## 2. AppModel integration
- [x] 2.1 Write failing `tab_groups_*` tests against the model API: `Selection after closing follows strip order`, `Closing and exiting inside a group` (use a clean shell exit through the same `shell_exited_cleanly` path), `Closing the focused member rotates focus`, `Closing a non-focused member changes only icons`, `Closing the last workspace returns to the picker`, and `Reordering and grouping leave workspaces untouched` (process ids, cwd, terminal state and selection unchanged by every strip operation) (path: crates/made-app/tests/ui_model.rs)
- [x] 2.2 Add the `TabStrip` field, feed it from `insert_workbench`, and expose `tab_slots()` plus the operations the strip UI calls (`reorder`, `group`, `extract`, `remove_from_group`, `ungroup`, `focus_member`), none of which may call `switch_workspace`, `set_visible` or any `Workbench` method, while `switch_workspace` itself calls `TabStrip::focus(id)` so every selection path keeps a group's selected member focused; `workspace_ids()` stays creation order (path: crates/made-app/src/app.rs)
- [x] 2.3 Route `close_workspace` through `TabStrip::close` and select the returned workspace only when the closed one was selected, keeping the empty-strip fallback to the Open workspace screen; the close affordance, Delete or Backspace, the overflow rows and the automatic clean-exit loop in `logic` all call it unchanged (path: crates/made-app/src/app.rs)
- [x] 2.4 Extend the existing `TabSummary` presentation seam and `workspace_tab_summaries` to strip order with each tab's group membership and the focused flag, so tests read slots without a new product seam (path: crates/made-app/src/ui.rs)

## Checkpoint
- [x] run `cargo test -p made-app --test ui_model --locked tab_groups_` for the model tests above
- [x] verify Selection after closing follows strip order
- [x] verify Closing and exiting inside a group
- [x] verify Reordering and grouping leave workspaces untouched
- [x] verify Dragging never touches processes or selection (model half; egui half at checkpoint 3)

## 3. Strip interaction and painting
- [x] 3.1 Write failing `tab_groups_*` egui tests with the existing `Headless` harness (add a `drag_to(position)` helper beside `drag`, press, move in steps, release): `Reorder by drag shows an insertion bar and commits`, `A plain click still selects`, `Escape and release outside the strip cancel` (including that Escape reaches neither the terminal nor an open About card), `Reorder and group feedback are distinct`, `Hidden tabs are reached through visible neighbors` (including the gap between non-adjacent visible tabs), `Releasing in empty strip space appends after the last visible tab`, `Pressing the close affordance and moving does not drag` (press ×, move 20px over a neighbor: no drag, no feedback, no reorder, no close), `Dragging never touches processes or selection` (egui half: real drags, an Escape cancel and a drop leave process ids, cwd and selection unchanged), `Order is not persisted` (a new model starts in opening order), `Dropping on the body groups, dropping at an edge reorders` (path: crates/made-app/tests/ui_model.rs)
- [x] 3.2 Write failing `tab_groups_*` egui tests: `A group tab shows the focused member and the others as icons`, `Hovering a member icon shows the full tooltip`, `Clicking an icon swaps the focused member`, `A group tab keeps its state across a focus swap` (keyboard focus and close reveal survive), `A member icon drags by the same zones`, `Merging groups and extracting a member by drag`, `Remove from group and Ungroup` (context menu by secondary click, Menu key and Shift+F10), `Many members and narrow windows stay bounded` at 1280×800 and 720×480 (every member has an icon; the focused portion shrinks, then the icon targets, then trailing icons hide behind the overflow trigger), `The overflow list reaches every workspace`, `Members of a group are keyboard reachable`, `New tabs open ungrouped and groups are not persisted` (path: crates/made-app/tests/ui_model.rs)
- [x] 3.3 Make `workspace_tab_ui` sense `click_and_drag`, keep the close rect separate and also `click_and_drag` (a click-only close above the tab would hand the drag to the tab, `egui hit_test.rs:371-387`) with the close ignoring its own drag, key the group tab's widget id and close-reveal id by the group id (plain tabs keep `workspace_tab_id`) so focus and reveal survive a focus swap, and add the drag state in `ctx.data`: source, 6px threshold from egui, Escape consumed with `ctx.stop_dragging()`, release-outside cancel, no `switch_workspace` on drag (path: crates/made-app/src/ui.rs)
- [x] 3.4 Compute the drop outcome from the pointer, the visible slot rects and the strip rectangle (tab area widened to the band height; release over empty strip space, `+` or the overflow trigger inserts after the last visible tab; the gap between non-adjacent visible tabs inserts before the right-hand one; a member-icon drag has no outcome over its own group's center and extracts before or after on its outer zones), and paint the feedback: dimmed source at 50% opacity, grabbing cursor, the 2px `ACCENT` insertion bar for reorder, the `ACCENT_TINT` fill for grouping, nothing animated, no width change (path: crates/made-app/src/ui.rs)
- [x] 3.5 Run `bounded_tab_indices` over slot widths with the active slot containing the selected workspace, and commit `drag_stopped` through the model operations (path: crates/made-app/src/ui.rs)
- [x] 3.6 Paint a group tab: the focused member through the existing painter in its plain width, then the icon cluster on the same fill and selected stroke, close and dot positions taken from the plain portion, icons from the existing `mark_leading` and `paint_icon` terminal glyph with the existing SSH badge shapes, every member shown with no cap and no chip, the focused portion shrinking to its minimum, then the icon targets from 24 to 18px, then trailing icons hiding with the overflow trigger shown (path: crates/made-app/src/ui.rs)
- [x] 3.7 Add member icon behavior: 24px-high target (24 to 18px wide), tooltip composed from the label, `sessions_summary` and `workspace_tab_tooltip`, accessible name from `workspace_tab_name` with `Role::Button`, click and Enter or Space to focus and select, focus ring, Tab order after the close affordance, drag-out extraction, and register the icons as `click_and_drag` ignoring their own drag (the icon starts its own member drag) (path: crates/made-app/src/ui.rs)
- [x] 3.8 Add the context menu on the group tab and each icon with `Remove from group` and `Ungroup`, opened by secondary click, `Key::Menu` or Shift+F10 on the focused element through `Popup::menu` with `open_memory` overridden completely (a primary click must not toggle it, `popup.rs:236-246`) and anchored to the widget rectangle when opened by keyboard (path: crates/made-app/src/ui.rs)
- [x] 3.9 Extend the overflow list to every workspace in strip order with members listed consecutively and indented, each row selectable (focusing it in its group) and closable (path: crates/made-app/src/ui.rs)

## Checkpoint
- [x] run `cargo test -p made-app --test ui_model --locked tab_groups_`
- [x] verify Reorder by drag shows an insertion bar and commits
- [x] verify A plain click still selects
- [x] verify Escape and release outside the strip cancel
- [x] verify Reorder and group feedback are distinct
- [x] verify Hidden tabs are reached through visible neighbors
- [x] verify Releasing in empty strip space appends after the last visible tab
- [x] verify Pressing the close affordance and moving does not drag
- [x] verify Dropping on the body groups, dropping at an edge reorders
- [x] verify A group tab shows the focused member and the others as icons
- [x] verify Hovering a member icon shows the full tooltip
- [x] verify Clicking an icon swaps the focused member
- [x] verify Closing the focused member rotates focus
- [x] verify Closing a non-focused member changes only icons
- [x] verify A member icon drags by the same zones
- [x] verify A group tab keeps its state across a focus swap
- [x] verify Merging groups and extracting a member by drag
- [x] verify Remove from group and Ungroup
- [x] verify Many members and narrow windows stay bounded
- [x] verify The overflow list reaches every workspace
- [x] verify Members of a group are keyboard reachable and Group members and caption buttons are keyboard reachable (group half)
- [x] verify Dragging never touches processes or selection (egui half)
- [x] verify Order is not persisted
- [x] verify New tabs open ungrouped and groups are not persisted
- [x] verify Workspace tab overflow and close (existing scenario with the modified Then)

## 4. Group 1 regression
- [x] 4.1 Re-run the existing tab, header and keyboard scenarios that the modified requirements still contain, and fix any drift: `Workspace tab presentation`, `Workspace tab OpenCode activity`, `Workspace tab hover and close`, `Workspace tab close visibility`, `Long titles ellipsize within the new maxima`, `SSH tabs show a host badge`, `Keyboard workspace and session navigation` (path: crates/made-app/tests/ui_model.rs)

## Checkpoint
- [x] run `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [x] run `cargo test -p made-app --test ui_model --locked` and `cargo test -p made-app --test workspace_tabs --locked`
- [x] run `cargo test -p made-app --test integration_modules --locked`; if edits shift lines inside remote-path regions of `ui.rs`, `app.rs` or `workbench.rs`, re-pin `REGION_COUNTS` and `EXEMPT_LINE_COUNTS` in that file (as `a8d33f0` did for the remote-path line counts of `ui.rs` and `workbench.rs`) and the line-count pins in the other suites that name them
- [x] verify Visible focus on persistent controls and Icon actions expose accessible names (group icons included)

# Group 2: Integrated title bar (C)

Start after Group 1 has merged.

## 5. Geometry, window options and glyphs
- [x] 5.1 Write failing unit tests `window_chrome_*` that take `PlatformFamily` as a parameter and run on any host: the layout for each family at 1280×800 and 720×480 (macOS clearance and its fullscreen drop; Windows and Linux caption buttons adjacent without gaps, band height, 46px wide (40px compact), the Close window right edge at the window's right edge, the icon group ending 12px (8px compact) before Minimize, hidden in fullscreen), the resize-ring and button interactive rectangles being disjoint by geometry (ring owns the outer 4px of the top and right edges including the north-east corner; buttons keep the full painted fill but their interactive rectangles exclude that band; when maximized or fullscreen no ring and the buttons reach the corner), the drag-handle rectangles computed in `ChromeLayout` as the free band (from reported strip extents) minus the ring rectangles (covering exactly that,  never overlapping a button, a ring rectangle or a strip widget; the whole band when no extents are reported; none in fullscreen), the resize ring (6px edges, 10×10 corners, inactive when maximized or fullscreen) and the Linux outline plan (1px `BORDER` while floating, none when maximized or fullscreen, square, clear colors untouched) (path: crates/made-app/src/window_chrome.rs)
- [x] 5.2 Implement `ChromeLayout`, the handle computation, the ring and the outline plan until 5.1 passes (path: crates/made-app/src/window_chrome.rs)
- [x] 5.3 Declare the module (path: crates/made-app/src/lib.rs)
- [x] 5.4 Write failing unit tests `native_options_*` for each family: macOS keeps decorations, full-size content view, transparent title bar, hidden title; Windows and Linux decorations off; every family keeps the `Made` title, the 720×480 minimum inner size and the transparent window (`ViewportBuilder` fields are readable) (path: crates/made-app/src/app.rs)
- [x] 5.5 Split `native_options()` into a family-parameterized function used with `PlatformFamily::current()` and apply the per-family window options of `design.md`; the secondary refusal window is not touched (path: crates/made-app/src/app.rs)
- [x] 5.6 [P] Add `Minimize`, `Maximize` and `Restore` to `IconGlyph` with painters in the existing stroke style, reusing the existing close glyph, and a full-band caption-button painter (rectangular `BG_HOVER` hover fill, `ERROR` fill with a `BG_CLEAR_SOLID` glyph for Close window, inside focus ring, tooltip, accessible name) (path: crates/made-app/src/theme.rs)
- [x] 5.7 [P] Add `made_platform::window_chrome::traffic_lights_extent` (objc2 `NSButton` and `NSControl` features; same value as eframe's `WindowChromeMetrics`) and no `raw-window-handle` dependency in made-app, because the cross_platform guard forbids target tables and cfg there (path: crates/made-platform/src/window_chrome.rs, crates/made-platform/Cargo.toml)

## Checkpoint
- [x] run `cargo test -p made-app --lib window_chrome --locked` and `cargo test -p made-app --lib native_options --locked`
- [x] verify The window title stays Made (options half) and Startup refusal window is untouched
- [x] verify The strip clears the buttons and drops the inset in fullscreen (geometry half)
- [x] verify The caption buttons are present and ordered (geometry half) and The caption buttons are flush to the corner and show hover fills (geometry half)
- [x] verify Resizing works from every edge (zone geometry half, ring versus buttons disjoint)
- [x] verify Shadow, corners and snapping survive (Linux outline half)
- [x] verify The band is inert in fullscreen (geometry half)

## 6. Band on every screen
- [x] 6.1 Write failing `title_bar_*` egui tests: `Empty band drags and double-click zooms` (asserts the `StartDrag` command and the maximize-toggle or zoom request), `Tabs and controls never move the window` (no `StartDrag` after pressing each control, and after pressing × and moving 20px; and Tab never lands on a drag handle), `The band is inert in fullscreen`, `Every screen has the band` (workspace, starting state, unavailable root, Open workspace screen), `The title-bar band stays above the card` and the modified `Card grows with the window and keeps margins`; first measure `Compact layout keeps the launch bar visible` and the other existing 720×480 Open workspace scenarios, `Many hosts scroll instead of wrapping` and `Target row left-aligned and buttons centered`, with the card starting below the band, and record the folder rows left (path: crates/made-app/tests/ui_model.rs)
- [x] 6.2 Add `paint_outline` (the Linux outline, painted first so the caption buttons paint over it), the per-frame `ChromeLayout` computed once per frame and fed by `ViewportInfo` maximized and fullscreen, and `resize_ring` (matching cursors and `BeginResize`, geometrically disjoint from the buttons' interactive rectangles, never by registration order), registered last in the frame so the full 6px wins over cards and tabs (path: crates/made-app/src/window_chrome.rs)
- [x] 6.3 Add `after_strip`: from the extents the strip reports, register drag handles with `Sense::CLICK | Sense::DRAG` (never `click_and_drag`, which is focusable) for the rectangles `ChromeLayout` computed (free band minus the ring), with a test that a press 2px below the top edge in the free band starts `BeginResize` and not `StartDrag` (scenario `The outer ring band resizes instead of moving`), `StartDrag` on primary drag start, double-click toggle, nothing in fullscreen; then draw and register the Windows and Linux caption buttons last (minimize, maximize toggle, close through `ViewportCommand`, maximize state from `ViewportInfo`, hidden in fullscreen) (path: crates/made-app/src/window_chrome.rs)
- [x] 6.4 Call `paint_outline` before, `after_strip` after the strip and `resize_ring` last in `AppModel::ui`, including the Open workspace branch that returns early and the starting states, where `after_strip` runs after the card so the caption buttons are the last Tab stops, and add the window-request queue drained by `NativeApp` (path: crates/made-app/src/app.rs)
- [x] 6.5 Make `workspace_strip` read `ChromeLayout` for the macOS start inset and the right cluster (icon group ends before the caption buttons, tab fitting reserves them) and report its extents to `after_strip` (path: crates/made-app/src/ui.rs)
- [x] 6.6 Make the Open workspace card top `max(margin_y, band height)`; if 6.1's measurement shows fewer than four folder rows at 720×480 compact, reduce only the compact card's bottom inset and internal gaps until four rows and the whole launch bar fit, never the band (path: crates/made-app/src/ui.rs)
- [x] 6.7 Write and make pass `title_bar_*` tests for the modified header scenarios on the current family: `Floating header controls`, `Quiet shell workspace`, `Icon-only header controls`, `Header placement and order`, `Open workspace replaces the plus menu and SSH header action`, `MADE wordmark identity`, `The caption buttons act`, `The caption buttons have names, focus and keyboard access`, `The caption buttons are hidden in fullscreen` (CI runs them on Windows and Linux; macOS asserts the clearance and the absence of caption buttons) (path: crates/made-app/tests/ui_model.rs)

## Checkpoint
- [x] run `cargo test -p made-app --test ui_model --locked title_bar_` and the full `ui_model` and `open_workspace` suites
- [x] verify Empty band drags and double-click zooms
- [x] verify The outer ring band resizes instead of moving
- [x] verify Tabs and controls never move the window
- [x] verify The band is inert in fullscreen
- [x] verify Every screen has the band
- [x] verify The title-bar band stays above the card
- [x] verify Card grows with the window and keeps margins
- [x] verify Compact layout keeps the launch bar visible, Many hosts scroll instead of wrapping and Target row left-aligned and buttons centered
- [x] verify The Open workspace card clears the buttons (geometry half)
- [x] verify The caption buttons are hidden in fullscreen
- [x] run `cargo test -p made-app --test integration_modules --locked` and re-pin `REGION_COUNTS` and `EXEMPT_LINE_COUNTS` (and the other suites' line-count pins) if the edits shifted remote-path regions

## 7. Platform glue (macOS)
- [x] 7.1 [P] Add `NSWindow` to the objc2-app-kit features (path: crates/made-platform/Cargo.toml)
- [x] 7.2 Add a macOS function that zooms the window from its raw handle (`NSWindow::zoom`, main thread, no-op elsewhere), in the same cfg pattern as `native_backdrop.rs` (path: crates/made-platform/src/window_chrome.rs)
- [x] 7.3 Declare and export it (path: crates/made-platform/src/lib.rs)
- [x] 7.4 In `NativeApp::ui`, call `frame.set_traffic_lights_position` every frame with `Rangef::new(0.0, content_top)` and left margin `12.0`, read `traffic_lights_extent` after positioning, until it returns `Some`, to derive the span (`x - 24`) and the strip inset (`12 + span + 8`, fallback span 54 when `None`), publish the inset to the model, and drain the zoom request (path: crates/made-app/src/main.rs)
- [x] 7.5 Make the content view answer NO to `mouseDownCanMoveWindow` once at startup (`keep_content_drags_in_the_app`), so a tab drag cannot move the window natively; measured YES before, NO after, on the real view (path: crates/made-platform/src/window_chrome.rs, crates/made-app/src/main.rs)

## 8. Manual verification matrix (this machine is macOS; record results in the PR)
- [ ] 8.1 macOS: run `cargo run -p made-app`, confirm traffic lights centered on the strip at 1280×800 and 720×480, strip clearance, native fullscreen drops it, band drag and double-click zoom, vibrancy under the title bar (`made: native backdrop: macOS vibrancy applied=true` on stderr), resize from all edges, minimum 720×480; this manual check is the only validation of traffic-light placement, the measured clearance and zoom, because no headless AppKit path exists (verify `Traffic lights are centered on the strip`, `The strip clears the buttons and drops the inset in fullscreen`, `Traffic lights act and vibrancy survives`, `Native resize on macOS`, `The window title stays Made`)
- [ ] 8.2 Windows 11 and Windows 10 (manual or CI artifact): caption buttons flush to the corner with hover fills and the glyph swap, drag, double-click maximize, drag-to-edge snap, resize from every edge, Windows 11 rounded corners and shadow, Windows 10 shadow, Acrylic visible under the band and no thin top line (verify `The caption buttons act`, `Shadow, corners and snapping survive`, `Native backdrop survives the frame change`)
- [ ] 8.3 Linux X11 and Wayland (manual): drag, double-click maximize, resize from every edge, 1px outline while floating and none when maximized, `MADE_NATIVE_BACKDROP=off` fallback, Xvfb smoke through `ci-linux-display.yml` (verify `Resizing works from every edge`, `Shadow, corners and snapping survive`, `Linux X11 and Wayland`, `No per-OS UI rewrite`)

## Checkpoint
- [ ] run `cargo test -p made-platform --test contract --locked`, `cargo test --workspace --locked --no-fail-fast`, `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [ ] verify Native backdrop survives the frame change (macOS and the `off` fallback on this machine; Windows by CI compile and the manual matrix)
- [ ] verify The caption buttons are present and ordered and The caption buttons have names, focus and keyboard access on the CI family of each OS
- [ ] state in the PR which criteria were validated by unit tests and CI only (Windows and Linux pointer, snap, shadow) and which by manual check

# Group 3: Tab feedback (follow-up to Group 1, tabs only)

Group 1 stays valid; this follow-up reworks how a drag, a group-drop and a focus swap look and removes the `+N` chip. It edits `crates/made-app/src/ui.rs` and `tab_strip.rs` only and is independent of Group 2.

## 9. Tab feedback
- [x] 9.1 Write failing `tab_strip_*` tests: `focus` swaps the focused member with the activated one in member order (repeat, last member, no-op on the focused one), closing hands focus to the next member in the new order with wrapping (path: crates/made-app/src/tab_strip.rs)
- [x] 9.2 Make `TabStrip::focus` swap and update the `tab_groups_*` close/rotation and click tests that assumed a stable member order (path: crates/made-app/src/tab_strip.rs, crates/made-app/tests/ui_model.rs)
- [x] 9.3 Remove the `+N` chip, its ids, plan, menu and focus handling; write `group_icon_plan` unit tests (focused portion first, then slots 24 to 18px, then dropped icons) and the egui tests `every member icon is shown without a cap` (1280×800, 720×480, twenty members) and `space pressure shrinks portion then icons then drops icons` with the overflow trigger (path: crates/made-app/src/ui.rs, crates/made-app/tests/ui_model.rs)
- [x] 9.4 Write failing egui tests for the ghost (follows the pointer at the grab offset, opaque fill, outline, shadow, 0.12s ease-in lift, inside the window, absent at rest and after drop, Escape and focus loss, non-interactive, the member-icon ghost equals the plain-tab ghost, a group ghost carries its icons, the source stays a 50% placeholder) and implement `paint_drag_ghost` in `drag_layer()` with the shared tab painters (path: crates/made-app/src/ui.rs, crates/made-app/tests/ui_model.rs)
- [x] 9.5 Write failing egui tests for the group-drop preview (outline, tint and faded icons only in the central zone, one icon per dragged member for a group drag, the bar in outer zones and never together, none on invalid targets, gone on leave, Escape and drop, no width change, the ghost held below the target) and implement `paint_group_preview`, `paint_group_target` and the ghost `below` offset (path: crates/made-app/src/ui.rs, crates/made-app/tests/ui_model.rs)
- [x] 9.6 Write failing egui tests for the member icon hover (a rounded fill clear of the selected, hover and idle tab fills with BORDER_CONTROL mixed in, icon color and opacity unchanged, the SSH cutout equal to the fill) and implement `member_icon_backdrop` (path: crates/made-app/src/ui.rs, crates/made-app/tests/ui_model.rs)
- [x] 9.7 Write failing egui tests with explicit frame times for the focus-swap motion (start, middle and end positions of the sliding icon, label crossfade, the fading-in old focus, a second activation restarting it, a close or a drag ending it, no repaint at rest, animation time 0 skipping it) and implement `track_focus_swaps`, `swap_motion` and their painting in `workspace_tab_ui` and `member_icon_ui` (path: crates/made-app/src/ui.rs, crates/made-app/tests/ui_model.rs)
- [x] 9.8 Review fixes: write failing tests then make the focused portion the widest member's width so a swap never changes the group's width or its cells (`a swap keeps the group width and the cells`, with very different labels and dot counts), bound the group preview to half the target with only as many icons as fit (`the preview of a big group stays inside a narrow target`), start the swap motion only for an exchange of two members (`a merge does not start the swap motion`), and keep the swap bookkeeping in one `ctx.data` entry rebuilt from the live groups (path: crates/made-app/src/ui.rs, crates/made-app/tests/ui_model.rs)
- [x] 9.10 Hover fill geometry: write the failing test `the last icon fill has equal gaps on three sides` (wide and compact, selected and idle, every target width down to 18px) and the `group_icon_plan` unit checks, then make the fill a 20px square (at most the target) centered in the target with a trailing pad after the last icon counted in the group width, the ghost, the preview and the space-pressure math (path: crates/made-app/src/ui.rs, crates/made-app/tests/ui_model.rs)
- [x] 9.9 Update the live requirement texts this changes in `spec.md` (accent outline of the group-drop target, strip motion, icon hover exception, member order, no cap and the shrink order, 24 to 18px targets) and the matching sections of `design.md`

## Checkpoint
- [x] run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test -p made-app --test ui_model --locked tab_groups_`
- [x] run `cargo test -p made-app --lib --locked`, `cargo test -p made-app --test workspace_tabs --locked`, `cargo test -p made-app --test open_workspace --locked`, `cargo test -p made-app --test integration_modules --locked` and `cargo build -p made-app --locked`
- [x] verify A dragged tab floats as a ghost, The group target previews the result, Hovering a member icon fills behind it, A focus swap moves the icons and Many members and narrow windows stay bounded

## Archive note (2026-11-29)
Archived at the user's explicit request with these items still open and honestly unticked: 8.1 (macOS manual check), 8.2 (Windows 10 and 11 manual or CI-artifact check), 8.3 (Linux X11 and Wayland manual check) and the Group 2 checkpoint items that depend on them (the full-workspace run, the Native backdrop and caption-button verifications and the PR statement of unit-test versus manual validation). None of them was performed at archive time.
