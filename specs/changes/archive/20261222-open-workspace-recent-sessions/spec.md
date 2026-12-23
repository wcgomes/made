# Change Spec: open-workspace-recent-sessions

This delta adds `Open Workspace Recent Sessions`, `Open Workspace Session Resume`, `Open Workspace Session Deletion` and `Session list reading boundary` to `specs/made-ui-ux.md` and modifies `Open Workspace Screen` and `Open Workspace Launch Bar` there; modifies `Claude Code launch` and `Claude Code privacy and observation boundary` in `specs/claude-code-session-follow.md`, `Catalog-driven new-tab menu` in `specs/grok-session-follow.md`, AIA-07 in `specs/agent-integration-architecture.md`, and SSH-08, SSH-11 and SSH-12 in `specs/ssh-remote-workspaces.md`. Modified requirements are given whole; text not listed in the proposal's scope is verbatim.

## ADDED Requirements

### Requirement: Open Workspace Recent Sessions

The Open workspace screen MUST offer, beside its folder side, a sessions side: one list that merges the recent resumable sessions of every integrated agent program detected on the selected host, newest first by the time of last activity. The list MUST belong to the selected host alone: Local lists this computer's sessions and an SSH host lists that server's, with the same rows, order, states and actions, and sessions of one host MUST NOT be shown under another. Subagent and child sessions, sessions the program marks archived or deleted, and sessions of non-interactive (headless) runs MUST NOT be listed. The list MUST hold at most the 200 most recent sessions of the host; when more exist, a quiet last line MUST say `Showing the 200 most recent sessions`. A session can be deleted as `Open Workspace Session Deletion` defines; Made MUST NOT offer to archive, rename or otherwise change one.

The sessions side MUST NOT be shown while the detection of programs on the selected host has finished and found none: the folder side then takes the whole area in both layouts, with no dividing line and no switch, and no session store is read. Until that detection finishes, and for an SSH host that is not connected, the side stays, so the screen changes at most once, when the answer is known.

In the wide layout (900px and wider) the area below the host bar and the notice line MUST be divided into two equal halves by one `BORDER_HEADER` line: the folder side (toolbar, folder tree, worktree area and launch bar) at the left and the sessions side at the right, each filling the height of that area. In the compact layout the two sides MUST share the area, one shown at a time, chosen by a two-segment switch labeled `Folder` and `Recent sessions`, 24px high and centered in the card's brand row so that it takes no height from the sides, with `Folder` selected when the screen opens; when the row is too narrow the `Open workspace` title MUST give way to the switch; switching MUST NOT lose the folder, worktree, address, filter or list position of either side. The chosen segment MUST be kept while the screen stays open, including across host changes and resizes between layouts.

The sessions side MUST have a header the height of the folder toolbar with the title `Recent sessions`, a filter field with the placeholder `Filter sessions`, and an icon-only `Refresh sessions` action. Each session MUST be one row, 44px high (40px compact), with the inset, radius-6 `BG_HOVER` hover and `BG_SELECTED` selected fills of the folder rows and no border, separator, badge or pill, holding: the 16px mark of the program it came from in a leading slot, centered on the row; the session title on the first line at 13px in `TEXT_SECONDARY` (`TEXT_PRIMARY` when hovered or selected), end-ellipsized; the age right-aligned on the first line in `TEXT_TERTIARY`; and on the second line, at 10.5px in `TEXT_TERTIARY`, the session's folder in monospace, middle-ellipsized, with the home folder of that host shortened to `~`, followed by the branch when one is recorded. The folder MUST shorten before the branch, a branch MUST take at most 40% of the line, and the title, age, folder and branch MUST NOT overlap. The age MUST read `now` under one minute, then `<n>m`, `<n>h` under 24 hours, `<n>d` under 7 days, and otherwise the local month and day, with the year when it is not the current one. The row's tooltip and accessible name MUST give the program name, full title, full folder path, branch and the full local date and time, so neither the program nor any shortened text relies on the image or on color. The branch is the one the program recorded for the session; Made MUST NOT read git for it, and MUST show no placeholder when none is recorded. Ages MUST be computed when a frame is painted and MUST NOT schedule frames of their own.

The title MUST be the name the user gave the session, else the title the program generated, else the short label the program itself would show for it, which can be the start of the first prompt, with that label cut to at most 120 characters, else `Untitled session`. Any title longer than 1,000 characters MUST be cut there, and that is the full title of this requirement. Titles, folders and branches MUST be treated as untrusted text and sanitized as session titles are elsewhere in Made before they are shown.

The filter MUST match, without regard to case, every typed word against the title, folder, branch and program name of the loaded sessions, and MUST update as the user types. Escape in a filter with text MUST clear the text, and in an empty filter MUST leave the field; both keep the screen open.

The states of the list MUST be: `Loading sessions…` while a first read runs; the rows; `No recent sessions` when every read succeeded and found none; `Looking for agents…` while the detection of programs on that host has not finished; `No sessions match “<filter>”`; and, for an SSH host that is not connected, `Connect to this host to see its sessions`, or `Connecting…` while it is connecting; `Sessions need Made's helper on this host` when it is connected but the helper is absent because its staging consent is pending or was refused or its staging failed; and `Update Made's helper on this host to see its sessions` when the helper lacks the session list. The last two MUST leave the consent, failure and update actions where SSH-06 and `Open Workspace Screen` put them. When the sessions of one or more programs cannot be read, the sessions of the others MUST be shown and one quiet line at the bottom of the side MUST name the programs that failed, for example `Could not read sessions from Codex`, with a warning glyph and the reason in its tooltip; when all of them fail that line stands in place of the list. A failed session read MUST be reported only there and MUST NOT use the notice line, block browsing or launching, or be shown as an empty list.

The list MUST be read when the screen opens, when another host is selected, when an SSH host becomes connected or its helper becomes available, when the detection of programs on the host finishes, and when the user activates Refresh. Rows MUST appear together, once every program has answered or its read has reached its time limit, so that rows never move under the pointer; a refresh MUST keep the present rows, selection and scroll position by session until the new ones replace them. Results for a previous host, connection or screen MUST be discarded.

Keyboard: Tab MUST reach the sessions side after the launch bar and before Close, in the order filter, Refresh, list, and then the trash of the selected row that `Open Workspace Session Deletion` shows while the list has the keyboard; in the compact layout the segment switch comes before the host bar and only the shown side is in the Tab order. While the folder side is hidden, no key MUST act on it: tree keys do nothing there and Cmd/Ctrl+Enter launches nothing. The switch MUST be operated with Left/Right and Enter or Space. In the list Up/Down, Home/End and Page Up/Page Down MUST move the selection and keep it in view, and Enter MUST open the selected session; Down in the filter MUST move to the first row. The list follows the deliberate exception of folder rows: selection by fill and text color, with no outline. It MUST scroll with the floating overlay scrollbar of the screen.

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

