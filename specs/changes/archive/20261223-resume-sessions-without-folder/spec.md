# Change Spec: resume-sessions-without-folder

Domains: `made-ui-ux` (Open Workspace Session Resume, Workspace tab tooltip) and `ssh-remote-workspaces` (SSH-11, SSH-12).

## MODIFIED Requirements

### Requirement: Open Workspace Session Resume

Activating a session row, with one click or with Enter, MUST open that session: a new tab on the same host whose child is the program the session came from, started directly with no shell first, resuming exactly that session by its identifier, with the session's own folder as launch folder and explorer root. The folder, worktree and host selections of the folder side MUST NOT affect it. No further selection surface MUST be shown, the current tab MUST keep running, and the screen MUST close when the launch starts, as for a launch button. Only one session MUST be opened by one activation, including a double click.

A resume launch MUST be the program's direct launch in everything but its arguments: the same resolved executable, environment contribution, plugin loading, session follow, tab presentation and exit behavior, on Local and on SSH. Its arguments MUST be only the program's documented resume option and the session identifier, each passed as a separate argument and never through a shell. A direct launch argument that opens another view, such as Grok Build's `dashboard`, MUST NOT be added. An identifier that is not 1 to 128 ASCII letters, digits, `-` or `_`, or that starts with `-`, MUST make the session unlisted. Launch buttons, tab-menu launches and programs typed in a shell MUST NOT be affected by this requirement.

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

### Requirement: Remote Open workspace browsing and Git parity (SSH-12)

When the user selects an SSH host on the Open workspace screen, Made MUST connect to that server under the SSH-01 authentication and host-trust rules: an unknown host MUST show the OpenSSH fingerprint and require explicit approval, a changed trusted key MUST be refused, interactive prompts MUST work, and cancelling MUST stop only that attempt while the screen, Local and every tab stay usable. Browsing MUST use the server's companion helper under the existing SSH-06 per-server/version staging consent; when consent is needed it MUST be requested with the existing consent flow, and refusal MUST write nothing and show an actionable non-blocking reason in the screen's notice line while the host stays listed and selectable. Every connection, consent, staging, browse-open and browse-operation failure MUST be shown in that notice line as `Open Workspace Screen` defines.

Remote browsing MUST be an explicit grant scoped to one screen instance and one server user, separate from every tab's root grant. It MUST permit only: listing a directory's entries with their kinds (the screen shows folders) under the 1000-entry cap, checking that an absolute path is an existing readable directory for the address bar and for launch, and the existing read-only Git operations (top level, branch, git and common directory, worktree list, commit id and subject, status) for the launch target and for the worktree paths the repository reports, each hardened as `Hardened read-only git reads` requires, with at most one git read of the grant in flight at a time. It MUST also permit deleting one linked worktree the user confirmed, as `Open Workspace Git Indicator and Worktrees` defines, and, for `Open Workspace New Worktree`, reading the branch list of the launch target's repository with the hardened branch-list read and creating one worktree the user asked for, at the path the server derives, with at most one such write of the grant in flight. It MUST also permit reading the session list of the integrated programs detected on that server, for that server user, by the companion on the server and within `Session list reading boundary` of the UI spec, with at most one such read of the grant in flight, and checking, before a session is opened, whether its folder is a readable directory, is missing or is not readable, and that its program is present, without starting it. It MUST also permit deleting one listed session the user confirmed, by its program and identifier only, on the server and as `Open Workspace Session Deletion` of the UI spec defines, with at most one such deletion of the grant in flight and without holding up other requests. It MUST also permit asking the sources of `Active session sources` of the UI spec what is active, with at most one such request per program of the grant in flight and without holding up other requests, stopping the session of such a deletion as `Active session deletion` defines, and opening a tab attached to an active session after the folder and program check above. Except for that reading, whose only result is the list, it MUST NOT read or preview file contents, and, those writes apart, it MUST NOT write anything outside app-owned remote storage, start a terminal session or a TUI, or apply results to any tab. The grant MUST end when the screen closes, another host is selected, or the server record is removed; ending it MUST NOT affect any tab on that server. The session list reply MUST carry only the fields that boundary names plus whether each folder is a readable directory, MUST be limited to 200 sessions with bounded text, and MUST be validated again by the client, including every identifier; the reply about active sessions MUST carry only the fields that `Active session sources` allows, for at most 100 sessions, under the same bounds and checks; the server's clock MUST NOT distort ages by more than the difference the client can correct from the reply. Every path MUST be validated on the remote authority and MUST NOT be canonicalized, opened or resolved against the host filesystem; server-supplied names and paths MUST be displayed sanitized and never executed or used as options. Requests and replies MUST be bounded; malformed, oversized or stale replies (previous host, connection epoch, root or launch target) MUST be discarded without blocking the UI.

