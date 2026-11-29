# Change Spec: tab-groups-integrated-titlebar

This delta adds six requirements to `specs/made-ui-ux.md` (`Workspace Tab Reordering`, `Workspace Tab Groups`, `Integrated Window Title Bar`, `macOS Traffic Lights`, `Windows and Linux Window Controls`, `Window Frame, Resize and Backdrop`) and modifies five of its requirements (`Calm Editor Visual System`, `Minimal Workspace Layout`, `Brand and Workspace Tabs`, `Keyboard Focus and Accessibility`, `Open Workspace Screen`) and two of `specs/opencode-session-follow.md` (`Independent Workspace Tabs`, `Cross-Platform Delivery`). Each modified requirement is the live text verbatim with only the stated edits plus the added scenarios, so the archive merge replaces it whole. Nothing else in the live contract conflicts; see the proposal for the audited list of untouched requirements.

## ADDED Requirements

### Requirement: Workspace Tab Reordering

Made MUST let the user reorder the tabs of the workspace strip by pointer drag and drop, where a tab is either one workspace or a group (`Workspace Tab Groups`). A primary-button press on a tab body that moves more than 6px starts a drag; a press released within 6px is a plain click and MUST select the workspace exactly as it does without this requirement, and a drag MUST NOT select a workspace, move keyboard focus or change the selected workspace. While a tab is dragged its own slot MUST be painted at 50% opacity, the pointer cursor MUST be a grabbing cursor, and the window MUST NOT move. From the start of the drag a ghost of the dragged item MUST float with the pointer, held at the offset where it was grabbed: the dragged tab as its own tab painted by the existing tab painters (leading icon with its SSH badge, label, status dots, and for a whole group its member icons) on an opaque `BG_TAB_SELECTED` fill with a clear `BORDER_CONTROL` outline and the float shadow, in a layer above every other element that registers no widget, takes no pointer hit and never affects the drop outcome, lifting about 3px over about 0.12s with an ease-in, kept inside the window, and gone on drop, on cancel and when the window loses focus; the dragged slot stays behind as its 50% placeholder. A dragged member icon shows the same ghost as its member's own ungrouped tab and its icon stays in place at 50% opacity. The pointer position over another visible tab MUST decide one of two distinct drop outcomes shown by distinct feedback that does not rely on color alone: over the outer 25% of the tab's width on either side, or over the gap between two tabs, the outcome is reorder and the feedback is one 2px-wide `ACCENT` insertion bar spanning the strip height at that boundary; over the central 50% of the tab's width the outcome is grouping (`Workspace Tab Groups`) and the feedback is the `ACCENT_TINT` fill of that whole target tab with a 2px `ACCENT` outline inside it and a preview of the result, and no insertion bar. Over its own slot there is no outcome and no feedback. The insertion bar, the fill and the outline MUST appear and change instantly; the only motion is the ghost's lift and the preview's fade-in, and no feedback MUST change any tab width or the strip layout. While the pointer is over a group-drop target, the dragged item's leading icon (every member icon in member order for a whole group) MUST show faded at about 70% opacity at the target's right edge, where it will land (the icon targets narrowing from 24px to 18px and then only as many shown as fit within half the target's width, the first always, never clipped or spilling), over a patch of the target's fill that hides the end of its label, its dots and its close affordance without changing its width, fading in over about 0.12s; the ghost MUST NOT cover the target, so while the preview shows it is held below the strip, still inside the window. No outline or preview shows over an invalid target (its own slot, or its own group's center for a member icon) or together with the insertion bar, and the preview vanishes when the pointer leaves the target, on cancel and on drop. Both motions are skipped when the interface's animation time is 0. Releasing the primary button over a valid outcome MUST commit it; the strip order after a reorder MUST equal the order shown by the insertion bar. Pressing Escape during a drag, or releasing the button while the pointer is outside the tab strip's rectangle, MUST cancel the drag with no change; Escape used this way MUST NOT reach the terminal or close an open card such as About. A press on a tab's close affordance or on a group's member icons never starts a tab-body drag, however far the pointer then moves; a member icon starts its own drag (`Workspace Tab Groups`). The tab strip rectangle is the area between the strip's left edge and the wordmark gap, over the strip's full header-band height. Releasing inside it over empty strip space, that is after the last visible tab and including over the `+` control and the overflow trigger, MUST insert the dragged tab immediately after the last visible tab, before any hidden tab. Insertion is always relative to a visible neighbor: tabs hidden by overflow are never drop targets, and the gap between two visible tabs that have hidden tabs between them in strip order inserts immediately before the right-hand visible tab. Reordering and dragging MUST NOT start, stop, restart, hide, show or otherwise change any workspace process, terminal, explorer, bridge, session state, selection or focus; the order MUST NOT be persisted across app restart, and new workspaces MUST open at the end of the strip as before.

#### Scenario: Reorder by drag shows an insertion bar and commits

- Given four ungrouped tabs A, B, C, D in a strip that fits, with C selected
- When the user presses on A, moves it over the right 25% of C, then releases
- Then while dragging A's slot is at 50% opacity and one 2px `ACCENT` insertion bar is painted between C and D with no tab filled `ACCENT_TINT`; after release the order is B, C, A, D, C is still selected and keeps focus, and no tab width changed during or after the drag

#### Scenario: A plain click still selects

- Given tabs A and B with A selected
- When the user presses on B and releases within 6px, and separately presses on B, moves 20px and releases over B
- Then the first gesture selects B exactly as a click does today; the second selects nothing, reorders nothing and leaves A selected

#### Scenario: Escape and release outside the strip cancel

- Given tabs A, B, C and a drag of A in progress over C
- When the user presses Escape, and in a second run releases with the pointer over the terminal card
- Then both runs leave the order A, B, C and the selection unchanged, no feedback remains painted, and the Escape key press is not delivered to the terminal and does not close an open About card

#### Scenario: Reorder and group feedback are distinct

- Given a drag of A over tab B
- When the pointer moves from B's left 25% to B's center to B's right 25% to the gap between B and C
- Then the left 25% and the gap show the 2px insertion bar and no fill, the center shows the `ACCENT_TINT` fill on all of B and no insertion bar, and the two states differ by shape, not only color

#### Scenario: Dragging never touches processes or selection

- Given three live shell workspaces with distinct process ids and working directories
- When the user drags tabs across each other, cancels a drag with Escape, and drops one after the last tab
- Then no process id, shell cwd, terminal contents, explorer root, preview or selected workspace changes, and no workspace is restarted

#### Scenario: Hidden tabs are reached through visible neighbors

- Given enough tabs that some are hidden by overflow, with the active tab visible and a hidden tab between two visible ones in strip order
- When the user drops a tab in the gap between those two visible tabs, then drops a tab over the `+` control, and opens the overflow list
- Then the first tab is placed immediately before the right-hand visible tab, the second immediately after the last visible tab and before every hidden tab, the overflow list shows the new strip order, and hidden tabs offer no drop target

#### Scenario: Releasing in empty strip space appends after the last visible tab

- Given tabs A, B, C that fit with free strip space after C
- When the user drags A and releases over the free space after C, and in a second run releases over the terminal card
- Then the first run yields B, C, A; the second changes nothing

#### Scenario: Pressing the close affordance and moving does not drag

- Given tabs A and B
- When the user presses on A's close affordance and moves 20px over B, then releases outside the affordance
- Then no drag starts, no feedback is painted, the order is unchanged and no workspace closes

#### Scenario: Order is not persisted

- Given tabs reordered in a running app
- When the app is restarted with the same workspaces
- Then every tab opens ungrouped in opening order and new tabs open at the end of the strip

### Requirement: Workspace Tab Groups

Made MUST let the user group workspace tabs. Releasing a dragged tab, group or member icon over the central 50% of another visible tab or group (`Workspace Tab Reordering`) MUST group them; members keep a member order: the target's members first, then the dropped tab's members; activating a member by any path swaps its position in that order with the previously focused member's. A group MUST render in the strip as one tab that shows its focused member exactly as that member's own plain tab would render, with every rule of `Brand and Workspace Tabs` (label, leading icon, SSH host badge, session dots, close affordance, hover and selected treatment, tooltip, accessible name) applying to that member, followed at the group tab's right edge, after the close affordance and status dots, by one icon for each other member in member order. Each member icon MUST be that member's own leading icon (its program mark, or the app-drawn terminal glyph) at 16px inside a target 24px high and 24px wide (18px wide under space pressure), with the SSH host badge and its transport-state shape when the member is bound to an SSH server, and MUST NOT add a label. The focused member's portion of a group tab MUST be as wide as the widest plain tab width among all the group's members (each by the plain tab width rule, with its own session-dot allowance and within the same maxima), so that activating a member never changes the group's width or moves an icon cell; the group tab's width is that portion plus the width of each shown icon target (24px at rest) plus a trailing space after the last icon of `(tab height - target width) / 2` (1px at 24px targets in the 26px strip, none in the 24px compact strip, 4px and 3px at 18px targets) that keeps the last icon's fill gap at the right edge equal to its top and bottom gaps, and the group MUST NOT change that width by animation. A member with a shorter label has spare room in the portion and its label still ellipsizes by the plain tab rules. A group tab MUST keep its keyboard focus, hover and close-reveal state across a change of its focused member, the removal of another member and its being the target of a merge. For a group tab, the close affordance and session-dot positions that `Brand and Workspace Tabs` places at the tab's right edge are placed at the right edge of the focused member's plain-tab portion, and the member icons occupy the remainder of the group tab to its right, inside the same tab fill and selected stroke. Every other member MUST have an icon: there is no cap. When the group tab alone would not fit the space available to the strip, it MUST shrink in this order: first the focused member's portion down to its minimum label width (96px, 84px compact, plus the room its session dots need, for the widest member; the trailing space counts in the width), then each icon target from 24px down to 18px wide (the icon stays 16px), and only when one group alone still exceeds the whole available strip MUST the trailing icons that do not fit be hidden and the strip's overflow trigger appear, whose list reaches every workspace including those members. Other tabs MUST move to the overflow list, under the existing rule, before any icon shrinks or is hidden; a group with any number of members MUST stay usable. Hovering a member icon MUST show a tooltip whose first line is the member's label, followed by its session status summary when it has sessions, followed by every line that member's plain tab tooltip shows (the `SSH:` host line and the path or title lines as `Brand and Workspace Tabs` and the program specs define), and its accessible name MUST be that member's plain tab accessible name. Hovering a member icon MUST also paint behind it a rounded square fill, 20px (2px around the 16px icon, centered in the target and never closer than 1px to the icon, so as wide as the target when that is narrower), that is clearly distinct from the idle, hover and selected tab fills (a share of `BORDER_CONTROL` over the tab fill, not `BG_HOVER`, whose contrast against the selected tab fill is too low); the hover MUST NOT recolor, tint or change the opacity of the icon (program marks keep their colors), the SSH badge's cutout ring MUST match the fill beneath it, and keyboard focus keeps its focus ring. Activating a member icon by pointer or by Enter or Space MUST make that member the group's focused member and select that workspace exactly as clicking a plain tab does, and the previously focused member MUST take the activated icon's position among the icons. The change of focus MUST animate for about 0.18s with an ease-out, without animating any width: the activated icon slides from its position to the leading icon slot while the previous leading icon fades out there and fades in at the position the activated icon had, and the label crossfades. The selection and the terminal switch immediately and the motion is purely visual: further activations during it restart it cleanly, a close or a drag that removes either member ends it, the badge and session dots are those of the new focus at once, the motion is skipped when the interface's animation time is 0, and frames are requested only while it runs. Clicking the group tab body selects the focused member exactly as clicking a plain tab. The group tab MUST paint the selected treatment only while the selected workspace is its focused member; the selected workspace that belongs to a group is always that group's focused member. Closing a group's tab by its close affordance, or Delete or Backspace on it, MUST close only the focused member. When a focused member closes, by that action or automatically (for example a clean shell exit), the next member in member order, wrapping, MUST become the focused member and, when the group was selected, the selected workspace. Closing a non-focused member, by any means, MUST change only the group's icons. A group left with one member MUST present as that member's plain tab at the same position. Dragging a group tab's body moves the whole group (`Workspace Tab Reordering`), and dropping a group on the central zone of another tab or group merges them in member order; the focused member of the result is the selected workspace when it is a member, otherwise the target's focused member. Dragging a member icon MUST extract only that member and uses the same zones and feedback as a tab drag, with these differences: over the central zone of its own group's tab there is no outcome, and over the outer 25% zones of its own group's tab it is extracted before or after that group; dropping it at a reorder position elsewhere makes it a plain tab at that position, dropping it on the central zone of another tab or group adds it to that target, releasing it over empty strip space makes it a plain tab after the last visible tab, and Escape or a release outside the strip leaves it in its group. A context menu on the group tab and on each member icon, opened by secondary click, by the Menu key or by Shift+F10 on the focused element, MUST offer `Remove from group`, which makes the member under the menu (the focused member for the tab) a plain tab immediately after the group, and `Ungroup`, which turns every member into a plain tab in member order at the group's position; neither action changes the selected workspace or any process. New workspaces MUST open ungrouped at the end of the strip. Groups MUST NOT be persisted across app restart. Grouping MUST NOT add group names, colors, collapse or expand behavior, nesting or any other group property. Group operations MUST NOT start, stop, restart, hide, show or otherwise change any workspace process, terminal, explorer, bridge or session state.

