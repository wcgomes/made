# Proposal: Active agent sessions in the Open workspace screen

## Intent

Recent sessions answer "what was I doing"; nothing on the screen answers "what is running now". A session can run in another Made tab, in a program's background service or in another terminal, and today the only overview is a row of dots on each tab. The user asked for an `Active sessions` list above `Recent sessions`, with the statuses the tabs show, deletable too, and for tabs to show only their own status from then on.

## Scope

Extends the sessions side that the archived change `20261222-open-workspace-recent-sessions` added. For Local and SSH hosts, it targets:

- `specs/made-ui-ux.md`: ADDED `Open Workspace Active Sessions`, `Active session sources` and `Active session deletion`; MODIFIED `Brand and Workspace Tabs` (one status dot per tab, no session counts).
- `specs/claude-code-session-follow.md`, `specs/grok-session-follow.md` and `specs/antigravity-cli-session-follow.md`: MODIFIED tab presentation (one dot).
- Requirements that name session dots or the session summary without defining them follow the new definition; the ADDED requirement `One status per tab` says so. ADDED `Workspace tab tooltip` replaces in the same way what they say about tooltips.

## Non-goals

- Starting, stopping (other than to delete), renaming or prompting a session from the list; showing its output.
- Starting a program's background service, or signing in to one, to learn what runs in it.
- Sessions of programs Made does not integrate, cloud sessions, and one list for several hosts.
- Notifications, and any watching while the Open workspace screen is closed.
- Changing the OpenCode session map of the title bar.

## Approach

Made's own tabs already know their sessions and statuses. For the rest, each integration declares how to ask its program, read-only, what is running. The answers merge by program and session identifier, with a Made tab winning, and are refreshed only while the screen is shown. The list reuses the rows, trash and confirmation of the recent sessions.

## Decision index

- **A section, not a dot in the recent list:** a dot among up to 200 rows has to be searched for. The section shows only when something is active.
- **One list ordered by status, not one group per status:** with a few sessions, group headings would take more room than rows. The dot and the word at the right carry the status.
- **What each program can tell** (observed 2026-12-22, see `tasks.md`): Claude Code, OpenCode and Codex report running sessions and status to other programs; Grok Build keeps a list of open sessions, with status only through its plugin; Antigravity CLI records running or idle in the summary store Made already reads, and marks which process has a conversation open.
- **Never start a service to ask it:** asking must not change what runs on the host. A service that is off has no active sessions.
- **A session running elsewhere is never resumed:** that would put two processes on one conversation. It opens only where its program can attach.
- **Deleting an active session stops it first:** requested by the user. It is offered only where Made can stop the session: in its own tab or through the program's own command.
- **Tabs show one status:** requested by the user. Dots per session and counts such as `Sessions: 2 running, 1 idle` go; the most urgent status stays, as collapsed members of a tab group already show it.
- **The tab tooltip is a card of marked lines, with the folder on every tab:** requested by the user on 2026-12-23. Agent tabs left the path out before; one icon and color per fact makes name, status, folder, branch and server tell apart at a glance.
- **Grok Build starts without `dashboard`:** requested by the user on 2026-12-23, so that it opens on a conversation in the chosen folder like the other programs.
- **Refresh every 5 seconds while shown:** a listing of Claude Code costs about 90 ms of work; one per second was measured before at about 7% of a core.

## Clarifications

- **Q:** Dot in the recent list or a separate list?
  **A:** Separate `Active sessions` above `Recent sessions`.
- **Q:** Can active sessions be deleted?
  **A:** Yes, with the same trash and confirmation.
- **Q:** What happens to the session count of the tabs?
  **A:** It goes. A tab shows only its own status.
