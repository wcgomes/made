# Change Spec: open-workspace-active-sessions

## ADDED Requirements

### Requirement: Open Workspace Active Sessions

When the sessions of the selected host can be listed and at least one is active, the list of the sessions side MUST start with a section `Active sessions`, followed by a section `Recent sessions`, each under a quiet heading that scrolls with its rows; the title in the side's header, beside the filter and Refresh, is then `Sessions`. With none active, the side MUST look as it does without this requirement. A session is active while a program runs it: open in a Made tab of that host, or reported by one of the sources of `Active session sources`. Subagent and child sessions MUST NOT be listed; a run without a screen that a source reports MUST be. A session MUST appear once: an active one is not among the recent ones, and it returns there when it ends, for which the stored list is read again.

A row MUST be a row of `Open Workspace Recent Sessions` (mark, title, folder, branch, fills, sizes, truncation, tooltip), except that its right end shows the session's status in place of the age: a dot with the colors and the pulse of a tab's status dot, and the word `Needs attention`, `Running` or `Idle`. A session known to be open whose status is not known MUST show the idle dot and the word `Open`. The status MUST be in the row's tooltip and accessible name. While the trash shows, it takes the place of the word and the dot stays. Text that the source does not give comes from the stored list; without a title there the row says `Untitled session`, and a session with no known folder is not listed.

Rows MUST be ordered by status (needs attention, running, idle, open) and then latest first, by last activity or else start. While the pointer is over the list, or a row asks for confirmation, no row MUST move, appear or go because of what the sources report; a changed status MUST still show at once, a session that ended meanwhile says `Ended` and then acts as a recent one, and the rest follows when the pointer leaves. The first answer after the screen opens, the host changes or the user activates Refresh, and the removal of a deleted session, apply at once. The scroll position and the selection MUST stay with their session. At most 100 active sessions are shown; further ones stay among the recent ones.

Activating a row MUST: select its tab when a Made tab of that host has the session, whether or not its folder can be used; otherwise open a new tab attached to the running session, when its program can attach to it without starting a second process on the conversation. When neither is possible the row MUST NOT open anything, MUST NOT resume the session, and its tooltip MUST say `Running outside Made; open it where it runs`. Attaching MUST NOT interrupt the session, and closing that tab MUST leave it running where the program keeps it running.

Both sections MUST be one list with one scroll area, one selection that the keys move across the headings, and one Tab stop. The filter MUST apply to both; a section with no matching row has no heading, and `No sessions match` shows only when neither has one. While the recent list is being read or is empty, its text stands under its heading and active rows show above it; the failure line keeps its place at the bottom of the side.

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

Made MUST learn what is active only from: its own tabs of the host; the documented listing of running sessions of Claude Code; the running-session listing of OpenCode's background service and, for the sessions it names, their pending permissions and questions; the thread listing of Codex's local server; Grok Build's own list of open sessions with the status its Made plugin reports; and the conversation summaries of Antigravity CLI with the marker of the process that has a conversation open. Antigravity CLI records no difference between running and waiting for the user, so outside Made's tabs such a conversation shows `Running`. A marker or record whose process is gone MUST NOT make a session active, and a marker MUST be looked at without taking its lock; where the system cannot tell that, only Made's tabs count for Antigravity CLI. When several sources name one session, a Made tab that runs it decides its status; for a tab attached to a background session the source does.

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

A row of `Active sessions` MUST offer the trash and confirmation of `Open Workspace Session Deletion` when Made can stop that session: when a Made tab of the host has it, when it is a Claude Code background session, or when it runs in the background service of OpenCode or Codex. The question MUST be `Stop and delete “<title>”?`, and its tooltip MUST say that the session is stopped and permanently deleted, and that its tab closes when it has one. Another active session MUST NOT offer the trash. This replaces, for those rows, the refusal to delete a session that is open in a tab.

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

A direct launch of Grok Build, from the Open workspace screen or a tab menu, Local or SSH, MUST start grok's absolute path with no arguments in the tab's folder, so that it opens on a conversation there as the other programs do, and MUST NOT open its dashboard. Everything else about that launch is unchanged. Where another requirement or scenario says that this launch has the argument `dashboard`, this requirement replaces it.

#### Scenario: Grok Build opens on a conversation
- Given Grok Build detected on this computer and on a server
- When the user launches it in `/work/api` on each
- Then each new tab runs `grok` with no arguments in `/work/api`

### Requirement: Workspace tab tooltip

The tooltip of a workspace tab, and of a member icon, MUST tell its facts one per line, in this order and leaving out what does not apply, each line with its own mark in one aligned column:

1. the name of the session, in bold, beside the tab's own icon; the name of the program while it has no named session, and of the folder on a shell tab;
2. the status word of `One status per tab` in the color of its dot (attention `WARNING`, running `ACCENT`, idle quiet text), beside that dot, followed by the name of the program when the first line does not say it;
3. the full path of the folder the program works in, or of the shell's folder, beside a folder icon, its last component brighter than the rest;
4. the branch checked out there, or `Detached at <commit>`, in `INFO` beside a branch mark, when the tab already knows it for that folder; Made MUST NOT read a repository for the tooltip;
5. on an SSH tab, `SSH: <name> (<address>)` beside the server mark, the name in bold and the address quiet.

No line MUST say something by color alone. Long text MUST wrap beside its mark within about 420px, and every text MUST be sanitized. A file or diff member says its name, its mode with `Unsaved changes`, its path and its SSH host the same way. The tooltip gives way to the close button's as before. Where another requirement says what such a tooltip contains, in which order or on which line, or that it omits the path or is absent, this requirement replaces it; accessible names are unchanged.

#### Scenario: Everything about a tab at a glance
- Given an SSH tab where Claude Code works in `/srv/app` on branch `feat/login`, with session `Fix login` waiting for the user
- When the pointer rests on the tab
- Then the tooltip shows `Fix login`, `Needs attention · Claude Code`, `/srv/app`, `feat/login` and `SSH: prod (deploy@prod.example.org:2222)`, one per line, each with its mark and color

#### Scenario: Only what applies
- Given a local shell tab in a folder without a repository
- When the pointer rests on the tab
- Then the tooltip shows the folder's name and its path, and no line for a status, a branch or a server

## MODIFIED Requirements

### Requirement: Brand and Workspace Tabs