#### Scenario: Dropping on the body groups, dropping at an edge reorders

- Given tabs A, B, C with A selected
- When the user drops C on the central zone of B, then drags B's group by its tab body to the left 25% of A
- Then B and C form one group tab whose focused member B paints as B's plain tab with one icon for C after B's close affordance and dots, and after the second drop the strip is the group (B, C) followed by A with the group in member order B, C

#### Scenario: A group tab shows the focused member and the others as icons

- Given a group of an OpenCode tab with two sessions, a shell tab and an SSH Claude Code tab on server `prod`, with the OpenCode tab focused and selected
- When the strip renders at 1280×800
- Then the tab shows the OpenCode label, mark, status dots and hidden-at-rest close exactly as a plain OpenCode tab, and after them the 16px terminal glyph in a 24×24 target and the Claude Code mark with the SSH badge in a 24×24 target, in member order, and the group is one tab for Left/Right movement and one selected treatment

#### Scenario: Hovering a member icon shows the full tooltip

- Given the group above with the Claude Code member's session summary `Sessions: 1 running`
- When the user hovers that member's icon
- Then the tooltip starts with the member's label, then `Sessions: 1 running`, then the `SSH: prod (deploy@prod.example.org:2222)` line and the rest of that member's plain tab tooltip, and the accessible name equals that member's plain tab accessible name

#### Scenario: Clicking an icon swaps the focused member

- Given the group (OpenCode focused, shell, Claude Code)
- When the user clicks the shell member's icon
- Then the shell workspace is selected, the group tab now shows the shell member as a plain tab, the OpenCode member appears as an icon in member order before the Claude Code icon, and no process restarted

#### Scenario: Closing the focused member rotates focus

- Given the group (shell A focused and selected, B, C) and a plain tab D
- When the user closes A with its close affordance, then the next focused member B exits its shell cleanly
- Then after the first close the group is (B focused and selected, C); after B's clean exit the group is one member C and presents as C's plain tab at the same position with C selected, D unchanged; and closing a focused member that is last in member order makes the first member the focused one

#### Scenario: Closing a non-focused member changes only icons

- Given the group (A focused and selected, B, C)
- When B's shell exits cleanly and then the user closes C from the overflow list
- Then the selected workspace stays A, the group loses the B icon and then becomes A's plain tab, and no other tab changes

#### Scenario: Merging groups and extracting a member by drag

- Given groups (A, B) and (C, D) and a plain tab E
- When the user drops the (A, B) group on the central zone of (C, D), drags the icon of B to the right 25% of E, and drags the icon of D out and releases it over the terminal card
- Then the first drop yields the group (C, D, A, B) with the focus rule above, the second makes B a plain tab after E and leaves (C, D, A), and the third leaves D in its group

#### Scenario: Remove from group and Ungroup

- Given the group (A focused, B, C)
- When the user opens the context menu on B's icon and chooses `Remove from group`, then opens it on the group tab by Shift+F10 and chooses `Ungroup`
- Then B is a plain tab right after the group, then A and C are plain tabs in member order at the group's position, the selected workspace did not change and no process was touched

#### Scenario: Many members and narrow windows stay bounded

- Given a group of nine members at 1280×800 and at 720×480, a group of twenty at 720×480, and then windows narrower and narrower until the group tab alone no longer fits
- When the strip lays out
- Then every member has an icon with no cap, at 24px wide while the group fits; as space runs short the focused member's portion shrinks first down to its minimum label width, then the icon targets narrow from 24px to 18px, and only when the group alone still exceeds the whole strip are the trailing icons hidden and the strip's overflow trigger shown, whose list reaches every workspace; other tabs are in the overflow list before any icon shrinks, and nothing clips or overlaps the `+` control, the overflow trigger or the wordmark

#### Scenario: The overflow list reaches every workspace

- Given a group of three members beside enough tabs to overflow at 720×480
- When the user opens the overflow list by keyboard
- Then every workspace appears once in strip order with the members of the group listed consecutively and indented, each row selects its workspace (focusing it in its group) and each row can close its workspace

#### Scenario: Members of a group are keyboard reachable

- Given a group tab with several member icons
- When the user tabs through the strip and presses Enter, then Menu, on focused elements
- Then focus visits the group tab, its close affordance and each icon with visible focus rings and accessible names, Enter on an icon selects that member, and Menu opens the context menu with `Remove from group` and `Ungroup`

#### Scenario: A dragged tab floats as a ghost

- Given tabs A, B, C and a group (D, E) beside them
- When the user drags A, then drags a member icon of D, then the group by its body, moving the pointer along the strip and over the terminal card, and then drops, cancels with Escape and loses window focus in separate runs
- Then from the start of each drag a ghost of the tab (for the member icon, the member's own ungrouped tab; for the group, its focused tab and its icons) is painted by the tab painters on an opaque `BG_TAB_SELECTED` fill with a `BORDER_CONTROL` outline and a float shadow, held at the grab offset and following the pointer in a layer above everything that takes no pointer hit, lifting about 3px over about 0.12s with an ease-in, kept inside the window, the dragged slot (or the member icon) staying at 50% opacity in place; the ghost of the member icon equals the ghost of a plain tab; and in every run the ghost is gone afterwards

#### Scenario: The group target previews the result

- Given a plain tab T and a tab, a group and a member icon being dragged in separate runs
- When the pointer moves over T's left quarter, its center, its right quarter, out of the strip and back to its center, and the user then presses Escape or releases
- Then at the center only T shows the `ACCENT_TINT` fill, a 2px `ACCENT` inside outline and, fading in over about 0.12s at its right edge without changing its width, the faded leading icon of the dragged tab or member (every member icon for the group), with the ghost held below T and no insertion bar; at the outer quarters the insertion bar shows and none of those; out of the strip, on Escape and on release none of them remains; and over its own slot, or a member icon over its own group's center, none appears

#### Scenario: Hovering a member icon fills behind it

- Given a group tab that is selected, hovered and idle, with a local member and an SSH member
- When the user hovers each member icon
- Then a rounded fill clearly distinct from the tab fill shows behind the icon, its color and opacity are unchanged, and the SSH badge's cutout ring matches the fill beneath it

#### Scenario: A focus swap moves the icons

- Given a group (A focused, B, C(SSH)) and then a second activation during the motion
- When the user clicks C's icon, then clicks A's icon again while the first motion still runs, and in a third run the interface's animation time is 0
- Then C and A swap places in member order at once, C's icon slides to the leading slot over about 0.18s while A's leading icon fades out there and fades in where C was, the label crossfades, the group's width does not change and the slide starts exactly in the clicked cell, the second click restarts the motion cleanly, a close or a drag of either member ends it with no stale visual, frames are requested only while it runs, and with animation time 0 the end state shows on the first frame

#### Scenario: A member icon drags by the same zones

- Given the group (A focused, B, C) followed by a plain tab D and free strip space
- When the user drags B's icon over the center of the group's own tab and releases, then drags it over the right 25% of the group's own tab and releases, then drags C's icon over free strip space after D and releases
- Then the first release changes nothing, the second makes B a plain tab immediately after the group, and the third makes C a plain tab after D, with the group left as A alone presenting as A's plain tab

#### Scenario: A group tab keeps its state across a focus swap

- Given a group tab whose close affordance is hovered, then one with keyboard focus on the tab
- When the user clicks a member icon so the focused member changes, and in a variant presses Enter or Space on a focused member icon
- Then the hover reveal stays on the group tab and the close affordance now closes the new focused member; after the pointer click the keyboard focus is where a plain tab click leaves it (the terminal), so Backspace goes to the shell and closes no workspace; after Enter or Space the keyboard focus rests on the group tab

#### Scenario: New tabs open ungrouped and groups are not persisted

- Given a group (A, B) and a new workspace opened with `+`
- When the new tab appears, and later the app restarts with the same workspaces
- Then the new tab is a plain tab at the end of the strip, and after restart every tab is plain in opening order

### Requirement: Integrated Window Title Bar

The main window MUST NOT show an operating-system title bar on any platform: the header band of the workspace layout (38px wide layout, 34px compact) MUST be the title bar and MUST be present on every screen of the main window, including a live workspace, the starting and unavailable states, the Open workspace screen, and its startup, last-tab-close and `--picker` presentations. Primary-button press and drag on an empty area of the band, that is any part of the band not covered by a tab, group, `+` control, overflow trigger, wordmark, header icon action, member icon or caption button, MUST start moving the window with the operating system's window-move gesture, where the outer ring band of `Window Frame, Resize and Backdrop` (within 4px of the top and right edges, and the other ring areas) belongs to resize, not to window move, even though it lies in the free band; a double-click on such an area MUST toggle between maximized (zoomed on macOS) and restored; while the window is fullscreen the band MUST NOT move or zoom the window. Tab drags, group and member-icon drags, a press on any control, and a drag that started on a control and ends on empty band MUST NOT move the window. No other part of the window MUST move the window. The operating-system window title MUST remain `Made` although it is not drawn, so the task bar, window switcher and Mission Control keep naming the window. The 720×480 minimum inner size MUST be preserved with the title bar inside it, the window MUST keep resizing and moving across monitors and scale factors without changing the layout metrics, and the secondary start-up refusal window shown when Made cannot start is not part of this requirement and keeps its operating-system frame. Resize, shadow, corners and backdrop are owned by `Window Frame, Resize and Backdrop`; the per-platform controls by `macOS Traffic Lights` and `Windows and Linux Window Controls`.

#### Scenario: Empty band drags and double-click zooms

- Given the workspace screen with tabs, then the Open workspace screen, then a starting state, at 1280×800 and 720×480
- When the user drags an empty part of the band (left of the tabs on macOS, the flexible space between the tabs and the wordmark, the gap between the wordmark and the icons, and the band above and below the strip), and double-clicks it
- Then the window-move gesture starts in every screen and case, and the double-click toggles maximized or zoomed

#### Scenario: The outer ring band resizes instead of moving

- Given an unmaximized Windows or Linux window with free band space above or beside the tabs
- When the user presses 2px below the top edge in the free band and drags, and then presses 8px below it and drags
- Then the first starts a resize and no window move, and the second starts a window move

#### Scenario: Tabs and controls never move the window

- Given the workspace screen with a tab, a group icon, `+`, the wordmark, the Explorer toggle and, on Windows and Linux, the caption buttons
- When the user presses each and drags, drags a tab across empty band, and releases over empty band after starting on a control
- Then no window-move gesture starts in any case and a tab drag only reorders or groups

#### Scenario: Every screen has the band

- Given the Open workspace screen, the starting state and an unavailable-root workspace
- When each is rendered
- Then the band is present above the content in each, nothing in the card or content overlaps it, and on Windows and Linux the caption buttons are present

#### Scenario: The band is inert in fullscreen

- Given a fullscreen window
- When the user presses and drags, and double-clicks, an empty part of the band
- Then no window move starts and the window does not zoom or restore

#### Scenario: The window title stays Made

- Given the running window on each platform
- When the window title is read from the operating system
- Then it is `Made` and no tab or program title is mirrored into it

#### Scenario: Startup refusal window is untouched

- Given a launch that cannot start
- When the refusal window shows
- Then it keeps the operating-system frame, size and Close button it has today

### Requirement: macOS Traffic Lights

On macOS the main window MUST keep the native close, minimize and zoom buttons ("traffic lights") over a transparent title bar with the window content extending to the window's top edge and the system title text hidden. The three buttons MUST be vertically centered on the same horizontal center line as the workspace strip (the header band's center, 19px in the wide layout and 17px compact) and MUST keep that position after every resize, layout and fullscreen change. Outside native fullscreen the tab strip, and on screens without a strip the band's content, MUST start to the right of the buttons with at least 8px of clearance beyond the last button, instead of at the window gutter; the clearance MUST be derived from the buttons' measured extent at runtime, not from a fixed constant. In native fullscreen, where the system shows the buttons in its own overlay, the clearance MUST be dropped and the strip MUST start at the window gutter. The buttons MUST keep working: close requests the same window close as the native title bar did, minimize minimizes, zoom and a band double-click zoom the window. The Open workspace card MUST NOT overlap the buttons. The macOS HudWindow vibrancy behind the content MUST keep being applied and keep showing through the title-bar area.

#### Scenario: Traffic lights are centered on the strip

