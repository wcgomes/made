# OpenCode Session Follow Specification

## Purpose

This specification owns product, runtime, integration, security, and performance behavior. UI/UX/visual behavior — Calm Editor layout and chrome, home/picker presentation and selection, workspace-tab and session-map presentation, full-left preview presentation, explorer layout, diagnostics presentation, wordmark, glass/native backdrop, motion, responsive layout, keyboard focus, and accessibility presentation — is owned by the UI specification (`specs/made-ui-ux.md`). Requirements below cross-reference that contract instead of duplicating it.

In this specification, the file view is the full-left preview surface showing one file: an editable text document, a read-only text document, or an image, SVG or font view. A document is the text of a file open in the file view. Unsaved edits are changes to a document that have not been saved.

In this specification, a discard is one confirmed Undo of a git-view row or one confirmed Undo all. A rendered document is a Markdown or HTML file shown in its `Rendered` mode. A Markdown file is a file whose extension, matched case-insensitively, is `md`, `markdown`, `mdown`, `mkd` or `mkdn`; an HTML file is one whose extension is `html` or `htm`. The owning root of a document is the tab's current root, or for a retained document under `Unsaved Edits Protection` the root that owned it.

In this specification, the current branch is the local branch HEAD points to; there is none while HEAD is detached. The upstream of the current branch is the remote-tracking reference its git configuration names (`branch.<name>.remote` and `branch.<name>.merge`); it is present when that reference exists in the repository. Ahead is the number of commits reachable from HEAD and not from the upstream; behind is the number reachable from the upstream and not from HEAD. A sync operation is a fetch, pull, push or publish of `Git sync operations`, started by the user or, for fetch only, by `Automatic fetch`. The sync remote is the remote of the upstream when there is one; otherwise it is `origin` when that remote exists, otherwise the only remote, otherwise there is none. A branch whose `branch.<name>.remote` is set to something other than the name of a configured remote (for example a URL) has a foreign upstream: it has no present upstream and no sync remote. A name read from git configuration and used as a git operand (remote name, branch name, upstream branch) is valid when it is non-empty, does not start with `-`, and contains no whitespace or control character; a remote name must also not contain `=`.

## Requirements

### Requirement: Workspace Launch

Made MUST accept an explicit workspace folder at launch through a launch argument or equivalent mechanism. When no workspace folder and no `--picker` request is provided, Made MUST open the current user's home directory as the workspace without blocking on a folder picker; this default MUST use the platform's user-home resolution and behave the same way on macOS, Linux, and Windows. The in-app folder picker MUST remain available through an explicit UI action and a `--picker` launch flag. An explicit workspace path (`--workspace <path>` or positional) MUST take precedence over `--picker`. Made MUST open the selected workspace folder and present a usable terminal whose shell starts in that folder and an explorer rooted at that folder. If the home directory cannot be opened, Made MUST show a visible workspace error, keep a usable terminal in a fallback directory, and MUST NOT replace startup with a blocking picker or crash. Shell and explorer startup MUST NOT depend on OpenCode installation, startup, version detection, plugin readiness, or connection. Made MUST NOT automatically launch OpenCode. The test-only smoke harness without a folder MAY retain its no-workbench startup behavior so automated checks do not start a real home shell. Picker rendering, selection, close, keyboard, responsive, and add-workspace presentation are owned by the UI spec; this requirement owns launch resolution, process boundaries, and fallback behavior.

#### Scenario: Workspace chosen via picker or argument

- Given Made is launched with a workspace folder argument, or the user explicitly opens the folder picker and selects a folder
- When the workspace selection is confirmed
- Then the terminal shell starts with that folder as its working directory and the explorer shows that folder as its root

#### Scenario: No workspace provided

- Given Made is launched without a workspace folder or `--picker`
- When the app starts
- Then Made opens the current user's home directory directly with a usable terminal and explorer and does not show a blocking folder picker

#### Scenario: Picker requested explicitly

- Given Made is launched with `--picker` or the user activates the Open folder action
- When the picker is shown and the user confirms a folder
- Then the folder picker is the explicit selection surface, no workspace process starts before confirmation, and the confirmed folder opens in the current or a new workspace tab as appropriate

#### Scenario: Explicit workspace overrides picker

- Given Made is launched with `--picker` together with `--workspace <path>` or a positional path
- When Made starts
- Then it opens the explicit workspace folder and does not show the picker

#### Scenario: Workspace remains usable before OpenCode starts

- Given OpenCode is absent or has never been started
- When the user types in the terminal or browses the explorer
- Then the shell and explorer are immediately usable in the chosen folder, no OpenCode launch/detection/connection is awaited, and normal shell use is not presented as degraded

#### Scenario: Invalid workspace folder

- Given the explicitly selected workspace folder is missing or unreadable
- When Made starts
- Then Made shows a clear workspace error, keeps the terminal usable, and does not crash

#### Scenario: Default home workspace unavailable

- Given Made is launched with no workspace folder or `--picker`, and the current user's home directory is missing, unreadable, or cannot be resolved
- When Made starts
- Then Made shows a visible workspace error, keeps a usable terminal in a fallback directory, does not block on the folder picker, and does not crash

### Requirement: OpenCode Integration Loading

Made MUST observe the active OpenCode v2 session identity and working directory as the user switches sessions, and, while OpenCode reports session tabs enabled, MUST observe the connected sessionless view directory exposed by the OpenCode TUI when no session is active. Made MUST load its integration without persistently modifying the user's OpenCode configuration. Routine integration chrome is owned by the UI spec; this requirement owns integration state and Diagnostics content.

#### Scenario: Plugin loads on first OpenCode launch

- Given OpenCode v2 is installed with session tabs enabled and the user starts it in the Made terminal
- When the OpenCode TUI becomes ready
- Then Made receives the active session identity and working directory, or, when session tabs are enabled and no session is active, the connected view directory, and reports connected state in Diagnostics

#### Scenario: Existing user plugins are preserved

- Given the user's OpenCode configuration contains existing extensions
- When the user starts OpenCode in the Made terminal
- Then those extensions remain available, the Made integration is added for that launch, and the user's configuration file content is unchanged after OpenCode exits

#### Scenario: No OpenCode session yet

- Given OpenCode is running with session tabs enabled but no session tab is open and OpenCode reports a usable view directory
- When Made receives integration state
- Then Diagnostics reports connected with no active session and the explorer follows that view directory, not the latest known shell cwd

#### Scenario: No OpenCode session and no usable view directory

- Given OpenCode is running with session tabs enabled but no session tab is open and no usable view directory is reported
- When Made receives integration state
- Then Diagnostics reports connected with no active session and the explorer follows the latest known shell cwd, falling back to the launch folder only until cwd is known

### Requirement: Shell Directory Follow

For supported launch-local shell integration, Made MUST follow real directory changes in bash, zsh, fish and PowerShell, including paths with spaces and non-ASCII characters, without requiring user configuration edits. Directory reports MUST be validated as local absolute paths, bounded, and treated as untrusted data, never commands. To discover cwd, Made MUST NOT scrape prompts or titles and MUST NOT inject commands into an already-running shell, and a window title MUST NOT be used as a cwd source. This clause is scoped to cwd discovery; the only window-title read that feeds Claude Code tab presentation or identity is the bounded Claude Code tooltip title allowed by `Claude Code privacy and observation boundary` in `specs/claude-code-session-follow.md`, which never supplies a cwd: its single exception only selects, by exact normalized name, one of the background sessions listed by `claude agents --json`, whose directory comes from that listing (`Claude Code agent-view session follow`). In bash, zsh and fish, a directory the shell itself changes to while a command line still runs (`cd project && npm run dev`) MUST be followed too, once it has stayed the shell's directory for 300 ms; a directory a function or command line only passes through, and one changed in a subshell, MUST NOT move the root. Hooks MUST be scoped to that shell launch, preserve existing startup/profile behavior and prompt hooks, and leave user shell files byte-for-byte unchanged. If a shell, launch mode or policy cannot safely support reporting, Made MUST keep the terminal usable at the latest known cwd or initial folder and explain the capability in Diagnostics without claiming live follow. cmd MUST have this explicit fallback unless a safe reporting mechanism is demonstrated; receiving OSC 7 alone MUST NOT be described as guaranteed cmd or arbitrary-shell integration.

#### Scenario: Real shell directory change

- Given each supported bash, zsh, fish or PowerShell launch starts in a chosen folder with launch-local reporting
- When the user runs cd into another local directory, including a path with spaces or Unicode
- Then the owning explorer follows the reported directory within the 500 ms SHOULD target without restarting the shell or requiring OpenCode

#### Scenario: Directory changed while a command runs

- Given a bash, zsh or fish tab in folder A, local or SSH, with folders B and C
- When the user runs `cd B && sleep 60`, and later a function that enters C and returns to B at once
- Then the explorer moves to B while the command runs, and never shows C

#### Scenario: Shell hooks preserve user setup

- Given existing user profiles, prompt hooks and startup behavior
- When a supported shell starts, changes directory and exits under Made
- Then those behaviors remain intact, cwd reports are emitted, user shell files are unchanged, and only that launch's app-owned bootstrap resources are cleaned up

#### Scenario: Unsupported or restricted cwd reporting

- Given cmd, an unknown shell, or a launch mode/policy where safe hooks cannot be installed
- When the shell starts and the user changes directory
- Then the shell remains usable, Made does not claim guaranteed live follow, the latest known cwd or launch folder remains the fallback, and Diagnostics explains capability and reason

#### Scenario: Malformed or unavailable shell directory

- Given a shell report containing malformed, remote, relative or oversized data, or a local directory that is missing/unreadable
- When Made processes the report
- Then invalid data cannot change the root or execute anything, unavailable local roots receive contextual feedback without showing unrelated contents as current, and the terminal remains usable

#### Scenario: Active OpenCode overrides shell then returns

- Given the shell has reported directory A and connected OpenCode has an active session in B
- When the shell reports C while integration is active, then integration disconnects or OpenCode exits
- Then B wins while active, C is retained independently, and the explorer switches to C after disconnect rather than retaining B

### Requirement: Independent Workspace Tabs

