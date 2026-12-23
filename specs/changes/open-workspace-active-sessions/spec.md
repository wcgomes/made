# Change Spec: open-workspace-active-sessions

## ADDED Requirements

### Requirement: Open Workspace Active Sessions

When at least one session is active on the selected host, the sessions side of the Open workspace screen MUST show a section `Active sessions` above the recent ones, and a heading `Recent sessions` between them. With none, the side MUST look as it does without this requirement. A session is active while a program runs it: open in a Made tab of that host, or reported by one of the sources of `Active session sources`. Subagent and child sessions MUST NOT be listed. A session MUST appear once: an active one MUST NOT also be shown among the recent ones, and it returns there when it ends.

A row MUST be a row of `Open Workspace Recent Sessions` (mark, title, folder, branch, fills, sizes, truncation, tooltip), except that its right end shows the session's status in place of the age: a dot with the colors and the pulse of a tab's status dot, and the word `Needs attention`, `Running` or `Idle`. A session known to be open whose status is not known MUST show the idle dot and the word `Open`. The status MUST be in the row's tooltip and accessible name.

Rows MUST be ordered by status (needs attention, running, idle, open) and then by latest activity or start. While the pointer is over the section or a row asks for confirmation, rows MUST keep their places; a changed status MUST still show at once. At most 100 active sessions are shown.

Activating a row MUST: select its tab when a Made tab of that host has the session; otherwise open a new tab attached to the running session, when its program can attach to it without starting a second process on the conversation. When neither is possible the row MUST NOT open anything, MUST NOT resume the session, and its tooltip MUST say `Running outside Made; open it where it runs`. Attaching MUST NOT interrupt the session, and closing that tab MUST leave it running where the program keeps it running.

The filter, the selection keys, Refresh, the compact layout and host changes MUST treat both sections as one list, active rows first.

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
- Given the pointer over the second active row
- When the status of the third becomes needs attention
- Then its dot and word change at once and it moves up only after the pointer leaves the section

### Requirement: Active session sources

Made MUST learn what is active only from: its own tabs of the host; the documented listing of running sessions of Claude Code; the running-session listing of OpenCode's background service and, for the sessions it names, their pending permissions and questions; the thread listing of Codex's local server; and Grok Build's own list of open sessions with the status its Made plugin reports. For Antigravity CLI only Made's tabs count. When several sources name one session, a Made tab decides its status.

Asking MUST be read-only. Made MUST NOT start a service, sign in, read a stored credential or change a setting to ask, and MUST ask a service only when it is known to be running. A program that is not detected on the host MUST NOT be asked. A program MUST be run with the executable and environment of its direct launch, with no shell, no terminal and no input. From the answers Made MUST take only the identifier, title, folder, process id, kind, status and times, MUST discard the rest at once, and MUST treat all of it as untrusted; it MUST NOT be written to disk or logs and MUST follow `Session list reading boundary` otherwise.

Sources MUST be asked when the recent list is read, and again 5 seconds after the previous answer while the screen is shown and the window is not hidden or minimized, never when the screen is closed. Each source MUST have a limit of 5 seconds and at most one question running. Statuses of Made's tabs MUST show without waiting for that interval. An answer that changes nothing MUST NOT cause a frame. A source that fails MUST keep its last answer for one more round and then drop it, and MUST be named in the quiet failure line of the side; the other sources and the recent list MUST NOT wait for it. These questions, attaching to a running session and stopping one under `Active session deletion` are exceptions to the rules of `Claude Code launch`, `Claude Code privacy and observation boundary`, `Catalog-driven new-tab menu`, SSH-08, SSH-11 and SSH-12 that limit which program commands Made runs. For an SSH host, the server's helper asks, under the same rules, and the answer travels only over that connection; a helper that lacks this MUST leave the section with what Made's tabs know.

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

A row of `Active sessions` MUST offer the trash and confirmation of `Open Workspace Session Deletion` when Made can stop that session: when a Made tab of the host has it, when it is a Claude Code background session, or when it runs in the background service of OpenCode or Codex. The question MUST be `Stop and delete “<title>”?`, and its tooltip MUST say that the session is stopped and permanently deleted, and that its tab closes when it has one. Another active session MUST NOT offer the trash. This replaces, for those rows, the refusal to delete a session that is open in a tab.

