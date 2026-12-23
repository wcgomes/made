# Proposal: Recent agent sessions in the Open workspace screen

## Intent

Opening a workspace today means browsing to a folder and then choosing a program; going back to earlier work means finding the folder again and then the session inside that program. The user asked for a second way in on the same screen: one list of the recent sessions of every installed agent CLI, where choosing one opens its program on that session. The live contract forbids Made to read Claude Code's session files, locally and on servers, so it must change first.

## Scope

New active change `open-workspace-recent-sessions`, for Local and SSH hosts. It targets five domains:

- `specs/made-ui-ux.md`: ADDED `Open Workspace Recent Sessions` (the list), `Open Workspace Session Resume` (opening one), `Open Workspace Session Deletion` (deleting one) and `Session list reading boundary` (what may be read, for all five programs); MODIFIED `Open Workspace Screen` (two sides, order, Tab order, what starts a process) and `Open Workspace Launch Bar` (it spans the folder side, so buttons can wrap or drop their labels; one scenario added).
- `specs/claude-code-session-follow.md`: MODIFIED `Claude Code privacy and observation boundary` (one exception for the list) and `Claude Code launch` (a session row is the second way Made starts `claude`).
- `specs/grok-session-follow.md`: MODIFIED `Catalog-driven new-tab menu` (its rule that a TUI starts only from its button gets the same exception).
- `specs/agent-integration-architecture.md`: MODIFIED AIA-07 (each integration also declares its resume arguments and session reader; one scenario added).
- `specs/ssh-remote-workspaces.md`: MODIFIED SSH-12 (the browse grant may read the session list and delete one confirmed session; resume launch; three scenarios added), SSH-08 and SSH-11 (the matching exceptions).

## Non-goals

- Archiving, unarchiving, renaming or forking sessions, and deleting several at once (see the decision index).
- Previewing or searching conversation text; sessions of programs Made does not integrate; cloud sessions that are not stored on the host.
- Merging sessions of several hosts in one list.
- Checking out the session's branch, or creating its missing folder or worktree.
- Restoring sessions at startup, pinning sessions, or updating the list live while the screen is open.
- Edits to realized `specs/<domain>.md`, archived changes, `wiki/` or `PRIVACY.md` before their step in `tasks.md`.

## Approach

The card below the host bar is split in halves: the present folder flow at the left, sessions at the right; under 900px a two-segment switch shows one at a time. Each integration gains a session reader and resume arguments. Readers live in `made-remote`, which both the app and the server companion link, so Local and SSH share one implementation: the app runs it on a worker thread, and the companion runs it for a new browse operation. A row activates a launch that is the program's normal direct launch with only its arguments and folder replaced.

Mockups: [wide, Local](mockups/01-local.png), [wide, SSH host with a partial failure](mockups/02-ssh.png), [compact](mockups/03-compact.png). They illustrate; `spec.md` decides.

## Decision index

- **Privacy exception:** the user approved reading session metadata of the five CLIs on this computer and on their SSH servers, including the start of the first prompt when a session has no title. It is limited to this list, in memory, while the screen is open; status, titles, ownership and explorer follow keep their present sources.
- **Reading files instead of asking the CLIs:** no CLI offers a command that lists the sessions of every folder with title, branch and dates in a stable machine format (`opencode session list` covers one project, `grok sessions list` and `agy conversations list` print text, `claude` has none, Codex only an experimental server), and running five programs is slow. The cost is that a CLI update can change a format; the failure is then visible and limited to that program.
- **SSH in the first delivery:** user's decision. The list belongs to the selected host, so no list needs a connection the user did not ask for.
- **Delete, not archive:** first left out, then asked for by the user after trying the list. Codex, OpenCode, Grok Build and Antigravity CLI have a command that deletes one session, and Made runs it, so each program cleans up its own store. Claude Code has none; Made removes the same two paths as `deleteSession` of Anthropic's Agent SDK (read in 0.3.356), rather than leaving out the program most rows come from or adding that SDK as a dependency. An archive command exists only for Codex.
- **An open session is not deleted:** a running program would write the session back or fail; the refusal matches that of a worktree open in a tab.
- **No sessions side without an agent:** user's decision after trying it. Half a screen for one sentence served nobody who uses Made only as a terminal.
- **One click opens:** the user asked that selecting a session opens it. Keyboard selection moves without opening; Enter opens.
- **Sessions left out:** subagent, archived and headless ones, because they are not work a person returns to. Sessions started in a program's desktop app or editor extension are listed when its CLI can resume them.
- **All rows at once:** the list waits for every program (5 seconds at most) so that late rows never move the row under the pointer.
- **200 sessions per host:** keeps reads and the SSH reply bounded; older sessions remain reachable from the program itself.
- **An open session is selected, not opened twice:** two processes on one conversation can corrupt or fork it.
- **Launch bar in half the card:** six buttons need about 650px. They wrap to two balanced lines, then drop labels, by window size alone so they do not change while browsing, rather than spanning the card, because they act on the folder side only.
- **Compact switch in the brand row:** a band of its own would cost the folder side a row it does not have at 720×480 with the New worktree form open.
- **Relocated stores:** readers use the environment the program's direct launch gets, so a listed session is always one the launch can resume. A store relocated only in a shell startup file is an accepted gap when Made does not have that variable (for example opened from the Finder); adopting such variables would change what every launch receives and is left out.
- **Restart:** restarting an ended tab opened for a session resumes that session, because the tab's launch is that session.
- **SQLite:** Codex, OpenCode and Antigravity CLI keep their lists in SQLite, so `made-remote` gains a bundled SQLite. A read-only open cannot create the coordination file a write-ahead log needs, which decides how the readers open a database (see `tasks.md`).

## Clarifications

- **Q:** May Made read the session files of the CLIs, against today's contract? **A:** Yes, the metadata named above, on this computer and on SSH servers, with the first-prompt fallback.
- **Q:** Local only first? **A:** No, SSH from the start.
- **Q:** Delete and archive? **A:** Outside this delivery at first. After trying the list: delete, from a trash shown on hover, confirmed by the x and check used elsewhere in the app.
- **Q:** What shows when no agent CLI is installed? **A:** No sessions side; the folder side takes the whole area.