Made MUST let users open an additional workspace folder in a new tab, switch workspace tabs, and close a tab in the same native window. Each tab MUST own its shell/process lifecycle, terminal state, explorer/root generations, shell cwd, bridge/connection state including the connected view directory, OpenCode session map, preview selection/mode, explorer visibility/width and focus state. Switching tabs MUST retain live shell and OpenCode processes and MUST NOT leak cwd, preview content, selection, connection state, shortcuts or focus between tabs. Workspace tab and optional OpenCode session-map presentation are owned by the UI spec; this requirement owns tab lifecycle, ownership, and isolation. Reordering and grouping tabs (`Workspace Tab Reordering` and `Workspace Tab Groups` in the UI spec) change presentation order and membership only: they MUST NOT start, stop, restart, hide, show or otherwise change any workspace's processes, terminal, explorer, bridge, session state or focus target, and a workspace that is a non-focused member of a group is an inactive workspace like any hidden tab, with bounded background work, no painting and no input. Closing a group's tab, by its close action or Delete or Backspace on it, MUST close only its focused member; the next member in member order, wrapping, MUST take focus and, when the group was selected, become the selected workspace; closing a non-focused member MUST change only the group's member icons; and a group left with one member MUST present as a plain tab. Every automatic close below, including a clean shell exit, MUST follow these same rules. Closing a tab whose agent works or whose shell runs a command lets that go on in the background (CV-15 of `specs/chat-view.md`); otherwise closing a tab MUST terminate/reap only its owned processes and release its watcher, bridge, queues, secrets and bootstrap resources; late results MUST NOT reach a surviving or newly created tab. Closing the last workspace, whether a plain tab or the only remaining member of a group, MUST return to the folder picker. When the closed workspace was the selected one and other tabs remain, the selection MUST move to the tab that follows its slot in strip order, else the tab that precedes it, and a group tab selects its focused member. When a local tab's terminal child exits with status 0 and neither its output nor its monitor failed, Made MUST NOT show an exit banner. A tab whose terminal child is a TUI, whether launched from the `+` menu or at startup, MUST then start the interactive shell Made starts for a plain terminal tab in the same terminal pane, keeping the screen and scrollback the TUI left (for example its last printed lines) above the new prompt, leaving the alternate screen and the input modes the TUI set, and using the pane's current size. The shell MUST start in the tab's current explorer root, after the directory reports the TUI made before it exited are applied, or in the tab's launch folder when that root is no longer a usable directory. The exited TUI's per-terminal integration state and its directory follow MUST be released, so no status, session dots or follow of that TUI attach to the new shell, and the tab presents as a plain terminal tab; state carried by a session channel, such as OpenCode's connection, active session and session map, is released when the integration observes the disconnect, a moment later. A plain shell tab whose shell exits with status 0 MUST close exactly as its close action closes it, including returning to the folder picker when it was the last tab. A non-zero exit, a signal, a monitor or output failure, or output that closes without an exit status MUST keep the tab open with the exit banner that names the program and what ended it, and its Restart action. Remote (SSH) tabs follow the corresponding rule of `Remote terminal and clipboard parity (SSH-05)` in `specs/ssh-remote-workspaces.md`, which applies this same behavior to a remote TUI, offers the exit banner's `Open shell` action for unclean ends while the SSH transport is connected, and keeps the Reconnect action when the transport is lost. No tab persistence across app restart is required; tab order and groups MUST NOT be persisted either, and a new run starts with every tab ungrouped in opening order.

#### Scenario: Open and switch independent workspaces

- Given workspace A has a running command
- When the user opens folder B in a new tab and switches between A and B
- Then both shells remain alive with separate cwd, explorer, session state and input focus, and each tab restores its own preview mode, selection and explorer layout

#### Scenario: Workspace bridge isolation

- Given two workspaces have independently authenticated OpenCode connections
- When one sends state, focus results, reconnects, or presents another workspace's routing identity with its own credential
- Then only its own accepted state can change, cross-workspace routing is rejected without disclosure, and the other connection and explorer remain unchanged

#### Scenario: Close workspace releases only its resources

- Given two tabs with shells at rest and pending loads
- When the user closes one tab and a late output, bridge, tree or preview result arrives
- Then only that tab's resources are terminated/released, late results are discarded, and the surviving tab remains live and unchanged

#### Scenario: Close final workspace

- Given a single workspace tab with nothing at work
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

### Requirement: Active Session Follow

While integration is connected with session tabs enabled and an active OpenCode session directory, the explorer MUST follow that directory in its owning workspace tab, taking precedence over the connected view directory and shell cwd. While session tabs are enabled and no active session directory is present, Made MUST follow a usable connected view directory when one is reported, and otherwise resume the latest known shell cwd, then the launch folder if none is known. When session tabs are unavailable, Made MUST keep the degraded shell-cwd fallback and MUST NOT use the connected view directory. Disconnect, normal OpenCode exit, unsupported integration, session tabs becoming unavailable, or a new connection epoch MUST clear the view directory before applying that fallback; an old agent or view root MUST NOT override it. Shell cwd updates MUST continue to be recorded while OpenCode takes precedence. When the active session changes, Made MUST update the explorer root as soon as the change is received and SHOULD complete it within 500 ms for a local workspace. Made MUST NOT redirect to a repository's main checkout by default. An unavailable active directory MUST be represented as unavailable, not silently replaced with unrelated root content.

#### Scenario: Switch between sessions in the same worktree

- Given two OpenCode sessions share the same working directory
- When the user switches between them
- Then the explorer root stays the same and the active-session indication updates

#### Scenario: Switch to a session in a different worktree

- Given two OpenCode sessions use different worktrees
- When the user switches to the session in the other worktree
- Then the explorer switches to that worktree root and the terminal content is unchanged, with the switch completing within the 500 ms SHOULD target

#### Scenario: Active session returns to main checkout

- Given the active session's working directory is the main checkout
- When the session becomes active
- Then the explorer shows the main checkout because it is the active directory, not because Made defaults to it

#### Scenario: Rapid tab switching

- Given the user switches session tabs repeatedly
- When the final active session is established
- Then the explorer shows the final session's directory and no stale session update overwrites it

#### Scenario: Active session directory unavailable

- Given the active session's working directory has been removed or is unreadable
- When Made attempts to follow it
- Then Made shows an unavailable-root message, keeps the terminal usable, and does not crash

### Requirement: Connected View Directory Follow

While integration is connected with session tabs enabled and no active OpenCode session, the explorer MUST follow the OpenCode TUI's connected view directory when OpenCode reports a usable local absolute directory for the folder selected in its Home/new-session view, taking precedence over shell cwd. When OpenCode reports session tabs unavailable, Made MUST keep the degraded shell-cwd fallback, MUST NOT follow the view directory, and MUST clear any retained view-directory state. The view directory MUST be treated as untrusted data and validated like a session directory; an absent, null, relative, malformed, oversized, or unavailable view directory MUST NOT itself become the root. A reported but unusable view directory MUST fall back to the latest known shell cwd, then the launch folder, and MUST be recorded in Diagnostics without crashing or presenting unrelated content as the view directory. When the view directory changes, Made MUST update the owning explorer root as soon as the change is received and SHOULD complete it within 500 ms for a local workspace. While an active session exists, the active session directory MUST take precedence and view-directory changes MUST NOT change the root. On disconnect, normal OpenCode exit, unsupported integration, session tabs becoming unavailable, or a new connection epoch, Made MUST clear the view directory and resume the latest known shell cwd, then the launch folder if none is known. The view directory is observed only through the OpenCode TUI plugin; a folder selected in the OpenCode desktop app's own picker is not observable by this integration and is outside this requirement.

#### Scenario: Connected view directory before any session

- Given OpenCode is connected with session tabs enabled, no session tab is active, and OpenCode reports a usable view directory for the folder selected in its Home/new-session view
- When Made receives integration state
- Then the owning explorer follows that view directory and the latest known shell cwd does not override it

#### Scenario: View directory changes in the new-session view

- Given OpenCode is connected with session tabs enabled and no active session and the explorer follows view directory V1
- When the user changes the workspace or folder in OpenCode's Home/new-session view to V2
- Then Made updates the owning explorer root to V2 as soon as the change is received and SHOULD complete it within 500 ms for a local workspace

#### Scenario: Active session directory wins over view directory

- Given OpenCode is connected with session tabs enabled, an active session directory B, and a usable connected view directory V
- When Made receives integration state or V changes
- Then the explorer follows B, not V, and V does not replace B while the session remains active

#### Scenario: View directory ignored when session tabs are unavailable

- Given OpenCode is connected but reports session tabs unavailable and a usable-looking view directory
- When Made receives integration state
- Then Made keeps the degraded shell-cwd fallback, does not follow the view directory, and Diagnostics identifies the v1 tabs constraint

#### Scenario: Disconnected or no usable view directory

- Given integration is disconnected, or OpenCode reports no usable view directory
- When Made computes the workspace root
- Then the explorer resumes the latest known shell cwd, falling back to the launch folder only until cwd is known, and an old view or agent root does not override that fallback

#### Scenario: Unusable view directory

- Given OpenCode is connected with session tabs enabled and reports an absolute view directory that is missing or unreadable
- When Made receives integration state
- Then the unusable directory cannot become the root, the latest known shell cwd or launch folder remains usable, Diagnostics records the unusable view directory, and Made does not crash

#### Scenario: Invalid view path stays non-fatal

- Given OpenCode's Home/new-session view reports an empty, relative, NUL-bearing, traversal-bearing, or oversized path
- When the plugin builds integration state
- Then the invalid value is treated as absent, the plugin reports a non-fatal error without disconnecting, and Made follows the latest known shell cwd rather than an invalid view root

### Requirement: Worktree Awareness

Made MUST treat an OpenCode-managed worktree as the active workspace when the active session's working directory is that worktree. Made MUST make the worktree root, branch or worktree metadata, and active session inspectable in Diagnostics and the optional session map. When the user explicitly selects a sibling worktree to inspect in the explorer (`Worktree peek strip and return`), Made MUST temporarily display that worktree in the explorer and `REPOS` without changing the active session, terminal, or session-follow tracking of the session root across any follow source (shell cwd, OpenCode, Claude Code, Grok Build, Antigravity or Codex); any change to the owning session root, or removal of the peeked worktree, MUST clear that override and resume following the session root, while Diagnostics continues to expose the session root alongside the viewed worktree. Explorer root identity, worktree peek controls, and session-map presentation are owned by the UI spec. Made MUST NOT create, remove, merge, or otherwise manage worktrees.