After the check, Made MUST first stop the session and then delete it as `Open Workspace Session Deletion` defines, and MUST NOT delete a session that it could not stop. A session in a tab is stopped by closing that tab. A tab with unsaved edits, or with another active session, MUST NOT be closed for it: the notice line MUST say why and nothing changes. A Claude Code background session is stopped with the program's own command and MUST be gone from its listing before anything is deleted; no command that also removes a worktree MUST be used. For OpenCode and Codex, the program's own deletion stops the session. When stopping succeeds and deleting fails, the notice line MUST say that the session was stopped but not deleted.

#### Scenario: Stop and delete
- Given active sessions in a Made tab, in Claude Code's background and in OpenCode's service
- When the user confirms the deletion of each
- Then each stops, the tab closes, exactly those sessions are deleted, and their rows leave the list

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

## MODIFIED Requirements

### Requirement: Brand and Workspace Tabs

Made MUST present editor-like workspace tabs starting at the window gutter/card left edge (after the traffic-light clearance on macOS outside native fullscreen), with the shell labels and full-path tooltips defined below and a reachable close affordance; an OpenCode-active tab MUST instead use the OpenCode program label and path-free tooltip defined below. An open Grok Build tab is not required to use that shell label or full-path tooltip; its label and tooltip are owned by `specs/grok-session-follow.md`. A tab where Claude Code is present is likewise not required to use them; its label and tooltip are owned by `specs/claude-code-session-follow.md`. Every workspace tab MUST begin with a 16px leading icon slot at the 10px left inset. An OpenCode-active tab MUST paint the vendored 16px `opencode.svg` in its shipped colors in that slot, while every other workspace tab—including a plain shell tab with no OpenCode integration—MUST paint the existing app-drawn terminal glyph centered in the same slot, colored like the tab label: `TEXT_PRIMARY` when the tab is active or hovered and the inactive tab text otherwise. A Grok Build tab is not required to paint that glyph; its leading icon is owned by `specs/grok-session-follow.md`. A Claude Code tab is likewise not required to paint it; its leading icon is owned by `specs/claude-code-session-follow.md`. The label MUST start after the icon slot, and that slot MUST always be reserved in the label-width budget so the icon alone never changes tab width. The header row, the Windows and Linux caption buttons excepted, MUST span the card left/right edges with no extra horizontal padding. The last right-side icon’s 26/24 target, selected/hover fill, and focus ring MUST all end at the card right edge with no gutter overhang on macOS (on Windows and Linux that icon ends 12px, 8px compact, before the caption buttons, which are flush to the window's top-right corner); the 14px glyph MUST remain centered inside its target with normal optical padding on both sides. The two-tone monospace `MADE` wordmark with its accent `M` and its `About` trigger identity MUST sit to the right of the tab strip, immediately before the right icon group, with a reserved 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark (the visible flexible space after the last visible control is larger when few tabs are shown), the same exact 24px wide / 18px compact gap from the wordmark to the first right icon, and no divider. The wordmark MUST NOT look like a tab and MUST NOT paint a fill, hover, or selection treatment. It MUST be the persistent About trigger defined by the Minimal Workspace Layout requirement, which opens the About card and its on-demand diagnostics detail, with the `About` tooltip and accessibility name, a pointer cursor, a target of at least 24×24, a visible keyboard focus ring, and Enter/Space activation. The top workspace strip and workspace tabs MUST both be 26/24 high; the session-map strip/tabs keep their previous 36/34 and 28/26 metrics unless they directly depend on the reduced top height. Workspace tabs MUST be modestly wider than the previous layout so longer labels stay usable: the base tab width MUST clamp to 84–230px in compact layout and 96–280px in normal layout. A fixed 12px text-growth allowance MUST be included beyond the reserved slots, keeping an OpenCode tab's usable label area about 12px wider than the previous layout at the same label length. The 16px leading icon slot with its 6px gap, a fixed 14px right-edge allowance, and the close slot MUST be reserved in the label layout; that allowance keeps the label clear of the corner session-dot/close treatment. The status dot MUST NOT add width: it fits the right padding that every tab reserves. The OpenCode icon MUST NOT add width when it appears or disappears. The selected workspace tab MUST use the opaque `BG_TAB_SELECTED #1B231F` dark green-gray fill with a `TEXT_PRIMARY` 13.0px label, the faint 1px inside stroke, and no underline, dot/hollow marker, accent bar, or width animation. Selection MUST also carry a subtle non-color cue: the selected label is set at 13.0px versus 12.5px for inactive tabs, vertically centered, with tab width and layout unchanged and no animation; the selected fill is also a luminance step above the idle/hover fills. Inactive workspace tabs MUST use the translucent black `BG_TAB_IDLE` fill, no stroke, and secondary text at reduced opacity. Hovering an inactive workspace tab MUST replace the idle fill with the slightly darker opaque `BG_TAB_HOVER #151C18` fill, paint no stroke, and restore the label to full-opacity `TEXT_PRIMARY`; a selected tab keeps `BG_TAB_SELECTED` and the faint inside stroke on hover. The tab close affordance MUST keep its 24×24 hit area and keyboard focusability reserved at all times. That target MUST remain centered at the tab's right edge, and its `×` glyph MUST be hidden at rest—including on the selected tab—and MUST appear only while the tab is pointer-hovered, the close affordance is pointer-hovered, or the tab or close action has keyboard focus. The handoff between the status dot and the `×` MUST be a smooth crossfade of about 0.15s with quadratic ease-out, not an instant swap: while the close glyph is becoming visible, the status dot MUST fade out with `(1 - reveal)` opacity and the `×` MUST fade in with `reveal` opacity, so mid-transition both may be partially visible; when fully hovered or focused only the `×` remains at the right corner, and leaving MUST reverse the crossfade smoothly. At rest, the status dot MUST be fully visible when the workspace has open sessions and the `×` MUST be hidden. The close affordance and the crossfade MUST paint no background fill. Hovering only the close icon MUST turn the visible glyph `ERROR` and MUST also apply the whole tab's hover fill and label treatment without changing tab width, label truncation, or layout. Direct close hover MUST still show the close tooltip `Close workspace` instead of the tab's tooltip. The glyph MUST use the fixed documented size with no scale or width animation. When OpenCode is active in that workspace, the tab MUST paint the vendored `opencode.svg` icon in its leading icon slot before its label at 16px in its shipped colors with no tint and a 6px gap to the label. OpenCode is active when its integration is connected in that workspace—either a directly launched OpenCode TUI or a shell tab where the user ran `opencode` manually—or when the tab was launched directly as the OpenCode TUI and its PTY child is still running. The icon MUST be absent only when the integration is disconnected and no directly launched OpenCode TUI's PTY child remains running; it MUST be absent on shell tabs with neither a connected OpenCode integration nor a running directly launched TUI child, while a shell tab where the user ran `opencode` manually remains OpenCode-active while that integration is connected; a tab without the OpenCode icon MUST paint the app-drawn terminal glyph in its leading icon slot, except a Grok Build or Claude Code tab, whose leading icon is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively. When OpenCode is active in that workspace, the tab label MUST be the OpenCode program label instead of the shell label, and it MUST revert to the shell label when the workspace stops being OpenCode-active, except an open Grok Build or Claude Code tab, whose label is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively; non-OpenCode tabs MUST keep shell labels, except an open Grok Build or Claude Code tab, whose label is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively. An OpenCode-active tab's tooltip MUST omit the workspace path: it MUST show the full session title when the label shows one, followed by ` — ` and the status word when the workspace has open sessions, and with neither it MUST show no parent tooltip. Hovering its close affordance MUST still show `Close workspace`, and non-OpenCode tabs MUST keep the full-path tooltip, except an open Grok Build or Claude Code tab, whose tooltip is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively. The OpenCode tab's accessible name MUST be `OpenCode`, then ` — ` and the session title when the label shows one, then ` — ` and the status word when present, for example `OpenCode — Fix login flow — Needs attention`. When OpenCode is active in that workspace and the workspace has open sessions, the tab MUST paint exactly one 4px diameter (2px radius) status dot, for the most urgent status among its open sessions (needs attention, then running, then idle), centered at `tab.right() - 10` and vertically centered. Each dot MUST reflect its own session state: busy uses `ACCENT` and MUST gently pulse via opacity only, about a 1.8s period with opacity between roughly 0.35 and 1.0, without movement or size change; attention uses static `WARNING`; idle or stopped uses static neutral `TEXT_TERTIARY`. Within one session, attention takes precedence over busy; attention is per session and MUST NOT suppress another session's busy dot. The dot MUST NOT convey status by color alone: the tab tooltip and accessible name MUST say that status as `Needs attention`, `Running` or `Idle`. No tab MUST show how many sessions it has. The status dot is a state-driven operational indicator separate from selection: it MUST NOT act as, or add, a selection underline, selection dot or hollow marker, accent bar, or width animation, and MUST NOT alter the selected tab's documented fill, stroke, or 13.0px label. Workspace tabs MUST remain visually distinct from optional OpenCode session tabs and MUST NOT animate their width. When tabs do not fit, a labeled, keyboard-reachable overflow list MUST expose every workspace, in strip order, including every non-focused member of a group, with each row selectable and closable and the members of one group listed consecutively and indented; labels MUST truncate with an ellipsis and retain full-value tooltips. The strip is a sequence of tabs, each either one workspace or a group of workspaces (`Workspace Tab Groups`), and the user may reorder them (`Workspace Tab Reordering`); a group tab presents its focused member with every rule of this requirement applying to that member exactly as to a plain tab.

A tab where Antigravity CLI is present (and neither OpenCode is active nor Claude Code is present) uses the label, official colored 16px `antigravity.svg` leading mark, status dot, tooltip, and accessible name owned by `specs/antigravity-cli-session-follow.md`.

Workspace tab labels are defined here and are authoritative for every tab label rule of the live contract. A shell (terminal) tab, local or SSH, MUST be labeled with the shell label: the basename of the shell's current directory, following each validated cwd report (an SSH tab uses the remote shell's cwd; the filesystem root is shown as `/`), with the full path in its tooltip. A tab whose OpenCode, Claude Code, Antigravity CLI or Grok Build presentation applies under its own requirement MUST be labeled with that program's program label: the active session's title (OpenCode: the active or focused session's title; Claude Code: the hook-derived sanitized session title of its most recent live owned session; Antigravity CLI: the sanitized bounded OSC 7501 `title`; Grok Build: the session title or summary when the inventory exposes one), or the catalog label `OpenCode`, `Claude Code`, `Antigravity CLI` or `Grok Build` when there is no session or no title. Every label MUST be sanitized (control characters and newlines replaced with spaces, bidirectional and format control characters removed), bounded to at most 120 characters before layout, and ellipsized to fit the tab; the tooltip MUST carry the full sanitized value. A program tab's accessible name MUST be its catalog label, then ` — ` and the session title when the label shows one, then ` — ` and the status word when present. The leading program icon, status dot, close behavior and presentation precedence are unchanged by these label rules.

Every tab bound to an SSH server MUST show a host badge: the app-drawn server glyph, the same shape as the SSH host icon of the Open workspace host bar, about 8–10px, overlaid at the bottom-right of the tab's 16px leading icon slot over whatever program or terminal icon is there, with a cutout ring in the tab's current fill so it stays legible on any icon and in every tab state. The badge MUST NOT change the tab width or the label area. Local tabs MUST show no badge. While the tab's SSH transport is disconnected, reconnecting or failed, the badge MUST use the host bar's state shape language for that state, so the state differs by shape and not only by color. The tooltip of an SSH tab MUST begin with the line `SSH: <server display name> (<[user@]host[:port]>)`, followed by that tab's existing tooltip content (the full remote path for a shell tab, the program tooltip otherwise), and its accessible name MUST include `on SSH host <server display name>`. Wherever another requirement of the live contract says a tab uses the exact `OpenCode`, `Grok Build` or `Claude Code` label, a folder label or folder name, or the server-name label, that label MUST be read as the program label or the shell label defined here.

#### Scenario: MADE wordmark identity

- Given the running UI
- When the header brand is inspected or activated by pointer or keyboard
- Then workspace tabs start at the window gutter/card left edge (after the traffic-light clearance on macOS outside native fullscreen), the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the card right edge on macOS (before the caption buttons, 12px or 8px compact, on Windows and Linux) with the 14px glyph centered inside the target with normal optical padding, the top strip and tabs are 26/24 high and vertically centered in the 38/34 header band with 6/5 above and below, and `MADE` is a cached two-tone monospace wordmark with accent `M`, primary `ADE`, the documented tracking and mint accent, the `About` tooltip and accessibility name, a pointer cursor, a target of at least 24×24, a visible keyboard focus ring, Enter/Space activation that opens the About card, a reserved 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark (visible space after the last visible control may be larger), an exact 24px wide / 18px compact wordmark-to-first-icon gap, no divider, no tab fill/hover/selection, and no `BG_HOVER`, `BG_SELECTED`, `BG_TAB_HOVER`, or `BG_TAB_SELECTED` fill

#### Scenario: Workspace tab presentation

- Given two or more open workspaces, including an OpenCode-active workspace and a shell workspace with no OpenCode integration
- When the tab strip is displayed
- Then the shell tab shows the app-drawn terminal glyph centered in its 16px leading icon slot at the 10px left inset, colored like its label, except a Grok Build or Claude Code tab, whose leading icon is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively, plus its shell label starting after that slot and full-path tooltip, except an open Grok Build or Claude Code tab, whose label and tooltip are owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively, plus its close affordance, while the OpenCode-active tab shows the vendored 16px OpenCode icon in its shipped colors in the same leading icon slot with a 6px gap before its label, and the OpenCode program label starting after the icon slot, a path-free tooltip (the full session title when shown, then the status word, or no parent tooltip when it has neither), and its close affordance, while that shell tab shows no OpenCode icon; both tabs always reserve the icon slot in the label-width budget; tabs keep base widths of 84–230px compact and 96–280px normal with the fixed 12px text-growth allowance plus the reserved icon, fixed 14px right-edge allowance, and close slots accounted for, so an OpenCode tab's usable label area is about 12px wider at the same label length; neither the icon nor the status dot changes tab width; the selected tab uses the opaque dark green-gray `BG_TAB_SELECTED` fill, a `TEXT_PRIMARY` 13.0px label, the faint 1px inside stroke, and no underline, dot/hollow marker, accent bar, or width animation; inactive tabs use the translucent black `BG_TAB_IDLE` fill, no stroke, secondary text at 12.5px and reduced opacity; and session tabs are not presented as workspace tabs

#### Scenario: Workspace tab OpenCode icon presence

- Given a workspace launched directly as the OpenCode TUI whose integration disconnects while its PTY child still runs, then that child exiting; and a shell workspace where the user runs `opencode` manually, then that integration disconnecting
- When the workspace tab strip is displayed after each change
- Then the icon remains while the directly launched TUI's PTY child still runs even if its integration is disconnected, and appears when the shell's OpenCode integration is connected; it disappears only when the integration is disconnected and no directly launched TUI's PTY child remains running, including on shell tabs with no OpenCode integration; it is the vendored 16px OpenCode icon in its shipped colors with a 6px gap to the label; while the icon is present the tab label is the OpenCode program label, starts after the leading icon slot, and its tooltip omits the workspace path, and when the icon disappears the tab paints the app-drawn terminal glyph in the same leading slot, except a Grok Build or Claude Code tab, whose leading icon is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively, and the label reverts to the shell label with the full-path tooltip, except an open Grok Build or Claude Code tab, whose label and tooltip are owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively; and the icon's appearance adds no width beyond its reserved slot

#### Scenario: Workspace tab OpenCode activity

- Given a workspace whose OpenCode sessions are, in row order, busy, attention, idle, and busy, then a workspace with nine busy sessions, then a workspace with no sessions
- When the workspace tab is displayed
- Then with sessions present the tab paints exactly one 4px diameter (2px radius) dot centered at `tab.right() - 10` and vertically centered, for the most urgent session: attention uses static `WARNING`; with none needing attention, running uses `ACCENT` and gently pulses via opacity only over about a 1.8s period between roughly 0.35 and 1.0 with no movement or size change; with only idle ones it uses static `TEXT_TERTIARY`; the tooltip is `Needs attention` and the accessible name `OpenCode — Needs attention`, with no number, also with nine sessions; with no sessions no dot is painted, no parent tooltip is shown, and the accessible name is `OpenCode`; status is not conveyed by color alone, the tab width does not change, and the dot neither replaces nor adds a selection underline, selection dot or hollow marker, accent bar, or width animation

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
- Then each tab shows the app-drawn server badge, about 8–10px, at the bottom-right of its 16px leading icon slot with a cutout ring in the tab fill, legible over the terminal glyph and each program mark; tab widths and label areas equal those of the same tabs without a badge; each tooltip starts with `SSH: prod (deploy@prod.example.org:2222)` followed by its existing content (for the shell tab, `/srv/app`); and each accessible name includes `on SSH host prod`

#### Scenario: Local tabs show no host badge

- Given local shell, OpenCode, Grok Build and Claude Code tabs beside an SSH tab
- When the tab strip renders
- Then no local tab shows a host badge, no local tooltip has an `SSH:` line, and no local accessible name mentions an SSH host

#### Scenario: Disconnected SSH tab badge changes shape

- Given an SSH tab whose transport is connected, then disconnected, then reconnecting, then failed
- When the tab strip is inspected without color after each change
- Then the badge shows the host bar's connected, disconnected, reconnecting and failed state shapes in turn, each distinguishable by shape alone, while the tab width, label area, program icon and status dot stay as their own rules define

### Requirement: Claude Code tab presentation

While OpenCode is not active in a tab and Claude Code is present there, the tab MUST use the Claude Code program label of `Brand and Workspace Tabs` (the hook-derived sanitized session title, else `Claude Code`) and paint the Claude Code mark in its 16px leading icon slot, even before any session or status exists, and Grok Build presentation MUST yield to it. The Claude Code mark MUST be the official Claude Code mark, shipped as an app asset and painted at 16px in its official colors with the same treatment as the official Grok mark, without redrawing or tinting, and it MUST be the same asset the `+` menu row paints. The tab MUST paint exactly one status dot when it has a live owned Claude Code session or Claude Code is present with a protocol status, for the most urgent status among the lineages of its live owned sessions, where a session that runs under another live owned session of the tab (its process descends from that session's process, such as a `claude -p` Claude Code starts, or the forked session and spare session of the daemon Claude Code continues a conversation in) belongs to that session's lineage, using the same size, placement, pulse, colors, tooltip word and accessible-name word as the OpenCode status dot. A lineage's status MUST be the tab's protocol status when one is set, applied to the lineage of the tab's most recent live owned session, otherwise the most urgent hook-derived status (attention, then busy, then idle) among the lineage's sessions, leaving out a session after which a session running under it was active (the conversation moved on, as from the client Claude Code leaves behind when its daemon takes a conversation over), otherwise idle; busy is busy, attention and error are attention, and idle is idle. A finished turn MUST show idle. The tooltip MUST omit the workspace path and MUST be the session title, followed by ` — ` and the status word when the dot exists, where the session title is the first of these that is non-empty: the terminal's window title, which is the title the program in that tab sets for its own terminal and never the OS window title, read only while a Claude Code protocol status is live in that tab; the most recent session title carried by an owned record of the tab's most recent live owned session; `Claude Code`. The window title is untrusted and MUST be sanitized by replacing control characters and newlines with spaces and removing bidirectional and format control characters and truncated to at most 120 characters. The accessible name MUST be `Claude Code`, then ` — ` and the session title when the label shows one, then ` — ` and the status word when the dot exists. When Claude Code is no longer present and no Grok Build presentation applies, the label, tooltip and leading icon MUST return to the shell label, full-path tooltip and terminal glyph, and its dot MUST be removed. If OpenCode is active, the label, leading icon and dot MUST stay OpenCode's even while Claude Code is present. A terminal window title applies only to its own tab: the OS window title MUST always be `Made` and MUST NOT be derived from any tab's terminal title, any status or the workspace.

#### Scenario: OS window title stays Made

- Given two tabs whose programs, including Claude Code, set different terminal window titles, in any workspace
- When the user switches between the tabs and the titles change
- Then the OS window title is `Made` throughout and never contains a tab's terminal title or the workspace name

#### Scenario: Direct launch is branded before any status

- Given the user chose the Claude Code row
- When the new tab is shown before any status emission or hook record arrives
- Then its label is the catalog label `Claude Code` (no session title is known yet), its leading slot paints the Claude Code mark, it shows no dot, and its tooltip is `Claude Code` without the workspace path

#### Scenario: Dots follow protocol status with a title

- Given a live owned Claude Code session, a protocol emission with state `working`, and Claude Code setting its window title to `Refactor parser`
- When the tab is displayed
- Then it shows one pulsing busy dot, the tooltip is `Refactor parser — Running`, and the accessible name is `Claude Code — Running`

#### Scenario: Hook-only dot

- Given a live owned Claude Code session started with `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1`
- When the user submits a prompt and Claude Code later requests a permission
- Then the dot is busy and then attention, and the tooltip begins with `Claude Code`

#### Scenario: Window title only while protocol status is live

- Given Claude Code runs with the status protocol unavailable and sets its window title to `◐ Refactor parser`
- When the tab is displayed
- Then the tooltip begins with `Claude Code` rather than the window title, and no status is derived from the title or its glyph

#### Scenario: Renamed session title from hooks

- Given a live owned Claude Code session with the status protocol unavailable
- When the user renames the session to `foo` and submits the next prompt
- Then the tooltip begins with `foo`

#### Scenario: Empty window title falls back

- Given a live Claude Code protocol status and an owned session that has carried no session title
- When Claude Code sets an empty window title
- Then the tooltip begins with `Claude Code`

#### Scenario: Untrusted title is sanitized

- Given a window title read while protocol status is live, containing control characters, newlines, bidi controls and more than 120 characters
- When the tab tooltip and copied diagnostics show it
- Then controls and newlines are replaced, bidi and format controls are removed, and at most 120 characters are shown

#### Scenario: Claude Code exits and the tab returns to its folder

- Given a shell tab branded `Claude Code` with no open Grok session
- When Claude Code exits and the shell is back at its prompt
- Then the tab returns to the shell label, full-path tooltip and terminal glyph, and its Claude Code dot is removed

#### Scenario: Claude Code outranks Grok presentation

- Given a shell tab with two open Grok sessions showing `Grok Build` and one Grok dot
- When the user starts Claude Code in that tab and later exits it
- Then while Claude Code is present the tab shows `Claude Code`, the Claude Code mark and only the Claude Code dot, and after it exits the tab returns to `Grok Build`, the official Grok mark and the Grok dot

### Requirement: Grok tab dots

When OpenCode is not connected in a workspace tab, Claude Code is not present there as `specs/claude-code-session-follow.md` defines, and that tab has open Grok sessions, the tab MUST paint exactly one status dot, for the most urgent status among its open Grok sessions, using the same size, placement, pulse, colors, tooltip word, and accessible-name word as the OpenCode status dot. Working is busy, attention and error are attention, and idle is idle. A session present only in the inventory, before any hook event, MUST show idle. While OpenCode is not active and Claude Code is not present, a tab whose target is a running Grok TUI, or a shell tab with open Grok sessions, MUST use the Grok Build program label of `specs/made-ui-ux.md` `Brand and Workspace Tabs` (the session title or summary when the inventory exposes one, else `Grok Build`) and the official 16px `grok.svg` mark in the leading icon slot, even before a session exists. Its tooltip MUST be the status word when sessions exist and MUST omit the workspace path. When that Grok is no longer running and the tab has no open Grok sessions, the label and leading icon MUST return to the shell label and terminal glyph, unless Claude Code is present, in which case `specs/claude-code-session-follow.md` owns them. If OpenCode is active, the label, leading icon, and dot MUST stay OpenCode's even when Grok sessions exist. If OpenCode is not active and Claude Code is present, the label, leading icon, and dot MUST be Claude Code's even when Grok sessions exist.

#### Scenario: Dots match session state

- Given a Grok tab whose sessions are working, waiting on a question, and idle, with no Claude Code present
- When the workspace tab is displayed
- Then it shows exactly one dot, yellow for attention, the label is the Grok Build program label (`Grok Build` when the inventory exposes no title), the leading icon is the official `grok.svg` mark, and the tooltip is `Needs attention` without the workspace path or any number

#### Scenario: Claude Code takes over and hands back the tab

- Given a shell tab showing `Grok Build` with two open Grok sessions
- When the user starts Claude Code in that tab, and later Claude Code exits while both Grok sessions stay open
- Then while Claude Code is present the label, leading icon and dot are Claude Code's, and after it exits the tab shows `Grok Build`, the official mark and the Grok dot again

### Requirement: Antigravity CLI explorer follow, tab presentation, and diagnostics
A tab owns an Antigravity CLI hook record only when live process ancestry ties the record's `pids` chain (within 32 hops) to the tab's root pid; records from an external `agy` or a detached `Shared Server` whose ancestry does not reach the tab are ignored (accepted limitation). When `root_conversation_id` is non-empty and differs from `conversation_id`, the session is marked `nested` and joins its root conversation's lineage (matching Claude Code's `nested` rule). Each live owned session's directory follows its latest hook record's usable directory and feeds the follow coordinator under `Rank(250)` with `FollowPolicy { on_unusable: Reject("Antigravity CLI directory is not usable"), under_session_channel: Retain, under_higher_directory: Retain }`. While OpenCode is not active and Claude Code is not present, an Antigravity CLI tab (live direct launch, live owned hook session, or live `app=antigravity` OSC 7501 status) MUST paint the 16px official colored `antigravity.svg` mark, display the sanitized bounded OSC 7501 `title` (else `Antigravity CLI`), and render exactly one status dot, for the most urgent status among its live owned session lineages (OSC 7501 status wins for the tab's current session lineage; hook fallback otherwise). The revealed About diagnostics MUST show one `Antigravity CLI` row in catalog order (before `Claude Code`, `Grok Build`, and `OpenCode`), and the copied report lines MUST use keys `antigravity status` and `antigravity` (with smoke marker `antigravity=<state>`). The first applicable diagnostics state wins, using these exact sentences and pills (`ANTIGRAVITY_GRACE` = 10 s; remote `waiting for status` uses `live_at_attach && live_session && !protocol_observed && hook_event_age.is_none_or(|age| age < ANTIGRAVITY_GRACE)`):
- Checking: `Inactive` — `Checking for Antigravity CLI.`
- Not on PATH (or explicit catalog without detection): `Inactive` — `Antigravity CLI is not on PATH.`
- Remote transport down: `Inactive` — `Antigravity CLI remote status unavailable.`
- Installing (local): `Inactive` — `Installing Antigravity CLI hooks.`
- Installing (remote): `Inactive` — `Installing Antigravity CLI hooks. Plugin hooks apply only to Antigravity CLI sessions started after the install.`
- Install failed (remote, bounded reason `timeout` | `lock-timeout` | `install-failed` | `needs-interactive-auth`): `Degraded` — `Antigravity CLI session-status hooks are unavailable (<reason>).`
- Hooks unavailable (missing package, failed local install, older remote supervisor, or no live owned session after grace): `Degraded` — `Antigravity CLI session-status hooks are unavailable.`
- Not running (available, not present in this tab): `Inactive` — `Antigravity CLI is not running.`
- Waiting for status (remote reattach with session already live at attach): `Inactive` — `Waiting for Antigravity CLI status; it appears after the next interaction.`
- Starting (present, missing a channel, within 10 s grace): `Inactive` — `Antigravity CLI is starting.`
- Status protocol unavailable (hooks live, no `app=antigravity` emission after grace): `Degraded` — `Antigravity CLI status protocol is unavailable.`
- Ready (local): `Ready` — `Antigravity CLI session follow is ready.`
- Ready (remote): `Ready` — `Antigravity CLI session follow is ready. Plugin hooks apply only to Antigravity CLI sessions started after the install.`

#### Scenario: Explorer follows hook directory by rank
- Given a local tab with no OpenCode or Claude Code holder and a live owned Antigravity CLI session reporting `/work/service`
- When the tab polls the follow report
- Then the explorer root switches to `/work/service` with root source `antigravity`, and if Grok also holds `/work/other`, Antigravity CLI wins until it releases

#### Scenario: Tab shows OSC 7501 title and status dot over hook fallback
- Given an Antigravity CLI tab has a live owned session whose hook says `idle` and a live `app=antigravity` emission with `state=working` and title `Fix login`
- When the tab renders
- Then the leading slot paints `antigravity.svg`, the label is `Fix login`, and the status dot reflects busy

#### Scenario: Nested conversation shares root status
- Given a live owned hook record has `conversation_id: "child-1"` and `root_conversation_id: "root-1"` alongside live owned session `"root-1"`
- When the tab computes its status
- Then both count as one lineage

#### Scenario: Unowned hook record is ignored
- Given an `agy` instance running outside the tab (or under a detached `Shared Server`) writes a valid metadata line to `status.jsonl`
- When the tab ingests new lines
- Then the tab ignores that record and neither its explorer root nor its dot changes

#### Scenario: Diagnostics row states and ordering
- Given About diagnostics are revealed
- When checking, missing, installing, failed remote install, waiting-for-status, starting, degraded, inactive, and ready states occur
- Then the `Antigravity CLI` row appears first with the exact sentence and pill above, contains no prompt/message/title content, and matches copied report keys `antigravity status` and `antigravity`