Activating a session row, with one click or with Enter, MUST open that session: a new tab on the same host whose child is the program the session came from, started directly with no shell first, resuming exactly that session by its identifier, with the session's own folder as launch folder and explorer root. The folder, worktree and host selections of the folder side MUST NOT affect it. No further selection surface MUST be shown, the current tab MUST keep running, and the screen MUST close when the launch starts, as for a launch button. Only one session MUST be opened by one activation, including a double click.

A resume launch MUST be the program's direct launch in everything but its arguments: the same resolved executable, environment contribution, plugin loading, session follow, tab presentation and exit behavior, on Local and on SSH. Its arguments MUST be only the program's documented resume option and the session identifier, each passed as a separate argument and never through a shell. A direct launch argument that opens another view, such as Grok Build's `dashboard`, MUST NOT be added. An identifier that is not 1 to 128 ASCII letters, digits, `-` or `_`, or that starts with `-`, MUST make the session unlisted. Launch buttons, tab-menu launches and programs typed in a shell MUST NOT be affected by this requirement.

When a tab of the same host is known to have that session open, Made MUST select that tab and close the screen instead of starting the session a second time. A tab is known to have it when its live program last reported that session, or when the tab was opened for that session and its program is still running and has not reported another one. When Made cannot know, it MUST start the session and leave any conflict to the program's own message in the terminal.

The folder MUST be checked on its host before the program starts. A session whose folder is missing or unreadable when the list is read MUST be shown with reduced opacity, with `Folder not found` or `Folder is not readable` in place of its branch, and MUST NOT be activatable; it stays selectable by keyboard so its reason can be read. When the folder disappears after the list was read, or the program is no longer found, activating the row MUST keep the screen open with the reason in the notice line, start nothing, and never fall back to another folder, host or a new session. Made MUST NOT switch branches, create folders or worktrees or otherwise prepare the folder for a resume.

Made MUST NOT resume a session on its own: not at startup, not on reconnect and not when a tab's program ends. When the user chooses the existing restart action of an ended tab that was opened for a session, it MUST start that same session again in the same folder.

#### Scenario: Resuming each program's session

- Given Local with one listed session of each of the five programs, all in `/work/api`, while the folder side has `/work/web` selected
- When the user activates each row
- Then each opens a new tab whose child is that program's absolute path with only its resume option and that session's identifier, in `/work/api` as launch folder and explorer root, with the environment of that program's launch button, no shell first, and Grok Build without `dashboard`; and the launch buttons still start the programs with their previous arguments

#### Scenario: An open session is selected, not duplicated

- Given a tab opened from the list for session A, a tab whose Claude Code reported session B, and a tab opened for session C whose program has since reported session D
- When the user activates A, B, C and D in turn
- Then A, B and D select their existing tab and start nothing, and C starts in a new tab

#### Scenario: Missing folder

- Given a session whose folder was deleted before the list was read, and one whose folder is deleted after
- When the user clicks the first and then the second
- Then the first is dimmed with `Folder not found` and does nothing, and the second keeps the screen open with the reason in the notice line; no process starts and no other folder is used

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

A confirmed deletion MUST delete exactly that session, with the subagent sessions and data its program deletes along with it, and nothing else. For Antigravity CLI, Codex, Grok Build and OpenCode, Made MUST run the program's own documented deletion of one session, with the executable and environment of its direct launch, the identifier as a separate argument, no shell, no terminal and no input, and only the option that skips the program's own question, since the user already answered it. Claude Code has no such command, so Made MUST do what the deletion of Anthropic's own Agent SDK does and no more: remove the session's conversation file and the folder of the same name beside it, in every project folder of the store that holds that session, the conversation file last, so that a deletion cut short leaves the session listed. Links MUST NOT lead that removal outside the store, and a link MUST NOT be followed to delete what it names. An identifier that `Open Workspace Session Resume` refuses MUST NOT reach a deletion, nor one that is not a UUID for Claude Code and Codex, which name their sessions so. Made MUST NOT archive, rename or otherwise change a session, and MUST NOT delete one without that confirmation.

A session that a tab of the same host is known to have open, as `Open Workspace Session Resume` defines it, MUST NOT be deleted: the check MUST then delete nothing and the notice line MUST ask to close that tab first. Made cannot know of a session open outside its tabs.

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

- Given a tab known to have session A open
- When the user confirms the deletion of A
- Then nothing is run or removed, and the notice line asks to close that tab first

#### Scenario: A failed deletion is said

- Given in turn a program that reports a failure, one that never ends, and one that is no longer found
- When the user confirms a deletion
- Then the notice line says that the session was not deleted, or that this is not known, and why, the list is read again, and the screen stays usable throughout

#### Scenario: Deletion on a server

- Given connected server A with a session listed, and Local with a session of the same identifier
- When the user deletes it on A
- Then A's companion deletes it there while folders stay browsable, nothing changes on this computer, and a lost connection leaves the row to what the next read shows

### Requirement: Session list reading boundary

To build the list of `Open Workspace Recent Sessions`, and for no other purpose, Made MAY read the session stores that the integrated programs keep on the selected host for the current user, in each program's default location or in the one its documented environment variable names in the environment that Made's direct launch of that program on that host receives, so that the list, the launch buttons and a resume always use the same store. A store that only a shell startup file relocates, and that a direct launch therefore does not use, is not listed. Made MUST take from them only: the session identifier, title or label as that requirement defines it, folder, recorded branch, creation and last-activity times, and the markers that tell a subagent, archived, deleted or headless session. When a store keeps those fields in the same file as the conversation, Made MAY read bounded parts of that file to find them, and MUST discard everything else at once: no other prompt, answer, tool data, attachment or credential MUST be kept, shown, logged, copied, relayed or derived into any state. Listed data MUST be used for no status, tab title, ownership or explorer-root decision.

Reading MUST be read-only and MUST NOT start any of the programs; only a deletion the user confirmed under `Open Workspace Session Deletion` changes a store. For the list, Made MUST NOT create, change, lock against its owner or delete a file of a store, except that reading a database another process is writing MAY use that database's own shared-memory coordination file when it already exists. A store that cannot be read under that rule, or whose format is not recognized, is a failed read of that program and MUST NOT be guessed at. Links MUST NOT lead a read outside the program's own data directory.

List data MUST live in memory only, for as long as the screen is open, and MUST NOT be written to disk, diagnostics, copied reports or logs; a log line MAY name the program, a fixed failure reason, the number of sessions and the duration. It MUST NOT leave the device, except that an SSH server's list travels to the client over that server's authenticated SSH transport.

Reading MUST happen off the UI thread and only on the occasions `Open Workspace Recent Sessions` names. Each program MUST have its own time limit of 5 seconds, and work and memory MUST be bounded whatever the number and size of stored sessions; exceeding a bound MUST skip that session or fail that program, never the screen. Without the screen Made MUST do none of this work.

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

## MODIFIED Requirements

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

### Requirement: Open Workspace Launch Bar