Remote Open workspace work MUST be asynchronous and bounded under SSH-09: a slow, stalled or failed server MUST NOT block selecting Local or another host, keyboard navigation, Escape/Close, or input, tab switching and Explorer controls in existing workspaces. The git indicator, Worktrees list, preselection, change pills, missing-worktree handling and read-only rules of the UI spec MUST apply to SSH hosts using metadata read on the remote authority, with no remote write and no worktree management other than that deletion and that creation; missing remote git or a non-repository MUST degrade as locally. A remote launch from the screen MUST bind the new tab to that server and the effective launch path, which MUST be revalidated on the server at launch; a directory that vanished or became unreadable MUST cause a contextual failure with no local execution and no other server substituted, except that a listed session whose folder vanished opens as below.

Opening a listed session of an SSH host MUST follow `Open Workspace Session Resume` of the UI spec: the program detected on that server is started there, in the session's folder or, when that one no longer exists, in the home folder of the server's user, and both the folder and the program are checked on the server before the launch, as that program's SSH launch with only its resume arguments. The new tab MUST have the persistence, reattachment, exit and follow-up shell behavior of that SSH launch; a reattachment MUST NOT start the session again. A companion that lacks the session list or the resume launch MUST yield the existing SSH-06 update-required state in the sessions side, never a launch without the session, and MUST leave browsing and launching as they are.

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

- Given in turn a companion without session support, a folder that became unreadable on the server after listing, a stalled session read and a hostile reply with 10,000 sessions, option-like identifiers and escape sequences in titles
- When the user opens the sessions side and activates a row where there is one
- Then the side asks for the update, the launch fails in the notice line with nothing started, the read fails after its limit while folders stay browsable, and the hostile reply is rejected within bounded work

### Requirement: Remote Claude Code launch and status (SSH-11)

Remote Claude Code support MUST mirror the local Claude Code contract of `specs/claude-code-session-follow.md` for these flows: `Claude Code presence`, `Claude Code launch`, `Program status protocol in the terminal`, the session-only plugin and its `Claude Code session events`, `Claude Code session ownership and liveness`, `Claude Code explorer follow and precedence` including `/cd` follow through `claude agents --json`, `Claude Code agent-view session follow`, `Claude Code tab presentation` including the hook-derived session title and status fallback, `Claude Code channel fallback`, the `Claude Code diagnostics row` and `Claude Code privacy and observation boundary`. In that mirror, "local tab" means the remote tab, the tab's terminal process is the remote managed terminal process that SSH-07's supervisor owns, process ancestry, liveness and the listing are evaluated on the owning server, and every directory is a remote path of that server; the deltas below take precedence over the local wording. Remote claude detection MUST be the same bounded metadata-only remote PATH lookup as SSH-01: it MUST ignore empty and relative PATH entries, MUST NOT spawn claude, MUST NOT check a version, MUST NOT install or load a plugin, and MUST NOT delay terminal or explorer startup.

Choosing `Claude Code SSH` MUST start the detected remote claude absolute path with no arguments directly as a new tab bound to that server and its selected remote directory, with no shell first and no separate folder picker, while the current tab keeps running; that launch MUST NOT receive OpenCode's plugin environment and MUST NOT add any command-line argument; a session opened under SSH-12 starts the same way with only its resume arguments and in the folder that SSH-12 defines. An out-of-date companion that cannot start Claude Code MUST yield the existing update-required state from SSH-06, never a shell fallback. Typing `claude` in a supported remote shell MUST remain valid and MUST NOT be replaced by the menu.