- Given the workspace screen on macOS at 1280×800 and 720×480
- When the window renders and the button positions are read
- Then the buttons' vertical center equals the strip's vertical center (19px and 17px from the window top), they are not clipped, and they keep that position after a resize and after leaving fullscreen

#### Scenario: The strip clears the buttons and drops the inset in fullscreen

- Given the workspace screen on macOS with tabs, windowed and then in native fullscreen
- When the strip lays out
- Then windowed, the first tab starts at least 8px to the right of the zoom button; in native fullscreen the first tab starts at the window gutter; and tab fitting and the overflow rules still keep every workspace reachable at 720×480 in both states

#### Scenario: Traffic lights act and vibrancy survives

- Given a macOS window with the native backdrop applied
- When the user presses close, minimize and zoom, double-clicks the empty band, and the window is inspected
- Then each acts as the native one, the band double-click zooms and restores, and the HudWindow vibrancy still shows behind the title-bar area with the status `macOS vibrancy` applied

#### Scenario: The Open workspace card clears the buttons

- Given the Open workspace screen on macOS at 720×480 and 1280×800
- When the screen lays out
- Then the card begins below the band and does not overlap the buttons

### Requirement: Windows and Linux Window Controls

On Windows and Linux the main window MUST draw its own caption buttons at the right end of the header band, on every screen of the main window, as VS Code does: Minimize, Maximize (shown as Restore while the window is maximized) and Close window, in that left-to-right order. The three buttons MUST be adjacent with no gaps, each as tall as the band (38px in the wide layout, 34px compact) and 46px wide (40px compact), flush to the top and right edges of the window's drawable area so that the Close window button's right edge is the window's right edge (the buttons paint their full fill there, but their interactive area excludes the outer 4px at the top and right, which belong to the resize ring of `Window Frame, Resize and Backdrop`, except while the window is maximized); the header icon actions MUST end 12px (8px compact) before Minimize. They are not header icon actions and do not use the radius-6 fills: at rest they paint no fill, hover paints a `BG_HOVER` fill over the whole button rectangle, and Close window hover paints an `ERROR` fill with its glyph in `BG_CLEAR_SOLID` so it stays readable. Each button MUST have a visible keyboard focus ring, a tooltip and an accessible name (`Minimize`, `Maximize` or `Restore`, and `Close window`) and an app-drawn glyph (the existing close glyph plus new minimize, maximize and restore glyphs), and Maximize and Restore MUST differ by glyph shape. Minimize MUST minimize the window, Maximize and Restore MUST toggle the maximized state, and Close window MUST request a window close through the same path as the operating system's close (the application shutdown path); none of them acts on a workspace. The buttons MUST be keyboard focus stops after the Explorer toggle in Tab order and MUST NOT appear on macOS or in fullscreen. Snapping the window by dragging the empty band to a screen edge and by the system shortcuts MUST keep working.

#### Scenario: The caption buttons are present and ordered

- Given the workspace screen on Windows and on Linux at 1280×800 and 720×480
- When the header lays out
- Then Minimize, Maximize and Close window are adjacent without gaps and as tall as the band, 46px wide (40px compact), the Close window button ends at the window's right edge, the icon group ends 12px (8px compact) before Minimize, tabs and the wordmark never overlap them, and no caption buttons appear on macOS

#### Scenario: The caption buttons act

- Given a normal window, then a maximized window
- When the user activates Maximize, Restore, Minimize and Close window by pointer
- Then the window maximizes with the glyph changing to Restore, restores with it changing back, minimizes, and Close window runs the normal shutdown, and no workspace is closed by Maximize or Minimize

#### Scenario: The caption buttons have names, focus and keyboard access

- Given a keyboard-only walkthrough after the Explorer toggle
- When focus moves onto each button and the user presses Enter or Space
- Then each shows a visible focus ring with the tooltip and accessible name `Minimize`, `Maximize` or `Restore`, `Close window`, and activates

#### Scenario: The caption buttons are flush to the corner and show hover fills

- Given an unmaximized window with the pointer 2px inside the top-right corner, then 6px below the top edge over Close window, then 6px below the top edge over Minimize, and a maximized window with the pointer at the top-right pixel of the drawable area
- When the user hovers and presses at each place
- Then at the first the resize cursor shows and the press starts the north-east resize with no button acting; at the second Close window shows the `ERROR` fill with a readable glyph and acts; at the third Minimize shows the `BG_HOVER` fill over its whole rectangle and acts; when maximized the corner pixel acts on Close window and no ring exists; and at rest no fill is painted

#### Scenario: The caption buttons are hidden in fullscreen

- Given a fullscreen window on Windows or Linux
- When the header renders
- Then no caption button is drawn and the icon group ends at the card right edge

### Requirement: Window Frame, Resize and Backdrop

With the system title bar removed, the main window MUST keep these behaviors on every platform. It MUST be resizable from all four edges and four corners down to the 720×480 minimum inner size: on macOS by the native resize edges; on Windows and Linux (X11 and Wayland) by an invisible resize ring inside the window, 6px wide on edges and 10×10px at corners, that shows the matching resize cursor on hover and starts the operating system's window resize on press; within 4px of the window's top and right edges, including the top-right corner, the ring MUST win over the caption buttons, and the caption buttons win everywhere else, so a press is never ambiguous; the north-east corner over the caption buttons is that 4px band (the ring's rectangles and the buttons' interactive rectangles do not overlap); while the window is maximized or fullscreen the ring MUST be inactive and the buttons reach the corner. The window MUST keep the system drop shadow and rounded corners where the platform provides them: on macOS from the system; on Windows from the system (rounded corners and shadow on Windows 11, shadow with square corners on Windows 10); on Linux the window is square and the app MUST paint a 1px `BORDER` outline around it while it is neither maximized nor fullscreen and no outline otherwise, with any shadow or corner rounding being whatever the compositor provides. The clear colors, translucency and glass of every platform MUST stay as they are. Snapping and window management by the operating system (edge snap, maximize by gesture, tiling) MUST keep working. The native backdrop MUST keep working exactly as before: macOS HudWindow vibrancy and Windows 11 Acrylic MUST still be applied at startup with the same status and fallback reasons, `MADE_NATIVE_BACKDROP=off` MUST still select the in-app glass, the translucent clear colors and conditional Explorer and Open workspace card glass MUST be unchanged, and the window MUST still be transparent where the platform allows it.

#### Scenario: Resizing works from every edge

- Given an unmaximized window on Windows and on Linux
- When the pointer hovers and presses on each edge and corner ring, and a window is dragged below 720×480
- Then each shows its resize cursor and starts the matching resize, the size stops at 720×480, and the ring does nothing while maximized or fullscreen; otherwise it wins within 4px of the top and right edges including the top-right corner, and yields to the caption buttons everywhere else

#### Scenario: Native resize on macOS

- Given a macOS window with the transparent title bar
- When the user resizes from each edge and corner and toggles zoom and native fullscreen
- Then it resizes natively down to 720×480 and the layout follows without clipping

#### Scenario: Shadow, corners and snapping survive

- Given the window on macOS, Windows 11, Windows 10 and Linux
- When it is floating, then maximized, then snapped to a screen edge
- Then the system shadow and rounded corners show on macOS and Windows 11, the shadow shows with square corners on Windows 10, the Linux window is square and paints a 1px `BORDER` outline while floating and none when maximized or fullscreen, with its clear colors unchanged, and snapping works on each

#### Scenario: Native backdrop survives the frame change

- Given each platform with its native backdrop available, then `MADE_NATIVE_BACKDROP=off`
- When the window opens
- Then macOS and Windows 11 report the same applied vibrancy or Acrylic status as before and show the material through the title-bar area, the off setting reports the same fallback reason with in-app glass, and Windows 10 and Linux use the in-app glass

## MODIFIED Requirements

### Requirement: Calm Editor Visual System

Made MUST use the implemented Calm Editor visual system for the native shell: dark layered surfaces, one calm mint-green accent, bundled Ubuntu-Light proportional and Hack monospace UI typography with bundled DejaVu Sans Mono and a bundled Iosevka symbols fallback for the terminal grid, a 4/8-point spacing rhythm, 8–10px card radii, 4px window gutters, 1px borders, and opaque preview, diagnostics, tooltip, toast, and other non-terminal reading surfaces, with the Open workspace card as the documented conditional-glass exception. The accent MUST be `ACCENT #8BD5A7`, with `ACCENT_HOVER #A3E3BA`, `ACCENT_PRESSED #72BF8E`, `ACCENT_TEXT #08140D`, `ACCENT_TINT #26352C`, `FOCUS #B8F0C9`; it applies to the wordmark `M`, primary accent actions, focus rings, busy spinners, the explorer splitter while dragging, the tab-strip insertion bar while a workspace tab is dragged, and the inside outline of the one tab that is the active group-drop target, but MUST NOT be used as any other workspace-tab outline; the drag-and-drop grouping feedback on a target tab uses its `ACCENT_TINT` fill with that outline and the drop preview. Motion in the workspace strip is limited to the close and session-dot crossfade, the drag ghost's lift, the group-drop preview's fade-in and the focus swap of a group tab, each of about 0.12 to 0.18s, none of them animates a tab width, and all of them are skipped when the interface's animation time is 0. The terminal cursor MUST use the neutral terminal foreground `#D7DDE7` rather than the accent; when the pane is focused and the terminal reports a blinking cursor style it MUST blink with a ~530 ms on/off phase, while a steady reported style or an unfocused pane MUST keep the cursor steady and visible. The no-native/fallback clear color MUST use `BG_CLEAR` alpha 215/255, while an actually applied native backdrop keeps `BG_CLEAR_NATIVE` alpha 135/255. Workspace tabs use opaque `BG_TAB_SELECTED #1B231F` and `BG_TAB_HOVER #151C18` fills over the translucent black `BG_TAB_IDLE`; only the selected tab paints a 1px inside stroke, including when that selected tab is hovered: the dark tab hue darkened by 12 at alpha 128, the same strength as the previous lighter step but not a light edge, and not `BORDER_CONTROL` or another contrasting gray. Inactive tabs paint no stroke at rest and no stroke on hover. That stroke is not `ACCENT`, `FOCUS`, or a selection cue. Card borders remain neutral and the tab close hover remains `ERROR`. The full-height explorer card/header MUST use the documented conditional glass: when a native backdrop was actually applied (macOS HudWindow vibrancy or Windows 11 Acrylic), they use `BG_CARD_GLASS_NATIVE` 24/255 and `BG_HEADER_GLASS_NATIVE` 32/255 so the native material reads through; when no native backdrop is applied (disabled, unsupported, or failed), they use the darker fallback `BG_CARD_GLASS` 188/255 and `BG_HEADER_GLASS` 194/255 for legibility without blur. Windows MUST use the same applied/fallback selection. The painted soft shadow and 1px top highlight remain. The terminal card fill MUST use `BG_TERMINAL_GLASS` alpha 160/255 over the `BG_TERMINAL` RGB (11/13/16) only while the terminal is on its primary screen (no alternate-screen TUI), and it MUST be the sole glass layer: the terminal body and terminal-owned path-line chrome MUST NOT paint another translucent fill. When the terminal is in alternate-screen mode (the VT `ALT_SCREEN` signal used by OpenCode, vim, and less), the terminal card fill, terminal-owned path-line chrome, and body MUST use fully opaque `BG_TERMINAL` 255/255 so TUI cells remain on an opaque surface. The optional session strip/header remains opaque `BG_HEADER`. Preview, diagnostics, tooltip, and toast remain opaque. The Open workspace card MUST use the same conditional glass as the explorer card: `BG_CARD_GLASS_NATIVE` 24/255 when a native backdrop was actually applied and the fallback `BG_CARD_GLASS` 188/255 otherwise, with the painted soft shadow and 1px top highlight; its text fields, folder and worktree rows, pills, notices and buttons keep their own opaque fills and the reading-surface contrast of `Reading-surface contrast`. The workspace header MUST float directly over the window clear or native backdrop with no persistent band fill, border, shadow, or top highlight; the wordmark, workspace tabs, icon actions and, on Windows and Linux, the caption buttons (which paint no fill at rest) are painted directly on that backdrop. The integrated title bar of `Integrated Window Title Bar` is that same header band and adds no fill, border, shadow, or highlight of its own, and the macOS traffic lights sit over it without one. A native macOS/Windows backdrop MAY layer behind the window only through the platform boundary; when unavailable, disabled, or unsupported, the in-app explorer glass MUST remain and the reason MUST be honest. Except for the documented primary-screen terminal glass and the Open workspace card glass, the UI MUST NOT introduce gradients or glows, multiple accents, accent-colored status, opacity on reading surfaces, or text below 10px. The no-webview runtime constraint is owned by the core Responsiveness and Lightness requirement.

#### Scenario: Calm Editor tokens and typography

