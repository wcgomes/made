# Made UI UX Specification

## Purpose

This specification owns the UI/UX/visual/presentation contract for v1. Product/runtime/integration/security/performance behavior is owned by the core specification (`specs/opencode-session-follow.md`). The UI is implemented on Linux with 654 passing tests and Xvfb/headless evidence; macOS arm64 HudWindow vibrancy and UI rendering were manually verified natively on 2026-10-28 (windowed, resized, and fullscreen). Native UX and native contrast certification are not current requirements; Windows, macOS x64, native Linux desktop, native pointer/keyboard, and hardware-GPU evidence remain unverified.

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

Made MUST present an opened file as a read-only preview occupying the entire left content pane in place of the terminal visually, never underneath the explorer or in a split with the terminal. No preview pane or placeholder MUST occupy space before a file is opened. The preview MUST include a compact header with filename, full-path tooltip, an understated read-only label, Copy path, Refresh and Close. The header MUST NOT show an age or freshness counter (such as `updated 5s ago`) and MUST NOT offer a separate Terminal or return-to-terminal action; closing the preview, by its Close control or the existing close keyboard shortcut, MUST return to and restore the same live terminal and its focus, and MUST clear the preview. The terminal surface MUST NOT offer a `File` control or any other control that re-shows a previously loaded preview; reopening a preview is done by selecting the file in the Explorer again. Preview content MUST use the documented gutter, code typography, horizontal scrolling, and safe loading/binary/size/encoding/unavailable states. Syntax highlighting SHOULD be applied where available and MUST fall back to plain text. Read-only safety, process continuity, input isolation, refresh, and root clearing are owned by the core spec.

#### Scenario: Text file preview

- Given a text file inside the active root
- When the user selects it in the explorer
- Then Made shows its content read-only across the entire left content pane, the full-height right explorer remains intact, and no editing or saving controls exist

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
- Then the header shows the filename with its full-path tooltip, the read-only label, Copy path, Refresh and Close only; no `updated … ago` or other age counter appears at any time; no Terminal or return-to-terminal action exists; Close returns to the same live terminal with terminal focus and clears the preview; the terminal shows no `File` control to re-show it; and selecting the file in the Explorer again reopens the preview

### Requirement: Diagnostics Presentation

When revealed from About, Diagnostics MUST be presented as the existing opaque Diagnostics card with a status pill, reason, copy actions, sectioned connection/session/worktree/version/metrics/log detail, bounded log block, and a path/copy footer. OpenCode MUST be an ordinary integration row like the Grok Build and Claude Code rows, not the card's own status; the Grok Build row is owned by `specs/grok-session-follow.md` and the Claude Code row by `specs/claude-code-session-follow.md`, each authoritative for its row. The card's headline (status pill and reason) MUST summarize the tab's overall state across its rows: the most severe actionable row (an unsupported, degraded or failed state; ties broken by catalog order OpenCode, Grok Build, Claude Code), where a row whose program is merely absent (not on PATH, not detected or not installed) is not actionable unless that program is the tab's active program, and such rows still appear in the list; otherwise the row sentence of the program running as the tab's active program, which is its ready sentence when ready; otherwise, for a plain shell with no integration active, the neutral sentence `No program integration is active.` with the inactive pill. The sections that only carry OpenCode bridge data MUST be titled `OPENCODE CONNECTION` and `OPENCODE SESSION`; the version row `Plugin` MUST be labeled `OpenCode plugin`; and the copied diagnostics keys `plugin version` and `protocol version` MUST be `opencode plugin version` and `opencode protocol version`. Section and row wording that applies to every program MUST follow `Program-neutral wording`. Under `LOG`, the card MUST show a compact Previous log path row. When the previous log exists, the row MUST offer a "Copy previous log path" action, show the full path in a tooltip, and remain truncation-safe at 720×480; when it does not exist, the row MUST show a quiet "not yet rotated" state with that action disabled. The existing active-log path and copy row MUST remain. A retention warning or error present while the diagnostics detail is rendering (for example the startup legacy-size warning) MUST use the warning or error tone inside the card. Final-exit write/rotation failures are stderr-only and MUST NOT be claimed as in-card notices. The card MUST remain usable at the documented responsive sizes and MUST NOT turn technical details into routine chrome outside the card. Shell-follow diagnostics MUST expose workspace identity, reporting capability/reason, latest shell cwd, effective root/source, and inactive optional integration without treating shell-only use as degraded. Data fields, status semantics, redaction, retention, and log content are owned by the core spec.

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