The shipped Claude Code plugin package, with its native session-event hook built for the server's own target (the same Linux glibc or macOS operating system and CPU architecture as the companion staged for that server) and the executable mode SSH-06 requires, MUST be staged and verified as part of the SSH-06 companion artifact set in the private remote version directory, so that the hook runs on the server with no interpreter, language runtime or separately installed package. The staging of the Claude Code package MUST be authorized by the existing SSH-06 per-server/version companion staging consent and needs no separate Claude Code consent; a refused staging consent writes no app-owned remote file, exactly as SSH-06 defines. On the server, Made MUST add the staged plugin's directory to `CLAUDE_CODE_PLUGIN_DIRS` and bind that tab's private remote spool in the environment of every `Claude Code SSH` launch and of every supported remote shell tab, so that `claude` typed in a remote shell loads the plugin as locally typed `claude` does. The variable MUST be composed on the server from the remote user's own value with the local rules: every existing entry kept in its original order, Made's entry added once and not again when already present, and no user entry overwritten, reordered or dropped. The host's value of `CLAUDE_CODE_PLUGIN_DIRS`, the host plugin path and the host spool path MUST NOT be sent to the server. Directly launched remote OpenCode and Grok tabs MUST NOT receive the Claude Code entry or spool binding, and the Grok launch still injects no plugin configuration. When the staged package is missing or unreadable for a tab, including a tab attached to a supervisor started from artifacts that predate the package, Made MUST still start the shell and Claude Code, MUST NOT add an entry that points to it, MUST NOT restart or replace the running supervisor, and MUST record that Claude Code session-status hooks are unavailable for that tab. Made MUST NOT run `claude plugin install` or any `claude` subcommand on the server other than the `claude agents --json` listing below, and Claude Code started on the server outside a Made tab MUST be unaffected. Claude Code parity MUST NOT write anything on the server outside app-owned remote storage: Made MUST NOT create, edit, delete or read any file of the remote user's Claude Code configuration or state, including everything under `~/.claude/**` (the reads of the SSH-12 session list excepted), and SSH-10's automatic Grok install plus SSH-14's automatic Antigravity CLI install remain the only writes outside app-owned storage.

The hook MUST append records to the tab's remote spool with exactly the fields, status derivation, title sanitization, 4 KiB record bound, 1 MiB spool bound and never-block, always-succeed behavior of `Claude Code session events`. Each remote spool MUST be in private app-owned remote storage, never in the workspace or in the remote user's Claude Code home, with directory mode 0700 and file mode 0600, created without following symlinks. The spool MUST be per-session runtime state owned by that tab's supervisor, removed by that supervisor when SSH-07 owned-session teardown ends the tab's managed terminal session and on detached-lease expiry (a Claude Code session ending does not remove it), and swept at helper start only when its owning supervisor is no longer running, leaving every live supervisor's spool intact; while the server is unreachable no removal MUST be claimed. The server side MUST apply only records appended after the tab's managed session started, MUST ignore malformed, truncated or oversized records without moving the explorer or changing presentation, and MUST NOT apply a spool owned by another tab, another Made client, or an earlier managed session.

Ownership and liveness MUST be determined on the server from live remote process ancestry: a session belongs to the tab only when the Claude Code process that ran its hook is that tab's managed terminal process or a descendant of it within 32 parent hops at ingestion; records from a process outside the tab, already exited at first ingestion or unresolvable MUST be ignored, which includes Claude Code started inside a tmux server or another process outside the tab's managed process tree that inherited the tab's environment. Owned processes MUST be checked for exit about once a second, each live owned process MUST have at most one current session, and separate processes MUST remain separate sessions. Hook data from different tabs on the same server, and from different Made clients attached to the same server user, MUST NOT cross tabs.