- Given the running Made UI
- When its visual tokens are inspected
- Then the documented Calm Editor colors including the mint-green accent/focus tokens and the neutral terminal cursor, the fallback clear alpha 215/255 with native 135/255, the explorer card/header fallback glass alphas 188/255 and 194/255 with native tints 24/255 and 32/255 selected by the actual applied state, the `BG_TERMINAL_GLASS` 160/255 primary-screen terminal alpha with opaque `BG_TERMINAL` 255/255 in alternate-screen mode, the opaque dark green-gray `BG_TAB_SELECTED`/`BG_TAB_HOVER` tab fills, typography roles, spacing, radii, target sizes, and one-accent rule are used, semantic success/warning/error/status tones remain visually distinguishable and shape/text-backed, neutral card borders are unchanged, and preview, diagnostics, tooltip, and toast remain opaque while the Open workspace card follows its conditional glass

#### Scenario: Terminal cursor color and blink

- Given a focused terminal pane whose terminal reports a blinking cursor style, then a steady style, then a pane that loses focus, and then that same pane regaining focus
- When the cursor is rendered while idle, while the user types, and after focus is regained
- Then the cursor uses the neutral terminal foreground `#D7DDE7` rather than the mint accent; while focused with the reported blinking style it alternates about 530 ms on and off, resets to visible on input or focus gain, and schedules the next repaint at the phase boundary instead of repainting continuously; with a steady reported style or without focus it stays steady and visible; and the existing block, hollow block, underline, and bar shapes are unchanged

#### Scenario: Explorer glass and transparent header

- Given a workspace with the floating header and explorer visible
- When the UI is rendered
- Then the explorer card and explorer header use the native 24/255 and 32/255 tints when a native backdrop is applied and the fallback 188/255 and 194/255 fills otherwise, with the documented shadow and top highlight; the header controls float directly over the clear/native backdrop without a persistent band, the terminal follows the conditional `BG_TERMINAL_GLASS`/opaque `BG_TERMINAL` rule, and preview, diagnostics, tooltips, and toast remain opaque and readable, and the Open workspace card's text stays readable on its conditional glass, when alpha is ignored

#### Scenario: Conditional Explorer glass

- Given an actually applied native backdrop (macOS HudWindow or Windows 11 Acrylic), then `MADE_NATIVE_BACKDROP=off`, an unsupported compositor, or a failed request
- When the Explorer card and header render
- Then with the native backdrop applied they use `BG_CARD_GLASS_NATIVE` 24/255 and `BG_HEADER_GLASS_NATIVE` 32/255; otherwise they use `BG_CARD_GLASS` 188/255 and `BG_HEADER_GLASS` 194/255; the choice follows the actual applied status rather than the platform name, Windows uses the same selection, and the border, soft shadow, and 1px top highlight remain unchanged

#### Scenario: Explorer fallback glass readability

- Given no native backdrop (disabled, unsupported, or failed) and a bright desktop behind the translucent window
- When the Explorer card and header render
- Then they use the darker 188/255 and 194/255 fallback glass rather than the native 24/32 tints, primary and secondary Explorer text remain legible without blur, the fallback legibility check covers a bright composited desktop, and native glass text contrast is not claimed

#### Scenario: Conditional terminal glass

- Given a terminal on its primary screen, then a full-screen TUI that enters the alternate screen (for example OpenCode, vim, or less), then returns to the primary screen
- When the terminal surface is rendered
- Then while the primary screen is active the terminal card fill uses `BG_TERMINAL_GLASS` alpha 160/255 over the `BG_TERMINAL` RGB (11/13/16) and is the only glass layer: the terminal body and terminal-owned path-line chrome paint no second translucent fill; while the terminal reports the VT `ALT_SCREEN` mode, the terminal card fill, path-line chrome, and body use fully opaque `BG_TERMINAL` 255/255; the optional session strip/header remains opaque `BG_HEADER`; the surface follows that mode signal rather than title/content heuristics and returns to the single glass layer when the alternate screen exits; and preview, diagnostics, tooltip, and toast remain opaque while the Open workspace card follows its conditional glass

#### Scenario: Floating header controls