#### Scenario: Headline summarizes every integration row

- Given a plain shell tab, then a tab running Claude Code with session follow ready on a machine where OpenCode is not on PATH, then the same tab while the OpenCode row is unsupported, then a remote OpenCode tab with diagnostics copied
- When the user reveals About diagnostics in each case
- Then the headline is `No program integration is active.` with the inactive pill, then the Claude Code ready sentence (not `OpenCode is not on PATH.`, which still appears as the OpenCode row), then the OpenCode unsupported sentence; OpenCode appears as an ordinary row beside Grok Build and Claude Code; the OpenCode-only sections read `OPENCODE CONNECTION` and `OPENCODE SESSION`; the version row reads `OpenCode plugin`; and the copied text uses `opencode plugin version` and `opencode protocol version`

### Requirement: About Presentation

Made MUST present About as an opaque floating card opened by the header MADE wordmark. About MUST show the MADE wordmark, the Made application name and version, a short product description, the Updates section defined below, and a labeled `Show diagnostics` button. The status pill, reason, copy diagnostics actions, notices, sectioned connection/session/worktree/version/metrics/log detail, bounded log block, previous-log row, active-log path/copy row, and other technical detail MUST remain hidden until the user activates `Show diagnostics`; activating it MUST reveal the existing Diagnostics content in the same card and change the button label to `Hide diagnostics`, which hides that detail again. While diagnostics are revealed, the toggle MUST use the active accent treatment; while hidden, it MUST use the secondary treatment. The diagnostics detail MUST reveal with a smooth fade and height growth over about 220 ms and reverse when hidden. Closing and reopening About MUST return it to the default About-only state with diagnostics hidden. The About card MUST be a fixed, centered, non-resizable, non-movable card with no resize or move affordance. While diagnostics are hidden it MUST use a compact height; when diagnostics are revealed it MUST grow to use the available application height, with the diagnostics body taking the remaining space, and return to the compact height when hidden or reopened. The Updates section MUST state the update status in one short line: for a non-installed build, that updates are not available for this build, with no update controls; otherwise one of up to date with the time of the last successful check, checking, downloading the named version, the named version ready to install, that the last check could not reach the update service, that the download of the named version failed, or that the named version failed verification and was discarded. For an installed build it MUST offer a `Check for updates` button that starts one check and is unavailable while a check or download is in progress, a `Check for updates automatically` toggle that shows and changes the REL-10 choice, and, while a verified update is ready, a `Restart to update` button. Activating `Restart to update` MUST show, inside the About card, an inline confirmation that names the target version and states that every open workspace, terminal and running session, including OpenCode, Grok and SSH sessions, will close and will not be restored, with `Restart now` and `Not now` actions; `Not now` or closing About MUST dismiss the confirmation and leave the current version running with all workspaces untouched, and reopening About MUST NOT show it. The compact height MUST fit the Updates section and its inline confirmation. The About card MUST remain usable at the documented responsive sizes, and the diagnostics toggle and every Updates control MUST be keyboard reachable with a visible focus ring and matching accessible name.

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

### Requirement: Responsive and Motion

Made MUST keep the UI usable at 1280×800 and 720×480 with the documented gutters, compact spacing, explorer defaults, truncation, and labeled overflow behavior; no essential control may vanish through clipping. At 1100+ width the explorer SHOULD default to 360px. At 900–1099 width it SHOULD default to 35% of the usable content width, clamped to 288–360px. Below 900 width the compact header height, radii, and 288px explorer default apply; the 4px window gutter is the same in both layouts. Hiding or showing the explorer SHOULD animate its panel width over about 150 ms with quadratic ease-out while content is clipped rather than reflowed, MUST reverse cleanly, and MUST stop tree/splitter input once closed. Motion is limited to spinners, the terminal cursor blink (~530 ms on/off only while focused and reported as blinking), the explorer width transition, hover-triggered scrollbar fades over about 120–160 ms, the explorer splitter fade over about 140 ms, the workspace-tab close/session-dot crossfade over about 0.15 s with quadratic ease-out, the About diagnostics fade/height reveal over about 220 ms, and standard control animation; no essential information may exist only in motion, tab widths MUST NOT animate, splitter fades MUST NOT change layout or allocated width, scrollbar fades MUST NOT allocate width or shift layout, and no scroll track or thumb may remain always visible.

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