#### Scenario: OpenCode-created worktree becomes active

- Given OpenCode creates a worktree and opens a session in it
- When that session becomes active
- Then the explorer shows the worktree root, its branch/worktree and active-session details are inspectable in Diagnostics and the optional session map, and the main checkout is not shown or modified

#### Scenario: Peeking a sibling worktree keeps session tracking intact

- Given an active session in worktree A and a sibling worktree B in the same repository
- When the user peeks worktree B in the explorer and later switches the active session to worktree C
- Then worktree B displays in the explorer while the session remains in A, Diagnostics reports A as the session root and B as the viewed worktree, and switching the active session to C clears the peek and follows C

#### Scenario: Worktree metadata unavailable

- Given the active directory is a worktree but its branch or worktree metadata cannot be read
- When Made displays the workspace
- Then the explorer still shows the worktree root, Diagnostics reports the active session and unknown metadata, and Made does not crash

#### Scenario: Worktree removal by OpenCode

- Given OpenCode removes the active worktree
- When Made receives the updated session state
- Then Made does not recreate the worktree, shows the root as unavailable, and keeps the terminal usable

### Requirement: Session Map

Made MUST provide optional session data for open OpenCode root-session tabs for the selected workspace only. The data MUST be scoped to that workspace and MUST NOT be confused with workspace tabs. The data MUST update when sessions open, close, or change active state, and MUST carry busy, attention, and unread state. Made SHOULD focus the selected session in that workspace's OpenCode instance when the user activates it from the session map. Initial visibility, tab presentation, badges, overflow, empty state, and focus-error presentation are owned by the UI spec.

#### Scenario: Multiple open sessions

- Given multiple OpenCode sessions are open in different worktrees
- When the session map is visible
- Then it lists every open root session with its title and path and marks exactly one active session

#### Scenario: Session closes

- Given an OpenCode session is closed
- When Made receives the updated state
- Then the session is removed from the map within 1 second and the active indication remains consistent

#### Scenario: Click focuses session

- Given the user activates a non-active session in the session map
- When the focus request succeeds
- Then OpenCode makes that session active and Made's explorer follows its directory

#### Scenario: Focus command fails

- Given the user activates a session that no longer exists or focus does not complete
- When the focus request fails or times out
- Then Made shows a non-blocking error, keeps the current workspace, and refreshes session state

### Requirement: Explorer Live Updates

While the explorer is visible, Made MUST reflect filesystem changes in the active root without requiring a manual refresh. A created file MUST appear in the explorer within 1 second, a deleted file MUST disappear from the explorer within 1 second, and a renamed file MUST remove the old path and show the new path. When the active root changes, Made MUST discard stale loads and events from the previous root so they cannot populate the new tree. An unreadable directory MUST show an error row and MUST NOT crash the explorer. Made SHOULD preserve expansion and selection where possible across updates. Manual-refresh absence and explorer chrome are owned by the UI spec.

#### Scenario: Created file appears

- Given the explorer is showing the active root
- When a user or agent creates a file
- Then the new file appears in the tree within 1 second

#### Scenario: Deleted file disappears

- Given a file is visible in the explorer
- When the file is deleted
- Then the file disappears from the tree within 1 second

#### Scenario: Renamed file updates

- Given a file is visible in the explorer
- When the file is renamed
- Then the old path disappears and the new path appears

#### Scenario: Active root switch discards stale events

- Given the explorer is switching to a new active root
- When a stale load or filesystem event from the previous root arrives
- Then the event cannot populate or modify the new tree

#### Scenario: Unreadable directory shows an error row

- Given a directory in the active root cannot be read
- When the explorer renders it
- Then the explorer shows an error row and does not crash

#### Scenario: Expansion and selection preserved

- Given the user has expanded directories and selected a file
- When a live update changes another part of the tree
- Then the expansion and selection are preserved where possible

### Requirement: Degraded Integration

OpenCode integration is optional. If it is unavailable, disabled, incompatible, disconnected, or OpenCode is missing or older than v2, Made MUST keep the terminal and explorer usable with shell-directory fallback as defined in Active Session Follow. Normal shell use and normal OpenCode exit MUST NOT be treated as an app-level degraded state. Attempted integration failures MUST remain inspectable with actionable reasons in Diagnostics; actual shell, filesystem, or user-action failures MUST retain contextual non-blocking feedback. Made MUST NOT crash or block terminal input. Made SHOULD reconnect automatically when integration becomes available, but MUST NOT launch OpenCode automatically. Made MUST launch OpenCode only when the user explicitly activates the OpenCode launch button of the Open workspace screen, which starts the detected executable directly as a new tab whose launch folder and explorer root are the effective launch path chosen on that screen. Routine chrome suppression is owned by the UI spec.

#### Scenario: Plugin unavailable

- Given the OpenCode integration is not present
- When the user uses OpenCode in the Made terminal
- Then the terminal remains fully usable, the explorer follows shell-directory fallback, and Diagnostics records integration unavailability

#### Scenario: OpenCode missing or older than v2

- Given OpenCode is not installed or the installed version is older than v2
- When the user tries to use the integration
- Then the terminal remains usable and Diagnostics provides an unavailable or unsupported integration state with an actionable reason

#### Scenario: OpenCode started with extension loading disabled

- Given OpenCode is started with extension loading disabled
- When Made cannot connect
- Then Diagnostics names disabled integration, shell follow continues, and Made does not crash

#### Scenario: Bridge disconnects mid-session

- Given integration was connected
- When the connection drops while OpenCode is still running
- Then Made resumes the latest known shell cwd (launch folder only if unknown), keeps the terminal usable, and records the disconnected reason in Diagnostics

#### Scenario: Incompatible protocol version

- Given the integration reports a protocol version Made does not support
- When Made receives it
- Then Made rejects the state, records unsupported integration in Diagnostics, and keeps the terminal and shell-following explorer usable

#### Scenario: OpenCode exits normally

- Given OpenCode exits normally
- When the integration disconnects
- Then Made resumes shell-directory fallback without treating the workspace as degraded and leaves the same shell usable for a new user-initiated launch

#### Scenario: Reconnect

- Given integration returns after a disconnect
- When a valid connection with session tabs enabled is established
- Then Diagnostics reports connected and Made resumes following the active session or, when no session is active and session tabs are enabled, the connected view directory in that workspace without applying stale connection state

#### Scenario: Session tabs unavailable

- Given OpenCode reports that session tabs are disabled
- When Made receives the state
- Then Diagnostics identifies the v1 tabs requirement, Made keeps the terminal and shell-following explorer usable, and Made does not follow the connected view directory

#### Scenario: Configuration composition fails

- Given Made cannot compose the per-launch OpenCode configuration without altering user files
- When OpenCode starts
- Then OpenCode can run without Made integration, Diagnostics reports the composition failure, shell use remains normal, and user files stay unchanged

### Requirement: Terminal Fidelity

The embedded terminal MUST run the real OpenCode v2 TUI and MUST support the terminal features it relies on: truecolor, alternate screen, mouse reporting, bracketed paste, resize, Unicode and emoji fallback, focus reporting, title updates, scrollback, selection, copy and paste, keyboard encoding, and basic IME composition.

#### Scenario: OpenCode TUI renders

- Given OpenCode v2 is installed
- When the user starts it in the Made terminal
- Then the OpenCode TUI renders in its alternate screen with correct truecolor output and layout and accepts keyboard input

#### Scenario: Resize

- Given OpenCode is running
- When the user resizes the Made window
- Then the TUI reflows without corruption and the terminal reports the new size to OpenCode

#### Scenario: Mouse

- Given OpenCode enables mouse reporting
- When the user clicks or scrolls in the terminal
- Then OpenCode receives the corresponding mouse events

#### Scenario: Bracketed paste

- Given the user pastes multiline text
- When the terminal sends the paste
- Then OpenCode receives it as a bracketed paste rather than as individual keystrokes

#### Scenario: Unicode and emoji

- Given the user enters CJK text or emoji
- When the terminal renders it
- Then glyphs and widths are correct or a documented fallback is used, and the TUI does not corrupt

#### Scenario: IME composition

- Given the user composes text with a basic IME
- When the composition is committed
- Then OpenCode receives the composed text exactly once and no duplicate characters appear

#### Scenario: Scrollback and copy

- Given scrollback contains earlier output
- When the user scrolls back, selects text, and copies it
- Then the selected text is placed on the system clipboard

#### Scenario: Title and focus reporting

- Given OpenCode changes the terminal title or focus state
- When the change occurs
- Then Made reflects the title and reports focus changes to OpenCode

### Requirement: OSC 52 clipboard copy

A program running in the terminal MUST be able to copy text to the system clipboard with OSC 52 (`ESC ] 52 ; <selector> ; <base64> BEL` or `ST`). Made MUST accept a store only for the clipboard selector `c` or an empty selector, which defaults to the clipboard; the `p` and `s` selectors MUST be ignored. The decoded payload MUST be valid UTF-8 of at most 1 MiB, matching the paste text limit; invalid base64, invalid UTF-8, and oversized payloads MUST be ignored without changing the clipboard. When several stores arrive before Made applies them, the latest one wins.

Made MUST refuse OSC 52 queries (`52;<selector>;?`): it MUST NOT read the system clipboard for the program and MUST NOT write a reply. OSC 52 text MUST NOT appear in logs, notices, or `Debug` output; logs MAY record its byte length. When the native clipboard is unavailable, Made MAY fall back to the UI toolkit's clipboard, as it does for selection copy.

#### Scenario: Program copies to the clipboard

- Given a TUI running in the terminal emits an OSC 52 store for the clipboard selector, terminated by BEL or ST, possibly split across output chunks
- When Made processes the output
- Then the decoded text is placed on the system clipboard once

#### Scenario: Oversized or non-clipboard store

- Given a program emits an OSC 52 store larger than 1 MiB, for the `p` or `s` selector, or with invalid base64 or UTF-8
- When Made processes the output
- Then the system clipboard is unchanged