- Given a workspace header over the in-app clear or an applied native backdrop
- When the header is rendered at 1280×800 or 720×480
- Then no persistent band fill, border, shadow, or top highlight is painted behind the wordmark, tabs, or icon actions; the card content starts at 38/34 and the 26/24 strip is vertically centered in that header band with 6/5 above and below it; the header row (the Windows and Linux caption buttons excepted) spans the card left/right edges with no extra horizontal padding; the last right-side icon’s 26/24 target, selected/hover fill, and focus ring all end at the card right edge with no gutter overhang on macOS (on Windows and Linux they end 12px, 8px compact, before the caption buttons, which are flush to the window's top-right corner), and its 14px glyph remains centered with normal optical padding on both sides; and header controls (the Windows and Linux caption buttons excepted, which span the whole band) share one vertical center with square hit targets and vertically centered glyphs, with the macOS traffic lights on that same center line, and no band fill, border, shadow or highlight added for the title bar on any platform

#### Scenario: Native backdrop auto and fallback

- Given `MADE_NATIVE_BACKDROP=auto`, `off`, or an unsupported platform/compositor
- When the first UI frame requests or skips the native material
- Then the UI uses native clear alpha 135/255 and the native Explorer tints 24/255 and 32/255 only when an effect was actually applied; otherwise it uses the darker fallback clear alpha 215/255 and fallback Explorer glass 188/255 and 194/255 with `applied=false` and an honest reason; Windows uses the same applied/fallback selection; no native effect is claimed without runtime evidence

#### Scenario: Reading-surface contrast

- Given primary, secondary, tertiary, accent, status, focus, terminal, and control-boundary text and surfaces
- When contrast is measured against the documented pairs
- Then the documented ratios hold for opaque reading surfaces, the fallback Explorer glass is checked for legibility over a bright composited desktop, the native Explorer tints and primary-screen terminal glass are not claimed to meet a separate text-contrast ratio without evidence, decorative borders are not the sole control boundary, and native glass/blur contrast is not claimed without evidence

#### Scenario: Open workspace card glass

- Given the Open workspace screen at 1280×800 and 720×480, first with a native backdrop applied and then with native backdrop disabled or unavailable
- When the card renders over the window backdrop
- Then the card uses `BG_CARD_GLASS_NATIVE` 24/255 with the native backdrop and `BG_CARD_GLASS` 188/255 without it, with the soft shadow and 1px top highlight, the backdrop shows in the margins around the card, and the address bar, folder and worktree rows, pills, notices and launch buttons keep their opaque fills and remain legible

### Requirement: Minimal Workspace Layout

Made MUST present a terminal-first workspace in one native window: workspace tabs above the content area, a selected left surface that is either the terminal or the full-left read-only preview, and a full-height explorer in the right column. Persistent header icon actions MUST be icon-only buttons with tooltips and accessible labels: Open workspace (`+`), Explorer toggle, and the optional Sessions action when shown, joined on Windows and Linux by the three caption buttons of `Windows and Linux Window Controls`, which are icon-only with tooltips and accessible names as well; Made MUST NOT show a `Servidores SSH` header action, because SSH host management lives in the Open workspace screen under SSH-01. The Open workspace action MUST live in the workspace tab strip immediately after the last visible tab and before the overflow trigger, use an app-drawn `+` glyph, reserve its width in the tab-fitting budget, and remain reachable with the overflow trigger when tabs overflow. The app-drawn `+` MUST retain its tab-strip placement, MUST use the tooltip and accessible name `Open workspace`, and activating it MUST open the Open workspace screen directly with no menu, whether or not any integrated TUI is detected or any SSH server is saved; local and remote choices are offered by that screen (`Open Workspace Screen`). Existing confirmation semantics remain unchanged for local launches. The remaining right icon group MUST order Sessions (when shown), Explorer left-to-right, keeping Explorer rightmost among the header icon actions; on Windows and Linux the three caption buttons follow it after a 12px (8px compact) gap. The top header MUST NOT show text labels for those icon actions; the Made identity and workspace-tab labels remain text, and workspace tabs MUST retain a close affordance. The header controls MUST float directly over the window clear/native backdrop and, except the Windows and Linux caption buttons of `Windows and Linux Window Controls`, which span the whole band height, MUST share one vertical center and square hit targets, with vertically centered glyphs and the last icon’s glyph centered in its target. Workspace tabs MUST start at the window gutter/card left edge, except on macOS outside native fullscreen, where they start after the traffic-light clearance of `macOS Traffic Lights`. The header control row MUST span the window gutter to `width - gutter` with no extra horizontal padding (the Windows and Linux caption buttons excepted), so on macOS the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the explorer/terminal card right edge with no gutter overhang; on Windows and Linux that icon ends 12px (8px compact) before Minimize and the caption buttons end the row flush to the window's top-right corner. The 14px glyph MUST remain centered inside its target with normal optical padding on both sides, so its visible edge is inset from the card border. The wordmark MUST sit to the right of the tab strip immediately before the right icon group. The tab-fitting budget MUST reserve a 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark; with few tabs the visible flexible space between the last visible control and the wordmark is larger because the boundary is reserved, not measured from the last control. The wordmark-to-first-right-icon gap MUST be exactly 24px wide / 18px compact. The whole right cluster (including the caption buttons on Windows and Linux) MUST be reserved so tabs, `+`, and overflow never overlap it, and the wordmark MUST NOT paint a tab fill, hover fill, or selection treatment. The MADE wordmark MUST be the persistent About trigger. While a workspace is active, activating the wordmark by pointer or keyboard MUST open and close the About card; when no workspace is active, activation MUST NOT open or toggle the About card. The wordmark MUST keep its two-tone MADE brand identity, MUST show a pointer cursor over its target, MUST expose the tooltip and accessibility name `About`, or `About, update ready` while the update indicator is shown, MUST provide a target of at least 24×24, MUST show a visible keyboard focus ring, and MUST activate on Enter or Space. While an installed build has a verified update ready to install (REL-07), the wordmark MUST show one discreet app-drawn accent dot as its update indicator; the indicator MUST NOT add a text label, banner, pill, tab fill, hover fill or selection treatment, MUST NOT change the wordmark target, the documented gaps or the reserved right-cluster width, and MUST be absent in every other state. The indicator appears only on the header wordmark while a workspace is active; the picker wordmark (the brand-only MADE wordmark on the folder picker shown when no workspace is active) never shows it, and a ready update is indicated again once a workspace becomes active. The top workspace strip and workspace tabs MUST both be 26/24 high while session-map metrics remain unchanged. Header icon actions, optional session tabs, explorer rows and picker rows share one interaction system: hover uses a `BG_HOVER` filled rounded rect with radius 6 and no border; selection uses a `BG_SELECTED` filled rounded rect with no border or accent bar; inactive icons use reduced opacity that returns to full on hover or selection; the member icons of a group tab are the exception: their hover paints a rounded fill clear of every tab fill and never changes the icon's color or opacity (`Workspace Tab Groups`). The wordmark trigger is the deliberate exception: it paints no hover or selection fill and conveys focus with its focus ring. Workspace tabs use the dedicated selected/hover/idle-fill treatment and the OpenCode icon and session status dots defined by the Brand and Workspace Tabs requirement. Expanded explorer folders MUST be marked by a small app-drawn disclosure triangle and a brighter label only, with no border, accent side bar or extra expansion fill. Explorer rows MUST use 24px height, a 4px horizontal inset, 6px radius, a 16px icon slot inset 4px within the painted row fill (slot starts 8px from the row's left edge) and text starting 28px from the row's left edge, with depth adding 14px; files keep a quiet app-drawn bullet. Text and disclosure/bullet markers MUST be vertically centered on one optical center in the row. Selection and focus in the tree MUST be conveyed by the inset `BG_SELECTED` fill and `TEXT_PRIMARY` label only, with no focus outline around the row or the tree container. When the tree container receives keyboard focus with no row selected, the first visible row MUST become selected with that same fill and primary text, without opening a preview or changing pointer row activation. Every scroll area (explorer tree, picker list, preview, About) and the terminal scrollback bar MUST use hover-only floating overlay bars: no track or thumb at rest, a thumb-only fade over about 120–160 ms when the area is hovered, expansion on bar hover/drag with a faint track only then, fade-out on leave, zero allocated width and no layout shift, and no always-on track. Routine integration, shell-running, watcher, version, branch, revision and performance statuses MUST NOT consume persistent banners, pills, path/status rows or empty session strips; technical details belong in the About card's on-demand diagnostics detail. Update checking, downloading and check failures are routine statuses under this rule; the only persistent update cue is the wordmark update indicator, and update detail belongs in the About Updates section. Real shell/input, file/root and explicitly requested action errors MUST remain contextual and non-blocking. The explorer MUST occupy the full right content column with no preview below it, MUST be hideable/restorable through the header Explorer toggle, and MUST have a resizable width constrained to leave a usable left pane. Explorer width MUST be adjusted only by pointer-dragging its divider; the explorer header MUST NOT contain Wider, Narrower, Reload or Hide text actions and MUST NOT offer a routine manual refresh control. The left surface and the explorer card MUST be separated by a 4px pane gap in both layouts. At rest the divider MUST NOT paint a persistent line or grip; hover or drag MAY fade in only a small filled, fully rounded 2×32 capsule centered in that gap, using muted `BORDER_CONTROL` (and `ACCENT` at restrained opacity while dragging), with no full-height line and no boxed grip, while retaining a comfortable pointer hit area, with a fade-out on leave. Hiding it MUST give the left surface the reclaimed width without killing the shell, resetting the root or losing tree/preview state; restoring MUST reconcile changes that occurred while hidden. Width and visibility need only be retained for that live workspace, not across app restart. Keyboard reachability, accessible names, visible focus, target sizing and the pointer-only divider exception are owned by the Keyboard Focus and Accessibility requirement; the wordmark trigger behavior is owned here; essential controls MUST NOT clip or introduce noisy default technical chrome.

#### Scenario: Quiet shell workspace

- Given a newly opened folder and no running OpenCode
- When the default workspace is displayed
- Then a usable terminal and full-height right explorer appear without an empty preview, empty session strip, degraded/waiting banner, technical status bar or routine status pills; the header controls float over the clear/native backdrop without a persistent band and show only icon-only Open workspace (`+`) and Explorer actions, plus on Windows and Linux the three caption buttons, with accessible labels and no `Servidores SSH` action, no Diagnostics icon, and the MADE wordmark as the About trigger; and the explorer header shows no text action buttons

#### Scenario: Icon-only header controls

- Given a live workspace at 1280×800 or 720×480
- When the user inspects or keyboard-navigates the top header
- Then Open workspace (`+`), Explorer toggle and the visible optional Sessions action, with the Windows and Linux caption buttons, are icon-only with matching tooltips and accessible labels; the MADE brand text remains as the About trigger with the matching tooltip and accessibility name `About`; no persistent action text labels are rendered; workspace tabs retain their close affordance; and every one of these actions is reachable and visibly focused by keyboard

#### Scenario: Header placement and order

- Given a live workspace at 1280×800 or 720×480, with tabs that fit and a case that overflows
- When the header lays out
- Then workspace tabs start at the window gutter/card left edge (after the traffic-light clearance on macOS outside native fullscreen), the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the card right edge (`width - gutter`) with no gutter overhang on macOS (on Windows and Linux that icon ends 12px, 8px compact, before the caption buttons, which are flush to the window's top-right corner) and the 14px glyph centered inside the target with normal optical padding, the header row (caption buttons excepted) has no extra horizontal padding, the top strip and tabs are 26/24 high with the card top at 38/34 and the strip vertically centered in that header band with 6/5 above and below it, the tab-fitting budget reserves the documented 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark (the visible space after the last visible control may be larger), the wordmark-to-first-icon gap is exactly 24px wide / 18px compact, the whole right cluster is reserved so tabs/plus/overflow never overlap it, the app-drawn `+` Open workspace action follows the last visible tab and precedes the overflow trigger, the overflow trigger and `+` both remain reachable, the right icon group orders Sessions (when available), Explorer with Explorer rightmost among the header icon actions and, on Windows and Linux, ending 12px (8px compact) before the caption buttons, and no `Servidores SSH` action and no Diagnostics icon while retaining tooltips, accessible names, minimum targets, and keyboard focus, and the MADE wordmark stays immediately before that group with a target of at least 24×24 and the `About` tooltip and accessibility name

#### Scenario: Wordmark About trigger

- Given a live workspace at 1280×800 or 720×480, then the shell with no active workspace
- When the user activates the MADE wordmark by pointer, then by keyboard focus plus Enter, then by keyboard focus plus Space, then without an active workspace
- Then each activation while a workspace is active opens and closes the About card between closed and open, and activation without an active workspace does not open or close the card

#### Scenario: Unified hover and selection states

- Given header icon actions, the MADE wordmark About trigger, optional session tabs, workspace tabs, explorer rows, and picker rows
- When each is hovered, selected, focused, or at rest
- Then header icons, session tabs, explorer rows, and picker rows paint their documented borderless radius-6 `BG_HOVER` hover and `BG_SELECTED` selection fills; the MADE wordmark paints no `BG_HOVER`, `BG_SELECTED`, `BG_TAB_HOVER`, or `BG_TAB_SELECTED` fill and conveys keyboard focus with its visible focus ring; workspace tabs use the translucent idle fill and opaque `BG_TAB_HOVER` hover fill with no stroke, and the opaque `BG_TAB_SELECTED` fill with the faint 1px inside stroke; selected icon toggles paint no border or accent bar; tree and picker selection paint no focus outline; inactive tabs/icons use the reduced-opacity treatment; and focus rings, tooltips, accessible names, and minimum targets remain intact on every control except the deliberate tree/picker row exception

#### Scenario: Explorer folder and row presentation

- Given expanded and collapsed folders, files, hover, selection, and keyboard focus in the explorer tree
- When the tree renders
- Then expanded folders use a brighter label, rows use 24px height, a 4px horizontal inset, 6px radius, a 16px icon slot inset 4px within the painted row fill (slot starts 8px from the row's left edge) and text 28px from the row's left edge with 14px per depth, explorer entry icons are owned by the realized `specs/explorer-file-icons.md` specification, which is authoritative for their resolution and rendering, and replace the former app-drawn file bullet and folder disclosure triangle in that 16px slot, entry icons and labels share one vertical optical center, selection/focus uses only the inset `BG_SELECTED` fill plus `TEXT_PRIMARY` text, keyboard focus with no selection selects the first visible row without opening a preview, and no border, focus outline, accent side bar or extra expansion fill is painted

#### Scenario: Hover-only fading scrollbars

- Given overflowing explorer, picker, preview, diagnostics and terminal scroll content
- When the area is at rest, hovered, or its bar is hovered or dragged
- Then no track or thumb is painted at rest, the floating overlay bar fades in over about 120–160 ms as a thumb when the area is hovered, expands and strengthens on bar hover/drag with a faint track only then, fades out on leave, allocates zero width, and never shifts layout

#### Scenario: Explorer hide and restore

- Given an expanded tree and a running shell, with or without an open preview
- When the user activates the header Explorer toggle to hide, files change on disk, and the user activates it again to restore
- Then the left surface reclaims/releases its width, shell and preview state survive, the restored tree reflects current files while preserving valid expansion/selection, and the toggle remains reachable and focused by keyboard

#### Scenario: Explorer resize and compact layout

- Given either a 1280×800 or 720×480 window
- When the user pointer-drags the explorer divider or navigates the rest of the layout by keyboard
- Then its full-height width changes within usable bounds, the divider is invisible at rest and fades in a small capsule on hover or drag, the active left surface reflows without terminal corruption, no Wider/Narrower/Reload/Hide text action is present, essential controls have visible focus and do not clip, and the pointer-only divider is not a keyboard stop

#### Scenario: Explorer header action removal

- Given a visible explorer header
- When the user inspects or navigates it by pointer or keyboard
- Then no Wider, Narrower, Reload or Hide text action is present, and no routine manual refresh control is offered for normal live updates

#### Scenario: Hover-only explorer divider

- Given a visible explorer at rest
- When the divider is not hovered or dragged
- Then no vertical divider line or grip is painted; when hovered or dragged, a small capsule fades in within the 4px pane gap while the pointer hit area remains usable, and a mere hover does not change the stored per-workspace width

#### Scenario: Explorer splitter fade

- Given a visible explorer splitter with its 6px pointer hit area centered on the 4px pane gap
- When the pointer hovers, starts dragging, releases, or leaves
- Then the splitter paints nothing at rest, fades in over about 140 ms to a discreet filled, fully rounded 2×32 capsule inside the pane gap, touching neither card, using muted `BORDER_CONTROL` at partial opacity on hover, uses the green `ACCENT` at a restrained opacity while dragging, fades out on leave, keeps the resize cursor and “Drag to resize explorer” tooltip, remains pointer-only (not a keyboard stop), and never paints a bright permanent line

#### Scenario: No manual refresh control

- Given a visible explorer while files change on disk
- When the user looks for refresh actions
- Then no routine manual Reload control exists and creates, deletes and renames still appear automatically through the watcher

#### Scenario: Quiet integration chrome

- Given OpenCode is absent, inactive, disconnected, degraded, or has exited normally
- When the workspace chrome is inspected
- Then no routine degraded/waiting/unsupported banner or status pill is shown, and integration detail remains available only through the About card's on-demand diagnostics detail

#### Scenario: Open workspace replaces the plus menu and SSH header action

- Given a shell-only workspace and then a workspace with Sessions available at both responsive sizes, with tab overflow, no local OpenCode installed and saved SSH servers
- When the header is inspected and `+` is activated by pointer and keyboard
- Then no `Servidores SSH` header action is present, Explorer stays rightmost among the header icon actions, `+` keeps its tab-strip placement with the tooltip and accessible name `Open workspace` and opens the Open workspace screen directly with no menu, local and SSH choices are reachable from that screen, the right cluster is reserved in the fitting budget, and no routine technical banner or empty session strip is added

#### Scenario: Update-ready indicator

- Given an installed build at 1280×800 and 720×480, first with no update ready, then while an update is checking or downloading, then with a verified update ready, with tabs that fit and a case that overflows
- When the header lays out and the user hovers and keyboard-focuses the MADE wordmark
- Then no indicator is shown until the update is ready; once ready, one discreet accent dot appears on the wordmark with no text label, banner, pill or fill, the wordmark target, gaps, reserved right-cluster width and tab fitting are unchanged, and the tooltip and accessibility name read `About, update ready`; with no active workspace the picker wordmark shows no indicator, and reopening a workspace shows it again; a non-installed build never shows the indicator

### Requirement: Brand and Workspace Tabs

Made MUST present editor-like workspace tabs starting at the window gutter/card left edge (after the traffic-light clearance on macOS outside native fullscreen), with the shell labels and full-path tooltips defined below and a reachable close affordance; an OpenCode-active tab MUST instead use the OpenCode program label and path-free tooltip defined below. An open Grok Build tab is not required to use that shell label or full-path tooltip; its label and tooltip are owned by `specs/grok-session-follow.md`. A tab where Claude Code is present is likewise not required to use them; its label and tooltip are owned by `specs/claude-code-session-follow.md`. Every workspace tab MUST begin with a 16px leading icon slot at the 10px left inset. An OpenCode-active tab MUST paint the vendored 16px `opencode.svg` in its shipped colors in that slot, while every other workspace tab—including a plain shell tab with no OpenCode integration—MUST paint the existing app-drawn terminal glyph centered in the same slot, colored like the tab label: `TEXT_PRIMARY` when the tab is active or hovered and the inactive tab text otherwise. A Grok Build tab is not required to paint that glyph; its leading icon is owned by `specs/grok-session-follow.md`. A Claude Code tab is likewise not required to paint it; its leading icon is owned by `specs/claude-code-session-follow.md`. The label MUST start after the icon slot, and that slot MUST always be reserved in the label-width budget so the icon alone never changes tab width. The header row, the Windows and Linux caption buttons excepted, MUST span the card left/right edges with no extra horizontal padding. The last right-side icon’s 26/24 target, selected/hover fill, and focus ring MUST all end at the card right edge with no gutter overhang on macOS (on Windows and Linux that icon ends 12px, 8px compact, before the caption buttons, which are flush to the window's top-right corner); the 14px glyph MUST remain centered inside its target with normal optical padding on both sides. The two-tone monospace `MADE` wordmark with its accent `M` and its `About` trigger identity MUST sit to the right of the tab strip, immediately before the right icon group, with a reserved 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark (the visible flexible space after the last visible control is larger when few tabs are shown), the same exact 24px wide / 18px compact gap from the wordmark to the first right icon, and no divider. The wordmark MUST NOT look like a tab and MUST NOT paint a fill, hover, or selection treatment. It MUST be the persistent About trigger defined by the Minimal Workspace Layout requirement, which opens the About card and its on-demand diagnostics detail, with the `About` tooltip and accessibility name, a pointer cursor, a target of at least 24×24, a visible keyboard focus ring, and Enter/Space activation. The top workspace strip and workspace tabs MUST both be 26/24 high; the session-map strip/tabs keep their previous 36/34 and 28/26 metrics unless they directly depend on the reduced top height. Workspace tabs MUST be modestly wider than the previous layout so longer labels stay usable: the base tab width MUST clamp to 84–230px in compact layout and 96–280px in normal layout. A fixed 12px text-growth allowance MUST be included beyond the reserved slots, keeping an OpenCode tab's usable label area about 12px wider than the previous layout at the same label length. The 16px leading icon slot with its 6px gap, a fixed 14px right-edge allowance, and the close slot MUST be reserved in the label layout; that allowance keeps the label clear of the corner session-dot/close treatment. The session-dot row MAY add up to 31px beyond the base width when needed, giving final maxima of 261px compact and 311px normal with 8 dots; that added width MUST keep the label area unchanged, MUST keep the label from overlapping the dots, and MUST NOT animate. The OpenCode icon MUST NOT add width when it appears or disappears; any width growth comes only from the session-dot row. The selected workspace tab MUST use the opaque `BG_TAB_SELECTED #1B231F` dark green-gray fill with a `TEXT_PRIMARY` 13.0px label, the faint 1px inside stroke, and no underline, dot/hollow marker, accent bar, or width animation. Selection MUST also carry a subtle non-color cue: the selected label is set at 13.0px versus 12.5px for inactive tabs, vertically centered, with tab width and layout unchanged and no animation; the selected fill is also a luminance step above the idle/hover fills. Inactive workspace tabs MUST use the translucent black `BG_TAB_IDLE` fill, no stroke, and secondary text at reduced opacity. Hovering an inactive workspace tab MUST replace the idle fill with the slightly darker opaque `BG_TAB_HOVER #151C18` fill, paint no stroke, and restore the label to full-opacity `TEXT_PRIMARY`; a selected tab keeps `BG_TAB_SELECTED` and the faint inside stroke on hover. The tab close affordance MUST keep its 24×24 hit area and keyboard focusability reserved at all times. That target MUST remain centered at the tab's right edge, and its `×` glyph MUST be hidden at rest—including on the selected tab—and MUST appear only while the tab is pointer-hovered, the close affordance is pointer-hovered, or the tab or close action has keyboard focus. The handoff between the session dots and the `×` MUST be a smooth crossfade of about 0.15s with quadratic ease-out, not an instant swap: while the close glyph is becoming visible, all session status dots MUST fade out with `(1 - reveal)` opacity and the `×` MUST fade in with `reveal` opacity, so mid-transition both may be partially visible; when fully hovered or focused only the `×` remains at the right corner, and leaving MUST reverse the crossfade smoothly. At rest, the session dots MUST be fully visible when the workspace has open sessions and the `×` MUST be hidden. The close affordance and the crossfade MUST paint no background fill. Hovering only the close icon MUST turn the visible glyph `ERROR` and MUST also apply the whole tab's hover fill and label treatment without changing tab width, label truncation, or layout. Direct close hover MUST still show the close tooltip `Close workspace` instead of the tab's tooltip. The glyph MUST use the fixed documented size with no scale or width animation. When OpenCode is active in that workspace, the tab MUST paint the vendored `opencode.svg` icon in its leading icon slot before its label at 16px in its shipped colors with no tint and a 6px gap to the label. OpenCode is active when its integration is connected in that workspace—either a directly launched OpenCode TUI or a shell tab where the user ran `opencode` manually—or when the tab was launched directly as the OpenCode TUI and its PTY child is still running. The icon MUST be absent only when the integration is disconnected and no directly launched OpenCode TUI's PTY child remains running; it MUST be absent on shell tabs with neither a connected OpenCode integration nor a running directly launched TUI child, while a shell tab where the user ran `opencode` manually remains OpenCode-active while that integration is connected; a tab without the OpenCode icon MUST paint the app-drawn terminal glyph in its leading icon slot, except a Grok Build or Claude Code tab, whose leading icon is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively. When OpenCode is active in that workspace, the tab label MUST be the OpenCode program label instead of the shell label, and it MUST revert to the shell label when the workspace stops being OpenCode-active, except an open Grok Build or Claude Code tab, whose label is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively; non-OpenCode tabs MUST keep shell labels, except an open Grok Build or Claude Code tab, whose label is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively. An OpenCode-active tab's tooltip MUST omit the workspace path: it MUST show the full session title when the label shows one, followed by ` — ` and the session summary when the workspace has open sessions, and with neither it MUST show no parent tooltip. Hovering its close affordance MUST still show `Close workspace`, and non-OpenCode tabs MUST keep the full-path tooltip, except an open Grok Build or Claude Code tab, whose tooltip is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively. The OpenCode tab's accessible name MUST be `OpenCode`, then ` — ` and the session title when the label shows one, then ` — ` and the summary when present, for example `OpenCode — Fix login flow — Sessions: 2 running, 1 needs attention, 1 idle`. When OpenCode is active in that workspace and the workspace has open sessions, the tab MUST paint one 4px diameter (2px radius) status dot per open session in `SessionMap` row order, with 3px gaps, right-aligned so the last dot is centered at `tab.right() - 10`, and vertically centered. At most 8 dots MAY be shown; sessions beyond 8 MUST remain in the tooltip and accessibility count summary but MUST NOT get a visual marker. Each dot MUST reflect its own session state: busy uses `ACCENT` and MUST gently pulse via opacity only, about a 1.8s period with opacity between roughly 0.35 and 1.0, without movement or size change; attention uses static `WARNING`; idle or stopped uses static neutral `TEXT_TERTIARY`. Within one session, attention takes precedence over busy; attention is per session and MUST NOT suppress another session's busy dot. The dots MUST NOT convey status by color alone: the tab tooltip and accessible name MUST summarize all sessions, including sessions beyond the 8 visible dots, for example `Sessions: 2 running, 1 needs attention, 1 idle`, omitting zero categories. The session-dot row is a state-driven operational indicator separate from selection: it MUST NOT act as, or add, a selection underline, selection dot or hollow marker, accent bar, or width animation, and MUST NOT alter the selected tab's documented fill, stroke, or 13.0px label. Workspace tabs MUST remain visually distinct from optional OpenCode session tabs and MUST NOT animate their width. When tabs do not fit, a labeled, keyboard-reachable overflow list MUST expose every workspace, in strip order, including every non-focused member of a group, with each row selectable and closable and the members of one group listed consecutively and indented; labels MUST truncate with an ellipsis and retain full-value tooltips. The strip is a sequence of tabs, each either one workspace or a group of workspaces (`Workspace Tab Groups`), and the user may reorder them (`Workspace Tab Reordering`); a group tab presents its focused member with every rule of this requirement applying to that member exactly as to a plain tab.

Workspace tab labels are defined here and are authoritative for every tab label rule of the live contract. A shell (terminal) tab, local or SSH, MUST be labeled with the shell label: the basename of the shell's current directory, following each validated cwd report (an SSH tab uses the remote shell's cwd; the filesystem root is shown as `/`), with the full path in its tooltip. A tab whose OpenCode, Claude Code or Grok Build presentation applies under its own requirement MUST be labeled with that program's program label: the active session's title (OpenCode: the active or focused session's title; Claude Code: the hook-derived sanitized session title of its most recent live owned session; Grok Build: the session title or summary when the inventory exposes one), or the catalog label `OpenCode`, `Claude Code` or `Grok Build` when there is no session or no title. Every label MUST be sanitized (control characters and newlines replaced with spaces, bidirectional and format control characters removed), bounded to at most 120 characters before layout, and ellipsized to fit the tab; the tooltip MUST carry the full sanitized value. A program tab's accessible name MUST be its catalog label, then ` — ` and the session title when the label shows one, then ` — ` and the status summary when present. The leading program icon, status dots, close behavior and presentation precedence are unchanged by these label rules.

Every tab bound to an SSH server MUST show a host badge: the app-drawn server glyph, the same shape as the SSH host icon of the Open workspace host bar, about 8–10px, overlaid at the bottom-right of the tab's 16px leading icon slot over whatever program or terminal icon is there, with a cutout ring in the tab's current fill so it stays legible on any icon and in every tab state. The badge MUST NOT change the tab width or the label area. Local tabs MUST show no badge. While the tab's SSH transport is disconnected, reconnecting or failed, the badge MUST use the host bar's state shape language for that state, so the state differs by shape and not only by color. The tooltip of an SSH tab MUST begin with the line `SSH: <server display name> (<[user@]host[:port]>)`, followed by that tab's existing tooltip content (the full remote path for a shell tab, the program tooltip otherwise), and its accessible name MUST include `on SSH host <server display name>`. Wherever another requirement of the live contract says a tab uses the exact `OpenCode`, `Grok Build` or `Claude Code` label, a folder label or folder name, or the server-name label, that label MUST be read as the program label or the shell label defined here.

#### Scenario: MADE wordmark identity

- Given the running UI
- When the header brand is inspected or activated by pointer or keyboard
- Then workspace tabs start at the window gutter/card left edge (after the traffic-light clearance on macOS outside native fullscreen), the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the card right edge on macOS (before the caption buttons, 12px or 8px compact, on Windows and Linux) with the 14px glyph centered inside the target with normal optical padding, the top strip and tabs are 26/24 high and vertically centered in the 38/34 header band with 6/5 above and below, and `MADE` is a cached two-tone monospace wordmark with accent `M`, primary `ADE`, the documented tracking and mint accent, the `About` tooltip and accessibility name, a pointer cursor, a target of at least 24×24, a visible keyboard focus ring, Enter/Space activation that opens the About card, a reserved 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark (visible space after the last visible control may be larger), an exact 24px wide / 18px compact wordmark-to-first-icon gap, no divider, no tab fill/hover/selection, and no `BG_HOVER`, `BG_SELECTED`, `BG_TAB_HOVER`, or `BG_TAB_SELECTED` fill

#### Scenario: Workspace tab presentation

- Given two or more open workspaces, including an OpenCode-active workspace and a shell workspace with no OpenCode integration
- When the tab strip is displayed
- Then the shell tab shows the app-drawn terminal glyph centered in its 16px leading icon slot at the 10px left inset, colored like its label, except a Grok Build or Claude Code tab, whose leading icon is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively, plus its shell label starting after that slot and full-path tooltip, except an open Grok Build or Claude Code tab, whose label and tooltip are owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively, plus its close affordance, while the OpenCode-active tab shows the vendored 16px OpenCode icon in its shipped colors in the same leading icon slot with a 6px gap before its label, and the OpenCode program label starting after the icon slot, a path-free tooltip (the full session title when shown, then the session summary, or no parent tooltip when it has neither), and its close affordance, while that shell tab shows no OpenCode icon; both tabs always reserve the icon slot in the label-width budget; tabs keep base widths of 84–230px compact and 96–280px normal with the fixed 12px text-growth allowance plus the reserved icon, fixed 14px right-edge allowance, and close slots accounted for, so an OpenCode tab's usable label area is about 12px wider at the same label length; a session-dot row MAY add up to 31px beyond the base to final maxima of 261px compact and 311px normal for 8 dots, keeping the label area unchanged and clear of the dots without animation, and the icon alone does not change tab width; the selected tab uses the opaque dark green-gray `BG_TAB_SELECTED` fill, a `TEXT_PRIMARY` 13.0px label, the faint 1px inside stroke, and no underline, dot/hollow marker, accent bar, or width animation; inactive tabs use the translucent black `BG_TAB_IDLE` fill, no stroke, secondary text at 12.5px and reduced opacity; and session tabs are not presented as workspace tabs

#### Scenario: Workspace tab OpenCode icon presence

- Given a workspace launched directly as the OpenCode TUI whose integration disconnects while its PTY child still runs, then that child exiting; and a shell workspace where the user runs `opencode` manually, then that integration disconnecting
- When the workspace tab strip is displayed after each change
- Then the icon remains while the directly launched TUI's PTY child still runs even if its integration is disconnected, and appears when the shell's OpenCode integration is connected; it disappears only when the integration is disconnected and no directly launched TUI's PTY child remains running, including on shell tabs with no OpenCode integration; it is the vendored 16px OpenCode icon in its shipped colors with a 6px gap to the label; while the icon is present the tab label is the OpenCode program label, starts after the leading icon slot, and its tooltip omits the workspace path, and when the icon disappears the tab paints the app-drawn terminal glyph in the same leading slot, except a Grok Build or Claude Code tab, whose leading icon is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively, and the label reverts to the shell label with the full-path tooltip, except an open Grok Build or Claude Code tab, whose label and tooltip are owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively; and the icon's appearance adds no width beyond its reserved slot

#### Scenario: Workspace tab OpenCode activity

- Given a workspace whose OpenCode sessions are, in row order, busy, attention, idle, and busy, then a workspace with nine busy sessions, then a workspace with no sessions
- When the workspace tab is displayed
- Then with sessions present the tab paints one 4px diameter (2px radius) dot per session in that row order with 3px gaps, right-aligned so the last dot is centered at `tab.right() - 10` and vertically centered: the busy dots use `ACCENT` and gently pulse via opacity only over about a 1.8s period between roughly 0.35 and 1.0 with no movement or size change, the attention dot uses static `WARNING`, and the idle dot uses static `TEXT_TERTIARY`; attention takes precedence within its own session but does not suppress the other busy dots; the tooltip is `Sessions: 2 running, 1 needs attention, 1 idle` and the accessible name is `OpenCode — Sessions: 2 running, 1 needs attention, 1 idle`; with nine sessions only 8 dots are painted, the ninth session gets no visual marker, the tooltip is `Sessions: 9 running`, the accessible name is `OpenCode — Sessions: 9 running`, and at most 31px of dot-row width is added; with no sessions no dots are painted, no summary is added, no parent tooltip is shown, and the accessible name is `OpenCode`; status is not conveyed by color alone, the tab width does not animate, and the session-dot row neither replaces nor adds a selection underline, selection dot or hollow marker, accent bar, or width animation

#### Scenario: Workspace tab hover and close

- Given selected and inactive workspace tabs with their close affordances
- When an inactive tab or only its close icon is hovered
- Then an inactive tab switches to the opaque `BG_TAB_HOVER` fill, paints no stroke, and shows a full-opacity primary label; a selected tab keeps `BG_TAB_SELECTED` and the faint inside stroke; the hidden-at-rest close glyph appears while the tab is hovered or the close affordance is hovered through a smooth crossfade of about 0.15s with quadratic ease-out in which all session status dots at the right corner fade out with `(1 - reveal)` opacity while the `×` fades in with `reveal` opacity, so both may be partially visible mid-transition before only the `×` remains, paints no background, and, when hovered directly, turns only the glyph `ERROR` while the parent tab also shows its hover fill and primary label, the close tooltip replaces the tab tooltip, including the OpenCode session summary, the tab width/label layout stays unchanged, and leaving reverses the crossfade smoothly

#### Scenario: Workspace tab close visibility

- Given selected and inactive workspace tabs with their 24×24 close affordances, first with OpenCode session dots and then without any
- When the tabs are at rest, then pointer-hovered, then keyboard-focused on the tab or close
- Then the `×` glyph is absent at rest on both inactive and selected tabs, and, when the workspace has open sessions, all session dots are painted right-aligned at the right corner; on tab hover, close hover, or keyboard focus the `×` fades in over about 0.15s with quadratic ease-out while all session status dots fade out with `(1 - reveal)` opacity over the same transition, so both may be partially visible mid-transition and only the `×` is painted once fully hovered or focused; leaving the tab or close reverses the crossfade smoothly; the `×` keeps its 24×24 keyboard-reachable target and focus ring centered at the right edge, and no background is painted; the glyph uses the `ERROR` tone only on direct close hover, never scales, and the crossfade changes neither tab width nor label layout

#### Scenario: Workspace tab overflow and close

- Given enough workspace tabs to exceed the available width at 1280×800 or 720×480
- When the header lays out
- Then a labeled keyboard-reachable overflow list exposes every workspace including non-focused group members in strip order, the slot of the active workspace remains visible, no tab or close affordance is clipped, and closing still targets only its workspace

#### Scenario: Shell tab follows cd

- Given a local shell tab started in `/work/made` and an SSH tab on server `prod` started in `/srv/app`
- When the user runs `cd crates/made-app` locally, `cd /var/log` remotely, then `cd /` locally
- Then the local tab label becomes `made-app` with tooltip `/work/made/crates/made-app`, the SSH tab label becomes `log` with a tooltip whose first line is the `SSH: prod (…)` host line followed by `/var/log`, the local label then becomes `/`, and no other tab changes

#### Scenario: TUI tab shows the session title, then falls back

- Given an OpenCode tab whose active session is titled `Fix login flow`, a Claude Code tab whose owned session's hook title is `Refactor tabs`, and a Grok Build tab whose inventory exposes no title
- When the tabs render, and later the OpenCode session closes with no other session and the Claude Code session ends while the program keeps running
- Then the labels are `Fix login flow`, `Refactor tabs` and `Grok Build` with their program icons, dots and close behavior unchanged, tooltips carrying the full titles and accessible names such as `OpenCode — Fix login flow — Sessions: 1 running`; afterwards the labels fall back to `OpenCode` and `Claude Code`

#### Scenario: Long titles ellipsize within the new maxima

- Given a tab whose session title is 300 characters with a newline and a bidirectional control character, at 1280×800 and 720×480, with and without 8 session dots
- When the tab strip lays out
- Then the title is sanitized and bounded before layout, the base width never exceeds 280px normal and 230px compact (311px and 261px with 8 dots), minima stay 96px and 84px, the label ellipsizes without overlapping the dots or close target, and the tooltip shows the full sanitized title

#### Scenario: SSH tabs show a host badge

- Given SSH tabs on server `prod` (`deploy@prod.example.org:2222`): a shell tab in `/srv/app`, an OpenCode tab, a Grok Build tab and a Claude Code tab, at 1280×800 and 720×480, selected, hovered and idle
- When the tab strip renders and each tab is inspected by pointer and accessibility metadata
- Then each tab shows the app-drawn server badge, about 8–10px, at the bottom-right of its 16px leading icon slot with a cutout ring in the tab fill, legible over the terminal glyph and each program mark; tab widths and label areas equal those of the same tabs without a badge; each tooltip starts with `SSH: prod (deploy@prod.example.org:2222)` followed by its existing content (for the shell tab, `/srv/app`); and each accessible name includes `on SSH host prod`

#### Scenario: Local tabs show no host badge

- Given local shell, OpenCode, Grok Build and Claude Code tabs beside an SSH tab
- When the tab strip renders
- Then no local tab shows a host badge, no local tooltip has an `SSH:` line, and no local accessible name mentions an SSH host

#### Scenario: Disconnected SSH tab badge changes shape

- Given an SSH tab whose transport is connected, then disconnected, then reconnecting, then failed
- When the tab strip is inspected without color after each change
- Then the badge shows the host bar's connected, disconnected, reconnecting and failed state shapes in turn, each distinguishable by shape alone, while the tab width, label area, program icon and dots stay as their own rules define

### Requirement: Keyboard Focus and Accessibility

Made MUST make every persistent interactive control keyboard reachable with a visible focus state, never relying on fill change alone. Icon-only actions MUST expose matching tooltip and accessibility-name metadata; the MADE wordmark About trigger MUST expose the matching tooltip and accessibility name `About`, or `About, update ready` while the update indicator is shown, show a visible focus ring, and open or close the About card on Enter or Space while a workspace is active. Workspace and optional session tabs MUST support keyboard entry, Left/Right movement, and Enter/Space activation; each group member icon of a group tab, and on Windows and Linux each caption button after the Explorer toggle, MUST be a keyboard focus stop with a visible focus ring, a minimum 24×24 target (a member icon is 24px high and may narrow to 18px wide under space pressure) and an accessible name, and the Menu key or Shift+F10 on a focused grouped tab or member icon MUST open its context menu with `Remove from group` and `Ungroup`; reordering and grouping tabs by drag are pointer-only like the explorer divider, and the keyboard path to every workspace, to removing a member and to ungrouping is the tab strip with its icons, the overflow list and that context menu; the terminal MUST remain one focus stop; the explorer tree, preview actions/return, picker, and the About card's diagnostics detail MUST remain keyboard operable. Focusing the tree before any row is selected MUST select the first visible row (fill plus primary text only, no preview). The explorer tree row/container and picker rows are a deliberate focus-outline exception: while focus moves there, it MUST be conveyed by the inset `BG_SELECTED` fill plus `TEXT_PRIMARY` text (luminance and text, not hue alone) with no outline; every other persistent control, including the wordmark trigger, the About diagnostics toggle, the picker card, and picker buttons, MUST keep its visible focus ring. The wordmark's focus cue MUST be its visible focus ring, not a fill change. The pointer-only explorer divider MUST NOT be a keyboard stop; hide/restore remains the keyboard path. Interactive targets MUST be at least 24×24 (the member icon width exception above aside), text MUST not fall below 10px, and status MUST use shape plus text plus color. Platform screen-reader exposure MUST NOT be claimed while the accesskit integration is absent.

#### Scenario: Visible focus on persistent controls

- Given a keyboard-only walkthrough at 1280×800 and 720×480
- When focus moves through the MADE wordmark About trigger, header actions, caption buttons, workspace/session tabs with their group member icons, tree, preview actions, picker, and the About card's diagnostics detail
- Then every persistent keyboard-reachable control shows a visible focus ring except tree rows/container and picker rows, which show only the inset `BG_SELECTED` fill and `TEXT_PRIMARY` text; the wordmark shows its focus ring while painting no fill and opens or closes About on Enter or Space while a workspace is active; a tree container focused before any selection selects its first visible row without opening a preview; the pointer-only divider is skipped, and focus never lands on a clipped or hidden control

#### Scenario: Icon actions expose accessible names

- Given the icon-only Open folder, Explorer, and optional Sessions actions, the Windows and Linux caption buttons and group member icons, plus the MADE wordmark About trigger and the About card's diagnostics toggle
- When each is inspected by keyboard or accessibility metadata
- Then each icon-only action has a matching tooltip, accessible name, minimum target, and visible focus; the wordmark trigger has the matching tooltip and accessibility name `About`, or `About, update ready` while the update indicator is shown, a target of at least 24×24, and a visible focus ring; the diagnostics toggle has a matching accessible name and visible focus; and no action relies on its icon or brand text alone as its label

#### Scenario: Keyboard workspace and session navigation

- Given multiple workspace tabs and an open optional session map
- When the user enters the tab strip, moves Left/Right, and presses Enter/Space
- Then the intended workspace or session activates without leaking focus or input to an inactive surface, and the terminal remains a single focus stop

#### Scenario: Status cues do not rely on color

- Given busy, attention, unread, renaming, connected, degraded, shell-exit, tree-error, and selected states
- When the UI is inspected without color or through a colorblind simulation
- Then each state retains a shape, text, or distinct non-color cue in addition to color, selected/active tabs use the 13.0px label cue versus 12.5px inactive labels, and active tabs do not rely on a dot/hollow marker

#### Scenario: Group members and caption buttons are keyboard reachable

- Given a group tab with member icons, and on Windows and Linux the caption buttons
- When the user walks the strip and header by keyboard, presses Enter or Space on an icon, and presses Menu on a grouped tab
- Then every icon and caption button takes focus in order with a visible ring and accessible name, Enter or Space selects the member, and Menu opens `Remove from group` and `Ungroup`

### Requirement: Open Workspace Screen

Made MUST present one Open workspace screen as the single surface for choosing a host, a folder and a launch program for a new workspace tab. It MUST be shown when the user activates the app-drawn `+` control, at startup with `--picker` (an explicit workspace path still takes precedence under the core `Workspace Launch` requirement), after the last workspace tab closes, and as the test-only smoke surface without a folder. Activating `+` MUST open this screen directly and MUST NOT show an intermediate menu, whether or not any integrated TUI is detected or any SSH server is saved. This screen is the surface the live contract calls the folder picker: every requirement this change does not modify that refers to the folder picker, picker, picker card, picker surface, picker list, picker rows, picker wordmark or add-workspace flow, or to the Open folder action, MUST be read as referring to this screen, its folder rows and the `+` control; a reference to choosing a row or item of the `+` menu or `+` new-tab menu MUST be read as activating the corresponding launch button of this screen.

The screen MUST be a card that grows with the window in both dimensions, inset from the window edges by 48px horizontally and 32px vertically in the wide layout and 16px horizontally and 12px vertically in the compact layout (below 900px width), except that its top edge MUST NOT enter the title-bar band of `Integrated Window Title Bar` (38px wide layout, 34px compact), so the top edge is the larger of the vertical inset and the band height, and the window backdrop shows around it; the card uses the conditional glass defined for it by `Calm Editor Visual System`. It carries the brand-only `MADE` wordmark and version, an icon-only Close X with tooltip, and Escape; it MUST NOT show a Back action. The card's Close X closes only this screen and never the window; the caption buttons of the title bar close the window on Windows and Linux and the native close button does on macOS. Escape (when no text field is being edited) and Close MUST return to the live workspace when one exists and otherwise open the default home/terminal fallback. Opening the screen, cancelling it and launching from it MUST leave every existing tab's shell, processes and state untouched. From top to bottom it MUST present the host bar, a notice line, the folder navigation (toolbar with address bar, then folder tree), the git and worktree area when applicable, and the launch bar. The launch bar MUST remain visible without scrolling the screen at 1280×800 and 720×480, and at 720×480 the folder tree MUST keep at least four visible rows while the worktree list is shown. No local shell, explorer or TUI process and no remote terminal session MUST start before the user activates a launch button; selecting an SSH host MAY start that server's SSH connection and companion helper for browsing only, as SSH-12 defines. When a launch starts, the screen MUST close and the new tab MUST be selected once its runtime is ready; a launch that fails validation MUST keep the screen open with a contextual, non-blocking error.

The notice line MUST show, as text in `ERROR` color with an error glyph so it does not rely on color alone, every unresolved failure of the selected SSH host: its connection or authentication, host-key trust, staging consent, companion staging, opening the browse grant, and any browse operation (listing, address check or git read), for example `A packaged companion file is missing. Made did not start a local shell.`, as well as a failed connection test (SSH-01) and a launch that fails validation. While such a failure is unresolved the notice line MUST NOT be blank. Each notice MUST be dismissible through a keyboard-reachable close control and by Escape while the notice is focused, and MUST clear when another host is selected or when a later operation of the same kind succeeds. The host button's state badge, tooltip and accessible name MUST still reflect the failure after the notice is dismissed. With no failure, the notice line shows nothing and a successful operation adds no text.

When the screen opens, the selected host MUST be the host of the active workspace tab, or Local when no workspace is active or the active tab's server record no longer exists. Screen state (selected host, folder, worktree, address text) MUST NOT persist across app restart. Keyboard: Tab MUST move host bar → address bar → folder tree → worktree list (when shown) → launch bar → Close; Cmd/Ctrl+Enter MUST activate the Terminal launch button for the current effective launch path. Folder rows and worktree rows convey focus and selection only by the inset `BG_SELECTED` fill plus `TEXT_PRIMARY` text with no outline, the same deliberate exception as picker rows; every other control on the screen MUST show its focus ring, expose a tooltip and accessible name when it is icon-only, and have a target of at least 24×24. No text on the screen MUST be below 10px.

#### Scenario: Plus opens the screen directly

- Given OpenCode, grok and claude are on the local PATH and two SSH servers are saved, then a variant with no TUI detected and no server saved
- When the user activates `+` by pointer and by keyboard (Enter or Space)
- Then the Open workspace screen opens in both variants, no menu is shown, the `+` tooltip and accessible name are `Open workspace`, and the live workspace keeps running

#### Scenario: One surface for startup, last-tab close and add-workspace

- Given Made started with `--picker`, then a window whose last tab was just closed, then a live workspace where the user activates `+`
- When the screen is shown in each case
- Then it is the same Open workspace screen with host bar, folder navigation and launch bar; no Back action is shown in any case; and no shell, explorer or TUI process has started

#### Scenario: Cancel preserves the workspace

- Given a live local workspace with a running shell and a remote workspace tab
- When the user opens the screen, changes host and folder, then presses Escape, and separately opens it and activates Close X, and separately activates Close X with no workspace live
- Then no Back action is shown, Escape and Close X return to the workspace with its shell, scrollback, root and remote session untouched and nothing launched, and Close with no live workspace opens the default home/terminal fallback

#### Scenario: Compact layout keeps the launch bar visible

- Given a 720×480 window, a selected repository with five linked worktrees and three detected TUIs, then the same at 1280×800
- When the screen lays out
- Then the host bar, address bar, at least four folder rows, the worktree list (scrolling within its own area) and the full two-row launch bar are visible without scrolling the screen, nothing clips or overlaps, and every control is reachable by keyboard in the documented Tab order

#### Scenario: Browse failure shows a dismissible error notice

- Given server A whose staged companion set is missing a packaged file, and Local
- When the user selects A, inspects the screen without color, dismisses the notice with its close control by keyboard, selects A again, then selects Local, and in a variant fixes the companion and retries
- Then the notice line shows `A packaged companion file is missing. Made did not start a local shell.` in `ERROR` color with an error glyph, A's badge, tooltip and accessible name show the failure, the notice closes by its control and by Escape while focused while A's badge still shows the failure, it reappears on reselecting A while the failure is unresolved, it clears when Local is selected and after the successful retry, and no notice text appears for any success

#### Scenario: Card grows with the window and keeps margins

- Given the screen at 720×480, 1280×800 and 1920×1200
- When the window is resized between those sizes
- Then the card grows and shrinks in both dimensions, keeps 16px horizontal margins in the compact layout and 48px in the wide layout, 12px and 32px side and bottom margins, and a top edge below the 34px or 38px title-bar band, with the backdrop visible around it, and at 720×480 at least four folder rows and the whole launch bar stay visible

#### Scenario: Default host follows the active tab

- Given an active remote tab on server A, then an active local tab, then no active workspace, then an active tab whose server record was removed
- When the screen opens in each case
- Then the selected host is A, then Local, then Local, then Local

#### Scenario: The title-bar band stays above the card

- Given the Open workspace screen shown at startup, after the last tab closes and from `+`, at 720×480 and 1280×800, on macOS, Windows and Linux
- When the screen lays out and the user drags an empty part of the band, activates the card's Close X, and on Windows and Linux activates the Close window caption button
- Then the band with the traffic lights or caption buttons is above the card with no overlap, the band drags the window, the card's Close X returns to the workspace without closing the window, and the caption button closes the window

### Requirement: Independent Workspace Tabs

Made MUST let users open an additional workspace folder in a new tab, switch workspace tabs, and close a tab in the same native window. Each tab MUST own its shell/process lifecycle, terminal state, explorer/root generations, shell cwd, bridge/connection state including the connected view directory, OpenCode session map, preview selection/mode, explorer visibility/width and focus state. Switching tabs MUST retain live shell and OpenCode processes and MUST NOT leak cwd, preview content, selection, connection state, shortcuts or focus between tabs. Workspace tab and optional OpenCode session-map presentation are owned by the UI spec; this requirement owns tab lifecycle, ownership, and isolation. Reordering and grouping tabs (`Workspace Tab Reordering` and `Workspace Tab Groups` in the UI spec) change presentation order and membership only: they MUST NOT start, stop, restart, hide, show or otherwise change any workspace's processes, terminal, explorer, bridge, session state or focus target, and a workspace that is a non-focused member of a group is an inactive workspace like any hidden tab, with bounded background work, no painting and no input. Closing a group's tab, by its close action or Delete or Backspace on it, MUST close only its focused member; the next member in member order, wrapping, MUST take focus and, when the group was selected, become the selected workspace; closing a non-focused member MUST change only the group's member icons; and a group left with one member MUST present as a plain tab. Every automatic close below, including a clean shell exit, MUST follow these same rules. Closing a tab MUST terminate/reap only its owned processes and release its watcher, bridge, queues, secrets and bootstrap resources; late results MUST NOT reach a surviving or newly created tab. Closing the last workspace, whether a plain tab or the only remaining member of a group, MUST return to the folder picker. When the closed workspace was the selected one and other tabs remain, the selection MUST move to the tab that follows its slot in strip order, else the tab that precedes it, and a group tab selects its focused member. When a local tab's terminal child exits with status 0 and neither its output nor its monitor failed, Made MUST NOT show an exit banner. A tab whose terminal child is a TUI, whether launched from the `+` menu or at startup, MUST then start the interactive shell Made starts for a plain terminal tab in the same terminal pane, keeping the screen and scrollback the TUI left (for example its last printed lines) above the new prompt, leaving the alternate screen and the input modes the TUI set, and using the pane's current size. The shell MUST start in the tab's current explorer root, after the directory reports the TUI made before it exited are applied, or in the tab's launch folder when that root is no longer a usable directory. The exited TUI's per-terminal integration state and its directory follow MUST be released, so no status, session dots or follow of that TUI attach to the new shell, and the tab presents as a plain terminal tab; state carried by a session channel, such as OpenCode's connection, active session and session map, is released when the integration observes the disconnect, a moment later. A plain shell tab whose shell exits with status 0 MUST close exactly as its close action closes it, including returning to the folder picker when it was the last tab. A non-zero exit, a signal, a monitor or output failure, or output that closes without an exit status MUST keep the tab open with the exit banner that names the program and what ended it, and its Restart action. Remote (SSH) tabs follow the corresponding rule of `Remote terminal and clipboard parity (SSH-05)` in `specs/ssh-remote-workspaces.md`, which applies this same behavior to a remote TUI, offers the exit banner's `Open shell` action for unclean ends while the SSH transport is connected, and keeps the Reconnect action when the transport is lost. No tab persistence across app restart is required; tab order and groups MUST NOT be persisted either, and a new run starts with every tab ungrouped in opening order.

#### Scenario: Open and switch independent workspaces

- Given workspace A has a running command
- When the user opens folder B in a new tab and switches between A and B
- Then both shells remain alive with separate cwd, explorer, session state and input focus, and each tab restores its own preview mode, selection and explorer layout

#### Scenario: Workspace bridge isolation

- Given two workspaces have independently authenticated OpenCode connections
- When one sends state, focus results, reconnects, or presents another workspace's routing identity with its own credential
- Then only its own accepted state can change, cross-workspace routing is rejected without disclosure, and the other connection and explorer remain unchanged

#### Scenario: Close workspace releases only its resources

- Given two tabs with running processes and pending loads
- When the user closes one tab and a late output, bridge, tree or preview result arrives
- Then only that tab's resources are terminated/released, late results are discarded, and the surviving tab remains live and unchanged

#### Scenario: Close final workspace

- Given a single workspace tab
- When the user closes it
- Then its resources are released and Made returns to the folder picker without launching another shell or OpenCode

#### Scenario: TUI exits cleanly

- Given a local tab whose terminal child is a TUI whose explorer follows folder F and which prints a last line, and in another run F is removed before the TUI exits
- When the TUI exits with status 0
- Then the same pane keeps that last line above a new interactive shell in F (in the tab's launch folder in the other run) at the pane's size, off the alternate screen, shows no exit banner, presents the plain terminal label and glyph, and keeps no status, session dots or directory follow of the exited TUI once its integrations observe the exit

#### Scenario: Shell exits cleanly

- Given two local tabs with running shells
- When the user runs `exit` in one, and later in the remaining tab
- Then each tab closes exactly as its close action closes it, the other tab stays live, and closing the last tab returns to the folder picker

#### Scenario: Unclean exit keeps the banner

- Given a local shell tab and a local TUI tab
- When the child exits non-zero or by a signal, its monitor or output fails, or its output closes without an exit status
- Then the tab stays open with the exit banner that names the program and what ended it, and its Restart action

#### Scenario: Hidden workspaces remain current and bounded

- Given an inactive workspace produces sustained terminal output and connection changes
- When another tab is used and the inactive tab is later selected
- Then output and connection state have progressed with bounded queues/scrollback, no hidden grid was painted, no input was sent to the inactive tab, and current state is displayed without an unbounded replay

#### Scenario: Selection after closing follows strip order

- Given the strip order B, A, C (opened A, B, C, then B dragged to the front) with A selected, and a second run with the strip B, (A focused and selected, D), C
- When the user closes A in each run, and in the first run then closes C, the last slot
- Then the first run selects C, the tab that follows A's slot, and after C closes selects B, the tab that precedes the last slot; in the second run D takes focus and is selected and the group becomes D's plain tab

#### Scenario: Closing and exiting inside a group

- Given a group (A focused and selected, B, C) of local shell tabs
- When A is closed by its close action, then B exits with status 0, then C exits with status 0
- Then each close releases only that workspace's resources, focus rotates to the next member in member order with the selection, the group becomes C's plain tab after B exits, and C's exit returns to the folder picker as closing the last workspace does

#### Scenario: Reordering and grouping leave workspaces untouched

- Given three live workspaces with running shells and different cwds
- When the user reorders, groups, extracts a member, ungroups and cancels a drag
- Then no process, terminal state, cwd, explorer, preview, bridge or session map of any workspace changes and no hidden member paints or receives input

### Requirement: Cross-Platform Delivery

Made MUST build from one source tree for macOS arm64, macOS x64, Linux x64 on X11 and Wayland, and Windows x64 using the native OpenCode v2 distribution. Platform-specific behavior MUST be isolated so the observable workflow is the same on every supported platform. The UI structure and responsive presentation are owned by the UI spec. The window frame is the one deliberate per-OS difference: the native macOS traffic lights over the integrated title bar versus the app-drawn Windows and Linux caption buttons (`Integrated Window Title Bar` in the UI spec); every panel, workflow and session-follow behavior stays the same. CI MUST produce development artifacts for every supported target.

#### Scenario: CI builds all targets

- Given the main branch
- When CI runs
- Then it produces development artifacts for macOS arm64, macOS x64, Linux x64, and Windows x64

#### Scenario: Linux X11 and Wayland

- Given a Linux x64 build
- When it runs under X11 and under Wayland
- Then the app starts, the terminal runs OpenCode, and session follow works in both display-server sessions, and the integrated title bar drags, maximizes and restores, and the window resizes from every edge, in both

#### Scenario: Windows native OpenCode

- Given a Windows x64 build
- When the user runs the native OpenCode v2 distribution
- Then the terminal, session follow, explorer, and preview work without a WSL dependency

#### Scenario: macOS

- Given a macOS build for arm64 and x64
- When the user runs OpenCode v2
- Then the terminal and session follow work on both architectures

#### Scenario: No per-OS UI rewrite

- Given the supported platform builds
- When their UI is compared
- Then the same panels, workflows, and session-follow behavior are present, with no per-OS UI rewrite, and the only difference is the window frame: native traffic lights on macOS, app-drawn caption buttons on Windows and Linux