#### Scenario: A TUI login URL waits for the user

- Given a local or remote pane whose TUI runs `$BROWSER https://example.com/login`
- When the request arrives
- Then the pane shows the dialog with `example.com` emphasized (titled `from <server>` for a remote tab), no browser opens, the terminal grid keeps its size, and the TUI's helper exits successfully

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

### Requirement: Explorer and source-control icons

When the explorer root is a known git worktree, the explorer header MUST show two icon-only controls: a files mark of two offset rounded sheets, the back sheet up-left and the front sheet down-right, whose tooltip and accessible name are "Explorer", and the existing source-control icon whose accessible name is "Source Control". That mark MUST NOT be a folder and MUST NOT be a tree. That accessible name MUST remain "Source Control". Its tooltip MUST always include the text "Source Control". When no changes are open, the tooltip MUST be exactly "Source Control". When changes are open, the tooltip MUST be "Source Control - " followed by each visible section as "{title} ({count})", joined by " · ", in section order. Empty sections MUST be omitted from the tooltip. The accessible name MUST stay exactly "Source Control". The files mark's tooltip and accessible name MUST stay "Explorer". Those names MUST NOT swap. The source-control icon MUST stay the rightmost, and the files mark MUST sit immediately to its left with a 4px gap. The head line and the root name MUST clip before both icons. The active view's icon MUST use the existing selected fill, and the other icon MUST NOT. Activating the active icon MUST NOT switch away. Activating the other icon MUST switch only the explorer body. While the file tree is showing, the header title MUST be `EXPLORER` and the header MUST show the root name. While the git view is showing, the header title MUST be `REPOS` in the same section-label treatment as `EXPLORER`, the header MUST show the head line in place of the root name, and the root name MUST NOT be shown. Each icon MUST NOT hide the explorer, change the left surface, or replace the window Explorer toggle, which remains the hide and restore control. Both icons MUST remain icon-only actions with a visible focus state and MUST NOT be text buttons. When the folder is not a known git worktree, the header MUST show neither icon. Ring colors MUST still apply to the source-control icon in both views. The files mark MUST NOT be recolored by those rings.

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

While the git view is showing, the head line MUST appear in the explorer header beside the `REPOS` title, and the git-view body MUST NOT repeat it. When the checkout is not a linked worktree, the head line MUST show the current branch name when HEAD is attached, and an 8-character commit id when HEAD is detached. It MUST NOT show the words "Detached HEAD". Hovering a shown commit id MUST show the commit subject. If the subject is empty, the hover MUST still show the id. The commit subject MUST remain available on hover when that id line is truncated. A linked worktree MUST show a small monochrome icon. When its folder name differs from the branch or 8-character id, the order MUST be that head text, then the icon, then the folder name. When the folder name equals the branch or the 8-character id, the header MUST show the icon and that folder name only. It MUST NOT also show the branch or id, and it MUST NOT use a separate icon-before-head layout. The shown name MUST be the linked-worktree folder name, not a second copy of the branch. The " · " separator MUST NOT appear before the name. Hovering the icon or the name MUST say that it is a linked worktree and MUST include the folder name. That hover MUST NOT replace the commit-subject hover on a shown commit id. A worktree that is not linked MUST show the branch or id and MUST NOT show a worktree icon or a worktree name. When the head line does not fit, it MUST truncate and MUST keep the full visible line available.

#### Scenario: Attached branch without a linked label