Below the folder navigation and the git and worktree area the folder side MUST show a launch bar in its footer, which spans that side only, of a target row and a button row. Row 1 MUST be the launch target display, left-aligned at the footer's content inset: the label `Launch in`, the git indicator when applicable, the effective launch path in monospace, middle-ellipsized when it does not fit, with the full path in its tooltip and accessible name, and the change pills when they are shown beside the indicator. Row 2 MUST hold the launch buttons, horizontally centered in the footer, each with a 16px leading icon and a text label. When the buttons do not fit the footer width in one line they MUST wrap onto a second centered line in the same order, divided so that the first line holds half of them, rounded up, or as many more as the second cannot take; when they do not fit in two lines, or a second line would leave fewer than four visible folder rows with a worktree list and the `New worktree` form open, the program buttons MUST instead show only their icon, with their name in the tooltip and accessible name and a target of at least 24×24, on one line, while `Terminal` keeps its label. This choice MUST depend only on the window size and the detected programs, never on the folder, repository, form or notices of the moment, so the buttons keep their form while the user browses. The rows MUST never overlap, row 1 MUST never exceed the footer width, and the buttons MUST NOT move when the path, git indicator or pills change: when space is short the path MUST shorten first, and pills that still do not fit MUST be hidden from the end of row 1, with the git indicator's tooltip and accessible name then listing the hidden counts. `Terminal`, with the app-drawn terminal glyph, MUST be first and always present; then one button per integrated TUI detected on the selected host, in alphabetical catalog order Antigravity CLI (`antigravity.svg`), Claude Code (`claude-code.svg`), Codex (`codex.svg`), Grok Build (`grok.svg`), OpenCode (`opencode.svg`), omitting programs not detected on that host. The effective launch path MUST be the selected worktree when the worktree list is shown, otherwise the launch target. Launch buttons MUST be enabled only when there is an effective launch path and, for an SSH host, while that server is connected; a disabled button MUST say why in its tooltip. Launch buttons MUST be reachable by Tab and Left/Right and activate on Enter or Space. Every launch button, Terminal and each TUI alike, MUST share one identical style: radius 6, height 26px (24px in the compact layout), no border or stroke; at rest a `BG_SELECTED` fill with a `TEXT_SECONDARY` label; on hover an `ACCENT_TINT` fill with a `TEXT_PRIMARY` label; while pressed a `BG_HOVER` fill with a `TEXT_PRIMARY` label; and for keyboard focus the existing focus treatment of a 2px gap and a 1.5px `FOCUS` ring. Hover and pressed MUST change only the fill and label color. No launch button MUST receive accent, primary or other emphasis beyond that shared `ACCENT_TINT` hover, including an `ACCENT` fill, accent text, a different size or a distinct rest fill; Terminal is distinguished only by being first and by being the Cmd/Ctrl+Enter target. A disabled button keeps the same shape with reduced opacity and no hover change.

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

### Requirement: Claude Code launch

Claude Code MUST be an integrated-TUI catalog entry after Grok. Detecting it MUST be the catalog's metadata-only PATH lookup for the executable `claude`, which never spawns it, never checks its version, never loads or installs a plugin, ignores empty and relative PATH segments, and does not delay shell or explorer startup. When `claude` is detected on the selected host, the Open workspace launch bar MUST show a button labeled `Claude Code` after every other detected catalog button, whose 16px leading slot paints the Claude Code mark defined by `Claude Code tab presentation`. Choosing that button for Local MUST start the detected `claude` absolute path with no arguments directly as the child of a new tab whose launch folder and explorer root are the effective launch path chosen on the screen, with no shell first and no further selection surface, and the current tab MUST keep running. That launch MUST carry the session-only plugin loading of `Session-only Claude Code plugin`, MUST NOT carry OpenCode's plugin environment, and MUST NOT add any command-line argument. Made MUST NOT launch Claude Code unless the user chooses its button or opens one of its sessions under `Open Workspace Session Resume` of `specs/made-ui-ux.md`, whose launch differs from the button's only in its resume arguments and folder; the read-only `claude agents --json` listing of `Claude Code explorer follow and precedence` starts no Claude Code session and is the only other way Made runs `claude`. Typing `claude` in a local shell tab MUST remain valid, MUST NOT be replaced by the launch bar, and MUST receive the same session-only plugin loading.

#### Scenario: Catalog lists Claude Code last

- Given OpenCode, grok and claude are all on PATH and Local is selected
- When the user activates `+`
- Then the launch bar is Terminal, OpenCode, Grok Build, Claude Code, and the `+` tooltip and accessible name are Open workspace

#### Scenario: Only Claude Code is installed

- Given claude is on PATH and neither OpenCode nor grok is, and Local is selected
- When the user activates `+`
- Then the launch bar is Terminal, then Claude Code, and the Claude Code button paints the Claude Code mark in its 16px leading slot

#### Scenario: Choosing Claude Code starts claude in the chosen folder

- Given a tab is running, claude is on PATH, and Local is selected with effective launch path `/work/api`
- When the user chooses the Claude Code button
- Then Made starts claude's absolute path with no arguments directly as the child of a new tab whose launch folder and explorer root are `/work/api`, with no shell first and no further selection surface, the current tab keeps running, and the launched Claude Code loads Made's session-only plugin and no OpenCode plugin environment

#### Scenario: Detection does not run claude

- Given claude is on PATH
- When Made starts the shell and explorer and runs PATH detection
- Then the lookup does not spawn claude, does not check its version, does not load or install a plugin, ignores empty and relative PATH segments, and startup does not wait on it

#### Scenario: Shell-typed claude stays valid

- Given a local shell tab and claude on PATH
- When the user types `claude` in that shell and does not choose the Claude Code button
- Then Made does not launch Claude Code on its own, the typed claude starts normally with Made's session-only plugin loaded, and the shell remains a valid way to start Claude Code

### Requirement: Claude Code privacy and observation boundary

Made MUST observe Claude Code only through the structured status-protocol emissions of `Program status protocol in the terminal`, the metadata-only records of `Claude Code session events`, and the `pid`, `cwd`, `kind` and `name` fields of the `claude agents --json` listing as `Claude Code explorer follow and precedence` uses it. Made MUST read a tab's terminal window title only as the bounded tooltip title of `Claude Code tab presentation` and as the selector of `Claude Code agent-view session follow`, only while a Claude Code protocol status is live in that tab, and a change of that title then also triggers a listing run; without a live protocol status a title change triggers nothing and the title is not kept. Made MUST use the user's input to a tab only to detect whether it submits a line (Enter, Return, or pasted text containing a newline) as a listing trigger, and MUST NOT keep, log or otherwise inspect that input. A window title MUST NOT be used for status or identity, and MUST NOT be used as or trusted as a shell or session directory; its one effect on a directory is to select, by exact normalized name, one of the user's own background sessions listed by `claude agents --json`, whose listed directory is then validated before use. On the host and on any SSH server, Made MUST NOT read or scrape screen or scrollback contents, prompts, Claude Code transcripts or session files, including Claude Code's internal `~/.claude/sessions` and `~/.claude/jobs` directories, the IDE lockfile, status-line output, or Claude Code configuration to derive status, title, identity or directory. The one exception to the reading limits of this requirement is the session list of the Open workspace screen, which reads session files only as `Session list reading boundary` of `specs/made-ui-ux.md` permits, displays only what it names, and feeds no tab's status, title, identity or directory; a session the user confirmed to delete there is removed as `Open Workspace Session Deletion` of that spec permits. Made MUST NOT configure a Claude Code status line or HTTP hook, MUST NOT open a network listener for Claude Code, and MUST NOT send any Claude Code data off the device, except that for an SSH tab the owned-session metadata SSH-11 permits travels from the server to the client over that tab's authenticated SSH transport, and the session list SSH-12 permits over that server's, and nothing else does. Prompt text, the protocol `msg` field, notification message text, tool data and transcript content MUST NOT be stored, logged, displayed or copied by Made, except the session label that boundary permits the list to display. Session titles, session ids and directories are untrusted: they MUST be sanitized by replacing control characters and newlines with spaces and removing bidirectional and format control characters before display, logging or copy, and directories MUST be validated before use and never executed or passed to a shell.