Only owned-session state MUST cross the SSH transport to the client: session identity, session directory, derived status, the sanitized session title, the recency needed to choose among sessions, and the listing-derived directory and agent-view selection results, scoped to the owning tab, connection epoch and root generation. Prompt text, the protocol `msg` field, notification message text, tool names, inputs and outputs, transcript paths or contents, environment values and any listing field other than `pid`, `cwd`, `kind` and `name` MUST NOT be stored, logged or relayed by the server side and MUST NOT be stored, logged, displayed or copied by the client; the session list of SSH-12 is a separate reading with its own limits and changes nothing here. The client MUST reject relayed state for another tab, a previous epoch or a stale revision, MUST NOT double-apply late or duplicated state, and corrupt, truncated or oversized relay data MUST fail bounded without breaking the terminal or filesystem.

Remote explorer follow MUST apply the local hook-record and listing semantics, including trigger bursts, counted listings, at most one move per trigger from the owning tab, the about 5-second listing age limit and the agent-view selection by the tab's own sanitized and normalized remote terminal title. The listing MUST run on the owning server with the remote claude absolute path found by that server's detection and exactly the arguments `agents --json`, directly without a shell, with standard input closed, as the leader of its own process group, never in parallel with its previous run, killed with its process group after about 2 seconds or when every tab it serves, or the helper, is torn down, and only on the local trigger set observed for the remote tab: the tab starts owning a live session, the user submits input to that tab (Enter or Return, or pasted text containing a newline), or the tab's terminal title, as seen while a Claude Code protocol status is live in that tab, changes. The client MUST detect these triggers for its remote tab, checking input only for a submitted line, and MUST send the server a bounded trigger that carries no input bytes and no title text; one listing worker per server user MUST serve every remote tab of that client on that server, so runs for those tabs never run in parallel and one run serves them all. No listing MUST run while no trigger is pending, an idle live session MUST run none, and when claude was not detected on that server no listing runs and hook-driven follow continues. Any listing failure MUST change nothing. The published listing result kept in private app-owned remote storage MUST be removed when the last supervisor of that server user that can run the listing ends, and swept at helper start when no such supervisor is running. Every reported or listed directory MUST be validated against the owning remote authority like any SSH-02 report and MUST NOT be canonicalized, opened or resolved against the host filesystem; a relative, missing or unreadable directory MUST NOT move the explorer. Under the SSH-09 controlled profile, hook-driven moves and `/cd` follow after Enter MUST appear within the SSH-09 two-second budget instead of the local about 250 ms and about one second.

Remote explorer root precedence MUST be: a connected remote OpenCode session directory or its usable sessionless view directory under SSH-06, then the agent-view selection or the live owned remote Claude Code session directory, then live owned remote Antigravity CLI sessions under SSH-14, then open remote Grok sessions under SSH-10, then the latest validated remote shell cwd, then the remote launch directory. A Claude Code directory reported while remote OpenCode holds the root MUST be retained for when OpenCode releases it, a usable Grok directory reported while Claude Code holds the root MUST be retained for when Claude Code exits, and with more than one live owned session the most recently started, prompted or moved session wins. Claude Code presence known only from the status protocol, without a live owned session, MUST NOT move or hold the root. Remote tab presentation MUST be: while remote OpenCode is connected or its directly launched process is alive, OpenCode's label, icon and dots under SSH-06; otherwise, while Claude Code is present, the Claude Code program label, the Claude Code mark, exactly one status dot as `Claude Code tab presentation` defines it (a session the server finds running under another owned session counts with that session's lineage) or exactly one protocol dot, the local status precedence (protocol, then hook-derived, then idle), the local tooltip title rule (the tab's own remote terminal title while a protocol status is live, then the latest owned hook session title, then `Claude Code`) and accessible name, with Grok Build presentation yielding to it; otherwise SSH-10's Grok Build presentation; otherwise the remote shell label and terminal glyph. Every remote tab MUST also carry the SSH host badge, the `SSH: <server display name> (<[user@]host[:port]>)` tooltip line and the `on SSH host <server display name>` accessible-name part defined by `Brand and Workspace Tabs` in `specs/made-ui-ux.md`. The tooltip MUST otherwise be as `Workspace tab tooltip` of `specs/made-ui-ux.md` defines, the server identity MUST remain inspectable under SSH-09, and the OS window title MUST stay `Made`. Repeated switches between OpenCode, Claude Code, Grok sessions and shell directories MUST land on the correct root each time.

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