- Given a known git worktree that is not a linked worktree and whose HEAD is attached to a branch
- When the git view is shown
- Then the header shows that branch name, does not replace it with a commit id, does not show the words "Detached HEAD", and shows no worktree icon and no worktree name; the title is `REPOS`, the root name is not shown, and the git-view body does not repeat the head line

#### Scenario: Detached HEAD shows a short commit id

- Given a known git worktree whose HEAD is detached, whose 8-character commit id is `fb16d0ee`, and whose commit subject is "Fix the header"
- When the git view is shown and the head line is hovered, including when that line is truncated
- Then the header shows `fb16d0ee`, does not show the words "Detached HEAD", the hover shows "Fix the header", the full visible line remains available, the title is `REPOS`, the root name is not shown, and the git-view body does not repeat the head line

#### Scenario: Distinct linked-worktree label

- Given a linked worktree whose branch is "feature" and whose distinct linked-worktree label is "linked"
- When the git view is shown
- Then the header shows the branch name `feature`, then a small monochrome icon, then the worktree name `linked`; the name is not a branch; there is no " · " before the name; hovering the icon or the name says it is a linked worktree and includes `linked`; the title is `REPOS`, the root name is not shown, and the git-view body does not repeat the head line

#### Scenario: Repeated linked label is not duplicated

- Given a linked worktree whose linked-worktree label is the same as its branch name
- When the git view is shown
- Then the header shows the small monochrome icon and that folder name only, does not also show the branch, and does not use a separate icon-before-head layout; hovering the icon or the name says it is a linked worktree and includes that folder name; the title is `REPOS`, the root name is not shown, and the git-view body does not repeat the head line

#### Scenario: Detached linked worktree

- Given a linked worktree whose HEAD is detached at `fb16d0ee` and whose distinct linked-worktree label is "linked"
- When the git view is shown
- Then the header shows `fb16d0ee`, then a small monochrome icon, then the worktree name `linked`; the name is not a branch; there is no " · " before the name; the words "Detached HEAD" are not the head text; the title is `REPOS`, the root name is not shown, and the git-view body does not repeat the head line

#### Scenario: Empty commit subject still shows the id

- Given a detached HEAD whose 8-character commit id is `fb16d0ee` and whose commit subject is empty
- When the head line is hovered
- Then the hover shows `fb16d0ee` and the header does not show the words "Detached HEAD"

#### Scenario: Repeated linked label matches the visible id

- Given a linked worktree whose HEAD is detached at `fb16d0ee` and whose linked-worktree label is `fb16d0ee`
- When the git view is shown
- Then the header shows the small monochrome icon and the folder name `fb16d0ee` only, does not also show the commit id as a separate head, and does not use a separate icon-before-head layout; hovering the icon or the name says it is a linked worktree and includes `fb16d0ee`

#### Scenario: Repeated worktree name still shows the icon

- Given a linked worktree whose folder name equals its branch name, a linked worktree whose folder name equals its 8-character commit id `fb16d0ee`, and a checkout that is not a linked worktree
- When each git-view header is shown and each linked icon is hovered
- Then each linked header shows the small monochrome icon and that folder name only, does not also show the branch or id, and does not use a separate icon-before-head layout; the hover says it is a linked worktree and includes the folder name; the non-linked header shows the branch or id and no worktree icon

#### Scenario: Matching folder name replaces the head text

- Given a linked worktree whose folder name equals its branch, and a linked worktree whose folder name equals its 8-character commit id
- When each header is shown and the icon or the name is hovered
- Then the header shows the icon and that folder name only, does not also show the branch or id, and does not use a separate icon-before-head layout; the hover says it is a linked worktree and includes the folder name

#### Scenario: Linked worktree name has an icon

- Given a linked worktree named `feat-git-repos` whose HEAD is detached at `fb16d0ee`, and then a non-linked checkout whose branch is `main`
- When each git-view header is shown, and the linked icon or name is hovered
- Then the linked header shows `fb16d0ee`, a small monochrome icon immediately before the worktree name `feat-git-repos`, and no " · " before that name; the name is not a branch; the hover says it is a linked worktree and includes `feat-git-repos`; the commit id and its subject hover are otherwise unchanged; the non-linked header shows `main` with no worktree icon and no worktree name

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
- Then the visible titles are "Staged Changes (2)" and "Untracked (1)", empty sections are omitted from the view and the tooltip, the tooltip is exactly "Source Control - Staged Changes (2) · Untracked (1)", and the accessible name is exactly "Source Control"