#### Scenario: No prompt or message content anywhere

- Given Claude Code sessions in Made tabs where prompts, permission notifications and protocol `msg` fields contain unique marker strings
- When every Made-owned spool, log file, diagnostics row and copied diagnostics report is searched
- Then no marker string is found

#### Scenario: Window titles and screen are not used

- Given Claude Code is present in a tab and the status protocol and hooks are unavailable
- When Claude Code changes the window title, including its working and idle glyph prefixes, and prints status text on screen
- Then Made derives no status, title, identity or directory from them and the tooltip stays `Claude Code`

#### Scenario: Permission message never shown

- Given Claude Code sends a session-level `state=blocked` emission with `kind=permission` and a `msg` whose decoded text contains a unique marker
- When the emission is received
- Then the dot becomes attention and the marker appears in no tooltip, log, spool, diagnostics row or copied report

#### Scenario: No network or Claude Code configuration access

- Given Claude Code sessions are running in Made tabs and the Open workspace screen is closed
- When Made's listening sockets, outbound connections and file accesses are inspected
- Then Made opened no listener or connection for Claude Code and read no Claude Code transcript, session, IDE lockfile or configuration file

#### Scenario: Remote metadata is the only Claude Code data crossing SSH

- Given remote Claude Code sessions in SSH tabs whose prompts, notifications, protocol `msg` fields and tool data contain unique marker strings
- When the SSH transport traffic Made generates for those tabs and every Made-owned remote and local file are inspected
- Then only owned-session metadata and listing-derived directories cross the transport, no marker string is found, and Made opened no listener or outbound connection for Claude Code outside that tab's SSH transport

### Requirement: Catalog-driven new-tab menu

