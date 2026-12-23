# Recent Sessions

The Open workspace screen lists the sessions of the detected agent CLIs of the selected host and resumes one in its folder. Contract: `Open Workspace Recent Sessions`, `Open Workspace Session Resume`, `Open Workspace Session Deletion` and `Session list reading boundary` in the [change spec](../../specs/changes/open-workspace-recent-sessions/spec.md); probed store formats are in its [tasks](../../specs/changes/open-workspace-recent-sessions/tasks.md).

## Where things are

- Readers, one per program: [`sessions.rs`](../../crates/made-remote/src/sessions.rs) and its submodules. The app runs them on a worker for Local; the companion runs the same code inside the browse grant for SSH.
- Resume arguments exist once, in `resume_arguments`. State of the list: [`recent_sessions.rs`](../../crates/made-app/src/recent_sessions.rs); painting: [`recent_sessions_view.rs`](../../crates/made-app/src/recent_sessions_view.rs).

## Boundary

- The stores are undocumented internal formats that hold conversations. The user approved reading them for listing metadata only; the readers write nothing. The start of the first prompt appears only as the label of an untitled session.
- A format change is expected to happen: that program alone reports a failure and the others stay listed.
- Deleting was first left out and then asked for by the user; archiving stays out, since only Codex has a command for it. Four programs delete with their own command. Claude Code has none, so Made removes the two paths that `deleteSession` of Anthropic's Agent SDK removes, and nothing more, but the conversation file last: it is what lists the session, so a deletion cut short can be repeated.

## Constraints learned

- **An old table can look healthy.** OpenCode 2 copied `session` to `session_v2` and stopped updating the first, so reading it gave a plausible but stale list with no failure. Check a store against sessions created by the current version of its program, not only against its schema.
- **Exit codes differ:** `grok sessions delete` exits 0 for an unknown session, so the list is always read again after a deletion.
- **SQLite `mode=ro` still writes.** It rebuilds a stale `-shm` that a dead program left. `readonly_shm=1` prevents it; a database with neither `-wal` nor `-shm` is opened `immutable` and checked for changes afterwards. A `-wal` without `-shm` cannot be read without creating a file, so it fails after a few looks.
- **A missing folder is silent.** The PTY library starts a child in the home folder, without an error, when its folder is gone. Every path that starts or restarts a resumed session checks the folder first.
- **A slow store must not hold the grant.** The companion answers browse requests in turn, so the session read runs beside them on its own thread and shares only the output.
- **No capability flag.** Staging compares the helper byte for byte, so an older helper already appears as update required.
- **The newest 200 are chosen by file time** for Claude Code and Grok Build, so a restore that resets file times can leave out active sessions beyond 200.
- **A remote Codex tab is known only by the session it was opened for:** the server's snapshot carries no session id.