#### Scenario: Clipboard query is refused

- Given a program emits an OSC 52 query `52;c;?`
- When Made processes the output
- Then Made does not read the system clipboard and writes no reply to the program

### Requirement: Clipboard image paste

When the system clipboard contains an image, Made MUST treat the image as the paste payload for both paste chords, even when the clipboard also contains text. The behavior MUST be available on macOS, Linux on X11 and Wayland, and Windows.

The default paste chord — `Cmd+V` on macOS and `Ctrl+V` elsewhere — MUST forward the `Ctrl+V` control byte (`0x16`) to the child process and MUST NOT paste image bytes, clipboard text, or a file path. The child program is responsible for reading the image from the system clipboard. When the clipboard contains no image, the default chord MUST keep the existing text behavior: UTF-8 text is pasted as bracketed paste when the child enabled bracketed paste, subject to the existing 1 MiB text limit and sanitization.

The fallback chord — `Cmd+Shift+V` on macOS and `Ctrl+Shift+V` elsewhere — MUST encode the clipboard image as PNG, save it in the app's private temporary directory under `clipboard-images/`, and paste the absolute file path as text through the existing bracketed-paste path. The fallback MUST NOT write the image into the workspace, overwrite an existing file, or follow a symlink. When the clipboard contains no image, the fallback chord MUST continue to paste text exactly like the default chord.

If the clipboard is empty or neither an image nor text can be read, Made MUST show a clear notice and MUST NOT paste text or write an image file. In native mode, when the image read fails and no text is readable, Made MAY forward Ctrl+V without an accompanying image payload; the same notice requirement applies. In path fallback mode, no payload is written.

An image larger than 128 MiB of RGBA data or larger than 16384 pixels on either side MUST NOT be encoded or saved by the path fallback; the fallback MUST report that nothing was pasted. Native mode MAY still forward Ctrl+V when the image read is rejected by these limits.

Clipboard image bytes and clipboard text MUST NOT appear in logs or user-facing notices. `Debug` output for a clipboard image MUST report dimensions and byte length only. On Unix, the saved PNG directory MUST be mode `0700` and each saved file MUST be mode `0600`; files MUST be created without overwriting an existing path and without following a symlink. The path handed to the application MUST be absolute and valid UTF-8; a non-UTF-8 path MUST be refused instead of pasted lossily.

#### Scenario: Native image paste in an agent TUI

- Given an agent TUI is running in the terminal and the clipboard contains only an image
- When the user presses Cmd+V on macOS or Ctrl+V elsewhere
- Then Made forwards the Ctrl+V control byte to the TUI, does not paste text, image bytes, or a path, and the TUI can read the clipboard image

#### Scenario: Native image paste shows no notice

- Given the clipboard contains an image
- When the user performs a native image paste
- Then Made forwards the Ctrl+V control byte and shows no notice

#### Scenario: Path fallback

- Given the clipboard contains an image
- When the user presses Cmd+Shift+V on macOS or Ctrl+Shift+V elsewhere
- Then a PNG with a valid signature is saved under the app's private temporary directory, its absolute path is pasted as bracketed text, and no workspace file is written

#### Scenario: Text-only paste remains unchanged

- Given the clipboard contains only text
- When the user presses either paste chord
- Then the text is pasted with the existing bracketed-paste behavior, subject to the existing limit and sanitization, and no image file is created

#### Scenario: Image wins over text

- Given the clipboard contains both text and an image
- When the user presses either paste chord
- Then the image is treated as the payload and the text is not pasted

#### Scenario: Empty or unreadable clipboard

- Given the clipboard is empty or both image and text reads fail
- When the user presses either paste chord
- Then Made shows a clear notice, does not panic, and pastes no text or image file; native mode may forward Ctrl+V as a last resort

#### Scenario: Oversized image

- Given the clipboard image exceeds the RGBA byte cap or the per-side pixel cap
- When the user presses the fallback chord
- Then Made refuses to encode or save it, shows that nothing was pasted, and does not create a file; a native paste may still forward Ctrl+V

#### Scenario: Private image storage

- Given the path fallback saves an image on Unix
- When the file and its directory are inspected
- Then the file is `0600`, the `clipboard-images` directory is `0700`, the file did not overwrite an existing path, and no image bytes or clipboard text appear in logs or Debug output

### Requirement: Clipboard image retention

Made MUST bound the app-generated PNGs kept under `clipboard-images/`. After each successful path-fallback save and when a workbench starts, Made MUST remove app-generated PNGs whose modification time is older than 7 days. After the age check, Made MUST keep at most 64 app-generated PNGs, removing the oldest first. The image saved by the current paste MUST survive that save's cleanup. Cleanup MUST consider only regular files whose names begin with `clipboard-` and end with `.png`; unrelated files and symlink entries MUST NOT be removed. Cleanup failures MUST NOT fail the paste, MUST NOT remove unrelated files, and MUST leave the saved path usable. Cleanup MUST NOT log image content and MUST NOT require a background task, configuration, or user-visible setting.

#### Scenario: Age-based cleanup

- Given `clipboard-images/` contains an app-generated PNG modified more than 7 days ago and a current app-generated PNG
- When a new image is saved through the path fallback
- Then the old PNG is removed, the current PNG remains, and the newly saved image exists

#### Scenario: Count cap

- Given `clipboard-images/` already contains 67 app-generated PNGs
- When a new image is saved through the path fallback
- Then at most 64 app-generated PNGs remain, the oldest ones were removed first, and the path returned for the new paste still exists

#### Scenario: Unrelated entries are preserved

- Given `clipboard-images/` contains an old app-generated PNG, an unrelated `other.png`, a `note.txt`, and a symlink whose name starts with `clipboard-`
- When cleanup runs
- Then only the old app-generated regular PNG is removed, and the unrelated file, text file, symlink, and its target remain

#### Scenario: Cleanup failure does not block the paste

- Given an app-generated PNG cannot be removed because the file or directory denies deletion
- When the path fallback saves a new image
- Then the new image is saved and its path remains usable, the cleanup error is not treated as a paste failure, and unrelated files remain untouched

### Requirement: Cross-Platform Delivery

Made MUST build from one source tree for macOS arm64, Linux x64 on X11 and Wayland, and Windows x64 using the native OpenCode v2 distribution. Platform-specific behavior MUST be isolated so the observable workflow is the same on every supported platform. The UI structure and responsive presentation are owned by the UI spec. The window frame is the one deliberate per-OS difference: the native macOS traffic lights over the integrated title bar versus the app-drawn Windows and Linux caption buttons (`Integrated Window Title Bar` in the UI spec); every panel, workflow and session-follow behavior stays the same. CI MUST produce development artifacts for every supported target.

#### Scenario: CI builds all targets

- Given a pull request
- When CI runs
- Then it produces development artifacts for macOS arm64, Linux x64, and Windows x64

#### Scenario: Linux X11 and Wayland

- Given a Linux x64 build
- When it runs under X11 and under Wayland
- Then the app starts, the terminal runs OpenCode, and session follow works in both display-server sessions, and the integrated title bar drags, maximizes and restores, and the window resizes from every edge, in both

#### Scenario: Windows native OpenCode

- Given a Windows x64 build
- When the user runs the native OpenCode v2 distribution
- Then the terminal, session follow, explorer, and preview work without a WSL dependency

#### Scenario: macOS

- Given a macOS build for arm64
- When the user runs OpenCode v2
- Then the terminal and session follow work

#### Scenario: No per-OS UI rewrite

- Given the supported platform builds
- When their UI is compared
- Then the same panels, workflows, and session-follow behavior are present, with no per-OS UI rewrite, and the only difference is the window frame: native traffic lights on macOS, app-drawn caption buttons on Windows and Linux

### Requirement: Security and Local-Only Integration

For local workspaces, Made MUST accept integration connections only over the loopback interface, on a randomly assigned port, authenticated by a per-workspace-instance secret. Credentials and routing MUST isolate workspace tabs: a valid client for one tab MUST NOT mutate, focus, replace the connection of, or disclose state from another tab. Made MUST reject unauthenticated or unauthorized clients before disclosing state. Made MUST NOT persistently modify user shell or OpenCode configuration files. Made MUST load integration code from an app-owned location. Made MUST restrict workspace-content reads to the owning tab's current root, paths the user explicitly selects and paths opened read-only under `Read-only files outside the workspace`, and MUST reject path traversal outside those roots; the local images a rendered document references under `Images in rendered documents` MUST be read only inside that document's owning root or another folder opened read-only under `Read-only files outside the workspace`. Workspace-content writes are only the explicit saves of `File View and Editing`, the explorer operations of `Explorer File Operations` and the confirmed discards of `Git view discard actions`, including their untracked-file deletions; Made MUST restrict them to the owning tab's current root, except the save of a document kept open across an automatic root change under `Unsaved Edits Protection`, which MUST stay confined to the root that owned that document, MUST reject traversal and symlink escapes for them, and MUST perform them only on an explicit user action in that tab. No integration client, terminal output, agent or session report, or remote server message MAY cause a workspace write. Git writes are limited to `Source control writes limited to branches`. The fetch of `Automatic fetch` is the one git write that runs without a user action, and only for a repository on which the user turned automatic fetch on; it MUST write only what `Git sync operations` allows a fetch to write (objects, remote-tracking references, new tags and git's own fetch bookkeeping), never a local branch, the index or a workspace file. Explicit folder selection, the default home workspace, and validated local cwd, session, or view-directory reports authorize root changes only for their owning local tab; they MUST NOT authorize arbitrary file reads or any write in other tabs. Read-only user configuration composition and app-owned resources remain separate from workspace-content reads. The integration bridge MUST NOT be reachable from non-loopback interfaces. SSH workspaces extend this local-only scope exclusively through the selected authenticated SSH authority as defined by SSH-02 and SSH-08; they MUST NOT require a publicly reachable bridge, accept remote reports as host paths or weaken local authentication/containment. Remote integration provisioning requires the consent and app-owned scope of SSH-06, with the trusted-helper and compromised-server limits of SSH-08.

#### Scenario: Unauthorized bridge client rejected

- Given the integration bridge is running
- When a client connects without the per-instance secret
- Then Made rejects the connection, discloses no session state, and records the rejection