The `+` control MUST keep its tab-strip placement with the tooltip and accessible name `Open workspace` and MUST open the Open workspace screen directly with no menu (`Open Workspace Screen` in the UI spec). The screen's launch bar MUST be driven by the integrated-TUI catalog rather than by a special case for one program. Detecting a catalog entry on the local host MUST be a metadata-only PATH lookup that never spawns the program, never checks a version, and never installs a plugin, and that lookup MUST NOT delay shell or explorer startup. Empty and relative PATH segments MUST be ignored. The launch bar MUST show Terminal first, using the existing terminal glyph and opening a plain workspace tab in the effective launch path, then one button for each integrated TUI detected on the selected host in catalog order; with no TUI detected it MUST show Terminal alone. Catalog order MUST be alphabetical: Antigravity CLI, Claude Code, Codex, Grok Build, OpenCode, and a program that is not detected on the selected host MUST be omitted. Choosing a local TUI button MUST start that executable's absolute path directly as the child of a new tab whose launch folder and explorer root are the effective launch path chosen on the screen, with no shell first and no further selection surface, and the current tab MUST keep running. Made MUST NOT launch an integrated TUI unless the user chooses its button or opens one of its sessions under `Open Workspace Session Resume` of `specs/made-ui-ux.md`. The OpenCode button MUST keep the vendored 16px opencode.svg and MUST keep its existing launch, including its per-launch plugin configuration injection, follow, and dots. The Grok button label MUST be Grok Build, and its 16px leading slot MUST paint the official mark in `grok.svg` (the two paths from https://grok.com/images/favicon.svg, fill #FCFCFC, viewBox "56 56 400 400") rather than the terminal glyph. Choosing Grok MUST launch grok's absolute path with the single argument `dashboard`. That launch MUST NOT inject plugin configuration, including OpenCode's plugin environment and Made's Claude Code plugin entry, and MUST NOT write the user's Grok config. The Claude Code button's label, mark and launch are owned by `specs/claude-code-session-follow.md`. The Antigravity CLI button's label, mark and launch are owned by `specs/antigravity-cli-session-follow.md`. The Codex button is defined in `specs/codex-cli-session-follow.md`. Other agent TUIs outside the catalog MUST stay unlisted. Typing grok in a shell MUST remain valid, MUST NOT be replaced by the launch bar, and MUST NOT be given the `dashboard` argument.

#### Scenario: No detected TUI shows Terminal alone

- Given no integrated TUI is on PATH and Local is selected
- When the user activates `+`
- Then the Open workspace screen opens with no menu and its launch bar shows Terminal alone

#### Scenario: Catalog launch bar lists detected TUIs in order

- Given Antigravity CLI, Claude Code, Codex, Grok, and OpenCode are all on PATH and Local is selected
- When the user activates `+`
- Then the launch bar is Terminal, Antigravity CLI, Claude Code, Codex, Grok Build, OpenCode, and the `+` tooltip and accessible name are Open workspace

#### Scenario: Only Grok is installed

- Given Grok is on PATH and neither OpenCode nor Claude Code is, and Local is selected
- When the user activates `+`
- Then the launch bar is Terminal, then Grok Build, and OpenCode and Claude Code are omitted

#### Scenario: Grok button uses the official mark

- Given the launch bar includes Grok
- When the Grok button is shown
- Then its label is Grok Build and its 16px leading slot paints the official mark from `grok.svg`

#### Scenario: OpenCode button keeps its icon and launch

- Given OpenCode is on PATH and Local is selected with effective launch path `/work/api`
- When the user chooses the OpenCode button
- Then the button shows the vendored 16px opencode.svg, Made starts OpenCode's absolute path directly in a new tab whose launch folder and explorer root are `/work/api` with no shell first, and OpenCode's existing launch injection, follow, and dots stay in place

#### Scenario: Choosing Grok starts grok in the chosen folder

- Given a tab is running, Grok is on PATH, and Local is selected with effective launch path `/work/api`
- When the user chooses Grok Build
- Then Made starts grok's absolute path plus the argument `dashboard` directly as the child of a new tab whose launch folder and explorer root are `/work/api`, with no shell first and no further selection surface, the current tab keeps running, that launch does not inject plugin configuration, OpenCode's plugin environment or Made's Claude Code plugin entry, and does not write the user's Grok config, and typing grok in a shell is not given that argument

#### Scenario: Terminal button opens a shell workspace

- Given at least one integrated TUI is detected
- When the user chooses Terminal
- Then a plain shell workspace opens in the effective launch path and no integrated TUI is launched

#### Scenario: Detection does not launch or block startup

- Given an integrated TUI executable is on PATH
- When Made starts the shell and explorer
- Then the lookup does not spawn that program, does not check its version, ignores empty and relative PATH segments, and startup does not wait on the lookup

#### Scenario: PATH lookup does not install

- Given grok is on PATH
- When Made runs the metadata-only PATH lookup
- Then that lookup does not spawn grok and does not install the plugin

#### Scenario: Launch bar does not replace a shell launch

- Given Grok is on PATH
- When the user types grok in a shell tab and does not choose the Grok button
- Then Made does not launch Grok on its own, and that shell session remains a valid way to start Grok

#### Scenario: Other agents stay out

- Given an agent TUI outside the catalog is on PATH
- When the user opens the Open workspace screen
- Then no launch button is shown for it

### Requirement: Declared launch policy (AIA-07)
Each integration MUST declare its direct-launch arguments and its launch-environment contribution: the variables it sets, the local targets that receive them (the shell target, its own direct target, or neither), the arguments that resume one of its sessions by identifier, the reader of its session list, and the variables removed from targets that do not bind them. A resume launch replaces the direct-launch arguments with the resume arguments and changes nothing else, except that it is never retried in a fallback directory. The core MUST compose a tab's launch environment only from these declarations, for the first spawn and the fallback-directory retry alike. The result MUST equal today's for every target: a shell tab receives OpenCode's composed configuration and Made's Claude Code plugin entry and spool binding; a direct OpenCode tab receives the composed configuration and no Made Claude Code entry; a direct Grok tab runs `grok dashboard` with neither; a direct Claude Code tab receives the Claude Code entry and spool binding and no OpenCode configuration; a direct Antigravity CLI tab declares empty `launch_args()` and `EnvPolicy::NONE` (no launch env variables injected or stripped); `MADE_CLAUDE_SPOOL` is removed from every local target that does not bind a spool; remote targets receive no host integration environment and start no host process. Local shell and direct Codex launches MUST receive a private Codex spool binding when available. Other local targets MUST strip inherited Codex spool bindings. Remote Codex and shell tabs obtain bindings from the companion.

Beside the integration declarations the core MUST add one launch contribution of its own, the `BROWSER` contribution, to every local shell and direct TUI launch, including the fallback retry; it is not an integration's and is applied after every integration contribution, so it wins. When the packaged `made-open` helper sits beside the application executable and the pane's private URL endpoint exists, it MUST set `BROWSER` to the helper's absolute path, `MADE_URL_SOCKET` to the pane's endpoint and `MADE_URL_TOKEN` to a fresh token for that launch, and MUST preserve a pre-existing user `BROWSER` as `MADE_ORIGINAL_BROWSER` unless that value is itself a Made helper; otherwise it MUST leave a user's `BROWSER` unchanged, remove `MADE_URL_SOCKET` and `MADE_URL_TOKEN`, and replace an inherited `BROWSER` that is itself a Made helper (a Made started from a Made pane) with `MADE_ORIGINAL_BROWSER`, or remove it when there is none, since it could only fail. Remote targets MUST NOT receive it: their `BROWSER` is set on the server by SSH-08 of `specs/ssh-remote-workspaces.md`.

#### Scenario: Launch environment matrix
- Given the shell, direct OpenCode, direct Grok, direct Claude Code and remote targets, with and without a shipped Claude Code plugin and a spool
- When each target's launch is prepared, including the fallback retry
- Then program, arguments, variables set and variables removed equal the values recorded before the change

#### Scenario: BROWSER is a core launch contribution
- Given local shell and direct TUI launches with and without the packaged `made-open` helper, with and without a user `BROWSER`, and remote targets
- When each launch is prepared, including the fallback retry and a TUI replaced by its shell
- Then with the helper `BROWSER` names it, `MADE_URL_SOCKET` and a launch-fresh `MADE_URL_TOKEN` are set and a user `BROWSER` is kept as `MADE_ORIGINAL_BROWSER`; without it the user's `BROWSER` is unchanged, an inherited Made helper `BROWSER` is restored to the original or removed, and the two URL variables are removed; remote targets receive none of these from the host

#### Scenario: Grok arguments
- Given Grok is on PATH
- When the user chooses Grok Build from the menu
- Then grok's absolute path starts with the single argument `dashboard`, and typing `grok` in a shell tab still adds no argument

#### Scenario: Child environment is tab scoped

- Given two shell or direct Codex tabs and a direct target for another agent
- When the launch environments are composed
- Then both Codex-eligible tabs get distinct bindings and the other target receives none

#### Scenario: Resume arguments are declared per integration

- Given the five integrations and a session identifier `abc-123`
- When each resume launch is prepared, locally and for an SSH host
- Then the arguments are `--resume abc-123` for Claude Code and Grok Build, `resume abc-123` for Codex, `--session abc-123` for OpenCode and `--conversation abc-123` for Antigravity CLI, the environment equals that of the integration's direct launch, and no code outside the integrations and their remote counterparts names a program to decide this

### Requirement: Remote security and private state (SSH-08)

SSH workspaces MUST authenticate the server and MUST NOT disable host-key verification or silently accept a changed key. Made MUST NOT upload SSH private keys or host credential files, forward an agent, or deliver authentication secrets to a remote helper/plugin/workspace; any authentication secret exchange MUST be confined to the SSH authentication method explicitly agreed under Q2. Host-key trust changes and any remote helper/plugin staging into app-owned remote storage MUST require explicit authorization under the clarified workflow; the SSH-10 automatic Grok plugin install and the SSH-14 automatic Antigravity CLI plugin install, which follow a staged or verified companion and need no further authorization, are the two permitted exceptions. Made MUST NOT install OpenCode or Claude Code, persistently modify user SSH/shell/OpenCode/Grok/Claude Code configuration, execute untrusted path/name/report text as commands, or probe, execute, or configure tmux. The single authorized exception is the SSH-10 automatic official Grok plugin install into the remote user's existing Grok home, which runs only after the SSH-06 companion is staged under its staging consent or an existing matching companion is verified and reused, and only when remote grok detection found grok: apart from the user-initiated workspace writes that SSH-03 and SSH-04 permit (inside the tab's current remote root, or a retained document's owning root, including the untracked-file deletions of SSH-04) and the SSH-04 git writes, branch, discard and sync, that git performs for that root's repository (its working tree and git directory), it is the only permitted write outside app-owned remote storage, every other Grok-home byte including `config.toml` MUST remain unchanged, `GROK_HOME` MUST NOT be redirected or set for the remote user, and remote Grok ingestion MUST be bounded reads of only the two Grok-native state files named by SSH-10, never a general remote file API or arbitrary read operation, apart from the SSH-12 session list, which has its own limits. Remote Claude Code ingestion under SSH-11 MUST be bounded reads of only the app-owned per-tab spools and the `pid`, `cwd`, `kind` and `name` fields of the remote `claude agents --json` listing; the `Claude Code SSH` launch, the resume of a Claude Code session the user opened under SSH-12 and that listing are the only remote Claude Code commands Made runs, and Made MUST NOT read, create, edit or delete any file of the remote user's Claude Code configuration or state, including everything under `~/.claude/**`, except the reads of the SSH-12 session list. Remote app-owned resources MUST have private ownership/access and be distinguished from user workspace/config files. Workspace content MUST travel only through the selected authenticated SSH transport, with one exception: the client requests the remote images of a rendered document from the hosts their URLs name under `Images in rendered documents`; such a request carries only the image URL written in the document and no file content, and the server MUST NOT make it; and git on the server connects, for the SSH-04 sync operations, to the hosts its configuration and the repository's remote name, sending only what that git operation sends, with the server user's own credentials, for which Made MUST NOT forward an agent or deliver a key, password or token; integration listeners MUST remain loopback-only, with per-workspace credentials/routing enforced before any state disclosure. Remote filesystem enforcement MUST happen on the remote authority and reject traversal, outside-root/symlink escapes, non-regular preview reads, saves to non-regular files, writes outside the tab's current root (other than the save of a document kept open across an automatic root change, confined to the root that owned it, and the SSH-04 git writes) and cross-server/tab access. A remote workspace write MUST come only from an explicit user action in the owning tab, except the client-scheduled automatic fetch of SSH-04, which writes only what `Git sync operations` allows a fetch to write; no server message MAY cause one. Requests/results/queues MUST be bounded; malformed or oversized remote responses MUST fail without crashing/blocking the UI. Local keys, tokens, passwords, clipboard payloads and file content MUST NOT appear in diagnostics, copied logs or notices. SSH server content remains untrusted even after authentication.

For Made-generated operations, the client MUST constrain requests to the authorized operation surface, owning authority/tab/current root or explicit grant and MUST validate response routing, paths and bounds before applying results. The remote helper on a trusted server MUST enforce root containment, canonical/symlink validation, file-kind checks and tab-scoped authorization where the filesystem operation executes; client checks MUST NOT replace these guards. Regardless of server honesty, hostile replies MUST NOT cause local command execution, reads on the host or another authority, cross-tab state application, or unbounded processing. A compromised server/helper can forge metadata, root-containment claims and file contents, including well-formed replies; Made MUST NOT promise to detect such lies or prove that this server did not read outside its root. This limitation does not authorize the client to generate out-of-scope requests or the trusted helper to skip any guard.

Registration/authentication, provisioning, paste and lifecycle decisions are resolved by SSH-01/05/06/07; none authorizes removing the filesystem guards or the compromised-server limitation above.

A remote child's request to open a URL in the host browser is untrusted server content and MUST NOT cause any host action by itself. The supervisor MUST set the remote child's `BROWSER` to an app-owned companion helper path in the tab's private runtime directory, preserving a pre-existing `BROWSER` as `MADE_ORIGINAL_BROWSER`, and MUST NOT change the remote user's shell or configuration files to do so. The helper MUST accept only one absolute `http`/`https` URL of at most 2048 bytes with a host and without user information, control, whitespace or bidirectional-formatting characters, and MUST exit non-zero, so the child prints the URL itself, when the tab's endpoint or token is absent or wrong, the URL is refused, or no acknowledgement arrives within 1 second. The acknowledgement means the request was queued to an attached client, not that a card is showing: the client may still coalesce it into its visible card or refuse it under its own rate limit. The supervisor MUST route a request only by the tab's own per-launch token, MUST forward it as one bounded `OpenUrlRequest` frame only to an attached client whose resnapshot completed, MUST coalesce a repeat and drop a different URL within about one second, counting only a request whose frame was actually queued (a request that could not be queued is refused and its retry is new), and, while no client is attached, MUST refuse and drop it: no request is queued for, or replayed on, a later attach or resnapshot. The client MUST validate the frame again, accept it only under the current attach request, and present it only through the user-confirmed URL card of `specs/made-ui-ux.md`; Made MUST open the URL only after that user action, using the host opener with the URL as a single argument, and MUST NOT log the URL. Known limitation: a `BROWSER` assigned by the remote user's shell startup files (for example `~/.bashrc` or `~/.zshrc`) overrides the supervisor's value for that shell's children, which then run the user's command on the server and show no card.

Codex plugin setup MAY register the stable Made-owned local marketplace and install or upgrade Made’s plugin using the Codex CLI. It MUST run only on a host where Codex was detected, after staging was authorized or an existing compatible companion was verified. It MUST preserve any disabled plugin and leave hook trust to Codex.

#### Scenario: Unknown or changed host key

- Given a never-trusted server and then a server whose trusted key has changed
- When a test/launch/reconnect is attempted
- Then no silent trust bypass or data disclosure occurs, changed-key access is refused with actionable feedback, and first-use approval follows the explicit Q2 workflow rather than disabling verification

#### Scenario: Remote injection and containment attacks

- Given a trusted controlled server/helper and hostnames, users, paths, filenames, cwd/session reports or responses containing option-like prefixes, shell metacharacters, controls, traversal, symlink escapes, oversized frames or a foreign workspace identity
- When test/launch/read/save/file-operation/Git/branch/discard/sync/focus processes them
- Then the client generates only authorized authority/tab/root-scoped operations and validates replies, the helper rejects traversal/symlink escape and unauthorized reads and writes at the remote filesystem boundary, data is not evaluated as commands/options, no host/other-authority read or cross-tab state application is induced, malformed operations fail safely within bounded work, and logs remain sanitized/redacted

#### Scenario: Compromised server responses do not establish filesystem attestation

- Given a hostile server/helper sends malformed or forged responses, including well-formed claims that arbitrary bytes came from an authorized file
- When Made parses and applies those responses
- Then client routing/path/bounds validation rejects detectable violations and responses cannot induce local execution, host/other-authority reads, cross-tab state application or unbounded processing; accepting syntactically valid content does not attest its provenance or prove the compromised server respected root containment

#### Scenario: Network, config and credential audit

- Given real local and remote Made integration plus existing SSH/shell/OpenCode user configurations and unrelated server processes
- When tests, remote launch, normal close, failed provisioning and SSH loss/reconnect are exercised
- Then socket inspection finds no external/wildcard integration listener, unauthenticated and cross-tab clients disclose no state, config bytes remain unchanged, no key/agent is forwarded, owned cleanup does not delete unrelated files/processes, and persisted/copied diagnostics contain no secrets or content

#### Scenario: Automatic Grok install is the only personal-Grok-home mutation

- Given a remote Grok home with existing settings, sessions, `config.toml` and unrelated files, plus a refused-staging-consent variant and a failed-install variant
- When the SSH-10 automatic install runs, is never reached because the SSH-06 staging consent was refused, or fails
- Then the only change in the successful case is the official installer's own grok-made installation under the remote Grok home, `config.toml` and every unrelated file stay byte-identical, the refused-staging variant writes nothing on the server, a failure performs no further write, ingestion reads only `active_sessions.json` and `made-grok-status.jsonl`, and no `GROK_HOME` redirection or other personal configuration modification occurs

#### Scenario: Claude Code parity touches only app-owned remote state

- Given a remote user with Claude Code settings, installed plugins, hooks, sessions and an existing `CLAUDE_CODE_PLUGIN_DIRS`, plus a staged companion set with the Claude Code package
- When remote Claude Code runs in remote shell and `Claude Code SSH` tabs, the listing runs, tabs close and the client reconnects
- Then Made wrote only inside app-owned remote storage, read no file under the remote user's Claude Code home, ran no `claude` subcommand other than `claude agents --json`, persisted no change to the remote user's environment or shell startup files, and relayed no prompt, `msg`, tool or transcript content

#### Scenario: Remote URL open is confirmed, bounded and never replayed

- Given an attached remote tab whose child runs `$BROWSER` with a valid URL, with a `file:`, `javascript:` or custom-scheme URL, with a URL carrying user information or a bidirectional override, with a stale or foreign token, and after the client detached
- When each request reaches the companion helper and the supervisor
- Then only the valid request from the tab's own token is queued to the attached client as one bounded frame and its helper exits 0; every other helper exits non-zero without a frame; a request made while detached is dropped and is not delivered on reattach or resnapshot; malformed or non-normalized `OpenUrlRequest` frames are rejected; and the URL appears in no diagnostics

#### Scenario: Remote images are fetched by the client only

- Given an SSH workspace whose rendered README references `https://` images and a capture of the server's and the client's network activity
- When the user opens the README rendered
- Then the image requests leave the client directly to the image hosts carrying only each URL, the server makes no request to those hosts, and no workspace file content travels outside the SSH transport

#### Scenario: Remote sync uses only the server's credentials

- Given an SSH workspace whose repository remote needs credentials, a host with an SSH agent and a credential helper, and a server user without credentials for that remote
- When the user fetches, pulls and pushes, and 30 minutes pass
- Then each fails on the server as a credential failure without any prompt, no agent is forwarded and no host key, password or token reaches the server, the client makes no connection to the git remote, and automatic fetch stays off for that repository

#### Scenario: Companion upgrades with a previously registered marketplace

- Given a verified companion and a previous Made Codex plugin version
- When a user authorizes staging the new companion
- Then the app-owned marketplace keeps its path and updates the available package
- And a previously disabled plugin remains disabled

### Requirement: Remote Claude Code launch and status (SSH-11)

Remote Claude Code support MUST mirror the local Claude Code contract of `specs/claude-code-session-follow.md` for these flows: `Claude Code presence`, `Claude Code launch`, `Program status protocol in the terminal`, the session-only plugin and its `Claude Code session events`, `Claude Code session ownership and liveness`, `Claude Code explorer follow and precedence` including `/cd` follow through `claude agents --json`, `Claude Code agent-view session follow`, `Claude Code tab presentation` including the hook-derived session title and status fallback, `Claude Code channel fallback`, the `Claude Code diagnostics row` and `Claude Code privacy and observation boundary`. In that mirror, "local tab" means the remote tab, the tab's terminal process is the remote managed terminal process that SSH-07's supervisor owns, process ancestry, liveness and the listing are evaluated on the owning server, and every directory is a remote path of that server; the deltas below take precedence over the local wording. Remote claude detection MUST be the same bounded metadata-only remote PATH lookup as SSH-01: it MUST ignore empty and relative PATH entries, MUST NOT spawn claude, MUST NOT check a version, MUST NOT install or load a plugin, and MUST NOT delay terminal or explorer startup.

Choosing `Claude Code SSH` MUST start the detected remote claude absolute path with no arguments directly as a new tab bound to that server and its selected remote directory, with no shell first and no separate folder picker, while the current tab keeps running; that launch MUST NOT receive OpenCode's plugin environment and MUST NOT add any command-line argument; a session opened under SSH-12 starts the same way with only its resume arguments and in its own folder. An out-of-date companion that cannot start Claude Code MUST yield the existing update-required state from SSH-06, never a shell fallback. Typing `claude` in a supported remote shell MUST remain valid and MUST NOT be replaced by the menu.

The shipped Claude Code plugin package, with its native session-event hook built for the server's own target (the same Linux glibc or macOS operating system and CPU architecture as the companion staged for that server) and the executable mode SSH-06 requires, MUST be staged and verified as part of the SSH-06 companion artifact set in the private remote version directory, so that the hook runs on the server with no interpreter, language runtime or separately installed package. The staging of the Claude Code package MUST be authorized by the existing SSH-06 per-server/version companion staging consent and needs no separate Claude Code consent; a refused staging consent writes no app-owned remote file, exactly as SSH-06 defines. On the server, Made MUST add the staged plugin's directory to `CLAUDE_CODE_PLUGIN_DIRS` and bind that tab's private remote spool in the environment of every `Claude Code SSH` launch and of every supported remote shell tab, so that `claude` typed in a remote shell loads the plugin as locally typed `claude` does. The variable MUST be composed on the server from the remote user's own value with the local rules: every existing entry kept in its original order, Made's entry added once and not again when already present, and no user entry overwritten, reordered or dropped. The host's value of `CLAUDE_CODE_PLUGIN_DIRS`, the host plugin path and the host spool path MUST NOT be sent to the server. Directly launched remote OpenCode and Grok tabs MUST NOT receive the Claude Code entry or spool binding, and the Grok launch still injects no plugin configuration. When the staged package is missing or unreadable for a tab, including a tab attached to a supervisor started from artifacts that predate the package, Made MUST still start the shell and Claude Code, MUST NOT add an entry that points to it, MUST NOT restart or replace the running supervisor, and MUST record that Claude Code session-status hooks are unavailable for that tab. Made MUST NOT run `claude plugin install` or any `claude` subcommand on the server other than the `claude agents --json` listing below, and Claude Code started on the server outside a Made tab MUST be unaffected. Claude Code parity MUST NOT write anything on the server outside app-owned remote storage: Made MUST NOT create, edit, delete or read any file of the remote user's Claude Code configuration or state, including everything under `~/.claude/**` (the reads of the SSH-12 session list excepted), and SSH-10's automatic Grok install plus SSH-14's automatic Antigravity CLI install remain the only writes outside app-owned storage.

The hook MUST append records to the tab's remote spool with exactly the fields, status derivation, title sanitization, 4 KiB record bound, 1 MiB spool bound and never-block, always-succeed behavior of `Claude Code session events`. Each remote spool MUST be in private app-owned remote storage, never in the workspace or in the remote user's Claude Code home, with directory mode 0700 and file mode 0600, created without following symlinks. The spool MUST be per-session runtime state owned by that tab's supervisor, removed by that supervisor when SSH-07 owned-session teardown ends the tab's managed terminal session and on detached-lease expiry (a Claude Code session ending does not remove it), and swept at helper start only when its owning supervisor is no longer running, leaving every live supervisor's spool intact; while the server is unreachable no removal MUST be claimed. The server side MUST apply only records appended after the tab's managed session started, MUST ignore malformed, truncated or oversized records without moving the explorer or changing presentation, and MUST NOT apply a spool owned by another tab, another Made client, or an earlier managed session.

Ownership and liveness MUST be determined on the server from live remote process ancestry: a session belongs to the tab only when the Claude Code process that ran its hook is that tab's managed terminal process or a descendant of it within 32 parent hops at ingestion; records from a process outside the tab, already exited at first ingestion or unresolvable MUST be ignored, which includes Claude Code started inside a tmux server or another process outside the tab's managed process tree that inherited the tab's environment. Owned processes MUST be checked for exit about once a second, each live owned process MUST have at most one current session, and separate processes MUST remain separate sessions. Hook data from different tabs on the same server, and from different Made clients attached to the same server user, MUST NOT cross tabs.

Only owned-session state MUST cross the SSH transport to the client: session identity, session directory, derived status, the sanitized session title, the recency needed to choose among sessions, and the listing-derived directory and agent-view selection results, scoped to the owning tab, connection epoch and root generation. Prompt text, the protocol `msg` field, notification message text, tool names, inputs and outputs, transcript paths or contents, environment values and any listing field other than `pid`, `cwd`, `kind` and `name` MUST NOT be stored, logged or relayed by the server side and MUST NOT be stored, logged, displayed or copied by the client; the session list of SSH-12 is a separate reading with its own limits and changes nothing here. The client MUST reject relayed state for another tab, a previous epoch or a stale revision, MUST NOT double-apply late or duplicated state, and corrupt, truncated or oversized relay data MUST fail bounded without breaking the terminal or filesystem.

Remote explorer follow MUST apply the local hook-record and listing semantics, including trigger bursts, counted listings, at most one move per trigger from the owning tab, the about 5-second listing age limit and the agent-view selection by the tab's own sanitized and normalized remote terminal title. The listing MUST run on the owning server with the remote claude absolute path found by that server's detection and exactly the arguments `agents --json`, directly without a shell, with standard input closed, as the leader of its own process group, never in parallel with its previous run, killed with its process group after about 2 seconds or when every tab it serves, or the helper, is torn down, and only on the local trigger set observed for the remote tab: the tab starts owning a live session, the user submits input to that tab (Enter or Return, or pasted text containing a newline), or the tab's terminal title, as seen while a Claude Code protocol status is live in that tab, changes. The client MUST detect these triggers for its remote tab, checking input only for a submitted line, and MUST send the server a bounded trigger that carries no input bytes and no title text; one listing worker per server user MUST serve every remote tab of that client on that server, so runs for those tabs never run in parallel and one run serves them all. No listing MUST run while no trigger is pending, an idle live session MUST run none, and when claude was not detected on that server no listing runs and hook-driven follow continues. Any listing failure MUST change nothing. The published listing result kept in private app-owned remote storage MUST be removed when the last supervisor of that server user that can run the listing ends, and swept at helper start when no such supervisor is running. Every reported or listed directory MUST be validated against the owning remote authority like any SSH-02 report and MUST NOT be canonicalized, opened or resolved against the host filesystem; a relative, missing or unreadable directory MUST NOT move the explorer. Under the SSH-09 controlled profile, hook-driven moves and `/cd` follow after Enter MUST appear within the SSH-09 two-second budget instead of the local about 250 ms and about one second.

Remote explorer root precedence MUST be: a connected remote OpenCode session directory or its usable sessionless view directory under SSH-06, then the agent-view selection or the live owned remote Claude Code session directory, then live owned remote Antigravity CLI sessions under SSH-14, then open remote Grok sessions under SSH-10, then the latest validated remote shell cwd, then the remote launch directory. A Claude Code directory reported while remote OpenCode holds the root MUST be retained for when OpenCode releases it, a usable Grok directory reported while Claude Code holds the root MUST be retained for when Claude Code exits, and with more than one live owned session the most recently started, prompted or moved session wins. Claude Code presence known only from the status protocol, without a live owned session, MUST NOT move or hold the root. Remote tab presentation MUST be: while remote OpenCode is connected or its directly launched process is alive, OpenCode's label, icon and dots under SSH-06; otherwise, while Claude Code is present, the Claude Code program label, the Claude Code mark, one dot per lineage of live owned sessions as `Claude Code tab presentation` defines it (a session the server finds running under another owned session shares the dot of the tab's current session) or exactly one protocol dot, the local status precedence (protocol, then hook-derived, then idle), the local tooltip title rule (the tab's own remote terminal title while a protocol status is live, then the latest owned hook session title, then `Claude Code`) and accessible name, with Grok Build presentation yielding to it; otherwise SSH-10's Grok Build presentation; otherwise the remote shell label and terminal glyph. Every remote tab MUST also carry the SSH host badge, the `SSH: <server display name> (<[user@]host[:port]>)` first tooltip line and the `on SSH host <server display name>` accessible-name part defined by `Brand and Workspace Tabs` in `specs/made-ui-ux.md`. The tooltip MUST otherwise omit the workspace path, the server identity MUST remain inspectable under SSH-09, and the OS window title MUST stay `Made`. Repeated switches between OpenCode, Claude Code, Grok sessions and shell directories MUST land on the correct root each time.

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

Remote browsing MUST be an explicit grant scoped to one screen instance and one server user, separate from every tab's root grant. It MUST permit only: listing a directory's entries with their kinds (the screen shows folders) under the 1000-entry cap, checking that an absolute path is an existing readable directory for the address bar and for launch, and the existing read-only Git operations (top level, branch, git and common directory, worktree list, commit id and subject, status) for the launch target and for the worktree paths the repository reports, each hardened as `Hardened read-only git reads` requires, with at most one git read of the grant in flight at a time. It MUST also permit deleting one linked worktree the user confirmed, as `Open Workspace Git Indicator and Worktrees` defines, and, for `Open Workspace New Worktree`, reading the branch list of the launch target's repository with the hardened branch-list read and creating one worktree the user asked for, at the path the server derives, with at most one such write of the grant in flight. It MUST also permit reading the session list of the integrated programs detected on that server, for that server user, by the companion on the server and within `Session list reading boundary` of the UI spec, with at most one such read of the grant in flight, and checking, before a session is opened, that its folder is a readable directory and its program is present, without starting it. It MUST also permit deleting one listed session the user confirmed, by its program and identifier only, on the server and as `Open Workspace Session Deletion` of the UI spec defines, with at most one such deletion of the grant in flight and without holding up other requests. Except for that reading, whose only result is the list, it MUST NOT read or preview file contents, and, those writes apart, it MUST NOT write anything outside app-owned remote storage, start a terminal session or a TUI, or apply results to any tab. The grant MUST end when the screen closes, another host is selected, or the server record is removed; ending it MUST NOT affect any tab on that server. The session list reply MUST carry only the fields that boundary names plus whether each folder is a readable directory, MUST be limited to 200 sessions with bounded text, and MUST be validated again by the client, including every identifier; the server's clock MUST NOT distort ages by more than the difference the client can correct from the reply. Every path MUST be validated on the remote authority and MUST NOT be canonicalized, opened or resolved against the host filesystem; server-supplied names and paths MUST be displayed sanitized and never executed or used as options. Requests and replies MUST be bounded; malformed, oversized or stale replies (previous host, connection epoch, root or launch target) MUST be discarded without blocking the UI.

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