Made MUST present editor-like workspace tabs starting at the window gutter/card left edge (after the traffic-light clearance on macOS outside native fullscreen), with the shell labels and full-path tooltips defined below and a reachable close affordance; an OpenCode-active tab MUST instead use the OpenCode program label and path-free tooltip defined below. An open Grok Build tab is not required to use that shell label or full-path tooltip; its label and tooltip are owned by `specs/grok-session-follow.md`. A tab where Claude Code is present is likewise not required to use them; its label and tooltip are owned by `specs/claude-code-session-follow.md`. Every workspace tab MUST begin with a 16px leading icon slot at the 10px left inset. An OpenCode-active tab MUST paint the vendored 16px `opencode.svg` in its shipped colors in that slot, while every other workspace tab—including a plain shell tab with no OpenCode integration—MUST paint the existing app-drawn terminal glyph centered in the same slot, colored like the tab label: `TEXT_PRIMARY` when the tab is active or hovered and the inactive tab text otherwise. A Grok Build tab is not required to paint that glyph; its leading icon is owned by `specs/grok-session-follow.md`. A Claude Code tab is likewise not required to paint it; its leading icon is owned by `specs/claude-code-session-follow.md`. The label MUST start after the icon slot, and that slot MUST always be reserved in the label-width budget so the icon alone never changes tab width. The header row, the Windows and Linux caption buttons excepted, MUST span the card left/right edges with no extra horizontal padding. The last right-side icon’s 26/24 target, selected/hover fill, and focus ring MUST all end at the card right edge with no gutter overhang on macOS (on Windows and Linux that icon ends 12px, 8px compact, before the caption buttons, which are flush to the window's top-right corner); the 14px glyph MUST remain centered inside its target with normal optical padding on both sides. The two-tone monospace `MADE` wordmark with its accent `M` and its `About` trigger identity MUST sit to the right of the tab strip, immediately before the right icon group, with a reserved 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark (the visible flexible space after the last visible control is larger when few tabs are shown), the same exact 24px wide / 18px compact gap from the wordmark to the first right icon, and no divider. The wordmark MUST NOT look like a tab and MUST NOT paint a fill, hover, or selection treatment. It MUST be the persistent About trigger defined by the Minimal Workspace Layout requirement, which opens the About card and its on-demand diagnostics detail, with the `About` tooltip and accessibility name, a pointer cursor, a target of at least 24×24, a visible keyboard focus ring, and Enter/Space activation. The top workspace strip and workspace tabs MUST both be 26/24 high; the session-map strip/tabs keep their previous 36/34 and 28/26 metrics unless they directly depend on the reduced top height. Workspace tabs MUST be modestly wider than the previous layout so longer labels stay usable: the base tab width MUST clamp to 84–230px in compact layout and 96–280px in normal layout. A fixed 12px text-growth allowance MUST be included beyond the reserved slots, keeping an OpenCode tab's usable label area about 12px wider than the previous layout at the same label length. The 16px leading icon slot with its 6px gap, a fixed 14px right-edge allowance, and the close slot MUST be reserved in the label layout; that allowance keeps the label clear of the corner session-dot/close treatment. The status dot MUST NOT add width: it fits the right padding that every tab reserves. The OpenCode icon MUST NOT add width when it appears or disappears. The selected workspace tab MUST use the opaque `BG_TAB_SELECTED #1B231F` dark green-gray fill with a `TEXT_PRIMARY` 13.0px label, the faint 1px inside stroke, and no underline, dot/hollow marker, accent bar, or width animation. Selection MUST also carry a subtle non-color cue: the selected label is set at 13.0px versus 12.5px for inactive tabs, vertically centered, with tab width and layout unchanged and no animation; the selected fill is also a luminance step above the idle/hover fills. Inactive workspace tabs MUST use the translucent black `BG_TAB_IDLE` fill, no stroke, and secondary text at reduced opacity. Hovering an inactive workspace tab MUST replace the idle fill with the slightly darker opaque `BG_TAB_HOVER #151C18` fill, paint no stroke, and restore the label to full-opacity `TEXT_PRIMARY`; a selected tab keeps `BG_TAB_SELECTED` and the faint inside stroke on hover. The tab close affordance MUST keep its 24×24 hit area and keyboard focusability reserved at all times. That target MUST remain centered at the tab's right edge, and its `×` glyph MUST be hidden at rest—including on the selected tab—and MUST appear only while the tab is pointer-hovered, the close affordance is pointer-hovered, or the tab or close action has keyboard focus. The handoff between the status dot and the `×` MUST be a smooth crossfade of about 0.15s with quadratic ease-out, not an instant swap: while the close glyph is becoming visible, the status dot MUST fade out with `(1 - reveal)` opacity and the `×` MUST fade in with `reveal` opacity, so mid-transition both may be partially visible; when fully hovered or focused only the `×` remains at the right corner, and leaving MUST reverse the crossfade smoothly. At rest, the status dot MUST be fully visible when the workspace has open sessions and the `×` MUST be hidden. The close affordance and the crossfade MUST paint no background fill. Hovering only the close icon MUST turn the visible glyph `ERROR` and MUST also apply the whole tab's hover fill and label treatment without changing tab width, label truncation, or layout. Direct close hover MUST still show the close tooltip `Close workspace` instead of the tab's tooltip. The glyph MUST use the fixed documented size with no scale or width animation. When OpenCode is active in that workspace, the tab MUST paint the vendored `opencode.svg` icon in its leading icon slot before its label at 16px in its shipped colors with no tint and a 6px gap to the label. OpenCode is active when its integration is connected in that workspace—either a directly launched OpenCode TUI or a shell tab where the user ran `opencode` manually—or when the tab was launched directly as the OpenCode TUI and its PTY child is still running. The icon MUST be absent only when the integration is disconnected and no directly launched OpenCode TUI's PTY child remains running; it MUST be absent on shell tabs with neither a connected OpenCode integration nor a running directly launched TUI child, while a shell tab where the user ran `opencode` manually remains OpenCode-active while that integration is connected; a tab without the OpenCode icon MUST paint the app-drawn terminal glyph in its leading icon slot, except a Grok Build or Claude Code tab, whose leading icon is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively. When OpenCode is active in that workspace, the tab label MUST be the OpenCode program label instead of the shell label, and it MUST revert to the shell label when the workspace stops being OpenCode-active, except an open Grok Build or Claude Code tab, whose label is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively; non-OpenCode tabs MUST keep shell labels, except an open Grok Build or Claude Code tab, whose label is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively. An OpenCode-active tab's tooltip MUST omit the workspace path: it MUST show the full session title when the label shows one, followed by ` — ` and the status word when the workspace has open sessions, and with neither it MUST show no parent tooltip. Hovering its close affordance MUST still show `Close workspace`, and non-OpenCode tabs MUST keep the full-path tooltip, except an open Grok Build or Claude Code tab, whose tooltip is owned by `specs/grok-session-follow.md` or `specs/claude-code-session-follow.md` respectively. The OpenCode tab's accessible name MUST be `OpenCode`, then ` — ` and the session title when the label shows one, then ` — ` and the status word when present, for example `OpenCode — Fix login flow — Needs attention`. When OpenCode is active in that workspace and the workspace has open sessions, the tab MUST paint exactly one 4px diameter (2px radius) status dot, for the most urgent status among its open sessions (needs attention, then running, then idle), centered at `tab.right() - 10` and vertically centered. Each dot MUST reflect its own session state: busy uses `ACCENT` and MUST gently pulse via opacity only, about a 1.8s period with opacity between roughly 0.35 and 1.0, without movement or size change; attention uses static `WARNING`; idle or stopped uses static neutral `TEXT_TERTIARY`. The dot MUST NOT convey status by color alone: the tab tooltip and accessible name MUST say that status as `Needs attention`, `Running` or `Idle`. No tab MUST show how many sessions it has. The status dot is a state-driven operational indicator separate from selection: it MUST NOT act as, or add, a selection underline, selection dot or hollow marker, accent bar, or width animation, and MUST NOT alter the selected tab's documented fill, stroke, or 13.0px label. Workspace tabs MUST remain visually distinct from optional OpenCode session tabs and MUST NOT animate their width. When tabs do not fit, a labeled, keyboard-reachable overflow list MUST expose every workspace, in strip order, including every non-focused member of a group, with each row selectable and closable and the members of one group listed consecutively and indented; labels MUST truncate with an ellipsis and retain full-value tooltips. The strip is a sequence of tabs, each either one workspace or a group of workspaces (`Workspace Tab Groups`), and the user may reorder them (`Workspace Tab Reordering`); a group tab presents its focused member with every rule of this requirement applying to that member exactly as to a plain tab.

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

While OpenCode is not active in a tab and Claude Code is present there, the tab MUST use the Claude Code program label of `Brand and Workspace Tabs` (the hook-derived sanitized session title, else `Claude Code`) and paint the Claude Code mark in its 16px leading icon slot, even before any session or status exists, and Grok Build presentation MUST yield to it. The Claude Code mark MUST be the official Claude Code mark, shipped as an app asset and painted at 16px in its official colors with the same treatment as the official Grok mark, without redrawing or tinting, and it MUST be the same asset the `+` menu row paints. The tab MUST paint exactly one status dot when it has a live owned Claude Code session or Claude Code is present with a protocol status, for the most urgent status among the lineages of its live owned sessions, or for the protocol status when it has none, where a session that runs under another live owned session of the tab (its process descends from that session's process, such as a `claude -p` Claude Code starts, or the forked session and spare session of the daemon Claude Code continues a conversation in) belongs to that session's lineage, using the same size, placement, pulse, colors, tooltip word and accessible-name word as the OpenCode status dot. A lineage's status MUST be the tab's protocol status when one is set, applied to the lineage of the tab's most recent live owned session, otherwise the most urgent hook-derived status (attention, then busy, then idle) among the lineage's sessions, leaving out a session after which a session running under it was active (the conversation moved on, as from the client Claude Code leaves behind when its daemon takes a conversation over), otherwise idle; busy is busy, attention and error are attention, and idle is idle. A finished turn MUST show idle. The tooltip MUST omit the workspace path and MUST be the session title, followed by ` — ` and the status word when the dot exists, where the session title is the first of these that is non-empty: the terminal's window title, which is the title the program in that tab sets for its own terminal and never the OS window title, read only while a Claude Code protocol status is live in that tab; the most recent session title carried by an owned record of the tab's most recent live owned session; `Claude Code`. The window title is untrusted and MUST be sanitized by replacing control characters and newlines with spaces and removing bidirectional and format control characters and truncated to at most 120 characters. The accessible name MUST be `Claude Code`, then ` — ` and the session title when the label shows one, then ` — ` and the status word when the dot exists. When Claude Code is no longer present and no Grok Build presentation applies, the label, tooltip and leading icon MUST return to the shell label, full-path tooltip and terminal glyph, and its dot MUST be removed. If OpenCode is active, the label, leading icon and dot MUST stay OpenCode's even while Claude Code is present. A terminal window title applies only to its own tab: the OS window title MUST always be `Made` and MUST NOT be derived from any tab's terminal title, any status or the workspace.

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

### Requirement: Open Workspace Session Deletion

Made MUST let the user delete a listed session of the selected host, Local or SSH, from its row, with the controls and confirmation of a Worktrees row. While the pointer is on the row, or the row is selected and the list has the keyboard, a trash button MUST show at the right end of the row, centered on it, in place of the age; the title MUST NOT move, and the second line MUST end before the button. Delete, or Cmd+Backspace on macOS, on the selected row MUST act as its trash button. The trash MUST be offered for a session whose folder is missing or unreadable too, and MUST NOT be offered for the row that is being opened or while another deletion runs. Activating it MUST delete nothing: it MUST replace the row's text with `Delete “<title>”?`, ellipsized, beside a check and an x, with the program's mark kept, the keyboard on the check, and a tooltip saying that the session is permanently deleted from its program. Only the check deletes; it MUST ignore a press that began before it had been visible long enough to be seen, as other confirmations in Made do. The x and Escape MUST cancel and give the keyboard back to the list. Only one row asks at a time, a row that asks MUST NOT open its session, and the question MUST go away when its row leaves the list or another host is selected.

A confirmed deletion MUST delete exactly that session, with the subagent sessions and data its program deletes along with it, and nothing else. For Antigravity CLI, Codex, Grok Build and OpenCode, Made MUST run the program's own documented deletion of one session, with the executable and environment of its direct launch, the identifier as a separate argument, no shell, no terminal and no input, and only the option that skips the program's own question, since the user already answered it. Claude Code has no such command, so Made MUST do what the deletion of Anthropic's own Agent SDK does and no more: remove the session's conversation file and the folder of the same name beside it, in every project folder of the store that holds that session, the conversation file last, so that a deletion cut short leaves the session listed. Links MUST NOT lead that removal outside the store, and a link MUST NOT be followed to delete what it names. An identifier that `Open Workspace Session Resume` refuses MUST NOT reach a deletion, nor one that is not a UUID for Claude Code and Codex, which name their sessions so. Made MUST NOT archive, rename or otherwise change a session, and MUST NOT delete one without that confirmation.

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

### Requirement: Remote OpenCode session and cwd follow (SSH-06)

Supported remote integration MUST expose the current optional session-map data/actions, activity indicators and focus correlation within the owning remote OpenCode instance. Root precedence MUST remain active OpenCode session directory, then usable connected sessionless view directory when tabs are enabled, then latest validated remote shell cwd, then remote launch directory. Shell cwd MUST continue to be recorded while OpenCode takes precedence. Integration disconnect/normal exit/unsupported state/tabs disabled/new epoch MUST clear view-directory state and resume remote shell fallback without using the host cwd. Worktree/session changes MUST not restart terminal processes or manage worktrees. Missing or incompatible OpenCode/plugin MUST be distinguished from loss of SSH transport; optional integration failure MUST NOT by itself disable a healthy remote filesystem or terminal. Safe shell hooks MUST preserve remote user startup files and existing hooks; unsupported reporting MUST be reported honestly, never replaced by prompt scraping or injected commands in a running shell.

Initial helper/plugin staging, including the Claude Code plugin package and hook of SSH-11, MUST require explicit per-server/version consent before app-owned remote files are written; consent rejection, unsupported artifacts, missing supported-target capability, missing checksum tool, or transfer/integrity failure MUST fail clearly without mutating personal configuration or silently offering terminal-only parity. Existing pre-provisioned matching private artifacts MAY be verified and reused. Made MUST NOT install OpenCode. Made MUST NOT install, probe, execute, configure, or fall back to tmux; a server with tmux absent and a server with a user-installed tmux MUST be treated identically, and that user installation MUST NOT become a dependency, fallback, or hidden prerequisite. The frozen major-1 `Capabilities.tmux` field MUST remain for wire compatibility, MUST be encoded false, and MUST be ignored by every consumer; its presence is not permission to probe or require tmux. Optional OpenCode absence/version/integration failure MUST still leave an otherwise supported terminal/explorer usable. Remote config composition MUST read only remote user config/inline settings and inject only the remote app-owned plugin and remote loopback bridge for that launch; host provider/config/environment secrets MUST NOT be uploaded. Direct OpenCode and manual `opencode` inside a supported remote shell MUST both receive this launch-local integration environment. User shell, OpenCode, SSH, and any pre-existing tmux configuration bytes MUST remain unchanged.

Initial staging and exact reuse MUST remain unchanged: a missing version target is staged once after per-server/version consent, and an existing target whose shipped artifacts verify successfully is reused without rewriting. When an existing same-version target contains a missing, corrupt or different artifact set, Made MUST detect the mismatch, MUST NOT overwrite, delete or repair anything before a separate explicit `Update companion` approval for the current attempt, and MUST report a sanitized update-required state naming the affected version and target instead of a generic `ssh connection failed` or an app-version bump recommendation. The existing per-server/version staging consent remains valid for initial staging and exact reuse but does not authorize changed bytes; refusal or cancellation of the update approval MUST perform no remote write or delete and MUST leave the prior state actionable and retryable.

An approved same-version update MUST run through the fixed staging script: write all 18 shipped artifacts (the companion, the five OpenCode plugin files, the grok-made `plugin.json`, `README.md`, `hooks/hooks.json` and native session-status hook executable built for that target, the claude-code-made `.claude-plugin/plugin.json`, `README.md`, `hooks/hooks.json` and native session-event hook executable built for that target, and the antigravity-made `plugin.json`, `README.md`, `hooks.json` and native session-status hook executable built for that target) into a private temporary sibling of the existing target, verify every size, hash and required permission/executable mode there, then replace the existing target path through the narrowest practical atomic or rollback-safe swap; only after the verified swap may Made remove the temporary and replaced app-owned artifact directories so no per-build copies accumulate. Any failure before the verified swap MUST leave the original target byte-for-byte untouched; after classifying a failed update, Made MUST preserve the actionable failing phase and reason and keep the original reusable or update-required as appropriate. This update path MUST NOT add an arbitrary remote delete, rename or exec API. The companion and Grok-install commands MUST continue resolving the same current version and target path after an update, `plugins/grok-made` MUST remain present there for the SSH-10 automatic installer, `plugins/claude-code-made` MUST remain present there for the SSH-11 launch environment, and exact reuse of the updated set MUST be verified on the next attempt.

Updating artifacts MUST NOT terminate a running companion, its supervisor, its PTY or its terminals: an already-running process keeps its own OS process lifecycle and open files, while subsequent launches resolve the updated path; reattach semantics, protocol major 1 and existing tabs MUST remain unchanged. A staging or companion-open failure before attach MUST surface a bounded Explorer unavailable/failure state with the actionable update or provisioning reason, MUST NOT display a perpetual `Loading folder…`, MUST NOT claim the Explorer is usable when it is not, and MUST NOT spawn a companion after a failed stage; optional OpenCode/Grok/Claude Code integration failure is not this provisioning state and still leaves a healthy terminal/filesystem usable. Routine SSH chrome MUST NOT be added for this state.

Remote OpenCode workspace-tab presentation and diagnostics MUST match the local presentation for these flows: while the owning remote OpenCode integration is connected, or a directly launched remote OpenCode process is still alive, the workspace tab MUST use the local OpenCode program label, the vendored 16px `opencode.svg` leading icon and the same busy/attention/idle status dot derived from that tab's remote session map, with the local size, placement, pulse, colors, tooltip-word and accessible-name treatment, and revealed diagnostics MUST report that tab's remote integration status honestly instead of the local host integration state. Manual `opencode` in a supported remote shell and direct `OpenCode SSH` launch MUST receive this presentation identically. When the remote integration disconnects or remote OpenCode exits normally, stale session activity and the dot MUST be cleared and the tab MUST return to the normal remote presentation, without losing terminal continuity and without changing server or tab scoping; the server identity MUST remain inspectable under SSH-09 without violating the local path-free tooltip rule. This paragraph changes only labeling/activity presentation and diagnostics sourcing; SSH-07 attach, resnapshot and input gating remain unchanged.

#### Scenario: Remote session precedence and focus

- Given remote shell cwd A, session directory B, connected view V and multiple OpenCode sessions/worktrees
- When the user switches/focuses sessions, shell cwd changes to C, then the active session becomes absent with V usable, then integration exits
- Then the explorer follows B, then V, then C at the appropriate transition; the map/activity/focus results remain server/tab-scoped; the terminal is unchanged; and no host directory is consulted

#### Scenario: Integration failure is not SSH failure

- Given SSH terminal/filesystem transport is healthy but integration becomes incompatible, disconnects, disables tabs or returns an unavailable active directory
- When Made handles the state
- Then existing remote shell fallback/unavailable-root rules apply, diagnostics explain the integration reason, sessionless view state cannot outlive its epoch, and terminal/filesystem access remain usable without silent config changes

#### Scenario: Consented provisioning and manual remote OpenCode

- Given matching packaged artifacts, an isolated remote user config with existing plugins/hooks, plus tmux-absent, user-installed-tmux, denied-consent, corrupt-transfer and unsupported-target variants
- When the user approves or refuses provisioning, opens a remote shell, runs OpenCode manually and directly, and switches sessions/view directories
- Then only approved private verified artifacts are staged, both tmux variants provision and launch identically without probing or invoking tmux, missing checksum/target failures fail with manual instructions rather than installation, supported launches preserve config/plugins/hooks and remote follow, no host config/secrets are sent, and failures do not claim full workspace readiness

#### Scenario: Same-version companion mismatch requires approved update

- Given an existing app-owned same-version target with one changed, missing or corrupt artifact beside intact files, plus intact-matching and absent-target variants
- When the user attempts the remote workspace and then approves, refuses or cancels `Update companion`
- Then detection reports a sanitized version/target update-required state rather than a generic SSH failure or app-version bump advice, nothing is written or deleted before approval, refusal or cancellation writes nothing and leaves the attempt retryable, and the intact-matching variant is reused without rewriting

#### Scenario: Approved companion update is verified, swapped and reused

- Given an approved update, a companion and terminal still running from the old artifacts, and the fixed Grok-install path
- When one update succeeds, another fails before its swap, and a later attempt reuses the result
- Then all 14 artifacts are written to a private temporary sibling and verified for size, hash and permissions, the existing target is replaced atomically or rollback-safely, temporary and replaced app-owned directories are removed without per-build accumulation, the pre-swap failure leaves the original untouched with its actionable phase preserved, the running process keeps its OS lifecycle, later companion, Grok-install and Claude Code launches resolve the same updated version/target path, and the next attempt verifies and reuses the exact updated set

#### Scenario: Pre-attach provisioning failure bounds the Explorer

- Given a staging or companion-open failure before attach, such as an unapproved mismatch, corrupt transfer or failed update
- When the remote workspace is presented
- Then the Explorer shows a bounded unavailable/failure state with the actionable reason instead of perpetual `Loading folder…`, does not claim usability or stream a partial tree, no companion is spawned after the failed stage, and no routine SSH chrome is added

#### Scenario: Remote OpenCode tab parity with the local presentation

- Given a remote workspace whose OpenCode integration is connected with sessions working, awaiting attention and idle, and a second remote OpenCode tab launched directly whose process is alive before the bridge handshakes
- When the tab strip and revealed diagnostics render for both tabs
- Then each tab shows the OpenCode program label, the vendored 16px `opencode.svg` icon and one busy/attention/idle dot per remote session with the local treatment, the directly launched tab keeps that presentation while its process is alive, diagnostics report each tab's own remote integration status rather than the host integration state, and the server identity remains inspectable without a workspace path in the tooltip

#### Scenario: Remote OpenCode exit or disconnect restores remote presentation

- Given a remote OpenCode tab showing the OpenCode program label, icon and session dots
- When the remote integration disconnects or the remote OpenCode exits normally, and the tab later reattaches per SSH-07
- Then stale dots and session activity are cleared at the transition, the tab returns to the remote shell label and terminal glyph, no pre-disconnect session state is applied after reconnect before a fresh snapshot, and the same PTY session and terminal continuity are preserved

### Requirement: Remote Grok Build session follow and tab parity (SSH-10)

Remote Grok support MUST mirror the local Grok Build contract for the covered flows. Remote grok detection MUST first be the same bounded metadata-only PATH lookup performed on the server: it MUST ignore empty and relative PATH entries, MUST NOT spawn grok, MUST NOT check a version, MUST NOT install the plugin itself (the separate automatic install below follows detection), MUST NOT write anything on the server, and MUST NOT delay terminal or explorer startup. When that PATH lookup finds no grok, detection MUST fall back to the remote user's install locations `$HOME/.grok/bin/grok`, `$HOME/.local/bin/grok` and `$HOME/.cargo/bin/grok`, in that order, accepting the first one that is an executable regular file, because Grok's installer exposes `~/.grok/bin` only through interactive shell startup files that a non-interactive remote command never reads. The fallback MUST be metadata-only with the same guarantees as the PATH lookup, a grok found on PATH MUST always win over any install location, and a missing, non-executable or non-regular candidate MUST be skipped without failing detection. Whichever executable detection finds MUST be the single grok every consumer uses: the `Grok SSH` offer on the launch bar, the `Grok SSH` launch, the automatic plugin install and the capability report of an attached session MUST NOT disagree, so no consumer may report grok missing when detection found it. Choosing `Grok SSH` MUST start the detected remote grok absolute path with the single argument `dashboard` as SSH-01 defines, and typing `grok` in a remote shell MUST remain valid, MUST NOT be replaced, and MUST NOT be given the `dashboard` argument. While remote OpenCode is not connected in the tab, Claude Code is not present in the tab under SSH-11, and the tab's remote target is a living grok process, or the tab's remote shell has at least one open Grok session, the tab MUST use the local Grok Build program label and the official 16px `grok.svg` mark in the leading icon slot, even before any session exists; its tooltip MUST be the status word when sessions exist and MUST omit the workspace path. When that grok is no longer running and the tab has no open Grok sessions, the tab MUST return to the remote shell label and terminal glyph, unless Claude Code is present, in which case SSH-11 owns them. When remote OpenCode is connected, the label, leading icon and dot MUST stay OpenCode's even when Grok sessions exist. When remote OpenCode is not connected and Claude Code is present under SSH-11, the label, leading icon and dot MUST be Claude Code's even when Grok sessions exist.

Made MUST treat the remote `$GROK_HOME/active_sessions.json` (`~/.grok/active_sessions.json` when `GROK_HOME` is unset on the server) as the inventory of sessions that remote Grok still has open, refreshed about once a second by the owning companion. A row belongs to this tab only when its process id is the tab's managed terminal process or a descendant of it, determined by live remote PID ancestry at read time; a stale, exited or foreign pid MUST NOT count. The inventory supplies session id, directory and attachment order and does not supply status. An unreadable or missing file, a truncated or malformed row, more than one matching interpretation of a malformed row, or a row outside this tab MUST NOT move the explorer or change tab presentation, and ingestion MUST stay bounded. This inventory tier requires no grok-made plugin and no Grok-home write.

Hook ingestion requires a grok-made plugin equal to or newer than the shipped one installed in the remote Grok home: when such a plugin is present, whether the SSH-10 automatic install put it there or the user installed it themselves (in which case Made performs no Grok-home write), Made MUST ingest the remote `$GROK_HOME/made-grok-status.jsonl` lines appended after the current attachment starts, applying the same event semantics as the local contract: session start and prompt submission move the explorer without waiting for the next inventory refresh, a session start shows idle, a prompt submission shows working, questions and permission requests show attention, finished stops and idles show idle, failures show attention, cancellations show idle, session end removes that session's status, and of parallel sessions the tab's one dot shows the most urgent status. Hook data is server-global, so Made MUST apply an event only to a tab whose process ancestry owns that session, and MUST NOT leak sessions, dots or explorer moves between tabs on the same server.

Remote explorer follow MUST behave identically to the local Grok contract: the newest attachment for this tab moves the explorer to that session's directory, a prompt in an older session keeps the explorer there instead of being stolen back, focusing an already-open session without a new attach or prompt MUST NOT move the explorer, and when no Grok session remains open for the tab and no OpenCode, Claude Code, or Antigravity CLI source applies the explorer MUST return to the remote shell-cwd fallback. Remote OpenCode keeps precedence: a connected remote OpenCode session, or its usable sessionless view directory under SSH-06, MUST keep the root and dots. A live owned remote Claude Code session directory, or its agent-view selection, under SSH-11 and a live owned remote Antigravity CLI session directory under SSH-14 MUST also keep the root over Grok, and a usable Grok directory reported while either holds the root MUST be retained until they exit. An open Grok session MUST win over the remote shell cwd only while OpenCode is not connected and the tab has no live owned remote Claude Code session. Every Grok-reported directory MUST be validated against the owning remote authority like any SSH-02 report and MUST NOT be canonicalized, opened or resolved against the host filesystem. Repeated A→B→C switches between Grok sessions, Claude Code sessions, OpenCode sessions and shell directories MUST land on the correct root each time.

Open/close lifecycle MUST be honest: a session appears when it first becomes owned, disappears when its process is gone or its session end is reported, and disconnect or exit clears that tab's stale Grok activity and dots before restoring the presentation above. On reconnect the client MUST discard previous-epoch Grok state and apply a fresh snapshot; events and snapshots from a previous attachment, stale revisions, or identities that do not match the owning tab MUST be discarded, and late or duplicated events MUST NOT double-apply. Corrupt, truncated or oversized ingestion MUST fail bounded and honest without breaking the terminal or filesystem.

Remote Grok activity has exactly two honest capability tiers. Made's own Grok-home write, running the official installer, is automatic: it has no approval card, prompt, setting or per-server/version choice, any previously recorded per-server Grok install approval has no effect, and it is not a precondition for reading hook state that an already-installed plugin supplies. When no grok-made equal to or newer than the shipped one is installed in the remote Grok home, which is the case before the automatic install has completed, when the automatic install failed, or when only an older copy is installed, Made MUST keep the inventory tier: owned session inventory, cwd follow, open/close lifecycle and running indication continue, while hook-driven activity/status dots and prompt-event timing are unavailable; sessions seen only in the inventory MUST show idle, and diagnostics MUST say visibly and honestly that session-status hooks are unavailable and why, without degrading the terminal or filesystem. Made MUST automatically run the official `grok plugin install <staged-plugin> --trust` with the grok executable that detection found, without any prompt or approval, as soon as both of these hold for a server: the companion of the server's current version has been staged under the SSH-06 staging consent, or an existing matching companion has been verified and reused under SSH-06, so that the shipped `plugins/grok-made` package in the private remote version directory has been verified by hash under the SSH-06 staging rules; and remote grok detection under this requirement found grok. Neither condition alone suffices: with no staged or verified companion, including after a refused or cancelled staging consent, which writes nothing as SSH-06 defines, and with a same-version mismatch that still awaits the SSH-06 `Update companion` approval, Made MUST NOT run the installer, and with no detected grok there is nothing to install into. The staged package MUST contain the native session-status hook built for the server's own target, the same Linux glibc or macOS operating system and CPU architecture as the companion staged for that server, with the executable mode SSH-06 requires, so the installed hook runs there with no interpreter or runtime prerequisite. The install MUST run on background work and MUST NOT block, delay or gate terminal or explorer startup, the `Grok SSH` offer or launch, typing `grok` in a remote shell, SSH-06 companion readiness or any remote browse operation, and Grok started before the install completes MUST still start and use the inventory tier. A pre-existing or user-self-installed grok-made equal to or newer than the shipped one MAY supply full hook activity, and because Made then performs no Grok-home write, the installer MUST NOT run. That action MUST be bounded and idempotent per server and version: an installed grok-made version equal to or newer than the shipped one MUST skip the command, a missing or older install MUST run it once, and a newer installed copy MUST be left in place; a failed install MUST NOT be retried in a loop, and only a later explicit attach or companion verification MAY run it again under the same rule. Made MUST NOT run the installer outside this trigger, MUST NOT hand-edit the user's Grok `config.toml` or any other Grok-home file, MUST NOT redirect or set `GROK_HOME` for the remote user, and MUST NOT pass OpenCode's plugin environment to Grok. The installer persistently installs and enables the plugin in the remote user's existing Grok home so existing settings, sessions and authentication remain visible; because plugin hooks attach when Grok starts, they apply only to Grok sessions started after the install, and Made MUST disclose that limit in the revealed diagnostics of the remote Grok Build row. The presence or absence of python3 or any other interpreter on the server MUST NOT gate the hook tier or the install, and MUST NOT be reported as a failure reason; uninstall remains the user's own `grok plugin uninstall grok-made --confirm` and Made MUST NOT run it. A failed install MUST still let the user start and use Grok with the inventory tier whenever no grok-made equal to or newer than the shipped one is otherwise installed, MUST be reported as an honest degraded reason, and MUST leave the terminal and inventory follow usable; a refused SSH-06 staging consent leaves no companion and therefore no install, with no Made write on the server.

Revealed About diagnostics MUST show the same single Grok Build row treatment for a remote workspace, driven by that tab's remote detection, automatic install and running state rather than the host's, using the realized Grok wording for shared states, including the installing, hooks unavailable and ready states, and a bounded honest reason for remote-only states such as inventory-only mode or a failed or absent install, where a failed install names its bounded machine reason (for example the installer's own failure label or that the install needed interactive authentication) and never raw failure text; the installing and ready rows begin with the shared Grok sentence and end with the disclosure that hooks apply only to Grok sessions started after the install; this row MUST be the only place the install outcome is reported, with no separate approval, progress or result card; the row MUST stay hidden until diagnostics are revealed and out of routine chrome, and copied diagnostics MUST include it.

#### Scenario: Remote Grok detection, direct launch and sessionless branding

- Given server A with grok detected on its remote PATH and no session open, and server B without grok
- When the user opens the remote launch choices and chooses `Grok SSH` on A
- Then only A offers the row, the launch starts A's grok executable with the single argument `dashboard` directly in a new tab bound to A and its selected remote directory with no shell first or separate picker, the current tab keeps running, no plugin configuration is injected, the tab is branded `Grok Build` with the official mark before any session exists, and a manual `grok` typed in A's remote shell is not given that argument

#### Scenario: Grok installed only in the user's install location

- Given server A has grok only at `$HOME/.grok/bin/grok`, which its non-interactive remote PATH does not include, and no grok on that PATH, and server B has no grok in any detected location
- When the user selects A on the Open workspace screen, tests the connection, and chooses `Grok SSH`, and the companion is staged or reused so the automatic plugin install runs, then attaches a session
- Then A's launch bar offers `Grok SSH` and B's does not, the launch starts that `$HOME/.grok/bin/grok` binary with the single argument `dashboard`, the automatic install runs with the same binary, the attached session's capability report shows grok present, detection never spawns grok and writes nothing on the server, and claude detection on A is unaffected

#### Scenario: PATH wins and install locations are tried in order

- Given a server with grok both on its remote PATH and at `$HOME/.grok/bin/grok`, a second server with non-executable or non-regular candidates at `$HOME/.grok/bin/grok` and an executable grok at `$HOME/.local/bin/grok`, and a third server with grok only at `$HOME/.cargo/bin/grok`
- When detection runs on each server
- Then the first server uses its PATH grok, the second skips the unusable candidate and uses the `$HOME/.local/bin/grok` binary, the third uses the `$HOME/.cargo/bin/grok` binary, and no grok is spawned or written on any of them

#### Scenario: Inventory-only follow before the plugin is installed

- Given a remote tab whose server has no grok-made equal to or newer than the shipped one installed, because the automatic install is still running, failed or was not reached, with unreadable-inventory, foreign-pid-row and malformed-row variants available
- When sessions start and end for this tab's process tree and the once-a-second inventory refresh runs
- Then owned sessions appear and move the explorer to their directories, foreign, stale and malformed rows change nothing, each owned session shows an idle dot, session end removes the dot and the explorer returns to the remote shell cwd, the inventory read itself installs nothing and asks for nothing, and the terminal and filesystem remain usable

#### Scenario: Automatic install enables hook activity

- Given a supported server with grok present, no python3 or other interpreter installed or on its PATH, no grok-made installed, and a companion of the current version that was just staged under the SSH-06 staging consent
- When Made verifies the staged `plugins/grok-made` hashes, automatically runs the official `grok plugin install <staged-plugin> --trust` with the detected grok executable on background work, and the user starts a new Grok session and submits a prompt
- Then no Grok-specific approval card or prompt ever appears, the install runs exactly once for that version without editing `config.toml`, the new session moves the explorer without waiting for the inventory refresh, its dot shows working and then attention on a question, hooks apply only to sessions started after the install and that limit is disclosed in the revealed diagnostics, and the dots match the local Grok Build treatment

#### Scenario: Reused matching companion triggers the install

- Given a server with grok present and no grok-made installed whose matching companion was staged earlier, plus a same-version mismatch variant awaiting the SSH-06 `Update companion` approval
- When the user connects and opens a remote workspace tab and, in the mismatch variant, first refuses and later approves the update
- Then the matching companion is verified and reused without rewriting and the install runs automatically once with no approval of any kind, the mismatch variant runs no install and writes nothing while the update is unapproved, and after the approved update is swapped and verified the install runs automatically once under the same rule

#### Scenario: Staging consent refused means no companion and no install

- Given a server with grok detected, no staged companion and no grok-made installed
- When the user refuses or cancels the SSH-06 companion staging consent
- Then no app-owned remote file is written, no companion and no `plugins/grok-made` package exist on the server, the Grok install command never runs, no Grok-home byte changes, the attempt fails clearly and stays retryable as SSH-06 defines, and no Grok-specific prompt appears

#### Scenario: Automatic install never blocks and reports through diagnostics

- Given one server whose install takes several seconds, and one where the install command fails
- When the tab attaches and the user keeps using the terminal and explorer, chooses `Grok SSH` and types `grok` in a shell before the install ends, then reveals About diagnostics
- Then the terminal, explorer and both Grok launches never wait on the install, a Grok session started before completion starts normally with inventory-tier follow and no hook dots, the Grok row begins with `Installing the Grok Build plugin.` while the install runs and then with `Grok Build session follow is ready.` once the install succeeded and Grok is running, each followed by the disclosure that hooks apply only to Grok sessions started after the install, on the failing server it states that session-status hooks are unavailable because the install failed and ends with the bounded honest reason, the failure is not retried in a loop and never claims hook readiness, and a Grok session started after a successful install produces hook dots

#### Scenario: Staged hook matches each server's target

- Given one Linux glibc aarch64 server and one macOS arm64 server, both supported, with grok present and the companion staged
- When Made stages the shipped package on each and runs the automatic install
- Then each staged and installed grok-made carries the hook built for that server's operating system and architecture, verified by hash and executable mode under SSH-06, and a new Grok session on each server produces hook lines that drive working and attention dots

#### Scenario: Install idempotence and failure keep honest tiers

- Given one server whose installed grok-made equals the shipped version, one with a newer installed copy, and one where the install command fails
- When the companion is staged or reused and detection finds grok on each
- Then equal and newer installs skip the command and stay in place, the failed server records an honest degraded reason, none of them hand-edits Grok configuration or redirects `GROK_HOME`, every variant still lets Grok start with the inventory tier or full hook activity as the installed version allows, and no variant retries in a loop or claims hook readiness it does not have

#### Scenario: OpenCode precedence and Grok tab presentation

- Given a remote tab with a connected remote OpenCode session and two open Grok sessions, and a second remote tab whose OpenCode exited while two Grok sessions remain
- When Grok events and session changes arrive on both tabs
- Then the OpenCode tab keeps the OpenCode program label, icon, dots and root, the other tab shows the Grok Build program label, official mark and Grok dots, each Grok session's directory wins over the shell cwd only in its own tab, and no session, dot or root crosses between the tabs

#### Scenario: Two tabs on one server do not leak Grok sessions

- Given two remote tabs on one server, each with its own Grok session, and the server-global hook log receiving events for both
- When events for both sessions are appended and one tab disconnects
- Then each tab applies only events owned by its own process ancestry, including identical session identifiers disambiguated by ancestry, the disconnected tab clears its stale activity and presentation without touching the other tab, and the surviving tab keeps its own root, dots and terminal

#### Scenario: Disconnect, reconnect and stale Grok state

- Given a remote Grok tab following session B when the SSH transport drops, with hook events appended during the outage
- When the tab reconnects before lease expiry and receives a fresh snapshot
- Then the tab discards pre-disconnect activity and dots, discards events and revisions from the previous attachment, applies the fresh snapshot only after identity and revision checks pass, does not move the explorer for corrupt or truncated ingestion, and preserves terminal continuity under SSH-07

#### Scenario: Remote Grok diagnostics stay honest and hidden until revealed

- Given remote workspaces in the inventory-only, installing, ready, not-running and install-failed states
- When the user reveals About diagnostics and copies the report
- Then exactly one Grok Build row per workspace appears beside the OpenCode pill driven by that tab's remote state, inventory-only and failure states state the honest reason instead of claiming readiness, no state mentions python3, the row stays out of header/tab/explorer/terminal chrome, and the copied report includes the Grok and OpenCode sentences

### Requirement: Remote Claude Code launch and status (SSH-11)

Remote Claude Code support MUST mirror the local Claude Code contract of `specs/claude-code-session-follow.md` for these flows: `Claude Code presence`, `Claude Code launch`, `Program status protocol in the terminal`, the session-only plugin and its `Claude Code session events`, `Claude Code session ownership and liveness`, `Claude Code explorer follow and precedence` including `/cd` follow through `claude agents --json`, `Claude Code agent-view session follow`, `Claude Code tab presentation` including the hook-derived session title and status fallback, `Claude Code channel fallback`, the `Claude Code diagnostics row` and `Claude Code privacy and observation boundary`. In that mirror, "local tab" means the remote tab, the tab's terminal process is the remote managed terminal process that SSH-07's supervisor owns, process ancestry, liveness and the listing are evaluated on the owning server, and every directory is a remote path of that server; the deltas below take precedence over the local wording. Remote claude detection MUST be the same bounded metadata-only remote PATH lookup as SSH-01: it MUST ignore empty and relative PATH entries, MUST NOT spawn claude, MUST NOT check a version, MUST NOT install or load a plugin, and MUST NOT delay terminal or explorer startup.

Choosing `Claude Code SSH` MUST start the detected remote claude absolute path with no arguments directly as a new tab bound to that server and its selected remote directory, with no shell first and no separate folder picker, while the current tab keeps running; that launch MUST NOT receive OpenCode's plugin environment and MUST NOT add any command-line argument; a session opened under SSH-12 starts the same way with only its resume arguments and in its own folder. An out-of-date companion that cannot start Claude Code MUST yield the existing update-required state from SSH-06, never a shell fallback. Typing `claude` in a supported remote shell MUST remain valid and MUST NOT be replaced by the menu.

The shipped Claude Code plugin package, with its native session-event hook built for the server's own target (the same Linux glibc or macOS operating system and CPU architecture as the companion staged for that server) and the executable mode SSH-06 requires, MUST be staged and verified as part of the SSH-06 companion artifact set in the private remote version directory, so that the hook runs on the server with no interpreter, language runtime or separately installed package. The staging of the Claude Code package MUST be authorized by the existing SSH-06 per-server/version companion staging consent and needs no separate Claude Code consent; a refused staging consent writes no app-owned remote file, exactly as SSH-06 defines. On the server, Made MUST add the staged plugin's directory to `CLAUDE_CODE_PLUGIN_DIRS` and bind that tab's private remote spool in the environment of every `Claude Code SSH` launch and of every supported remote shell tab, so that `claude` typed in a remote shell loads the plugin as locally typed `claude` does. The variable MUST be composed on the server from the remote user's own value with the local rules: every existing entry kept in its original order, Made's entry added once and not again when already present, and no user entry overwritten, reordered or dropped. The host's value of `CLAUDE_CODE_PLUGIN_DIRS`, the host plugin path and the host spool path MUST NOT be sent to the server. Directly launched remote OpenCode and Grok tabs MUST NOT receive the Claude Code entry or spool binding, and the Grok launch still injects no plugin configuration. When the staged package is missing or unreadable for a tab, including a tab attached to a supervisor started from artifacts that predate the package, Made MUST still start the shell and Claude Code, MUST NOT add an entry that points to it, MUST NOT restart or replace the running supervisor, and MUST record that Claude Code session-status hooks are unavailable for that tab. Made MUST NOT run `claude plugin install` or any `claude` subcommand on the server other than the `claude agents --json` listing below, and Claude Code started on the server outside a Made tab MUST be unaffected. Claude Code parity MUST NOT write anything on the server outside app-owned remote storage: Made MUST NOT create, edit, delete or read any file of the remote user's Claude Code configuration or state, including everything under `~/.claude/**` (the reads of the SSH-12 session list excepted), and SSH-10's automatic Grok install plus SSH-14's automatic Antigravity CLI install remain the only writes outside app-owned storage.

The hook MUST append records to the tab's remote spool with exactly the fields, status derivation, title sanitization, 4 KiB record bound, 1 MiB spool bound and never-block, always-succeed behavior of `Claude Code session events`. Each remote spool MUST be in private app-owned remote storage, never in the workspace or in the remote user's Claude Code home, with directory mode 0700 and file mode 0600, created without following symlinks. The spool MUST be per-session runtime state owned by that tab's supervisor, removed by that supervisor when SSH-07 owned-session teardown ends the tab's managed terminal session and on detached-lease expiry (a Claude Code session ending does not remove it), and swept at helper start only when its owning supervisor is no longer running, leaving every live supervisor's spool intact; while the server is unreachable no removal MUST be claimed. The server side MUST apply only records appended after the tab's managed session started, MUST ignore malformed, truncated or oversized records without moving the explorer or changing presentation, and MUST NOT apply a spool owned by another tab, another Made client, or an earlier managed session.

Ownership and liveness MUST be determined on the server from live remote process ancestry: a session belongs to the tab only when the Claude Code process that ran its hook is that tab's managed terminal process or a descendant of it within 32 parent hops at ingestion; records from a process outside the tab, already exited at first ingestion or unresolvable MUST be ignored, which includes Claude Code started inside a tmux server or another process outside the tab's managed process tree that inherited the tab's environment. Owned processes MUST be checked for exit about once a second, each live owned process MUST have at most one current session, and separate processes MUST remain separate sessions. Hook data from different tabs on the same server, and from different Made clients attached to the same server user, MUST NOT cross tabs.

Only owned-session state MUST cross the SSH transport to the client: session identity, session directory, derived status, the sanitized session title, the recency needed to choose among sessions, and the listing-derived directory and agent-view selection results, scoped to the owning tab, connection epoch and root generation. Prompt text, the protocol `msg` field, notification message text, tool names, inputs and outputs, transcript paths or contents, environment values and any listing field other than `pid`, `cwd`, `kind` and `name` MUST NOT be stored, logged or relayed by the server side and MUST NOT be stored, logged, displayed or copied by the client; the session list of SSH-12 is a separate reading with its own limits and changes nothing here. The client MUST reject relayed state for another tab, a previous epoch or a stale revision, MUST NOT double-apply late or duplicated state, and corrupt, truncated or oversized relay data MUST fail bounded without breaking the terminal or filesystem.

Remote explorer follow MUST apply the local hook-record and listing semantics, including trigger bursts, counted listings, at most one move per trigger from the owning tab, the about 5-second listing age limit and the agent-view selection by the tab's own sanitized and normalized remote terminal title. The listing MUST run on the owning server with the remote claude absolute path found by that server's detection and exactly the arguments `agents --json`, directly without a shell, with standard input closed, as the leader of its own process group, never in parallel with its previous run, killed with its process group after about 2 seconds or when every tab it serves, or the helper, is torn down, and only on the local trigger set observed for the remote tab: the tab starts owning a live session, the user submits input to that tab (Enter or Return, or pasted text containing a newline), or the tab's terminal title, as seen while a Claude Code protocol status is live in that tab, changes. The client MUST detect these triggers for its remote tab, checking input only for a submitted line, and MUST send the server a bounded trigger that carries no input bytes and no title text; one listing worker per server user MUST serve every remote tab of that client on that server, so runs for those tabs never run in parallel and one run serves them all. No listing MUST run while no trigger is pending, an idle live session MUST run none, and when claude was not detected on that server no listing runs and hook-driven follow continues. Any listing failure MUST change nothing. The published listing result kept in private app-owned remote storage MUST be removed when the last supervisor of that server user that can run the listing ends, and swept at helper start when no such supervisor is running. Every reported or listed directory MUST be validated against the owning remote authority like any SSH-02 report and MUST NOT be canonicalized, opened or resolved against the host filesystem; a relative, missing or unreadable directory MUST NOT move the explorer. Under the SSH-09 controlled profile, hook-driven moves and `/cd` follow after Enter MUST appear within the SSH-09 two-second budget instead of the local about 250 ms and about one second.

Remote explorer root precedence MUST be: a connected remote OpenCode session directory or its usable sessionless view directory under SSH-06, then the agent-view selection or the live owned remote Claude Code session directory, then live owned remote Antigravity CLI sessions under SSH-14, then open remote Grok sessions under SSH-10, then the latest validated remote shell cwd, then the remote launch directory. A Claude Code directory reported while remote OpenCode holds the root MUST be retained for when OpenCode releases it, a usable Grok directory reported while Claude Code holds the root MUST be retained for when Claude Code exits, and with more than one live owned session the most recently started, prompted or moved session wins. Claude Code presence known only from the status protocol, without a live owned session, MUST NOT move or hold the root. Remote tab presentation MUST be: while remote OpenCode is connected or its directly launched process is alive, OpenCode's label, icon and dots under SSH-06; otherwise, while Claude Code is present, the Claude Code program label, the Claude Code mark, exactly one status dot as `Claude Code tab presentation` defines it (a session the server finds running under another owned session counts with that session's lineage) or exactly one protocol dot, the local status precedence (protocol, then hook-derived, then idle), the local tooltip title rule (the tab's own remote terminal title while a protocol status is live, then the latest owned hook session title, then `Claude Code`) and accessible name, with Grok Build presentation yielding to it; otherwise SSH-10's Grok Build presentation; otherwise the remote shell label and terminal glyph. Every remote tab MUST also carry the SSH host badge, the `SSH: <server display name> (<[user@]host[:port]>)` first tooltip line and the `on SSH host <server display name>` accessible-name part defined by `Brand and Workspace Tabs` in `specs/made-ui-ux.md`. The tooltip MUST otherwise omit the workspace path, the server identity MUST remain inspectable under SSH-09, and the OS window title MUST stay `Made`. Repeated switches between OpenCode, Claude Code, Grok sessions and shell directories MUST land on the correct root each time.

Disconnect MUST clear that tab's remote Claude Code protocol status, dots, title and session-driven root before the SSH-07 stale presentation applies. Remote Claude Code and its hooks keep running under SSH-07, and the server side MUST keep that tab's owned-session state while its managed session lives. After reattach, the client MUST discard previous-epoch Claude Code state, MUST apply a fresh snapshot of the tab's live owned sessions, their current directories and hook-derived status only after identity and revision checks pass, MUST wait for a fresh emission rather than replay earlier protocol status, and MUST NOT replay individual records written during the outage. Lease expiry or supervisor loss MUST end the tab's sessions without a successful-reattach claim, under SSH-07.

Revealed About diagnostics MUST show the single Claude Code row for a remote workspace with the local states, pills and sentences of `Claude Code diagnostics row`, driven by that tab's remote detection, staged-package state, presence, live owned sessions and observed protocol status rather than the host's: `Checking for Claude Code.` and `Claude Code is not on PATH.` from remote detection, `Claude Code is not running.`, `Claude Code is starting.`, `Claude Code session-status hooks are unavailable.` when the staged package is unavailable for that tab or no live owned session arrived within the grace period, `Waiting for Claude Code status; it appears after the next interaction.` with the inactive pill when the tab attached or re-attached to a Claude Code session that was already live before the attach (the attach-time owned-session snapshot already holds a live owned session) and no status emission has been observed since, ending as soon as one is observed, or when the first hook-derived status change (a non-nested session that starts or whose activity changes) after the attach is at least the grace period old without one, `Claude Code status protocol is unavailable.`, and the ready pill with `Claude Code session follow is ready.` when a live owned session exists and the status protocol is observed. The waiting state is remote-only, MUST NOT cache or replay a status on the server or the client, and MUST NOT apply to a Claude Code that started after the attach. The former remote sentence `Claude Code session-status hooks are unavailable over SSH.` is retired and MUST NOT be shown; a bounded remote-only reason, such as a tab on an older supervisor, MAY appear only in the sectioned diagnostics detail, not in the row sentence. No state mentions python3 or another interpreter, the row MUST stay hidden until diagnostics are revealed and out of routine chrome, and copied diagnostics MUST include it.

#### Scenario: Claude Code SSH row and direct launch load the staged plugin

- Given server A has claude on its remote PATH and a verified staged companion set including the Claude Code package, server B does not have claude, both supported and reachable, and A's remote user has no `CLAUDE_CODE_PLUGIN_DIRS`
- When the user opens each server's remote launch choices and chooses `Claude Code SSH` on A
- Then only A offers `Claude Code SSH`, A's detected claude starts with no arguments directly in a new tab bound to A and its selected remote directory with no shell first or separate picker while the current tab keeps running, that Claude Code loads the server-staged plugin for that session only with a spool bound to that tab, no host path or host variable value is sent, and B's choices omit Claude Code without affecting its terminal

#### Scenario: Shell-typed remote claude and existing plugin directories

- Given a supported remote shell tab on a server whose remote user's `CLAUDE_CODE_PLUGIN_DIRS` already holds two user entries
- When the user types `claude` in that remote shell
- Then Claude Code starts normally, the variable holds the two user entries in their original order plus Made's single server-staged entry, both the user's plugins and Made's plugin load, and no file of the remote user's Claude Code configuration changes

#### Scenario: Remote hook follow and hook-derived status without the protocol

- Given a remote Claude Code session with Made's staged plugin loaded and the status protocol unavailable, for example with `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1`
- When its session starts in another remote directory, the user submits a prompt, Claude Code requests a permission, the turn stops, and the user renames the session and submits a prompt
- Then the explorer moves to the session's remote directory within the SSH-09 budget, the single dot is idle, busy, attention and idle in turn, the tooltip begins with the renamed title, and the explorer, dots and title of no other tab change

#### Scenario: Remote `/cd` follow through the server listing

- Given a remote tab following a live owned Claude Code session on a server where claude was detected
- When the user types `/cd` to another readable remote directory, presses Enter and submits no prompt
- Then the listing runs on that server, the explorer switches to that remote directory within the SSH-09 budget, the next hook record carrying the same directory leaves it there, and an idle session with no trigger runs no listing

#### Scenario: Remote agent-view session follow

- Given a remote tab with a live owned session, a live protocol status, and a server listing with exactly one background entry named `Spec task` in a remote directory
- When the user opens that session from Claude Code's agent view and the remote terminal title becomes `✳ Spec task`, and later the title changes to `✳ Claude Code`
- Then the explorer follows the background entry's remote directory while the title is unchanged and returns to the owned session's directory after the title change, and duplicate names, no live protocol status or no live owned session select nothing

#### Scenario: Remote precedence matches local precedence

- Given a remote tab with open Grok sessions under SSH-10, and a second remote tab with remote OpenCode connected
- When the user starts Claude Code in each tab and later exits it in the first
- Then the first tab shows `Claude Code`, its mark and only Claude Code dots with the root on the Claude Code session directory while it is present, then returns to `Grok Build`, the Grok mark, Grok dots and the Grok session's directory, and the second tab keeps OpenCode's label, icon, dots and root throughout and moves to the Claude Code session directory if OpenCode disconnects while that session is live

#### Scenario: Foreign, tmux and other-tab processes are not claimed

- Given two remote tabs on one server, a Claude Code started inside a tmux server launched from the first tab's shell, and a Claude Code in a separate SSH login of the same server user with a copied spool binding
- When each Claude Code fires hook events
- Then each tab applies only sessions owned by its own managed process ancestry, the tmux and foreign sessions are claimed by no tab, and no label, dot, title or explorer root crosses between the tabs

#### Scenario: Remote disconnect and reconnect

- Given a remote tab following Claude Code session B with a busy dot when the SSH transport drops, while the remote Claude Code keeps running and its hooks report a prompt and a shell-command `cd` directory change during the outage
- When the tab reconnects before lease expiry
- Then the disconnect clears the Claude Code status, dots, title and session-driven root, no stale dot or previous-epoch state is applied after reconnect, the fresh snapshot after the completing resnapshot frame restores the session's current directory and hook-derived status, protocol status waits for a fresh emission, no outage record is replayed individually, and the same PTY session is preserved

#### Scenario: Out-of-date companion and older supervisor

- Given a server whose staged companion predates the Claude Code package, and separately a tab still attached to a supervisor of an older Made version (a same-version supervisor started from older artifacts is an accepted residual, relying on every release being strictly newer than the last, which the tag-driven release enforces; see the proposal decision index)
- When the user chooses `Claude Code SSH` on the first server, and types `claude` in the older tab's shell
- Then the first shows the existing SSH-06 update-required state without starting a shell or other program and writes nothing for Claude Code before an approved update, any approved update follows the SSH-06 staging rules, and the older tab keeps running unchanged with Claude Code started without a Made plugin entry and its diagnostics row reporting session-status hooks unavailable

#### Scenario: Staging consent declined

- Given a server with claude on its remote PATH and no staged companion
- When the user refuses the SSH-06 companion staging consent, which covers the Claude Code package
- Then no app-owned remote file is written, the attempt fails clearly and stays retryable as SSH-06 defines, and no Claude Code plugin, spool or hook exists on the server

#### Scenario: Remote hooks disabled keep protocol status only

- Given remote claude 2.1.295 or later started with `--bare` in a supported remote shell tab outside tmux
- When Claude Code sends the capability probe, emits `working`, `blocked` and `done`, sets its window title, and later exits
- Then Made answers the probe through that remote terminal, the tab shows `Claude Code`, the Claude Code mark and one dot that is busy, attention and idle in turn, the tooltip starts with the sanitized remote title, the explorer stays on the remote root chosen without Claude Code, the diagnostics row reports session-status hooks unavailable, no other tab changes, and after exit the tab returns to the remote shell label and terminal glyph

#### Scenario: Claude missing or undetected on the server

- Given server A without claude, and server B where the bounded detection did not find claude but the user's interactive remote shell PATH starts a claude
- When the user opens launch choices and works in remote shells on both
- Then neither offers `Claude Code SSH`, A's diagnostics row says `Claude Code is not on PATH.`, B's shell-typed Claude Code still loads the staged plugin and follows hook records, no listing runs on B, and no terminal or explorer behavior breaks on either

#### Scenario: Remote listing failures change nothing

- Given a remote tab following a live owned session, and a server listing that exits non-zero, times out, prints malformed output or has no entry for the session's pid
- When hook records with new remote directories arrive
- Then the explorer follows the hook records exactly as without the listing and no listing failure moves the explorer or changes presentation

#### Scenario: Remote directories are validated on the server

- Given a remote session whose hook records or listing report a relative path, a missing remote directory, an unreadable remote directory, and a path that exists only on the host
- When the reports are ingested
- Then none moves the explorer, nothing is opened or resolved on the host, and nothing in the report is executed

#### Scenario: Remote privacy markers never retained or relayed

- Given remote Claude Code sessions whose prompts, permission notifications, protocol `msg` fields and tool data contain unique marker strings
- When every remote spool, relay frame, server-side log, client log, diagnostics row and copied diagnostics report is searched
- Then no marker string is found, and the remote user's Claude Code configuration and state files are byte-for-byte unchanged and were not read by Made

#### Scenario: Staged hook matches each server's target

- Given one Linux glibc aarch64 server and one macOS arm64 server, both supported, with no python3 or other interpreter on PATH
- When Made stages the companion set on each and a remote Claude Code session starts there
- Then each staged Claude Code package carries the hook built for that server's operating system and architecture, verified by hash and executable mode under SSH-06, and the hook writes owned records that move the explorer and drive the dot

#### Scenario: Remote Claude Code diagnostics

- Given remote workspaces where claude is undetected, not running, started less than about 10 seconds ago with no live owned session, running with `--bare` for longer than the grace period, running with a live owned session and no session-level emission for longer than the grace period, and running with a live owned session and observed emissions
- When the user reveals About diagnostics and copies the report
- Then each row is driven by that tab's remote state with `Claude Code is not on PATH.`, `Claude Code is not running.`, `Claude Code is starting.`, `Claude Code session-status hooks are unavailable.`, `Claude Code status protocol is unavailable.` and the ready pill with `Claude Code session follow is ready.` respectively, no row mentions an interpreter, the rows stay out of routine chrome, and the copied report includes them

#### Scenario: Remote Claude Code login opens only after confirmation

- Given a `Claude Code SSH` tab, or claude typed in a remote shell, that starts a login and runs `$BROWSER` with its sign-in URL
- When the request reaches the attached client
- Then the tab shows the URL card `from <server>` with the host emphasized, the host browser opens that URL only when the user chooses Open, Copy places the URL on the host clipboard, and when the client is detached the helper fails so claude prints the URL in the terminal instead

### Requirement: Remote Open workspace browsing and Git parity (SSH-12)

When the user selects an SSH host on the Open workspace screen, Made MUST connect to that server under the SSH-01 authentication and host-trust rules: an unknown host MUST show the OpenSSH fingerprint and require explicit approval, a changed trusted key MUST be refused, interactive prompts MUST work, and cancelling MUST stop only that attempt while the screen, Local and every tab stay usable. Browsing MUST use the server's companion helper under the existing SSH-06 per-server/version staging consent; when consent is needed it MUST be requested with the existing consent flow, and refusal MUST write nothing and show an actionable non-blocking reason in the screen's notice line while the host stays listed and selectable. Every connection, consent, staging, browse-open and browse-operation failure MUST be shown in that notice line as `Open Workspace Screen` defines.

Remote browsing MUST be an explicit grant scoped to one screen instance and one server user, separate from every tab's root grant. It MUST permit only: listing a directory's entries with their kinds (the screen shows folders) under the 1000-entry cap, checking that an absolute path is an existing readable directory for the address bar and for launch, and the existing read-only Git operations (top level, branch, git and common directory, worktree list, commit id and subject, status) for the launch target and for the worktree paths the repository reports, each hardened as `Hardened read-only git reads` requires, with at most one git read of the grant in flight at a time. It MUST also permit deleting one linked worktree the user confirmed, as `Open Workspace Git Indicator and Worktrees` defines, and, for `Open Workspace New Worktree`, reading the branch list of the launch target's repository with the hardened branch-list read and creating one worktree the user asked for, at the path the server derives, with at most one such write of the grant in flight. It MUST also permit reading the session list of the integrated programs detected on that server, for that server user, by the companion on the server and within `Session list reading boundary` of the UI spec, with at most one such read of the grant in flight, and checking, before a session is opened, that its folder is a readable directory and its program is present, without starting it. It MUST also permit deleting one listed session the user confirmed, by its program and identifier only, on the server and as `Open Workspace Session Deletion` of the UI spec defines, with at most one such deletion of the grant in flight and without holding up other requests. It MUST also permit asking the sources of `Active session sources` of the UI spec what is active, with at most one such request per program of the grant in flight and without holding up other requests, stopping the session of such a deletion as `Active session deletion` defines, and opening a tab attached to an active session after the folder and program check above. Except for that reading, whose only result is the list, it MUST NOT read or preview file contents, and, those writes apart, it MUST NOT write anything outside app-owned remote storage, start a terminal session or a TUI, or apply results to any tab. The grant MUST end when the screen closes, another host is selected, or the server record is removed; ending it MUST NOT affect any tab on that server. The session list reply MUST carry only the fields that boundary names plus whether each folder is a readable directory, MUST be limited to 200 sessions with bounded text, and MUST be validated again by the client, including every identifier; the reply about active sessions MUST carry only the fields that `Active session sources` allows, for at most 100 sessions, under the same bounds and checks; the server's clock MUST NOT distort ages by more than the difference the client can correct from the reply. Every path MUST be validated on the remote authority and MUST NOT be canonicalized, opened or resolved against the host filesystem; server-supplied names and paths MUST be displayed sanitized and never executed or used as options. Requests and replies MUST be bounded; malformed, oversized or stale replies (previous host, connection epoch, root or launch target) MUST be discarded without blocking the UI.

Remote Open workspace work MUST be asynchronous and bounded under SSH-09: a slow, stalled or failed server MUST NOT block selecting Local or another host, keyboard navigation, Escape/Close, or input, tab switching and Explorer controls in existing workspaces. The git indicator, Worktrees list, preselection, change pills, missing-worktree handling and read-only rules of the UI spec MUST apply to SSH hosts using metadata read on the remote authority, with no remote write and no worktree management other than that deletion and that creation; missing remote git or a non-repository MUST degrade as locally. A remote launch from the screen MUST bind the new tab to that server and the effective launch path, which MUST be revalidated on the server at launch; a directory that vanished or became unreadable MUST cause a contextual failure with no local execution and no other server substituted.

Opening a listed session of an SSH host MUST follow `Open Workspace Session Resume` of the UI spec: the program detected on that server is started there, in the session's folder, and both the folder and the program are checked on the server before the launch, as that program's SSH launch with only its resume arguments. The new tab MUST have the persistence, reattachment, exit and follow-up shell behavior of that SSH launch; a reattachment MUST NOT start the session again. A companion that lacks the session list or the resume launch MUST yield the existing SSH-06 update-required state in the sessions side, never a launch without the session, and MUST leave browsing and launching as they are.

#### Scenario: Selecting an unknown host requires approval

- Given a saved server never trusted before, then a server whose trusted key changed
- When the user selects each host on the screen
- Then the first shows the OpenSSH fingerprint and connects only after explicit approval, the second is refused with actionable feedback and no browsing, and in both cases Local stays selectable and no tab is affected

#### Scenario: Remote browsing is a bounded listing grant

- Given a connected server whose filesystem has nested folders, a 2000-entry directory, a symlinked directory, names with shell metacharacters and option-like prefixes, and a hostile reply variant
- When the user browses, pastes absolute and relative paths, and the hostile reply arrives
- Then folders list with the 1000-entry cap and truncation notice, paths are validated on the server and never on the host, names display sanitized and nothing is executed, no file content is read or previewed, the hostile reply is rejected within bounded work, and no tab state changes

#### Scenario: Remote git parity

- Given a remote repository root with two linked worktrees and staged, modified, untracked, conflicted and ignored paths
- When the user selects that folder on the SSH host and then each worktree
- Then the git indicator, the Worktrees list with the root first and preselected, and the change pills appear with the same rules as locally, and selecting writes nothing and changes no worktree on the server

#### Scenario: Stalled server does not block the screen

- Given a server that stops answering mid-listing and a busy local workspace
- When the user selects Local, then presses Escape
- Then Local's tree appears immediately, Escape returns to the workspace, the existing tabs keep accepting input, and the stalled grant's late replies are discarded

#### Scenario: Vanished directory at launch

- Given server A selected with an effective launch path that is deleted on the server after it was listed
- When the user activates Terminal
- Then Made reports a contextual failure for that path, starts nothing locally, does not use another server, and the screen stays open for another choice

#### Scenario: Consent refusal on the screen

- Given a server without staged companion artifacts
- When the user selects it and refuses the staging consent
- Then no app-owned remote file is written, the notice line shows an actionable reason in `ERROR` color with an error glyph, the host stays listed, and Local remains usable

#### Scenario: Remote worktree creation

- Given server A selected on its repository root `/srv/app` with local branch `main` and remote-tracking branch `origin/dev`
- When the user opens New worktree, names `feat/x`, chooses `origin/dev` and activates Create
- Then the branch list is read on the server, `/srv/worktrees/app/feat-x` is created on the server with branch `feat/x` at `origin/dev` and no upstream, nothing is written on the host, the Worktrees list is read again on the server with `feat-x` selected, and a stalled reply leaves Local and the other hosts usable

#### Scenario: Remote session list

- Given connected server A with claude, codex and opencode detected and sessions of each, Local with other sessions, and server B not connected
- When the user selects A, then B, then Local
- Then A shows only A's sessions with folders shortened by A's home, read by the companion on A with nothing written there; B shows its connection state and then its own list once connected; Local shows only this computer's sessions; and a late reply of A changes nothing

#### Scenario: Remote session resume and reconnect

- Given a listed Claude Code session of server A in `/srv/app`
- When the user activates it, the connection then drops and is restored, and the user later exits Claude Code
- Then claude starts once on A in `/srv/app` with only `--resume` and the identifier, the tab reattaches to that running program without starting it again, and the exit offers what `Claude Code SSH` offers; nothing runs on the host

#### Scenario: Remote session failures stay contained

- Given in turn a companion without session support, a folder deleted on the server after listing, a stalled session read and a hostile reply with 10,000 sessions, option-like identifiers and escape sequences in titles
- When the user opens the sessions side and activates a row where there is one
- Then the side asks for the update, the launch fails in the notice line with nothing started, the read fails after its limit while folders stay browsable, and the hostile reply is rejected within bounded work
