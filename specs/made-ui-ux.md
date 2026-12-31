# Made UI UX Specification

## Purpose

This specification owns the UI/UX/visual/presentation contract for v1. Product/runtime/integration/security/performance behavior is owned by the core specification (`specs/opencode-session-follow.md`). The UI is implemented on Linux with 654 passing tests and Xvfb/headless evidence; macOS arm64 HudWindow vibrancy and UI rendering were manually verified natively on 2026-10-28 (windowed, resized, and fullscreen). Native UX and native contrast certification are not current requirements; Windows, native Linux desktop, native pointer/keyboard, and hardware-GPU evidence remain unverified.

In this specification, the file view is the full-left preview surface showing one file: an editable text document, a read-only text document, or an image, SVG or font view. A document is the text of a file open in the file view. Unsaved edits are changes to a document that have not been saved.

In this specification, a discard is one confirmed Undo of a git-view row or one confirmed Undo all. A rendered document is a Markdown or HTML file shown in its `Rendered` mode. A Markdown file is a file whose extension, matched case-insensitively, is `md`, `markdown`, `mdown`, `mkd` or `mkdn`; an HTML file is one whose extension is `html` or `htm`. The owning root of a document is the tab's current root, or for a retained document under `Unsaved Edits Protection` the root that owned it.

In this specification, the current branch is the local branch HEAD points to; there is none while HEAD is detached. The upstream of the current branch is the remote-tracking reference its git configuration names (`branch.<name>.remote` and `branch.<name>.merge`); it is present when that reference exists in the repository. Ahead is the number of commits reachable from HEAD and not from the upstream; behind is the number reachable from the upstream and not from HEAD. A sync operation is a fetch, pull, push or publish of `Git sync operations`, started by the user or, for fetch only, by `Automatic fetch`. The sync remote is the remote of the upstream when there is one; otherwise it is `origin` when that remote exists, otherwise the only remote, otherwise there is none. A branch whose `branch.<name>.remote` is set to something other than the name of a configured remote (for example a URL) has a foreign upstream: it has no present upstream and no sync remote. A name read from git configuration and used as a git operand (remote name, branch name, upstream branch) is valid when it is non-empty, does not start with `-`, and contains no whitespace or control character; a remote name must also not contain `=`.

## Requirements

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

<!-- specs/made-ui-ux.md -->
Made MUST present a terminal-first workspace in one native window: workspace tabs above the content area, a selected left surface that is either the terminal, or in its place the chat of an agent tab in chat mode (`specs/chat-view.md`), on which the browser panel of AB-07 (`specs/agent-browser.md`) can lie or stand beside it, or the full-left preview (a file view with editing, or a change diff), and a full-height explorer in the right column. Persistent header icon actions MUST be icon-only buttons with tooltips and accessible labels: Open workspace (`+`), Explorer toggle, and the optional Sessions action when shown, joined on Windows and Linux by the three caption buttons of `Windows and Linux Window Controls`, which are icon-only with tooltips and accessible names as well; Made MUST NOT show a `Servidores SSH` header action, because SSH host management lives in the Open workspace screen under SSH-01. The Open workspace action MUST live in the workspace tab strip after the last visible tab and after the overflow trigger when that shows, use an app-drawn `+` glyph, reserve its width in the tab-fitting budget, and remain reachable with the overflow trigger when tabs overflow. The app-drawn `+` MUST retain its tab-strip placement, MUST use the tooltip and accessible name `Open workspace`, and activating it MUST open the Open workspace screen directly with no menu, whether or not any integrated TUI is detected or any SSH server is saved; local and remote choices are offered by that screen (`Open Workspace Screen`). Existing confirmation semantics remain unchanged for local launches. The remaining right icon group MUST order Sessions (when shown), Explorer left-to-right, keeping Explorer rightmost among the header icon actions; on Windows and Linux the three caption buttons follow it after a 12px (8px compact) gap. The top header MUST NOT show text labels for those icon actions; the Made identity and workspace-tab labels remain text, and workspace tabs MUST retain a close affordance. The header controls MUST float directly over the window clear/native backdrop and, except the Windows and Linux caption buttons of `Windows and Linux Window Controls`, which span the whole band height, MUST share one vertical center and square hit targets, with vertically centered glyphs and the last icon’s glyph centered in its target. Workspace tabs MUST start at the window gutter/card left edge, except on macOS outside native fullscreen, where they start after the traffic-light clearance of `macOS Traffic Lights`. The header control row MUST span the window gutter to `width - gutter` with no extra horizontal padding (the Windows and Linux caption buttons excepted), so on macOS the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the explorer/terminal card right edge with no gutter overhang; on Windows and Linux that icon ends 12px (8px compact) before Minimize and the caption buttons end the row flush to the window's top-right corner. The 14px glyph MUST remain centered inside its target with normal optical padding on both sides, so its visible edge is inset from the card border. The wordmark MUST sit to the right of the tab strip immediately before the right icon group. The tab-fitting budget MUST reserve a 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark; with few tabs the visible flexible space between the last visible control and the wordmark is larger because the boundary is reserved, not measured from the last control. The wordmark-to-first-right-icon gap MUST be exactly 24px wide / 18px compact. The whole right cluster (including the caption buttons on Windows and Linux) MUST be reserved so tabs, `+`, and overflow never overlap it, and the wordmark MUST NOT paint a tab fill, hover fill, or selection treatment. The MADE wordmark MUST be the persistent About trigger. While a workspace is active, activating the wordmark by pointer or keyboard MUST open and close the About card; when no workspace is active, activation MUST NOT open or toggle the About card. The wordmark MUST keep its two-tone MADE brand identity, MUST show a pointer cursor over its target, MUST expose the tooltip and accessibility name `About`, or `About, update ready` while the update indicator is shown, MUST provide a target of at least 24×24, MUST show a visible keyboard focus ring, and MUST activate on Enter or Space. While an installed build has a verified update ready to install (REL-07), the wordmark MUST show one discreet app-drawn accent dot as its update indicator; the indicator MUST NOT add a text label, banner, pill, tab fill, hover fill or selection treatment, MUST NOT change the wordmark target, the documented gaps or the reserved right-cluster width, and MUST be absent in every other state. The indicator appears only on the header wordmark while a workspace is active; the picker wordmark (the brand-only MADE wordmark on the folder picker shown when no workspace is active) never shows it, and a ready update is indicated again once a workspace becomes active. The top workspace strip and workspace tabs MUST both be 26/24 high while session-map metrics remain unchanged. Header icon actions, optional session tabs, explorer rows and picker rows share one interaction system: hover uses a `BG_HOVER` filled rounded rect with radius 6 and no border; selection uses a `BG_SELECTED` filled rounded rect with no border or accent bar; inactive icons use reduced opacity that returns to full on hover or selection; the member icons of a group tab are the exception: their hover paints a rounded fill clear of every tab fill and never changes the icon's color or opacity (`Workspace Tab Groups`). The wordmark trigger is the deliberate exception: it paints no hover or selection fill and conveys focus with its focus ring. Workspace tabs use the dedicated selected/hover/idle-fill treatment and the OpenCode icon and session status dots defined by the Brand and Workspace Tabs requirement. Expanded explorer folders MUST be marked by a small app-drawn disclosure triangle and a brighter label only, with no border, accent side bar or extra expansion fill. Explorer rows MUST use 24px height, a 4px horizontal inset, 6px radius, a 16px icon slot inset 4px within the painted row fill (slot starts 8px from the row's left edge) and text starting 28px from the row's left edge, with depth adding 14px; files keep a quiet app-drawn bullet. Text and disclosure/bullet markers MUST be vertically centered on one optical center in the row. Selection and focus in the tree MUST be conveyed by the inset `BG_SELECTED` fill and `TEXT_PRIMARY` label only, with no focus outline around the row or the tree container. When the tree container receives keyboard focus with no row selected, the first visible row MUST become selected with that same fill and primary text, without opening a preview or changing pointer row activation. Every scroll area (explorer tree, picker list, preview, About) and the terminal scrollback bar MUST use hover-only floating overlay bars: no track or thumb at rest, a thumb-only fade over about 120–160 ms when the area is hovered, expansion on bar hover/drag with a faint track only then, fade-out on leave, zero allocated width and no layout shift, and no always-on track. Routine integration, shell-running, watcher, version, branch, revision and performance statuses MUST NOT consume persistent banners, pills, path/status rows or empty session strips; the strip of `Git sync strip`, shown only in the git view, is an action row and not such a status row, including while it shows `Up to date`, and the conditional `24px` peek strip of `Worktree peek strip and return` appears only while viewing a worktree outside the session root; technical details belong in the About card's on-demand diagnostics detail. Update checking, downloading and check failures are routine statuses under this rule; the only persistent update cue is the wordmark update indicator, and update detail belongs in the About Updates section. Real shell/input, file/root and explicitly requested action errors MUST remain contextual and non-blocking. The explorer MUST occupy the full right content column with no preview below it, MUST be hideable/restorable through the header Explorer toggle, and MUST have a resizable width constrained to leave a usable left pane. Explorer width MUST be adjusted only by pointer-dragging its divider; the explorer header MUST NOT contain Wider, Narrower, Reload or Hide text actions and MUST NOT offer a routine manual refresh control. The left surface and the explorer card MUST be separated by a 4px pane gap in both layouts. At rest the divider MUST NOT paint a persistent line or grip; hover or drag MAY fade in only a small filled, fully rounded 2×32 capsule centered in that gap, using muted `BORDER_CONTROL` (and `ACCENT` at restrained opacity while dragging), with no full-height line and no boxed grip, while retaining a comfortable pointer hit area, with a fade-out on leave. Hiding it MUST give the left surface the reclaimed width without killing the shell, resetting the root or losing tree/preview state; restoring MUST reconcile changes that occurred while hidden. Width and visibility need only be retained for that live workspace, not across app restart. Keyboard reachability, accessible names, visible focus, target sizing and the pointer-only divider exception are owned by the Keyboard Focus and Accessibility requirement; the wordmark trigger behavior is owned here; essential controls MUST NOT clip or introduce noisy default technical chrome.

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
- Then workspace tabs start at the window gutter/card left edge (after the traffic-light clearance on macOS outside native fullscreen), the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the card right edge (`width - gutter`) with no gutter overhang on macOS (on Windows and Linux that icon ends 12px, 8px compact, before the caption buttons, which are flush to the window's top-right corner) and the 14px glyph centered inside the target with normal optical padding, the header row (caption buttons excepted) has no extra horizontal padding, the top strip and tabs are 26/24 high with the card top at 38/34 and the strip vertically centered in that header band with 6/5 above and below it, the tab-fitting budget reserves the documented 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark (the visible space after the last visible control may be larger), the wordmark-to-first-icon gap is exactly 24px wide / 18px compact, the whole right cluster is reserved so tabs/plus/overflow never overlap it, the app-drawn `+` Open workspace action follows the last visible tab, with the overflow trigger between them when tabs overflow, the overflow trigger and `+` both remain reachable, the right icon group orders Sessions (when available), Explorer with Explorer rightmost among the header icon actions and, on Windows and Linux, ending 12px (8px compact) before the caption buttons, and no `Servidores SSH` action and no Diagnostics icon while retaining tooltips, accessible names, minimum targets, and keyboard focus, and the MADE wordmark stays immediately before that group with a target of at least 24×24 and the `About` tooltip and accessibility name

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

Made MUST present editor-like workspace tabs starting at the window gutter/card left edge (after the traffic-light clearance on macOS outside native fullscreen), with the shell labels defined below, the tooltips `Workspace tab tooltip` defines and a reachable close affordance; an OpenCode-active tab MUST instead use the OpenCode program label defined below. An open Grok Build tab is not required to use that shell label; its label is owned by `specs/grok-session-follow.md`. A tab where Claude Code is present is likewise not required to use it; its label is owned by `specs/claude-code-session-follow.md`. Every workspace tab MUST begin with a 16px leading icon slot at the 10px left inset. An OpenCode-active tab MUST paint the vendored 16px `opencode.svg` in its shipped colors in that slot, while every other workspace tab—including a plain shell tab with no OpenCode integration—MUST paint the existing app-drawn terminal glyph centered in the same slot, colored like the tab label: `TEXT_PRIMARY` when the tab is active or hovered and the inactive tab text otherwise. A Grok Build tab is not required to paint that glyph; its leading icon is owned by `specs/grok-session-follow.md`. A Claude Code tab is likewise not required to paint it; its leading icon is owned by `specs/claude-code-session-follow.md`. The label MUST start after the icon slot, and that slot MUST always be reserved in the label-width budget so the icon alone never changes tab width. The header row, the Windows and Linux caption buttons excepted, MUST span the card left/right edges with no extra horizontal padding. The last right-side icon’s 26/24 target, selected/hover fill, and focus ring MUST all end at the card right edge with no gutter overhang on macOS (on Windows and Linux that icon ends 12px, 8px compact, before the caption buttons, which are flush to the window's top-right corner); the 14px glyph MUST remain centered inside its target with normal optical padding on both sides. The two-tone monospace `MADE` wordmark with its accent `M` and its `About` trigger identity MUST sit to the right of the tab strip, immediately before the right icon group, with a reserved 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark (the visible flexible space after the last visible control is larger when few tabs are shown), the same exact 24px wide / 18px compact gap from the wordmark to the first right icon, and no divider. The wordmark MUST NOT look like a tab and MUST NOT paint a fill, hover, or selection treatment. It MUST be the persistent About trigger defined by the Minimal Workspace Layout requirement, which opens the About card and its on-demand diagnostics detail, with the `About` tooltip and accessibility name, a pointer cursor, a target of at least 24×24, a visible keyboard focus ring, and Enter/Space activation. The top workspace strip and workspace tabs MUST both be 26/24 high; the session-map strip/tabs keep their previous 36/34 and 28/26 metrics unless they directly depend on the reduced top height. Workspace tabs MUST be modestly wider than the previous layout so longer labels stay usable: the base tab width MUST clamp to 84–230px in compact layout and 96–280px in normal layout. A fixed 12px text-growth allowance MUST be included beyond the reserved slots, keeping an OpenCode tab's usable label area about 12px wider than the previous layout at the same label length. The 16px leading icon slot with its 6px gap, a fixed 14px right-edge allowance, and the close slot MUST be reserved in the label layout; that allowance keeps the label clear of the corner session-dot/close treatment. The status dot MUST NOT add width: it fits the right padding that every tab reserves. The OpenCode icon MUST NOT add width when it appears or disappears. The selected workspace tab MUST use the opaque `BG_TAB_SELECTED #1B231F` dark green-gray fill with a `TEXT_PRIMARY` 13.0px label, the faint 1px inside stroke, and no underline, dot/hollow marker, accent bar, or width animation. Selection MUST also carry a subtle non-color cue: the selected label is set at 13.0px versus 12.5px for inactive tabs, vertically centered, with tab width and layout unchanged and no animation; the selected fill is also a luminance step above the idle/hover fills. Inactive workspace tabs MUST use the translucent black `BG_TAB_IDLE` fill, no stroke, and secondary text at reduced opacity. Hovering an inactive workspace tab MUST replace the idle fill with the slightly darker opaque `BG_TAB_HOVER #151C18` fill, paint no stroke, and restore the label to full-opacity `TEXT_PRIMARY`; a selected tab keeps `BG_TAB_SELECTED` and the faint inside stroke on hover. The tab close affordance MUST keep its 24×24 hit area and keyboard focusability reserved at all times. That target MUST remain centered at the tab's right edge, and its `×` glyph MUST be hidden at rest—including on the selected tab—and MUST appear only while the tab is pointer-hovered, the close affordance is pointer-hovered, or the tab or close action has keyboard focus. The handoff between the status dot and the `×` MUST be a smooth crossfade of about 0.15s with quadratic ease-out, not an instant swap: while the close glyph is becoming visible, the status dot MUST fade out with `(1 - reveal)` opacity and the `×` MUST fade in with `reveal` opacity, so mid-transition both may be partially visible; when fully hovered or focused only the `×` remains at the right corner, and leaving MUST reverse the crossfade smoothly. At rest, the status dot MUST be fully visible when the workspace has open sessions and the `×` MUST be hidden. The close affordance and the crossfade MUST paint no background fill. Hovering only the close icon MUST turn the visible glyph `ERROR` and MUST also apply the whole tab's hover fill and label treatment without changing tab width, label truncation, or layout. Direct close hover MUST still show the close tooltip `Close workspace` instead of the tab's tooltip. The glyph MUST use the fixed documented size with no scale or width animation. When OpenCode is active in that workspace, the tab MUST paint the vendored `opencode.svg` icon in its leading icon slot before its label at 16px in its shipped colors with no tint and a 6px gap to the label. OpenCode is active when its integration is connected in that workspace—either a directly launched OpenCode TUI or a shell tab where the user ran `opencode` manually—or when the tab was launched directly as the OpenCode TUI and its PTY child is still running. The icon MUST be absent only when the integration is disconnected and no directly launched OpenCode TUI's PTY child remains running; it MUST be absent on shell tabs with neither a connected OpenCode integration nor a running directly launched TUI child, while a shell tab where the user ran `opencode` manually remains OpenCode-active while that integration is connected; a tab without the OpenCode icon MUST paint the app-drawn terminal glyph in its leading icon slot, except a Grok Build or Claude Code tab, whose leading icon is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively. When OpenCode is active in that workspace, the tab label MUST be the OpenCode program label instead of the shell label, and it MUST revert to the shell label when the workspace stops being OpenCode-active, except an open Grok Build or Claude Code tab, whose label is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively; non-OpenCode tabs MUST keep shell labels, except an open Grok Build or Claude Code tab, whose label is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively. Hovering its close affordance MUST still show `Close workspace`. The OpenCode tab's accessible name MUST be `OpenCode`, then ` — ` and the session title when the label shows one, then ` — ` and the status word when present, for example `OpenCode — Fix login flow — Needs attention`. When OpenCode is active in that workspace and the workspace has open sessions, the tab MUST paint exactly one 4px diameter (2px radius) status dot, for the most urgent status among its open sessions (needs attention, then running, then idle), centered at `tab.right() - 10` and vertically centered. Each dot MUST reflect its own session state: busy uses `ACCENT` and MUST gently pulse via opacity only, about a 1.8s period with opacity between roughly 0.35 and 1.0, without movement or size change; attention uses static `WARNING`; idle or stopped uses static neutral `TEXT_TERTIARY`. The dot MUST NOT convey status by color alone: the tab tooltip and accessible name MUST say that status as `Needs attention`, `Running` or `Idle`. No tab MUST show how many sessions it has. The status dot is a state-driven operational indicator separate from selection: it MUST NOT act as, or add, a selection underline, selection dot or hollow marker, accent bar, or width animation, and MUST NOT alter the selected tab's documented fill, stroke, or 13.0px label. Workspace tabs MUST remain visually distinct from optional OpenCode session tabs and MUST NOT animate their width. When tabs do not fit, a labeled, keyboard-reachable overflow list MUST expose every workspace, in strip order, including every non-focused member of a group, with each row selectable and closable and the members of one group listed consecutively and indented; labels MUST truncate with an ellipsis and retain full-value tooltips. The strip is a sequence of tabs, each either one workspace or a group of workspaces (`Workspace Tab Groups`), and the user may reorder them (`Workspace Tab Reordering`); a group tab presents its focused member with every rule of this requirement applying to that member exactly as to a plain tab.

A tab where Antigravity is present (and neither OpenCode is active nor Claude Code is present) uses the label, official colored 16px `antigravity.svg` leading mark, status dot, tooltip, and accessible name owned by `specs/antigravity-cli-session-follow.md`.

Workspace tab labels are defined here and are authoritative for every tab label rule of the live contract. A shell (terminal) tab, local or SSH, MUST be labeled with the shell label: the basename of the shell's current directory, following each validated cwd report (an SSH tab uses the remote shell's cwd; the filesystem root is shown as `/`), with the full path in its tooltip. A tab whose OpenCode, Claude Code, Antigravity or Grok Build presentation applies under its own requirement MUST be labeled with that program's program label: the active session's title (OpenCode: the active or focused session's title; Claude Code: the hook-derived sanitized session title of its most recent live owned session; Antigravity: the sanitized bounded OSC 7501 `title`; Grok Build: the session title or summary when the inventory exposes one), or the catalog label `OpenCode`, `Claude Code`, `Antigravity` or `Grok Build` when there is no session or no title. Every label MUST be sanitized (control characters and newlines replaced with spaces, bidirectional and format control characters removed), bounded to at most 120 characters before layout, and ellipsized to fit the tab; the tooltip MUST carry the full sanitized value. A program tab's accessible name MUST be its catalog label, then ` — ` and the session title when the label shows one, then ` — ` and the status word when present. The leading program icon, status dot, close behavior and presentation precedence are unchanged by these label rules.

Every tab bound to an SSH server MUST show a host badge: the app-drawn server glyph, the same shape as the SSH host icon of the Open workspace host bar, about 8–10px, overlaid at the bottom-right of the tab's 16px leading icon slot over whatever program or terminal icon is there, with a cutout ring in the tab's current fill so it stays legible on any icon and in every tab state. The badge MUST NOT change the tab width or the label area. Local tabs MUST show no badge. While the tab's SSH transport is disconnected, reconnecting or failed, the badge MUST use the host bar's state shape language for that state, so the state differs by shape and not only by color. The tooltip of an SSH tab MUST begin with the line `SSH: <server display name> (<[user@]host[:port]>)`, followed by that tab's existing tooltip content (the full remote path for a shell tab, the program tooltip otherwise), and its accessible name MUST include `on SSH host <server display name>`. Wherever another requirement of the live contract says a tab uses the exact `OpenCode`, `Grok Build` or `Claude Code` label, a folder label or folder name, or the server-name label, that label MUST be read as the program label or the shell label defined here.

#### Scenario: MADE wordmark identity

- Given the running UI
- When the header brand is inspected or activated by pointer or keyboard
- Then workspace tabs start at the window gutter/card left edge (after the traffic-light clearance on macOS outside native fullscreen), the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the card right edge on macOS (before the caption buttons, 12px or 8px compact, on Windows and Linux) with the 14px glyph centered inside the target with normal optical padding, the top strip and tabs are 26/24 high and vertically centered in the 38/34 header band with 6/5 above and below, and `MADE` is a cached two-tone monospace wordmark with accent `M`, primary `ADE`, the documented tracking and mint accent, the `About` tooltip and accessibility name, a pointer cursor, a target of at least 24×24, a visible keyboard focus ring, Enter/Space activation that opens the About card, a reserved 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark (visible space after the last visible control may be larger), an exact 24px wide / 18px compact wordmark-to-first-icon gap, no divider, no tab fill/hover/selection, and no `BG_HOVER`, `BG_SELECTED`, `BG_TAB_HOVER`, or `BG_TAB_SELECTED` fill

#### Scenario: Workspace tab presentation

- Given two or more open workspaces, including an OpenCode-active workspace and a shell workspace with no OpenCode integration
- When the tab strip is displayed
- Then the shell tab shows the app-drawn terminal glyph centered in its 16px leading icon slot at the 10px left inset, colored like its label, except a Grok Build or Claude Code tab, whose leading icon is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively, plus its shell label starting after that slot, except an open Grok Build or Claude Code tab, whose label is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively, plus its close affordance, while the OpenCode-active tab shows the vendored 16px OpenCode icon in its shipped colors in the same leading icon slot with a 6px gap before its label, and the OpenCode program label starting after the icon slot, and its close affordance, while that shell tab shows no OpenCode icon; both tabs always reserve the icon slot in the label-width budget; tabs keep base widths of 84–230px compact and 96–280px normal with the fixed 12px text-growth allowance plus the reserved icon, fixed 14px right-edge allowance, and close slots accounted for, so an OpenCode tab's usable label area is about 12px wider at the same label length; neither the icon nor the status dot changes tab width; the selected tab uses the opaque dark green-gray `BG_TAB_SELECTED` fill, a `TEXT_PRIMARY` 13.0px label, the faint 1px inside stroke, and no underline, dot/hollow marker, accent bar, or width animation; inactive tabs use the translucent black `BG_TAB_IDLE` fill, no stroke, secondary text at 12.5px and reduced opacity; and session tabs are not presented as workspace tabs

#### Scenario: Workspace tab OpenCode icon presence

- Given a workspace launched directly as the OpenCode TUI whose integration disconnects while its PTY child still runs, then that child exiting; and a shell workspace where the user runs `opencode` manually, then that integration disconnecting
- When the workspace tab strip is displayed after each change
- Then the icon remains while the directly launched TUI's PTY child still runs even if its integration is disconnected, and appears when the shell's OpenCode integration is connected; it disappears only when the integration is disconnected and no directly launched TUI's PTY child remains running, including on shell tabs with no OpenCode integration; it is the vendored 16px OpenCode icon in its shipped colors with a 6px gap to the label; while the icon is present the tab label is the OpenCode program label, starts after the leading icon slot, and when the icon disappears the tab paints the app-drawn terminal glyph in the same leading slot, except a Grok Build or Claude Code tab, whose leading icon is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively, and the label reverts to the shell label, except an open Grok Build or Claude Code tab, whose label is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively; and the icon's appearance adds no width beyond its reserved slot

#### Scenario: Workspace tab OpenCode activity

- Given a workspace whose OpenCode sessions are, in row order, busy, attention, idle, and busy, then a workspace with nine busy sessions, then a workspace with no sessions
- When the workspace tab is displayed
- Then with sessions present the tab paints exactly one 4px diameter (2px radius) dot centered at `tab.right() - 10` and vertically centered, for the most urgent session: attention uses static `WARNING`; with none needing attention, running uses `ACCENT` and gently pulses via opacity only over about a 1.8s period between roughly 0.35 and 1.0 with no movement or size change; with only idle ones it uses static `TEXT_TERTIARY`; the tooltip is `Needs attention` and the accessible name `OpenCode — Needs attention`, with no number; nine running sessions give one running dot and `Running`, with no number; with no sessions no dot is painted, no parent tooltip is shown, and the accessible name is `OpenCode`; status is not conveyed by color alone, the tab width does not change, and the dot neither replaces nor adds a selection underline, selection dot or hollow marker, accent bar, or width animation

#### Scenario: Workspace tab hover and close

- Given selected and inactive workspace tabs with their close affordances
- When an inactive tab or only its close icon is hovered
- Then an inactive tab switches to the opaque `BG_TAB_HOVER` fill, paints no stroke, and shows a full-opacity primary label; a selected tab keeps `BG_TAB_SELECTED` and the faint inside stroke; the hidden-at-rest close glyph appears while the tab is hovered or the close affordance is hovered through a smooth crossfade of about 0.15s with quadratic ease-out in which the status dot at the right corner fades out with `(1 - reveal)` opacity while the `×` fades in with `reveal` opacity, so both may be partially visible mid-transition before only the `×` remains, paints no background, and, when hovered directly, turns only the glyph `ERROR` while the parent tab also shows its hover fill and primary label, the close tooltip replaces the tab tooltip, including the OpenCode status word, the tab width/label layout stays unchanged, and leaving reverses the crossfade smoothly

#### Scenario: Workspace tab close visibility

- Given selected and inactive workspace tabs with their 24×24 close affordances, first with an OpenCode status dot and then without one
- When the tabs are at rest, then pointer-hovered, then keyboard-focused on the tab or close
- Then the `×` glyph is absent at rest on both inactive and selected tabs, and, when the workspace has open sessions, the status dot is painted at the right corner; on tab hover, close hover, or keyboard focus the `×` fades in over about 0.15s with quadratic ease-out while the status dot fades out with `(1 - reveal)` opacity over the same transition, so both may be partially visible mid-transition and only the `×` is painted once fully hovered or focused; leaving the tab or close reverses the crossfade smoothly; the `×` keeps its 24×24 keyboard-reachable target and focus ring centered at the right edge, and no background is painted; the glyph uses the `ERROR` tone only on direct close hover, never scales, and the crossfade changes neither tab width nor label layout

#### Scenario: Workspace tab overflow and close

- Given enough workspace tabs to exceed the available width at 1280×800 or 720×480
- When the header lays out
- Then a labeled keyboard-reachable overflow list exposes every tab the strip does not show, in strip order (`Workspace Tab Overflow List`), so strip and list together reach every workspace, the slot of the active workspace remains visible, no tab or close affordance is clipped, and closing still targets only its workspace

#### Scenario: Shell tab follows cd

- Given a local shell tab started in `/work/made` and an SSH tab on server `prod` started in `/srv/app`
- When the user runs `cd crates/made-app` locally, `cd /var/log` remotely, then `cd /` locally
- Then the local tab label becomes `made-app` with tooltip `/work/made/crates/made-app`, the SSH tab label becomes `log` with a tooltip whose first line is the `SSH: prod (…)` host line followed by `/var/log`, the local label then becomes `/`, and no other tab changes

#### Scenario: TUI tab shows the session title, then falls back

- Given an OpenCode tab whose active session is titled `Fix login flow`, a Claude Code tab whose owned session's hook title is `Refactor tabs`, and a Grok Build tab whose inventory exposes no title
- When the tabs render, and later the OpenCode session closes with no other session and the Claude Code session ends while the program keeps running
- Then the labels are `Fix login flow`, `Refactor tabs` and `Grok Build` with their program icons, status dot and close behavior unchanged, tooltips carrying the full titles and accessible names such as `OpenCode — Fix login flow — Running`; afterwards the labels fall back to `OpenCode` and `Claude Code`

#### Scenario: Long titles ellipsize within the new maxima

- Given a tab whose session title is 300 characters with a newline and a bidirectional control character, at 1280×800 and 720×480, with and without a status dot
- When the tab strip lays out
- Then the title is sanitized and bounded before layout, the base width never exceeds 280px normal and 230px compact, minima stay 96px and 84px, the label ellipsizes without overlapping the status dot or close target, and the tooltip shows the full sanitized title

#### Scenario: SSH tabs show a host badge

- Given SSH tabs on server `prod` (`deploy@prod.example.org:2222`): a shell tab in `/srv/app`, an OpenCode tab, a Grok Build tab and a Claude Code tab, at 1280×800 and 720×480, selected, hovered and idle
- When the tab strip renders and each tab is inspected by pointer and accessibility metadata
- Then each tab shows the app-drawn server badge, about 8–10px, at the bottom-right of its 16px leading icon slot with a cutout ring in the tab fill, legible over the terminal glyph and each program mark; tab widths and label areas equal those of the same tabs without a badge; each tooltip has the line `SSH: prod (deploy@prod.example.org:2222)` besides its other lines (for the shell tab, the path `/srv/app`); and each accessible name includes `on SSH host prod`

#### Scenario: Local tabs show no host badge

- Given local shell, OpenCode, Grok Build and Claude Code tabs beside an SSH tab
- When the tab strip renders
- Then no local tab shows a host badge, no local tooltip has an `SSH:` line, and no local accessible name mentions an SSH host

#### Scenario: Disconnected SSH tab badge changes shape

- Given an SSH tab whose transport is connected, then disconnected, then reconnecting, then failed
- When the tab strip is inspected without color after each change
- Then the badge shows the host bar's connected, disconnected, reconnecting and failed state shapes in turn, each distinguishable by shape alone, while the tab width, label area, program icon and status dot stay as their own rules define

### Requirement: Optional Session Map Presentation

Made MUST present the OpenCode session map as an optional, initially hidden surface scoped to the selected workspace and visually distinct from workspace tabs. The session map is OpenCode-only and MUST say so: the Sessions action's tooltip and accessible name MUST be `Show OpenCode sessions` while the map is closed and `Hide OpenCode sessions` while it is open, and the map's empty state MUST read `No OpenCode sessions`. While the tab's running target is another integrated TUI (Grok Build or Claude Code), the map MUST be hidden and reserve no space, even if it was previously toggled open; it MAY reappear when that program exits and the map's open state still applies. It MUST NOT reserve an empty strip before OpenCode data exists or when the map is closed. When opened, it MUST show each session's title and path, exactly one active session, and busy, attention, unread, and renaming indicators using shape plus text, not color alone. The active session tab MUST use a `BG_SELECTED` background with a `TEXT_PRIMARY` 13.0px label and MUST NOT draw an underline, border, or width animation; inactive session-tab labels use 12.5px text at reduced opacity. Long labels and overflow MUST remain inspectable; the map MUST NOT hide sessions from its overflow list. Session data, focus behavior, and failures are owned by the core spec.

#### Scenario: Session map hidden by default

- Given a shell-only workspace or one with OpenCode data but no map request
- When the default workspace is displayed
- Then no session strip or empty session space is reserved, and the optional Sessions action is the explicit way to open the map

#### Scenario: Session activity indicators

- Given an OpenCode session reports busy, attention, or unread state
- When the session map renders
- Then the corresponding indicator is shown and updates when the state changes

#### Scenario: Session map overflow and long labels

- Given more sessions or longer titles/paths than fit
- When the session map lays out
- Then labels truncate with an ellipsis and retain full-value tooltips, a labeled overflow lists every session with its path, and no session is hidden from the map

#### Scenario: Session map is labeled and scoped to OpenCode

- Given a shell tab with the map closed, then opened with no OpenCode session, then a tab whose running target is Grok Build after the map was toggled open, then a Claude Code tab
- When the Sessions action and the map are inspected by pointer and keyboard
- Then the action reads `Show OpenCode sessions` while closed and `Hide OpenCode sessions` while open, the empty map reads `No OpenCode sessions`, and in the Grok Build and Claude Code tabs the map is hidden and reserves no space although it was toggled open

### Requirement: Full-Left Preview Presentation

Made MUST present an opened file as a file view, and an activated git change as a diff, occupying the entire left content pane in place of the terminal visually, never underneath the explorer or in a split with the terminal. No preview pane or placeholder MUST occupy space before a file or diff is opened. The file view MUST include a compact header with filename, full-path tooltip, Refresh and Close; the path is copied from the explorer's context menu (`Explorer file operation presentation`). For an editable document the header MUST also show a Save control, enabled only while the document has unsaved edits, and an unsaved-changes indicator next to the filename: a dot shape whose tooltip and accessible name are `Unsaved changes`, so the state never relies on color alone; the indicator MUST disappear when the document is saved or its edits are discarded. A document that opens read-only MUST show the understated read-only label and no Save control. An SVG, Markdown or HTML file MUST also show the `Rendered`/`Source` toggle. Raster image and font views MUST NOT show a Save control. At 720×480, Save, Refresh and Close MUST stay visible in the header. The header MUST NOT show an age or freshness counter (such as `updated 5s ago`) and MUST NOT offer a separate Terminal or return-to-terminal action inside the file view header; instead, switching between the open file/diff and the workspace's live terminal/TUI without closing either is performed through the workspace tab slot (`Workspace Tab Groups`). Closing the file or diff view, by its header Close control, the existing close keyboard shortcut, or the tab close affordance while the file/diff member is focused, MUST clear the file or diff view and return to and restore the same live terminal and its focus, subject to `Unsaved Edits Protection`. Switching to the workspace's terminal/TUI member icon MUST hide the file or diff view visually without clearing it, preserving its loaded state, scroll offset, cursor, selection, mode (`Rendered`/`Source`), and unsaved edits, while keeping the file or diff reachable as a member icon in the same tab slot. Opening another file or diff in the same workspace MUST replace the workspace's single open file/diff member, subject to `Unsaved Edits Protection`. Document content MUST use the documented gutter, code typography and horizontal scrolling, with a visible text cursor and selection while the editor has focus, and the documented safe loading/binary/size/encoding/unavailable states. Tab in the editor MUST insert a tab character. Escape in the editor MUST NOT close the preview; it MUST move keyboard focus from the text to the file view card, from which Tab reaches the header actions. The disk-change, save-conflict and file-no-longer-exists states of `Unsaved Edits Protection` MUST appear as a notice band inside the file view card below the header, with their actions, and MUST NOT cover other workspaces. The unsaved-changes prompt MUST be a dialog owned by the workspace with Save, Don't Save and Cancel, keyboard operable, with Escape choosing Cancel. Syntax highlighting is defined by `Syntax highlighting coverage`, media views by `Image, SVG and font view`, rendered Markdown and HTML by `Rendered Markdown and HTML view`, and the diff by `Git change diff view`. Editing safety, process continuity, input isolation, refresh, and root clearing are owned by the core spec.

The header MUST begin with one mode label that says whether the visible content can be edited. It MUST be `EDITOR` while the visible content is a document the user can edit and save: a text document, or the `Source` mode of an SVG, Markdown or HTML file, including while it has unsaved edits, while its file no longer exists on disk and Save would recreate it, for a retained document under `Unsaved Edits Protection`, and for a conflicted file opened from "Merge Changes". It MUST be `PREVIEW` for every other file view: a raster image, a font, the `Rendered` mode of an SVG, Markdown or HTML file (also while its source has unsaved edits, when the indicator and Save still show), a read-only document (with the read-only label beside it), a binary, invalid-UTF-8 or oversized file, the loading, unavailable and error states, and a remote document whose server helper does not support editing. The change diff view MUST show `DIFF`. The label MUST change with the mode toggle and with the document's state, and MUST be text, so the mode never relies on color or icon alone.

#### Scenario: Text file opens editable

- Given a writable text file inside the active root
- When the user selects it in the explorer
- Then Made shows its content as an editable document across the entire left content pane, the full-height right explorer remains intact, the header shows the `EDITOR` label, a disabled Save control and no read-only label, and no unsaved-changes indicator is shown

#### Scenario: Unsaved-changes indicator

- Given an editable document
- When the user types a character, then saves, then types again and chooses Don't Save on Close
- Then the dot indicator with the name `Unsaved changes` and an enabled Save control appear after the first edit, both clear after the save, and the indicator is gone after the discard

#### Scenario: Read-only document presentation

- Given a text file the user cannot write
- When it opens
- Then the header shows the `PREVIEW` label, the read-only label and no Save control

#### Scenario: Preview terminal roundtrip

- Given a running terminal command in the selected workspace
- When a file is opened and the user closes the preview with its Close control, and separately with the close keyboard shortcut
- Then preview used the entire left content area and the left surface returns to the live terminal with terminal focus

#### Scenario: Syntax highlighting

- Given a supported text file is open in the preview
- When the file is rendered
- Then syntax highlighting is applied where available and plain text is shown when highlighting is unavailable

#### Scenario: Preview header has no age counter or terminal action

- Given a text file open in the preview, left open while the file changes on disk and is refreshed
- When the preview header is inspected by pointer and keyboard over time
- Then the header shows the `EDITOR` label, the filename with its full-path tooltip, Save (disabled while clean), Refresh and Close only; no `updated … ago` or other age counter appears at any time; no Terminal or return-to-terminal action exists; Close returns to the same live terminal with terminal focus and clears the preview; the terminal shows no `File` control to re-show it; and selecting the file in the Explorer again reopens the preview

#### Scenario: Keyboard use in the editor

- Given an editable document with keyboard focus in the text
- When the user presses Tab, then Escape, then Tab
- Then the first Tab inserts a tab character, Escape keeps the preview open and moves focus to the file view card, and the next Tab focuses a header action with a visible focus ring

#### Scenario: Compact header

- Given an editable document with unsaved edits at 720×480
- When the header is inspected
- Then the filename, unsaved-changes indicator, Save, Refresh and Close are visible without clipping

#### Scenario: Disk-change notice band

- Given a document with unsaved edits whose file changes on disk
- When the file view updates
- Then a notice band inside the file view card below the header says the file changed on disk and offers Reload and Keep my edits, and other workspaces are not covered or blocked

#### Scenario: Header label per mode

- Given in turn a writable text file, the same file after an edit, a writable SVG, Markdown file and HTML file in `Rendered` and then `Source` mode, a Markdown file with unsaved edits switched back to `Rendered`, a read-only text file, a PNG, a font, a binary file, a 3 MiB text file, a file still loading, a document whose file was deleted on disk while it had unsaved edits, a conflicted file opened from "Merge Changes", a remote text file on a server whose helper predates editing, and a change diff
- When each is shown in the file view
- Then the label is `EDITOR` for the text file before and after the edit, every `Source` mode, the deleted-on-disk document and the conflicted file; `PREVIEW` for every `Rendered` mode (with the unsaved indicator and Save shown for the dirty Markdown file), the read-only file beside its read-only label, the PNG, the font, the binary and oversized files, the loading state and the older-helper remote file; and `DIFF` for the diff

#### Scenario: Switching between file view and terminal via tab member icons

- Given a running terminal or TUI in a workspace with a file opened from the Explorer and scrolled down with unsaved edits
- When the user activates the workspace's terminal/TUI member icon in the tab slot, interacts with the terminal, and then activates the file member icon in the same tab slot
- Then activating the terminal/TUI icon by pointer immediately returns the left surface and keyboard focus to the live terminal (or keeps keyboard focus on the group tab when activated by Enter or Space, matching `Workspace Tab Groups`) while keeping the file open as a member icon in the tab slot, no shell or TUI process restarts, and activating the file member icon restores the file view with its scroll offset, cursor, mode, and unsaved edits intact

#### Scenario: Closing the file view returns to the live terminal

- Given a workspace whose open file or diff is currently focused in the tab slot
- When the user closes it via the file view header Close control, the close keyboard shortcut, or the tab close affordance
- Then only the file or diff closes (subject to `Unsaved Edits Protection`), the live terminal and its focus are restored, the file member leaves the strip, and an ungrouped workspace returns to rendering as a plain tab

#### Scenario: Opening another file or diff replaces the workspace file member

- Given a workspace with file A open (focused or hidden behind the terminal member)
- When the user opens file B from the Explorer or a git change diff from `REPOS`
- Then file B or the diff replaces file A as the workspace's single file/diff member (prompting first if file A has unsaved edits) and becomes the focused member of the tab slot

#### Scenario: Re-selecting the already-open hidden file restores it without reloading

- Given a workspace with file A open and hidden behind the workspace's terminal member, with scroll position and unsaved edits
- When the user selects file A again in the Explorer (or the same diff in `REPOS`)
- Then Made focuses file A's tab member and restores the file view with its scroll offset, cursor, mode, and unsaved edits intact without prompting or reloading

### Requirement: Diagnostics Presentation

When revealed from About, Diagnostics MUST be presented as the existing opaque Diagnostics card with copy actions, at most one integration notice (a status pill and its sentence), sectioned connection/session/worktree/version/metrics/log detail, bounded log block, and a path/copy footer. The card MUST NOT list the integrations or show the state of one that is well, absent, starting or not running. Each integration's row, meaning its pill label and sentence, MUST be in the copied diagnostics; the Grok Build and OpenCode rows are owned by `specs/grok-session-follow.md`, the Claude Code row by `specs/claude-code-session-follow.md`, the Codex row by `specs/codex-cli-session-follow.md` and the Antigravity row by `specs/antigravity-cli-session-follow.md`. The notice MUST be the first of these that applies, and MUST be absent when none does: the failed or lost SSH session of a remote tab, in its program-neutral wording and naming no agent, while a session that is still being attached, or attached again, MUST show no notice at all; the row with the most severe problem (unsupported before degraded; ties broken by catalog order); a row that asks the user to check or do something, such as the approval of the Codex hooks, which MUST NOT be said to be missing when Made cannot know it. A row that only says that its program is absent MUST NOT be a problem unless that program is the tab's active program. In chat mode only the SSH session counts, because a chat does not use the channels of the terminal. The sections that only carry OpenCode bridge data MUST be titled `OPENCODE CONNECTION` and `OPENCODE SESSION`; the version row `Plugin` MUST be labeled `OpenCode plugin`; and the copied diagnostics keys `plugin version` and `protocol version` MUST be `opencode plugin version` and `opencode protocol version`. Section and row wording that applies to every program MUST follow `Program-neutral wording`. Under `LOG`, the card MUST show a compact Previous log path row. When the previous log exists, the row MUST offer a "Copy previous log path" action, show the full path in a tooltip, and remain truncation-safe at 720×480; when it does not exist, the row MUST show a quiet "not yet rotated" state with that action disabled. The existing active-log path and copy row MUST remain. A retention warning or error present while the diagnostics detail is rendering (for example the startup legacy-size warning) MUST use the warning or error tone inside the card. Final-exit write/rotation failures are stderr-only and MUST NOT be claimed as in-card notices. The card MUST remain usable at the documented responsive sizes and MUST NOT turn technical details into routine chrome outside the card. Shell-follow diagnostics MUST expose workspace identity, reporting capability/reason, latest shell cwd, effective root/source, and inactive optional integration without treating shell-only use as degraded. Data fields, status semantics, redaction, retention, and log content are owned by the core spec.

#### Scenario: Shell follow diagnostics without chrome noise

- Given a shell-only workspace with supported or unsupported cwd reporting
- When the user opens About and reveals its diagnostics detail
- Then its shell-follow detail is presented inside the About card, routine technical chrome remains hidden outside About, and displayed/copied logs contain no secrets

#### Scenario: Diagnostics panel presentation

- Given About is open with diagnostics revealed at 1280×800 or 720×480
- When the card is inspected or resized
- Then it uses the opaque card, documented width/height clamps, section labels, monospace values, bounded log block, copy actions, and no clipped essential detail

#### Scenario: Previous log path and retention notice

- Given About is open with diagnostics revealed and the previous diagnostics log exists, or has not yet been rotated
- When the user inspects or copies the Previous log row
- Then the full previous-log path is available (truncation-safe with a tooltip), copying it works only when the file exists, an absent file shows a quiet "not yet rotated" state with the action disabled, a retention warning or error present while the card is rendering uses the warning or error tone inside the card, and final-exit failures are stderr-only rather than claimed in-card

#### Scenario: Diagnostics show an integration only for a problem

- Given a plain shell tab, a tab running Claude Code with session follow ready on a machine where OpenCode is not on PATH, a tab whose OpenCode has ended, a tab with a running Codex whose hooks have reported nothing, a tab where the Grok Build hooks are unavailable, and the last one in chat mode
- When the user reveals About diagnostics in each case
- Then the first three show no pill or sentence of any integration beside `Copy diagnostics`, the fourth shows `Codex has not reported its status yet. If the Made plugin hooks wait for approval, approve them in /hooks.`, the fifth shows the degraded pill with the Grok Build sentence, the last shows none, and the copied text has the row of every integration in each case

#### Scenario: A failed SSH connection names no agent

- Given a remote tab with Grok Build on its server whose SSH connection failed, and one that is connecting again
- When the user reveals About diagnostics, and copies them
- Then the first shows only the degraded pill with the reason of the SSH session, the second shows no notice, and the copied text does not say that Grok Build or its session failed

#### Scenario: OpenCode-only sections are named

- Given About with diagnostics revealed
- When the user looks at the sections and copies the text
- Then the OpenCode-only sections read `OPENCODE CONNECTION` and `OPENCODE SESSION`; the version row reads `OpenCode plugin`; and the copied text uses `opencode plugin version` and `opencode protocol version`

### Requirement: About Presentation

Made MUST present About as an opaque floating card opened by the header MADE wordmark. About MUST show the MADE wordmark, the Made application name and version, a short product description, the Updates section defined below, the browser row defined below, and a labeled `Show diagnostics` button. The integration notice, copy diagnostics actions, other notices, sectioned connection/session/worktree/version/metrics/log detail, bounded log block, previous-log row, active-log path/copy row, and other technical detail MUST remain hidden until the user activates `Show diagnostics`; activating it MUST reveal the existing Diagnostics content in the same card and change the button label to `Hide diagnostics`, which hides that detail again. While diagnostics are revealed, the toggle MUST use the active accent treatment; while hidden, it MUST use the secondary treatment. The diagnostics detail MUST reveal with a smooth fade and height growth over about 220 ms and reverse when hidden. Closing and reopening About MUST return it to the default About-only state with diagnostics hidden. The About card MUST be a fixed, centered, non-resizable, non-movable card with no resize or move affordance. While diagnostics are hidden it MUST use a compact height; when diagnostics are revealed it MUST grow to use the available application height, with the diagnostics body taking the remaining space, and return to the compact height when hidden or reopened. The Updates section MUST state the update status in one short line: for a non-installed build, that updates are not available for this build, with no update controls; otherwise one of up to date with the time of the last successful check, checking, downloading the named version, the named version ready to install, that the last check could not reach the update service, that the download of the named version failed, or that the named version failed verification and was discarded. For an installed build it MUST offer a `Check for updates` button that starts one check and is unavailable while a check or download is in progress, a `Check for updates automatically` toggle that shows and changes the REL-10 choice, and, while a verified update is ready, a `Restart to update` button. Activating `Restart to update` MUST show, inside the About card, an inline confirmation that names the target version and states that every open workspace, terminal and running session, including OpenCode, Grok and SSH sessions, will close and will not be restored, with `Restart now` and `Not now` actions; `Not now` or closing About MUST dismiss the confirmation and leave the current version running with all workspaces untouched, and reopening About MUST NOT show it. The browser row MUST appear only where the build has the Agent Browser. It MUST name the Chrome in use with its version, or that it is the installed Chrome, that none is downloaded yet, or that the next use asks; it MUST NOT show the version of `agent-browser`. When Made downloaded a Chrome, a bin directly after the text MUST offer to uninstall it, replaced on activation by `Uninstall?` with a check and an x in the row; the check MUST act only after about 0.5 s, so that a double click removes nothing. When the user chose the installed Chrome, the row MUST offer `Switch to Chrome for Testing`. A long status, reason or path MUST be truncated instead of widening the card. The compact height MUST fit the Updates section, its inline confirmation and the browser row. The About card MUST remain usable at the documented responsive sizes, and the diagnostics toggle and every Updates control MUST be keyboard reachable with a visible focus ring and matching accessible name.

#### Scenario: About default content

- Given a live workspace at 1280×800 or 720×480
- When the user opens About from the MADE wordmark
- Then the card shows the MADE wordmark, the Made application name and version, the short product description, the Updates section with its status line and the controls available for that build, and a `Show diagnostics` button in the secondary treatment, while the status pill, diagnostics sections, bounded log block, previous-log row, active-log row, and copy diagnostics actions remain hidden

#### Scenario: About diagnostics reveal and reset

- Given About is open with diagnostics hidden
- When the user activates `Show diagnostics`, then `Hide diagnostics`, then closes and reopens About
- Then the first activation reveals the existing Diagnostics detail in the same card, changes the button to `Hide diagnostics`, and switches that button to the active accent treatment; the second hides that detail, returns the button to the secondary treatment, and restores the compact card; and reopening About shows only the default About content with diagnostics hidden

#### Scenario: About diagnostics reveal animation

- Given About is open with diagnostics hidden at 1280×800 or 720×480
- When the user activates `Show diagnostics`, then `Hide diagnostics`
- Then the detail fades in while the card grows smoothly over about 220 ms, the reveal passes through intermediate heights rather than jumping, and hiding reverses the animation back to the compact About card

#### Scenario: About height and resize behavior

- Given About is open at 1280×800 or 720×480
- When the user inspects the card with diagnostics hidden, then reveals diagnostics, then hides them again
- Then the card has no resize or move affordance, stays centered, uses a compact height while diagnostics are hidden, grows to use the available application height below the title-bar band (the expanded card never reaches the band, so the wordmark and the Windows and Linux caption buttons stay reachable) when they are revealed, and returns to the compact height when they are hidden or About is reopened

#### Scenario: About Updates controls in an installed build

- Given an installed build at 1280×800 or 720×480 with no update ready
- When the user opens About and reaches the Updates controls by pointer and keyboard
- Then the status line shows up to date, checking, that the last check could not reach the update service, that a download failed, or that a version failed verification and was discarded, as applicable; `Check for updates` and `Check for updates automatically` are reachable with visible focus and matching accessible names; `Check for updates` is unavailable while a check or download runs; changing the toggle changes the REL-10 choice; and no `Restart to update` button is shown

#### Scenario: Restart confirmation inside About

- Given an installed build with verified update `0.3.0` ready and open workspaces
- When the user activates `Restart to update`, then `Not now`, then activates it again and closes About, then reopens About
- Then each activation shows an inline confirmation in the About card naming `0.3.0` and stating that every open workspace, terminal and running session, including OpenCode, Grok and SSH sessions, will close and not be restored, with `Restart now` and `Not now`; `Not now` and closing About dismiss it with all workspaces untouched; and reopening About shows the ready state without the confirmation

#### Scenario: About in a non-installed build

- Given a development or `cargo run` build
- When the user opens About
- Then the Updates section states that updates are not available for this build, shows no update controls and no error treatment

#### Scenario: Uninstalling the browser
- Given a downloaded Chrome and no running browser
- When the user double-clicks the bin, then waits and activates the check
- Then the double click removes nothing, the check removes the downloaded Chrome, and the row says that the next use asks

#### Scenario: Back to the downloaded browser
- Given the user chose the installed Chrome
- When the user activates `Switch to Chrome for Testing`
- Then the next use asks for the download again

#### Scenario: Long reasons
- Given revealed diagnostics with a reason longer than the card
- When About is shown at 1280×800 and 720×480
- Then the reason is truncated and every control stays inside the card

### Requirement: Responsive and Motion

<!-- specs/made-ui-ux.md -->
Made MUST keep the UI usable at 1280×800 and 720×480 with the documented gutters, compact spacing, explorer defaults, truncation, and labeled overflow behavior; no essential control may vanish through clipping. At 1100+ width the explorer SHOULD default to 360px. At 900–1099 width it SHOULD default to 35% of the usable content width, clamped to 288–360px. Below 900 width the compact header height, radii, and 288px explorer default apply; the 4px window gutter is the same in both layouts. Hiding or showing the explorer SHOULD animate its panel width over about 150 ms with quadratic ease-out while content is clipped rather than reflowed, MUST reverse cleanly, and MUST stop tree/splitter input once closed. Motion is limited to spinners, the terminal cursor blink (~530 ms on/off only while focused and reported as blinking), the explorer width transition, hover-triggered scrollbar fades over about 120–160 ms, the explorer splitter fade over about 140 ms, the workspace-tab close/session-dot crossfade over about 0.15 s with quadratic ease-out, the About diagnostics fade/height reveal over about 220 ms, the slow pulse of the icon of what runs in the chat, the motions of the chat (`specs/chat-view.md`), which are opening and closing an item, following the end, and the transition between chat and terminal, each of at most about 200 ms and reversible, and standard control animation; no essential information may exist only in motion, tab widths MUST NOT animate, splitter fades MUST NOT change layout or allocated width, scrollbar fades MUST NOT allocate width or shift layout, and no scroll track or thumb may remain always visible.

#### Scenario: Responsive breakpoints preserve panes and controls

- Given a window at 1280×800, 900–1099, or 720×480
- When the UI lays out
- Then the left surface and explorer keep usable widths, compact controls use the documented heights/gutters, labels truncate with tooltips, optional controls move to labeled overflow instead of clipping, and preview/return remains usable

#### Scenario: Explorer hide-show animation

- Given the explorer is visible or hidden and the user toggles it
- When the width transition runs, is interrupted, or is reversed
- Then an intermediate width frame exists, tree content is clipped rather than reflowed, the animation settles at the stored width, and the closed state stops tree/splitter input

#### Scenario: Hover-triggered scrollbar fades preserve layout

- Given an overflowing scroll area
- When the hover-triggered scrollbar fade runs, is interrupted, or is unavailable
- Then the scrollbar stays hidden at rest, the rest/hover/selected states remain readable without motion, the bar allocates no width, and no content reflows or shifts

#### Scenario: Motion does not carry essential information

- Given spinners, the explorer transition, hover-triggered scrollbar fades, the splitter fade, the workspace-tab close/session-dot crossfade, the terminal cursor blink, and standard control animation
- When motion is unavailable or reduced
- Then no essential status, selection, action, or error is communicated only through animation

### Requirement: URL Open Confirmation Card

When a terminal child of a pane asks to open a URL in the browser (by running `$BROWSER <url>`), Made MUST show the request as a confirmation card: a dialog centered over that pane's terminal body (not the whole window), with a subtle scrim dimming that pane body, and MUST NOT open anything until the user acts on it. The dialog uses the floating-card treatment (`BG_CARD`, 1px `BORDER`, radius 10, `SHADOW_FLOAT`), is about `min(560 px, pane width − 32 px)` wide, and is only as tall as its content, up to the pane body. Showing or hiding it MUST NOT change the terminal grid size, so the child receives no resize. It MUST show the title `Open link in browser?` (followed by ` — from <server>` with the saved server's display name for a remote tab), then the host sanitized for display on its own emphasized line, then the full sanitized URL in a monospace block that wraps and, when it is taller than about 180 px or the room the pane leaves, scrolls vertically, then the actions right-aligned as Dismiss, Copy and the primary Open. No part of the host or the URL is ever elided or truncated: the host wraps onto as many rows as it needs, and every character of a URL up to 2048 bytes is reachable by scrolling. Open hands the URL to the host's default browser with the URL as a single argument (macOS `/usr/bin/open`, Linux `xdg-open`, Windows `ShellExecuteW`, never through a shell); Copy places the URL on the clipboard; Dismiss removes the card. Each action removes the card. While it is shown, the dialog and the scrim together cover the whole pane body, and pointer input anywhere over them (presses, releases, drags, scrolls and moves) MUST reach the dialog only, never the terminal: no mouse report, selection or scroll. If the whole host cannot be shown in the dialog (a short or very narrow pane), Open MUST stay disabled with the short reason `Widen the pane to review this link`, while Copy and Dismiss keep working. The dialog is pointer-driven and never takes keyboard input: typing, including Enter and Escape, keeps going to the terminal, and a click on the dialog or scrim MUST NOT take keyboard focus away from the terminal if it had it. This is an accepted exception to the Keyboard Focus and Accessibility requirement: the dialog never takes keyboard focus or keys while the terminal has them, has no keyboard shortcut, and is operated by pointer, because a key typed for the TUI must never act on the dialog (an Enter must not open a link), and Escape is a common TUI key that must keep reaching the program. Its actions are ordinary buttons: after the user moves focus out of the terminal (F6), Tab can still reach them, with the standard focus ring. Open and Copy MUST be disabled for about 400 ms after a card is first painted, or after it is replaced and painted again, so a click aimed at one URL cannot land on another (a replacement can change the dialog's height and move its buttons); Dismiss works at once. Open's delay MUST restart when the dialog goes from unable to show the whole host to able, so the host has been on screen for it; a card that arrived in a hidden tab or window MUST NOT be armed before it is seen. A pane MUST show at most one card; a repeat of the shown URL MUST be coalesced into it, and a different URL MUST be refused within about one second of the last card (half a second for a remote tab, whose companion already limits it), so its child prints the URL instead. Only absolute `http`/`https` URLs of at most 2048 bytes with a host and without user information, control, whitespace or bidirectional-formatting characters MUST reach the card. A request from an earlier launch of the pane or from another pane MUST be refused. A failure to start the browser MUST show a short notice. The host opener MUST run without the URL routing variables and with an inherited Made helper `BROWSER` replaced by `MADE_ORIGINAL_BROWSER` or removed, so it cannot route the URL back into a card. Known limitation: a `BROWSER` that the user's shell startup files (for example `~/.bashrc` or `~/.zshrc`) assign overrides Made's value, locally and on SSH servers; children of that shell then use the user's browser command directly and no card appears. Diagnostics MUST record only counts of shown and refused requests, never a URL. The dialog's actions MUST have accessible names, and the dialog MUST remain usable at 720×480.

A request can also come from a link the user activates in a rendered document of that pane (`Rendered Markdown and HTML view`); such a card has the document origin, and the terminal-child request above has the terminal origin. A document-origin card MUST be centered over the pane's file view card instead of the terminal body, with the scrim dimming the file view, and MUST keep every other rule of this requirement: the title (with ` — from <server>` for a remote tab), the whole sanitized host and full URL, the URL acceptance rules, the arming delays, the disabled Open while the host cannot be shown whole, the actions and the host opener, failure notice, pointer isolation of the covered surface, accessible names, usability at 720×480 and count-only diagnostics. Because no terminal program reads keys over the file view, a document-origin card MUST be keyboard operable: it takes keyboard focus with `Dismiss` focused first, Tab and Shift+Tab move between its actions with the standard focus ring, Enter or Space activates the focused action (Open only once armed), and Escape dismisses it; when it is removed, focus returns to the file view card. A pane MUST show at most one visible card. A terminal-origin card MUST be shown only while the pane's terminal surface is visible: while the file view covers the terminal, a terminal-origin request stays pending under the rules above (not armed before it is seen) and appears when the terminal is shown again. A document-origin request MUST NOT replace or remove a pending terminal-origin card; it replaces only a pending document-origin card, and a replacement is armed again as for any replaced card. A terminal-origin card and a document-origin card MAY both be pending, and only the one for the visible surface is shown; between terminal-origin requests the coalescing and refusal rules above are unchanged. Closing the file view removes a pending document-origin card without opening anything. Every terminal-origin rule, including that the card never takes keyboard input while the terminal has it, is unchanged.

A request can also come from a link the user activates in the pane's terminal: Cmd+click on macOS, Ctrl+click on Linux and Windows, on an explicit hyperlink (OSC 8) of the cell, or otherwise on an `http`/`https` URL in the text of the cell's line, soft wraps included and hard line breaks ending it, without trailing sentence punctuation, quotes, angle brackets or a closing bracket the URL did not open. Such a request has the terminal origin and MUST keep every rule above, except that, being the user's own activation, it MUST NOT be paced: it replaces a pending terminal-origin card, which is then armed again as for any replaced card, and a repeat of the shown URL is coalesced. The press and the release of that click MUST NOT reach the terminal child as a mouse report and MUST NOT start a selection; a click without the modifier, or with it where there is no link, behaves as it did before. While the modifier is held over a link, the link's cells MUST be underlined in the accent color and the pointer MUST be the pointing hand. A link URL that the acceptance rules above refuse (for example a `file:` hyperlink) MUST show the same short notice as a refused document link and open nothing. The request MUST reach only the card of the pane whose terminal was clicked.

#### Scenario: A TUI login URL waits for the user

- Given a local or remote pane whose TUI runs `$BROWSER https://example.com/login`
- When the request arrives
- Then the pane shows the dialog with `example.com` emphasized (titled `from <server>` for a remote tab), no browser opens, the terminal grid keeps its size, and the TUI's helper exits successfully

#### Scenario: Cmd+click on a terminal link asks before opening

- Given a pane whose terminal shows `see https://example.com/x, now` or an OSC 8 hyperlink, with a mouse-reporting TUI running
- When the user holds Cmd (Ctrl off macOS) over the link and clicks it
- Then the link is underlined with the pointing hand while hovered, the pane shows the card for `https://example.com/x` (the hyperlink's target for OSC 8), nothing opens until Open is chosen once armed, and the TUI receives no mouse report for the click

#### Scenario: A spoofing host is shown whole in a narrow pane

- Given a request for `https://paypal.com.evil-really-long-name.co.uk/login` or `https://github.com.login.session-verify.account-security.attacker.example/oauth` in a narrow pane
- When the dialog is painted
- Then the whole host is painted, wrapping across rows if needed, with no part elided, and the text does not overlap Open, Copy or Dismiss

#### Scenario: A long OAuth URL is fully reachable

- Given a request for an OAuth authorize URL of nearly 2 KB
- When the dialog is painted
- Then the whole URL is in its monospace block, which scrolls until the URL's last character is visible, and scrolling sends nothing to the terminal

#### Scenario: Clicks on the dialog do not reach the terminal

- Given a mouse-reporting TUI with the dialog shown over its pane
- When the user clicks the scrim, the dialog background, a disabled Open, Copy or Dismiss
- Then the TUI receives no mouse report, no selection starts, the terminal keeps keyboard focus, and Copy or Dismiss removes the dialog, after which clicks reach the TUI again

#### Scenario: Open, Copy and Dismiss

- Given a card is showing
- When the user chooses Open after it is armed, Copy, or Dismiss
- Then Open starts the default browser with that URL only, Copy puts the URL on the clipboard, Dismiss opens nothing, and each removes the card; Open or Copy before the card is armed does nothing

#### Scenario: Refused and coalesced requests

- Given a pane showing a card
- When the same URL arrives again, a different URL arrives within the window, a request carries a stale or foreign token, or a `file:`, `javascript:` or custom-scheme URL is requested
- Then the repeat is coalesced into the visible card, every other request is refused so its child prints the URL, no second card appears, and diagnostics record counts only

#### Scenario: A document link card is keyboard operable

- Given a rendered document whose link points to `https://example.com/docs`, in a local tab and in a remote tab
- When the user activates the link, presses Tab and Shift+Tab, presses Enter on Open before and after it is armed, and in a second request presses Escape
- Then the card is centered over the file view with `example.com` emphasized (titled `from <server>` in the remote tab), `Dismiss` is focused first, Tab moves between the actions with a focus ring, Enter on Open does nothing before arming and opens the browser after it, Escape dismisses with nothing opened, and focus returns to the file view card

#### Scenario: One visible card per pane

- Given a pane whose file view shows a rendered document with a document-origin card open
- When the pane's terminal child requests a URL, the user activates a second document link, closes the file view, and later a second terminal request arrives within the refusal window
- Then the terminal request stays pending and unseen while the file view covers the terminal, the second link replaces only the document card and waits for its arming delay again, closing the file view removes the document card without opening anything and shows the pending terminal card over the terminal with its own arming delay, the pane never shows two cards, and the second terminal request follows the terminal coalescing and refusal rules

#### Scenario: Document link while a terminal card is pending

- Given a pane showing a terminal-origin card over the terminal
- When the user opens a rendered document in that pane and activates a web link, then closes the file view
- Then the document card is shown over the file view while the terminal card stays pending, and after the file view closes the terminal card is shown again, unchanged and armed only after it is seen

### Requirement: Keyboard Focus and Accessibility

Made MUST make every persistent interactive control keyboard reachable with a visible focus state, never relying on fill change alone. A focus ring is a 2px gap in the surface color plus a 1.5px `FOCUS` ring, and it MUST show only while focus was last moved by the keyboard (Tab, Shift+Tab or an arrow key), like the web's `:focus-visible`: focus that a pointer press gives, or that Made sets itself (a dialog or form opening with a control focused), MUST NOT paint a ring until a keyboard move, and a pointer press hides it again. Icon-only actions MUST expose matching tooltip and accessibility-name metadata; the MADE wordmark About trigger MUST expose the matching tooltip and accessibility name `About`, or `About, update ready` while the update indicator is shown, show a visible focus ring, and open or close the About card on Enter or Space while a workspace is active. Workspace and optional session tabs MUST support keyboard entry, Left/Right movement, and Enter/Space activation; each group member icon of a group tab, and on Windows and Linux each caption button after the Explorer toggle, MUST be a keyboard focus stop with a visible focus ring, a minimum 24×24 target (a member icon is 24px high and may narrow to 18px wide under space pressure) and an accessible name, and the Menu key or Shift+F10 on a focused grouped tab or member icon MUST open its context menu with `Remove from group`, `Ungroup` and the open items; reordering and grouping tabs by drag are pointer-only like the explorer divider, and the keyboard path to every workspace, to removing a member and to ungrouping is the tab strip with its icons, the overflow list and that context menu; the terminal MUST remain one focus stop; the explorer tree, preview actions/return, picker, and the About card's diagnostics detail MUST remain keyboard operable. Focusing the tree before any row is selected MUST select the first visible row (fill plus primary text only, no preview). The explorer tree row/container, picker rows, branch-list rows (`Branch list row states`) and `WORKTREES` rows (`Explorer worktrees section`) are a deliberate focus-outline exception: while focus moves there, it MUST be conveyed by the inset `BG_SELECTED` fill plus `TEXT_PRIMARY` text (luminance and text, not hue alone) with no outline; every other persistent control, including the wordmark trigger, the About diagnostics toggle, the picker card, picker buttons, MUST keep its visible focus ring; the icon buttons inside branch-list, git-view and Worktrees rows are told by their glyph's color instead (`Branch list row states`). The wordmark's focus cue MUST be its visible focus ring, not a fill change. The pointer-only explorer divider MUST NOT be a keyboard stop; hide/restore remains the keyboard path. Interactive targets MUST be at least 24×24 (the member icon width exception above aside), text MUST not fall below 10px, and status MUST use shape plus text plus color. Platform screen-reader exposure MUST NOT be claimed while the accesskit integration is absent.

#### Scenario: Visible focus on persistent controls

- Given a keyboard-only walkthrough at 1280×800 and 720×480
- When focus moves through the MADE wordmark About trigger, header actions, caption buttons, workspace/session tabs with their group member icons, tree, preview actions, picker, the About card's diagnostics detail, the branch list with its row icon buttons, and the git-view rows with their Undo buttons
- Then every persistent keyboard-reachable control shows a visible focus ring except tree rows/container, picker rows and branch-list rows, and the icon buttons inside branch-list, git-view and Worktrees rows, whose glyph takes its color instead; the rows show only the inset `BG_SELECTED` fill and `TEXT_PRIMARY` text; the wordmark shows its focus ring while painting no fill and opens or closes About on Enter or Space while a workspace is active; a tree container focused before any selection selects its first visible row without opening a preview; the pointer-only divider is skipped, and focus never lands on a clipped or hidden control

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
- Then every icon and caption button takes focus in order with a visible ring and accessible name, Enter or Space selects the member, and Menu opens `Remove from group`, `Ungroup` and the open items

### Requirement: Explorer and source-control icons

When the explorer root is a known git worktree, the explorer header MUST show two icon-only controls: a files mark of two offset rounded sheets, the back sheet up-left and the front sheet down-right, whose tooltip and accessible name are "Explorer", and the existing source-control icon whose accessible name is "Source Control". That mark MUST NOT be a folder and MUST NOT be a tree. That accessible name MUST remain "Source Control". Its tooltip MUST always include the text "Source Control". When no changes are open and no sync text applies under `Git sync indicators`, the tooltip MUST be exactly "Source Control". Otherwise it MUST have the form of the workspace tab tooltip, one fact per line with its mark: the title "Source Control", then, when changes are open, each visible section as "{title} ({count})" in the color of its change pill, in section order. Empty sections MUST be omitted from the tooltip. When the current branch is ahead or behind its present upstream under `Git sync indicators`, the tooltip MUST add a last line with `{ahead} to push` and `{behind} to pull`, omitting a zero count and joined by " · ". The accessible name MUST stay exactly "Source Control". The files mark's tooltip and accessible name MUST stay "Explorer". Those names MUST NOT swap. The source-control icon MUST stay the rightmost, and the files mark MUST sit immediately to its left with a 4px gap. The head line and the root name MUST clip before both icons. The active view's icon MUST use the existing selected fill, and the other icon MUST NOT. Activating the active icon MUST NOT switch away. Activating the other icon MUST switch only the explorer body. While the file tree is showing, the header title MUST be `EXPLORER` and the header MUST show the root name. While the git view is showing, the header title MUST be `REPOS` in the same section-label treatment as `EXPLORER`, the header MUST show the head line in place of the root name, and the root name MUST NOT be shown. Each icon MUST NOT hide the explorer, change the left surface, or replace the window Explorer toggle, which remains the hide and restore control. Both icons MUST remain icon-only actions with a visible focus state and MUST NOT be text buttons. When the folder is not a known git worktree, the header MUST show neither icon. Ring colors MUST still apply to the source-control icon in both views. The files mark MUST NOT be recolored by those rings. The source-control icon MAY carry the sync carets of `Git sync indicators` inside its target, which MUST NOT change its size, position or names; the files mark MUST NOT carry them.

#### Scenario: Known worktree shows both icons

- Given the explorer root is a known git worktree and the file tree is showing
- When the explorer header is inspected
- Then a files mark named "Explorer" sits immediately left of the source-control icon named "Source Control" with a 4px gap, the source-control icon is rightmost, the files mark uses the selected fill, the source-control icon does not, the names do not swap, the root name clips before both icons, the header title is `EXPLORER`, and no text action button is shown

#### Scenario: Explorer header icon is a files mark

- Given a known git worktree
- When the explorer header is shown
- Then the left icon is two offset rounded sheets, the back sheet up-left and the front sheet down-right, not a folder and not a tree; its tooltip and accessible name are "Explorer"; and it sits immediately left of the source-control icon with a 4px gap

#### Scenario: The other icon switches only the explorer body

- Given both icons are visible and the file tree is showing
- When the user activates the files mark, then activates the source-control icon, then activates the source-control icon again
- Then the first activation does not switch away; the second makes the body the git view, gives the source-control icon the selected fill, and leaves the files mark without that fill, with the title `REPOS` and the head line in place of the root name, and that head line clips before both icons; the third activation does not switch away; the names stay "Explorer" and "Source Control"; the explorer stays visible; the left surface is unchanged; and the window Explorer toggle still hides and restores the explorer

#### Scenario: Unknown folder has neither icon

- Given the explorer root is not a known git worktree
- When the explorer is shown
- Then neither the files mark nor the source-control icon is present, the body is the file tree, and the header title remains `EXPLORER`

#### Scenario: Ring colors stay on the source-control icon

- Given a known git worktree with a new change, first while the file tree is showing and then while the git view is showing
- When the header icons are shown
- Then only the source-control icon uses the ring colors in both views, and the files mark is not recolored

#### Scenario: Sync carets stay on the source-control icon

- Given a known git worktree with one modified change whose branch is 2 ahead and 3 behind its upstream
- When the explorer header is shown with the file tree and the source-control icon is hovered
- Then the source-control icon shows both carets, the files mark shows none, both icons keep their size, position and names, and the tooltip has the lines "Source Control", "Changes (1)" and "2 to push · 3 to pull"

### Requirement: Source-control ring colors

The source-control toggle is the three-ring branch glyph, not the linked-worktree icon. Its highest ring MUST use `SUCCESS` only when at least one new change is open. A new change is an untracked path or a staged add. Its vertically middle ring MUST use `WARNING` only when at least one modified change is open. Its lowest ring MUST use `ERROR` only when at least one deleted change is open. A ring with no open change of its type MUST keep the icon's original color. The three rings MUST be colored independently. A clean repository MUST leave all three rings in the original color. The stem and curve MUST stay the original color. A renamed change MUST NOT light a ring. A conflict MUST light the lowest ring in `ERROR`, because that kind already uses `ERROR` and the glyph has no fourth ring. These ring colors MUST remain visible when the icon is selected or at rest, and the selected treatment MUST NOT replace them. A ring that uses `SUCCESS`, `WARNING`, or `ERROR` MUST fill its center while the source-control icon is hovered or while it has the selected fill. A ring that kept the original color MUST stay hollow in both states. When the icon is neither hovered nor selected, every ring MUST be hollow. The stem and curve MUST stay unfilled. The linked-worktree icon and the files mark MUST NOT be recolored by this rule. Ring colors MUST still apply to the source-control icon while either view is showing.

#### Scenario: Source-control rings follow open changes

- Given a known worktree with a new change, a modified change, and a deleted change, then the same worktree with only a modified change, then a clean repository
- When the source-control icon is shown
- Then the highest ring is `SUCCESS` only while a new change is open, the vertically middle ring is `WARNING` only while a modified change is open, and the lowest ring is `ERROR` only while a deleted change is open; each other ring keeps the original color; the clean repository leaves all three rings in the original color; and the stem and curve stay the original color

#### Scenario: Rename and conflict use the existing rings

- Given only a renamed change, then only a conflict
- When the source-control icon is shown
- Then a rename leaves all three rings in the original color, and a conflict lights only the lowest ring in `ERROR`

#### Scenario: Linked-worktree icon stays uncolored

- Given a linked worktree with open changes
- When the linked-worktree icon and the source-control icon are shown
- Then only the source-control rings use the status colors, and the linked-worktree icon keeps its original color

#### Scenario: Hover fills a colored ring

- Given a source-control icon whose highest ring uses `SUCCESS`, whose vertically middle ring kept the original color, and whose lowest ring uses `ERROR`
- When the icon is hovered, then the pointer leaves it while the icon stays selected
- Then only the `SUCCESS` and `ERROR` rings fill their centers during the hover and while the selected fill remains after the pointer leaves; the original-color ring stays hollow; and the stem and curve stay unfilled

#### Scenario: Selected fill keeps a colored ring filled

- Given a source-control icon with the selected fill, a `SUCCESS` ring, and a ring that kept the original color, and that icon is not hovered
- When the icon is shown, then the selected fill is removed
- Then the `SUCCESS` ring stays filled while the selected fill is active, the original-color ring stays hollow, every ring is hollow once the icon is neither hovered nor selected, and the stem and curve stay unfilled

#### Scenario: Selected treatment keeps the ring colors

- Given a known worktree with a new change, a modified change, and a deleted change, first with the source-control icon at rest and then with that icon selected while the git view is showing
- When the source-control icon is shown in each state
- Then both states keep the highest ring `SUCCESS`, the vertically middle ring `WARNING`, and the lowest ring `ERROR`, and the selected treatment does not replace those colors

### Requirement: Git view head label

While the git view is showing, the head line MUST appear in the explorer header beside the `REPOS` title, and the git-view body MUST NOT repeat it. The head line MUST show the current branch name when HEAD is attached, and an 8-character commit id when HEAD is detached. It MUST NOT show the words "Detached HEAD". Hovering a shown commit id MUST show the commit subject. If the subject is empty, the hover MUST still show the id. The commit subject MUST remain available on hover when that id line is truncated.

When the checkout is a linked worktree, a small monochrome linked-worktree icon MUST appear immediately before the head line (as a separate hover-only element outside the `Switch branch` button), and the header MUST NOT append the worktree folder name after the head text. Hovering that linked-worktree icon MUST say that it is a linked worktree and MUST include the worktree folder name, and MUST NOT replace the commit-subject hover on a shown commit id or the `Switch branch` tooltip on the head control. A worktree that is not linked MUST show the branch or 8-character commit id and MUST NOT show a linked-worktree icon or a worktree name. When the head line does not fit, it MUST truncate and MUST keep the full visible line available on hover.

#### Scenario: Attached branch without a linked label

- Given a known git worktree that is not a linked worktree and whose HEAD is attached to a branch
- When the git view is shown
- Then the header shows that branch name, does not replace it with a commit id, does not show the words "Detached HEAD", and shows no worktree icon and no worktree name; the title is `REPOS`, the root name is not shown, and the git-view body does not repeat the head line

#### Scenario: Linked worktree shows icon before head without repeating folder name

- Given a linked worktree in folder `feat-worktree-repos-view` whose branch is `feat/worktree-repos-view`, and separately a linked worktree in folder `linked` whose branch is `feature`
- When the git view is shown for each and the linked-worktree icon is hovered
- Then each header shows the small monochrome linked-worktree icon before the branch name only (never appending the folder name after the branch), and hovering the icon says it is a linked worktree and includes the folder name while hovering the branch name shows `Switch branch`

#### Scenario: Detached linked worktree keeps commit subject and linked tooltip separate

- Given a linked worktree in folder `linked` whose HEAD is detached at `fb16d0ee` with commit subject "Fix the header"
- When the git view is shown, the linked-worktree icon is hovered, and the commit id is hovered
- Then the header shows the small monochrome linked-worktree icon before `fb16d0ee` only (no folder name appended, no "Detached HEAD"), hovering the icon says it is a linked worktree and includes `linked`, and hovering `fb16d0ee` shows `Switch branch` and "Fix the header"

#### Scenario: Detached HEAD shows a short commit id

- Given a known git worktree whose HEAD is detached, whose 8-character commit id is `fb16d0ee`, and whose commit subject is "Fix the header"
- When the git view is shown and the head line is hovered, including when that line is truncated
- Then the header shows `fb16d0ee`, does not show the words "Detached HEAD", the hover shows "Fix the header", the full visible line remains available, the title is `REPOS`, the root name is not shown, and the git-view body does not repeat the head line

#### Scenario: Empty commit subject still shows the id

- Given a detached HEAD whose 8-character commit id is `fb16d0ee` and whose commit subject is empty
- When the head line is hovered
- Then the hover shows `fb16d0ee` and the header does not show the words "Detached HEAD"

#### Scenario: Git view header shows REPOS and the head line

- Given the file tree is showing for a known git worktree whose HEAD is attached to a branch
- When the user opens the git view, then returns to the file tree
- Then the git-view header title is `REPOS` in the same section-label treatment as `EXPLORER`, the header shows the branch head line and does not show the root name, the git-view body does not repeat the head line, and the file tree restores the `EXPLORER` title and the root name

### Requirement: Grouped changes

The git view MUST present changes in the sections "Merge Changes", "Staged Changes", "Changes", and "Untracked", in that order. A section with no rows MUST be omitted and MUST NOT show a zero. Each visible section title MUST be "{title} ({count})", for example "Changes (5)". The view MUST NOT present the changes as one flat list and MUST NOT show a commit box. A repository with no listed changes MUST show "No changes". Ignored paths MUST NOT be listed and MUST NOT mark a folder or a file row. A path that is both staged and unstaged MUST appear in both "Staged Changes" and "Changes", each with that side's status dot. A conflicted path MUST appear in "Merge Changes" with a Conflict dot and MUST NOT also appear as an ordinary staged or unstaged row. Each row MUST show its path relative to the explorer root. The git view and the file-tree change dots MUST include only changes under the explorer root. A change outside that root MUST NOT be listed or marked. Status MUST be read with submodule content changes ignored (`--ignore-submodules=dirty`) under `Hardened read-only git reads`: a submodule whose recorded commit changed MUST be listed like any changed path, but a submodule whose only differences are uncommitted or untracked changes inside it MUST NOT be listed, counted or marked. This is a deliberate security trade-off, not a defect.

#### Scenario: Non-empty sections stay in order

- Given a known git worktree with a conflicted path, a staged path, an unstaged path, and an untracked path
- When the git view is shown
- Then the visible sections are "Merge Changes", "Staged Changes", "Changes", and "Untracked", in that order, and there is no commit box and no single flat list

#### Scenario: Empty sections are omitted

- Given a known git worktree whose only listed change is untracked
- When the git view is shown
- Then "Untracked" is shown and "Merge Changes", "Staged Changes", and "Changes" are omitted

#### Scenario: Clean repository

- Given a known git worktree with no listed changes
- When the git view is shown
- Then the view shows "No changes" and shows no change section, and the source-control tooltip is exactly "Source Control"

#### Scenario: Visible sections show their row counts

- Given the git view has two staged rows and one untracked row, and no other changes
- When the git view and the source-control tooltip are shown
- Then the visible titles are "Staged Changes (2)" and "Untracked (1)", empty sections are omitted from the view and the tooltip, the tooltip has exactly the lines "Source Control", "Staged Changes (2)" and "Untracked (1)", and the accessible name is exactly "Source Control"

#### Scenario: Tooltip lists visible section counts

- Given five rows in "Changes" and two rows in "Untracked", and no other changes
- When the git view and the source-control tooltip are shown
- Then the titles are "Changes (5)" and "Untracked (2)", and the tooltip has exactly the lines "Source Control", "Changes (5)" and "Untracked (2)"

#### Scenario: Tooltip uses parentheses and a middle dot

- Given one visible section with five rows, then that section plus an untracked section with two rows
- When each source-control tooltip is shown
- Then the first tooltip has exactly the lines "Source Control" and "Changes (5)", the second has "Untracked (2)" below them, and the accessible name stays exactly "Source Control"

#### Scenario: Partially staged file appears twice

- Given a file that has a staged change and a separate unstaged change
- When the git view is shown
- Then that file appears in "Staged Changes" and in "Changes", each with that side's status dot and kind tooltip

#### Scenario: Ignored path is omitted

- Given an ignored path inside the explorer root
- When the git view and the file tree are shown
- Then the ignored path is not listed in any section and does not mark a folder or a file row

#### Scenario: Changes outside the explorer root are omitted

- Given the explorer root is a subdirectory of a git worktree, with one change inside that root and one change outside it
- When the git view and the file tree are shown
- Then only the change under the explorer root is listed or marked

#### Scenario: Dirty submodule content is not listed

- Given a git worktree with submodule `libs/a` whose working tree has uncommitted and untracked changes but whose checked-out commit equals the recorded one, and submodule `libs/b` whose checked-out commit differs from the recorded one
- When the git view, the file tree and the Open workspace pills are shown
- Then `libs/b` is listed under "Changes" and counted as modified, and `libs/a` is not listed, not counted and does not mark its folder

### Requirement: Git-view row icon and status dot

Each git-view row MUST show the same file or folder icon used in the file tree, immediately before the path. It MUST NOT show a status letter. It MUST show one right-side status dot. A staged add and an untracked path MUST use New in `SUCCESS`. A modified path, including a type change, MUST use Modified in `WARNING`. A deleted path MUST use Deleted in `ERROR`. A conflicted path MUST use Conflict in `ERROR`. A renamed path, including a copied path, MUST use Renamed in `INFO`. A copied path MUST NOT use Conflict. The section title already separates a staged add from an untracked path. The dot tooltip MUST name that kind with "New", "Modified", "Deleted", "Renamed", or "Conflict", and that tooltip MUST be the non-color cue. The tooltip MUST be anchored at the dot, not at the far side of the row. Activating a file row MUST open that change's diff, or for a row in "Merge Changes" the working-tree file in the file view, as `Git change diff view` defines. Activating a directory row MUST NOT open a diff or a file view.

#### Scenario: Git-view row shows an icon and a status dot

- Given a git-view file whose kind is Modified, and a git-view directory
- When the rows are shown and the file's status dot is hovered
- Then each row shows the same file or folder icon used in the file tree immediately before the path, shows no status letter, and shows one right-side dot; the file dot is `WARNING` and its tooltip, anchored at the dot, says "Modified"; activating the file opens its diff and activating the directory opens nothing

#### Scenario: Kind tooltip replaces the painted letter

- Given an untracked path, a staged add, a type change, a deleted path, a conflicted path, and a copied path
- When the git view shows them
- Then the untracked path and the staged add use a New dot, the type change uses Modified, the deleted path uses Deleted, the conflicted path uses Conflict, and the copied path uses Renamed, not Conflict; none of the rows shows a status letter

#### Scenario: Status-dot tooltip is anchored at the dot

- Given a file-tree row and a git-view row that each show a status dot
- When each dot is hovered
- Then each tooltip is anchored at that dot, not at the far side of the row

### Requirement: File-tree change dot

A folder row in the file tree MUST show one right-side dot when that folder contains a change under the explorer root, including when the folder is collapsed. A file row that is already in the file tree and has a change under the explorer root MUST show one right-side dot with the same treatment as a folder. When the changes for that dot are one kind, it MUST use that kind's semantic color: New uses `SUCCESS`, Modified uses `WARNING`, Deleted and Conflict use `ERROR`, and Renamed uses `INFO`. When they are more than one kind, it MUST use `ACCENT`. The dot MUST expose a tooltip that names the present kinds using "New", "Modified", "Deleted", "Renamed", and "Conflict". A mixed tooltip MUST list only the present kinds, separated by ", ", in that order. The tooltip MUST be available so the dot is not the only cue, and it MUST be anchored at the dot, not at the far side of the row. An unchanged file row MUST show no dot. A deleted path that is not already a file-tree row MUST NOT get a fabricated row. A file-tree row MUST NOT show a status letter.

#### Scenario: Single-kind folder dot

- Given a folder whose only contained change is a deletion, including when that folder is collapsed
- When the file tree shows the folder
- Then the folder shows a dot in `ERROR`, the dot tooltip says "Deleted", and file-tree rows show no status letter

#### Scenario: Mixed-kind folder dot

- Given a folder that contains both a new path and a modified path
- When the file tree shows the folder
- Then the folder shows one dot in `ACCENT`, and the dot tooltip says "New, Modified"

#### Scenario: Folder without changes has no dot

- Given a folder that contains no change under the explorer root
- When the file tree shows the folder
- Then the folder shows no change dot

#### Scenario: Changed file row shows one dot

- Given the file tree already shows a file whose only change kind is Modified, and an unchanged file
- When the file tree is shown
- Then the changed file shows one right-side dot in `WARNING`, its tooltip says "Modified", the unchanged file shows no dot, and neither row shows a status letter

#### Scenario: Deleted path not in the tree has no row

- Given a deleted path under the explorer root that is not already a file-tree row
- When the file tree is shown
- Then no fabricated row is added for that path

### Requirement: Status failure does not block the file tree

A failed, missing, or unfinished status read MUST NOT block, replace, or disable the file tree. The file tree MUST remain usable, and the user MUST be able to return to it. When the git view is showing and no status snapshot is available yet, the view MUST show "Reading changes…". When the git view is showing and no status snapshot is available because the read failed, the view MUST show "Git status unavailable". Those messages MUST appear in the git view, not as a blocker over the file tree. When the folder is not a known git worktree, the header MUST show neither icon and the file tree MUST be shown.

#### Scenario: Pending read leaves the file tree available

- Given a known git worktree whose status snapshot is not yet available
- When the git view is showing
- Then the git view shows "Reading changes…", and the user can return to a usable file tree

#### Scenario: Failed read leaves the file tree available

- Given a known git worktree whose status read failed and no status snapshot is available
- When the git view is showing, and the user then returns to the file tree
- Then the git view shows "Git status unavailable", and the file tree is usable after the return

#### Scenario: Missing git does not block the file tree

- Given the status cannot be read because the folder is not a known git worktree
- When the explorer is shown
- Then neither icon is present, the file tree is shown, and no status failure blocks the tree

### Requirement: Per-workspace view choice

The choice between the file tree and the git view MUST be remembered separately for each open workspace. Switching to another workspace and back, or hiding and restoring the explorer, MUST keep that workspace's choice. The choice MUST NOT be restored after that workspace is closed or after the application restarts. If the explorer root stops being a known git worktree, the body MUST return to the file tree and the header MUST show neither icon.

#### Scenario: Each workspace keeps its own choice

- Given two open workspaces, one showing the git view and one showing the file tree
- When the user switches from one workspace to the other and back
- Then each workspace shows the view it had before the switch

#### Scenario: Hide and restore keeps the choice

- Given a workspace showing the git view
- When the user hides the explorer and then restores it
- Then that workspace still shows the git view

#### Scenario: Restart does not restore the choice

- Given a workspace was showing the git view
- When the application is started again and that folder is opened
- Then the file tree is shown rather than the previous git-view choice

#### Scenario: Leaving a worktree returns to the file tree

- Given the git view is showing and the explorer root then stops being a known git worktree
- When the explorer updates
- Then neither icon is present and the body is the file tree

### Requirement: Open Workspace Screen

Made MUST present one Open workspace screen as the single surface for choosing a host and then either a folder and a launch program for a new workspace tab or a recent agent session to resume. It MUST be shown when the user activates the app-drawn `+` control, at startup with `--picker` (an explicit workspace path still takes precedence under the core `Workspace Launch` requirement), after the last workspace tab closes, and as the test-only smoke surface without a folder. Activating `+` MUST open this screen directly and MUST NOT show an intermediate menu, whether or not any integrated TUI is detected or any SSH server is saved. This screen is the surface the live contract calls the folder picker: every requirement this change does not modify that refers to the folder picker, picker, picker card, picker surface, picker list, picker rows, picker wordmark or add-workspace flow, or to the Open folder action, MUST be read as referring to this screen, its folder rows and the `+` control; a reference to choosing a row or item of the `+` menu or `+` new-tab menu MUST be read as activating the corresponding launch button of this screen.

The screen MUST be a card that grows with the window in both dimensions, inset from the window edges by 48px horizontally and 32px vertically in the wide layout and 16px horizontally and 12px vertically in the compact layout (below 900px width), except that its top edge MUST NOT enter the title-bar band of `Integrated Window Title Bar` (38px wide layout, 34px compact), so the top edge is the larger of the vertical inset and the band height, and the window backdrop shows around it; the card uses the conditional glass defined for it by `Calm Editor Visual System`. It carries the brand-only `MADE` wordmark and version, an icon-only Close X with tooltip, and Escape; it MUST NOT show a Back action. The card's Close X closes only this screen and never the window; the caption buttons of the title bar close the window on Windows and Linux and the native close button does on macOS. Escape (when no text field is being edited) and Close MUST return to the live workspace when one exists and otherwise open the default home/terminal fallback. Opening the screen, cancelling it and launching from it MUST leave every existing tab's shell, processes and state untouched. From top to bottom it MUST present the host bar, a notice line, and then, below the notice line, which is never part of a side, two sides laid out as `Open Workspace Recent Sessions` defines, which also says when the folder side stands alone: the folder side, with the folder navigation (toolbar with address bar, then folder tree), the git and worktree area when applicable, and the launch bar, and the sessions side. While the folder side is shown, the launch bar MUST remain visible without scrolling the screen at 1280×800 and 720×480, and at 720×480 the folder tree MUST keep at least four visible rows while the worktree list is shown. No local shell, explorer or TUI process and no remote terminal session MUST start before the user activates a launch button or a session row; selecting an SSH host MAY start that server's SSH connection and companion helper for browsing only, as SSH-12 defines. When a launch starts, the screen MUST close and the new tab MUST be selected once its runtime is ready; a launch that fails validation MUST keep the screen open with a contextual, non-blocking error.

The notice line MUST show, as text in `ERROR` color with an error glyph so it does not rely on color alone, every unresolved failure of the selected SSH host: its connection or authentication, host-key trust, staging consent, companion staging, opening the browse grant, and any browse operation (listing, address check or git read, but not a session list read, which `Open Workspace Recent Sessions` reports on its own side), for example `A packaged companion file is missing. Made did not start a local shell.`, as well as a failed connection test (SSH-01) and a launch that fails validation. While such a failure is unresolved the notice line MUST NOT be blank. Each notice MUST be dismissible through a keyboard-reachable close control and by Escape while the notice is focused, and MUST clear when another host is selected or when a later operation of the same kind succeeds. The host button's state badge, tooltip and accessible name MUST still reflect the failure after the notice is dismissed. With no failure, the notice line shows nothing and a successful operation adds no text.

When the screen opens, the selected host MUST be the host of the active workspace tab, or Local when no workspace is active or the active tab's server record no longer exists. Screen state (selected host, folder, worktree, address text, shown side, session filter) MUST NOT persist across app restart. Keyboard: Tab MUST move host bar → address bar → folder tree → worktree list (when shown) → launch bar → sessions side → Close, with the changes `Open Workspace Recent Sessions` makes for the compact layout; Cmd/Ctrl+Enter MUST activate the Terminal launch button for the current effective launch path while the folder side is shown. Folder rows, worktree rows and session rows convey focus and selection only by the inset `BG_SELECTED` fill plus `TEXT_PRIMARY` text with no outline, the same deliberate exception as picker rows; every other control on the screen MUST show its focus ring, expose a tooltip and accessible name when it is icon-only, and have a target of at least 24×24. No text on the screen MUST be below 10px.

#### Scenario: Plus opens the screen directly

- Given OpenCode, grok and claude are on the local PATH and two SSH servers are saved, then a variant with no TUI detected and no server saved
- When the user activates `+` by pointer and by keyboard (Enter or Space)
- Then the Open workspace screen opens in both variants, no menu is shown, the `+` tooltip and accessible name are `Open workspace`, and the live workspace keeps running

#### Scenario: One surface for startup, last-tab close and add-workspace

- Given Made started with `--picker`, then a window whose last tab was just closed, then a live workspace where the user activates `+`
- When the screen is shown in each case
- Then it is the same Open workspace screen with host bar, folder navigation, launch bar and sessions side; no Back action is shown in any case; and no shell, explorer or TUI process has started

#### Scenario: Cancel preserves the workspace

- Given a live local workspace with a running shell and a remote workspace tab
- When the user opens the screen, changes host and folder, then presses Escape, and separately opens it and activates Close X, and separately activates Close X with no workspace live
- Then no Back action is shown, Escape and Close X return to the workspace with its shell, scrollback, root and remote session untouched and nothing launched, and Close with no live workspace opens the default home/terminal fallback

#### Scenario: Compact layout keeps the launch bar visible

- Given a 720×480 window, a selected repository with five linked worktrees and three detected TUIs, then the same at 1280×800
- When the screen lays out
- Then, with the `Folder` side shown at 720×480, the host bar, address bar, at least four folder rows, the worktree list (scrolling within its own area) and the full two-row launch bar are visible without scrolling the screen, nothing clips or overlaps, and every control is reachable by keyboard in the documented Tab order

#### Scenario: Browse failure shows a dismissible error notice

- Given server A whose staged companion set is missing a packaged file, and Local
- When the user selects A, inspects the screen without color, dismisses the notice with its close control by keyboard, selects A again, then selects Local, and in a variant fixes the companion and retries
- Then the notice line shows `A packaged companion file is missing. Made did not start a local shell.` in `ERROR` color with an error glyph, A's badge, tooltip and accessible name show the failure, the notice closes by its control and by Escape while focused while A's badge still shows the failure, it reappears on reselecting A while the failure is unresolved, it clears when Local is selected and after the successful retry, and no notice text appears for any success

#### Scenario: Card grows with the window and keeps margins

- Given the screen at 720×480, 1280×800 and 1920×1200
- When the window is resized between those sizes
- Then the card grows and shrinks in both dimensions, keeps 16px horizontal margins in the compact layout and 48px in the wide layout, 12px and 32px side and bottom margins, and a top edge below the 34px or 38px title-bar band, with the backdrop visible around it, and at 720×480, with the `Folder` side shown, at least four folder rows and the whole launch bar stay visible

#### Scenario: Default host follows the active tab

- Given an active remote tab on server A, then an active local tab, then no active workspace, then an active tab whose server record was removed
- When the screen opens in each case
- Then the selected host is A, then Local, then Local, then Local

#### Scenario: The title-bar band stays above the card

- Given the Open workspace screen shown at startup, after the last tab closes and from `+`, at 720×480 and 1280×800, on macOS, Windows and Linux
- When the screen lays out and the user drags an empty part of the band, activates the card's Close X, and on Windows and Linux activates the Close window caption button
- Then the band with the traffic lights or caption buttons is above the card with no overlap, the band drags the window, the card's Close X returns to the workspace without closing the window, and the caption button closes the window

### Requirement: Open Workspace Host Bar

The top of the Open workspace screen MUST show one row of host buttons: Local first, always present and never removable, then one button per saved SSH server in saved-record order, then a `+ Add host` button last. Exactly one host MUST be selected; the selected host button uses the inset `BG_SELECTED` fill and `TEXT_PRIMARY` text and the others the shared hover treatment. Each host button MUST show a leading 16px host-kind icon, the host name, and the host address on a second line in monospace secondary text. The Local icon MUST be an app-drawn computer glyph and the SSH icon an app-drawn server glyph whose shapes differ, so the host kind never relies on color alone. Local MUST show the name `Local` and the local machine's host name as address, or `This computer` when the host name cannot be resolved. An SSH host MUST show its saved display name and the address `[user@]host[:port]` from its record, with the user only when set and the port only when set. Names and addresses that do not fit MUST be truncated with an ellipsis, and the tooltip and accessible name MUST give the kind, full name and full address.

Each SSH host button MUST show its connection state as a small status glyph plus text in its tooltip and accessible name: `Not connected`, `Connecting`, `Connected`, `Host key approval needed`, `Authentication cancelled` or `Connection failed: <reason>`; Local shows no connection state. Each host button, Local included, MUST show the marks of the catalog TUIs detected on that host, in alphabetical catalog order (Antigravity, Claude Code, Codex, Grok Build, OpenCode), at 12px after the name, omitting undetected programs; while that host's detection has not completed it shows no marks and its tooltip says detection is pending. Detection results of one host MUST NOT be shown on another.

When the buttons exceed the screen width the row MUST scroll horizontally with the floating overlay scrollbar rule (hidden at rest, zero allocated width), MUST NOT wrap, MUST keep the selected and the focused host in view, and `+ Add host` MUST remain reachable. Left/Right MUST move focus within the row and Enter/Space MUST select the focused host or activate `+ Add host`. Selecting a host MUST reset the folder navigation to that host's start folder (Local: the current user's home directory, or the process working directory when no home is usable; SSH: the record's initial remote directory, else the remote user's home directory as reported by the server), clear the worktree selection, and show that host's launch buttons. SSH host management actions are owned by SSH-01.

#### Scenario: Local first and distinguishable kinds

- Given two saved SSH servers, `prod` with user `deploy`, host `prod.example.org` and port 2222, and `lab` with host alias `lab` only
- When the screen opens
- Then the host bar shows Local first with the computer glyph, `Local` and the machine host name, then `prod` with the server glyph and `deploy@prod.example.org:2222`, then `lab` with `lab`, then `+ Add host`; Local and SSH glyphs differ in shape, and each tooltip and accessible name states the kind, name and address

#### Scenario: Per-host state and detected TUIs

- Given Local has OpenCode and claude detected, server A is connected with grok detected, and server B failed authentication
- When the host bar is inspected without color
- Then Local shows the OpenCode and Claude Code marks, A shows the Grok Build mark and a connected state glyph with `Connected` in its tooltip, B shows no marks and a failure glyph with `Connection failed:` and the reason in its tooltip, and no host shows another host's marks

#### Scenario: Many hosts scroll instead of wrapping

- Given twelve saved SSH servers at 720×480
- When the user moves focus with Left/Right through the host bar to `+ Add host` and back
- Then the row never wraps, the focused host scrolls into view, no scrollbar is painted at rest, and `+ Add host` is reachable

#### Scenario: Selecting a host resets navigation

- Given Local is selected with a nested folder and a worktree selected, and server A has initial remote directory `/srv/app`
- When the user selects A, then server B with no initial directory
- Then the tree re-roots at `/srv/app` on A with no selection and no worktree selection, then at B's remote home directory, and the launch bar shows each server's own buttons

### Requirement: Open Workspace Folder Navigation

Below the host bar the screen MUST show a toolbar with Up and Refresh icon actions and an editable address bar, and below it an inline expandable folder tree of the selected host rooted at the current root. The tree MUST keep the realized picker tree behavior except row height and disclosure mark: the root's child folders appear as depth-0 rows; expanding inserts child folders below their parent indented 14px per depth and keeps every ancestor visible; collapsing removes only that subtree; rows are 24px high, the same height as the main Explorer tree rows (the realized picker used 32px), with a 4px inset, radius-6 `BG_HOVER` hover and inset `BG_SELECTED` selected fills, primary selected text, an app-drawn thin stroked disclosure chevron (an open polyline with no fill, about 8px tall and 4px deep, about 1.25px stroke with round caps, `TEXT_TERTIARY` at rest and `TEXT_SECONDARY` on hovered or selected rows, pointing right when collapsed and down when expanded, optically centered on the label) in place of the realized picker's filled triangle, and no row or container focus outline; selection is one flattened visible-row index; clicking a folder selects it and toggles its expansion, and a double-click toggles once and never launches; Up/Down move the visible-row selection (first/last from no selection), Right expands the selected folder or selects its first child when expanded, Left collapses it or selects its parent row when collapsed, Enter toggles expansion without launching, and Backspace or the Up action re-roots to the parent directory and clears expansion and selection; re-rooting starts the list at the top; expanding or moving selection reveals the row with minimal scrolling that keeps the visible ancestor chain when it fits; Refresh re-reads the root and every expanded directory, preserving valid expansion and selection by path and pruning removed paths; each directory read keeps the 1000-entry cap with the existing truncation notice; an unreadable child stays collapsed with a non-blocking error; the tree uses the floating overlay scrollbar and stays operable with thousands of rows.

The launch target MUST be the selected folder row, or the current root when nothing is selected. The address bar MUST show the launch target's full path in `TEXT_PRIMARY` monospace on an inset `BG_SELECTED` field with no border and a full-path tooltip, and MUST follow the launch target. The address bar MUST be editable: clicking it or focusing it and typing enters edit mode with the text selected, and the user can type or paste a path. Enter MUST navigate: surrounding whitespace and trailing separators are ignored, and when the text is an absolute path to an existing readable directory on the selected host the tree MUST re-root at that directory with no selection or expansion, the list at the top, and that directory as the launch target. A relative, nonexistent, unreadable or non-directory path MUST leave the root, selection and launch target unchanged, keep the typed text for correction, and show an inline non-blocking error naming the reason (`Path must be absolute`, `Folder not found`, `Folder is not readable` or `Not a folder`). Escape while editing MUST restore the launch target's path and leave edit mode without closing the screen. For an SSH host the path MUST be checked on that server under SSH-12 and MUST NOT be resolved against the host filesystem. The former `Use current folder` and `Open selected folder` actions are replaced by the launch bar.

#### Scenario: Tree behavior carried from the picker

- Given a selected host folder with child and grandchild folders and more than 1000 entries in one directory
- When the user clicks, double-clicks, uses Up/Down/Right/Left/Enter/Backspace, refreshes and re-roots
- Then rows are 24px high (not the former 32px), each folder shows the thin stroked chevron (no fill) pointing right when collapsed and down when expanded, `TEXT_TERTIARY` at rest and `TEXT_SECONDARY` when hovered or selected, optically centered on the label, and indentation, fills, single flattened selection, minimal reveal scrolling, refresh preservation, the 1000-entry cap notice and the unreadable-child error behave as the realized picker tree did, and no workspace is launched by any of these actions

#### Scenario: Pasting a full path jumps to it

- Given Local is selected with the tree rooted at the home directory
- When the user pastes `/Users/me/Repos/made/` with a trailing space into the address bar and presses Enter
- Then the tree re-roots at `/Users/me/Repos/made` with no selection, the list starts at the top, the address bar shows that path, and the launch target is that folder

#### Scenario: Invalid address keeps state

- Given a tree with a selected folder
- When the user enters `Repos/made`, then a path that does not exist, then a path to a regular file, then an unreadable directory, then presses Escape
- Then each attempt shows its inline reason (`Path must be absolute`, `Folder not found`, `Not a folder`, `Folder is not readable`), the root, selection and launch target never change, the typed text stays editable, and Escape restores the launch target path without closing the screen

#### Scenario: Launch target follows selection

- Given a tree rooted at `/work` with no selection
- When the user selects `/work/api`, then clears the selection by re-rooting with Up
- Then the address bar and launch target show `/work/api`, then the new root `/`

### Requirement: Open Workspace Launch Bar

Below the folder navigation and the git and worktree area the folder side MUST show a launch bar in its footer, which spans that side only, of a target row and a button row. Row 1 MUST be the launch target display, left-aligned at the footer's content inset: the label `Launch in`, the git indicator when applicable, the effective launch path in monospace, middle-ellipsized when it does not fit, with the full path in its tooltip and accessible name, and the change pills when they are shown beside the indicator. Row 2 MUST hold the launch buttons, horizontally centered in the footer, each with a 16px leading icon and a text label. When the buttons do not fit the footer width in one line they MUST wrap onto a second centered line in the same order, divided so that the first line holds half of them, rounded up, or as many more as the second cannot take; when they do not fit in two lines, or a second line would leave fewer than four visible folder rows with a worktree list and the `New worktree` form open, the program buttons MUST instead show only their icon, with their name in the tooltip and accessible name and a target of at least 24×24, on one line, while `Terminal` keeps its label. This choice MUST depend only on the window size and the detected programs, never on the folder, repository, form or notices of the moment, so the buttons keep their form while the user browses. The rows MUST never overlap, row 1 MUST never exceed the footer width, and the buttons MUST NOT move when the path, git indicator or pills change: when space is short the path MUST shorten first, and pills that still do not fit MUST be hidden from the end of row 1, with the git indicator's tooltip and accessible name then listing the hidden counts. `Terminal`, with the app-drawn terminal glyph, MUST be first and always present; then one button per integrated TUI detected on the selected host, in alphabetical catalog order Antigravity (`antigravity.svg`), Claude Code (`claude-code.svg`), Codex (`codex.svg`), Grok Build (`grok.svg`), OpenCode (`opencode.svg`), omitting programs not detected on that host. The effective launch path MUST be the selected worktree when the worktree list is shown, otherwise the launch target. Launch buttons MUST be enabled only when there is an effective launch path and, for an SSH host, while that server is connected; a disabled button MUST say why in its tooltip. Launch buttons MUST be reachable by Tab and Left/Right and activate on Enter or Space. Every launch button, Terminal and each TUI alike, MUST share one identical style: radius 6, height 26px (24px in the compact layout), no border or stroke; at rest a `BG_SELECTED` fill with a `TEXT_SECONDARY` label; on hover an `ACCENT_TINT` fill with a `TEXT_PRIMARY` label; while pressed a `BG_HOVER` fill with a `TEXT_PRIMARY` label; and for keyboard focus the existing focus treatment of a 2px gap and a 1.5px `FOCUS` ring. Hover and pressed MUST change only the fill and label color. No launch button MUST receive accent, primary or other emphasis beyond that shared `ACCENT_TINT` hover, including an `ACCENT` fill, accent text, a different size or a distinct rest fill; Terminal is distinguished only by being first and by being the Cmd/Ctrl+Enter target. A disabled button keeps the same shape with reduced opacity and no hover change.

Activating `Terminal` for Local MUST open a new local workspace tab whose shell starts in, and whose explorer is rooted at, the effective launch path, with the existing confirmation semantics and process boundaries of the core `Workspace Launch` requirement. Activating a TUI button for Local MUST start that program as the catalog requirement for it defines, in a new tab whose launch folder and explorer root are the effective launch path. Activating a button for an SSH host MUST start the corresponding SSH launch of SSH-01 bound to that server and the effective launch path. In every case the current tab MUST keep running and no further selection surface is shown. Launching MUST NOT wait for pending git or worktree reads.

#### Scenario: Terminal first, then detected TUIs in catalog order

- Given Local with OpenCode, grok and claude on PATH, then Local with only claude, then server A with only grok detected
- When each host is selected
- Then the launch bar is Terminal, OpenCode, Grok Build, Claude Code; then Terminal, Claude Code; then Terminal, Grok Build; each button shows its 16px mark and label

#### Scenario: Local terminal launch in the chosen folder

- Given a live tab and Local selected with launch target `/work/api` and no worktree list
- When the user activates Terminal, or presses Cmd/Ctrl+Enter
- Then a new tab opens whose shell cwd and explorer root are `/work/api`, the previous tab keeps running, and the screen closes

#### Scenario: Local TUI launch in the chosen folder

- Given Local selected with launch target `/work/api` and claude on PATH
- When the user activates Claude Code
- Then Made starts claude's absolute path with no arguments directly as the child of a new tab whose launch folder and explorer root are `/work/api`, with no shell first, and the current tab keeps running

#### Scenario: Launch buttons share one quiet style

- Given Local selected with OpenCode, grok and claude detected
- When the launch buttons are inspected at rest, hovered, pressed and keyboard-focused
- Then Terminal, OpenCode, Grok Build and Claude Code have the same radius 6 and 26px height (24px compact) with no border or stroke, rest is `BG_SELECTED` with a `TEXT_SECONDARY` label, hover is `ACCENT_TINT` with a `TEXT_PRIMARY` label, pressed is `BG_HOVER` with a `TEXT_PRIMARY` label, keyboard focus shows the 2px gap and 2px `FOCUS` ring, no button uses an accent or primary treatment, Terminal is first, and Cmd/Ctrl+Enter activates Terminal

#### Scenario: Target row left-aligned and buttons centered

- Given a 720×480 window and then 1280×800, Local selected with a short path and then a 200-character effective launch path in a repository without linked worktrees that has conflicted, staged, modified and untracked changes, and three detected TUIs
- When the launch bar lays out and the path changes between the short and the long one
- Then, in the folder side, row 1 starts at the footer's content inset with `Launch in`, the git indicator, the path in monospace middle-ellipsized with the full path in its tooltip and accessible name, and the pills that fit; row 2 shows Terminal, OpenCode, Grok Build and Claude Code centered in the footer at their normal size; the buttons do not move when the path changes, nothing overlaps or exceeds the footer, and at 720×480 at least four folder rows and the whole launch bar stay visible

#### Scenario: Remote launch is disabled until connected

- Given server A is selected and still connecting
- When the user inspects the launch bar
- Then Terminal and any shown TUI buttons are disabled with a tooltip saying the server is not connected, and Local remains selectable

#### Scenario: Launch buttons fit half the card

- Given Local with all five programs detected at 900×600, 1280×800, 1920×1200 and 720×480, with and without a worktree list
- When the folder side lays out
- Then, unchanged by selecting a repository or opening the `New worktree` form, the six buttons are on one centered line where they fit, else on two balanced lines in catalog order, else on one line with icon-only program buttons whose tooltips and accessible names give the program; at least four folder rows stay visible while that form is closed, and nothing clips, overlaps or enters the sessions side

### Requirement: Open Workspace Recent Sessions

<!-- specs/made-ui-ux.md -->
The Open workspace screen MUST offer, beside its folder side, a sessions side: one list that merges the recent resumable sessions of every integrated agent program detected on the selected host, newest first by the time of last activity. The list MUST belong to the selected host alone: Local lists this computer's sessions and an SSH host lists that server's, with the same rows, order, states and actions, and sessions of one host MUST NOT be shown under another. Subagent and child sessions, sessions the program marks archived or deleted, and sessions of non-interactive (headless) runs MUST NOT be listed. A conversation that the user began in Made's chat (`specs/chat-view.md`) is interactive and MUST be listed like one begun in the program's own interface, although some programs record it as a run without an interface. The list MUST hold at most the 200 most recent sessions of the host; when more exist, a quiet last line MUST say `Showing the 200 most recent sessions`. A session can be deleted as `Open Workspace Session Deletion` defines; Made MUST NOT offer to archive, rename or otherwise change one.

The sessions side MUST NOT be shown while the detection of programs on the selected host has finished and found none: the folder side then takes the whole area in both layouts, with no dividing line and no switch, and no session store is read. Until that detection finishes, and for an SSH host that is not connected, the side stays, so the screen changes at most once, when the answer is known.

In the wide layout (900px and wider) the area below the host bar and the notice line MUST be divided into two equal halves by one `BORDER_HEADER` line: the folder side (toolbar, folder tree, worktree area and launch bar) at the left and the sessions side at the right, each filling the height of that area. In the compact layout the two sides MUST share the area, one shown at a time, chosen by a two-segment switch labeled `Folder` and `Recent sessions`, 24px high and centered in the card's brand row so that it takes no height from the sides, with `Folder` selected when the screen opens; when the row is too narrow the `Open workspace` title MUST give way to the switch; switching MUST NOT lose the folder, worktree, address, filter or list position of either side. The chosen segment MUST be kept while the screen stays open, including across host changes and resizes between layouts.

The sessions side MUST have a header the height of the folder toolbar with the title `Recent sessions`, a filter field with the placeholder `Filter sessions`, and an icon-only `Refresh sessions` action. Each session MUST be one row, 44px high (40px compact), with the inset, radius-6 `BG_HOVER` hover and `BG_SELECTED` selected fills of the folder rows and no border, separator, badge or pill, holding: the 16px mark of the program it came from in a leading slot, centered on the row; the session title on the first line at 13px in `TEXT_SECONDARY` (`TEXT_PRIMARY` when hovered or selected), end-ellipsized; the age right-aligned on the first line in `TEXT_TERTIARY`; and on the second line, at 10.5px in `TEXT_TERTIARY`, the session's folder in monospace, middle-ellipsized, with the home folder of that host shortened to `~`, followed by the branch when one is recorded. The folder MUST shorten before the branch, a branch MUST take at most 40% of the line, and the title, age, folder and branch MUST NOT overlap. The age MUST read `now` under one minute, then `<n>m`, `<n>h` under 24 hours, `<n>d` under 7 days, and otherwise the local month and day, with the year when it is not the current one. The row's tooltip and accessible name MUST give the program name, full title, full folder path, branch and the full local date and time, so neither the program nor any shortened text relies on the image or on color. The branch is the one the program recorded for the session; Made MUST NOT read git for it, and MUST show no placeholder when none is recorded. Ages MUST be computed when a frame is painted and MUST NOT schedule frames of their own.

The title MUST be the name the user gave the session, else the title the program generated, else the short label the program itself would show for it, which can be the start of the first prompt, with that label cut to at most 120 characters, else `Untitled session`. Any title longer than 1,000 characters MUST be cut there, and that is the full title of this requirement. Titles, folders and branches MUST be treated as untrusted text and sanitized as session titles are elsewhere in Made before they are shown.

The filter MUST match, without regard to case, every typed word against the title, folder, branch and program name of the loaded sessions, and MUST update as the user types. Escape in a filter with text MUST clear the text, and in an empty filter MUST leave the field; both keep the screen open.

The states of the list MUST be: `Loading sessions…` while a first read runs; the rows; `No recent sessions` when every read succeeded and found none; `Looking for agents…` while the detection of programs on that host has not finished; `No sessions match “<filter>”`; and, for an SSH host that is not connected, `Connect to this host to see its sessions`, or `Connecting…` while it is connecting; `Sessions need Made's helper on this host` when it is connected but the helper is absent because its staging consent is pending or was refused or its staging failed; and `Update Made's helper on this host to see its sessions` when the helper lacks the session list. The last two MUST leave the consent, failure and update actions where SSH-06 and `Open Workspace Screen` put them. When the sessions of one or more programs cannot be read, the sessions of the others MUST be shown and one quiet line at the bottom of the side MUST name the programs that failed, for example `Could not read sessions from Codex`, with a warning glyph and the reason in its tooltip; when all of them fail that line stands in place of the list. A failed session read MUST be reported only there and MUST NOT use the notice line, block browsing or launching, or be shown as an empty list.

The list MUST be read when the screen opens, when another host is selected, when an SSH host becomes connected or its helper becomes available, when the detection of programs on the host finishes, and when the user activates Refresh. Rows MUST appear together, once every program has answered or its read has reached its time limit, so that rows never move under the pointer; a refresh MUST keep the present rows, selection and scroll position by session until the new ones replace them. Results for a previous host, connection or screen MUST be discarded.

Keyboard: Tab MUST reach the sessions side after the launch bar and before Close, in the order filter, Refresh, list, and then the trash of the selected row that `Open Workspace Session Deletion` shows while the list has the keyboard; in the compact layout the segment switch comes before the host bar and only the shown side is in the Tab order. While the folder side is hidden, no key MUST act on it: tree keys do nothing there and Cmd/Ctrl+Enter launches nothing. The switch MUST be operated with Left/Right and Enter or Space. In the list Up/Down, Home/End and Page Up/Page Down MUST move the selection and keep it in view, and Enter MUST open the selected session; Down in the filter MUST move to the first row. The list follows the deliberate exception of folder rows: selection by fill and text color, with no outline. It MUST scroll with the floating overlay scrollbar of the screen.

#### Scenario: Conversation begun in the chat
- Given one conversation of each of the five agents begun in Made's chat, and one headless run outside Made of each agent whose store marks such runs
- When the list is read, also after a restart of Made
- Then the five conversations are listed and the headless runs are not

#### Scenario: One merged list, newest first

- Given Local with all five programs detected and sessions of each at known times, among them a subagent session, an archived session and a headless run
- When the user opens the screen at 1280×800
- Then the area below the host bar shows the folder side and the sessions side as equal halves, one list holds the sessions of all five programs newest first, each with its program's mark, title, age and, on a quieter second line, folder and recorded branch, and the subagent, archived and headless sessions are absent

#### Scenario: Row text degrades cleanly

- Given sessions with a 300-character title, a 200-character folder, a 100-character branch, no branch, no title, and a title with control and bidirectional characters, at 900×600, 1280×800 and 720×480
- When the rows are laid out
- Then titles end-ellipsize, folders middle-ellipsize before the branch shortens, nothing overlaps or clips, the row without a branch shows no placeholder, the untitled one shows the program's own label or `Untitled session`, the unsafe characters are removed, and each tooltip and accessible name gives the program, full title, folder, branch and date

#### Scenario: Ages read naturally

- Given sessions last active 20 seconds, 5 minutes, 23 hours, 3 days, 40 days and 14 months ago
- When the list is painted, and the window then stays idle for five minutes
- Then the ages read `now`, `5m`, `23h`, `3d`, a month and day, and a month, day and year, and the idle window runs no frame because of them

#### Scenario: Filter

- Given a loaded list with sessions of several programs, folders and branches
- When the user types `made codex`, then a text nothing matches, then presses Escape twice
- Then only sessions matching both words remain, then `No sessions match` names the text, then the filter is empty with all rows back, then the field is left, and the screen is still open

#### Scenario: Loading, empty and partial failure

- Given in turn a host whose detection is running, one whose first read is running, one with programs and no sessions, one where Codex's store has an unknown format, and one where every store fails
- When the sessions side is shown
- Then it shows `Looking for agents…`, `Loading sessions…`, `No recent sessions`, the other programs' rows with `Could not read sessions from Codex` at the bottom, and the failure line alone, while the folder side stays usable and the notice line stays empty in every case

#### Scenario: No agent on the host

- Given Local with no program detected and server A with claude detected, at 1280×800 and 720×480, with `Recent sessions` chosen on A in the compact layout
- When the user opens the screen, selects A, and selects Local again
- Then on Local the folder side fills the area below the host bar with no dividing line, switch, filter or session list, Tab goes from the launch bar to Close, and Cmd/Ctrl+Enter launches Terminal; and on A both layouts are as for any host, with the chosen segment kept

#### Scenario: Rows do not move under the pointer

- Given a program that answers at once and another that never answers
- When the screen opens, and later the user refreshes with a row selected
- Then the rows appear once, when the slow program's time limit passes, with that program named as failed; and the refresh keeps the rows, selection and scroll position until the new list replaces them

#### Scenario: Compact layout switches sides

- Given the screen at 720×480 with a selected folder, a worktree list and a filter typed in the sessions side
- When the user switches between `Folder` and `Recent sessions` by pointer and by keyboard, selects another host, and widens the window to 1280
- Then one side is shown at a time with the requirements of `Open Workspace Screen` for the folder side intact, neither side loses its state by switching, the switch takes no height from either side, Cmd/Ctrl+Enter launches nothing while `Recent sessions` is shown, the chosen segment survives the host change, and the wide layout shows both sides

#### Scenario: Keyboard only

- Given the screen at 1280×800 with sessions loaded
- When the user presses Tab from the host bar to the end, moves in the list with Down, End and Home, and presses Enter
- Then focus passes address bar, folder tree, worktree list, launch bar, filter, Refresh, session list, the selected row's trash and Close in that order, the selection stays in view, and Enter opens the selected session

### Requirement: Open Workspace Session Resume

<!-- specs/made-ui-ux.md -->
Activating a session row, with one click or with Enter, MUST open that session: a new tab on the same host whose child is the program the session came from, started directly with no shell first, resuming exactly that session by its identifier, or, with the chat as remembered choice (CV-02 of `specs/chat-view.md`), a new tab in chat mode on exactly that session, with the session's own folder as launch folder and explorer root. The folder, worktree and host selections of the folder side MUST NOT affect it. No further selection surface MUST be shown, the current tab MUST keep running, and the screen MUST close when the launch starts, as for a launch button. Only one session MUST be opened by one activation, including a double click.

The rules of this requirement about the session, its folder and tabs that already have it apply to both modes; those about arguments and the program's interface apply to terminal mode. A resume launch MUST be the program's direct launch in everything but its arguments: the same resolved executable, environment contribution, plugin loading, session follow, tab presentation and exit behavior, on Local and on SSH. Its arguments MUST be only the program's documented resume option and the session identifier, with the additions that AIA-07 permits after a switch from the chat, each passed as a separate argument and never through a shell. A direct launch argument that opens another view, such as Grok Build's `dashboard`, MUST NOT be added. An identifier that is not 1 to 128 ASCII letters, digits, `-` or `_`, or that starts with `-`, MUST make the session unlisted. Launch buttons, tab-menu launches and programs typed in a shell MUST NOT be affected by this requirement.

When a tab of the same host is known to have that session open, Made MUST select that tab and close the screen instead of starting the session a second time. A tab is known to have it when its live program last reported that session, or when the tab was opened for that session and its program is still running and has not reported another one. When Made cannot know, it MUST start the session and leave any conflict to the program's own message in the terminal.

The folder MUST be checked on its host before the program starts. A session whose folder no longer exists MUST open like any other, since its program finds it by its identifier: the program starts in the home folder of that host's user, the session's folder stays the explorer root, and Made MUST NOT start it in any other folder, on another host or as a new session. This MUST hold also when the folder disappeared after the list was read, as found by the check before the launch. Its row MUST be shown at full strength, with `Folder not found` after a warning glyph in place of its branch, and that second line in `WARNING` instead of `TEXT_TERTIARY`, so that it does not rely on color alone; the folder starts where it does in every other row. A session whose folder exists but is not readable MUST be shown with reduced opacity, with `Folder is not readable` in place of its branch, and MUST NOT be activatable; it stays selectable by keyboard so its reason can be read. When the folder became unreadable after the list was read, or the program is no longer found, activating the row MUST keep the screen open with the reason in the notice line and start nothing. Made MUST NOT switch branches, create folders or worktrees or otherwise prepare the folder for a resume.

The rest of this paragraph applies to a tab whose session's folder was missing when its program was started or restarted; a folder removed while the program runs is handled as in any other tab. While that folder does not exist, the explorer MUST say `This folder no longer exists` with its path and offer Retry, and MUST NOT show another folder's content in its place. That the program runs in the home folder where it was started is not a navigation and MUST NOT move the explorer, whatever the follow rules of that program say; an OpenCode session that itself belongs to the home folder is one and MUST be followed. Once the program reports another folder the explorer MUST follow it as in any tab, from then on also into the home folder. When the session's folder exists again, Retry MUST show it. On Local the program's next report of it MUST show it too; on an SSH host a report MUST do so when it differs from that program's last one, or comes with a Grok Build prompt, and an OpenCode session needs Retry. When the program ends and a shell takes its place, the shell MUST start in a folder that exists, the home folder when the tab never left the missing one, and the explorer MUST follow it there.

Made MUST NOT resume a session on its own: not at startup, not on reconnect and not when a tab's program ends. When the user chooses the existing restart action of an ended tab that was opened for a session, it MUST start that same session again in the same folder, or in the home folder as above while that one does not exist, and MUST start nothing when it is not readable. A tab of an SSH host has no such restart.

#### Scenario: Resuming each program's session

- Given Local with one listed session of each of the five programs, all in `/work/api`, while the folder side has `/work/web` selected
- When the user activates each row
- Then each opens a new tab whose child is that program's absolute path with only its resume option and that session's identifier, in `/work/api` as launch folder and explorer root, with the environment of that program's launch button, no shell first, and Grok Build without `dashboard`; and the launch buttons still start the programs with their previous arguments

#### Scenario: An open session is selected, not duplicated

- Given a tab opened from the list for session A, a tab whose Claude Code reported session B, and a tab opened for session C whose program has since reported session D
- When the user activates A, B, C and D in turn
- Then A, B and D select their existing tab and start nothing, and C starts in a new tab

#### Scenario: Missing folder

- Given a session of each of the five programs whose folder was deleted before the list was read, and one whose folder is deleted after, on Local and on an SSH host
- When the user clicks each row
- Then the rows of the first are at full strength with a warning glyph beside `Folder not found`, each click opens one tab whose program resumes that session from the home folder, the explorer says that the session's folder no longer exists, and no folder is created

#### Scenario: Navigation from a missing folder

- Given a tab opened for a session whose folder no longer exists, whose program reports the home folder it was started in
- When the program then goes to another folder, and afterwards to the home folder
- Then the explorer keeps saying that the session's folder no longer exists until the program is in the other folder, and then shows that folder and afterwards the home folder

#### Scenario: Unreadable folder

- Given a session whose folder exists and cannot be read
- When the user clicks its row
- Then the row is dimmed with `Folder is not readable`, nothing starts and the screen stays open

#### Scenario: The program of a missing folder ends

- Given a tab opened for a session whose folder no longer exists, on Local and on an SSH host
- When its program exits cleanly, and another such Local tab, whose program ended otherwise, is restarted after its folder was created again
- Then in the first a shell starts in the home folder and the explorer shows that folder, and in the second the session starts in its own folder

#### Scenario: Hostile identifiers

- Given stores holding sessions whose identifiers are `--dangerously-skip-permissions`, `a;rm -rf ~`, `../../x`, an empty string and 200 characters long
- When the list is read
- Then none of them is listed and no process is started with them

#### Scenario: A double click opens one tab

- Given a listed session
- When the user double-clicks its row
- Then exactly one tab opens

### Requirement: Open Workspace Session Deletion

Made MUST let the user delete a listed session of the selected host, Local or SSH, from its row, with the controls and confirmation of a Worktrees row. While the pointer is on the row, or the row is selected and the list has the keyboard, a trash button MUST show at the right end of the row, centered on it, in place of the age; the title MUST NOT move, and the second line MUST end before the button. Delete, or Cmd+Backspace on macOS, on the selected row MUST act as its trash button. The trash MUST be offered for a session whose folder is missing or unreadable too, and MUST NOT be offered for the row that is being opened or while another deletion runs. Activating it MUST delete nothing: it MUST replace the row's text with `Delete “<title>”?`, ellipsized, beside a check and an x, with the program's mark kept, the keyboard on the check, and a tooltip saying that the session is permanently deleted from its program. Only the check deletes; it MUST ignore a press that began before it had been visible long enough to be seen, as other confirmations in Made do. The x and Escape MUST cancel and give the keyboard back to the list. Only one row asks at a time, a row that asks MUST NOT open its session, and the question MUST go away when its row leaves the list or another host is selected.

A confirmed deletion MUST delete exactly that session, with the subagent sessions and data its program deletes along with it, and nothing else. For Antigravity, Codex, Grok Build and OpenCode, Made MUST run the program's own documented deletion of one session, with the executable and environment of its direct launch, the identifier as a separate argument, no shell, no terminal and no input, and only the option that skips the program's own question, since the user already answered it. Claude Code has no such command, so Made MUST do what the deletion of Anthropic's own Agent SDK does and no more: remove the session's conversation file and the folder of the same name beside it, in every project folder of the store that holds that session, the conversation file last, so that a deletion cut short leaves the session listed. Links MUST NOT lead that removal outside the store, and a link MUST NOT be followed to delete what it names. An identifier that `Open Workspace Session Resume` refuses MUST NOT reach a deletion, nor one that is not a UUID for Claude Code and Codex, which name their sessions so. Made MUST NOT archive, rename or otherwise change a session, and MUST NOT delete one without that confirmation.

A session that is active is deleted only as `Active session deletion` defines; one that turns out to be active after the question was asked as a recent one MUST NOT be deleted, and the notice line MUST say that it is running. Made cannot know of an open session that no source of `Active session sources` reports.

The deletion MUST run off the UI thread and end within 60 seconds, showing a busy mark in place of the trash, and MUST NOT block the list, browsing, launching or closing the screen. Leaving the host or the screen, or losing the connection, MUST NOT stop a deletion that a server has started. When it succeeds the row MUST leave the list at once, the selection MUST move to the row that takes its place, and the list MUST be read again. When it fails, is refused or gets no answer, the notice line MUST say that the session was not deleted, was deleted only in part, or that it is not known whether it was, also on another host and when the screen opens again, with a reason that holds no output of the program, and the list MUST be read again so that it shows what the store holds. A read that started before the deletion MUST NOT bring the row back.

#### Scenario: Deleting asks first

- Given a list with sessions of several programs
- When the user points at a row, activates its trash, and answers with the x, then again with Escape, then again with the check
- Then the trash appears in place of the age only while pointed at, the row asks `Delete “<title>”?` with a check and an x, the first two answers delete nothing and return the keyboard to the list, and the third deletes that session alone and removes its row

#### Scenario: Each program deletes its own session

- Given stores of all five programs with two sessions each, and stand-ins that record how the four programs are run
- When one session of each is deleted
- Then `agy conversations clean --yes <id>`, `codex delete --force <id>`, `grok sessions delete <id>` and `opencode session delete <id>` run once each with no shell and no input, the conversation file and the folder of the Claude Code session are gone, and every other file is what it was

#### Scenario: An open session is not deleted

- Given session A, asked about as a recent one, that becomes active before the user answers
- When the user confirms the deletion of A
- Then nothing is stopped or removed, and the notice line says that it is running

#### Scenario: A failed deletion is said

- Given in turn a program that reports a failure, one that never ends, and one that is no longer found
- When the user confirms a deletion
- Then the notice line says that the session was not deleted, or that this is not known, and why, the list is read again, and the screen stays usable throughout

#### Scenario: Deletion on a server

- Given connected server A with a session listed, and Local with a session of the same identifier
- When the user deletes it on A
- Then A's companion deletes it there while folders stay browsable, nothing changes on this computer, and a lost connection leaves the row to what the next read shows

### Requirement: Session list reading boundary

<!-- specs/made-ui-ux.md -->
To build the list of `Open Workspace Recent Sessions`, and for no other purpose than the reading named at the end of this requirement, Made MAY read the session stores that the integrated programs keep on the selected host for the current user, in each program's default location or in the one its documented environment variable names in the environment that Made's direct launch of that program on that host receives, so that the list, the launch buttons and a resume always use the same store. A store that only a shell startup file relocates, and that a direct launch therefore does not use, is not listed. Made MUST take from them only: the session identifier, title or label as that requirement defines it, folder, recorded branch, creation and last-activity times, and the markers that tell a subagent, archived, deleted or headless session. When a store keeps those fields in the same file as the conversation, Made MAY read bounded parts of that file to find them, and MUST discard everything else at once: no other prompt, answer, tool data, attachment or credential MUST be kept, shown, logged, copied, relayed or derived into any state. Listed data MUST be used for no status, tab title, ownership or explorer-root decision.

Reading MUST be read-only and MUST NOT start any of the programs; only a deletion the user confirmed under `Open Workspace Session Deletion` changes a store. For the list, Made MUST NOT create, change, lock against its owner or delete a file of a store, except that reading a database another process is writing MAY use that database's own shared-memory coordination file when it already exists. A store that cannot be read under that rule, or whose format is not recognized, is a failed read of that program and MUST NOT be guessed at. Links MUST NOT lead a read outside the program's own data directory.

List data MUST live in memory only, for as long as the screen is open, and MUST NOT be written to disk, diagnostics, copied reports or logs; a log line MAY name the program, a fixed failure reason, the number of sessions and the duration. It MUST NOT leave the device, except that an SSH server's list travels to the client over that server's authenticated SSH transport.

Reading MUST happen off the UI thread and only on the occasions `Open Workspace Recent Sessions` names. Each program MUST have its own time limit of 5 seconds, and work and memory MUST be bounded whatever the number and size of stored sessions; exceeding a bound MUST skip that session or fail that program, never the screen. Without the screen Made MUST do none of this work. The chat reads the content of its own conversation under CV-14 of `specs/chat-view.md`, apart from this list. Two exceptions serve the Agent Browser. They belong to `specs/agent-browser.md`. The first is for a local OpenCode or Grok conversation that runs a browser command or is on screen: to find the conversation that started a subagent, Made MAY read the identifier, the subagent marker and the parent identifier of that one session from the local store, in Grok's also the names of its session folders, with the same limits, and MUST keep only the resulting pair in memory. The second is for a local Codex conversation that runs a browser command and that no open tab is known to show: to find the tab where its message was sent, Made MAY read, from Codex's local session database, whether the user began that conversation in Made and when its latest turn began, and whether another conversation began one at that time, with the same limits, and MUST keep nothing of it but which tab shows the conversation.

#### Scenario: Conversations never surface

- Given stores of all five programs, locally and on an SSH server, with unique markers in prompts beyond the first, answers, tool inputs and outputs, attachments and credentials files, and a titled session whose first prompt also holds a marker
- When the list is read, filtered and a session opened, and then every Made state, log, diagnostics report, relayed frame and Made-owned file is searched
- Then no marker is found

#### Scenario: Stores are left as they were

- Given stores of all five programs, among them databases with and without a write-ahead log, one being written during the read, and one in an unknown format
- When the list is read
- Then every file's content, and the set of files, are what their programs left, no program process was started, the writer was never blocked or failed because of Made, and only the unknown format is reported as failed

#### Scenario: Large stores stay bounded

- Given 5,000 stored sessions, single conversation files over 500 MB and a database over 1 GB
- When the screen opens
- Then the UI keeps painting and accepting input, each program answers or fails within 5 seconds, and at most 200 rows are held

#### Scenario: No reading without the screen

- Given a workspace running for an hour with the screen closed
- When Made's file accesses are inspected
- Then no session store was read for the list

### Requirement: Open Workspace Git Indicator and Worktrees

When the launch target is inside a git working tree on the selected host, the screen MUST show an app-drawn git repository indicator beside the effective launch path, with tooltip and accessible name `Git repository`. When the launch target is the top level of any working tree of a repository, whether that is the main worktree's root or a linked worktree's root, and however it was reached (tree selection, Up, or a pasted address), the screen MUST show a Worktrees list. Its content and order MUST be the same in every such case: the main worktree first, then each linked worktree in the order the repository reports them. Worktrees rows MUST be 24px high with the 4px inset and the radius-6 `BG_HOVER` hover and inset `BG_SELECTED` selected fills of the folder rows. Each item MUST show its path and, when known, its branch name or short detached commit id using the existing head-label rules, plus its change pills. The preselected item MUST be the one whose path equals the launch target: the main worktree when the target is the repository root, and that linked worktree when the target is a linked worktree's root (never the main root in that case). Exactly one item is selected; selecting an item MUST make its path the effective launch path; changing the host, the launch target or the root MUST reset the selection to the default. A worktree whose directory is missing or unreadable MUST be shown with the text `missing`, MUST NOT be selectable, and MUST NOT be launched. When the launch target is a subdirectory of a working tree, the indicator and that working tree's change pills MUST be shown with no Worktrees list, and the effective launch path stays the launch target. When the repository has no linked worktree, the list MUST show the main worktree alone, selected, with its change pills in its row, so `Open Workspace New Worktree` is always reachable at a repository root. When the target is not in a repository, git is missing or a read fails, no indicator, list or pills are shown and launching is unaffected.

Git reads for the screen MUST run off the UI thread, MUST be bounded, and MUST discard results for a previous host, connection, root or launch target. They MUST use only read-only git operations (top level, git and common directory, branch, commit id and subject, worktree list, status, and the branch list of `Open Workspace New Worktree`), each hardened as `Hardened read-only git reads` requires. Made MUST NOT create, prune, lock, move, merge or check out worktrees other than by the creation `Open Workspace New Worktree` defines, MUST NOT otherwise write to git from this screen, and MUST offer no worktree action other than selection, the deletion below and that creation. The list MUST scroll within its own area with the floating overlay scrollbar when it exceeds its bounded height (at least two visible items at 720×480), and MUST support Up/Down to move and Enter or Space to select.

A linked worktree row MUST show a 24×24 trash button at its right end while the pointer is in the row, and on the selected row while the list has the keyboard, where Tab reaches it; the main worktree MUST NOT offer it. The change pills MUST keep their place when it appears. The trash, or Delete (Cmd+Backspace on macOS) on the selected row, MUST ask in the row itself as the branch list does: `Delete <name>?`, right-aligned against them, a check and an `x`, with the look and motion `Branch list row states` gives those buttons and the check armed as `Confirming controls` requires, its tooltip on the row stating the full path, that ignored files go too and that the branch stays. Escape MUST cancel the confirmation without closing the screen. While the deletion runs its row MUST show a busy mark and no other deletion may start. Made MUST run only `git worktree remove` with the path the repository lists, from another working tree of it, off the UI thread, without forcing, hardened as `Hardened git branch writes` requires (hooks disabled) and with repository-controlled filter drivers disabled as for status. Git's refusal (modified or untracked files, a lock, a submodule) MUST be shown in the notice line, and nothing is removed; ignored files do not prevent it. A worktree in which an open tab of that host works MUST be refused. A worktree marked `missing` MAY be deleted, which takes it out of the list. Afterwards the list MUST be read again, and a screen whose launch target was inside the deleted worktree MUST re-root at the main worktree. On an SSH host the deletion MUST run on the server under SSH-12.

#### Scenario: A worktree is deleted from its row

- Given a repository with a clean linked worktree `fix`, one with an untracked file, and one open in a tab
- When the user hovers each row, activates the trash and then the check, and for `fix` first the `x`
- Then the `x` leaves `fix` and the check deletes it and takes it out of the list, its branch stays, the other two are kept with the reason in the notice line, and the main worktree never shows a trash

#### Scenario: Repository root with worktrees preselects the root

- Given Local and launch target `/work/made`, a repository with linked worktrees `/work/made-wt/feature-a` (branch `feature-a`) and `/work/made-wt/fix` (detached)
- When the git reads complete
- Then the git indicator is shown, the Worktrees list is `/work/made` (its branch), `/work/made-wt/feature-a` (`feature-a`), `/work/made-wt/fix` (short commit id), the first item is selected, and the effective launch path is `/work/made`

#### Scenario: Navigating directly into a linked worktree preselects it

- Given Local, the repository of the previous scenario, and claude detected
- When the user pastes `/work/made-wt/feature-a` into the address bar and presses Enter, and separately selects that folder in the tree after re-rooting at `/work/made-wt`, and in each case activates Terminal, then Claude Code
- Then the git indicator and the Worktrees list are shown with `/work/made` first, then `/work/made-wt/feature-a`, then `/work/made-wt/fix`, `/work/made-wt/feature-a` is preselected (not the root), the effective launch path is `/work/made-wt/feature-a`, and both launches start there

#### Scenario: Selecting a worktree retargets every launch button

- Given the previous repository with the first item selected and OpenCode and claude detected
- When the user selects `/work/made-wt/feature-a` and activates Terminal, and separately selects it again and activates OpenCode
- Then the Terminal tab's shell and explorer start in `/work/made-wt/feature-a`, the OpenCode tab starts there too, and nothing in the repository or its worktrees is created, removed or modified

#### Scenario: Subdirectory, single worktree and non-repository targets

- Given a launch target `/work/made/crates` inside the repository, then a repository with no linked worktree, then a plain folder, then a host with git missing
- When the screen updates
- Then the subdirectory shows the indicator and its working tree's pills and no list and launches in `/work/made/crates`; the single-worktree repository shows the indicator and a Worktrees list holding only its main worktree, selected, with its pills in the row; the plain folder and the git-missing host show no indicator, list or pills; and every launch button stays usable

#### Scenario: Missing worktree and stale reads

- Given a repository whose linked worktree directory was deleted, and a slow status read for a previous launch target
- When the list renders and the user changes the launch target before the slow read completes
- Then the deleted worktree shows `missing` and cannot be selected or launched, and the late result is discarded instead of updating the new target's list or pills

### Requirement: Open Workspace Change Pills

For every working tree the screen shows (each Worktrees item, or the single working tree beside the git indicator), it MUST show one pill per change kind whose count is nonzero, in the order conflicted, staged, modified, untracked, labeled `N conflicted`, `N staged`, `N modified` and `N untracked`. Counts MUST cover the whole working tree, not only the selected subfolder, and MUST use the same classification as the `Grouped changes` requirement: a conflicted path counts only as conflicted; a partially staged path counts once as staged and once as modified; modified counts every unstaged change to a tracked path (the `Changes` group); untracked counts the `Untracked` group; ignored paths are not counted; a submodule counts only when its recorded commit changed, not for uncommitted changes inside it. A zero count MUST NOT show a pill, a clean working tree MUST show no pill and no `0`, and a working tree whose status is pending or failed MUST show no pill rather than a zero. Each pill MUST be a fully rounded `BG_ELEVATED` pill with a leading dot in the existing status color of its group and secondary text of at least 10px, so the kind is conveyed by text and not by color alone. The pills of one working tree MUST expose one tooltip and accessible name listing its nonzero counts, for example `Changes: 2 staged · 3 modified`.

#### Scenario: Pills split by type and omit zeros

- Given the repository root has 1 conflicted, 2 staged, 3 modified and no untracked paths, and a linked worktree has only 4 untracked paths
- When the Worktrees list renders
- Then the root item shows `1 conflicted`, `2 staged`, `3 modified` in that order and no untracked pill, the worktree item shows only `4 untracked`, and the root's tooltip is `Changes: 1 conflicted · 2 staged · 3 modified`

#### Scenario: Classification matches the git view

- Given a partially staged file, an ignored file, and a change outside the selected subfolder of a repository without linked worktrees
- When the pills beside the indicator render
- Then the partially staged file counts once in `staged` and once in `modified`, the ignored file is not counted, and the outside change is counted because counts cover the whole working tree

#### Scenario: Clean, pending or failed status shows no pill

- Given a clean worktree, a worktree whose status read is still pending, and one whose status read failed
- When the list renders
- Then none of the three shows a pill or a zero, and each remains selectable and launchable

### Requirement: Hardened read-only git reads

Every read-only git invocation Made runs, locally or through the remote helper, for the explorer git view, file-tree change dots, the git-view head label, the change diff view, the branch list, worktree metadata, the Open workspace screen, the recoverability determination of a permanent delete under `Explorer File Operations` and the checks of a discard under `Hardened git discard writes`, MUST be hardened as follows. It MUST pass `-c core.fsmonitor=false`, `-c log.showSignature=false`, `-c protocol.allow=never` and `-c protocol.<name>.allow=never` for each of `file`, `git`, `ssh`, `http`, `https`, `ftp`, `ftps`, `ext` and `fd`. Its child environment MUST set `GIT_NO_LAZY_FETCH=1`, `GIT_OPTIONAL_LOCKS=0` and a `GIT_ALLOW_PROTOCOL` that allows no transport, and MUST NOT inherit `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY`, `GIT_ALTERNATE_OBJECT_DIRECTORIES`, `GIT_COMMON_DIR`, `GIT_NAMESPACE`, any `GIT_CONFIG*` variable (so a user-set `GIT_CONFIG_GLOBAL` is not honored by these reads), `GIT_EXTERNAL_DIFF`, `GIT_DIFF_OPTS`, `GIT_EXEC_PATH`, `GIT_ATTR_SOURCE` or any `GIT_REDIRECT_*` variable. The `GIT_REDIRECT_*` rule MUST hold for every git process Made runs through the same hardened runner, writes included, because such a variable replaces a process's standard input and output on Windows. That `GIT_ALLOW_PROTOCOL` MUST be a value that names no transport and that a repository cannot predict (at least 128 bits from the operating system's random source, letters and digits only, new at each start), not an empty one, because git runs the helper of a transport the repository names like the allowed value, and an empty value allows a transport with an empty name. It MUST reach git on every platform and MUST be set for every git process Made runs through the same hardened runner, writes included (except the sync operations of `Hardened git network operations`, which follow git's own transport policy), because repository configuration can otherwise allow a custom transport whose helper program git would run, and git older than 2.45 ignores `GIT_NO_LAZY_FETCH`. Status MUST be read with `--ignore-submodules=dirty`. A diff read MUST NOT run an external diff program or a textconv conversion, whether configured by the repository, the user or the environment, and its output MUST be bounded to 2 MiB.

Filter drivers: before a status read, Made MUST read the scope of every `filter.<driver>.*` configuration key. A driver whose keys come only from the global or system scope MUST run normally (for example git-lfs). A driver with any key from a repository-controlled scope (local, worktree, or any other non-global, non-system scope) MUST be neutralized for that read: its `clean` and `process` set to empty and `required` set to false. This includes repository-local LFS setups (`git lfs install --local`, the older `git lfs init`, or any repository-local `filter.lfs.*` key), so files those drivers track whose stat information is dirty MAY appear as modified; this fails safe rather than running repository-defined code. When the installed git does not support `--show-scope` (git older than 2.26, detected by git rejecting that option), Made MUST instead neutralize every configured filter driver for that read, whatever its scope (`clean` and `process` empty, `required` false), and MUST still run status; on such git, files that a trusted global filter (for example git-lfs) would normally clean MAY show as modified. Any other failure to read driver scopes or names, malformed scope output, or a driver name that cannot be expressed as a `-c` override MUST fail closed: the status read MUST NOT run, and the read MUST be reported as failed, so the git view shows "Git status unavailable" and the Open workspace screen shows no pills for that working tree. A diff read that compares working-tree files MUST follow the same driver rules as a status read: scope-based neutralization, neutralization of every configured driver on git without scope support, and the fail-closed rule, under which the diff does not run and the diff view shows `Diff unavailable`. These guarantees add to, and do not relax, `Source control writes limited to branches`, SSH-04 and SSH-08: the driver-scope read is a read-only configuration query run only inside a status or diff read; the sync count reads of `Git sync operations` are hardened reads under this requirement; it is not a separate user-visible operation, every read stays within the closed operation surface of SSH-04, and no read performs a git write, a fetch or a repository-defined command.

#### Scenario: Repository-controlled hooks never execute on selection

- Given a repository whose local config sets `core.fsmonitor` to a script, defines a local-scope filter driver whose `clean` and `process` commands write a marker file, is a partial clone with a promisor remote and missing blobs, and Made was started with `GIT_DIR`, `GIT_WORK_TREE` and `GIT_CONFIG_GLOBAL` set in its environment
- When the user selects that repository on the Open workspace screen, then opens it as a tab and shows the git view, locally and on an SSH host
- Then the fsmonitor script and the filter commands never run (no marker is written), no fetch or network transport is attempted, none of the inherited `GIT_*` variables reaches the git child, and the counts and git view either reflect the working tree or report the read as failed

#### Scenario: Global LFS filter keeps correct counts

- Given git-lfs configured only in the global scope and a repository with LFS-tracked files, one of them modified, and no repository-scope filter keys
- When the Open workspace pills and the git view are read
- Then the LFS filter runs normally, the modified LFS file counts once as modified, and unchanged LFS files are not counted

#### Scenario: Old git without scope support neutralizes all drivers

- Given git older than 2.26 that rejects `--show-scope`, a global-only git-lfs filter, a local-scope filter whose `clean` command writes a marker file, and an unchanged LFS-tracked file
- When the Open workspace pills and the git view are read
- Then every filter driver is neutralized for the read, status still runs, no marker is written, counts and the git view are shown rather than failed, and the unchanged LFS-tracked file MAY appear as modified

#### Scenario: Unreadable driver scopes fail closed

- Given a git that supports `--show-scope`, and in turn: the driver-scope read fails for another reason, its output is malformed, or a driver name cannot be expressed as a `-c` override
- When a status read is due
- Then status is not run, the git view shows "Git status unavailable", the Open workspace screen shows no pills for that working tree, and the file tree and every launch button stay usable

#### Scenario: Diff reads never run repository conversions

- Given a repository whose local config defines an external diff program and a textconv driver for `*.txt` that each write a marker file, a local-scope filter driver whose `clean` command writes a marker file, and Made started with `GIT_EXTERNAL_DIFF` set
- When the user opens the diff of a modified `*.txt` file, locally and on an SSH host
- Then no marker is written, the diff shows the raw text difference or `Diff unavailable`, and no fetch or network transport is attempted

#### Scenario: Branch list read is hardened

- Given a repository whose local config sets `core.fsmonitor` to a script that writes a marker file
- When the user opens the branch list
- Then the branches are listed and no marker is written

#### Scenario: Repository-allowed transports never run

- Given a partial clone with missing objects whose local configuration sets `protocol.<name>.allow=always` for a custom transport used by its remote, in a second case a remote whose transport name is empty, helper programs for both on the search path that write a marker, and a git that ignores `GIT_NO_LAZY_FETCH`
- When the git view, a diff, the branch list, the recoverability determination and the checks of a discard read that repository, locally and on an SSH host
- Then the helper never runs, no marker is written, and each read completes or is reported as failed

### Requirement: Program-neutral wording

User-visible text in flows that apply to any program MUST NOT name a specific integrated TUI. These flows include SSH connection, connection test, staging, browse and launch-validation notices; generic launch errors; restart and update confirmations; and remote session transport states. Text that names a program MUST use that program's catalog label (`OpenCode`, `Grok Build`, `Claude Code`, never a shorter or different name such as `Grok`) and MUST appear only where the context is that program, such as its own launch button, tab, diagnostics row or reason. When a remote launch is attempted for a program not detected on the selected server, the error MUST be `{catalog label} was not detected on that server. Nothing was started locally.` Remote SSH transport reasons are defined by SSH-09.

#### Scenario: Generic flows do not name a program

- Given a failed SSH connection test, a staging failure, a browse failure, a restart confirmation and an update confirmation, with OpenCode, Grok Build and Claude Code all detected
- When each text is shown
- Then none of them names OpenCode, Grok Build, Claude Code or `Grok`

#### Scenario: Not-detected remote launch names the catalog label

- Given server A where grok was detected and then vanished, and a request to launch Grok Build on A
- When the launch is attempted
- Then the error reads `Grok Build was not detected on that server. Nothing was started locally.`, nothing starts locally, and no other server is used

### Requirement: Workspace Tab Reordering

Made MUST let the user reorder the tabs of the workspace strip by pointer drag and drop, where a tab is either one workspace or a group (`Workspace Tab Groups`). A primary-button press on a tab body that moves more than 6px starts a drag; a press released within 6px is a plain click and MUST select the workspace exactly as it does without this requirement, and a drag MUST NOT select a workspace, move keyboard focus or change the selected workspace. While a tab is dragged its own slot MUST be painted at 50% opacity, the pointer cursor MUST be a grabbing cursor, and the window MUST NOT move. From the start of the drag a ghost of the dragged item MUST float with the pointer, held at the offset where it was grabbed: the dragged tab as its own tab painted by the existing tab painters (leading icon with its SSH badge, label, status dots, and for a whole group its member icons) on an opaque `BG_TAB_SELECTED` fill with a clear `BORDER_CONTROL` outline and the float shadow, in a layer above every other element that registers no widget, takes no pointer hit and never affects the drop outcome, lifting about 3px over about 0.12s with an ease-in, kept inside the window, and gone on drop, on cancel and when the window loses focus; the dragged slot stays behind as its 50% placeholder. A dragged member icon shows the same ghost as its member's own ungrouped tab and its icon stays in place at 50% opacity. The pointer position over another visible tab MUST decide one of two distinct drop outcomes shown by distinct feedback that does not rely on color alone: over the outer 25% of the tab's width on either side, or over the gap between two tabs, the outcome is reorder and the feedback is one 2px-wide `ACCENT` insertion bar spanning the strip height at that boundary; over the central 50% of the tab's width the outcome is grouping (`Workspace Tab Groups`) and the feedback is the `ACCENT_TINT` fill of that whole target tab with a 2px `ACCENT` outline inside it and a preview of the result, and no insertion bar. Over its own slot there is no outcome and no feedback. The insertion bar, the fill and the outline MUST appear and change instantly; the only motion is the ghost's lift and the preview's fade-in, and no feedback MUST change any tab width or the strip layout. While the pointer is over a group-drop target, the dragged item's leading icon (every member icon in member order for a whole group) MUST show faded at about 70% opacity at the target's right edge, where it will land (the icon targets narrowing from 24px to 18px and then only as many shown as fit within half the target's width, the first always, never clipped or spilling), over a patch of the target's fill that hides the end of its label, its dots and its close affordance without changing its width, fading in over about 0.12s; the ghost MUST NOT cover the target, so while the preview shows it is held below the strip, still inside the window. No outline or preview shows over an invalid target (its own slot, or its own group's center for a member icon) or together with the insertion bar, and the preview vanishes when the pointer leaves the target, on cancel and on drop. Both motions are skipped when the interface's animation time is 0. Releasing the primary button over a valid outcome MUST commit it; the strip order after a reorder MUST equal the order shown by the insertion bar. Pressing Escape during a drag, or releasing the button while the pointer is outside the tab strip's rectangle and the open overflow list, MUST cancel the drag with no change; Escape used this way MUST NOT reach the terminal or close an open card such as About. A press on a tab's close affordance or on a group's member icons never starts a tab-body drag, however far the pointer then moves; a member icon starts its own drag (`Workspace Tab Groups`). The tab strip rectangle is the area between the strip's left edge and the wordmark gap, over the strip's full header-band height. Releasing inside it over empty strip space, that is after the last visible tab and including over the `+` control and the overflow trigger, MUST insert the dragged tab immediately after the last visible tab, before any hidden tab. Insertion in the strip is always relative to a visible neighbor: tabs hidden by overflow are drop targets only as rows of the open overflow list (`Workspace Tab Overflow List`), and the gap between two visible tabs that have hidden tabs between them in strip order inserts immediately before the right-hand visible tab. Reordering and dragging MUST NOT start, stop, restart, hide, show or otherwise change any workspace process, terminal, explorer, bridge, session state, selection or focus; the order MUST NOT be persisted across app restart, and new workspaces MUST open at the end of the strip as before.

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
- Then the first tab is placed immediately before the right-hand visible tab, the second immediately after the last visible tab and before every hidden tab, the overflow list shows the hidden tabs in the new strip order, and the strip offers no drop target for hidden tabs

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

Made MUST let the user group workspace tabs. Releasing a dragged tab, group or member icon over the central 50% of another visible tab or group (`Workspace Tab Reordering`) MUST group them; members keep a member order: the target's members first, then the dropped tab's members; activating a member by any path swaps its position in that order with the previously focused member's. A group MUST render in the strip as one tab that shows its focused member exactly as that member's own plain tab would render, with every rule of `Brand and Workspace Tabs` (label, leading icon, SSH host badge, status dot, close affordance, hover and selected treatment, tooltip, accessible name) applying to that member, followed at the group tab's right edge, after the close affordance and status dot, by one icon for each other member in member order. A quiet hairline, 1px wide and 12px high, MUST separate the focused member's portion from the first icon without changing any width. Each member icon MUST be that member's own leading icon (its program mark, or the app-drawn terminal glyph) at 16px inside a target 24px high and 24px wide (18px wide under space pressure), with the SSH host badge and its transport-state shape when the member is bound to an SSH server, and MUST NOT add a label. The focused member's portion of a group tab MUST be as wide as the widest plain tab width among all the group's members (each by the plain tab width rule), so that activating a member never changes the group's width or moves an icon cell; the group tab's width is that portion plus the width of each shown icon target (24px at rest) plus a trailing space after the last icon of `(tab height - target width) / 2` (1px at 24px targets in the 26px strip, none in the 24px compact strip, 4px and 3px at 18px targets) that keeps the last icon's fill gap at the right edge equal to its top and bottom gaps, and the group MUST NOT change that width by animation. A member with a shorter label has spare room in the portion and its label still ellipsizes by the plain tab rules. A group tab MUST keep its keyboard focus, hover and close-reveal state across a change of its focused member, the removal of another member and its being the target of a merge. For a group tab, the close affordance and status-dot positions that `Brand and Workspace Tabs` places at the tab's right edge are placed at the right edge of the focused member's plain-tab portion, and the member icons occupy the remainder of the group tab to its right, inside the same tab fill and selected stroke. Every other member MUST have an icon: there is no cap. When the group tab alone would not fit the space available to the strip, it MUST shrink in this order: first the focused member's portion down to its minimum label width (96px, 84px compact; the trailing space counts in the width), then each icon target from 24px down to 18px wide (the icon stays 16px), and only when one group alone still exceeds the whole available strip MUST the trailing icons that do not fit be hidden and the strip's overflow trigger appear, whose list has a row for each of those members. Other tabs MUST move to the overflow list, under the existing rule, before any icon shrinks or is hidden; a group with any number of members MUST stay usable. Hovering a member icon MUST show a tooltip whose first line is the member's label, followed by its status word when it has sessions, followed by every line that member's plain tab tooltip shows (the `SSH:` host line and the path or title lines as `Brand and Workspace Tabs` and the program specs define), and its accessible name MUST be that member's plain tab accessible name. Hovering a member icon MUST also paint behind it a rounded square fill, 20px (2px around the 16px icon, centered in the target and never closer than 1px to the icon, so as wide as the target when that is narrower), that is clearly distinct from the idle, hover and selected tab fills (a share of `BORDER_CONTROL` over the tab fill, not `BG_HOVER`, whose contrast against the selected tab fill is too low); the hover MUST NOT recolor, tint or change the opacity of the icon (program marks keep their colors), the SSH badge's cutout ring MUST match the fill beneath it, and keyboard focus keeps its focus ring. Activating a member icon by pointer or by Enter or Space MUST make that member the group's focused member and select that workspace exactly as clicking a plain tab does, and the previously focused member MUST take the activated icon's position among the icons. The change of focus MUST animate for about 0.18s with an ease-out, without animating any width: the activated icon slides from its position to the leading icon slot while the previous leading icon fades out there and fades in at the position the activated icon had, and the label crossfades. The selection and the terminal switch immediately and the motion is purely visual: further activations during it restart it cleanly, a close or a drag that removes either member ends it, the badge and status dot are those of the new focus at once, the motion is skipped when the interface's animation time is 0, and frames are requested only while it runs. Clicking the group tab body selects the focused member exactly as clicking a plain tab. The group tab MUST paint the selected treatment only while the selected workspace is its focused member; the selected workspace that belongs to a group is always that group's focused member. Closing a group's tab by its close affordance, or Delete or Backspace on it, MUST close only the focused member. When a focused member closes, by that action or automatically (for example a clean shell exit), the next member in member order, wrapping, MUST become the focused member and, when the group was selected, the selected workspace. Closing a non-focused member, by any means, MUST change only the group's icons. A group left with one member MUST present as that member's plain tab at the same position. Dragging a group tab's body moves the whole group (`Workspace Tab Reordering`), and dropping a group on the central zone of another tab or group merges them in member order; the focused member of the result is the selected workspace when it is a member, otherwise the target's focused member. Dragging a member icon MUST extract only that member and uses the same zones and feedback as a tab drag, with these differences: over the central zone of its own group's tab there is no outcome, and over the outer 25% zones of its own group's tab it is extracted before or after that group; dropping it at a reorder position elsewhere makes it a plain tab at that position, dropping it on the central zone of another tab or group adds it to that target, releasing it over empty strip space makes it a plain tab after the last visible tab, and Escape or a release outside the strip and the open overflow list leaves it in its group. Every workspace tab, group tab and member icon MUST have a context menu, opened by secondary click, by the Menu key or by Shift+F10 on the focused element. It MUST offer, under the section caption `Open in current path`, set between a short soft rule and a soft rule to the menu's right edge and dimmer than the items so it does not read as one, `Terminal`, then each TUI detected where the tab runs (this computer, or the tab's SSH server) by its catalog label, in launch-bar order, each with its leading mark (the app-drawn terminal glyph or the program mark) before the label and the accessible name `Open <label> in current path`; each opens a new tab in the folder the tab under the menu (the focused member for a group tab) shows now, its explorer root, on the same computer or server, and is absent when that tab has no folder. On a group tab and member icon these open items MUST come after the group items, and the group items MUST be `Remove from group`, which makes the member under the menu (the focused member for the tab) a plain tab immediately after the group, and `Ungroup`, which turns every member into a plain tab in member order at the group's position; neither action changes the selected workspace or any process. New workspaces MUST open ungrouped at the end of the strip, except one opened from a tab's context menu, which MUST join the group of the tab it was opened from (or form a group with that plain tab) as its last member and focused member. Groups MUST NOT be persisted across app restart. Grouping MUST NOT add group names, colors, collapse or expand behavior, nesting or any other group property. Group operations MUST NOT start, stop, restart, hide, show or otherwise change any workspace process, terminal, explorer, bridge or session state.

Any workspace with an open file or git diff MUST present that file or diff as a **file member** inside the workspace's tab slot: a regular tab-strip member backed by its owning workspace, presented and focused exactly like a workspace member alongside the workspace's terminal/TUI member and any other grouped workspaces. Opening a file or diff in an ungrouped workspace MUST present that workspace's tab slot as a group tab containing the focused file/diff member and the workspace's terminal/TUI as a member icon immediately after the 1px hairline; opening a file or diff in a workspace that already belongs to a workspace group MUST include the file member first after the hairline (ahead of the other grouped workspaces' icons) while that workspace is the group's focused workspace. When another workspace in a multi-workspace group is focused, the non-focused workspace appears as its single workspace member icon and retains its last-focused surface (terminal or file/diff) when selected again; the overflow list continues to list workspaces in strip order, selecting a workspace and restoring its current surface. When the file/diff member is focused in the tab slot, the tab's leading icon MUST be the file's Material Icon Theme icon at 16px, with a small git badge (the source-control glyph on a cutout disc in the tab's fill) at its bottom-right corner for a git diff, and with the workspace's SSH host badge when the owning workspace is bound to an SSH server, which keeps the bottom-right corner and moves the git badge to the top-right, its label MUST be the file's basename, session status dots are omitted on the focused file/diff portion, its tooltip MUST show the filename, mode/unsaved summary, `SSH:` host line when remote, and full path, and its close affordance tooltip and accessible name MUST be `Close file` (or `Close diff` for a git diff). When the file/diff member is not focused, it MUST appear as a 16px member icon in a 24px (18px under space pressure) target with the same icon, git badge and SSH host badge, using the same hover fill, tooltip layout (filename, mode/unsaved summary, `SSH:` host line when remote, and full path), and keyboard reachability as workspace member icons; pointer activation moves focus to the activated surface while Enter or Space keeps keyboard focus on the group tab. Closing the tab via its close affordance (or Delete/Backspace on the tab) while the file/diff member is focused MUST close only the file/diff (subject to `Unsaved Edits Protection`) and focus the owning workspace's terminal/TUI, never closing the owning workspace. The file/diff member MUST behave like any other tab member: it MUST be extractable by drag into a plain tab presenting the file or diff, MUST join another tab by drag like other members, and MUST offer `Remove from group` and `Ungroup` like other members while in a group (in an ungrouped workspace with an open file the slot is a two-member group, so both appear and either splits the file member from the terminal member into plain tabs; `Open in current path` remains available using the owning workspace's explorer root). Focusing the file/diff member and the owning workspace's terminal/TUI member MUST animate as a group focus swap, exactly like swapping two workspace members. The file/diff member remains backed by its owning workspace at all times: activating it selects that workspace and shows its file surface, and closing the owning workspace MUST close its file/diff member and remove it from the strip wherever it is (subject to `Unsaved Edits Protection`). Switching between a workspace's terminal/TUI and its file/diff member MUST keep the same Explorer panel and root on the right, MUST NOT change the slot's width, and MUST NOT start, stop, restart, or alter any workspace process, bridge, or session state.

#### Scenario: Dropping on the body groups, dropping at an edge reorders

- Given tabs A, B, C with A selected
- When the user drops C on the central zone of B, then drags B's group by its tab body to the left 25% of A
- Then B and C form one group tab whose focused member B paints as B's plain tab with one icon for C after B's close affordance and dots, and after the second drop the strip is the group (B, C) followed by A with the group in member order B, C

#### Scenario: A group tab shows the focused member and the others as icons

- Given a group of an OpenCode tab with two sessions, a shell tab and an SSH Claude Code tab on server `prod`, with the OpenCode tab focused and selected
- When the strip renders at 1280×800
- Then the tab shows the OpenCode label, mark, status dots and hidden-at-rest close exactly as a plain OpenCode tab, and after them the 16px terminal glyph in a 24×24 target and the Claude Code mark with the SSH badge in a 24×24 target, in member order, and the group is one tab for Left/Right movement and one selected treatment

#### Scenario: Hovering a member icon shows the full tooltip

- Given the group above with a running session in the Claude Code member
- When the user hovers that member's icon
- Then the tooltip starts with the member's label, then `Running`, then the `SSH: prod (deploy@prod.example.org:2222)` line and the rest of that member's plain tab tooltip, and the accessible name equals that member's plain tab accessible name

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
- When B's shell exits cleanly and then C's shell exits cleanly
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
- Then every member has an icon with no cap, at 24px wide while the group fits; as space runs short the focused member's portion shrinks first down to its minimum label width, then the icon targets narrow from 24px to 18px, and only when the group alone still exceeds the whole strip are the trailing icons hidden and the strip's overflow trigger shown, whose list has a row for each member without an icon; other tabs are in the overflow list before any icon shrinks, and nothing clips or overlaps the `+` control, the overflow trigger or the wordmark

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

#### Scenario: Opening a file in a plain workspace tab forms a two-member tab group

- Given a plain workspace tab running a TUI (e.g. OpenCode or Antigravity)
- When the user clicks a file in the Explorer
- Then the tab renders with the file's icon and basename as the focused portion and the TUI's leading icon as a member icon at the right edge separated by the 1px hairline, and hovering the TUI icon shows the TUI member's full tooltip

#### Scenario: Opening a diff in a workspace tab uses the same member presentation

- Given a workspace tab with git changes in `REPOS`
- When the user activates a changed file row in `REPOS`
- Then the diff assumes the focused portion of the tab with the file's icon, its git badge and the filename, the workspace's terminal/TUI appears as a member icon to its right, and activating the terminal/TUI icon switches back to the live terminal while keeping the diff available as a member icon

#### Scenario: File member is extracted and grouped like any other member

- Given a workspace group containing workspaces A and B where A has an open file F
- When the user attempts to drag F's member icon out of the group, or chooses `Ungroup` on the group
- Then dragging F's icon creates a standalone file tab presenting F while A's terminal remains in the group, and `Ungroup` splits A and B into separate tab slots with F as its own plain tab

#### Scenario: Closing a workspace with an open file protects unsaved edits

- Given a workspace A whose terminal is currently focused while its file F has unsaved edits
- When the user closes workspace A
- Then Made triggers `Unsaved Edits Protection` for F before closing A; choosing Cancel keeps both A and F open, and choosing Don't Save or Save closes both A and F cleanly

### Requirement: Workspace Tab Overflow List

The overflow trigger MUST be an icon-only downward chevron between the last visible tab and the `+` control, with the tooltip and accessible name `More tabs`, shown selected while its list is open. It MUST open a list of exactly the tabs the strip does not show, in strip order; a tab is in the strip or in the list, never in both. Each row MUST be that tab: painted by the same rules as in the strip (`Brand and Workspace Tabs`, `Workspace Tab Groups`: fills, label, leading icon, SSH badge, session dots, close affordance, and for a group its hairline and member icons) at the strip's tab height, over the strip's opaque backdrop color, with the same tooltip, accessible name, context menu and keyboard actions. All rows share the width of the widest one. The members a group too wide for its icons shows no icon for MUST each be a row, painted as their own plain tab, whose drag moves that member. Clicking outside the list, activating a row or Escape MUST close it; closing a row's tab or dragging MUST leave it open. The list scrolls when it is taller than the window.

Activating a hidden tab, by its body or one of its member icons, MUST select it and exchange its place in the order with the last visible tab, which goes to the list; a row for a member of a visible group focuses that member in place. Tabs the strip shows MUST stay shown while they fit, whichever of them is selected; when they stop fitting, the active tab stays and the others leave from the right.

Tabs and member icons MUST be draggable from the list to the strip, from the strip to the open list, and within the list, with the outcomes of `Workspace Tab Reordering` and `Workspace Tab Groups`. Over a row the zones run top to bottom and the insertion bar is horizontal; the row of a single member of a visible group is all grouping zone. A tab dropped on the strip MUST be shown there, displacing others to the list when space runs out; one dropped in the list leaves the strip, except the active tab or one that still fits as the next tab. A drag MUST NOT change the selection.

#### Scenario: The overflow list shows the hidden tabs as tabs

- Given a group of three members beside enough tabs to overflow
- When the user opens the overflow list by keyboard, closes one row's tab and opens the context menu of a member icon in it
- Then the list has one row per hidden tab in strip order and none for a visible one, the group is one row with its member icons, the close affects only its workspace and leaves the list open, and the context menu opens over the list

#### Scenario: Selecting a hidden tab exchanges it with the last visible tab

- Given an overflowing strip with its list open
- When the user activates a row and then clicks another visible tab
- Then the activated tab and the last visible tab have exchanged places, the list closed, and the second click changes no visible tab

#### Scenario: Dragging between the strip and the overflow list

- Given an overflowing strip with its list open
- When the user drags a row beside a visible tab, drags a row to another place in the list, drags a visible tab into the list and drops one on the center of a row
- Then each lands where the insertion bar or outline showed, the first is visible, the last two are hidden, and the selected workspace did not change

#### Scenario: A group too wide for its icons lists the members without one

- Given a group alone in a strip too narrow for all its icons
- When the user opens the overflow list and activates a row
- Then the rows are exactly the members without an icon and the activated one becomes the group's focused member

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

### Requirement: Open Workspace New Worktree

Whenever the Worktrees list is shown, the right end of its `WORKTREES` header MUST show a 24×24 icon action with a plus glyph whose tooltip and accessible name are `New worktree`, painted and focused like the other icon actions of the screen and reached by Tab just before the list. It MUST NOT be shown when the repository's first listed worktree is bare (it has no main worktree folder to place the path beside), or while the selected SSH host is not connected.

Activating it MUST open a `New worktree` form inside the Worktrees section, between its header and its rows, using the field, label and button styles of the host form. The form's box MUST contain all its controls with padding on every side; the two field labels MUST share one line and the two fields the next; the fields, the `Path` line and the buttons MUST form one column, at most as wide as the two fields at their widest, centered in the box. A base branch name longer than `From` MUST be cut on its one line, with the full name in the control's tooltip. The header's icon action MUST end at the box's right edge and MUST NOT touch the box or the section's edge. The section grows by the form's height while the folder tree keeps its minimum height, and the rows keep scrolling within what is left (at least one visible row at 720×480). Activating it again while the form is open MUST close it as `Cancel` does. Opening the form MUST read the repository's branch list off the UI thread with the hardened branch-list read the branch switcher uses (local branches and the remote-tracking branches the repository already knows; nothing is fetched). The form MUST contain, in Tab order: a `Branch` text field for the new branch name, focused when the form opens; a `From` control that shows the chosen base branch and opens a scrollable list of the local branches, then the remote-tracking branches as `<remote>/<name>`, in the order the branch switcher shows them (the current branch first, then by name), from which one is chosen with the pointer or Up/Down and Enter; a `Path` line showing the resulting path in the monospace path style, middle-ellipsized with the full path in its tooltip, or `—` while no valid name is typed; `Create` as the primary action and `Cancel`. While the branch list loads, `From` MUST show a busy mark and `Create` MUST be disabled; if the read fails, the reason MUST be shown in the notice line and `Create` stays disabled. The default base MUST be the branch checked out in the selected Worktrees item; when that is detached or unknown, no base is chosen until the user picks one.

The path MUST be `<P>/worktrees/<R>/<B>`, where `<P>` is the parent folder of the repository's main worktree (the first worktree the repository lists), `<R>` is that main worktree's folder name, and `<B>` is the new branch name with every `/` replaced by `-`; it is the same whether the launch target is the main worktree or a linked one. The `Path` line is computed from the main worktree path the screen's worktree read reported (the launch target itself when no list is shown); the path the runner derives is authoritative, and it is the one selected after creation. `Create` MUST be disabled while the name is empty or whitespace, starts with `-`, is `@` or contains `@{`, contains a control character, or makes `<B>` `.` or `..`, and while no base is chosen; the reason for a non-empty refused name MUST be shown beneath the field. Enter in the `Branch` field MUST act as `Create` when it is enabled. Escape or `Cancel` MUST close the form without closing the screen and without writing anything.

`Create` MUST run exactly one `git worktree add` that creates the new branch at the chosen base, without an upstream, without forcing and without fetching, in the repository of the launch target, off the UI thread, hardened as `Hardened git branch writes` requires (hooks disabled, so no `post-checkout` hook runs; no submodule is initialized or checked out; no credential prompt or editor). The path MUST be derived by the runner from the worktree list it reads, never taken from the caller, and the base MUST be a branch of the list just read, passed as its full ref. Because it checks files out, it MUST be refused before anything is created, as a branch switch is, when the repository defines its own filter drivers, with the message `This repository defines its own file filters, so Made will not create a worktree here. You can create it in the terminal.` in the notice line. Because git creates the branch before it checks the folder, Made MUST itself refuse, before git runs, a path where anything already exists (`Something already exists at <path>.`), a path where the repository already registers a worktree whose folder is gone (`A worktree is already registered at <path>.`) and a name that is already a local branch (`A branch named <name> already exists.`), and MUST itself create the missing parent folders before git runs, refusing with `The folder <parent> cannot be created: <reason>.` when it cannot; git's other refusals (an invalid name) MUST be shown in the notice line, sanitized and bounded, and nothing is created. A run still going after the soft deadline of branch writes MUST NOT be killed; locally the form keeps its busy state until git answers. On an SSH host, when the server has not answered within the bound the worktree deletion uses, the form MUST leave its busy state, the notice line MUST say `The server did not say whether it created the worktree.`, and the Worktrees list MUST be read again. A creation does not block branch writes in open tabs; git's own locks order them.

While it runs, `Create` MUST show a busy mark, the form's fields and `Cancel` MUST be disabled, no other creation or worktree deletion may start, and the screen stays otherwise usable; Escape MUST NOT close the form then. On success the form MUST close, the Worktrees list MUST be read again, and the new worktree MUST become the selected item and the effective launch path; the launch target and the folder tree stay as they were, and nothing is launched. On failure the form MUST stay open with its input. Changing the host, the root or the launch target, or closing the screen, MUST close the form; a creation already running still finishes, and its result is discarded except that a later read of that repository shows the new worktree. On an SSH host the branch read and the creation MUST run on the server under SSH-12, and the path is derived there.

#### Scenario: A worktree is created from a chosen branch

- Given the launch target `/Users/u/Repos/made`, the main worktree of a repository with local branches `main` (checked out) and `dev`, remote-tracking `origin/main`, and no linked worktree
- When the user activates `New worktree`, types `feat/login`, chooses `dev` under `From` and activates `Create`
- Then before activating `New worktree` the Worktrees list shows the main worktree alone, selected, with the `New worktree` action in its header; the `Path` line shows `/Users/u/Repos/worktrees/made/feat-login` while typing; `/Users/u/Repos/worktrees` and its `made` folder are created, the worktree there has the new branch `feat/login` at `dev` with no upstream, no hook ran, the form closes, the list shows the main worktree first and `feat-login` second and selected as the effective launch path, and nothing is launched

#### Scenario: Creating from a linked worktree uses the project folder

- Given the launch target is the linked worktree `/Users/u/Repos/worktrees/made/fix` of `/Users/u/Repos/made`, on branch `fix`
- When the user opens `New worktree`
- Then `From` defaults to `fix`, and naming `next` shows the path `/Users/u/Repos/worktrees/made/next`

#### Scenario: Refusals keep the form

- Given a repository with a branch `dev`, a folder at `<P>/worktrees/<R>/taken`, and a second repository that defines a filter driver in its own configuration
- When the user tries to create `dev`, then `taken`, then any name in the second repository
- Then each is refused with its reason (`A branch named dev already exists.`, `Something already exists at …/taken.`, the file-filters message) in the notice line, the form stays open with its input, no branch, folder or worktree is created, and the Worktrees list is unchanged

#### Scenario: Name and base validation

- Given the `New worktree` form with branch `main` checked out
- When the name is empty, then `-x`, then `a@{1}`, then `..`, then `ok`, and in a repository with a detached HEAD the user types `ok` without choosing a base
- Then `Create` is disabled for each refused name with its reason beneath the field and enabled for `ok` with `main` as the base, and in the detached repository it stays disabled until a base is chosen

#### Scenario: Where the action appears

- Given in turn a working tree root with no linked worktree, a root with linked worktrees, a subdirectory of a working tree, a folder outside any repository, and an SSH host still connecting
- When the user inspects the screen
- Then for both roots the Worktrees list is shown with `New worktree` at the right of its header, reached by Tab before the rows, and the toolbar has no such action; the subdirectory, the plain folder and the connecting host show neither the list nor the action

#### Scenario: Escape, busy state and changing target

- Given the open form with typed input, then a slow creation in progress
- When the user presses Escape before Create, then during the creation presses Escape and selects another folder
- Then the first Escape closes only the form and writes nothing; during the creation Escape does not close the form and no second creation or deletion can start; selecting another folder closes the form, the creation still finishes, and returning to the repository shows the new worktree in the list

### Requirement: Syntax highlighting coverage

Syntax highlighting SHOULD be applied to every document in the file view and MAY be applied to the diff view, and MUST fall back to plain text when no grammar applies. The language MUST be chosen by the exact file name first, case-insensitively, then by the longest matching extension, so extension-less names such as `Dockerfile` and `Makefile` are recognized. In addition to the languages highlighted today, documents of these languages MUST be highlighted with their own grammar: CSS (`.css`), SCSS (`.scss`), Sass (`.sass`, highlighted as Sass and not as another language), LESS (`.less`), TOML (`.toml`, `Cargo.lock`), Dockerfile (`Dockerfile`, `Containerfile`, `Dockerfile.<suffix>`, `<name>.dockerfile`), TypeScript (`.ts`, `.mts`, `.cts`), TSX (`.tsx`), JSX (`.jsx`), JavaScript modules (`.mjs`, `.cjs`), Makefile by name (`Makefile`, `makefile`, `GNUmakefile`), INI-style configuration (`.ini`, `.cfg`, `.editorconfig`, `.gitconfig`), and shell startup files by name (`.bashrc`, `.bash_profile`, `.zshrc`, `.zprofile`, `.profile`). Kotlin, Swift, Dart, Vue, Svelte, PowerShell, HCL/Terraform, Nix, Zig, GraphQL, Protocol Buffers, CMake and Elixir SHOULD also be highlighted. Grammars MUST ship with the application and work offline. Highlighting MUST NOT block typing or scrolling; after an edit, colors MUST update without blocking input and MAY lag briefly. A document above the highlighting size limit (256 KiB today) MAY be shown as plain text and MUST stay editable. Highlight colors MUST keep at least 4.5:1 contrast against the file view card, as the realized reading-surface contrast requires.

The highlighting size limit stays unchanged. CSS and SCSS documents below that limit MUST be colored, including real-world stylesheets such as framework stylesheets, minified single-line stylesheets, stylesheets with `@media`, `@import`, custom properties and nesting, and files with a byte-order mark or CRLF line endings; whatever currently leaves such documents uncolored is a defect this change fixes.

#### Scenario: CSS and SCSS are colored

- Given a CSS file and an SCSS file with selectors, properties, values, variables, nesting and comments, each below the highlighting size limit
- When each opens in the file view
- Then selectors, properties, values and comments use distinct highlight colors in both files, and the meta line names CSS and SCSS respectively

#### Scenario: Real-world stylesheets are colored

- Given a framework CSS file, a minified single-line CSS file, a CSS file with `@media`, `@import` and custom properties, an SCSS file with mixins and nesting, and a CSS file with a byte-order mark and CRLF line endings, each below the highlighting size limit
- When each opens in the file view
- Then each shows distinct highlight colors for its selectors, properties and values, none falls back to plain text, and the meta line names CSS or SCSS

#### Scenario: Sass is not highlighted as another language

- Given a `.sass` file
- When it opens in the file view
- Then it is highlighted with a Sass grammar and the meta line names Sass, not Haml

#### Scenario: Names without an extension

- Given files named `Dockerfile`, `Dockerfile.dev`, `Containerfile`, `Makefile`, `.zshrc` and `Cargo.lock`
- When each opens in the file view
- Then they are highlighted as Dockerfile, Dockerfile, Dockerfile, Makefile, shell and TOML respectively

#### Scenario: Required languages are highlighted

- Given files with the extensions `.less`, `.toml`, `.ts`, `.mts`, `.tsx`, `.jsx`, `.mjs`, `.cjs`, `.ini` and `.editorconfig`
- When each opens in the file view
- Then each is highlighted with its own grammar and the meta line names that language

#### Scenario: Unknown and oversized documents

- Given a file with an unknown extension and a 1 MiB JavaScript file
- When each opens in the file view
- Then the first shows plain text, the second MAY show plain text, and both are editable

#### Scenario: Highlighting follows edits without blocking

- Given a highlighted TypeScript document
- When the user types quickly, including opening a block comment
- Then every keystroke is shown without waiting for highlighting, and the colors update to reflect the edit shortly after

### Requirement: Image, SVG and font view

Made MUST show files with the extensions `png`, `jpg`, `jpeg`, `gif`, `ico`, `webp`, `bmp` and `svg`, matched case-insensitively, as images in the file view, and files with the extensions `ttf`, `otf`, `woff` and `woff2` as a font sample. An image MUST be shown at its natural size when it fits the pane and scaled down to fit otherwise, preserving its aspect ratio, centered on the opaque file view card. The meta line MUST show the format, the pixel dimensions and the file size. An animated GIF or animated WebP MUST animate through its decoded frames while visible, honoring its loop count (stopping on the last frame for finite repeats) and normalizing frame delays below 20 ms to 100 ms, capped at 60 s per frame. An animation MUST NOT schedule repaints while hidden or after a finite loop completes. At most 300 frames or 128 MiB of decoded pixels MUST be kept for one animation; an animation with more MUST still play whole, its frames decoded one at a time, off the UI thread, as they are shown, unless decoding one of its frames needs more than 128 MiB of memory, as it can from about 43 MiB per frame, when only the frames before it, or its first frame, MAY be shown. When a trailing frame is truncated after valid earlier frames decoded, the view MUST play the valid frames (or degrade cleanly to frame 0) without failing the whole image. An ICO that holds several images MUST show its largest. A font view MUST show the family and style names read from the font, sanitized and bounded, with the file name as fallback, and a sample rendered in that font at several sizes: the uppercase and lowercase Latin alphabet, the digits with common punctuation, and a pangram; characters the font lacks MAY show as missing-glyph marks. The font MUST be used only for that sample and MUST NOT be installed or registered with the operating system.

An SVG MUST open in the rendered view by default. The `Rendered`/`Source` toggle MUST switch to its source as a document under `File View and Editing`, editable and saved like any text file within the text size limit, and back; the rendered view MUST reflect the current source, including unsaved edits, and MUST show a render-error state, with the source still available, when that source does not parse. A declaratively animated SVG using SMIL (`<animate>`, `<animateTransform>`, `<animateMotion>`, `<set>`) or CSS `@keyframes` / `animation` MUST animate through bounded sampled frames while visible in `Rendered` mode, honoring its repeat behavior and scheduling no repaints when hidden, in `Source` mode, or after a finite repeat completes; if frame sampling exceeds frame, memory, or time budgets, the view MUST degrade cleanly to the frames rendered so far or static frame 0. An SVG's unsaved state belongs to the document, not the view mode: while its source has unsaved edits, the unsaved indicator and Save, both the control and Cmd/Ctrl+S, MUST be available in both `Rendered` and `Source` modes, and every prompt of `Unsaved Edits Protection` MUST apply. A source that does not render MUST show a clear message in the rendered view while the source stays available. Rendering an SVG MUST NOT run scripts, follow links, fetch network resources or read any file other than the SVG itself; data embedded in the SVG MAY be used.

Image and font files MUST be accepted up to 16 MiB. A decoded image MUST be bounded to at most 16384 pixels per side and 128 MiB of decoded pixel data. A file or image beyond those bounds, or one that fails to decode because it is corrupt, truncated, an unsupported variant or not of the type its extension claims, MUST show a clear safe message with the file size, MUST NOT show raw bytes and MUST NOT crash or stall the app. Decoding MUST run off the UI thread. Raster image and font views are read-only, show no Save control, and refresh within 1 second when the file changes on disk.

#### Scenario: Each image format is shown

- Given valid `png`, `jpg`, `jpeg`, `gif`, `ico`, `webp`, `bmp` and `svg` files, including one with an uppercase extension
- When the user selects each
- Then each shows as an image with its format, pixel dimensions and file size in the meta line

#### Scenario: Large and small images

- Given a 6000×4000 photo and a 16×16 icon
- When the user selects each at 1280×800 and at 720×480
- Then the photo is scaled down to fit with its aspect ratio kept, and the icon is shown at its natural size, centered

#### Scenario: Animated and multi-image files

- Given an animated GIF, an animated WebP, a GIF with frame delays below 20 ms, a finite-repeat animated GIF, an animated GIF exceeding the frame cap, and an ICO holding 16×16, 32×32 and 256×256 images
- When the user selects each and hides or closes the view
- Then the animated GIF and animated WebP advance through their decoded frames while visible, delays below 20 ms normalize to 100 ms, the finite-repeat GIF stops on its last frame without scheduling further repaints, the animation exceeding the frame cap plays every frame without keeping them all, hiding schedules no animation repaints, and the ICO shows its 256×256 image

#### Scenario: Animated SVG renders declaratively

- Given an SVG with SMIL (`<animate>`, `<animateTransform>`, `<animateMotion>`, or `<set>`), an SVG with CSS `@keyframes` animation, an animated SVG whose sampling exceeds the frame/time budget, and an SVG containing only a `<script>` that tries to animate an element
- When the user opens each in `Rendered` mode and switches one to `Source`
- Then the SMIL and CSS SVGs advance through multiple rendered frames while visible in `Rendered` mode, the over-budget SVG degrades cleanly to rendered frames so far or static frame 0, switching to `Source` stops animation repaint scheduling, and the script-only SVG executes no script and renders statically

#### Scenario: Unsafe or broken images

- Given a truncated PNG, a file named `.jpg` containing text, a 20 MiB image file, and a small file whose header declares 100000×100000 pixels
- When the user selects each
- Then each shows a clear safe message with the file size, no raw bytes are shown, and the app stays responsive

#### Scenario: Font sample

- Given valid `ttf`, `otf`, `woff` and `woff2` fonts
- When the user selects each
- Then the view shows the font's family and style names and the alphabet, digit and pangram samples rendered in that font at several sizes, and the font is not installed or used elsewhere in the app

#### Scenario: Broken font

- Given a corrupt `ttf` file and a font whose family name holds control and bidirectional-formatting characters
- When the user selects each
- Then the corrupt font shows a clear safe message, and the other shows a sanitized name, with the app staying responsive

#### Scenario: SVG rendered and source views

- Given an SVG file
- When the user selects it, switches to `Source`, edits the fill color without saving, and switches to `Rendered`
- Then it first shows rendered, the source is editable with the unsaved-changes indicator, the rendered view shows the edited color, and the file on disk is unchanged until the user saves

#### Scenario: SVG unsaved edits in rendered mode

- Given an SVG whose source has unsaved edits and the user has switched to `Rendered`
- When the user looks at the file view, presses Cmd/Ctrl+S, or tries to close the file view before saving
- Then the unsaved indicator and the Save control are shown in `Rendered` mode, the rendered view shows the edited source, Cmd/Ctrl+S saves it, and closing first shows the unsaved-edits prompt

#### Scenario: SVG cannot reach outside itself

- Given an SVG containing a script, an external image link, an external stylesheet reference and a reference to another file in the root
- When the user views it rendered
- Then no script runs, no network request is made, no other file is read, and the rest of the image renders or a clear message is shown

#### Scenario: Invalid SVG

- Given a file named `.svg` whose markup is malformed
- When the user selects it
- Then the rendered view shows a clear message and the `Source` view shows its text

### Requirement: Explorer file operation presentation

The explorer file tree MUST offer New File, New Folder, Copy Path, Rename and Delete, and on a folder row first `Set as terminal folder` while the tab's terminal is a running shell (not a TUI, a branded agent session or a full-screen program), through a context menu opened by secondary click on a row or on the empty tree area, and by the keyboard context-menu key or Shift+F10 on the focused row. New File and New Folder MUST target the folder of the row: a folder row's own folder, a file or symlink row's folder, or the root from the empty tree area. Rename and Delete MUST NOT be offered for the root. Copy Path MUST copy the row's full path (the server's own path on an SSH workspace) and MUST stay available where the other items are unavailable, as MUST `Set as terminal folder`, which types a `cd` to the folder, quoted for the shell, at the shell's prompt (Ctrl+U first for POSIX shells and fish) and writes nothing when the path holds a character the shell cannot be given safely. The menu MUST show one selected item, with the `BG_HOVER` fill and primary text and no outline; the pointer selects an item by moving over it and the arrow keys by stepping to it, whichever was used last, and Enter or Space MUST run the selected item. F2 on the focused row MUST start rename; Delete, and Cmd+Backspace on macOS, on the focused row MUST start delete. Creating and renaming MUST use an inline name field at the row's position that keeps the realized row geometry of `Explorer folder and row presentation` and the icon slot of `specs/explorer-file-icons.md`, and shows the icon resolved for the typed name. Rename MUST preselect the name without its last extension, and the field MUST take the platform's copy, cut and paste keys. Enter MUST confirm; Escape, or moving focus away without Enter, MUST cancel without writing. An invalid or taken name MUST show its reason inline next to the field and keep the field open.

Several rows MUST be selectable together: a click with Cmd (Ctrl on Windows and Linux) adds a row or takes it out, a click with Shift selects every row from where the range started, and Shift with Up, Down, Home, End, PageUp or PageDown extends the range; none of these opens or toggles a row. A plain click, a plain movement key, or another row becoming the tree's own selection MUST leave one row selected. Every selected row MUST show the `BG_SELECTED` fill. The context menu on one of several selected rows MUST offer only Delete, and Delete and a drag MUST act on all of them; on any other row they MUST act on that row alone. A folder stands for what it holds, so entries inside a selected folder are not acted on separately. Several deletes MUST be confirmed once, stating how many items and naming them up to a limit, and entries are then removed one after the other: the dialog MUST state permanence when any entry is not recoverable, MUST ask again about entries the trash turned out not to take, and a failure of one MUST NOT stop the others. Several moves MUST run one after the other, a drop refused for one entry MUST be refused for all, entries already in the destination MUST stay, and failures MUST be told in one notice.

Delete MUST ask for confirmation in a dialog naming the entry, stating the number of items in a folder when known, and stating when unsaved edits will be lost. The dialog MUST describe what will actually happen to the entry. Where the entry moves to the trash, on a local workspace with a usable trash, it MUST state that the entry moves to the Trash (the Recycle Bin on Windows) and offer Move to Trash and Cancel. Where the deletion is permanent and recoverable from git (`Explorer File Operations`), it MUST offer Delete and Cancel and MUST NOT mention the Trash or state that the deletion is permanent. Where the deletion is permanent and not recoverable from git, including when recoverability cannot be determined, it MUST state that the entry will be deleted permanently, on the server on an SSH workspace, and cannot be undone, MUST NOT mention the Trash, and offer Delete Permanently and Cancel. While the recoverability determination runs, the dialog MUST NOT offer a delete action. Escape MUST cancel in every variant.

Drag and drop MUST start when a file, folder or symlink row is dragged by the pointer beyond a small threshold. While dragging, Made MUST show the dragged entry's name near the pointer, MUST mark the valid drop target folder row, or the whole tree for the root, with the existing row fill treatment and without tinting icons, MUST show no target and a not-allowed cue over an invalid target, MUST auto-scroll when the pointer is held near the top or bottom edge, and MAY expand a collapsed folder the pointer rests on. Dropping on a file row MUST target that file's folder. Escape, or releasing outside the tree, MUST cancel with no change. Moving is pointer-only, like the explorer divider. An operation failure MUST appear as a non-blocking, dismissible notice inside the explorer card naming the entry and the reason in plain words. The git view and the Open workspace screen's folder tree MUST NOT offer these actions.

#### Scenario: Context menu by pointer and keyboard

- Given a focused file row, a folder row, and the empty tree area
- When the user opens the context menu by secondary click on each, and by Shift+F10 on the focused row
- Then New File, New Folder, Copy Path, Rename and Delete are offered for the rows (with `Set as terminal folder` first on a folder row while the terminal is a shell), only New File and New Folder are offered for the empty area, and every item is keyboard operable with the selected item shown by its fill

#### Scenario: The last input selects the menu item

- Given the context menu open on a row
- When the user moves the pointer over Copy Path, then presses Down, then Enter with the pointer at rest
- Then exactly one item has the hover fill at each step, no item has an outline, and Rename starts

#### Scenario: Several rows are deleted and moved together

- Given three files selected together, and a folder that is not selected
- When the user drags one of the three onto the folder, and then presses Delete and confirms
- Then the three move into the folder and stay selected, one confirmation states 3 items and names them, and the three are removed

#### Scenario: Inline name field keeps row geometry

- Given an expanded folder at depth 2
- When the user starts New File in it and types `main.rs`
- Then a 24px inline row appears inside that folder with the text starting at that depth's offset, its icon slot shows the Rust file icon, Enter creates the file, and Escape instead removes the row with nothing written

#### Scenario: Rename preselects the base name

- Given a file `report.final.pdf`
- When the user presses F2 on its row
- Then the field shows `report.final.pdf` with `report.final` selected

#### Scenario: Inline validation

- Given the inline field for a new file in a folder containing `a.txt`
- When the user types `a.txt` and presses Enter, then types `x/y` and presses Enter
- Then each shows its reason inline, the field stays open, and nothing is written

#### Scenario: Delete confirmation

- Given a folder containing 12 items, one of them the open document with unsaved edits
- When the user presses Delete on the folder row
- Then a confirmation names the folder, says it moves to the Trash, states 12 items and that unsaved edits will be lost, offers Move to Trash and Cancel, and Escape cancels with nothing changed

#### Scenario: Permanent delete confirmation states permanence

- Given an untracked file on an SSH workspace, and the same file on a local workspace whose location has no usable trash
- When the user presses Delete on its row
- Then the confirmation names the file, says it will be deleted permanently, on the server on the SSH workspace, and cannot be undone, offers Delete Permanently and Cancel, and does not mention the Trash

#### Scenario: Recoverable delete confirmation is ordinary

- Given a tracked folder of 12 unmodified items, one of them the open document with unsaved edits, on an SSH workspace and on a local workspace whose location has no usable trash
- When the user presses Delete on the folder row
- Then no delete action is offered until the determination finishes, then the confirmation names the folder, states 12 items and that unsaved edits will be lost, offers Delete and Cancel, mentions neither the Trash nor that the deletion is permanent, and Escape cancels with nothing changed

#### Scenario: Drag feedback

- Given a file row being dragged
- When the pointer passes over a folder row, over the dragged entry's own row, and holds near the bottom edge of a long tree
- Then the folder row shows the row fill target with icons untinted, the own row shows no target and a not-allowed cue, and the tree scrolls

#### Scenario: Cancelled drag

- Given a folder row being dragged
- When the user presses Escape, and in a second drag releases outside the tree
- Then nothing moves and nothing is written

#### Scenario: Operation failure notice

- Given a folder without write permission
- When the user creates a file in it
- Then a dismissible notice inside the explorer card names the folder and says permission was denied, and the tree stays usable

#### Scenario: Actions absent from other surfaces

- Given the git view showing changes and the Open workspace screen's folder tree
- When the user opens a context menu or presses F2 or Delete on their rows
- Then no create, rename, delete or move action is offered

### Requirement: Git change diff view

Activating a file row in the git view, other than a row in "Merge Changes", MUST open that change's diff in the full-left surface in place of the terminal, with the explorer remaining visible on the git view, subject to `Unsaved Edits Protection` for an open document. Activating a directory row MUST NOT open a diff or a file view and MUST NOT replace the left surface. The diff MUST compare: for a row in "Staged Changes", the staged version against the last commit; for a row in "Changes", the working-tree file against the staged version; for a row in "Untracked", the whole file as added; for a deleted path, the whole previous file as removed; and for a renamed or copied path, the previous path's content against the new one, with both paths shown.

Activating a row in "Merge Changes" (a conflicted path) MUST open the working-tree file, with its conflict markers, in the editable file view of `File View and Editing` instead of a diff, with the explorer remaining on the git view, so the user can resolve the conflict and save; saving MUST NOT stage the file or mark the conflict resolved. A conflicted path whose working-tree file is missing, binary or above the size limit MUST show the file view's safe state.

The diff MUST default to a unified, line-by-line view and offer a two-state toggle labeled `Unified` and `Side by side`; the choice MUST be kept for every diff while the application runs and MUST NOT be restored after a restart. The unified view MUST show each hunk with its context lines, old and new line numbers, and a `+` or `-` marker on each added or removed line in addition to the `SUCCESS` and `ERROR` semantic colors, so a change never relies on color alone. The side-by-side view MUST show the previous version on the left and the new version on the right in aligned rows, with blank filler where one side has no line, each side's line numbers, and the same markers. Both views MUST scroll vertically and horizontally for long lines, and the two side-by-side columns MUST scroll vertically together. The header MUST show the file name with the full-path tooltip, the compared side (`Staged` or `Working tree`), the view toggle, Open file, Copy path and Close, each an icon-only action like the file view's header actions, whose tooltip and accessible name are its label. Open file MUST open the current working-tree file in the file view and MUST be absent for a deleted file. Close MUST return to the same live terminal with its focus. The header MUST NOT show an age counter or a Terminal action.

The diff view MUST be read-only and MUST NOT offer stage, unstage, discard or revert of a file, hunk or line. A binary change MUST show `Binary file changed` without raw bytes; a diff larger than 2 MiB MUST show a clear size message; a change of the file mode only MUST state the old and new mode; a submodule change MUST show the previous and new commit ids; a failed diff read, including the fail-closed case of `Hardened read-only git reads`, MUST show `Diff unavailable` and MUST NOT block the file tree or the git view. When the status snapshot shows the file changed again, the diff MUST update or show that it is stale; when the change no longer exists, the diff MUST show `No changes`. A root change MUST clear the diff and reject stale results. Diff reads MUST run off the UI thread.

#### Scenario: Unified by default

- Given a modified unstaged file in "Changes"
- When the user activates its row
- Then the full-left surface shows a unified diff with hunks, context lines, old and new line numbers, `+` and `-` markers with semantic colors, the header shows the file name, `Working tree`, the toggle set to `Unified`, Open file, Copy path and Close, and the explorer still shows the git view

#### Scenario: Side-by-side toggle is kept

- Given an open unified diff
- When the user selects `Side by side`, scrolls, opens another changed file, and later restarts the application and opens a diff
- Then the previous and new versions show in aligned columns that scroll together, the second file also opens side by side, and after the restart the diff opens unified

#### Scenario: Partially staged file shows each side

- Given a file with one staged and one unstaged change, listed in "Staged Changes" and "Changes"
- When the user activates each row
- Then the staged row shows only the staged change against the last commit with the side `Staged`, and the other row shows only the unstaged change with the side `Working tree`

#### Scenario: Untracked, deleted and renamed files

- Given an untracked file, a deleted file and a staged rename
- When the user activates each row
- Then the untracked file shows every line added, the deleted file shows every line removed with no Open file action, and the rename shows both paths with the content difference between them

#### Scenario: Special changes

- Given a changed binary file, a change producing a diff over 2 MiB, a mode-only change, and a submodule whose recorded commit changed
- When the user activates each row
- Then they show `Binary file changed` with no raw bytes, a clear size message, the old and new mode, and the previous and new commit ids respectively

#### Scenario: Diff failure does not block

- Given a diff read that fails
- When the user activates the row
- Then the diff shows `Diff unavailable`, and the git view and the file tree stay usable

#### Scenario: Diff follows the change

- Given an open diff for an unstaged change
- When the file is edited again on disk, and later the change is reverted in the terminal
- Then the diff updates or shows that it is stale, and after the revert shows `No changes`

#### Scenario: Open file from the diff

- Given an open diff for a modified file
- When the user activates Open file
- Then the file opens in the editable file view and the explorer remains on the git view

#### Scenario: No staging from the diff

- Given an open diff in either view
- When the user inspects the diff view by pointer and keyboard
- Then no stage, unstage, discard or revert action exists for the file, a hunk or a line

#### Scenario: Conflicted file opens for resolution

- Given a conflicted text file listed in "Merge Changes"
- When the user activates its row, removes the conflict markers and saves
- Then the working-tree file opens in the editable file view showing its conflict markers, the save writes the edited text, the file is not staged by Made, and the explorer stays on the git view

#### Scenario: Directory rows open nothing

- Given the git view lists a directory
- When the user activates that directory
- Then no diff or file view opens and the left surface is unchanged

### Requirement: Branch switcher

While the git view is showing, the head line in the explorer header MUST be an activatable control whose accessible name is `Switch branch` and whose tooltip includes `Switch branch` alongside the existing commit-subject hover text; it MUST be keyboard reachable with a visible focus ring, show the `BG_HOVER` fill and no border on hover, and be activated by click, Enter or Space. Activating it MUST open a branch list as a popup card anchored below the head line over the explorer, without replacing the left surface.

The list MUST show the repository's local branches, sorted by name, with the current branch first and marked by a check glyph and the tooltip `Current branch`, so it never relies on color alone; a detached HEAD marks no row as current. Below them, under the text label `Remote branches`, the list MUST show the remote-tracking branches the repository already knows, sorted by name and shown with their remote (for example `origin/feature`), excluding each remote's symbolic HEAD; opening the list MUST NOT fetch. The last row MUST be `Create new branch…` and MUST stay reachable when the list scrolls. Branch names MUST be shown sanitized, truncated with the full name in a tooltip, and never interpreted as commands or options. Up and Down MUST move between rows, Enter MUST activate the focused row, and Delete on a focused non-current local branch row or remote-tracking row MUST start its delete confirmation. The list MUST close on Escape, on a click outside it, when the git view is left, when another workspace is selected, and when the root stops being a git worktree.

A non-current local branch row whose branch is already checked out in another non-missing worktree of the same repository MUST show a quiet linked-worktree cue at its right (`session` when that worktree contains the session root, otherwise `view`, with a monochrome linked-worktree icon) and a tooltip naming that worktree folder and stating that activating it views that worktree. When the row is hovered or focused and its trash button appears, the cue MUST sit to the left of the trash button without overlapping it; while inline delete confirmation is showing on that row, the cue MUST hide so the confirmation text and buttons keep full width. Activating that row MUST close the list and switch the viewed worktree to that worktree (or clear the peek and restore the exact session root when that worktree contains the session root) without running `git switch`. A branch checked out only in a missing/prunable worktree MUST NOT show the cue and falls through to normal `git switch` (which git refuses inline). Activating any other non-current local branch row MUST switch the working tree to that branch without force. On success the list MUST close, and the head line, git view, file tree, change dots and open views MUST update through their existing live updates. When git refuses, for example because local changes would be overwritten, a branch became checked out in another worktree concurrently, or a needed object is missing, the list MUST stay open and show git's refusal message inline, sanitized and bounded, and Made MUST NOT force, stash, discard, retry or otherwise work around the refusal. Activating the current branch row MUST close the list with no change.

Activating a remote-tracking row `{remote}/{name}` MUST act on the local branch `{name}`. When no local branch `{name}` exists, Made MUST create the local branch `{name}` at that remote-tracking branch's commit, set it to track `{remote}/{name}`, and switch to it, without force; if the switch is refused, the new local branch MUST NOT remain. When a local branch `{name}` exists and tracks `{remote}/{name}`, Made MUST switch to that local branch without moving it — or, when that local branch is checked out in another non-missing worktree, show the same linked-worktree cue (`view` or `session`) and tooltip on the remote-tracking row and switch the viewed worktree to it on activation — or close the list with no change when it is already current. When a local branch `{name}` exists and does not track `{remote}/{name}`, Made MUST refuse with `A local branch named {name} already exists and does not track {remote}/{name}.` and change nothing.

Hovering a non-current local branch row or a remote-tracking row, or focusing it by keyboard, MUST show a trash icon button at the row's right with the tooltip and accessible name `Delete branch {name}`; the current branch row MUST NOT show it. Activating the trash MUST replace it in that row with a check icon button (`Confirm delete`) and an x icon button (`Cancel`), and the row text with `Delete {name}?`. Cancel, Escape, or moving focus out of the row MUST restore the row with no change. Confirm on a local branch MUST first delete it only when git considers it fully merged; on success the row MUST disappear. When git refuses because the branch is not fully merged, the branch MUST remain and the row MUST ask a second time, with `Delete {name} anyway?`, the line `This branch is not fully merged. Commits that are only on it may be lost.` and the same check and x buttons; only that second Confirm MUST force the deletion, and cancelling it MUST remove the line. The second question MUST NOT take the keyboard from anything outside its row: when the keyboard is elsewhere by then, the row only shows the line. When git refuses for another reason, for example because the branch is checked out in another worktree, the row MUST show git's message and the branch MUST remain. Confirm on a remote-tracking row `{remote}/{name}` MUST delete the branch `{name}` on `{remote}`, together with its remote-tracking branch, also when the branch was already gone there, and MUST NOT touch a local branch; when the remote's fetch refspecs map anything but the branch `{name}` there to that remote-tracking branch, the deletion MUST be refused before git contacts the remote; the confirming row's tooltip MUST name the remote, and a refusal or failure MUST show its message in the row. When the server's companion helper supports neither the forced nor the remote deletion, remote-tracking rows MUST NOT show the trash and a branch that is not fully merged MUST remain with git's message.

Activating `Create new branch…` MUST turn that row into an inline name field. Enter MUST create the branch at the current commit, including a detached HEAD, and switch to it, keeping uncommitted changes; Escape MUST cancel. An empty name, a name git rejects as a branch name, or the name of an existing branch MUST be refused inline before anything is written.

While a branch operation runs, the affected row MUST show a busy state, no other branch operation MUST start, the UI MUST stay responsive, and Escape MUST close the list without cancelling the running operation, whose result still updates the head line. A running operation MUST NOT be cancelled or killed by a time limit; after a reasonable time its row MUST show that it is still running, and when git finishes its result MUST be shown and the branch list re-read. When the list was closed while the operation ran, the head line MUST show the branch git reports after the re-read, and a refusal MUST appear as a dismissible notice inside the explorer card carrying git's sanitized message; the message is not repeated when the list is next opened. A failed branch-list read MUST show `Branches unavailable` in the list and keep the git view usable. In a repository with no commits, the list MUST show the unborn current branch as current and surface git's refusal for operations git refuses. When a switch changes a file open in the file view, `Unsaved Edits Protection` and the clean refresh of `File View and Editing` apply. When the explorer root folder does not exist on the new branch, the explorer MUST say that the folder no longer exists rather than show another folder, and the terminal MUST keep running.

#### Scenario: Open the list by pointer and keyboard

- Given the git view showing for a repository with branches `main`, `feature/a` and `fix-b`, `main` current
- When the user clicks the head line, closes the list with Escape, focuses the head line by keyboard and presses Enter
- Then each time the list opens below the head line with `main` first and marked current, then `feature/a` and `fix-b`, then `Create new branch…`, and the left surface is unchanged

#### Scenario: Switch branch

- Given the branch list is open with a clean working tree
- When the user activates `feature/a`
- Then the working tree switches to `feature/a`, the list closes, the head line shows `feature/a`, and the file tree and git view reflect that branch

#### Scenario: Dirty working tree is never forced

- Given uncommitted changes that would be overwritten by switching to `fix-b`, and separately uncommitted changes git can carry to `feature/a`
- When the user activates `fix-b`, then `feature/a`
- Then switching to `fix-b` is refused with git's message shown inline, the list stays open, the changes and branch are unchanged, and nothing is stashed or discarded; switching to `feature/a` succeeds and keeps the changes

#### Scenario: Branch checked out in another worktree navigates on click and refuses delete

- Given `main` is checked out in the session's main worktree `made`, `feat/worktree-repos-view` is checked out in non-missing linked worktree `feat-worktree-repos-view`, `stale-wt` is checked out only in a missing linked worktree, and the user is currently peeking `subagent-auth`
- When the user opens the branch list, hovers `feat/worktree-repos-view`, activates its trash then Cancel, activates `feat/worktree-repos-view`, later opens the list and activates `main`, and separately activates `stale-wt` and confirms deleting `feat/worktree-repos-view` while viewing `subagent-auth`
- Then `feat/worktree-repos-view` shows `<fork> view` left of the trash icon on hover (hiding during delete confirmation) and `main` shows `<fork> session`; activating `feat/worktree-repos-view` closes the list and views `feat-worktree-repos-view` without running `git switch`; activating `main` closes the list, clears the peek and returns to the exact session root; `stale-wt` shows no cue and refuses `git switch` inline; and confirming delete on `feat/worktree-repos-view` still shows git's refusal inline and leaves both branch and worktree intact

#### Scenario: Remote-tracking branch whose local branch is in another worktree views it

- Given remote-tracking branch `origin/feature` whose local branch `feature` tracks `origin/feature` and is checked out in another non-missing worktree
- When the user opens the branch list and activates `origin/feature`
- Then `origin/feature` shows the linked-worktree cue and tooltip, and activating it closes the list and switches the explorer to view that worktree without running `git switch`

#### Scenario: Delete with inline confirmation

- Given the list is open and `fix-b` is fully merged
- When the user hovers `fix-b`, activates its trash, activates Cancel, activates the trash again, and activates Confirm
- Then the trash appears only on hover or focus, the row then shows `Delete fix-b?` with check and x buttons, Cancel restores the row, and Confirm deletes the branch and removes its row

#### Scenario: Unmerged branch is not deleted

- Given `feature/a` has commits not merged
- When the user confirms deleting it
- Then the branch remains and the row asks `Delete feature/a anyway?` with the line that its commits may be lost; Cancel keeps the branch and removes the line, and only a second Confirm deletes it

#### Scenario: Delete a branch on its remote

- Given `origin/fix-b`, and `origin/old`, which was deleted on the server since the last fetch
- When the user hovers each, activates its trash and confirms
- Then `fix-b` is deleted on `origin`, both rows and both remote-tracking branches disappear, and no local branch changes

#### Scenario: Current branch cannot be deleted

- Given the list with `main` current
- When the user hovers and focuses the `main` row and presses Delete
- Then no trash button appears and no delete confirmation starts

#### Scenario: Create a branch

- Given uncommitted changes and the list open, first with `main` current and then on a detached HEAD
- When the user activates `Create new branch…`, types `topic`, presses Enter, and on the detached HEAD creates `topic-2`
- Then each branch is created at the current commit and checked out, the uncommitted changes remain, and the head line shows the new branch

#### Scenario: Invalid branch names

- Given the create field
- When the user enters an empty name, `bad..name`, `-x`, and `main`
- Then each is refused inline with its reason and nothing is written

#### Scenario: Remote-tracking branches are listed

- Given local branches `main` (current) and `fix-b`, and remote-tracking branches `origin/HEAD`, `origin/main`, `origin/feature` and `upstream/feature`
- When the user opens the list
- Then local rows `main` and `fix-b` come first, the `Remote branches` label is followed by `origin/feature`, `origin/main` and `upstream/feature` with no `origin/HEAD` row, no fetch happens, and delete confirmation is available only when the helper supports remote deletion

#### Scenario: Choosing a remote-tracking branch

- Given remote-tracking branches `origin/feature`, `origin/main` and `upstream/fix-b`, a local `main` tracking `origin/main`, a local `fix-b` tracking nothing, and no local `feature`
- When the user activates `origin/feature`, later `origin/main` while `feature` is current, and later `upstream/fix-b`
- Then the first creates local `feature` at `origin/feature`'s commit tracking it and switches to it; the second switches to the existing local `main` without moving it; the third is refused with `A local branch named fix-b already exists and does not track upstream/fix-b.` and nothing changes

#### Scenario: Refused switch leaves no new branch

- Given remote-tracking branch `origin/feature`, no local `feature`, and uncommitted changes that switching to it would overwrite
- When the user activates `origin/feature`
- Then git's refusal is shown inline, no local `feature` branch exists afterwards, and the working tree is unchanged

#### Scenario: Busy and closed list

- Given a branch switch is running
- When the user tries to activate another branch and then presses Escape
- Then no second operation starts, Escape closes the list, the UI stays responsive, and the head line updates when the switch finishes

#### Scenario: Slow branch switch completes

- Given a branch switch on a large working tree that runs far longer than usual, locally and on an SSH host
- When the user waits, tries to start another branch write, and the switch then finishes with success or with git's refusal
- Then git is never killed at a time limit, after a reasonable time the row shows the switch as still running, no second write starts, the result or git's message is shown when git finishes, and the branch list is re-read afterward; on an SSH host the switch is still shown as running, not failed or unknown, past the client's RPC bound while the connection is alive, and if the connection drops first the outcome is reported as unknown under SSH-04; a local switch still running when the app quits is abandoned only by stopping git and all its child processes, after which Made reports nothing further, and an SSH switch keeps running on the server under the SSH-07 lease with its outcome reflected by the branch list at the next attach

#### Scenario: Root folder missing on the new branch

- Given the explorer root is a subfolder that does not exist on `feature/a`
- When the user switches to `feature/a`
- Then the explorer says that the folder no longer exists, no other folder's content is shown, and the terminal keeps running

#### Scenario: Hostile branch names

- Given branches whose names contain shell metacharacters, Unicode, a bidirectional-formatting character and a 200-character name
- When the list shows them and the user switches to and deletes them
- Then names are shown sanitized and truncated with the full name in a tooltip, nothing is executed, and each operation acts on exactly that branch

### Requirement: Source control writes limited to branches

The only git writes Made MUST offer or perform are the branch switch, branch create (including setting the upstream of a local branch created from a remote-tracking branch) and branch delete of `Branch switcher`, safe, or forced after its second confirmation, each started by an explicit user action in the branch list and hardened as `Hardened git branch writes` requires, the deletion of a branch on its remote of `Branch switcher`, started and confirmed in the branch list and hardened as `Hardened git network operations` requires, and the restore of a "Changes" row's working-tree file to its staged content and the unstage of a "Staged Changes" row of `Git view discard actions`, each started by an explicit, confirmed Undo or Undo all in the git view and hardened as `Hardened git discard writes` requires, and the fetch, fast-forward-only pull, push and publish of `Git sync operations`, each started by an explicit user action in the git sync strip (fetch also by `Automatic fetch`) and hardened as `Hardened git network operations` requires. Deleting an untracked file through Undo is a filesystem deletion, not a git write. Made MUST NOT offer or perform stage, any other unstage, discard or revert, a discard or unstage of a conflicted path, a hunk or a line, `git clean`, commit, amend, stash, reset (in any form; the unstage of `Git view discard actions` restores index entries and is not a reset), merge, rebase, cherry-pick, the tag command (creating, moving or deleting a tag; a fetch's auto-follow of new tags under `Git sync operations` is not one), a merge or rebase pull, a forced push, a push of tags or of any branch other than the current one (the confirmed deletion of a branch on its remote is not one), pruning remote-tracking branches, fetching or updating submodules, a forced switch, a forced branch deletion without that second confirmation, a branch rename, or any worktree change, and MUST NOT show a commit box. The diff view is read-only, and saves and explorer file operations MUST NOT invoke git, except the read-only recoverability determination of a permanent deletion under `Explorer File Operations`. The explorer header MUST NOT add Wider, Narrower, Reload, Hide, or any other text action button, and the git view MUST NOT add a routine manual refresh control. The fetch control of `Git sync strip` is a network sync action, not a routine refresh: local git state keeps being refreshed automatically and MUST NOT depend on it. The existing bans on those controls remain in force.

#### Scenario: No other git write is offered

- Given the git view showing changed files, an open diff and an open branch list
- When the user inspects the explorer header, the git view, the diff view and the branch list
- Then only switch, create (including from a remote-tracking branch) and delete of local branches, delete of remote branches, the per-row Undo of "Changes", "Staged Changes" and "Untracked" rows, `Undo all changes`, and the pull, push, publish and fetch controls of the git sync strip are offered, and no stage, commit, stash, reset, merge, rebase, forced push, tag push, prune, forced or worktree action, no Undo in the diff view and no commit box exists

#### Scenario: Discard actions stay closed

- Given a conflicted path, a partially staged file whose diff is open, and an untracked file
- When the user inspects the git view rows, the diff view and the explorer header by pointer and keyboard
- Then the conflicted row offers no Undo, no hunk or line action exists, the only addition is the `Undo all changes` icon button on the first group's line, and Undo on the untracked file runs no git write

#### Scenario: Banned explorer actions stay absent

- Given the git view is showing
- When the user inspects or navigates the explorer header
- Then Wider, Narrower, Reload, and Hide are absent, and no routine manual refresh control is offered

### Requirement: Hardened git branch writes

Every git write Made runs for the branch switcher, locally or through the remote helper, except the deletion of a branch on its remote, which follows `Hardened git network operations` like a manual sync operation, MUST use the configuration overrides and the child-environment rules of `Hardened read-only git reads`, with fsmonitor disabled, signature display disabled, every transport protocol disallowed, lazy fetching disabled and none of the listed `GIT_*` variables inherited, except that it MUST take git's normal locks. It MUST NOT run repository hooks: hooks MUST be disabled for the invocation, so `post-checkout`, `reference-transaction` and every other hook in the repository's hooks directory or a configured hooks path never runs. Hooks the user relies on, such as a git-lfs or husky `post-checkout` hook, therefore do not run for branch operations started from Made; the user runs such operations in the terminal when those hooks are needed. Hooks defined in git configuration (`hook.<name>.command`, git 2.54 and later) MUST be disabled for every write exactly like hooks in the hooks directory; when Made cannot determine the configured hooks or cannot disable them, the write MUST be refused with a reason and nothing MUST be written. It MUST disable submodule recursion, so no submodule is fetched, updated or checked out, and it MUST NOT prompt for credentials or open an editor. Before a branch switch, Made MUST read the scope of every `filter.<driver>.*` key as it does before a status read. A driver whose keys come only from the global or system scope MUST run normally (for example git-lfs). When any driver has a key from a repository-controlled scope, when the installed git cannot report scopes and any filter driver is configured, or when the scope read fails or is malformed, the switch MUST NOT run and MUST be refused with a message saying that the repository defines its own file filters and that the switch can be made in the terminal; neutralizing such a driver during a switch is not allowed, because it would write unfiltered content into the working tree. Creating a branch at the current commit and switching to it changes no files, and deleting a branch checks out nothing, so neither MUST be refused for filter drivers; creating a local branch from a remote-tracking branch includes a switch and MUST be refused by the same rule, before any branch is created. A switch that needs missing objects of a partial clone MUST fail without network access and surface git's message. Branch names MUST be passed so that git cannot read them as options and MUST NOT be evaluated by a shell. Writes MUST run off the UI thread, MUST keep their output bounded, and MUST carry the root generation and, for SSH, the connection epoch; a result for a previous root or connection MUST NOT be applied, and a write that already started is not rolled back. A started write MUST NOT be killed at a time limit, because that could leave a stale `.git/index.lock` or a half-checked-out working tree: after a reasonable time Made MUST show the operation as still running, no other branch write MUST start meanwhile, and when git finishes its result, success or git's message, MUST be shown and the branch list re-read. A local write still running when the app quits MAY be abandoned only by stopping git and all of its child processes, and Made then reports nothing further. For an SSH workspace, quitting or detaching the client MUST leave the server-side write running under the SSH-07 lease, and its outcome MUST be reflected by the branch list at the next attach. A remote write whose connection drops keeps the unknown-outcome rule of SSH-04.

The hardened git runner MUST NOT use a bare repository for any read or write, locally or through the remote helper, whatever the version of git. Before git starts Made MUST look for the repository where git does: from the folder upwards, within one filesystem where git tells them apart, at each folder a `.git` first and then the folder itself. When that finds a folder that is or looks like a git directory itself, and that is neither the `.git` of a working tree nor what git keeps in one for a linked worktree or a submodule, a read MUST be unavailable and a write MUST be refused with a reason that names the folder, with git not started. A folder that does not name a branch or commit the way a git directory does stays part of the working tree around it.

#### Scenario: Repository hooks never run

- Given a repository whose hooks directory and a locally configured hooks path both contain `post-checkout`, `reference-transaction` and `pre-commit` hooks that write a marker file, and Made started with `GIT_DIR` and `GIT_CONFIG_GLOBAL` set in its environment
- When the user switches, creates and deletes branches from the branch list, locally and on an SSH host
- Then no hook runs and no marker is written, no inherited `GIT_*` variable reaches git, and each operation still completes or is refused by git

#### Scenario: Config-defined hooks never run

- Given a repository whose configuration defines `hook.post-checkout.command` and `hook.reference-transaction.command` that write a marker file, with a git that supports configured hooks, and a second case where Made cannot determine or disable the configured hooks
- When the user switches, creates and deletes branches from the branch list, locally and on an SSH host
- Then in the first case no configured hook runs and no marker is written and each operation completes or is refused by git, and in the second case each write is refused with a reason and nothing is written

#### Scenario: Repository-defined filters refuse the switch

- Given a repository with a local-scope filter driver whose `smudge` command writes a marker file
- When the user switches branch, chooses a remote-tracking branch with no local counterpart, then creates a branch with `Create new branch…` and deletes a merged branch
- Then the switch and the remote-tracking choice are refused with the file-filters message, no local branch is created for the remote-tracking choice, no marker is written and the working tree is unchanged, and create and delete succeed

#### Scenario: Global LFS switch works

- Given git-lfs configured only in the global scope and a branch with LFS-tracked files
- When the user switches to that branch
- Then the switch succeeds and LFS-tracked files hold their real content

#### Scenario: Old git and unreadable scopes

- Given git older than 2.26 with a global git-lfs filter configured, then the same git with no filter configured, then a git whose scope read fails
- When the user switches branch in each
- Then the first and third are refused with the file-filters message and nothing changes, and the second switches normally

#### Scenario: Partial clone and submodules

- Given a partial clone whose target branch needs missing objects, and a repository with `submodule.recurse` enabled and a submodule whose recorded commit differs between branches
- When the user switches branch in each
- Then the first fails with git's message and no network transport is attempted, and the second switches without fetching, updating or checking out the submodule

#### Scenario: Embedded bare repository is not used

- Given a working tree that holds a bare repository, one whose `.git` is empty or is no repository, one whose objects are elsewhere and one in a worktree inside another `.git`, a folder inside a bare repository, a folder that only looks like one, a linked worktree inside a bare repository, and a git that knows `safe.bareRepository` and one that does not
- When Made reads the branches of each and the user creates and switches branches there
- Then the bare repositories and what lies in them show no branches and take no write with either git, the folder that only looks like one shows the branches of the working tree around it, and the linked worktree works

#### Scenario: Stale write results

- Given a branch switch in flight
- When the explorer root changes, or the SSH connection is lost and reconnects, before it completes
- Then its result is not applied to the new root or connection, and the head line shows the state read afterwards

### Requirement: Git view discard actions

While the git view is showing, each file row in "Changes", "Staged Changes" and "Untracked" MUST offer an Undo action, except the rows this requirement excludes; rows in "Merge Changes" and directory rows MUST NOT offer it. The Undo action MUST be an icon button at the row's right, immediately before the status dot, shown only while the pointer is over the row or keyboard focus is on the row or on the button. It MUST be reachable by Tab from its row, have a target of at least 24×24, and show keyboard focus unclipped with the look and motion `Branch list row states` gives the trash, check and x buttons (its glyph in `TEXT_PRIMARY`, the x's in `ERROR`, the check's in `ACCENT`). Its tooltip and accessible name MUST say what it does: `Discard changes to {name}` in "Changes", `Unstage {name}` in "Staged Changes" and `Delete {name}` in "Untracked", with `{name}` sanitized. While it is shown, the path text MUST truncate before it rather than be covered. Activating it MUST NOT activate the row: no diff or file view opens and the left surface is unchanged.

Undo MUST mean, per section:

- "Changes": the working-tree file is restored to its staged content (the index version, which equals the last commit's version when nothing is staged for it); a path deleted in the working tree is recreated. The index and every other path are unchanged. The discarded working-tree edits cannot be recovered by Made.
- "Staged Changes": the path is unstaged: its index entry returns to the last commit's version, for a staged rename both the new and the previous path are unstaged, and for a staged copy only the new path is, so a change staged for the copied file keeps its own row; a rename or copy with one side outside the explorer root is skipped, as this requirement states below. The working tree MUST NOT change: a staged addition becomes untracked, a staged deletion becomes an unstaged deletion, and staged content stays in the working-tree file. In a repository with no commits, unstaging removes the path from the index and keeps the working-tree file.
- "Untracked": the file is deleted from the working tree. On a local workspace whose location has a usable trash it MUST move to the trash under the trash rules of `Explorer File Operations`; otherwise, and on every SSH workspace, it MUST be deleted permanently under the permanent-deletion rules there, a symlink being removed as the link. An untracked file is never recoverable from git, so a permanent deletion always needs the confirmation that states permanence. Folders that the deletion leaves empty MUST be kept.

A file listed in both "Staged Changes" and "Changes" MUST keep both meanings independently: Undo on its "Changes" row discards only its unstaged edits and leaves its staged change and its "Staged Changes" row; Undo on its "Staged Changes" row unstages the staged change and leaves the working-tree file, with both changes, as one "Changes" row. A "Changes" row of a submodule, or of a path recorded only as intended to add, MUST NOT offer Undo, because restoring it would need to enter the submodule or the index holds no content for it; a "Staged Changes" row of a submodule MAY be unstaged. When the working-tree file of a "Staged Changes" row is missing, its staged content exists only in the index, and its confirmation MUST say that the staged content will be lost.

Activating Undo MUST replace it in that row with a check icon button (`Confirm`) and an x icon button (`Cancel`), keeping the row geometry, and MUST replace the row text with a question whose action words stay visible because the name truncates first: `Discard changes to {name}?`, `Unstage {name}?`, `Move {name} to Trash?` (`Recycle Bin` on Windows) or `Delete {name} permanently?`. While the trash usability is being determined the question MUST be neutral, `Delete {name}?`, naming neither the Trash nor permanence. The `Confirm` tooltip MUST add `This cannot be undone.` for a discard of "Changes" and for a permanent deletion, and `The staged content will be lost.` for a staged row whose working-tree file is missing. When the row's file is open in the tab's file view with unsaved edits and the action changes or removes the working-tree file ("Changes" and "Untracked"), the row MUST also show `unsaved edits` after the question, and the `Confirm` tooltip MUST say that the open document keeps its unsaved edits. Cancel, Escape, or moving focus out of the row MUST restore the row with nothing changed. While the trash usability of an untracked row is being determined, or the state of the file is being recorded as this requirement states below, `Confirm` MUST be disabled; when the trash is found unavailable only after `Move {name} to Trash?` was confirmed, nothing MUST have been removed and the row MUST ask `Delete {name} permanently?` instead.

While the git view shows at least one row that offers Undo, the git view MUST show an `Undo all changes` icon button, with that tooltip and accessible name, at the right end of the title line of the first group shown, flush with the right end of the git sync strip's fetch control; it MUST be absent otherwise, MUST NOT be a text action and MUST NOT be in the explorer header, which keeps only the head line and the Explorer and Source Control view icons. Activating it MUST open a confirmation dialog owned by the workspace, titled `Undo all changes?`, that lists per section the number of rows and what will happen: "Changes" restored to their staged content, "Staged Changes" unstaged with their content kept in the working tree, "Untracked" moved to the Trash or deleted permanently (with both counts when both apply), and the number of rows left unchanged ("Merge Changes", directory rows and rows without Undo). It MUST state that discarded changes cannot be recovered whenever it includes "Changes" rows or permanent deletions, MUST name each affected file that is open with unsaved edits and say that the editor keeps them, and MUST offer `Undo All` and `Cancel`, with Escape choosing Cancel. While the trash usability, the checks of `Hardened git discard writes` or the recording of the files' states are pending, it MUST show `Undo All` disabled in its place and its text MUST be neutral about the Trash and permanence. When those checks refuse a working-tree restore and the dialog includes "Changes" rows, it MUST show the refusal reason and offer only `Cancel`.

`Undo All` MUST act only on the rows listed when it was confirmed, in this order: restore the "Changes" rows, then unstage the "Staged Changes" rows, then delete the "Untracked" rows. Staged content therefore survives as unstaged changes in the working tree, and a file that becomes untracked because it was unstaged MUST NOT be deleted. A step that fails MUST stop the later steps; a path that is skipped under this requirement or `Hardened git discard writes` is not a failed step, and the other paths and later steps continue, except that a path whose restore was skipped, or which git reported as written but is still listed as changed, MUST NOT be unstaged by the same Undo all (with it the other path when it belongs to a staged rename), and the result MUST say that its unstage was skipped for that reason. Whatever was already written stays done, including the part of a step that completed before it failed. An untracked file whose move to the trash fails as unavailable MUST be kept and reported, because nothing is deleted permanently without a confirmation that states permanence.

The result of every discard, whether it succeeded, was refused, failed, or stopped partway, MUST say what was done, what was skipped and what was not attempted, with a plain reason for each skip and git's sanitized, bounded message for a failure or as a warning of a write that completed, for a single row as well as for an Undo all; an Undo all MUST say so per section. What was done MUST be decided by reading status again once after each step that wrote (the restores, or the unstages, of one discard), also when git reported success, and never from git's success or failure alone; a path git reported as written that is still listed as changed MUST be reported as such, and a path whose outcome Made cannot establish MUST be reported as unknown, never as done or unchanged. The paths Made names in results and reasons MUST lie inside the explorer root; git's own message is exempt. A long list MAY be shown as counts with the first names.

Before writing, Made MUST re-read status with the hardened reads and act only on paths still in their confirmed section state; a path whose state changed MUST be skipped and reported. An untracked file MUST still be untracked and not ignored when its group is checked, as `Hardened git discard writes` states, and a directory that git lists MUST NOT count as the file of a row. When a confirmation for a "Changes" or "Untracked" row opens, per row or for Undo all, Made MUST record the state of each working file it would replace or delete: its identity, size, modification time and permission bits (file attributes on Windows), its status-change time where the platform has one, its content when it is at most 2 MiB, or that it does not exist. Immediately before the write or deletion, a path whose state differs, or cannot be read, MUST be skipped with the reason `changed since you asked` (or that it could not be read), so a program writing files while the question is open loses nothing. Over SSH the server MUST record the state and check it. Asking again records the state anew. A discard acts only on the ordinary case: whatever `Hardened git discard writes` or this requirement does not plainly allow MUST be skipped, unchanged on disk and in the index, with a reason that says it can be done in the terminal. Only paths under the explorer root are acted on. A staged rename or copy with one side outside the explorer root, in either direction, MUST be skipped with that reason, although the git view lists its inside half as an ordinary addition or deletion. A path that is both staged and untracked, such as a file removed from the index but kept on disk, MUST keep both rows and both meanings: the untracked record MUST NOT hide the staged one, its "Staged Changes" row MUST be undoable, and in an Undo all its "Untracked" row MUST be skipped and reported, because the unstage made the file tracked again. Undo MUST act on the file whose exact name git reported, byte for byte, even when that name is not valid text and is shown sanitized; when the exact name cannot be carried to where the discard runs, the row MUST NOT offer Undo. A discard MUST run only on that explicit, confirmed user action in the owning tab and off the UI thread.

While a discard runs, its row, or the `Undo all changes` button, MUST show a busy state; Made MUST NOT start another discard or a branch operation in that tab, and MUST NOT start a discard while a branch operation of that tab runs; every other Undo button, the `Undo all changes` button and the branch-list actions MUST be disabled meanwhile, and the UI MUST stay responsive. This MUST hold for whatever write is really running for the tab, also one that started under a root the tab has since left, and one that still runs on the server after a reconnect, until that write ends. A confirmed step that waits for another write to end MUST run only for the repository and root it was confirmed for; when the tab shows another by then, it MUST be dropped and nothing written. A running discard MUST NOT be cancelled or killed by a time limit: after a reasonable time it MUST show that it is still running, and its result MUST be shown when it finishes. On success the rows update through the existing live updates. An internal failure of a discard MUST NOT leave it shown as running or keep later writes blocked: once no git process of it is running, the controls MUST be enabled again, its outcome MUST be reported as unknown and status MUST be read again. A refusal, skip or failure MUST appear in its row while that row is visible, and otherwise as one dismissible notice in the explorer card carrying the sanitized reason.

A discard MUST NOT save, reload or discard a document's unsaved edits. After a discard, a clean file view of an affected file MUST refresh, or show the unavailable-file message for a deleted file, under `File View and Editing`; a document with unsaved edits MUST keep them and show the disk-change notice, or the file-no-longer-exists notice, under `Unsaved Edits Protection`; and an open diff of an affected change MUST update or show `No changes` under `Git change diff view`. The Open workspace screen and the diff view MUST NOT offer Undo.

#### Scenario: Undo actions appear on hover and focus

- Given the git view lists a modified file in "Changes", a staged file in "Staged Changes", an untracked file in "Untracked", a conflicted file in "Merge Changes" and an untracked directory row
- When the user hovers each row, and then moves keyboard focus to each row and presses Tab
- Then the Changes, Staged and Untracked rows show an Undo button before their status dot named `Discard changes to {name}`, `Unstage {name}` and `Delete {name}`, Tab reaches it with its glyph colored and unclipped, and the conflicted and directory rows show none

#### Scenario: Undo button does not open the diff

- Given a modified file row in "Changes" with no diff open
- When the user activates its Undo button and then Cancel
- Then no diff or file view opens, the left surface is unchanged, and the file is unchanged

#### Scenario: Discard a modified file

- Given a tracked file with unstaged edits and no staged change
- When the user activates its Undo, sees `Discard changes to {name}?` with a `Confirm` tooltip ending `This cannot be undone.`, and confirms
- Then the working-tree file equals its last committed version, its "Changes" row disappears, and no other file or the index changed

#### Scenario: Discard recreates a deleted file

- Given a tracked file deleted in the working tree and listed in "Changes" as deleted
- When the user confirms its Undo
- Then the file is recreated with its staged content and the row disappears

#### Scenario: Unstage keeps the working tree

- Given a staged modification, a staged addition, a staged deletion and a staged rename `old.txt` to `new.txt`
- When the user confirms Undo on each "Staged Changes" row
- Then the modification's working-tree file is unchanged and listed in "Changes", the addition is listed in "Untracked" with its content intact, the deletion is listed in "Changes" as deleted, the rename leaves `new.txt` untracked and `old.txt` listed as deleted in "Changes", and no working-tree byte changed

#### Scenario: Partially staged file

- Given a file with one staged change and one unstaged change, listed in "Staged Changes" and "Changes"
- When the user confirms Undo on its "Changes" row, and in a second identical case confirms Undo on its "Staged Changes" row
- Then in the first case the working-tree file holds only the staged change, its "Changes" row disappears and its "Staged Changes" row remains; in the second the index matches the last commit, the working-tree file still holds both changes, and the file is listed only in "Changes"

#### Scenario: Staged content that exists only in the index

- Given a staged addition whose working-tree file was then deleted
- When the user activates Undo on its "Staged Changes" row
- Then the `Confirm` tooltip says that the staged content will be lost, and confirming removes the path from the index

#### Scenario: Excluded rows

- Given a submodule whose checked-out commit differs from the index in "Changes", the same submodule change staged in "Staged Changes", a path added with intent to add, and a conflicted path
- When the user inspects each row
- Then the submodule and intent-to-add "Changes" rows and the conflicted row offer no Undo, and the staged submodule row offers Undo that unstages it without entering the submodule

#### Scenario: Delete an untracked file to the trash

- Given a local workspace whose location has a usable trash and an untracked file `scratch.log`
- When the user activates its Undo, sees `Move scratch.log to Trash?`, and confirms
- Then the file is in the operating system's trash, its row disappears, and git was not used to delete it

#### Scenario: Permanent deletion of an untracked file

- Given an untracked file on an SSH workspace, and the same file on a local workspace whose location has no usable trash
- When the user activates its Undo
- Then the row asks `Delete {name} permanently?` with a `Confirm` tooltip ending `This cannot be undone.`, nothing is removed before Confirm, and Confirm deletes it permanently (on the server for SSH)

#### Scenario: Trash found unavailable after confirming

- Given a local untracked file whose trash usability is unknown and whose move to the trash fails as unavailable
- When the user confirms `Move {name} to Trash?`
- Then nothing is removed, the row asks `Delete {name} permanently?`, and the file is deleted only after that confirmation

#### Scenario: Untracked folder of files

- Given an untracked folder `gen/` holding `a.txt` and `b/c.txt`, each listed as its own "Untracked" row, and an untracked folder holding its own git repository listed as a directory row
- When the user undoes `gen/a.txt` and `gen/b/c.txt`, and inspects the directory row
- Then both files are removed, the folders `gen/` and `gen/b/` are kept, and the directory row offers no Undo and is not deleted

#### Scenario: Inline confirmation cancels

- Given a row showing its inline confirmation
- When the user activates Cancel, then starts again and presses Escape, then starts again and moves focus to another row
- Then each time the row returns to its normal state and nothing changes

#### Scenario: Discard of a file open without unsaved edits

- Given a modified file open in the file view with no unsaved edits
- When the user confirms Undo on its "Changes" row
- Then the row shows no `unsaved edits` text, and the file view shows the restored content within 1 second

#### Scenario: Discard of a file open with unsaved edits

- Given a modified file open in the file view with unsaved edits, and an untracked file open with unsaved edits
- When the user activates Undo on each row, reads the confirmation and confirms
- Then each question shows `unsaved edits` and its `Confirm` tooltip says the document keeps them, the first document keeps its edits and shows the disk-change notice with Reload and Keep my edits, the second keeps its edits and shows that the file no longer exists, and neither document is saved

#### Scenario: Open diff after a discard

- Given the diff of a modified file's "Changes" row is open
- When the user confirms Undo on that row
- Then the diff shows `No changes`

#### Scenario: Undo all with mixed sections

- Given two modified files in "Changes", one of them open with unsaved edits, one staged addition, one partially staged file, three untracked files on a local workspace with a usable trash, and one conflicted file
- When the user activates `Undo all changes`, reads the dialog, and chooses `Undo All`
- Then the dialog lists "Changes" 3 restored to their staged content, "Staged Changes" 2 unstaged with content kept, "Untracked" 3 moved to the Trash, and 1 row left unchanged, states that discarded changes cannot be recovered, and names the open file with unsaved edits; afterwards the modified files match their staged content, the partially staged file holds its staged change as an unstaged change, the staged addition is untracked and was not deleted, the three untracked files are in the trash, and the conflicted file is unchanged

#### Scenario: Skipped restore keeps its staged change

- Given a partially staged file and a staged rename whose new file has unstaged edits, the restore of each being skipped because its staged content is not available locally, and another partially staged file that can be restored
- When the user confirms `Undo All`, locally and on an SSH host
- Then the two skipped files keep their working-tree content and their staged changes, both paths of the rename included, the result says that their restore was skipped and their unstage was skipped because of it, and the other file is restored and unstaged

#### Scenario: Undo all on an SSH workspace states permanence

- Given an SSH workspace with one modified file and two untracked files
- When the user activates `Undo all changes`
- Then the dialog says the two untracked files will be deleted permanently on the server and that discarded changes cannot be recovered, and Cancel and Escape leave everything unchanged

#### Scenario: Undo all stops at a failed step

- Given "Changes", "Staged Changes" and "Untracked" rows, and a stale `index.lock` that makes the restore fail
- When the user confirms `Undo All`
- Then git's message is shown, nothing is unstaged or deleted, and the result says that no section was undone

#### Scenario: State changes between confirmation and write

- Given an untracked file listed in "Untracked" and a modified file listed in "Changes"
- When the user opens the inline confirmation of each, then stages both files in the terminal, then confirms each
- Then the untracked file is not deleted, the modified file's index and working tree are unchanged by Made, and Made reports for each, in its row or in the explorer-card notice, that the change is no longer as confirmed

#### Scenario: One write at a time

- Given a discard is running
- When the user tries another Undo, `Undo all changes` and a branch switch, and later starts a branch switch and then tries an Undo while it runs
- Then no second write starts, the controls are disabled while a write runs, and the UI stays responsive

#### Scenario: Write gate after a root change

- Given a discard of one root still running while the explorer moves to another root of the same tab
- When the user tries an Undo, `Undo all changes` and a branch switch in the new root
- Then none of them starts until the running write has ended, the controls are disabled meanwhile, and the old root's result is not applied to the new one

#### Scenario: Held confirmed step of another repository

- Given a confirmed Undo all step that waits for a branch switch to end, and a root change to another repository meanwhile
- When the branch switch ends
- Then the step is dropped, nothing is written in either repository, and the controls are enabled again

#### Scenario: Warning of a single row

- Given a "Changes" row whose restore succeeds while git prints a warning, such as from a global filter
- When the user confirms its Undo
- Then the row is reported as done with git's sanitized warning, in the row while visible and otherwise in the explorer-card notice

#### Scenario: Neutral wording while the trash is probed

- Given an untracked row and an Undo all whose trash usability is not known yet
- When the user opens the question and the dialog
- Then the row asks `Delete {name}?` and the dialog names neither the Trash nor permanence, `Confirm` and `Undo All` are shown disabled in their place, and once the usability is known the wording states what will happen and the control becomes active after the arming delay

#### Scenario: Server write still running after a reconnect

- Given a discard running on an SSH host when the connection is lost
- When the client reconnects while it still runs, and the user tries an Undo and a branch switch, and later it ends
- Then the controls stay disabled with the still-running state, no second write starts, and when it ends the git view shows its effect and the controls are enabled again

#### Scenario: Closing a tab or quitting during a remote discard

- Given, on an SSH host, a running restore of an Undo all, and separately an untracked deletion of many files
- When the user closes the tab or quits the app while each runs, and attaches again before the lease ends
- Then the git write finishes and the later steps were not started, the deletion stopped between two files with the deleted ones gone and every other file untouched, the close reports that a write continues only for the git write, and the git view shows the state read from the server

#### Scenario: Lease ends during a remote discard

- Given a restore still running on the server when the SSH-07 lease ends
- When the lease ends
- Then git and all its child processes are stopped, no later step starts, and the next attach shows the state read from the server

#### Scenario: A large remote Undo all does not delay the terminal

- Given an SSH workspace with an Undo all over tens of thousands of paths and a terminal in which the user types
- When the Undo all is asked, recorded, sent and answered
- Then typed keys reach the remote terminal and its output shows as without the transfer, and the dialog stays responsive

#### Scenario: Remote transfer limits

- Given an SSH workspace and an Undo all larger than the transfer bound, and one whose transfer is cut off before its last part
- When the user opens the dialog and confirms each
- Then the first shows a reason and only `Cancel` with nothing written, and the second is dropped with nothing written and reported as not done

#### Scenario: Slow discard completes

- Given an Undo all on a large working tree that runs far longer than usual
- When the user waits
- Then git is never killed at a time limit, after a reasonable time the button shows the discard as still running, and its result is shown when git finishes

#### Scenario: No discard outside the git view rows

- Given an open diff, the Open workspace screen and the file tree
- When the user inspects them by pointer and keyboard
- Then no Undo, discard, unstage or revert action exists there

### Requirement: Hardened git discard writes

Every git write of `Git view discard actions`, restoring the working-tree files of "Changes" rows and unstaging "Staged Changes" rows, locally or through the remote helper, MUST be hardened exactly as `Hardened git branch writes` requires of branch writes, except where this requirement says otherwise: the configuration overrides and child-environment rules of `Hardened read-only git reads`, with git's normal locks; repository hooks, including hooks defined in git configuration, never run, and the write is refused with a reason and nothing is written when the configured hooks cannot be determined or disabled; submodule recursion disabled; no credential prompt and no editor; no `GIT_REDIRECT_*` variable inherited and every transport disallowed, for every process of the hardened runner, as `Hardened read-only git reads` requires, including transports the repository's configuration allows; an unstage that needs missing objects of a partial clone fails without network access and surfaces git's message, while a restore follows the missing-content rule below; off the UI thread with bounded output, carrying the root generation and, for SSH, the connection epoch, a result for a previous root or connection not being applied; never killed at a time limit, shown as still running after a reasonable time; a local write still running at quit MAY be abandoned only by stopping git and all its child processes, after which Made reports nothing further; an SSH restore or unstage that git has started finishes on the server under the SSH-07 lease when the tab is closed, the app quits or the connection drops, is never killed before the lease ends, and its outcome is reflected by the git view at the next attach, while steps of an Undo all not yet started stay unstarted; a server-side deletion of untracked files stops between two files when the tab is closed or the app quits, what was deleted staying deleted and the rest untouched, and continues under the lease when only the connection drops; when the lease ends a git write still running is stopped with all its child processes; and the unknown-outcome rule of SSH-04 when the connection is lost.

Restoring working-tree files writes file content through git's checkout conversions, so it MUST apply the filter rule of a branch switch: before the write Made MUST read the scope of every `filter.<driver>.*` key; a driver whose keys come only from the global or system scope MUST run normally (for example git-lfs); when any driver has a key from a repository-controlled scope, when the installed git cannot report scopes and any filter driver is configured, or when the scope read fails or is malformed, the restore MUST NOT run and MUST be refused with `This repository defines its own file filters, so Made will not discard changes here. You can discard them in the terminal.`, writing nothing. Unstaging changes only the index and writes no working-tree file, so it MUST NOT be refused for filter drivers; it MUST neutralize repository-scoped drivers, or every driver on git without scope support, as a status read does, so that no repository-defined filter runs, and it MUST fail closed when the driver scopes cannot be read, as a status read does.

Paths MUST be passed to git as literal paths after an end-of-options separator, never interpreted as pathspec patterns, options or shell text, so each write acts on exactly the listed paths. Git MUST NOT compose, decompose or otherwise change a name a discard gives it, whatever the repository or platform defaults, so the bytes git reported are the bytes it acts on, including names with `*`, `?`, `[`, `:`, a leading `-`, spaces, newlines or non-UTF-8 bytes; an Undo all MUST act on any number of paths without being limited by the command-line length; over SSH its request is limited only by a documented transfer bound, of at least 100,000 paths, beyond which it MUST be refused with a clear message and nothing written. A list of paths or objects given to git MUST be complete before that git process starts, so an interruption can never make git act on a shortened list or a shortened name. Every read a discard needs, including the status re-read, the staged-entry and object-presence reads, the driver-scope read and the configured-hook read, MUST be hardened as `Hardened read-only git reads` requires, with lazy fetching off. The status re-read MUST be read whole; when it exceeds its bound, is malformed or fails, the discard MUST be refused with a clear message and nothing written, never run on a partial list.

A discard MUST NOT change or remove anything that was not confirmed, in particular anything git itself would remove or include for a listed path. Each of the following MUST be skipped and reported with its reason, unchanged on disk and in the index, whichever way the paths are given to git:

- Restore or untracked deletion, name not exact: some component of the path does not exist on disk under exactly the listed name, byte for byte, while the filesystem finds an entry for it (a name that differs by letter case, Unicode normalization or a short name). A component is acceptable when its exact entry exists, or, for a restore, when the filesystem finds no entry for it at all.
- Restore or untracked deletion, same file under another name: another tracked path, or another path git lists, names or could name the same file through the filesystem's rules. Two paths that have the same file identity while the file has a single link are such a case even when each has its own exact entry. A hard link, with several links and each name its own exact entry, is not. Two paths of one request that do so MUST both be skipped.
- Any write, names that collide when folded: a path to be written, one of its parents, or something beneath it equals a different tracked path, path of the request, or parent of one after full Unicode case folding and normalization (so `ß` equals `ss` and the `fi` ligature equals `fi`), although their exact names differ, for example the symlink `a` beside `A/x`. Both MUST be skipped, confirmed or not, except where both exist on disk as different files or different folders, each under its own exact entry, and neither is a parent of the other when folded. The two paths of a staged rename that differ only this way, such as a rename that changes only letter case, collide and MUST be skipped as a pair.
- Not a plain file: for a restore, what exists at the path is anything other than a regular file or a symlink; for an untracked deletion, anything other than a regular file or a symlink, or nothing. A directory (whatever it holds), FIFO, socket, device, junction or other reparse point is neither.
- Restore or untracked deletion, blocked parent: a parent folder of the path inside the working tree exists and is not a real directory, such as a file, symlink, junction or other reparse point, or lies on another device than the top level of the working tree, such as a mounted folder. For a restore an absent parent is allowed and is recreated.
- Restore or unstage, other entries above or beneath: at a parent path of a path to be written, or beneath it, there is an index entry of any kind (staged, unmerged, intent-to-add or unchanged) or, for an unstage, also a staged deletion or the previous path of a rename or copy, that is not itself confirmed and acted on in the same step. When all of them are confirmed and acted on in that step, all are undone, each once. Skipping a path makes it unconfirmed for the paths above and beneath it. A restore writes only what the index holds, so a staged deletion above or beneath it does not stop it.
- Restore or untracked deletion, changed since asked: the file is not as recorded when the confirmation opened, under `Git view discard actions`.
- Restore or unstage, git's own folder: some component of the path is `.git`, or a name that a filesystem could read as `.git` (letter case, trailing dots or spaces, a short name, an alternate stream, ignored characters), which an ordinary index never holds. This holds also when the folder does not exist yet.
- Any write or untracked deletion on a Windows host, name read differently: some component of the path ends with a dot or a space, contains a colon or a backslash, or is a reserved device name (such as `CON`, `NUL`, `COM1` or `LPT1`, with or without an extension). On every host, git's own protections against NTFS and HFS+ name tricks MUST be forced on for every git process of a discard, whatever the repository configures.
- Unstage, previous path or deleted path in the index again: the previous path of a staged rename still has an index entry of any kind. The rename MUST be skipped as a pair. A staged deletion whose path is in the index again, staged or intent-to-add, MUST be skipped too.
- Restore, missing content: the staged content of the path is not present in the local repository as file content (for example in a partial clone), or that cannot be determined, including when git answers for only some of the paths asked. The working-tree file MUST stay exactly as it was, and no network access is attempted.
- Restore or unstage, special entries: the index entry is flagged assume-unchanged or skip-worktree or is unmerged; for a restore also when it is a submodule, is recorded only as intended to add (including when its file is missing on disk), or is absent. This holds even when the git view could not tell and offered Undo.

The checks on disk, including the comparison with the recorded state, MUST be made on the machine that writes and repeated immediately before each git process that writes, and restores MUST be given to git in small groups, so that little time passes between a check and its write; the remaining window, until git reaches the path, is not closed. Untracked deletions MUST be made in groups of at most 64 files: for each group, before its first deletion, Made MUST read status again (with its filter-scope read) and repeat the alias and folded-name checks; these reads expire after a few seconds, after which the rest of the group MUST be read and checked again before its next file. Immediately before each file Made MUST repeat the checks of its exact name, its parents, its kind and its recorded state; when the reads of a group fail, every file of that group not yet deleted MUST be skipped with that reason, without reading again for each of them, and the other groups continue; a file that becomes tracked or ignored, or gets an alias, after the reads that apply to it is a remaining window like the one above. A discard request MUST be limited to the explorer root where it executes, and one that names a path outside it MUST be refused whole. When git completes but reports an error from a trusted global or system filter, its message MUST be shown as a warning beside what actually happened. When a restore did not complete and its file is missing, empty or otherwise changed, for example because a trusted `required` global filter failed, the result MUST say plainly which of these happened to the working-tree file, and MUST say that its staged content is intact only after reading that content succeeded; otherwise it MUST also say that its staged content could not be read. Deleting an untracked file is a filesystem deletion under `Explorer File Operations`, not a git write, and MUST NOT run `git clean` or any git write.

#### Scenario: Repository hooks never run for a discard

- Given a repository whose hooks directory and a locally configured hooks path contain `post-checkout`, `post-index-change` and `reference-transaction` hooks that write a marker file, configuration-defined hooks that do the same, and Made started with `GIT_DIR` and `GIT_INDEX_FILE` set
- When the user restores a "Changes" row, unstages a "Staged Changes" row and runs Undo all, locally and on an SSH host
- Then no hook runs and no marker is written, no inherited `GIT_*` variable reaches git, and each discard completes or is refused by git

#### Scenario: Configured hooks that cannot be determined refuse the discard

- Given a git with configuration-defined hooks where Made cannot determine or disable them
- When the user confirms a restore and an unstage
- Then each is refused with a reason and nothing is written

#### Scenario: Repository-defined filters refuse a restore but not an unstage

- Given a repository with a local-scope filter driver whose `smudge` and `clean` commands write a marker file, one modified file in "Changes" and one staged file
- When the user confirms Undo on the "Changes" row, confirms Undo on the staged row, and opens `Undo all changes`
- Then the restore is refused with the file-filters message and the file is unchanged, the unstage succeeds, no marker is written, and the Undo all dialog shows the file-filters reason with only Cancel

#### Scenario: Global LFS restore works

- Given git-lfs configured only in the global scope and a modified LFS-tracked file
- When the user discards its changes
- Then the file holds its real staged content, not pointer text

#### Scenario: Old git and unreadable scopes

- Given git older than 2.26 with a global git-lfs filter configured, then a git whose scope read fails
- When the user confirms a restore and an unstage in each
- Then each restore is refused with the file-filters message, the unstage on old git runs with every driver neutralized, and the unstage with a failed scope read is refused and writes nothing

#### Scenario: Pattern-like and option-like file names

- Given modified tracked files named `*.txt`, `a[1].txt`, `:x.md` and `-rf.txt`, and another modified file `b.txt`
- When the user discards `*.txt`, then each of the others in turn
- Then each discard restores exactly the named file, `b.txt` keeps its edits until its own discard, and no name is read as an option or pattern

#### Scenario: Partial clone and submodules

- Given a partial clone whose staged content for a restore needs missing objects, and a repository with `submodule.recurse` enabled and a staged submodule change
- When the user restores the file and unstages the submodule
- Then the restore is skipped with its file unchanged and the result says that its content is not available locally, no network transport is attempted, and the unstage changes only the index without entering the submodule

#### Scenario: Something not replaceable in the place of a restored file

- Given a tracked file `foo` deleted on disk with a directory in its place holding an untracked file, an ignored file and, in a second case, another git repository, and in further cases a FIFO, a socket and, on Windows, a junction in its place
- When the user confirms Undo on the `foo` row, alone and in an Undo all with another modified file, with the path list read from git's input and with operands
- Then `foo` is skipped with a reason that says it can be done in the terminal, whatever was in its place is unchanged, every file and the nested repository are byte-identical afterwards, and the other modified file is restored

#### Scenario: Names that differ only for the filesystem

- Given a case-insensitive or normalizing filesystem and, in turn, a tracked `foo` whose only entry on disk is `Foo`, a tracked name whose entry on disk has another Unicode normalization, an index with both `Foo` and `foo` where only `foo` exists on disk, tracked `A/f` and `a/f` of which one folder exists, and an untracked file that a tracked path also names
- When the user confirms Undo on each listed row and an Undo all, with the path list read from git's input and with operands
- Then every one of them is skipped with its reason, all files keep their content and their entry names, the untracked file is not deleted, and a modified file with an exact, unshared name is restored

#### Scenario: Hard links with their own names

- Given a modified tracked file that is a hard link of another file inside the root, each with its own exact entry, and separately two entries that show the same file identity with a link count of one
- When the user confirms Undo on the row of one of each
- Then the hard link is restored and the other name keeps its content, and the second is skipped with its reason; on a platform with a status-change time, when both names of a hard link are confirmed untracked files, the second is skipped as changed since asked after the first was deleted, because its link count and status-change time changed, and there, when both names of a hard link are confirmed "Changes" rows restored in different groups of one discard, the second is skipped the same way after the first was restored, while both are restored when they are in the same group

#### Scenario: Folded names that collide with a parent

- Given a tracked symlink `a` and a tracked `A/x`, tracked `straße/f` and `STRASSE` and tracked names that differ by a ligature, each changed and partly absent on disk, on any filesystem
- When the user confirms Undo on each row and Undo all, with the path list read from git's input and with operands
- Then every colliding path is skipped with its reason, unchanged on disk and in the index, and nothing is written through the symlink

#### Scenario: Folders and files that differ only by case on a case-sensitive filesystem

- Given a case-sensitive filesystem with the existing folders `Docs` and `docs` and the existing files `Makefile` and `makefile`, each holding or being a modified tracked file
- When the user confirms Undo on each row and Undo all
- Then every one of them is restored

#### Scenario: Case-only rename

- Given a staged rename of `readme.md` to `README.md`
- When the user confirms Undo on its row and Undo all, with the path list read from git's input and with operands
- Then it is skipped with a reason that says it can be done in the terminal, and the index and the working tree are unchanged

#### Scenario: Parent on another device

- Given a folder inside the working tree on which another filesystem is mounted, holding a modified tracked file and an untracked file, and an overlay filesystem where files but not folders report another device
- When the user confirms Undo on each row
- Then both files in the mounted folder are skipped with the reason and unchanged, and a modified file on the overlay filesystem is restored

#### Scenario: Untracked deletion acts only on a plain file

- Given untracked file rows that, after their confirmation opened, were replaced by a directory, another repository that git lists as a directory, a FIFO and a symlink
- When the user confirms each, and an Undo all with another untracked file
- Then none of the replacements is deleted, each is reported as changed or not a plain file, and the other untracked file is deleted

#### Scenario: File changed while the question is open

- Given open inline confirmations and an open Undo all for a modified file, an untracked file, a file missing on disk and a file larger than 2 MiB, locally and on an SSH host
- When a program rewrites the modified and the large file, rewrites the untracked file with the same size and modification time, and creates the missing file, and the user then confirms
- Then each is skipped with `changed since you asked`, except that a file that git no longer lists as confirmed is reported as such, every file keeps the program's content, untouched files of the same Undo all are done, and asking again acts on the new content

#### Scenario: Restore beside a staged deletion

- Given a staged deletion of `foo` with `foo/a` added and then edited, and in a second repository a staged addition of `foo`, then edited, over a staged deletion of `foo/a`
- When the user confirms Undo on the "Changes" row in each
- Then the file holds its staged content and the index is unchanged

#### Scenario: Parent of a restored file is not a folder

- Given tracked files `d/f` and `e/g` deleted on disk, with an untracked file in the place of folder `d` and, in the place of `e`, a symlink to a folder or, on Windows, a junction, and a tracked file `h/i/j` whose folders `h` and `h/i` were deleted
- When the user confirms Undo on each row, with the path list read from git's input and with operands
- Then `d/f` and `e/g` are skipped with the reason, the file `d`, the entry `e` and the folder it points to are unchanged, and `h/i/j` is recreated with its folders

#### Scenario: Unconfirmed entries beneath an unstaged path

- Given, in separate repositories, a staged deletion of `foo` with staged additions `foo/a` and `foo/b`, a staged deletion of `foo` with `foo/a` added with intent to add, a staged rename `foo` to `bar` with a staged addition `foo/x`, and an unconfirmed copy whose previous path lies beneath a confirmed path
- When the user confirms Undo only on `foo`, only on `foo`, only on the rename, and only on that path, with the path list read from git's input and with operands
- Then each is skipped with the reason that other entries are beneath it, and the index is unchanged

#### Scenario: Unconfirmed entry above an unstaged path

- Given a staged addition of the file `foo` over staged deletions of `foo/a` and `foo/b`
- When the user confirms Undo only on `foo/a`, and later Undo all, with the path list read from git's input and with operands
- Then the first is skipped with its reason and the staged addition of `foo` is unchanged, and the second unstages all three once with no working-tree byte changed

#### Scenario: Everything beneath is confirmed

- Given a staged deletion of `foo` with staged additions `foo/a` and `foo/b`
- When the user confirms Undo all, with the path list read from git's input and with operands
- Then all three are unstaged once with no error, `foo/a` and `foo/b` keep their content as untracked files and are not deleted, and the result reports all three as done

#### Scenario: Staged removal of a file kept on disk

- Given a tracked file removed from the index and kept on disk, listed in "Staged Changes" as deleted and in "Untracked"
- When the user confirms Undo on its "Staged Changes" row, and in a second identical case confirms Undo all
- Then in both cases the file is tracked again with its content on disk unchanged, and in the second its "Untracked" row is skipped and reported and the file is not deleted

#### Scenario: Rename or copy across the explorer root

- Given the explorer root is the subfolder `in` and, in separate cases, a staged rename `out/f` to `in/f` listed as an addition, a staged rename `in/g` to `out/g` listed as a deletion, and a staged copy of `out/o` to `in/c` listed as an addition
- When the user confirms Undo on each row and in an Undo all, with the path list read from git's input and with operands
- Then each is skipped with a reason that says it can be done in the terminal and names no path outside `in`, and the index and the working tree are unchanged for both sides

#### Scenario: Staged copy

- Given a repository where git reports a staged copy of `o` to `c`, both inside the explorer root, while `o` also has a staged modification
- When the user confirms Undo on the `c` row, with the path list read from git's input and with operands
- Then only `c` is unstaged and becomes untracked with its content intact, and the staged modification of `o` is unchanged

#### Scenario: Request outside the explorer root

- Given a discard request that names a path outside the explorer root
- When the discard executes, locally and on an SSH host
- Then it is refused whole and nothing is written

#### Scenario: Missing content is never written

- Given a modified file whose staged content is missing from a partial clone and another whose content is present, then a staged entry whose id names something that is not file content or is not a valid object id, then a git that stops answering after the first of several objects
- When the user confirms Undo all in each, with the path list read from git's input and with operands
- Then files with missing, wrong or unanswered content are byte-identical and reported as skipped with the reason, files git answered for as present are restored, and no network transport is attempted

#### Scenario: Transports never run for a discard

- Given a partial clone whose configuration allows a custom transport and whose remote uses it, a helper program for that transport on the search path that writes a marker, and a git that ignores `GIT_NO_LAZY_FETCH`
- When the user restores a file whose content is missing, unstages a path and reads the git view
- Then the helper never runs, no marker is written, the file is unchanged, and each operation completes, is skipped or is reported as failed

#### Scenario: Flagged entries are skipped

- Given files flagged assume-unchanged and skip-worktree, one with a staged change and one that status lists
- When the user confirms Undo on each row
- Then each is skipped with its reason, and its content, index entry and flag are unchanged

#### Scenario: Submodule and intent-to-add refused when writing

- Given a restore confirmed for a submodule path, for a path added with intent to add and then deleted on disk, and for a committed empty file deleted on disk
- When the discard executes
- Then the submodule and the intent-to-add path are skipped with their reasons, the submodule is not entered and no empty file is created, and the committed empty file is recreated

#### Scenario: Path list is complete before git starts

- Given a tracked file `abc` and a tracked folder `ab`, both with modified files, and Made interrupted while it prepares a discard of `abc` and other files, or ended while a path list exists
- When preparation stops before the path list is complete, or the list cannot be written, and Made later starts again
- Then no writing git process starts, nothing under `ab` changes, the discard is reported as not done where Made still runs, and no path list remains after the next start

#### Scenario: Partly completed discard is reported truthfully

- Given 2,000 confirmed unstages given to git as operands in several batches, where a lock appears after the first batch, and separately a restore where git fails after writing some files
- When the discard ends
- Then the result says which paths were done, which were skipped and why, which failed with git's message and which were not attempted, agreeing with the status read afterwards, and an Undo all starts no later step

#### Scenario: Git's success or failure does not decide the result

- Given a global non-required filter that prints an `error:` line while git writes the staged content and succeeds, a filter whose output still differs from the staged content so that the file stays listed, and a status read that fails after a write that succeeded
- When the user confirms Undo on a file in each
- Then the first is reported as restored with git's message as a warning, the second as written but still changed, and the third as unknown

#### Scenario: Required filter fails during a restore

- Given a global `required` filter that fails while git restores a modified file, first with the staged content readable and then, in a second case, with a staged object that can no longer be read, in an Undo all that also has "Staged Changes" rows
- When the user confirms the Undo all in each
- Then the result says plainly that the working-tree file was removed, in the first case that its staged content is intact and in the second that its staged content could not be read, the unstage and deletion steps are reported as not attempted, a restore that leaves the file empty or partly written is reported as that, and in the first case, once the filter works, Undo on its deleted row recreates the file

#### Scenario: Very large or malformed status

- Given a repository whose status exceeds the bound of the re-read, and one whose status output is malformed or cut short
- When the user confirms any discard
- Then it is refused with a clear message and nothing is written

#### Scenario: Names that are not valid text

- Given two modified files whose names differ only in bytes that are not valid text and are shown alike
- When the user confirms Undo on the first, locally and on an SSH host
- Then only the first is restored, and the second keeps its edits

#### Scenario: Entries inside git's own folder are never written

- Given a crafted index with entries `.git/hooks/post-checkout`, `sub/.GIT/config`, `.git./x` and, where the filesystem reads such a name as `.git`, a short-name or ignored-character variant, each listed as deleted or with a staged change, with `sub/` holding no such folder
- When the user confirms Undo on each "Changes" and "Staged Changes" row and Undo all, with the path list read from git's input and with operands
- Then each is skipped with its reason, no file, folder or index entry is created or changed there, no hook is added, and another modified file of the Undo all is restored

#### Scenario: Names that Windows reads differently

- Given, on Windows, changed entries and untracked files whose listed names end with a dot or a space, contain a colon or a backslash, or are `NUL`, `con.txt` or `COM1`, in the file name or in a folder
- When the user confirms Undo on each row and Undo all, with the path list read from git's input and with operands
- Then each is skipped with a reason that says it can be done in the terminal, and no other file, stream or device is opened, written or deleted

#### Scenario: Name protections cannot be turned off

- Given a repository whose configuration sets `core.protectNTFS` and `core.protectHFS` to false
- When the user restores, unstages and runs Undo all
- Then every git process of the discard runs with both protections on

#### Scenario: Rename whose previous path is still tracked

- Given a staged rename of `a` to `b` where `a` again has an index entry, staged or intent-to-add, and separately a staged deletion of `c` with a new intent-to-add entry for `c`
- When the user confirms Undo on the rename and Undo all, with the path list read from git's input and with operands
- Then the rename is skipped as a pair with its reason, a staged deletion of `c` that is in the index again as intent-to-add is skipped too, and the index entries of `a` and `b` and the working tree are unchanged

#### Scenario: Untracked deletions in groups

- Given 150 confirmed untracked files, where after the first group was deleted a program stages one of the second group, ignores another and gives a third an alias, and replaces a fourth with a folder just before it is reached
- When the user confirms Undo all
- Then the four are skipped and reported, every other file is deleted, in a second run where the reads of one group fail every file of that group is skipped with that reason and the other groups are deleted, and status and filter scopes are read once for each group of at most 64, and again when a group takes longer than the reads' lifetime, where a file staged meanwhile is skipped

#### Scenario: Names are not composed for git

- Given two modified tracked files whose names are the composed and decomposed forms of the same text, on a filesystem that keeps both, and a git set by default to compose names
- When the user confirms Undo on the decomposed one, with the path list read from git's input and with operands
- Then only the decomposed one is restored and the composed one keeps its edits

#### Scenario: Permission change while the question is open

- Given an open question for a modified file, then for an untracked file, whose permission bits a program changes before the user confirms
- When the user confirms each
- Then each is skipped with `changed since you asked` and its content and permissions are unchanged

#### Scenario: Written but still changed file keeps its staged change

- Given a partially staged file whose restore git reports as written but that stays listed as changed
- When the user confirms `Undo All`
- Then the result says so, the file is not unstaged, and its unstage is reported as skipped for that reason

#### Scenario: Redirection variables are not inherited

- Given Made started with `GIT_REDIRECT_STDIN`, `GIT_REDIRECT_STDOUT` and `GIT_REDIRECT_STDERR` set
- When the user runs a restore, an unstage and an Undo all
- Then no git process of the discard inherits any of them, and each acts on exactly the confirmed paths, and the git view, a diff, the branch list and a branch switch read and write with none of them either

#### Scenario: Internal failure releases the write gate

- Given a discard whose worker fails unexpectedly before, during and after its git process
- When the failure happens
- Then no other write starts while that git process still runs, the outcome is reported as unknown, status is read again, and afterwards a branch switch and another discard can start

#### Scenario: Stale discard results

- Given a discard in flight
- When the explorer root changes, or the SSH connection is lost and reconnects, before it completes
- Then its result is not applied to the new root or connection, and the git view shows the state read afterwards

#### Scenario: Untracked deletion runs no git write

- Given an untracked file and a repository whose hooks write a marker file
- When the user deletes it through Undo
- Then no git write and no `git clean` runs, no marker is written, and the file is removed under the explorer's trash or permanent-deletion rules

### Requirement: Branch list row states

Rows of the branch list of `Branch switcher`, including the current branch row and `Create new branch…`, MUST NOT paint a border, outline or focus ring in any state. At rest a row MUST paint no fill; the current branch MUST be marked only by its check glyph, its `Current branch` tooltip and its primary text color. Pointer hover MUST use the `BG_HOVER` fill. Keyboard focus on a row MUST use the inset `BG_SELECTED` fill with `TEXT_PRIMARY` text, the treatment of explorer tree rows, and a row that is both hovered and focused MUST show the focus treatment, so keyboard focus is always visible and distinct from hover without relying on hue alone. The row's inline delete confirmation MUST keep the row's fill while it shows. Every fill MUST lie fully inside the list's visible area, so no edge of it is clipped when the list scrolls or the row is first or last. The trash, check and x icon buttons inside a row MUST paint no fill and no outline: their glyph takes a color while the pointer is on them, or once the keyboard is moved onto them (Tab or an arrow), `ERROR` for the trash and the x, `ACCENT` for the check once it acts; the focus a confirmation gives its check by itself does not color it. They slide in from the right over about 0.16 s and fade out in place; only the glyph moves, and a button that fades out takes no input.

#### Scenario: Current branch row has no border

- Given the branch list opened with `main` current and keyboard focus not on any row
- When the list is painted, scrolled and the pointer rests outside it
- Then no row, including `main`, shows a border, outline or ring, `main` shows only its check glyph and primary text, and no row has a fill

#### Scenario: Keyboard focus is visible without a ring

- Given the branch list opened by keyboard
- When the user moves focus with Up and Down to the current row, the first row, the last row while the list scrolls, and `Create new branch…`
- Then the focused row shows the inset `BG_SELECTED` fill with primary text and no ring, the fill is never clipped, and a hovered unfocused row shows the `BG_HOVER` fill instead

#### Scenario: Icon buttons in a row are told by color

- Given a non-current branch row focused by keyboard
- When the user tabs to its trash button, activates it, and tabs between check and x
- Then each icon button the keyboard moved onto shows its glyph in its color with no ring and no fill, the check the confirmation focused by itself stays uncolored until the pointer is on it, and the row keeps its fill

### Requirement: Confirming controls

A control that confirms an Undo of `Git view discard actions` (the row's check and the dialog's `Undo All`), the check of a branch-list row's delete confirmation in `Branch switcher`, and the delete action of the explorer's delete dialog in `Explorer file operation presentation` MUST NOT act on an action meant for what was shown before. It MUST keep a fixed place while its question changes, and it MUST become active only about 500 milliseconds after the question text, whether the action is offered, or its place last changed, which includes when the question first appears and each time it reappears; until then it MUST stay inactive and be shown as such. Changes that come from the waiting itself, or from hovering, focusing or pressing the control, MUST NOT restart the delay. In the explorer's delete dialog the delete action is absent, not disabled, while the recoverability determination runs, as `Explorer file operation presentation` requires; when it appears it takes its fixed place, counts as newly offered and waits out the delay. An activation that began before it became active MUST NOT confirm, a key or click that opened the question or dialog MUST NOT also answer it, and a repeat of a held key MUST NOT confirm. `Cancel` and Escape act at once. These rules add to those requirements and to `Git view discard actions` without changing what their actions do. The arming delay of `URL Open Confirmation Card` is its own and is unchanged.

#### Scenario: A double click does not confirm

- Given an untracked row and a branch row, each with its Undo or trash button where its check appears
- When the user double-clicks the button, and separately presses Enter on it and holds the key
- Then the question is shown, nothing is deleted or undone, and the check acts only after about half a second, on a new click or key press

#### Scenario: A changed question must be read again

- Given an open question or dialog whose text changes, such as from the neutral wording to `Move {name} to Trash?`, from the Trash question to `Delete {name} permanently?`, or in the explorer's delete dialog from the probe to a permanent deletion, and a dialog whose `Undo All` becomes offered
- When the user activates the control at the moment of the change, hovers and focuses it while it waits, and activates it again about half a second after the change
- Then the first activation confirms nothing, the control has stayed in its place, and the second confirms the question that is shown

#### Scenario: The key that opened a dialog does not answer it

- Given the `Undo all changes` button and the explorer's Delete key, each opening a dialog
- When the user presses Enter or Delete to open it and keeps the key pressed, or presses it again at once
- Then nothing is confirmed, and Escape or Cancel closes the dialog at once

### Requirement: Rendered Markdown and HTML view

A Markdown or HTML file that opens as an editable or read-only document under `File View and Editing` MUST open in the `Rendered` mode of a `Rendered`/`Source` toggle, like an SVG. This default presentation takes precedence over showing the document as text, exactly as an SVG's rendered view does; it does not change the document's editability, saving, size limit or unsaved-edit rules under `File View and Editing` and `Unsaved Edits Protection`, which apply unchanged in both modes: `Source` shows the document as text under `File View and Editing`, and `Rendered` shows it laid out natively. The rendered view MUST reflect the current source, including unsaved edits, and refresh with the document when it changes on disk. While the same file is read again, locally or over SSH, the document that is shown, its header, its info row and its scroll place MUST stay as they are; what is selected MUST stay selected while it and everything above it is the same, and MUST be deselected otherwise; a document that can no longer be shown MUST go with the read that says so. A read of it that takes longer than 1 second MUST show a small mark in the info row, with a tooltip and an accessible name, that moves nothing and goes with that read or with the connection; the `Source` mode shows no such mark. The document's unsaved state belongs to the document, not the mode: while it has unsaved edits, the unsaved indicator and Save, both the control and Cmd/Ctrl+S, MUST be available in both modes, and every prompt of `Unsaved Edits Protection` MUST apply. The mode MUST reset to `Rendered` for each newly opened file, except that a conflicted file opened from "Merge Changes" MUST open in `Source`. Binary, invalid-UTF-8 and oversized Markdown or HTML files keep the safe states of `File View and Editing`. Rendering MUST NOT use a webview runtime, MUST NOT run scripts and MUST NOT apply style sheets or `style` attributes; it MUST be drawn by the app's native interface.

A Markdown, HTML or SVG file MUST show its info text at the left and the `Rendered`/`Source` toggle, as one segmented control, at the right end of one thin row below the header and any notice band, in the same place in both modes, with the info text elided before it reaches the toggle, each half of the toggle a target of at least 24×24, and the size of an SVG shown in the same frame as its picture.

Markdown MUST render CommonMark with the GitHub Flavored Markdown extensions, as close to its github.com rendering as the native interface allows: headings `#` to `######` and setext headings at GitHub's relative sizes, with a bottom rule under level 1 and 2 headings and a muted level 6; paragraphs, hard and soft line breaks, emphasis, strong emphasis, strikethrough and inline code with a subtle code background that keeps its padding at both ends of a line, inside the text column or table cell; block quotes with a left bar, nested; ordered lists honoring their start number and unordered lists whose markers vary by depth, nested and mixed, loose or tight; block quotes and lists nested to a bounded depth of at least 32 levels, with deeper content degrading to text; task list items with a checked or unchecked box glyph that cannot be toggled; thematic breaks; tables with a bordered grid, a header row centered unless the column says otherwise, column alignment and inline content, as wide as their content up to the text column, whose cells wrap at word boundaries and which scroll horizontally when that cannot fit, except that a word longer than the widest column is broken, and that in a table inside a table cell, and beyond a bounded amount of a table's text, another word MAY be broken too; fenced and indented code blocks in monospace with horizontal scrolling and no wrapping; links, autolinks in angle brackets and GFM extended autolinks (`www.`, `http://`, `https://` and e-mail addresses); images; footnote references as superscript links to footnote definitions shown at the end with links back; entity and numeric character references decoded. A fenced code block whose info string names a language that `Syntax highlighting coverage` highlights MUST be highlighted with the same grammars and colors as the file view; any other code block MUST be plain monospace. Every non-empty code block (containing at least one non-empty byte of raw text), whether from Markdown or an HTML `<pre><code>` / `<pre>` element, MUST show an opaque icon-only copy control at least 24×24 (shrunk only when the block itself is narrower) pinned to the top-right corner of its visible area so it remains reachable while scrolling horizontally or vertically; the control MUST show a pointer cursor, the tooltip and accessible name `Copy code`, MUST be reachable by Tab with a visible focus ring and activated by pointer, Enter, or Space without clearing existing text selection or starting a selection drag, MUST copy the exact raw code block text stored for that block to the clipboard, and MUST show a brief check confirmation with tooltip and accessible name `Copied` for about 1.5 seconds before returning to idle without ongoing polling; clicking one of two identical code blocks MUST confirm only the clicked block. An empty code block MUST NOT show a copy control. Strong emphasis, emphasis and headings MUST be visually distinct from body text through weight and slant, not color alone.

Raw HTML in Markdown, and every HTML file, MUST be rendered through one safe element subset, the HTML GitHub allows in a README: `p`, `div`, `span`, `h1`–`h6`, `br`, `hr`, `b`, `strong`, `i`, `em`, `code`, `kbd`, `sub`, `sup`, `s`, `del`, `ins`, `pre`, `blockquote`, `ul`, `ol`, `li`, `a` with `href`, `img` with `src`, `alt`, `width`, `height` and `align`, `picture` with `source`, `details` with `summary`, and `table`, `thead`, `tbody`, `tr`, `th` and `td`; an HTML file also uses the document structure `html`, `head` (not shown) and `body`. The `align` attribute with `left`, `center` or `right` MUST align the content of `p`, `div`, `h1`–`h6`, `td` and `th`; `align` on `img` MAY be approximated by aligning the image in its line. `img` `width` and `height` in pixels or as a percentage of the content width MUST size the image, keeping its aspect ratio when only one is given. `details` MUST start collapsed unless it has the `open` attribute and toggle by pointer, Enter or Space on its `summary`. `kbd` MUST look like a key cap, and `sub` and `sup` MUST be lowered or raised and smaller. For `picture`, the first `source` whose `media` is `(prefers-color-scheme: dark)` MUST be chosen, because Made's theme is dark, and otherwise its `img`; a `source` with any other `media` MUST NOT be chosen; the first candidate of a `srcset` MUST be used. Comments, `script`, `style`, `template`, `iframe`, `object`, `embed`, `noscript`, form controls, media elements and `head` content MUST NOT be shown or executed. Every other element MUST degrade to its text content in the flow, every other attribute, including `style`, `class` and event handlers, MUST be ignored, and malformed markup (unclosed, misnested or unknown tags, stray `<` or `&`) MUST render as browsers would recover it or as text, never crash, stall or show a blank view. Nesting deeper than 64 levels MUST be flattened to text, and an element MUST NOT be able to cover content outside its own block or the file view.

Activating a link, by pointer or by Enter while it has keyboard focus, MUST NOT navigate by itself. A pointer press MUST act only on the link, `summary`, or code block copy control it was on as it was shown then: when the document changed before the release and another target, or none, is in that place, or when something over the view owned the press, nothing MUST happen. An absolute `http` or `https` URL MUST be offered only through the document-origin card of `URL Open Confirmation Card`, which owns its placement over the file view, its keyboard operation and its single-card rule. A relative link that resolves under the path guard to a file inside the document's owning root MUST open that file in the file view, subject to `Unsaved Edits Protection` for the document it replaces, and a link fragment SHOULD then scroll to the matching heading; one that resolves to a folder inside that root MUST select and reveal that folder in the explorer file tree. For a retained document under `Unsaved Edits Protection`, locally and on an SSH workspace, a target inside its owning root but outside the current root MUST NOT be opened or revealed and MUST show a short notice saying so. A link that is only a fragment MUST scroll to the heading whose GitHub-style anchor matches, or to an element with that `id` or `name`, and do nothing when none matches. A relative link that resolves outside the owning root, through a symlink escape, or to nothing, and a link with any other scheme (`file:`, `javascript:`, `mailto:`, `data:` or another), MUST NOT be opened and MUST show a short notice saying why. Every link MUST show its target, sanitized, in a tooltip and MUST be shown in the link color and underlined, so it never relies on color alone.

The rendered view MUST scroll vertically, MUST use the app's hover-only scroll bars, MUST keep body text at least 10 px, and MUST allow selecting text and copying it with Cmd+C (Ctrl+C on Windows and Linux). Links, `summary` elements, and code block copy controls MUST be reachable by Tab with a visible focus ring, and Up, Down, Page Up, Page Down, Home and End MUST scroll it while it has focus; Escape MUST move focus to the file view card as in the editor. Parsing and layout MUST run off the UI thread or be bounded per frame so that a document up to the 2 MiB text limit never blocks input, and a stale result for a previous document or root MUST NOT be applied. On an SSH workspace the document text and its local images are read on the server under SSH-03, the targets of its relative links are resolved on the server inside the document's owning root, off the UI thread, and the rendered view with its toggle, mode label, unsaved-edit rules, links, document-origin card and remote images behaves as locally; a late answer for a previous document, root or connection MUST NOT be applied. When several relative links are activated before an answer arrives, only the latest MUST be followed. An answer that does not belong to the pending request, or that names a path outside the document's owning root, MUST be rejected with a notice and open or reveal nothing. While the connection is lost or not attached, or when no answer arrives within the RPC bound, activating a relative link MUST show the SSH-09 transport reason and MUST NOT be replayed after reconnect. When the companion helper cannot resolve links, activating a relative link MUST show a program-neutral reason while web links and fragments keep working.

#### Scenario: Code blocks have a copy button

- Given a Markdown document with a wide, tall multi-line fenced code block, an identical second copy of that block, an empty fenced code block, and an HTML `<pre><code>` block
- When the document is rendered, scrolled horizontally and vertically, some text is selected, and the user activates the copy control by pointer and by Tab followed by Enter or Space
- Then the wide block, its duplicate, and the HTML block each show a >=24×24 copy icon with tooltip and accessible name `Copy code` that remains reachable at the top-right while scrolled, activation does not clear the text selection or start a drag, copies the exact raw code text, and temporarily shows a check icon with tooltip and accessible name `Copied` only on the activated block before reverting after about 1.5 seconds without idle repaints, and the empty code block shows no copy control

#### Scenario: Markdown opens rendered with a source toggle

- Given a writable `notes.md` file
- When the user selects it, switches to `Source`, adds a heading without saving, and switches to `Rendered`
- Then it first shows rendered, the source is editable with the unsaved-changes indicator, the rendered view shows the new heading, Save and Cmd/Ctrl+S are available in both modes, and the file on disk is unchanged until the user saves

#### Scenario: Unsaved Markdown edits are protected in rendered mode

- Given a Markdown document with unsaved edits shown in `Rendered`
- When the user tries to close the file view, and separately selects another file
- Then the unsaved-edits prompt appears each time before anything is discarded

#### Scenario: Repository README renders like GitHub

- Given the repository's `README.md`
- When the user opens it rendered at 1280×800
- Then the app icon image shows centered at 128×128, `MADE` shows as a centered level 1 heading with its bottom rule, the bold subtitle paragraph is centered, `## Why Made` and the other section headings show at level 2 size with bottom rules, the bulleted lists show their bold lead-ins and inline code, the Install table shows its header and rows, code blocks show in monospace, and the block order matches the github.com rendering of the same file

#### Scenario: GitHub Flavored Markdown elements

- Given a Markdown file with a table with left, center and right aligned columns, a task list with checked and unchecked items, `~~struck~~` text, a bare `https://example.com` and a `www.example.com` autolink, a footnote reference with its definition, a setext heading and `&copy;` and `&#8212;` references
- When it is rendered
- Then the table shows aligned columns, the task items show checked and unchecked boxes that cannot be toggled, the struck text shows struck, both autolinks are links, the footnote reference is a superscript link to the definition shown at the end with a link back, the setext heading shows as a heading, and the references show as their characters

#### Scenario: Tables wrap before they scroll

- Given a table that fits the text column, one with sentences and inline code that does not, one whose longest words do not fit the pane, and one with words of 300 characters, at pane widths from 280 to 1400 points
- When each is rendered
- Then each shows a full grid of padded cells, with cells centered vertically, the header centered where its column names no alignment and every second body row tinted; the first is as wide as its content; the second fills the text column with its cells wrapped, no word broken, and scrolls only where its columns would be narrower than they need; the third scrolls horizontally with its words whole; and only the 300-character words are broken

#### Scenario: Inline code at the ends of a line

- Given paragraphs, list items, block quotes and left, centered and right aligned table cells with inline code that starts, ends or is broken over lines, some of it inside links, at many pane widths
- When they are rendered and the user activates such a link or selects and copies across it
- Then each piece of inline code keeps its padding at both ends inside the text column or cell, with no space of a line break on it, and the link area, the selection and the copied text follow the visible text

#### Scenario: Nested lists and block quotes

- Given a Markdown file with an ordered list starting at 3 that contains an unordered list three levels deep, a task list inside a list item, a block quote containing a list and a nested block quote, and block quotes and lists nested 32 and 200 levels deep
- When it is rendered
- Then numbering starts at 3, each nesting level is indented with depth-specific bullet markers, the task items render inside the item, and each quote level shows its own left bar; block quotes and lists nested 32 levels deep keep their structure, and in ones nested 200 levels deep the content beyond the bound shows as text with the app responsive

#### Scenario: Code blocks are highlighted

- Given fenced code blocks tagged `rust`, `ts`, `css`, `sh` and `unknownlang`, an untagged fence, an indented code block, and a code line wider than the pane
- When the document is rendered
- Then the `rust`, `ts`, `css` and `sh` blocks show the same syntax colors as the file view, the others show plain monospace, and the wide line scrolls horizontally without wrapping

#### Scenario: README HTML subset

- Given Markdown containing `<p align="center">`, `<div align="right">`, `<h2 align="center">`, `<img src="logo.png" width="50%">`, `<br>`, `<kbd>Ctrl</kbd>`, `H<sub>2</sub>O`, `x<sup>2</sup>`, `<details><summary>More</summary>hidden text</details>`, `<details open>` and a `<picture>` with a dark-scheme `source`, a light-scheme `source` and an `img`
- When it is rendered and the user activates `More` by pointer and then by Enter
- Then the paragraphs and heading are aligned as given, the image is half the content width with its aspect ratio kept, the line break, key cap, subscript and superscript show as on GitHub, the first details section starts collapsed and toggles each time while the open one starts expanded, and the picture shows the dark-scheme source

#### Scenario: HTML file renders a safe subset

- Given an HTML file with a `head` holding a `title`, `style` and `script`, a `body` with headings, lists, a table, an `onclick` attribute, a `style` attribute, an `iframe`, a `form` with inputs, a `video` and an unknown `<x-widget>Label</x-widget>` element
- When the user selects it
- Then it opens rendered with the headings, lists and table laid out, no script or event handler runs, no style sheet or `style` attribute changes the layout, the title, style, script, iframe, form controls and video are not shown, `Label` shows as text, and `Source` shows the HTML text

#### Scenario: Malformed HTML

- Given an HTML file with unclosed `<p>` and `<li>` tags, misnested `<b><i>x</b></i>`, a stray `<` and `&` in text, an unterminated comment and 200 nested `<div>` elements
- When it is rendered
- Then the content shows as browsers would recover it or as text, nesting beyond 64 levels is flattened to text, and the app stays responsive

#### Scenario: Link to the web asks first

- Given a rendered document with a link to `https://example.com/docs`
- When the user activates it by pointer, and later focuses it by Tab and presses Enter
- Then no browser opens until the user chooses Open on the confirmation card centered over the file view, the card shows `example.com` emphasized with the full URL, Open waits for the arming delay, Escape dismisses it, and Dismiss opens nothing

#### Scenario: Relative and fragment links

- Given a rendered `docs/guide.md` with links to `../README.md`, `api.md#errors`, `images/`, `#install`, `../../outside.md` that resolves outside the root, `missing.md`, `file:///etc/passwd` and `mailto:a@example.com`
- When the user activates each in turn
- Then `../README.md` and `api.md` open in the file view, the latter scrolled to its `Errors` heading when present, `images/` is revealed in the explorer, `#install` scrolls to the `Install` heading, and the outside, missing, `file:` and `mailto:` links open nothing and each show a short notice

#### Scenario: Remote links that cannot be followed

- Given a rendered document on an SSH workspace and, in turn, a lost connection, a server that does not answer within the RPC bound, an answer for another request, and an answer that names a path outside the document's owning root
- When the user activates a relative link in each, and the connection later returns
- Then the first two show the SSH-09 transport reason and nothing is opened after reconnect, the last two show a notice and open and reveal nothing, and the UI stays responsive

#### Scenario: Latest remote link wins

- Given a rendered document on an SSH workspace whose server answers slowly
- When the user activates one relative link and then another before the first answer arrives
- Then only the second target is opened, and the first answer is dropped

#### Scenario: Server helper without link resolution

- Given a server whose companion helper predates link resolution, first one without editing and then one that supports editing, because the user declined its update
- When the user opens a Markdown file and activates a relative link, a web link and a fragment
- Then the document renders from its text, read-only in the first and editable in `Source` in the second, the relative link shows a program-neutral reason, the web link shows the confirmation card, and the fragment scrolls

#### Scenario: Link from a document with unsaved edits

- Given a rendered Markdown document with unsaved edits and a relative link to another file
- When the user activates the link
- Then Made asks to Save, Don't Save or Cancel before replacing the document, and Cancel keeps the document and its edits

#### Scenario: Link of a retained document outside the current root

- Given a rendered document with unsaved edits kept open after the explorer root changed on its own to a folder inside its owning root, locally and on an SSH workspace
- When the user activates a relative link to a file of its owning root outside the current root, one to a folder there, and one to a file inside the current root
- Then the first two open and reveal nothing and each show a short notice, and the third asks to Save, Don't Save or Cancel before it replaces the document

#### Scenario: Conflicted Markdown opens as source

- Given a conflicted `README.md` listed in "Merge Changes"
- When the user activates its row
- Then the file opens in `Source` showing its conflict markers, and the toggle can switch it to `Rendered`

#### Scenario: Large document stays responsive

- Given a 1.9 MiB Markdown file with thousands of headings, lists, tables and code blocks
- When the user opens it rendered, scrolls through it, and types in the terminal of another tab meanwhile
- Then input is never blocked, the view becomes usable without freezing the app, and scrolling stays responsive

#### Scenario: Reading a shown document again

- Given an open Markdown document in `Rendered`, locally and on an SSH workspace, with a selection and scrolled in the local case, whose file a program keeps writing
- When it is read again with the same text, with a change below the selection, with a change in it, for longer than 1 second, and as a binary, oversized, unreadable or missing file
- Then nothing that is shown moves or disappears meanwhile and the selection and place stay, except that the change in it ends the selection; only the long read shows the mark, at the left of the info text, which goes with it; and what can no longer be shown goes in the frame that knows and comes back with the file

#### Scenario: A press acts only on what it was on

- Given a rendered document with links, a table and a `summary`, and a press on one of them
- When the file is read again with the same content, or is replaced before the release by one with another target, another text in front, or nothing there
- Then a click that a reload with the same content falls into still acts, a link or summary that is still the same acts, anything else does nothing, and the next whole click acts on what is shown

#### Scenario: Info row and toggle

- Given a Markdown, an HTML and an SVG file at several widths down to 260 points, with a notice band and with a long info text in other cases
- When it is shown in `Rendered` and in `Source`, switched by keyboard in one case
- Then the info text and the toggle share one thin row with one vertical center, nothing overlaps, the toggle does not move, the SVG's info follows the mode, and a file without a toggle keeps its info line

#### Scenario: Rendered view is keyboard operable

- Given a rendered document with links and a `details` section
- When the user focuses the view, presses Tab repeatedly, presses Page Down and End, and then Escape
- Then each link and summary receives a visible focus ring, the view scrolls, and Escape moves focus to the file view card while the view stays open

### Requirement: Images in rendered documents

An image in a rendered document MUST be loaded off the UI thread, decoded with the bounded decoders of `Image, SVG and font view` (the same formats, 16 MiB per file, 16384 pixels per side and 128 MiB of decoded pixels), recognized by its content and not by its name or a declared type, and shown at the size `Rendered Markdown and HTML view` gives it, scaled down to fit the content width with its aspect ratio kept. An animated GIF, animated WebP, or declaratively animated SVG image (SMIL or CSS `@keyframes`) in a Markdown or HTML document MUST animate while visible in the viewport, honoring its loop count and normalized frame delays, and MUST NOT schedule repaints while scrolled out of view, hidden, or after a finite repeat completes. For raster animations (GIF and WebP), all retained frames downscaled to displayed size (`<= 2048` pixels per side) MUST count against the document's 256 MiB decoded image memory budget, with the retained frames of an individual animated image capped at 32 MiB. An animation whose frames exceed that cap, the bounds of `Image, SVG and font view` or the remaining document budget MUST still play whole, its frames decoded one at a time, off the UI thread, as they are shown; what that retains (the displayed frame, the next one, the decoder's canvas and the image file) MUST count against the document budget instead. Out of view it MUST pause and later go on from the frame it shows. When the remaining document budget does not hold that either, the image MUST degrade cleanly to fewer frames or its first frame without raising the "some images were not loaded" note; one that is shown already and is asked for larger MUST instead keep the picture it has, scaled, and go on playing. For declaratively animated SVGs, only the single displayed frame is retained in decoded memory and streamed on demand from the isolated drawing process under `Isolated SVG and font drawing`. An SVG image MUST be rendered as `Isolated SVG and font drawing` requires, so that it resolves no external, network or other-file reference, as `Image, SVG and font view` requires, and its text MUST be drawn with fonts bundled with Made only; that bundled-font text rule also applies to the SVG file view. While an image loads, its place MUST show its alternative text or a quiet placeholder; when it cannot be shown for any reason under this requirement, its place MUST show its alternative text, sanitized, with a broken-image mark, and the rest of the document MUST render normally. A decoded image MUST be retained only at its displayed size: it MUST be downscaled when decoded to at most the size at which the document shows it and at most 2048 pixels per side, and decoded again from its bytes only if it must be shown larger. When the bytes of a shown remote image are no longer kept and it must be shown larger, it MUST stay shown from the picture it has, scaled, and MUST NOT be requested again until the file view's Refresh, which requests it at most once within the same budgets and keeps the picture it has when that fails. Each document MUST stay within these budgets: at most 256 images, at most 256 MiB of decoded image memory, and at most 64 MiB of downloaded image bytes, counted as everything received on the connections (handshakes, headers and redirects included, also of fetches that fail), which each fetch in flight MAY exceed by up to 128 KiB, with only a small fixed number of fetches in flight, and at most 120 seconds of drawing under `Isolated SVG and font drawing`, of which at most 30 seconds that ended without a picture, the drawings ended because their image is asked for at another size included; an SVG that has not started when that much is spent is not drawn. The places that show one image MUST NOT end each other's drawing. Once a budget is reached, the remaining images MUST show their alternative text, and the document MUST show one quiet note that some images were not loaded.

A local image source, a relative path or a path beginning with `/`, MUST resolve against the document's folder, or for a leading `/` against the owning root, after percent-decoding and with any query or fragment removed, and MUST be read only when it resolves under the canonical path guard to a regular file inside the owning root; a path outside the root, a symlink whose target is outside the root, an absolute host path such as `C:\…`, and a `file:` URL MUST NOT be read. After the explorer renames or moves the open document, or a folder above it, its relative images MUST resolve against its new folder: the local ones are read again there, those that cannot be read show their alternative text, and loaded remote images stay shown without a new request. A `data:` URL MUST be accepted only when its media type is an image type and its decoded bytes are within the 16 MiB limit. Every other scheme, including `javascript:`, MUST NOT be loaded.

A remote image, an absolute `http` or `https` URL, MUST be loaded automatically, with no prompt, when the row that holds it is first laid out, which is when it is on screen or close to it; an image whose row was never laid out MUST NOT be requested. These rules apply: a URL with user information, control, whitespace or bidirectional-formatting characters, or longer than 2048 bytes, MUST NOT be requested; the host name MUST be resolved by Made, every resolved address MUST be checked, and the connection MUST be made only to an address that passed the check; an address that the IANA IPv4 or IPv6 Special-Purpose Address Registry marks as not globally reachable, which includes loopback, link-local, private-network (RFC 1918 and unique-local), the deprecated IPv6 site-local range `fec0::/10`, carrier-grade NAT, unspecified, benchmarking, reserved and documentation ranges, together with multicast and broadcast addresses and the IPv4-mapped and IPv4-embedded IPv6 forms of any refused IPv4 address, MUST NOT be contacted, and an image whose host resolves only to such addresses MUST fail; a URL whose port is on the bad-port list of the WHATWG Fetch standard MUST NOT be requested; Made MUST NOT use a system or environment proxy for these requests, so the address check cannot be bypassed; at most 5 redirects MUST be followed, each target passing the same URL, scheme, port and address checks before it is requested; a redirect to any other scheme, and a redirect from `https` to `http`, MUST fail; `https` MUST validate certificates; a request MUST carry no cookie, credential, authorization header or referrer, MUST NOT store cookies, and MUST identify itself only as Made, without user, machine, workspace or project details; a response body MUST be bounded to 16 MiB counted after any content decoding (such as gzip), and nothing beyond that bound MUST be read or decoded; a request MUST be abandoned when 15 seconds have passed since it started, covering name resolution, connection, every redirect hop and the body, and its bytes MUST count against the document's download budget, while an image reused from the session cache MUST NOT count against it; a non-success status or a body that is not a supported image MUST fail. The URL is sent only to the host it names; no file content travels with it. Loaded remote images MUST be kept only in memory for the running application, bounded in total, shared between documents by URL, and never written to disk; the file view's Refresh MUST retry images that failed, requesting a remote one again only when its bytes are not kept or were found to be no image that can be shown. For an SSH workspace, remote images MUST be requested by the client, never by the server, and local images MUST be read on the server through a bounded document-image read under the 16 MiB media cap, not limited to media extensions under SSH-03.

#### Scenario: Animated images play while visible in rendered documents

- Given a Markdown document and an HTML document containing an animated GIF, an animated WebP, a finite-repeat animated GIF, and a declaratively animated SVG, plus an animated image whose full frames exceed the 32 MiB per-image cap
- When each document is rendered with the images visible in the viewport, scrolled so an animated image leaves the viewport, and hidden
- Then each visible animated image advances through its frames while visible, the finite-repeat image stops on its final frame without scheduling further repaints, what every animated image retains counts against the document's 256 MiB decoded budget, the over-cap image plays every frame while retaining only the displayed and the next one, without the "some images were not loaded" note, and an animated image that is scrolled out of view or in a hidden tab does not advance or schedule repaints

#### Scenario: Local relative image

- Given `docs/guide.md` containing `![Logo](img/logo.png)`, `![Root](/assets/a.png)` and `<img src="img/logo%20dark.png">`, with those files inside the root
- When it is rendered
- Then each image shows, resolved against `docs/` for the relative paths and against the root for `/assets/a.png`, with the percent-encoded name decoded

#### Scenario: Image outside the root is refused

- Given a rendered document referencing `../../outside.png` that resolves outside the root, a symlink inside the root to an image outside it, `file:///etc/hosts`, `C:\Windows\x.png` and `javascript:alert(1)`
- When it is rendered
- Then none of them is read or loaded, each place shows its alternative text with a broken-image mark, and the rest of the document renders

#### Scenario: Remote badge images load automatically

- Given a README with three `https://img.shields.io/...` SVG badges and an `https://` PNG screenshot
- When the user opens it rendered with network access
- Then the images load without a prompt and show in place, the badge text is drawn, and opening the same README again in another tab reuses the loaded images without new requests

#### Scenario: Remote image to a private address is refused

- Given images whose URLs are `http://127.0.0.1/a.png`, `http://localhost/a.png`, `http://169.254.169.254/latest`, `http://10.0.0.5/a.png`, `http://100.64.0.1/a.png`, `http://198.18.0.1/a.png`, `http://[::1]/a.png`, `http://[::ffff:192.168.1.1]/a.png`, `http://[64:ff9b::a00:1]/a.png`, `http://[2002:c0a8:101::1]/a.png`, `http://[fc00::1]/a.png`, a public host name that resolves to `192.168.1.10`, a public host on port 25, and a public URL that redirects to `http://127.0.0.1/a.png`
- When the document renders
- Then no connection is made to any of those addresses, each image shows its alternative text, and the rest of the document renders

#### Scenario: Redirects are bounded and re-checked

- Given a remote image that redirects six times, one that redirects to `file:///etc/passwd`, an `https` image that redirects to an `http` URL, and one that redirects twice to a valid public image
- When the document renders
- Then the first three fail and show their alternative text, and the fourth loads

#### Scenario: Huge and invalid images

- Given a remote image whose body is 20 MiB, a gzip-encoded response of 100 KiB that decodes to 1 GiB, a remote PNG whose header declares 100000×100000 pixels, a remote URL that returns HTML with status 200, a remote image that never finishes sending, a chain of four redirects that each wait 5 seconds, and a `data:text/html` image source
- When the document renders
- Then no more than 16 MiB of the first is read, no more than 16 MiB of the gzip response is decoded, the never-finishing request and the slow redirect chain are each abandoned 15 seconds after they started, each shows its alternative text, and the app stays responsive

#### Scenario: Requests carry nothing identifying

- Given a capturing test server treated as a public address, and `HTTP_PROXY` and `HTTPS_PROXY` set in Made's environment
- When a document with an image from that server renders
- Then the request goes directly to the server, carries no cookie, authorization or referrer header, and its user agent names only Made

#### Scenario: Offline rendering

- Given no network access and a README with remote images
- When the user opens it rendered, then restores network access and activates Refresh
- Then the document renders at once with alternative text in place of the remote images, and after Refresh the images load

#### Scenario: Image limits per document

- Given a Markdown file with 300 distinct small remote images, a second file with 40 remote images of 2 MiB each, a third file with 20 local 4000×4000 images shown at 400 px wide, a fourth file with 40 local SVGs that each would draw for a minute, followed by a PNG, and a fifth file that shows each of several such SVGs at two sizes and in a list
- When each is rendered
- Then the first loads at most 256 images, the second stops downloading at the 64 MiB budget, the remaining images of both show their alternative text with one quiet note that some images were not loaded, the third keeps each image at no more than its displayed size and within 256 MiB of decoded image memory, and the fourth draws no further SVG once 30 seconds of drawing ended without a picture, shows its PNG, and shows the same note, and the fifth ends with every SVG failed or not drawn, within the same 30 seconds, with one drawing process per SVG and not one per frame

#### Scenario: Remote workspace images

- Given an SSH workspace whose README references a local `assets/icon.png` and a remote `https://` badge, and a capture of the server's network activity
- When the user opens the README rendered
- Then the local image is read on the server through a bounded document-image read under the 16 MiB media cap, not limited to media extensions, the badge is requested by the client, and the server makes no request to the badge host

#### Scenario: Images load as their rows are laid out

- Given a long Markdown file with a remote image at its top and another 500 rows below, and a capture of Made's requests
- When the user opens it rendered, waits, and then scrolls to the end
- Then only the first image is requested before the scroll, and the second one is requested without a prompt when its row is laid out

#### Scenario: Open document is renamed or moved

- Given `docs/guide.md` open and rendered with `img/logo.png` shown from `docs/img/logo.png`, a remote image shown, and a different `guides/img/logo.png`
- When the user moves `docs/guide.md` to `guides/` in the explorer
- Then the logo of `guides/img/logo.png` is shown, the remote image stays shown without a new request, and after a move to a folder without that image its place shows the alternative text

#### Scenario: Larger picture of an image that is no longer kept

- Given a shown remote image whose bytes were dropped from the in-memory cache by other images
- When the pane grows so the image is shown larger, and the user then activates Refresh
- Then the image stays shown, scaled, with no request before Refresh, and Refresh requests it once and shows it at the larger size

### Requirement: Isolated SVG and font drawing

An SVG shown in a file view, an SVG image of a rendered document and a font shown in a file view MUST be parsed, measured and drawn only in a separate process of Made, the drawing process, on the machine Made runs on, whether the bytes are local, downloaded, from a `data:` URL or read over SSH. Made's own process MUST NOT parse or draw them, with no exception or fallback: when the drawing process cannot be started, ends without an answer or answers with anything invalid, Made MUST show the reason in the file view, in plain words and for a font with the file size, with an SVG's source still available, or the alternative text with the broken-image mark in a rendered document. Recognizing that bytes are an SVG, and the icons and fonts that ship inside Made, are not affected.

The drawing process MUST be Made's own installed program, needing no further file in a package, and MUST show no window. It MUST NOT read or write app data, workspace files or preferences, register as a running instance of Made, run update, install or agent steps, start another process, or use the network. It MUST receive only the bytes of the one SVG or font, the size to draw at, and the mode (single-shot or streaming), and MUST NOT be given Made's environment beyond what the operating system needs to start a program, Made's working folder or Made's open files; on Windows a handle that Made itself marked inheritable at that moment is the one exception. No path, URL or name of the user, machine, workspace or project is given to it. Its limits MUST be in force before it receives any of those bytes. Each static drawing process draws one SVG or font and ends. For a declaratively animated SVG requested in streaming mode, the isolated drawing process parses the document once, sends frame 0, and stays open strictly while visible to evaluate and return one frame per parent request (with a single frame retained in parent memory); it closes promptly when hidden, scrolled out of view, finished, yielded to a higher-priority draw, or idle for 3 seconds.

A drawing MUST be ended when 5 seconds have passed since its process received the request (or since it began drawing a single streamed frame), or when it asks for more than 512 MiB of memory, or when it needs more stack than it has; none of these may end or stall Made or show an error dialog, and on macOS and Linux none may leave a crash report or core file; an entry in the Windows error-reporting log is allowed. At most three drawing processes MUST exist at once in the whole app (shared across one-shot draws and active SVG streams), at most one of them for file views. The file view that is shown MUST go first: the drawing of a file view that is no longer shown MUST be ended and done again when that view is shown, so that a shown SVG or font is refreshed within the time `Image, SVG and font view` requires whatever other file views asked for. A drawing that has to wait for its turn MUST NOT fail for it, and the wait MUST NOT count toward its 5 seconds. However many drawings failed before, a later one MUST be drawn. A drawing process MUST be ended, without waiting for its 5 seconds, when the file view or document that asked for it closes, when its image is no longer named, or when a newer source or size replaces its request, which a size does once no place shown asks for the old one and the image is not shown yet; when Made exits, crashes or is killed, its drawing processes MUST end too, at once where the operating system reports it and in every case within 20 seconds.

What the drawing process answers is untrusted: Made MUST accept only a picture within the size it asked for and with exactly the length that size has, within 2048 pixels per side for an SVG and 4096 pixels per side and 32 MiB for a font, a valid repeat count (`Infinite` or `Finite(n)` with `n >= 1`), a finite non-negative duration (0 for fonts and static SVGs, `> 0` and bounded for animated SVGs), a valid `animated` flag (`0` for fonts and static SVGs), a finite natural size within 16384 per side, and names bounded, sanitized and shown as plain text; every reason shown is a text of Made's own. Frame delay hints returned for streamed SVG frames are clamped to `[16, 1000]` ms and paced against render cost. A build is the same when its version and the number of its drawing protocol (version 3) are the same. When Made's program was replaced, as by an update, and no longer is the same build, Made MUST NOT send it the bytes and MUST say that Made has to be restarted to show the file. A failure that is not the content's, such as a drawing process that cannot be started, MUST NOT drop a downloaded image from the in-memory cache.

A font sample MUST be shown as the picture the drawing process drew, with the texts and sizes `Image, SVG and font view` requires, wrapped to the width of the view at its display scale, and drawn again when either changes, with the earlier picture kept meanwhile; in a view wider than the picture bound the sample is drawn at the bound and scaled. Made's own process MUST NOT lay out text with a font file the user opened. A font that could not be drawn MUST NOT be tried again for another width or scale, only after the file changed or Refresh.

#### Scenario: Animated SVG draws frames only in the drawing process

- Given a declaratively animated SVG, a static SVG, a font request, and forged drawing-process answers with a font marked animated, a font with non-zero duration, an animated SVG with zero duration, negative/huge/NaN duration, an invalid repeat tag or `Finite(0)`, and an invalid `animated` flag byte
- When each is handled by the drawing protocol
- Then the animated SVG evaluates SMIL and CSS animations and streams frames solely inside the drawing process under protocol v3 (retaining only a single displayed frame in parent memory), the static SVG returns a non-animated single frame with zero animation sampling overhead, and every invalid header is rejected before pixel allocation

#### Scenario: Hostile SVG ends only its own drawing

- Given in turn, as a file view and as an image of a rendered document, SVGs with: 200,000 nested groups, also inside an entity hidden from a simple scan by a comment in the document type; 12,000 patterns, markers and `feImage` filters that each refer to the next; nested markers and nested patterns 12 levels deep with 10 uses each; `use` elements and entities that multiply; and filters and layers that need gigabytes
- When each is shown
- Then Made keeps running and answering input, each shows its reason or its alternative text within the limits, Made's memory does not grow by what the drawing asked for, no error dialog appears and, on macOS and Linux, no crash report, and the next ordinary SVG is shown

#### Scenario: Hostile SVGs do not disable later ones

- Given a rendered document with four SVGs of nested patterns that each hold the processor, followed by two ordinary SVG badges and a PNG, and a second document with an ordinary SVG
- When the first is opened and then, while it loads, the second
- Then at most three drawing processes exist at any moment, the badges and the PNG are shown after the four have shown their alternative text, the SVG of the second document is shown without waiting for all of the first, and no drawing process is left

#### Scenario: Hostile font

- Given a 1.1 KB font whose composite glyphs refer to each other so that the work doubles per level, a CFF font whose outlines call subroutines the same way, a font with 65,535 long `name` records, and a small WOFF2 that expands to gigabytes, each opened locally and over SSH
- When the user opens each, resizes the pane and zooms
- Then the UI thread stays responsive, each shows a message with the file size or its sample within the limits, a failed one is not drawn again by the resize or the zoom, and an ordinary font opened next shows its sample

#### Scenario: Drawing process reaches nothing

- Given Made started with a secret in its environment, an open workspace and a private home, and a probe of a drawing process that records its environment, working folder, open files, and the files and connections it makes
- When an SVG and a font are shown
- Then the drawing process has no variable of Made's environment but those needed to start a program, its working folder is not the workspace, it holds only its own input, output and error output besides what the operating system maps to load a program and, on Windows, a handle that Made itself marked inheritable at that moment, it creates no file and connection, and no window or second running instance appears

#### Scenario: Closing ends the drawing

- Given an SVG file view and a rendered document that each draw an SVG that takes 5 seconds
- When the user closes the first, edits the second so the image is no longer named, and in a third case types in the SVG's source while it draws
- Then each drawing process ends at once and the newest source is the one drawn

#### Scenario: Shown file view goes first

- Given one tab whose file view draws an SVG that takes 5 seconds, and another tab whose file view shows a font
- When the user switches to the font's tab and the font file changes on disk
- Then the new font shows within 1 second, the SVG's drawing is ended, and it is drawn again when its tab is shown

#### Scenario: Made is killed while it draws

- Given a drawing that takes 5 seconds
- When Made is killed
- Then the drawing process ends at once, and in every case within 20 seconds

#### Scenario: Drawing process cannot be used

- Given in turn that Made's program was removed, that it was replaced by another build, and that the operating system refuses to start a process
- When the user opens an SVG, a font and a rendered document with a local and a remote SVG
- Then each file view says why, after a replacement that Made has to be restarted, the SVG's source stays available, the images show their alternative text, nothing is drawn in Made's own process, and once a process can be started again Refresh shows the remote image without a new request

#### Scenario: Invalid answer

- Given a drawing process that answers with a size larger than asked, zero, a length that does not fit its size, a natural size that is no number, a name with control and bidirectional-formatting characters, part of an answer, and nothing at all
- When Made reads each
- Then none is shown as a picture, Made allocates no more than the asked size needs, the name is shown sanitized, and Made keeps running

#### Scenario: Ordinary SVGs and fonts look as before

- Given shields.io-style badges, the repository icon, an SVG with text, an SVG with 24 full-canvas layers, and `ttf`, `otf`, `woff` and `woff2` fonts
- When each is shown, at display scales 1 and 2
- Then each SVG shows its drawing with bundled-font text at its displayed size, the font view shows its names and samples at several sizes wrapped to the pane, and a document with ten badges shows them all

### Requirement: Git sync indicators

When the explorer root is a known git worktree whose current branch has a present upstream, the source-control icon MUST show an up caret while ahead is greater than zero and a down caret while behind is greater than zero, both at once when both are. Each caret MUST be a filled triangle about 4 points wide and 2.8 points high, drawn in `INFO`, inside the icon's 24-point target and about 2 points in from its right edge: the up caret pointing up at the top right, the down caret pointing down at the bottom right. The carets MUST NOT touch the glyph's rings, stem or curve, MUST NOT change the target size or the icon's position, and MUST NOT be recolored by `Source-control ring colors`, hover or the selected fill. They MUST be shown while the file tree is showing and while the git view is showing, at rest, hovered and selected. With no current branch, no present upstream, or both counts at zero, no caret MUST be shown. A caret MUST appear or disappear only when a count read under `Git sync operations` changes it, and MUST NOT wait for the git view to be opened. The files mark MUST NOT show carets.

#### Scenario: Carets follow ahead and behind

- Given a known worktree whose branch is 2 ahead and 0 behind, then 0 ahead and 3 behind, then 2 ahead and 3 behind, then up to date
- When the explorer header is shown with the file tree and then with the git view
- Then the first state shows only the up caret at the top right, the second only the down caret at the bottom right, the third both, the last none, in both views, at rest, hovered and selected, in `INFO`, without moving or resizing the icon

#### Scenario: No carets without a comparison

- Given a detached HEAD, then a branch without upstream that has local commits, then a branch whose upstream reference was deleted
- When the source-control icon is shown
- Then no caret is shown in any of them

#### Scenario: Carets do not take ring colors

- Given a worktree with a new and a deleted change whose branch is 1 ahead and 1 behind
- When the icon is shown at rest, hovered and selected
- Then the rings follow `Source-control ring colors` and both carets stay `INFO`

### Requirement: Git sync strip

While the git view is showing for a known git worktree whose current branch exists and whose repository has at least one remote, a strip MUST be shown directly under the explorer card header and above the change sections, one 24-point row high (compact layout included), using the card's horizontal padding, with no fill of its own and a 1-point separator in `BORDER` at partial opacity below it. With a detached HEAD or no remote the strip MUST NOT be shown and the git view MUST look as it does without this change. The strip MUST NOT be shown while the file tree is showing.

Contents, left to right, when the current branch has a present upstream: the pull control `{behind} to pull` with a down arrow, the push control `{ahead} to push` with an up arrow, the upstream name in monospace `TEXT_TERTIARY` (for example `origin/main`), and the fetch control at the right end. When both counts are zero, the two controls MUST be replaced by the text `Up to date` in `TEXT_TERTIARY`. When the current branch has no upstream, or its upstream is configured but not present, the pull and push controls MUST be replaced by the publish control `Publish` with an up arrow, followed by the sync remote's name, then the fetch control. When there is no sync remote (several remotes and none named `origin`), `Publish` and the fetch control MUST be disabled, no remote name is shown, and their tooltips MUST be `Several remotes and none is origin. Publish from the terminal.` and `Several remotes and none is origin. Fetch from the terminal.`. When the current branch has a foreign upstream, every control of the strip MUST be disabled, the configured value MUST be shown in place of the upstream name, and the tooltips MUST be `Upstream is not a named remote. Sync from the terminal.`. A count above 999 MUST show as `999+`. The upstream name and remote name MUST clip with an ellipsis before the fetch control and MUST never push it out of the card.

Pull, push and publish controls MUST look like labels at rest: no border and no fill, an 8-point arrow, the number in `TEXT_SECONDARY` and the words in `TEXT_TERTIARY` at 10.5 points. Each MUST be one button whose hit target is the full 24-point height of the strip and at least 24 points wide, with its painted fill 18 points high, a pointer cursor, a tooltip (`Pull {n} commits from {upstream}`, `Push {n} commits to {upstream}`, `Publish {branch} to {remote}`, with `commit` for a count of 1) and the accessible names `Pull`, `Push` and `Publish`. On hover, and while it has keyboard focus, a control MUST fade in a `BG_HOVER` fill with a 5-point radius over about 0.14 s, turn its text `TEXT_PRIMARY`, and move its arrow about 1.5 points in the arrow's direction (down for pull, up for push and publish), reversing the same way when the hover ends. Keyboard focus MUST also show the focus ring of `Keyboard Focus and Accessibility`. A control whose count is zero MUST be disabled: 0.45 opacity, no hover change, no pointer cursor, not activatable. This motion is standard control animation under `Responsive and Motion` and carries no information that is not also in the text.

The fetch control MUST be an icon-only control with the existing refresh glyph drawn in a 20-point box centered in a 24 × 24-point target, the icon color of header icons at rest, `BG_HOVER` fill and `TEXT_PRIMARY` on hover, a 45-degree glyph rotation over about 0.3 s while hovered, accessible name `Fetch`, and a tooltip `Fetch · last fetched {relative time}`, the time of the last successful fetch, or `Fetch · never fetched`, followed by a second line `Automatic fetch off` while automatic fetch is off or not yet chosen for the repository, or with the reason when the last automatic fetch failed. While a manual fetch or a pull runs, the glyph MUST spin continuously, except while that pull waits for an automatic fetch to end. While an automatic fetch runs, the glyph MUST stay still and the tooltip MUST read `Fetching…`, so an automatic fetch runs no frame unless its result changes what is shown; activating the control then joins that fetch under `Git sync operations`, and the glyph spins from then on.

Running state: while a pull, push or publish runs, its control MUST show a spinner in `ACCENT` and `Pulling…`, `Pushing…` or `Publishing…` in place of its text and arrow, and every other sync control of the strip MUST be disabled until the operation ends. While a branch write or a discard of the same tab runs, every sync control MUST be disabled. The strip MUST keep its height and its controls' positions stable while a state changes, except that the width of a control's text may change.

Errors: when a manual sync operation fails or is refused, a dismissible notice MUST appear directly under the strip, inside the card, with git's message or Made's reason sanitized and bounded to three lines, and, for a credential, passphrase or host-key failure, the line `Made cannot ask for credentials. Run the command in the terminal.`. The notice MUST be removed by its dismiss control, by the next sync operation that starts, and by a root change. A failed automatic fetch MUST NOT show a notice.

#### Scenario: Strip with counts

- Given a known worktree on `main` tracking `origin/main`, 2 ahead and 3 behind, with the git view showing
- When the strip is inspected
- Then it is one 24-point row under the header with `3 to pull`, `2 to push`, `origin/main` and the fetch icon, in that order, the counts look like text, and the change sections start below it

#### Scenario: Hover shows a button

- Given the strip with both counts non-zero
- When the pointer enters `2 to push`, leaves it, and keyboard focus moves to `3 to pull`
- Then the push control fades in its fill over about 0.14 s, its text turns primary and its arrow moves up about 1.5 points, all reverse on leave, and the focused pull control shows its fill, primary text, downward arrow move and focus ring

#### Scenario: Zero count is disabled

- Given 0 behind and 2 ahead
- When the user hovers and clicks `0 to pull` and tabs through the strip
- Then it does not change on hover, does nothing on click, is not activated by keyboard, and shows 0.45 opacity

#### Scenario: Up to date

- Given both counts at zero with an upstream
- When the strip is shown
- Then it shows `Up to date`, the upstream name and the fetch control, and no pull or push control

#### Scenario: Branch without upstream shows Publish

- Given a branch with no upstream in a repository with remotes `origin` and `fork`, then the same branch whose upstream was deleted on the remote and pruned locally
- When the strip is shown
- Then both show `Publish` followed by `origin` and the fetch control, and no counts

#### Scenario: No sync remote or a foreign upstream

- Given a branch without upstream in a repository with remotes `a` and `b`, then a branch whose `branch.<name>.remote` is a URL
- When the strip is shown and the user hovers and activates its controls
- Then the first shows `Publish` and the fetch control disabled with the several-remotes tooltips and no remote name, the second shows every control disabled with the configured URL and the not-a-named-remote tooltip, and no git process starts in either

#### Scenario: Strip hidden without a branch or remote

- Given a detached HEAD, then a repository with no remote
- When the git view is shown
- Then no strip is shown and the change sections start directly under the header

#### Scenario: Running and failed operations

- Given the strip with `2 to push`
- When the user activates push and the push is rejected because the remote has new commits
- Then while it runs the control shows a spinner and `Pushing…` and the other sync controls are disabled, then the notice under the strip shows git's rejection message, and starting the next sync operation removes it

#### Scenario: Long names do not push out the fetch control

- Given an upstream named with 80 characters in a 288-point explorer
- When the strip is shown
- Then the name ends in an ellipsis before the fetch control and every control stays inside the card

### Requirement: Git sync operations

Made MUST offer exactly four sync operations, each on the current branch of the tab's repository, each started from the git sync strip (fetch also by `Automatic fetch`), each running off the UI thread and hardened as `Hardened git network operations` requires:

- Fetch: fetch the sync remote with those of its configured fetch refspecs whose destination lies under `refs/remotes/<sync remote>/` (the default refspec when none does), without pruning (whatever the configuration says) and without fetching submodules. It MUST write only objects, references under `refs/remotes/<sync remote>/`, tags that do not exist locally yet (git's tag auto-follow; a remote configured to fetch all tags is fetched with no tags at all) and git's own fetch bookkeeping; it MUST NOT update or delete an existing tag, a local branch, the index or the working tree.
- Pull: fetch the upstream's remote as fetch does, then fast-forward the current branch and working tree to the upstream. When the branch has diverged (both ahead and behind after the fetch), Made MUST NOT merge, rebase, stash (including git's automatic stash) or reset, and MUST refuse with the message that the branch has diverged and must be integrated in the terminal; the fetch part stays done. When git refuses the fast-forward because local changes would be overwritten, git's message MUST be shown and nothing MUST be changed.
- Push: push the current branch to its upstream branch on the upstream's remote, never forced (no `--force`, `--force-with-lease`, `+` refspec or mirror), without tags (whatever the configuration says), without other branches and without pushing submodules. A remote configured as a mirror MUST be refused. A rejection MUST show git's message and change nothing locally except the remote-tracking reference git updates on success.
- Publish: push the current branch to a branch of the same name on the sync remote, under the same rules as push, and on success set that branch as the upstream of the current branch. With several remotes and none named `origin`, publish MUST be disabled with the tooltip `Several remotes and none is origin. Publish from the terminal.`.

Counts: ahead and behind MUST be read locally, without any network transport, as hardened reads under the rules of `Hardened read-only git reads`, after every git status read of the repository, after every sync operation ends (successfully or not), and after a branch write or discard ends. A count read MUST NOT start a sync operation. A failed count read MUST hide the carets and the pull, push, publish and `Up to date` texts, so the strip shows only the upstream name and the fetch control, until the next successful read.

Concurrency: at most one git write MUST run per tab at a time, sync operations, branch writes and discards together, and on one repository, across all tabs of the same authority, a sync operation MUST NOT start while any git write runs, and a branch write or discard MUST NOT start while a sync operation runs; the waiting control is disabled until the running write ends, except during an automatic fetch, when a branch write or discard control keeps its look and an activation is refused with the busy message, so an automatic fetch alone changes nothing shown. A manual fetch requested while an automatic fetch of the same repository runs MUST join it and show its result. A manual pull, push or publish MUST NOT start while any fetch of the same repository runs: during a manual fetch its control is disabled until the fetch ends; during an automatic fetch its control keeps its look, and an activation waits for that fetch to end and then starts, showing its running state from the moment of the activation, so an automatic fetch alone changes nothing shown.

Lifetime: a fetch started by `Automatic fetch` MUST be stopped if it runs for more than 120 seconds, and its failure is an automatic failure. A manual sync operation MUST have no deadline and MUST NOT be killed except by app quit, or over SSH by the rules of SSH-04. After any sync operation ends, the git status, counts, branch list data and head line MUST be read again, so a pull's working-tree updates show in the file tree, the git view and any open clean file view under the existing refresh rules, and an open file view with unsaved edits keeps them and shows the disk-change band as it does for any disk change.

#### Scenario: Fetch updates counts only

- Given a branch 0 behind, and a commit pushed to its upstream by someone else
- When the user activates fetch
- Then the fetch control spins, the remote-tracking reference moves, `1 to pull` appears and the down caret is shown, and no local branch, index entry or working-tree file changes

#### Scenario: Fast-forward pull

- Given a clean working tree 0 ahead and 3 behind
- When the user activates `3 to pull`
- Then the branch and working tree fast-forward to the upstream, the counts become `Up to date`, the down caret disappears, and the file tree and git view show the updated files

#### Scenario: Diverged pull is refused

- Given a branch 1 ahead and 2 behind
- When the user activates `2 to pull`
- Then nothing is merged, rebased, stashed or reset, the notice says the branch has diverged and must be integrated in the terminal, and the counts still show 1 ahead and 2 behind

#### Scenario: Pull blocked by local changes

- Given a modified file that the incoming commits also change
- When the user activates pull
- Then git's refusal is shown in the notice and no file, index entry or branch changes

#### Scenario: Push and rejected push

- Given a branch 2 ahead and 0 behind, then a second case where the remote received another commit after the last fetch
- When the user activates `2 to push` in each case
- Then the first pushes only the current branch to its upstream, without force or tags, and shows `Up to date`; the second is rejected with git's message, nothing is forced, and the next fetch shows the commit to pull

#### Scenario: Publish sets the upstream

- Given a branch `feature` with no upstream and remotes `origin` and `fork`, then a repository whose only remote is `upstream`, then a repository with remotes `a` and `b`
- When the user activates `Publish` in each
- Then the first pushes `feature` to `origin/feature` and sets it as upstream, after which the strip shows counts; the second publishes to `upstream`; the third offers `Publish` disabled with the terminal tooltip

#### Scenario: Count read failure hides counts

- Given a strip showing `2 to push` and a count read that then fails
- When the strip and the icon are shown
- Then no caret, count, `Publish` or `Up to date` is shown, the upstream name and the fetch control remain, and the next successful read restores them

#### Scenario: Fetch writes only what it may

- Given a repository whose configuration sets `fetch.prune`, `remote.origin.prune`, `fetch.pruneTags`, `remote.origin.tagOpt=--tags`, an extra fetch refspec into `refs/heads/*`, `merge.autoStash`, a global `push.followTags`, `gc.auto=1` and `gc.autoDetach`, and a remote that moved an existing tag
- When fetch, pull and push run
- Then no remote-tracking branch or tag is pruned, no local branch is written by the fetch, no tag is fetched from the remote configured with `tagOpt=--tags`, the existing tag is not moved, no stash is created, no tag is pushed, and no maintenance or garbage collection runs, in the foreground or detached

#### Scenario: Automatic fetch bound

- Given a remote that accepts the connection and never answers, locally and on an SSH server, with automatic fetch on, and a manual fetch to the same remote
- When an automatic fetch runs for 120 seconds, on SSH also with the connection dropped after 10 seconds, and then the manual fetch runs for 10 minutes
- Then the automatic fetch is stopped at about 120 seconds (on the server even after the connection dropped) and counts as an automatic failure, and the manual fetch keeps running until the user quits Made or the remote answers

#### Scenario: One write at a time

- Given an automatic fetch running and a branch switch possible from the branch list
- When the user activates fetch, then push, then tries a branch switch while the push runs
- Then fetch joins the running fetch, push waits until the fetch ends, and the branch switch is unavailable until the push ends, also from a second tab on the same repository

### Requirement: Automatic fetch

Automatic fetch MUST be off for a repository until the user turns it on for that repository (same git common directory on the same authority; for an SSH tab, on the same server), and Made MUST remember the user's choice across restarts. Made MUST NOT contact a remote on its own for a repository where automatic fetch is off. A manual sync operation succeeds when it ends without failure or refusal; a pull refused because the branch diverged does not succeed, even though its fetch part is done. After a manual sync operation succeeds on a repository for which the user has not chosen yet, Made MUST ask in the tab that ran it, through a question notice in the place of the error notice of `Git sync strip`, with the same layout, the text `Fetch automatically every 5 minutes?`, the buttons `Turn on` and `Not now` (label-style text buttons with 24-point targets, in that keyboard order, followed by the close control) and the same dismiss control as the error notice. `Turn on` turns automatic fetch on and `Not now` keeps it off; either choice is remembered and the question is never shown again for that repository. The question MUST be removed without a choice, leaving the repository unchosen so that it is asked again after its next successful manual sync, by its close control, by the next sync operation that starts (whose error notice, if it fails, takes the place), and by a root change. A choice is per repository: when it is made in any tab, every question shown for that repository in any tab MUST be removed, and every tab's menu item and tooltip MUST follow it. Whenever the fetch control is shown, including while it is disabled by a running operation, it MUST open, by secondary click and by Shift+F10 or the context-menu key while it has keyboard focus, a context menu like the explorer's with one checkable item `Fetch automatically`, checked while automatic fetch is on, which turns it on or off for the repository and counts as the user's choice; the item MUST be disabled, with its current check state, while automatic fetch cannot run for the strip (no sync remote, a foreign upstream, or an SSH companion without sync support). Turning it off does not stop an automatic fetch already running, which ends normally; no other starts. Turning it on starts the 5-minute interval from the end of the last fetch of that repository, at once if none has run in the session.

For each repository open in a tab whose current branch exists, whose repository has a sync remote and on which automatic fetch is on, Made MUST fetch automatically: once after the first successful git status read of that repository in the session (including after a root change to it), and afterwards every 5 minutes, measured from the end of the last fetch of that repository, manual or automatic. An automatic fetch MUST run only while the window has OS focus and the tab is the shown tab of its window; when it comes due otherwise it MUST wait, and MUST run at once when the window regains focus or the tab is shown if it came due meanwhile. Tabs on the same repository (same git common directory, on the same authority) MUST share one schedule and one fetch.

Failures: after an automatic fetch fails, the next one MUST wait 10, then 20, then 30 minutes for consecutive failures, and 30 minutes afterwards, until one succeeds, which restores 5 minutes. A failure caused by missing or rejected credentials, a passphrase that would be needed, or an unknown or changed host key MUST stop automatic fetch for that repository until a manual sync operation on it succeeds, its tab's root changes, or Made restarts. A refusal by `Hardened git network operations` (configuration-defined hooks that cannot be listed, or an invalid name) MUST stop it the same way. Turning automatic fetch on again from the question or the context menu also ends a stop. While automatic fetch is stopped the fetch tooltip MUST say so and why.

Automatic fetch MUST NOT start while any git write of a tab on that repository runs; it MUST then run when that write ends if it is due. It MUST NOT run for a repository with no sync remote, for a detached HEAD, while the explorer root is not a known git worktree, or for an SSH tab whose companion does not support sync. Its schedule is a real deadline under RE-01 and RE-08 of `specs/resource-efficiency.md`: it MUST NOT run frames or wake threads before it is due, and a fetch that changes no count, reference shown or tooltip text MUST NOT run a frame.

#### Scenario: Fetch on open, then every 5 minutes

- Given a repository with an upstream on which the user turned automatic fetch on, opened after a restart in a focused, shown tab
- When the first status read completes and then 5 and 10 minutes pass
- Then a fetch runs right after the first status read and again about 5 and 10 minutes after the end of the previous fetch

#### Scenario: Off until the user turns it on

- Given a freshly cloned repository with an upstream, never synced from Made, opened in a focused, shown tab
- When 30 minutes pass, then the user's manual fetch fails, then a manual pull succeeds and the user closes the question without choosing, then a later manual fetch succeeds and the user chooses `Turn on`, then Made restarts and opens it again
- Then no git process contacts the remote except the manual operations, the question first appears after the successful pull and again after the later fetch, automatic fetch runs every 5 minutes after `Turn on`, and it runs after the restart without being asked again

#### Scenario: Not now and the fetch menu

- Given a repository whose question appears after a successful manual push
- When the user chooses `Not now`, later syncs manually again, then opens the fetch control's context menu by secondary click and by Shift+F10 and checks `Fetch automatically`, then unchecks it
- Then the question does not return, the item is unchecked until the user checks it, automatic fetch runs while it is checked and stops when it is unchecked, and the choice survives a restart

#### Scenario: No fetch while unfocused or hidden

- Given the same tab, then the window losing focus for 20 minutes, then a second tab on another repository shown for 7 minutes
- When focus returns and the first tab is shown again
- Then no automatic fetch runs while the window is unfocused or the tab hidden, and one runs at once when focus returns or the tab is shown

#### Scenario: Backoff and stop on credentials

- Given a remote that is unreachable, then one whose server asks for credentials Made cannot give
- When automatic fetches come due
- Then for the unreachable remote they come 10, 20, 30 and 30 minutes apart after consecutive failures without any notice, and for the credential case automatic fetch stops, the fetch tooltip says why, and a later successful manual fetch restores the 5-minute schedule

#### Scenario: Shared schedule across tabs

- Given two tabs whose roots are folders of the same repository
- When automatic fetch comes due
- Then one fetch runs for both and both strips and icons update from it

#### Scenario: Idle window stays idle

- Given an idle focused window showing the git view with `2 to push`, for a repository whose fetches bring nothing new
- When an automatic fetch runs
- Then no frame runs because of it, the strip and icon look the same before, during and after it, and no thread wakes before its deadline

### Requirement: Hardened git network operations

Every sync operation, and the deletion of a branch on its remote of `Branch switcher`, locally and on an SSH server, MUST run through the same hardened runner as `Hardened git branch writes`, but, unlike branch writes and reads, it MUST use the repository's git configuration as git in a terminal would (the repository's own SSH command, credential helpers, proxies, transport settings and filter drivers included), because the user starts a sync operation or turns automatic fetch on for that repository. It keeps the following guarantees, which replace for sync operations the rules of `Hardened git branch writes`, `Hardened git discard writes` and `Hardened read-only git reads` about repository configuration, filter drivers, lazy fetching and transports, and the rule that a started write is never killed at a time limit (only the automatic fetch is stopped, at 120 seconds; manual operations keep that rule).

Kept guards: sync processes, like every process of the runner, MUST NOT inherit variables that redirect git to another repository or inject configuration (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_CONFIG*` and the like), and MUST run with `core.fsmonitor` off and signature display off; lazy fetching of a partial clone follows the configuration.

Hooks and maintenance: no hook MUST run, whether from the hooks directory or defined in configuration, including `pre-push`, `post-merge`, `post-checkout` and `reference-transaction`, exactly as `Hardened git branch writes` requires. No sync operation MUST start repository maintenance or garbage collection, in the foreground or detached. Submodules MUST NOT be fetched, updated or pushed.

Transports: sync operations follow git's own transport policy, including what the configuration allows; the no-transport value that reads and other writes carry MUST NOT be applied to them.

Operands: a remote or branch name read from configuration MUST be valid as defined above and MUST be passed where git cannot read it as an option; an invalid one MUST refuse the operation before git runs.

Prompts: neither Made, git nor SSH MUST ask for a username, password, token, passphrase or host-key approval during a sync operation, on a terminal or through an askpass program; an operation that would need such a prompt MUST fail, and that failure MUST be classified as a credential or host-key failure for `Git sync strip` and `Automatic fetch`. No askpass program MUST run, whether named by configuration or by the environment; git and SSH MUST run without a controlling terminal, and no console or terminal window MUST appear on any platform: progress shows only in the strip. Made MUST NOT supply a credential of its own and MUST NOT disable or relax host-key verification; an unknown host key is handled as the user's SSH configuration says, without a prompt. A credential helper or SSH agent the user or the repository configured MAY show its own window (for example a keychain access dialog, a pinentry or a password manager approval), as it would for git in a terminal; Made does not suppress it. The child environment MUST NOT inherit askpass programs or tracing that could write secrets (at least `GIT_ASKPASS`, `SSH_ASKPASS`, `GIT_TRACE*` and `GIT_CURL_VERBOSE`).

Output: git's standard output and error MUST be bounded, sanitized before display, and MUST NOT be written to diagnostics or logs beyond a sanitized, credential-free summary; a URL in a message MUST have any user information removed before display.

#### Scenario: Hooks never run

- Given a repository with `pre-push`, `post-merge`, `post-checkout` and `reference-transaction` hooks in its hooks directory and a configuration-defined `reference-transaction` hook, each writing a marker, a local `core.fsmonitor` program writing a marker, and Made started with `GIT_DIR` and `GIT_CONFIG_PARAMETERS` set in its environment
- When fetch, pull and push run, locally and on an SSH server
- Then no marker is written, no `core.fsmonitor` program runs, inherited `GIT_DIR` and `GIT_CONFIG_PARAMETERS` do not reach git, and each operation completes

#### Scenario: Repository and user settings apply

- Given a repository whose local configuration sets `core.sshCommand` and a credential helper, a user with a global credential helper and an SSH agent holding the key, and a remote reached through the local `file` transport
- When the user fetches and pushes a repository with an `ssh` remote, one with an `https` remote and the `file` remote
- Then each succeeds using the repository's and the user's settings, as git in a terminal would

#### Scenario: Option-like names are refused

- Given a repository whose current branch has `branch.<name>.remote` set to `--receive-pack=<program that writes a marker>`, then a remote named `-x`
- When the strip is shown and the user activates its controls
- Then no git process receives the name as an option, no marker is written, and the operation is refused with a reason

#### Scenario: Nothing prompts

- Given an `https` remote that requires a password with no credential helper, a global `core.askPass` program that writes a marker, an `ssh` remote whose key needs a passphrase with no agent, and an `ssh` remote whose host key is unknown while the user's SSH configuration asks before accepting new keys
- When fetch and push run for each, with Made started from a terminal
- Then no prompt appears anywhere, no marker is written, each fails, the manual failure shows the credentials line, and the host key is not added to any known-hosts file

#### Scenario: Credentials stay out of messages and logs

- Given a remote URL with user information and a server error that echoes it
- When the operation fails and diagnostics are copied
- Then the notice shows the URL without user information and the diagnostics contain no URL user information, token or password

### Requirement: Open Workspace Active Sessions

<!-- specs/made-ui-ux.md -->
When the sessions of the selected host can be listed and at least one is active, the list of the sessions side MUST start with a section `Active sessions`, followed by a section `Recent sessions`, each under a quiet heading that scrolls with its rows; the title in the side's header, beside the filter and Refresh, is then `Sessions`. With none active, the side MUST look as it does without this requirement. A session is active while a program runs it: open in a Made tab of that host, or reported by one of the sources of `Active session sources`. Subagent and child sessions MUST NOT be listed; a run without a screen that a source reports MUST be. A session MUST appear once: an active one is not among the recent ones, and it returns there when it ends, for which the stored list is read again.

A row MUST be a row of `Open Workspace Recent Sessions` (mark, title, folder, branch, fills, sizes, truncation, tooltip), except that its right end shows the session's status in place of the age: a dot with the colors and the pulse of a tab's status dot, and the word `Needs attention`, `Running` or `Idle`. A session known to be open whose status is not known MUST show the idle dot and the word `Open`. A session that works on in the background, in a closed tab of Made, in its program's own service with no tab or on its server without Made (SSH-20), MUST say so before the word, as `In background · Running`. The status MUST be in the row's tooltip and accessible name. While the trash shows, it takes the place of the word and the dot stays. Text that the source does not give comes from the stored list; without a title there the row says `Untitled session`, and a session with no known folder is not listed. A terminal without an agent is listed only while it goes on in the background, with the terminal glyph as its mark and the name of its tab as its title, also on a host without an agent.

Rows MUST be ordered by status (needs attention, running, idle, open) and then latest first, by last activity or else start. While the pointer is over the list, or a row asks for confirmation, no row MUST move, appear or go because of what the sources report; a changed status MUST still show at once, a session that ended meanwhile says `Ended` and then acts as a recent one, and the rest follows when the pointer leaves. The first answer after the screen opens, the host changes or the user activates Refresh, and the removal of a deleted session, apply at once. The scroll position and the selection MUST stay with their session. At most 100 active sessions are shown; further ones stay among the recent ones.

Activating a row MUST: select its tab when a Made tab of that host has the session, whether or not its folder can be used; otherwise take over a session that goes on on its server without Made (SSH-20); otherwise open a new tab attached to the running session, when its program can attach to it without starting a second process on the conversation. When neither is possible the row MUST NOT open anything, MUST NOT resume the session, and its tooltip MUST say `Running outside Made; open it where it runs`. The new tab MUST be in chat mode when that is the remembered choice (CV-02 of `specs/chat-view.md`) and the chat's connection can join the running session, as with OpenCode's service and Codex's shared server, and otherwise in terminal mode. Attaching MUST NOT interrupt the session, and closing that tab MUST leave it running where the program keeps it running.

Both sections MUST be one list with one scroll area, one selection that the keys move across the headings, and one Tab stop. The filter MUST apply to both; a section with no matching row has no heading, and `No sessions match` shows only when neither has one. While the recent list is being read or is empty, its text stands under its heading and active rows show above it, except that during the first read a Claude Code session shows only with the title of its Made tab, or not yet when no tab has one: its listing names a session that nobody named with a made-up name; the failure line keeps its place at the bottom of the side.

#### Scenario: Attaching with the chat as choice
- Given the chat as remembered choice, an OpenCode session running in its service and a Claude Code session running in its background host
- When each row is activated
- Then the first opens in chat mode and the second in terminal mode, both without a second process on the conversation

#### Scenario: What runs is shown first
- Given a host with a session needing the user, one running, one idle and older ones, some in Made tabs and some in a program's background service
- When the Open workspace screen opens
- Then `Active sessions` lists the three in that order with their dot and word, `Recent sessions` lists the others, and no session is in both

#### Scenario: Nothing active
- Given a host where no session is active
- When the screen opens, and when the last active session ends while it is open
- Then there is no `Active sessions` heading and the side is the recent list alone

#### Scenario: Opening an active session
- Given one session open in a tab, one in a background service its program can attach to, and one in another terminal
- When each row is activated
- Then the first selects its tab, the second opens a tab attached to it while it goes on running, and the third opens nothing and says where it runs

#### Scenario: Rows stay under the pointer
- Given the pointer over a row of either section
- When the status of another active row becomes needs attention, one more session becomes active and another ends
- Then the dot and word change at once, the ended one says `Ended`, and rows move, appear and go only after the pointer leaves the list

### Requirement: Active session sources

Made MUST learn what is active only from: its own tabs of the host; the sessions that go on on the selected server without Made (SSH-20); the documented listing of running sessions of Claude Code; the running-session listing of OpenCode's background service and, for the sessions it names, their pending permissions and questions; the thread listing of Codex's local server; Grok Build's own list of open sessions with the status its Made plugin reports; and the conversation summaries of Antigravity with the marker of the process that has a conversation open. Antigravity records no difference between running and waiting for the user, so outside Made's tabs such a conversation shows `Running`. A marker or record whose process is gone MUST NOT make a session active, and a marker MUST be looked at without taking its lock; where the system cannot tell that, only Made's tabs count for Antigravity. When several sources name one session, a Made tab that runs it decides its status; for a tab attached to a background session the source does.

A Claude Code session is active while its listing gives it a live process: `busy` is running, `waiting` or a `blocked` state needs attention, `idle` is idle; one that is done, failed or stopped and has no process is not active. A Codex thread is active while the server has it loaded: an approval or a question it waits for, or an error, needs attention. An OpenCode session is active while its service runs it, and a pending permission or question needs attention.

Asking MUST be read-only. Made MUST NOT start a service, sign in, read a stored credential or change a setting to ask, and MUST ask a service only when it is known to be running. A program that is not detected on the host MUST NOT be asked. A program MUST be run with the executable and environment of its direct launch, with no shell, no terminal and no input. From the answers Made MUST take only the identifiers, title, folder, process id, kind, status, state and times, MUST discard the rest at once, and MUST treat all of it as untrusted; it MUST NOT be written to disk or logs and MUST follow `Session list reading boundary` otherwise.

Sources MUST be asked when the recent list is read, and again 5 seconds after all of them answered or reached their limit, while the screen is shown and the window is not hidden or minimized, never when the screen is closed. Each source MUST have a limit of 5 seconds and at most one question running. Statuses of Made's tabs MUST show without waiting for that interval. On this computer, an answer that changes nothing MUST NOT cause a frame; for an SSH host, a round MAY cause the few frames that send the question and take the answer, and no more. A source that gives no usable answer in time MUST keep its last answer for one more round and then drop it, and MUST be named in the quiet failure line of the side; a program that refuses the question, as a version without that listing does, or that does not offer it on that system reports nothing and is no failure; the other sources and the recent list MUST NOT wait for it. This requirement, attaching to a running session and stopping one under `Active session deletion` are exceptions, for these purposes only, to what the following say about which commands of a program run, which fields of its answers are used, when stored sessions are read and that they decide no status: `Session list reading boundary`; `Claude Code launch`, `Claude Code privacy and observation boundary` and `Session-only Claude Code plugin`; `Degraded Integration` of `opencode-session-follow.md`; `Catalog-driven new-tab menu`; SSH-08 and SSH-11. For an SSH host, the server's helper asks, under the same rules, and the answer travels only over that connection; with at most one such request per program in the screen's grant in flight.

#### Scenario: Services that are off stay off
- Given OpenCode and Codex installed with no background service running
- When the screen is open for a minute
- Then neither service has been started and no failure is shown

#### Scenario: Status by program
- Given stand-ins reporting a Claude Code session waiting for a permission, a Codex thread waiting for approval, a running OpenCode session with a pending question, and a Grok Build session known only from its list
- When the screen opens
- Then the first three show `Needs attention` and the last shows `Open`

#### Scenario: A source fails
- Given a Claude Code listing that does not answer
- When the screen stays open
- Then the other programs' active sessions and the recent ones show without waiting, and the quiet line names Claude Code

#### Scenario: Nothing is asked without the screen
- Given an active session outside Made's tabs
- When the screen is closed
- Then no source is asked again and no thread wakes for it

#### Scenario: Active sessions of a server
- Given a server with an active session, and another on this computer
- When the server is selected
- Then only its session is listed, reported by its helper

### Requirement: Active session deletion

A row of `Active sessions` MUST offer the trash and confirmation of `Open Workspace Session Deletion` when Made can stop that session: when a Made tab of the host has it, when it is a Claude Code background session, or when it runs in the background service of OpenCode or Codex. The question MUST be `Stop and delete “<title>”?`, and its tooltip MUST say that the session is stopped and permanently deleted, and that its tab closes when it has one. Another active session, an agent's that goes on on its server without Made included, MUST NOT offer the trash. A terminal without an agent that goes on in the background has nothing to delete: its trash is named `Stop terminal`, its question MUST be `Stop “<title>”?`, its tooltip MUST say that the command that it runs ends too, and confirming MUST end it, on a server as SSH-20 defines. This replaces, for those rows, the refusal to delete a session that is open in a tab. The row of a tab in the background whose agent has not named the session yet (CV-15 in `specs/chat-view.md`) MUST NOT offer the trash either, and says `New session` while it has no title.

After the check, Made MUST first stop the session and then delete it as `Open Workspace Session Deletion` defines, and MUST NOT delete a session that it does not know to have stopped. The time limit of a deletion includes the stop. How a session is stopped depends on what runs it, first match:

- A Claude Code background session, also when a tab is attached to it: the program's own stop command, after which the session MUST be gone from its listing. No command that also removes a worktree MUST be used. An attached tab closes once it stopped.
- A session of the background service of OpenCode or Codex, also when a tab shows it: the program's own deletion, which stops it. The tab closes once it is deleted.
- Any other session in a tab: closing that tab. Its program MUST have ended before anything is deleted; for an SSH tab, the server MUST have confirmed the end.

A tab with unsaved edits, or with another active session, MUST NOT be closed for it: the notice line MUST say why, before anything is stopped, and nothing changes. When stopping succeeds and deleting fails, the notice line MUST say that the session was stopped but not deleted. A program that reports success while the session is still in its store has not deleted it.

#### Scenario: Stop and delete
- Given active sessions in a Made tab, in Claude Code's background and in OpenCode's service
- When the user confirms the deletion of each
- Then each stops, the tab closes, exactly those sessions are deleted, and their rows leave the list

#### Scenario: A background session shown in a tab
- Given a Claude Code background session with a Made tab attached to it
- When the user confirms its deletion
- Then the session is stopped with the program's command and gone from its listing before its data is deleted, and the tab closes

#### Scenario: What cannot be stopped is not deleted
- Given a session in another terminal, one in a tab with unsaved edits, and a Claude Code background session whose stop fails
- When the user tries to delete each
- Then the first has no trash, the other two stay with the reason in the notice line, and no data is removed

### Requirement: One status per tab

A workspace tab MUST show at most one status dot, for the most urgent status among the sessions of the program it presents: needs attention, then running, then idle. No tab, member icon, tooltip or accessible name MUST show how many sessions there are. Where another requirement says session dots, dots or session summary of a tab, it means this dot and this word; the rules of each program for which sessions count and for their status are unchanged, and so are the sessions that Made follows.

#### Scenario: Several sessions, one dot
- Given a tab whose program has two running sessions, one needing attention and one idle
- When the tab is shown, alone, as a collapsed member of a group and in the overflow list
- Then each place shows one dot in the attention color, and its tooltip and accessible name say `Needs attention` with no number

### Requirement: Grok Build direct launch

<!-- specs/made-ui-ux.md -->
A direct launch of Grok Build, from the Open workspace screen or a tab menu, Local in terminal mode (CV-01 of `specs/chat-view.md`) or SSH, MUST start grok's absolute path with no arguments in the tab's folder, so that it opens on a conversation there as the other programs do, and MUST NOT open its dashboard. Everything else about that launch is unchanged.

#### Scenario: Grok Build opens on a conversation
- Given Grok Build detected on this computer and on a server
- When the user launches it in terminal mode in `/work/api` on each
- Then each new tab runs `grok` with no arguments in `/work/api`

### Requirement: Workspace tab tooltip

The tooltip of a workspace tab, and of a member icon, MUST tell its facts one per line, in this order and leaving out what does not apply, each line with its own mark in one aligned column:

1. the name of the session, in bold, beside the tab's own icon; the name of the program while it has no named session, and of the folder on a shell tab;
2. the status word of `One status per tab` in the color of its dot (attention `WARNING`, running `ACCENT`, idle quiet text), beside that dot, followed by the name of the program when the first line does not say it;
3. the full path of the folder the program works in, or of the shell's folder, beside a folder icon, its last component brighter than the rest;
4. the branch checked out there, or `Detached at <commit>`, in `INFO` beside a branch mark, when the tab already knows it for that folder; Made MUST NOT read a repository for the tooltip;
5. on an SSH tab, `SSH: <name> (<address>)` beside the server mark, the name in bold and the address quiet.

No line MUST say something by color alone. Long text MUST wrap beside its mark within about 560px, and every text MUST be sanitized. A file or diff member says its name, its mode with `Unsaved changes`, its path and its SSH host the same way. The tooltip gives way to the close button's as before. Where another requirement says what such a tooltip contains, in which order or on which line, or that it omits the path or is absent, this requirement replaces it; accessible names are unchanged.

#### Scenario: Everything about a tab at a glance
- Given an SSH tab where Claude Code works in `/srv/app` on branch `feat/login`, with session `Fix login` waiting for the user
- When the pointer rests on the tab
- Then the tooltip shows `Fix login`, `Needs attention · Claude Code`, `/srv/app`, `feat/login` and `SSH: prod (deploy@prod.example.org:2222)`, one per line, each with its mark and color

#### Scenario: Only what applies
- Given a local shell tab in a folder without a repository
- When the pointer rests on the tab
- Then the tooltip shows the folder's name and its path, and no line for a status, a branch or a server

### Requirement: Commit history section
While the git view shows, its body MUST be split into the changes of `Grouped changes` above and a `COMMITS` section below. A divider between them MUST be draggable by pointer, MUST keep at least 60px for each part, and MUST follow the hover-only presentation of the explorer divider. The section title MUST be a control, operable by pointer, Enter and Space, that collapses and restores the section; collapsed, the changes take the whole body. The section MUST start expanded at one third of the body height, leaving the changes the larger part. The divider MUST keep its share of the height, not its pixels, when the body is resized. Size and collapsed state MUST be kept per workspace, across root changes, while it is open and MUST NOT be restored after a restart. Each part MUST scroll on its own.

Before the first answer the section MUST show `Reading commits…`; a repository without commits MUST show `No commits yet`; a failed read MUST show `Commit history unavailable` with its reason. While a later read of the same root runs, the last list MUST stay; when it fails, the list MUST stay under the line `Commit history unavailable — showing the last list`. A root change MUST clear the list, the expanded commits and their files, and start again at `Reading commits…`. No state of the section MUST affect the changes, the file tree or the terminal.

#### Scenario: Split view
- Given a repository with changes and commits
- When the user opens the git view, sees the section at one third of the body, drags the divider, collapses `COMMITS` and restores it
- Then the changes show above and the commits below, each scrolls on its own, neither gets smaller than 60px while dragging, the changes fill the body while collapsed, and the restored section has the dragged size

#### Scenario: Section states
- Given in turn a read in progress, a repository without commits, and a git that fails
- When the git view shows
- Then the section shows `Reading commits…`, `No commits yet`, and `Commit history unavailable` with the reason, and the changes stay usable

### Requirement: When the commit list is read
The commit list MUST be read only while the workspace is the active one, its git view shows and the section is expanded; what changed meanwhile MUST be noticed when that becomes true again. It MUST be read first then, and again after a status read, a reconnect, a request for older commits, and a root change. An automatic read whose references are those of the last successful list MUST NOT walk the history again. After a failed or unanswered read, the next automatic read MUST wait at least 30 seconds and MUST walk the history whatever the references. One history read MUST run at a time per workspace.

#### Scenario: Unchanged references
- Given a shown list and a file edited repeatedly on disk
- When the status is read each time
- Then the list stays and the history is not walked, and a commit made in the terminal then shows

#### Scenario: Recovery
- Given a shown list, a read that fails, and a git that works again
- When 30 seconds pass and the status is read
- Then the list first shows under the line that the history is unavailable, and then without it

#### Scenario: Root change
- Given commits expanded in one repository
- When the explorer root moves to another repository or to a subfolder
- Then no commit or file of the earlier root shows, and the section keeps its size and collapsed state

### Requirement: Commit graph
The section MUST list the commits reachable from `HEAD`, every local branch, every remote-tracking branch and every tag, each commit before its parents and in topological order, so one line of history stays together. Each commit MUST be one 24px row with the graph, the subject and its references. The graph MUST draw one lane per line of history, a node on the commit's lane, a line from each node to each of its parents, and lanes that join where histories meet. A merge commit and the commit of `HEAD` MUST each have a node shape of their own, so neither relies on color alone. The line from the commit of `HEAD` down through first parents MUST use `ACCENT`, as the state of the current branch; a lane that reaches `HEAD` from newer commits keeps its own color above it. Other lanes MUST take in turn `INFO`, `WARNING`, violet `#C3A2E8`, pink `#E58AB5` and cyan `#5CCAD0`. These lanes are an exception to the single-accent rule of `Calm Editor Visual System`, limited to the graph and its reference labels.

Local branches, remote-tracking branches and tags MUST be told apart by icon, not only by color; the current branch MUST be filled. A remote-tracking branch at the same commit as the local branch of its name MUST show as one short remote label beside it. A remote's symbolic `HEAD` MUST NOT show. References that do not fit MUST be counted as `+N`. Hovering a row, or reaching it by keyboard, MUST show the subject, author, date, full id and every reference, up to 20 with the rest counted. At most 500 references of one commit are kept.

The list MUST first hold 200 commits and MUST read 200 more when the user reaches its end, up to 5,000, after which it MUST say that older commits are not shown. The list MUST update after a commit, switch, fetch, pull, push or any other change of a reference, and MUST keep the expanded commits. New commits MUST show when the list is at its top; otherwise the first visible row MUST stay in place.

The list MUST be one Tab stop: arrows, Home, End, Page Up and Page Down move through commits and files, Enter and Space activate, Right expands and Left collapses. The row reached MUST show the inset `BG_SELECTED` fill and no ring; when the list gets the focus and no row was reached, that is the first row in view.

#### Scenario: Branches and merges
- Given a repository with two unmerged branches, a merged branch, a commit only on a remote-tracking branch and a tag
- When the git view shows
- Then every commit shows once, before its parents, the merge node has two lines to its parents, the unmerged branches have their own lanes down to where they forked, and each reference shows at its commit with the icon of its kind

#### Scenario: Unpushed commit
- Given a current branch one commit ahead of its upstream
- When the git view shows and the user then pushes
- Then the local branch shows one row above the remote-tracking branch, and after the push both show on the newest commit

#### Scenario: Detached and unborn HEAD
- Given in turn a detached `HEAD`, and an unborn current branch in a repository with another branch
- When the git view shows
- Then the detached commit has the `HEAD` node and a `HEAD` label, and the unborn case lists the other branch's commits

#### Scenario: Long history
- Given a repository with more than 5,000 commits
- When the user scrolls to the end repeatedly
- Then the list grows by 200 at a time without losing its position and ends at 5,000 with a line that older commits are not shown

#### Scenario: Many references and position
- Given a commit with six references in a 288px explorer, and the list scrolled down with a commit expanded
- When a new commit is made
- Then the commit shows the references that fit and `+N`, all of them are in its details, the rows in view do not move, and the commit stays expanded

#### Scenario: Keyboard
- Given the list has keyboard focus
- When the user presses Down, Right, Down and Enter
- Then the next commit is reached and its details show, it expands, its first file is reached, and that file opens

### Requirement: Commit files
Activating a commit, by pointer, Enter or Space, MUST expand the files it changed directly below it, and activating it again MUST collapse them. Several commits MAY be expanded. While its files are read a commit MUST show `Reading files…`. The files MUST be those that differ from the first parent, or all files of a commit without parents. Each row MUST show the path relative to the explorer root, the file icon and the status dot of `Git-view row icon and status dot`; the lanes MUST continue beside the rows. A file moved into the explorer root MUST show as New and one moved out of it as Deleted. Files outside the explorer root MUST NOT be listed and MUST be counted in a line below. A commit without files MUST show `No changed files`; a failed read MUST show `Files unavailable` and MUST be tried again when the commit is expanded again. At most 5,000 files MUST be listed, followed by a line that says so.

#### Scenario: Expand a commit
- Given a commit that adds, changes, deletes and renames a file
- When the user activates it twice
- Then the four files show below it with the dots New, Modified, Deleted and Renamed, and then collapse

#### Scenario: Merge and root commits
- Given a merge commit and the first commit
- When the user expands both
- Then the merge lists what it changed against its first parent, and the first commit lists all its files as New

#### Scenario: Workspace in a subfolder
- Given a workspace open at a subfolder and a commit with one file inside it and three outside
- When the user expands the commit
- Then one file shows, with `3 files outside this folder` below it

### Requirement: Commit file view
Activating a file of a commit MUST open it in the full-left surface under the rules of `Git change diff view`, `Full-Left Preview Presentation`, `Workspace Tab Groups` and `Unsaved Edits Protection`, with a three-state choice in the header:

- `Changes` (default): the file at the first parent against the file at the commit, with both paths for a rename. Label `DIFF`.
- `At commit`: the whole file at the commit, read-only, with one line-number column, a read-only label, syntax highlighting under `Syntax highlighting coverage`, and no added or removed marks. It always shows the source: no `Rendered` mode, Refresh or Save. Label `PREVIEW`.
- `vs Current`: the file at the commit against the working-tree file, uncommitted edits included. Label `DIFF`.

All three are one member of the tab slot, with the diff glyph and `Close diff` of `Workspace Tab Groups`; switching between them MUST NOT open another.

The header MUST name the compared sides with 8-character commit ids or `Working tree`, on the line below it when it has no room for them. A file the commit deleted, and a submodule, MUST offer `Changes` only. Every newly opened file MUST start at `Changes`. The unified and side-by-side toggle MUST show for the two diffs only. Open file MUST open the current working-tree file; it MUST be absent for a file the commit deleted, a submodule, and while `vs Current` shows the file as removed. A file that is gone since shows the file view's own missing state. `Changes` and `At commit` compare committed content, so, as an exception to `Git change diff view` and SSH-04, they MUST NOT become stale or be read again for a file or status change; only an unanswered or lost read is repeated. `vs Current` MUST be read again when the file or the status changes. Whether the status lists the file MUST NOT matter: a clean file that differs from the commit shows the difference. A file no longer in the working tree MUST show as removed in `vs Current`. Binary, over 2 MiB, mode-only, empty and failed reads MUST show the states of `Git change diff view`, with `At commit` showing `Binary file` or `Empty file` where they apply.

#### Scenario: Three views of one file
- Given a file changed by an older commit, changed again since, and with an unsaved-to-git edit on disk
- When the user opens it from the commit and selects each view
- Then `Changes` shows only what that commit did, `At commit` shows the whole file as it was, read-only, and `vs Current` shows everything that changed since, the edit on disk included

#### Scenario: Current file changes
- Given `vs Current` is open
- When the file is saved in another program
- Then the diff updates, while an open `Changes` or `At commit` view would not

#### Scenario: Deleted file
- Given a file deleted by a commit
- When the user opens it
- Then every line shows as removed and only `Changes` is offered

#### Scenario: Unsaved edits
- Given a document with unsaved edits in the file view
- When the user activates a file of a commit
- Then the unsaved-changes prompt shows, and Cancel keeps the document

### Requirement: Commit history reads
The commit list, a commit's files and a commit file's diffs MUST be hardened reads under `Hardened read-only git reads`, and `vs Current` MUST follow its filter-driver rules. They MUST run off the UI thread, MUST NOT fetch or write, and MUST name commits only by full object ids. Replies are untrusted: text MUST be bounded and made safe to show, and paths that leave the explorer root MUST be refused. An answer for another root or connection MUST be dropped.

#### Scenario: Hostile repository
- Given a repository whose configuration defines an fsmonitor script, an external diff, a textconv, a filter driver and a signature program that each write a marker, and that hides tags with `log.excludeDecoration`
- When the user lists its commits, expands one and opens a file in each view, locally and on an SSH host
- Then no marker is written, no transport runs, and the tags show

### Requirement: Explorer worktrees section

While the file-tree view (`EXPLORER`) shows for a git repository with more than one non-bare worktree, its body MUST split into the file tree above and a `WORKTREES` section anchored at the bottom. When the active root is not inside a git repository, or the repository has at most one non-bare worktree, the `WORKTREES` section MUST NOT appear and the file tree MUST fill the body. The `WORKTREES` section MUST NOT appear in the git view (`REPOS`).

The section header MUST be a `24px` control separated from the file tree by a `1px` `BORDER_HEADER` line, showing the thin stroked disclosure triangle, the `WORKTREES` section label and the non-bare worktree count `(N)`. Activating the header by pointer, Enter or Space MUST collapse and restore the section. While collapsed, only the `24px` header row MUST show, with a quiet right-aligned summary of known nonzero uncommitted changes summed across all listed worktrees (the `SourceControl` change-type icon with colored rings matching `REPOS` + `1 change` or `N changes`, omitted when the sum is zero or all counts are unknown; failed or pending rows do not suppress known nonzero counts from other rows; when the list read itself failed, a quiet right-aligned `unavailable` label with the failure reason in its tooltip appears instead), and the file tree MUST take the remaining height. While expanded, the section MUST start at the natural height of its rows up to 5 visible rows (`24px` header + `min(N, 5) * 24px` + `8px` vertical padding) without reducing the file tree below `60px`, growing or shrinking automatically as worktrees are added or removed until the user drags the divider, and MUST scroll within its own area using the floating overlay scrollbar when more rows exist. A hover-only divider between the tree and the section (matching the explorer and commit-history dividers) MUST allow pointer resizing while keeping at least `60px` for the file tree and `48px` (including the `24px` header) for the section; when total body height is below `108px`, the section clamps to `(body - 60px).max(24px)` (or half the body when below `48px`). Once dragged, the divider MUST preserve its share of the body height on resize, as `Commit history section` does. Collapsed state and dragged height share MUST be kept per workspace across view switches and root changes while open and MUST NOT be restored after a restart.

The list MUST show the main worktree first (or the first non-bare worktree first in a bare repository), followed by each linked worktree in the order the repository reports them. Each row MUST be `24px` high with the `4px` inset and the radius-6 `BG_HOVER` hover and inset `BG_SELECTED` active fills, painting no row focus outline (extending the row-outline exception of `Keyboard Focus and Accessibility`). Each row MUST show a monochrome repository icon (`GitRepository`) for the main worktree or monochrome linked-worktree icon (`LinkedWorktree`) for a linked worktree (tinted `ACCENT` on the worktree containing the workspace's session root, `INFO` when selected and peeking, `TEXT_TERTIARY` otherwise), the worktree folder name sanitized and truncated, the branch name (including an unborn branch name when known) or 8-character detached commit id in muted secondary text (never the words "Detached HEAD"), and a right-aligned change indicator whose icon is last, so that the icons of all rows stay in line whatever the count, which is on its left (the `SourceControl` change-type icon with colored rings matching `REPOS` — green top for untracked/staged, amber right for modified, red bottom for conflicts — + `TEXT_TERTIARY` total count equal to `conflicted + staged + modified + untracked`, matching `Open Workspace Change Pills`) only when that count is nonzero. A clean, pending or failed worktree MUST show no count and no `0`. The row of the session's worktree MUST carry no badge; its accessible name MUST end with `current session`, so that color is not the only sign. Hovering a row MUST show a tooltip in the form of the workspace tab tooltip, one fact per line with its mark: its sanitized full path, its branch or commit id (or that the folder is missing), `Current session` on the session's worktree, and, when its count is nonzero, the `Changes: ...` breakdown of `Open Workspace Change Pills` in the colors of the pills. The row for the currently viewed worktree MUST use the inset `BG_SELECTED` fill and primary text. A worktree whose directory is missing or unreadable MUST show `missing`, MUST NOT be selectable, and MUST NOT change the viewed root.

The list MUST be one keyboard Tab stop: Up, Down, Home and End move between rows, and Enter or Space activates the reached row. Activating the already-viewed row MUST be a no-op. Activating a non-missing worktree row MUST set the viewed worktree override to that worktree's top-level path when it differs from the session root's worktree, or clear the override and restore the exact session root (including any subdirectory) when it is the session root's worktree. Changing the viewed worktree MUST update both `EXPLORER` and `REPOS` (`Changes`, sync strip, `COMMITS` and `Branch switcher`), MUST follow existing `Unsaved Edits Protection` root-switch retention (preserving dirty or already-retained documents while clearing clean previews and open git diffs), and MUST NOT change the terminal, shell cwd or agent session. The section MUST NOT offer or perform worktree creation, deletion, pruning, locking, moving or merging.

#### Scenario: Single-worktree, bare-with-one-linked, and non-repository folders omit the section
- Given a plain non-git folder, a git repository with no linked worktrees, and a bare repository with only one linked worktree
- When the `EXPLORER` view shows for each
- Then no `WORKTREES` section or divider appears and the file tree fills the card body

#### Scenario: Multi-worktree repository shows the section and switches both views
- Given a workspace whose session root is the main worktree `made` on `main` (clean), and linked worktrees `subagent-auth` (on `feat/subagent-auth` with 4 uncommitted changes) and `subagent-tests` (detached at `a1b2c3d0` with 1 change)
- When `EXPLORER` shows and the user activates `subagent-auth`, then switches to `REPOS`, then activates `subagent-auth` again in `EXPLORER`
- Then `WORKTREES (3)` appears at the bottom of `EXPLORER` with the icon of `made` in `ACCENT` and `Current session` in its tooltip, selected with no `0`, `subagent-auth` showing `4` (with full path and breakdown in tooltip) and `subagent-tests` showing `a1b2c3d0` and `1`; activating `subagent-auth` updates `EXPLORER` and `REPOS` to `subagent-auth` with no `WORKTREES` section in `REPOS`, activating the already-viewed row does nothing, and the terminal stays in `made`

#### Scenario: Collapse, resize, scroll bounds, keyboard navigation and non-persistence
- Given `EXPLORER` showing `WORKTREES (7)` with 7 uncommitted changes across worktrees
- When the user verifies initial height shows 5 rows with vertical scroll, drags the divider toward both edges, collapses `WORKTREES`, restores it, focuses the list by keyboard, moves with Down/End and activates with Enter, and later restarts Made
- Then the initial height fits 5 rows without starving the tree below `60px`, dragging clamps to at least `60px` for the tree and `48px` for `WORKTREES`, collapsing leaves a `24px` footer row showing the `SourceControl` change-type icon and `7 changes` while the tree fills the body, restoring preserves the dragged height share, keyboard activation switches the viewed worktree, and restart does not restore the collapsed state, dragged share or peek override

#### Scenario: Clean, pending, failed, unborn and missing worktree rows
- Given a multi-worktree repository containing a clean worktree, a worktree with a pending status read, one with a failed status read, one with an unborn branch `draft`, and one whose directory was removed on disk
- When `WORKTREES` renders and the user clicks or presses Enter on the removed row
- Then clean, pending and failed rows show no count and no `0`, the unborn row shows `draft`, the removed row shows `missing` and is non-selectable, and activating it does not change the viewed root

#### Scenario: Session in a subdirectory preserves exact session root on return
- Given a workspace whose session root is `/work/made/crates/made-app` inside the main worktree `/work/made`, and a linked worktree `/work/wt/subagent-auth`
- When the user selects `subagent-auth` and then selects `made` in `WORKTREES`
- Then the icon of `made` stays in `ACCENT` and its tooltip says `Current session`, selecting `subagent-auth` views `/work/wt/subagent-auth`, and selecting `made` clears the override and restores `/work/made/crates/made-app`

### Requirement: Worktree peek strip and return

Whenever the workspace has an active viewed-worktree override (`viewed != session`), a `24px` peek strip MUST appear directly below the explorer card header in both `EXPLORER` and `REPOS` (above the sync strip in `REPOS`, above the file tree in `EXPLORER`), as an explicit conditional exception to the persistent-status-bar ban of `Minimal Workspace Layout`. When no override is active (`viewed == session`), the strip MUST NOT appear and MUST take zero height.

The strip MUST stand out from the card without looking like a warning or an error: the `INFO_BAND` surface with a subtle bottom border, a 3px `INFO` edge at the left, a monochrome linked-worktree icon in `INFO` and left-side context text in `TEXT_PRIMARY` (`Outside agent session (<session-folder>)` in a tab of an agent, as a TUI or a chat, and `Outside terminal session (<session-folder>)` in any other, in both `EXPLORER` and `REPOS`, eliding cleanly in narrow widths). While `Explorer File Operations` offers `Set as terminal folder`, the strip MUST show a keyboard-reachable terminal icon in `INFO` with the tooltip and accessible name `Set as terminal folder: <viewed-folder>`, which does the same with the root of the viewed worktree: the session moves there, so the strip goes. At the right it MUST have a right-aligned keyboard-reachable return button in `INFO`, labeled `Session` with a return-arrow glyph (collapsing to icon-only when width cannot fit the label) whose tooltip is `Return to session worktree: <session-root-name>` (plus the full sanitized path on a second line when the session root is a subdirectory). Neither has a fill at rest, and the one under the pointer lights up clear of the strip's edges. Activating `Session` by pointer, Enter or Space MUST clear the override and restore the exact session root (including any subdirectory) in both `EXPLORER` and `REPOS` without changing the terminal. If the session root itself was removed on disk before returning, clearing the override MUST hand off to the existing unavailable-root presentation rather than remaining stuck in peek mode.

While a peek override is active:
- File previews, edits, explorer file operations, git diffs, discards, branch operations and sync actions MUST target the currently viewed worktree under their existing safety and trust rules.
- Switching into or out of a peek MUST follow `Unsaved Edits Protection`, `File View and Editing` and `Git change diff view`: a document with unsaved edits (or already retained) stays open intact, while a clean file preview and any open git diff clear on root switch.
- The session continues to own terminal and workspace-tab identity: a follow-up shell started after a clean TUI exit, the workspace tab tooltip (`Workspace tab tooltip`), and the tab context menu `Open in current path` action MUST use the session root rather than the peeked worktree. Using Explorer's `Set as terminal folder` on a folder inside the peeked worktree still sends `cd` to a running shell as `Explorer File Operations` defines, which moves the session root there and clears the peek.
- Open Workspace worktree deletion (`Open Workspace Git Indicator and Worktrees`) MUST refuse deleting either the workspace's session worktree or its currently peeked worktree while that tab is open.
- Diagnostics MUST keep reporting the session root as the effective root (with its root source and worktree metadata) and MUST additionally display the active peeked worktree path as a `viewed worktree` line.

Whenever the workspace's owning session root changes to a different directory through any directory-follow source (shell directory follow, OpenCode, Claude Code, Grok Build, Antigravity or Codex session/view follow), Made MUST clear the peek override and follow the new session root. Reports that keep the same session root (including an agent disconnect that falls back to a shell cwd equal to the previous session root), or edits in sibling worktrees, MUST NOT clear an active peek. If the currently peeked worktree directory disappears on disk or is removed from `git worktree list`, Made MUST automatically clear the peek override, return `EXPLORER` and `REPOS` to the session root, and show a dismissible `WARNING_TINT` notice inside the explorer card (`Worktree <name> was removed — returned to session.`, persisting across `EXPLORER`/`REPOS` toggle until dismissed or next worktree switch) while leaving the terminal and unsaved edits untouched.

#### Scenario: Peek strip shows in both modes, collapses cleanly when narrow, and returns in one click
- Given a workspace with session root `made (main)` currently peeking linked worktree `subagent-auth`
- When the user views `REPOS`, narrows the explorer card until `Session` no longer fits beside the elided label, switches to `EXPLORER`, and activates the return button
- Then the `24px` peek strip appears directly below the header in both views (`Outside agent session (made)`, or `Outside terminal session (made)` in a shell tab, in both `EXPLORER` and `REPOS`), narrows cleanly to the return-arrow icon with tooltip `Return to session worktree: made`, and activating it removes the strip and restores `made (main)` in both views while the terminal stays untouched

#### Scenario: Take the terminal to the viewed worktree
- Given a tab with a shell at its prompt that views another worktree, and one with an agent that does
- When the user activates `Set as terminal folder` in the strip of the first
- Then the shell changes to the root of that worktree, the explorer stays there as the session's own and the strip goes
- And the strip of the agent's tab has no such control

#### Scenario: Writes and file operations target the peeked worktree while tab identity stays on the session
- Given a workspace with session root `made` currently peeking `subagent-auth`, with an active shell or TUI in `made`
- When the user edits a file, views a diff or runs a branch/discard/sync action in the explorer card, checks the workspace tab tooltip and Diagnostics, triggers `Open in current path`, and tries to delete either `made` or `subagent-auth` from Open Workspace
- Then explorer/REPOS operations act on `subagent-auth`, the tab tooltip and `Open in current path` use `made`, Diagnostics reports `made` as the session root plus `subagent-auth` as `viewed worktree`, a clean TUI exit spawns its follow-up shell in `made`, and Open Workspace refuses deleting both `made` and `subagent-auth`

#### Scenario: Clean file and diff clear on switch while unsaved edits survive
- Given a clean open file in `made`, separately an open git diff in `made`, and separately a file with unsaved edits in `made`
- When the user peeks `subagent-auth` and later returns to `Session`
- Then the clean file and git diff clear on root switch, while the file with unsaved edits remains open and intact without losing edits

#### Scenario: Session root change from any follow source clears the peek while same-root heartbeats preserve it
- Given a workspace with session root `made` currently peeking `subagent-auth`
- When the shell or an integrated agent (OpenCode, Claude Code, Grok Build, Antigravity or Codex) re-reports `made` (or disconnects and falls back to shell cwd `made`), and later the shell `cd`s to `/work/other` or an agent switches to `/work/wt/feature-b`
- Then the same-root report and same-root disconnect fallback keep the peek on `subagent-auth` active, whereas changing the session root to a different folder clears the peek and follows the new session root

#### Scenario: Deleted peeked worktree returns automatically to session
- Given a workspace with session root `made` currently peeking `subagent-auth` while a file with unsaved edits is open
- When a subagent removes `subagent-auth` from disk (with or without pruning git metadata)
- Then the explorer automatically returns to `made`, removes the peek strip, shows the dismissible `WARNING_TINT` notice `Worktree subagent-auth was removed — returned to session.` across `EXPLORER` and `REPOS`, and keeps the terminal and unsaved edits intact

#### Scenario: Returning when the session root itself disappeared
- Given a workspace whose session root `made` was deleted on disk while peeking `subagent-auth`
- When the user activates `Session`
- Then the peek override clears, the peek strip disappears, and the existing unavailable-root notice reports `made` as missing while the terminal keeps running

### Requirement: Worktree list and change count reads

Worktree discovery and per-worktree change counts for the explorer MUST run off the UI thread, MUST be bounded, MUST use only hardened read-only git reads (`git worktree list --porcelain` and bounded per-worktree `git status` with hooks and repository-scoped filters disabled as `Hardened read-only git reads` requires), and MUST discard stale results from an earlier root, generation or connection. At most one worktree refresh MUST run at a time per workspace.

Refreshes MUST run only for the active focused workspace: immediately when entering a git repository, when `EXPLORER` is shown, when `WORKTREES` is expanded, when `Branch switcher` opens, after a git status update or branch write, and on reconnect; and, while the active focused workspace is showing `EXPLORER` in a git repository, when something changes, so live edits and newly created sibling worktrees appear without manual toggling. Locally that MUST come from file events and not from a timer: added and removed worktrees, commits, staged files and branch switches on every system, and edited files on macOS and Windows while `WORKTREES` is expanded. Only the changed worktree's counts are read again, or all of them after so many changes at once that the system no longer says where, and while changes keep coming the reads MUST be spaced by at least ten times what the last one took, up to 30 seconds. On Linux, where watching whole trees could use up the user's limit of watches, and wherever watching fails, edited files MUST be read by a timer of at least 30 seconds, only while `WORKTREES` is expanded and there is more than one worktree. Over SSH the cadence is `10s`. Counts MUST NOT be read for a repository with a single worktree. Hidden or unfocused workspaces MUST NOT poll. A failed or unanswered list read MUST keep any previous worktree list visible under a quiet `Worktrees unavailable` line when expanded (or show `unavailable` on the collapsed title row, or keep the section hidden if no list was ever read), MUST leave the file tree, `REPOS` and terminal usable, and MUST wait at least 30 seconds before retrying automatically.

Per-worktree change counts MUST cover each worktree's whole working tree using the exact `Grouped changes` classification (matching `Open Workspace Change Pills`) and MUST be capped at 64 worktrees per refresh so pathological repositories stay bounded. When a sibling worktree is created or removed while the workspace is active, the next refresh MUST add or remove its row automatically.

#### Scenario: Newly created subagent worktree and live sibling edits appear automatically
- Given an active focused workspace showing `EXPLORER` in single-worktree repository `made` where `WORKTREES` is hidden
- When a subagent creates a linked worktree `subagent-auth` and edits files inside it without touching `made`
- Then within the active periodic refresh cadence `WORKTREES (2)` appears in `EXPLORER` with `made` marked as the session's worktree and `subagent-auth` showing its updated change count, without restarting Made or running any git write from Made

#### Scenario: Hidden workspace does not poll
- Given two workspace tabs where tab A is hidden in the background while tab B is active
- When time passes beyond the periodic refresh cadence
- Then tab A runs no worktree list or status reads while hidden, and refreshes once when tab A becomes active again

#### Scenario: Failed read degrades without blocking the explorer
- Given a repository whose worktree list read fails or times out, first with no prior list and later after a list was shown (both expanded and collapsed)
- When the refresh completes
- Then the first case keeps the section hidden and the file tree usable, the second keeps the last list under `Worktrees unavailable` when expanded (or `unavailable` on the collapsed title row), and automatic retries wait at least 30 seconds

#### Scenario: Stale refresh result is discarded
- Given a slow worktree refresh started for repository A
- When the workspace switches to repository B before the refresh finishes
- Then the late result for repository A is discarded and never populates repository B's `WORKTREES` list