#### Scenario: Tooltip lists visible section counts

- Given five rows in "Changes" and two rows in "Untracked", and no other changes
- When the git view and the source-control tooltip are shown
- Then the titles are "Changes (5)" and "Untracked (2)", and the tooltip is exactly "Source Control - Changes (5) · Untracked (2)"

#### Scenario: Tooltip uses parentheses and a middle dot

- Given one visible section with five rows, then that section plus an untracked section with two rows
- When each source-control tooltip is shown
- Then the first tooltip is exactly "Source Control - Changes (5)", the second is exactly "Source Control - Changes (5) · Untracked (2)", and the accessible name stays exactly "Source Control"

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

Each git-view row MUST show the same file or folder icon used in the file tree, immediately before the path. It MUST NOT show a status letter. It MUST show one right-side status dot. A staged add and an untracked path MUST use New in `SUCCESS`. A modified path, including a type change, MUST use Modified in `WARNING`. A deleted path MUST use Deleted in `ERROR`. A conflicted path MUST use Conflict in `ERROR`. A renamed path, including a copied path, MUST use Renamed in `INFO`. A copied path MUST NOT use Conflict. The section title already separates a staged add from an untracked path. The dot tooltip MUST name that kind with "New", "Modified", "Deleted", "Renamed", or "Conflict", and that tooltip MUST be the non-color cue. The tooltip MUST be anchored at the dot, not at the far side of the row. Activating a file row MUST still open the existing preview. Activating a directory row MUST still not open a preview.

#### Scenario: Git-view row shows an icon and a status dot

- Given a git-view file whose kind is Modified, and a git-view directory
- When the rows are shown and the file's status dot is hovered
- Then each row shows the same file or folder icon used in the file tree immediately before the path, shows no status letter, and shows one right-side dot; the file dot is `WARNING` and its tooltip, anchored at the dot, says "Modified"; activating the file opens the existing preview and activating the directory does not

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

### Requirement: Git view uses the existing preview

Activating a file row in the git view MUST open that file in the existing full-left read-only preview. The explorer body MUST remain the git view. Activating a directory row MUST NOT open a preview and MUST NOT replace the left surface. The git view MUST NOT add an editor, a diff view, or a save control.

#### Scenario: File activation opens the existing preview

- Given the git view lists a file
- When the user activates that file
- Then the existing full-left read-only preview shows that file, the explorer remains visible on the git view, and no editing, saving, or git-write control is added

#### Scenario: Directory activation does not open a preview

- Given the git view lists a directory
- When the user activates that directory
- Then no preview opens and the left surface is unchanged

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

### Requirement: Read-only source control

The git view MUST be read-only. It MUST NOT offer or perform stage, unstage, discard, commit, or checkout, and it MUST NOT otherwise write to git. It MUST NOT show a commit box. It MUST NOT add Wider, Narrower, Reload, Hide, or any other text action. It MUST NOT add a routine manual refresh control. The existing bans on those controls remain in force.

#### Scenario: No git write is offered

- Given the git view is showing a changed file
- When the user inspects the explorer header and the git view
- Then no stage, unstage, discard, commit, or checkout action is available, no commit box is shown, and no git write is offered

#### Scenario: Banned explorer actions stay absent

- Given the git view is showing
- When the user inspects or navigates the explorer header
- Then Wider, Narrower, Reload, and Hide are absent, and no routine manual refresh control is offered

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

### Requirement: Open Workspace Host Bar

The top of the Open workspace screen MUST show one row of host buttons: Local first, always present and never removable, then one button per saved SSH server in saved-record order, then a `+ Add host` button last. Exactly one host MUST be selected; the selected host button uses the inset `BG_SELECTED` fill and `TEXT_PRIMARY` text and the others the shared hover treatment. Each host button MUST show a leading 16px host-kind icon, the host name, and the host address on a second line in monospace secondary text. The Local icon MUST be an app-drawn computer glyph and the SSH icon an app-drawn server glyph whose shapes differ, so the host kind never relies on color alone. Local MUST show the name `Local` and the local machine's host name as address, or `This computer` when the host name cannot be resolved. An SSH host MUST show its saved display name and the address `[user@]host[:port]` from its record, with the user only when set and the port only when set. Names and addresses that do not fit MUST be truncated with an ellipsis, and the tooltip and accessible name MUST give the kind, full name and full address.