#### Scenario: Non-loopback bind

- Given the integration bridge is listening for a local or SSH workspace
- When listening sockets on both machines are inspected
- Then integration endpoints are bound only to loopback and never a wildcard or external interface

#### Scenario: User config unchanged

- Given the user has an OpenCode configuration file on the selected machine
- When the user runs OpenCode in Made and the session ends
- Then the file's content is byte-for-byte unchanged and no Made-managed content was persisted into it

#### Scenario: Path traversal blocked

- Given a path outside the active root on the selected local authority or a trusted remote server/helper
- When a file request attempts traversal or a symlink escape without an explicit read grant
- Then the owning filesystem guard rejects the request and shows no content from outside the root; client-generated remote operations and response validation also enforce SSH-08, without claiming filesystem attestation for a compromised server/helper

#### Scenario: Plugin from app-owned path

- Given Made loads its integration code on the selected authority under an authorized provisioning workflow
- When the loaded location is inspected
- Then it resolves inside the app-owned installation or resource area and not inside the user's configuration directory

#### Scenario: Writes happen only on explicit user action

- Given a document with unsaved edits in one tab, a second tab, a connected integration client, and a terminal program printing control sequences
- When the client sends messages, the terminal output and session reports arrive, and the user switches tabs without saving
- Then no workspace file is written, created, renamed, moved or deleted, and no git write runs other than an automatic fetch, on a repository where the user turned automatic fetch on, that writes only what `Git sync operations` allows a fetch to write, until the user saves, starts an explorer operation, confirms a discard or starts a sync operation in the owning tab

#### Scenario: Write path traversal blocked