Each SSH host button MUST show its connection state as a small status glyph plus text in its tooltip and accessible name: `Not connected`, `Connecting`, `Connected`, `Host key approval needed`, `Authentication cancelled` or `Connection failed: <reason>`; Local shows no connection state. Each host button, Local included, MUST show the marks of the catalog TUIs detected on that host, in catalog order (OpenCode, Grok Build, Claude Code), at 12px after the name, omitting undetected programs; while that host's detection has not completed it shows no marks and its tooltip says detection is pending. Detection results of one host MUST NOT be shown on another.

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

Below the folder navigation and the git and worktree area the screen MUST show a launch bar in its footer, of two rows. Row 1 MUST be the launch target display, left-aligned at the footer's content inset: the label `Launch in`, the git indicator when applicable, the effective launch path in monospace, middle-ellipsized when it does not fit, with the full path in its tooltip and accessible name, and the change pills when they are shown beside the indicator. Row 2 MUST hold the launch buttons, horizontally centered in the footer, each with a 16px leading icon and a text label. The rows MUST never overlap, row 1 MUST never exceed the footer width, and the buttons MUST NOT move when the path, git indicator or pills change: when space is short the path MUST shorten first, and pills that still do not fit MUST be hidden from the end of row 1, with the git indicator's tooltip and accessible name then listing the hidden counts. `Terminal`, with the app-drawn terminal glyph, MUST be first and always present; then one button per integrated TUI detected on the selected host, in catalog order OpenCode (`opencode.svg`), Grok Build (`grok.svg`), Claude Code (`claude-code.svg`), omitting programs not detected on that host. The effective launch path MUST be the selected worktree when the worktree list is shown, otherwise the launch target. Launch buttons MUST be enabled only when there is an effective launch path and, for an SSH host, while that server is connected; a disabled button MUST say why in its tooltip. Launch buttons MUST be reachable by Tab and Left/Right and activate on Enter or Space. Every launch button, Terminal and each TUI alike, MUST share one identical style: radius 6, height 26px (24px in the compact layout), no border or stroke; at rest a `BG_SELECTED` fill with a `TEXT_SECONDARY` label; on hover an `ACCENT_TINT` fill with a `TEXT_PRIMARY` label; while pressed a `BG_HOVER` fill with a `TEXT_PRIMARY` label; and for keyboard focus the existing focus treatment of a 2px gap and a 2px `FOCUS` ring. Hover and pressed MUST change only the fill and label color. No launch button MUST receive accent, primary or other emphasis beyond that shared `ACCENT_TINT` hover, including an `ACCENT` fill, accent text, a different size or a distinct rest fill; Terminal is distinguished only by being first and by being the Cmd/Ctrl+Enter target. A disabled button keeps the same shape with reduced opacity and no hover change.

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
- Then row 1 starts at the footer's content inset with `Launch in`, the git indicator, the path in monospace middle-ellipsized with the full path in its tooltip and accessible name, and the pills that fit; row 2 shows Terminal, OpenCode, Grok Build and Claude Code centered in the footer at their normal size; the buttons do not move when the path changes, nothing overlaps or exceeds the footer, and at 720×480 at least four folder rows and the whole launch bar stay visible

#### Scenario: Remote launch is disabled until connected

- Given server A is selected and still connecting
- When the user inspects the launch bar
- Then Terminal and any shown TUI buttons are disabled with a tooltip saying the server is not connected, and Local remains selectable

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

Every read-only git invocation Made runs, locally or through the remote helper, for the explorer git view, file-tree change dots, the git-view head label, worktree metadata and the Open workspace screen, MUST be hardened as follows. It MUST pass `-c core.fsmonitor=false`, `-c log.showSignature=false`, `-c protocol.allow=never` and `-c protocol.<name>.allow=never` for each of `file`, `git`, `ssh`, `http`, `https`, `ftp`, `ftps`, `ext` and `fd`. Its child environment MUST set `GIT_NO_LAZY_FETCH=1` and `GIT_OPTIONAL_LOCKS=0`, and MUST NOT inherit `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY`, `GIT_ALTERNATE_OBJECT_DIRECTORIES`, `GIT_COMMON_DIR`, `GIT_NAMESPACE`, any `GIT_CONFIG*` variable (so a user-set `GIT_CONFIG_GLOBAL` is not honored by these reads), `GIT_EXTERNAL_DIFF`, `GIT_DIFF_OPTS`, `GIT_EXEC_PATH` or `GIT_ATTR_SOURCE`. Status MUST be read with `--ignore-submodules=dirty`.

Filter drivers: before a status read, Made MUST read the scope of every `filter.<driver>.*` configuration key. A driver whose keys come only from the global or system scope MUST run normally (for example git-lfs). A driver with any key from a repository-controlled scope (local, worktree, or any other non-global, non-system scope) MUST be neutralized for that read: its `clean` and `process` set to empty and `required` set to false. This includes repository-local LFS setups (`git lfs install --local`, the older `git lfs init`, or any repository-local `filter.lfs.*` key), so files those drivers track whose stat information is dirty MAY appear as modified; this fails safe rather than running repository-defined code. When the installed git does not support `--show-scope` (git older than 2.26, detected by git rejecting that option), Made MUST instead neutralize every configured filter driver for that read, whatever its scope (`clean` and `process` empty, `required` false), and MUST still run status; on such git, files that a trusted global filter (for example git-lfs) would normally clean MAY show as modified. Any other failure to read driver scopes or names, malformed scope output, or a driver name that cannot be expressed as a `-c` override MUST fail closed: the status read MUST NOT run, and the read MUST be reported as failed, so the git view shows "Git status unavailable" and the Open workspace screen shows no pills for that working tree. These guarantees add to, and do not relax, `Read-only source control`, SSH-04 and SSH-08: the driver-scope read is a read-only configuration query run by the git runner only inside its status operation; it is not a wire operation and the remote `GitRead` set is unchanged, so SSH-04 and SSH-08 need no change, so the reads stay within the closed read-only operation set, and no git write, fetch or repository-defined command is performed.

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

### Requirement: Open Workspace New Worktree

Whenever the Worktrees list is shown, the right end of its `WORKTREES` header MUST show a 24×24 icon action with a plus glyph whose tooltip and accessible name are `New worktree`, painted and focused like the other icon actions of the screen and reached by Tab just before the list. It MUST NOT be shown when the repository's first listed worktree is bare (it has no main worktree folder to place the path beside), or while the selected SSH host is not connected.

Activating it MUST open a `New worktree` form inside the Worktrees section, between its header and its rows, using the field, label and button styles of the host form; the section grows by the form's height while the folder tree keeps its minimum height, and the rows keep scrolling within what is left (at least one visible row at 720×480). Activating it again while the form is open MUST close it as `Cancel` does. Opening the form MUST read the repository's branch list off the UI thread with the hardened branch-list read the branch switcher uses (local branches and the remote-tracking branches the repository already knows; nothing is fetched). The form MUST contain, in Tab order: a `Branch` text field for the new branch name, focused when the form opens; a `From` control that shows the chosen base branch and opens a scrollable list of the local branches, then the remote-tracking branches as `<remote>/<name>`, in the order the branch switcher shows them (the current branch first, then by name), from which one is chosen with the pointer or Up/Down and Enter; a `Path` line showing the resulting path in the monospace path style, middle-ellipsized with the full path in its tooltip, or `—` while no valid name is typed; `Create` as the primary action and `Cancel`. While the branch list loads, `From` MUST show a busy mark and `Create` MUST be disabled; if the read fails, the reason MUST be shown in the notice line and `Create` stays disabled. The default base MUST be the branch checked out in the selected Worktrees item; when that is detached or unknown, no base is chosen until the user picks one.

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