- Given a path outside the active root, a symlink inside the root pointing outside it, and a name containing `..` or a path separator
- When a save, create, rename, move, delete or discard would reach outside the root through any of them
- Then the owning filesystem guard refuses it, nothing outside the root is written or removed (other than a retained document's save in its owning root), and the tab stays usable

#### Scenario: Rendered documents read only inside their root

- Given a rendered Markdown document whose images and links point inside the root, outside it, through a symlink inside the root to a file outside it, and to a folder the user allowed read-only
- When the document renders and the user activates the links
- Then targets inside the owning root or an explicitly allowed read-only folder are read or opened as allowed, other outside targets are refused or asked under `Read-only files outside the workspace`, nothing is written, and no workspace file changes

### Requirement: Responsiveness and Lightness

Made MUST NOT use a webview runtime for its interface. The browser of a conversation (`specs/agent-browser.md`) is a separate program that runs only after it was used, and Made draws its pages itself. Extreme responsiveness and fluid interaction are base v1 acceptance criteria; Calm Editor visual quality is owned by the UI spec. Shell use, optional OpenCode, tab switching, preview roundtrip, and explorer hide/resize MUST NOT block input or perform synchronous tree/preview scans on the UI thread. On a supported reference machine, Made SHOULD meet these targets: startup to an interactive terminal and browsable explorer within 2 seconds for a 10,000-file workspace, reported cwd, active-session, or view-directory change to explorer update within 500 ms, terminal input-to-render within 50 ms, and sustained output at 60 frames per second without losing input. Hidden tabs and preview-covered terminals MUST consume bounded output and connection state without rendering hidden grids; activation MUST show current state without replaying an unbounded UI backlog. Evidence MUST distinguish automated/model and software-rendered checks from real hardware-accelerated GUI measurements, with machine, backend, workload, tab count and unverified platforms recorded; software evidence alone MUST NOT claim hardware smoothness.

#### Scenario: Startup budget

- Given a supported reference machine and a 10,000-file workspace
- When Made starts
- Then the terminal is interactive and the explorer is available for browsing within 2 seconds, excluding first-run OS prompts

#### Scenario: Session switch budget

- Given integration is connected
- When the active session changes
- Then the explorer updates within 500 ms

#### Scenario: Input latency

- Given OpenCode is running
- When the user presses a key
- Then the resulting terminal update is rendered within 50 ms under normal load

#### Scenario: Sustained output

- Given OpenCode produces sustained output
- When the user types and scrolls
- Then the terminal remains responsive, input is not lost, and rendering stays near 60 frames per second or degrades without blocking input

#### Scenario: No webview

- Given a running Made instance in which no browser was used
- When its process tree is inspected
- Then no webview or browser process is present

#### Scenario: Complete terminal-first performance evidence

- Given a documented reference machine, backend, a 10,000-file workspace and at least three live workspace tabs with sustained output in an inactive tab
- When real shell cd follow, optional OpenCode follow, tab switching, preview open/return and explorer hide/resize are measured and visually reviewed at both required window sizes
- Then evidence records startup, cwd/session-follow latency, input latency and frame pacing against the stated targets, verifies bounded hidden-tab processing with no hidden grid painting, and separates hardware GUI evidence from software/model checks and unverified platforms

### Requirement: Diagnostics

Made MUST expose optional integration status (inactive, connected, unavailable/degraded, or unsupported), the selected workspace identity, latest known shell cwd and cwd-reporting capability/reason, effective root and its source, active session or, when session tabs are enabled, connected view directory, workspace/worktree, integration version when connected, and access to integration logs in Diagnostics. Normal shell use MUST be inactive, not an app-level degraded state. Technical statuses, versions, branch/worktree metadata, watcher state, metrics and connection details MUST remain accessible without a debugger. User-action failures MUST remain discoverable. Logs and copied diagnostics MUST NOT contain workspace-instance secrets. Diagnostics panel layout, technical-detail placement, and routine chrome are owned by the UI spec.

Diagnostics logs MUST be bounded and retained as one active log plus one previous log. For current-version appends that take the app-owned lock, the active log MUST stay at most 1 MiB; Made MUST rotate before a write would exceed it. A mixed-version or non-cooperating writer can exceed this bound and is a documented residual. The previous log may exceed 1 MiB only when it preserves a legacy active file that was already oversized; its bytes MUST NOT be truncated, rewritten, or deleted. A single entry message MUST be capped at 4 KiB on a UTF-8 boundary with a visible truncation marker, retained log text MUST be capped at 512 KiB with oldest entries evicted before newer ones, at most 500 entries MUST be retained, and every record written to the active log MUST be smaller than 1 MiB. Every append MUST be serialized by an app-owned lock with a bounded wait. If the lock is unavailable or times out, or a required rotation cannot be performed safely, the append MUST be refused and the active and previous logs left untouched. Startup MUST keep a non-blocking warning for a legacy active log already above 1 MiB and for an unsafe previous-log or lock path. Write and rotation failures MUST be reported on stderr; Diagnostics shows a warning or error only while the app is still rendering (the startup warnings and any issue present before the window closes). Final-exit write failures are not visible in-app and remain a documented evidence gap.

#### Scenario: Connected diagnostics

- Given integration is connected
- When the user opens diagnostics
- Then Made shows connected status, the active session or connected view directory, the workspace or worktree path, and the integration version

#### Scenario: Connected diagnostics without a session

- Given integration is connected with session tabs enabled, no active session, and a usable connected view directory
- When the user opens diagnostics
- Then Made shows connected status, the connected view directory, the effective root and its source, and the integration version

#### Scenario: Degraded diagnostics

- Given integration is degraded
- When the user opens diagnostics
- Then Made shows the integration failure reason, owning workspace, latest shell cwd, effective root and its source, without treating the shell workspace as degraded

#### Scenario: Unsupported integration

- Given the integration is incompatible or unavailable
- When the user opens diagnostics
- Then Made shows an unsupported or unavailable status with an actionable reason

#### Scenario: Logs redact token

- Given integration logs are available
- When the user inspects them
- Then the per-instance secret is absent and the log entries identify the relevant session or connection

#### Scenario: Bounded log rotation preserves history

- Given the active diagnostics log is near 1 MiB and a current-version clean shutdown writes a record that takes the lock
- When that record would exceed 1 MiB
- Then the active log becomes the single previous log before the new record is appended, no existing bytes are truncated, rewritten, or deleted, the active log stays at most 1 MiB, and the previous log may exceed 1 MiB only when it preserves a legacy oversized file

#### Scenario: Oversized log content stays bounded

- Given a log entry message exceeds 4 KiB or retained log text would exceed 512 KiB
- When entries are recorded and Diagnostics is inspected or copied
- Then the message is truncated on a UTF-8 boundary with a marker, oldest entries are evicted before newer ones, at most 500 entries remain, and the record written to the active log stays below 1 MiB

#### Scenario: Log retention failure is reported

- Given the diagnostics log lock is unavailable or times out, the previous-log path is unsafe, or a required rotation fails
- When a diagnostics log record is written, including at final shutdown
- Then the record is refused, the active and previous logs are left untouched, the failure is reported on stderr, and Diagnostics shows an error only while the app is still rendering; final-exit failures are not visible in-app

#### Scenario: Legacy oversized log warning

- Given an existing active diagnostics log is above 1 MiB at startup
- When the workspace starts and Diagnostics is opened before shutdown
- Then a non-blocking warning states that it will be kept as the previous log on the next shutdown write, and future writes are not refused

#### Scenario: Unsafe log path warning

- Given the previous-log or lock path exists as a symlink or non-regular file at startup
- When the workspace starts and Diagnostics is opened before shutdown
- Then a non-blocking warning names the unsafe path and states that rotation or writes will be refused

#### Scenario: Shell-only diagnostics

- Given a shell-only workspace with supported or unsupported cwd reporting
- When the user opens Diagnostics
- Then its workspace identity, reporting capability/reason, latest shell cwd, effective root/source and inactive optional integration are inspectable and secrets are absent from displayed/copied logs

### Requirement: V1 Scope Boundary

<!-- specs/opencode-session-follow.md -->
Made MUST support Antigravity (`specs/antigravity-cli-session-follow.md`), Claude Code (`specs/claude-code-session-follow.md`), Codex (`specs/codex-cli-session-follow.md`), Grok Build (`specs/grok-session-follow.md`), and OpenCode v2. The `+` menu MUST be where Antigravity, Claude Code, Codex, Grok Build, and OpenCode are offered, each only when it is detected on PATH. Made MUST NOT integrate with any other agent TUI. Made MUST NOT require remote, SSH, or WSL-hosted Antigravity, Claude Code, Codex, Grok, or OpenCode. Made MUST NOT provide an AI or chat UI other than the chat mode of `specs/chat-view.md`, which shows conversations of these agents only, uses the user's own installation of each, and leaves its TUI available in the same tab. Made MUST NOT create, remove, merge, or orchestrate worktrees. Made MUST NOT require a separate Antigravity, Claude Code, Codex, Grok, or OpenCode server process, apart from the agent's own process or shared service that a tab in chat mode uses.

#### Scenario: Unsupported agent not offered

- Given the `+` menu
- When the user looks for agent integrations
- Then Antigravity, Claude Code, Codex, Grok Build, and OpenCode are the only agent rows the menu can offer, and ACP and other agent integrations are not presented

#### Scenario: No replacement chat UI

- Given the Made interface
- When the user looks for an AI or chat surface
- Then the only one is the chat mode of an agent tab, and the same tab offers the TUI of its Antigravity, Claude Code, Codex, Grok Build, or OpenCode conversation

#### Scenario: Worktree lifecycle remains outside Made

- Given a worktree
- When the user inspects Made's controls
- Then no create, remove, merge, or orchestration action is available in the OpenCode session surfaces (the Open workspace screen's worktree deletion and creation in `specs/made-ui-ux.md` are the only exceptions), and worktree changes appear only after OpenCode reports them

#### Scenario: Direct launch

- Given a user wants to use Antigravity, Claude Code, Codex, Grok, or OpenCode with Made
- When they run that command directly in the Made terminal
- Then follow works without Made starting a separate server or attach process, and the `+` menu does not replace that direct launch

### Requirement: File View and Editing

Made MUST open a file selected in the explorer in a file view owned by the workspace tab, shown in the full-left preview surface. A file whose content is valid UTF-8 (with or without a byte-order mark), is not detected as binary, and is within the documented 2 MiB size limit MUST open as an editable document; image, SVG and font files open as `Image, SVG and font view` defines. Binary files, invalid-UTF-8 files and files above the size limit that are not viewable media MUST show a clear, safe message instead of raw content and MUST NOT be editable. A file the user cannot write, including one on a read-only filesystem, MUST open read-only, with a visible read-only state and no save path.

Edits MUST stay in memory until the user saves explicitly. Made MUST NOT write a file automatically, on a timer, on focus loss, on close, on workspace or tab switch, or on any trigger other than an explicit Save action of the user: the Save control, Cmd+S on macOS or Ctrl+S on other platforms while the file view is the visible left surface, or the Save choice of an unsaved-changes prompt. Saving MUST write the document's exact current text: bytes the user did not edit, including a byte-order mark, line endings (LF, CRLF or mixed), tabs, trailing whitespace and the presence or absence of a final newline, MUST be preserved, and opening then saving without edits MUST leave the file byte-identical. A line break the user types MUST use the file's predominant line ending, or LF in a file that has none. A save MUST preserve the file's permissions and MUST either complete fully or leave the previous on-disk content intact; a failed save MUST keep the edits and the unsaved state and show the reason. Saving a document opened through a symlink whose target is inside the root MUST write the target and keep the link; a target outside the root MUST be refused under the path guard. A save MUST be refused with a clear message when the document exceeds the 2 MiB size limit.

The editor MUST support text selection, cut, copy and paste with the system clipboard while the editor has focus, and undo and redo of the document's edits since it was opened, reloaded or saved; the terminal's own clipboard and key semantics MUST stay unchanged. The terminal process MUST remain running and consume output while the file view is selected; hidden terminal input MUST NOT receive any file-view keystroke, including the save shortcut, and returning MUST restore the same live terminal without relaunch or lost output. Ctrl+S typed while the terminal has focus MUST still reach the terminal program as before. Reads and saves MUST run off the UI thread and carry the root generation; stale results MUST NOT be applied. While a document has no unsaved edits, Made MUST refresh it within 1 second when the file changes on disk, or show that it is stale, and MUST show an unavailable-file message when the file is deleted or becomes unreadable. A root change MUST clear a file view that has no unsaved edits, unless it is a retained document under `Unsaved Edits Protection`, and late reads MUST NOT restore old content; unsaved-edit, disk-conflict and root-change behavior with unsaved edits is defined by `Unsaved Edits Protection`. Full-left presentation, header controls, labels, media views and syntax highlighting are owned by the UI spec.

#### Scenario: Edit and save with the shortcut and the control

- Given a UTF-8 text file inside the active root is open in the file view
- When the user types a change and presses Cmd+S on macOS (Ctrl+S elsewhere), then types another change and activates the Save control
- Then each save writes the document's current text to the file, the unsaved state clears after each save, and the terminal received none of the keystrokes

#### Scenario: No automatic write

- Given a document with unsaved edits
- When the user switches to another workspace tab and back, hides and restores the explorer, shows the git view, and waits several minutes
- Then the file's bytes on disk are unchanged and the document still holds the edits

#### Scenario: Byte-exact round trip

- Given text files with a UTF-8 byte-order mark, CRLF line endings, mixed LF and CRLF line endings, tab indentation, trailing whitespace, and no final newline
- When each is opened and saved without edits, and separately when one line in the middle of each is changed and saved
- Then the unedited saves are byte-identical to the originals, and the edited saves differ only in the changed line, with a new line break typed in the CRLF file written as CRLF

#### Scenario: Binary, oversized and invalid-UTF-8 files

- Given a binary file, a text file above the 2 MiB size limit, and a file that is not valid UTF-8, none of them a viewable media type
- When the user selects each
- Then Made shows a clear binary, size-limit (with the file size) or encoding message, renders no raw content, offers no editing, and writes nothing

#### Scenario: Read-only file

- Given a text file the user has no permission to write, and a text file on a read-only filesystem
- When the user opens each
- Then the content shows read-only with the read-only state visible, no save path is offered, and the save shortcut writes nothing

#### Scenario: Failed save keeps the edits

- Given a document with unsaved edits whose file becomes unwritable, or whose filesystem runs out of space, before the user saves
- When the user saves
- Then the save fails with a clear reason, the on-disk file keeps its previous content intact, and the document keeps its edits and unsaved state

#### Scenario: Symlinked documents

- Given a symlink inside the root pointing to a text file inside the root, and a symlink inside the root pointing to a file outside the root
- When the user opens the first, edits and saves it, and selects the second
- Then the first save writes the target file and the symlink remains a symlink, and the second shows no content from outside the root and cannot be saved

#### Scenario: Oversized save refused

- Given a document whose edited text exceeds the 2 MiB size limit
- When the user saves
- Then the save is refused with a clear size message, nothing is written, and the edits are kept

#### Scenario: Clean document refreshes and disappears

- Given a document with no unsaved edits
- When the file changes on disk, and later the file is deleted
- Then the document shows the new content within 1 second or shows that it is stale, and after the deletion shows an unavailable-file message while the rest of the app stays usable

#### Scenario: Root change clears a clean file view

- Given a clean file view and an in-flight read under an old root
- When shell or OpenCode follow changes the owning root
- Then the file view is cleared to the terminal surface, the late read cannot restore old content, and no other workspace's file view is affected

#### Scenario: File view keeps terminal process and input isolated

- Given a running terminal command and a document open in the file view
- When the user types, pastes, undoes, saves with the shortcut and uses Escape while the file view is selected, the command keeps producing output, and the user then returns to the terminal and presses Ctrl+S
- Then the shell process stays alive, its output continues to be consumed, no file-view keystroke reached the hidden terminal, and the later Ctrl+S reaches the terminal program as before

### Requirement: Unsaved Edits Protection

While a document has unsaved edits, Made MUST show that state and MUST NOT discard the edits without the user's explicit choice. Closing the file view (its Close control or the close keyboard shortcut), selecting another file in the explorer or the git view, activating Refresh, closing the workspace tab and quitting the application MUST first ask the user to Save, Don't Save or Cancel. Cancel MUST leave everything unchanged; Don't Save MUST discard the edits and continue the action; Save MUST save and continue only when the save succeeds, and a failed or conflicting save MUST cancel the pending action and keep the edits. Quitting while documents in several workspaces have unsaved edits MUST ask once, naming every affected file, with Save All, Don't Save and Cancel. Switching workspace tabs, hiding or restoring the explorer, and showing the git view MUST NOT ask and MUST keep the edits.

When the file changes on disk while its document has unsaved edits, Made MUST NOT replace the edits; it MUST show that the file changed on disk and offer Reload, which discards the edits and loads the disk version, and Keep my edits. A save MUST NOT silently overwrite a file that changed on disk since the document was opened, reloaded or last saved: Made MUST ask whether to overwrite the disk version or cancel. When the file is deleted or renamed away on disk while its document has unsaved edits, Made MUST keep the edits and show that the file no longer exists, and Save MUST recreate the file at its path when its folder still exists inside the root. When the user renames or moves the open file, or a folder that contains it, through the explorer, the file view MUST follow the new path and keep its edits. When the user deletes the open file, or a folder that contains it, through the explorer while it has unsaved edits, the delete confirmation MUST state that the unsaved edits will be lost.

When the explorer root changes automatically (shell `cd`, agent session follow or view-directory follow) while the document has unsaved edits, the file view MUST stay open on that file and MUST remain saveable to its original path until the user saves or discards the edits, while the explorer shows the new root. Such a save MUST stay confined to the root that owned the file when it was opened, under that root's guard checks, and MUST keep the disk-change and save-conflict rules above. Such a document is the tab's retained document. Once its edits are saved or discarded, it MUST stay open as a clean view of that file until the user closes or replaces it. The clean retained view MUST keep the Copy path shortcut (copying the original path) and Refresh (reloading from the original path), and MUST allow further edits and saves to the same original path under the same confinement and the same rules of this requirement. Close MUST return to the terminal. Selecting a file in the explorer, which now shows the new root, or in the git view MUST replace the retained document as any file view is replaced, asking first only while it has unsaved edits. Closing the tab and quitting ask as above only while it has unsaved edits. Each tab has at most one retained document, and a later automatic root change leaves it open, clean or dirty.

Unsaved edits are not preserved across an application crash or a forced termination.

#### Scenario: Closing with unsaved edits

- Given a document with unsaved edits
- When the user activates Close and chooses Cancel, then activates Close and chooses Save, and, after a new edit, activates Close and chooses Don't Save
- Then Cancel leaves the file view and the edits unchanged, Save writes the file and returns to the terminal, and Don't Save returns to the terminal without writing and the file keeps its saved content

#### Scenario: Selecting another file with unsaved edits

- Given a document with unsaved edits and another file in the explorer, and a changed file in the git view
- When the user selects the other file in the explorer, and separately activates the changed file in the git view
- Then each time Made asks to Save, Don't Save or Cancel before replacing the file view, and Cancel keeps the original document and its edits

#### Scenario: A failed save in the prompt cancels the action

- Given a document with unsaved edits whose file has become unwritable
- When the user closes the file view and chooses Save
- Then the save fails with its reason, the file view stays open, and the edits are kept

#### Scenario: Closing the tab or quitting with unsaved edits

- Given two workspace tabs, each with a document with unsaved edits
- When the user closes one tab, and later quits the application
- Then closing the tab asks for that tab's file, and quitting asks once naming both files with Save All, Don't Save and Cancel, and Cancel keeps the application and both documents open

#### Scenario: Switching workspace keeps edits without asking

- Given a document with unsaved edits in one workspace tab
- When the user switches to another workspace tab and back, and hides and restores the explorer
- Then no prompt appears and the document still holds its edits and unsaved state

#### Scenario: Disk change while editing

- Given a document with unsaved edits
- When another process changes the file on disk
- Then the edits stay in the document, Made shows that the file changed on disk with Reload and Keep my edits, Reload replaces the document with the disk version, and Keep my edits keeps the edits

#### Scenario: Save after a disk change asks before overwriting

- Given a document with unsaved edits whose file changed on disk after it was opened, and the user chose Keep my edits
- When the user saves
- Then Made asks whether to overwrite the disk version or cancel, overwrite writes the document, and cancel writes nothing and keeps the edits

#### Scenario: File deleted on disk while editing

- Given a document with unsaved edits
- When another process deletes the file, and the user then saves
- Then Made keeps the edits and shows that the file no longer exists, and the save recreates the file at its path with the document's text

#### Scenario: Explorer rename follows the open file

- Given a document with unsaved edits
- When the user renames that file, and then moves its folder to another folder, through the explorer
- Then the file view follows each new path, keeps its edits, and a later save writes the file at its current path

#### Scenario: Explorer delete warns about unsaved edits

- Given a document with unsaved edits
- When the user starts deleting that file, and separately its parent folder, through the explorer
- Then each delete confirmation states that the unsaved edits will be lost, and cancelling keeps the file and the edits

#### Scenario: Automatic root change keeps unsaved edits

- Given a document with unsaved edits under root `/w/a`
- When the shell runs `cd /w/b`, the explorer shows `/w/b`, and the user then saves with the shortcut
- Then the file view stays open on the original file with its edits during the root change, the save writes the file at its original path under `/w/a`, nothing under `/w/b` is written, and after the save the file view stays open as a clean view of the original file

#### Scenario: Retained document stays open after save or discard

- Given a document with unsaved edits kept open after an automatic root change from `/w/a` to `/w/b`
- When the user activates Refresh and chooses Don't Save, copies the path, edits again and saves, the shell then runs `cd /w/c`, and the user activates Close
- Then Don't Save discards the edits and reloads the file from its original path under `/w/a` with the view staying open, the copied path is that original path, the second save writes the original path and nothing under `/w/b` or `/w/c`, the later root change leaves the clean view open, and Close returns to the terminal with the explorer on `/w/c`

#### Scenario: New-root selection replaces a retained document

- Given a clean retained document of a file under `/w/a` while the explorer shows `/w/b`, and later the same retained document with unsaved edits
- When the user selects a file under `/w/b` in the explorer in each case
- Then the clean retained document is replaced by the selected file without a prompt, and with unsaved edits Made first asks to Save, Don't Save or Cancel, where Cancel keeps the retained document and its edits

#### Scenario: Refresh with unsaved edits asks first

- Given a document with unsaved edits
- When the user activates Refresh
- Then Made asks to Save, Don't Save or Cancel before reloading, and Cancel keeps the edits

### Requirement: Explorer File Operations

Made MUST let the user create a file, create a folder, rename an entry, delete an entry and move an entry by drag and drop in the explorer file tree of the owning workspace tab, for files, folders and symlink entries. Each operation MUST run only on an explicit user action, off the UI thread, and MUST apply only inside the owning tab's current root: the source, the target and the parent of every created or destination path MUST resolve inside the root under the canonical path guard, a path whose symlinked ancestor resolves outside the root MUST be refused, and the root itself MUST NOT be renamed, moved or deleted. Rename, move and delete of a symlink MUST act on the link itself and MUST NOT follow it.

A new name MUST be one non-empty path component. A name that is `.` or `..`, contains a path separator or a NUL character, or cannot be represented on the filesystem that holds the root (on Windows: reserved device names, the characters `<>:"|?*`, control characters, and trailing dots or spaces) MUST be refused with its reason before anything is written. An operation MUST NOT overwrite or merge with an existing entry: when the destination name already exists, including a name that differs only by letter case on a case-insensitive filesystem, it MUST be refused with its reason. A rename that changes only the letter case of the same entry MUST succeed.

On a local workspace whose location has a usable trash, Delete MUST move the entry, including a folder with all its contents, to the operating system's trash (the macOS Trash, the Windows Recycle Bin, or the freedesktop.org trash on Linux), from where the user can restore it, and MUST NOT delete permanently. On a local workspace whose location has no usable trash, and on every SSH workspace, Delete MUST delete permanently under the rules of the next paragraphs, as SSH-03 states for SSH. Delete MUST require confirmation. A move MUST be refused when the destination is the entry itself or one of its descendants; a move onto the entry's current folder MUST do nothing. A move whose destination is on another filesystem MUST be refused with its reason rather than copied.

A permanent deletion MUST remove the entry, including a folder with all its contents, only inside the owning tab's current root, MUST treat every symlink, including one inside a deleted folder, as the link itself, judging and removing it as a link and never following it, so that nothing outside the root is removed, and, when it fails partway, MUST report that part of the entry remains, because a partial deletion cannot be rolled back. When the trash is found unavailable only after the user confirmed a move to the trash, nothing MUST have been removed, and Made MUST NOT delete until the user has given the confirmation that the rules below require for that entry.

A permanent deletion is recoverable from git only when the entry is inside a git working tree and everything the deletion would remove is recoverable from it: every file and symlink under the entry is tracked, has no staged or unstaged modification, is not conflicted and is not flagged assume-unchanged or skip-worktree, nothing under the entry is untracked or ignored, and a folder is recoverable only if all of its contents are. A folder that is empty, or that contains an empty folder, is not recoverable, because git does not record empty folders. A deletion MUST be treated as not recoverable when the entry is outside every git working tree, when the entry is, contains or lies inside a submodule, and whenever recoverability cannot be determined: git is unavailable, the status read fails, is refused under `Hardened read-only git reads` or exceeds its bounds, or, on an SSH workspace, the connection is lost before the result arrives. A symlink MUST be judged as the link, never by its target. The determination MUST read those flags, because git status reports a flagged file as unmodified whatever its content, and MUST use only the hardened read-only git reads, locally or on the remote authority, MUST NOT perform any git write, MUST finish before the deletion can be confirmed, and MUST be repeated after the confirmation and before anything is removed; when the repetition is not recoverable and the first determination was, nothing MUST be removed and the confirmation for a deletion that is not recoverable MUST be shown instead.

A permanent deletion that is recoverable from git MUST need only the ordinary delete confirmation of `Explorer file operation presentation`, without a statement that the deletion is permanent. Every other permanent deletion MUST first be confirmed with an explicit statement that the deletion is permanent and cannot be undone.

A failed operation, such as permission denied, a read-only filesystem, a source that vanished or a name taken concurrently, MUST leave the disk unchanged by Made, keep the tree usable and show the reason without blocking other work. On a root with Windows name rules, a rename or a move that the operating system denies, or refuses because another program has the file open and shares it with nobody, MUST be tried again for a short bounded time of less than a second, because a listing, a preview or a virus scanner that holds an entry goes away in that time; each try is the whole operation with all of its checks, and one that stays denied fails like any other. On every platform, a local file that any tab's file view shows MUST NOT by itself keep a folder above it from being renamed, moved or deleted through Made: the operation MUST be possible while that file is shown, with unsaved edits or without, and the file MUST be watched again afterwards, at its new place in the tab that renamed or moved it and at its old place after a failure. A change on disk in that time MUST be noticed. A file that another tab shows MUST be reported as gone there when its folder was renamed, moved or deleted, with unsaved edits kept, and MUST be shown and watched again when the folder is back. The result MUST appear in the tree within the live-update budget of `Explorer Live Updates`: a created folder MUST be expanded and selected, a created file MUST be selected and opened in the file view (subject to `Unsaved Edits Protection` for the document it replaces), and a renamed or moved entry MUST stay selected at its new path, with a moved folder keeping its expansion. A result for a previous root generation MUST NOT be applied to the current tree. File operations and saves MUST NOT invoke git, except for the read-only determination of a permanent deletion above; a renamed tracked file appears in the git view as git reports it.

#### Scenario: Create a file and a folder

- Given a selected folder, then a selected file inside a subfolder, then no selection
- When the user creates a file named `notes.md` in each case, and creates a folder named `assets`
- Then the file is created in the selected folder, in the selected file's folder, and in the root respectively, each new file is selected and opened as an empty editable document, and the new folder is created, expanded and selected

#### Scenario: Invalid names are refused

- Given a folder in the tree
- When the user tries to create or rename an entry to an empty name, `.`, `..`, `a/b`, `../escape`, a name with a NUL character, and on Windows `CON`, `a:b` and `name.`
- Then each is refused with its reason before anything is written, and no file or folder appears inside or outside the root

#### Scenario: Name collisions are refused

- Given a folder containing `Readme.md` and `docs/`, on a case-sensitive and on a case-insensitive filesystem
- When the user creates `Readme.md`, renames `docs` to `Readme.md`, moves another `Readme.md` into that folder, and on the case-insensitive filesystem creates `README.md`
- Then each is refused with a name-taken reason and no entry is overwritten, merged or renamed

#### Scenario: Case-only rename

- Given `readme.md` on a case-insensitive filesystem
- When the user renames it to `README.md`
- Then the entry is renamed to `README.md` and its content is unchanged

#### Scenario: Rename a folder keeps its state

- Given an expanded folder with an expanded subfolder and a selected child
- When the user renames the folder
- Then the folder appears under its new name with its expansion kept, and the renamed entry is selected

#### Scenario: Delete moves to the trash

- Given a file and a non-empty folder inside the root of a local workspace
- When the user deletes each and confirms
- Then each disappears from the tree within the live-update budget, each can be restored from the operating system's trash with its contents, and nothing was deleted permanently

#### Scenario: Git-recoverable delete without a trash

- Given a local workspace on a location with no usable trash, inside a git working tree, with a tracked file that has no staged or unstaged modification and a folder whose files are all tracked and unmodified
- When the user deletes each and confirms the delete confirmation
- Then each is removed within the live-update budget without any statement that the deletion is permanent, git reports its files as deleted with the committed content intact, and git's index is unchanged by Made

#### Scenario: Delete not recoverable from git without a trash

- Given the same location and working tree with an untracked file, an ignored file, a tracked file with an unstaged modification, a tracked file with a staged modification, a conflicted file, and a tracked file flagged assume-unchanged or skip-worktree whose content differs from the commit
- When the user deletes each
- Then each requires the confirmation stating that the deletion is permanent and cannot be undone, nothing is removed before it is given, and cancelling leaves the entry and its contents unchanged

#### Scenario: A folder is recoverable only if all its contents are

- Given the same location and working tree with a folder of tracked unmodified files that also holds one untracked file, another that also holds one ignored file, and another that also holds an empty folder
- When the user deletes each
- Then each requires the confirmation stating that the deletion is permanent and cannot be undone, and after it is given the whole folder is removed

#### Scenario: Outside a repository or recoverability undetermined

- Given a location with no usable trash and a file outside every git working tree, a tracked unmodified file while git is not installed, a tracked unmodified file while the status read fails or exceeds its bounds, and a folder containing submodule content
- When the user deletes each
- Then each requires the confirmation stating that the deletion is permanent and cannot be undone, and no deletion proceeds on an assumption of recoverability

#### Scenario: Symlinks are judged as the link

- Given a location with no usable trash and, in a git working tree, a tracked unmodified symlink to an untracked file outside the root, an untracked symlink to a tracked file, and a tracked unmodified folder holding a tracked unmodified symlink to a folder outside the root
- When the user deletes each and gives the confirmation that applies
- Then the first and the third need only the ordinary delete confirmation, the second requires the permanent-deletion confirmation, only links and inside-root entries are removed, and the outside files and folders and their contents remain

#### Scenario: Change between the check and the deletion

- Given a location with no usable trash and a tracked unmodified file whose ordinary delete confirmation is open
- When the file is modified outside Made and the user then confirms
- Then nothing is removed and the confirmation stating that the deletion is permanent and cannot be undone is shown instead

#### Scenario: Trash found unavailable after confirming

- Given a local workspace whose trash move fails because the trash is unavailable, and a file in a git working tree
- When the user confirms the move to the trash
- Then nothing is removed, the confirmation that applies to a permanent deletion of that file is shown, and the file is removed only after the user gives it

#### Scenario: Permanent deletion that fails partway

- Given a location with no usable trash and a folder containing a child that cannot be removed
- When the user gives the confirmation that applies
- Then the entries that could be removed are gone, the rest remain, and the notice says that part of the entry remains

#### Scenario: Move by drag and drop

- Given a file and a folder in the tree and another folder `target`
- When the user drags the file onto `target`, drags the folder onto a file row inside `target`, and drags an entry onto the empty tree area
- Then the file moves into `target`, the folder moves into that file's folder, the last entry moves to the root, and each moved entry stays selected at its new path

#### Scenario: Invalid drops do nothing

- Given a folder `a` with a subfolder `a/b`
- When the user drops `a` onto itself, onto `a/b`, and drops `a/b` onto `a`
- Then the first two are refused with no change, the third changes nothing, and nothing is written

#### Scenario: Move across filesystems is refused

- Given the root contains a mount point of another filesystem
- When the user drags a file onto a folder on that other filesystem
- Then the move is refused with its reason, and the file stays where it was with nothing copied

#### Scenario: Path guard rejects escapes

- Given a symlink inside the root pointing to a folder outside the root, and a symlink inside the root pointing to a file outside the root
- When the user creates a file inside the symlinked folder, drags an entry onto it, renames the file symlink, and deletes it
- Then creating and moving into the outside folder are refused and nothing is written outside the root, and renaming and deleting the file symlink act on the link only, leaving the outside file unchanged

#### Scenario: The root cannot be renamed, moved or deleted

- Given the explorer showing the root
- When the user looks for rename, delete or move actions for the root
- Then none is offered, and no operation changes the root folder itself

#### Scenario: Failures leave the disk unchanged

- Given a folder without write permission and a file that another process deletes after the user selected it
- When the user creates a file in the folder, and renames the vanished file
- Then each fails with its reason, nothing else changes on disk, and the tree and terminal stay usable

#### Scenario: Rename and move wait for a passing reader on a Windows root

- Given a root with Windows name rules and an expanded folder whose rename is denied while something holds it, first for a moment and then for good, and the same denial on a root with POSIX name rules
- When the user renames the folder, and in another case drags it to another folder
- Then the first is renamed or moved once what held it is gone, with no notice; the rename that stays denied ends after a few tries with a notice that says why and changes nothing, and works later; on the POSIX root, and for any other failure, there is one try only

#### Scenario: Folder above a shown file is renamed, moved or deleted

- Given a shown file two levels below a folder, without and with unsaved edits, and scrolled in one case
- When the user renames or moves a folder above it, moves the folder to the trash or deletes it permanently, and in other cases the operation is refused or fails while the file changes on disk
- Then the operation works while the file is shown; after a rename or move the file stays shown at its new path, where it was scrolled, with its edits, and a later change on disk is noticed; after a deletion nothing is watched there; and after a failure the file is watched at its old path and the change is noticed

#### Scenario: Shown file of another tab

- Given two tabs on one root, of which the second shows a file, without and with unsaved edits
- When the first renames a folder above it and later back, or moves it to the trash and another program puts it back
- Then the second tab says that the file is gone, or keeps its unsaved edits with a notice, and once the folder is back shows the file again, with no notice, and notices a later change on disk, also when it did not look in between

#### Scenario: Stale results are not applied

- Given a file operation in flight
- When shell follow changes the explorer root before it completes
- Then its result does not change the new root's tree or selection, and the new tree shows only the new root's current files

#### Scenario: File operations do not stage

- Given a tracked file in a git worktree
- When the user renames it through the explorer
- Then git's index is unchanged by Made, and the git view shows the change as git reports it

### Requirement: Read-only files outside the workspace

Made MUST let the user open an existing file named by the chat (an image, an artifact, or a file reference in an answer) or by a relative link of a rendered document when its canonical path is outside the owning tab's current root. The file MUST open in Made's existing file view as an image, SVG, font or text preview, and text MUST be read-only: editing, saving, refreshing into a write path, explorer operations and every workspace write MUST stay refused for paths outside the tab's root or its retained owning root. The read MUST still reject traversal, symlink escapes, non-regular files, invalid UTF-8 as a document and binary content as text, and MUST keep the existing preview and media size caps.

A canonical path inside one of the supported TUIs' root folders MUST open without a question. The root folders are the user's Antigravity, Claude Code, Codex, Grok Build and OpenCode data/config roots on the owned machine (`~/.gemini`, `~/.claude` or `CLAUDE_CONFIG_DIR`, `~/.codex` or `CODEX_HOME`, `~/.grok` or `GROK_HOME`, and the XDG OpenCode data/config folders), including every descendant.

For any other folder outside the root, Made MUST ask the user before reading or showing any content, naming the folder and saying that the file opens read-only for the session. Allowing that folder MUST open the file and MUST remember the allow for every file under that canonical folder for as long as Made is open, in every local tab; declining MUST remember the refusal for that canonical folder in the same scope and MUST show no content. A refusal MUST hold for every way to a file of that folder (its name, a link or an image of a rendered document, an image of the chat), also after a folder above it is allowed. It MUST NOT reach a TUI root folder below the declined one. A remembered allow or refusal MUST NOT be written to disk and MUST NOT extend to another SSH server. On SSH, the answer is remembered per server and folder for as long as Made is open.

#### Scenario: Agent image outside the workspace opens
- Given a local chat whose answer or artifact panel names an existing PNG under an outside folder that the user allows
- When the user activates the image
- Then the image opens in the file view read-only, no workspace file is written, and a second image in the same folder opens without another question

#### Scenario: Known TUI folders open directly
- Given an existing PNG under the Antigravity `~/.gemini/antigravity-cli/brain/...` folder, a Codex generated image under `~/.codex`, or a file under any other supported TUI's configured root folder
- When the user activates it in a local chat or artifact panel
- Then it opens read-only without a confirmation

#### Scenario: Unknown folder asks and remembers
- Given an existing file outside the workspace and outside the TUI roots, in a folder not yet answered for this session
- When the user activates it and chooses Cancel
- Then no content is shown and the folder is asked for again only after Made restarts; when the user activates it again after choosing Allow, it opens read-only and later files in that folder open without asking

#### Scenario: A refusal holds below an allowed folder
- Given the user declined an outside folder and then allowed the folder above it, locally or on a server
- When a rendered document of the allowed folder links to a file of the declined one or embeds an image of it
- Then the link gives the same answer as opening the file by name, the image is not shown and no content of the declined folder is read

#### Scenario: A refusal above the TUI folders leaves them
- Given the user declined a file of the home folder, locally or on a server
- When the user opens a plan under `~/.claude` that embeds an image beside it
- Then the plan opens without a question and its image is shown

#### Scenario: Writes outside the workspace stay blocked
- Given an outside text file opened read-only with an allowed folder
- When the user tries to save or starts an explorer file operation on it
- Then the write is refused and nothing outside the workspace is created, changed or deleted
