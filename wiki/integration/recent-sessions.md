# Recent Sessions

The Open workspace screen lists the sessions of the detected agent CLIs of the selected host, the active ones first, and resumes one in its folder or attaches to it. Contract: `Open Workspace Recent Sessions`, `Open Workspace Session Resume`, `Open Workspace Session Deletion` and `Session list reading boundary` in [`made-ui-ux.md`](../../specs/made-ui-ux.md); probed store formats are in its [tasks](../../specs/changes/archive/20261222-open-workspace-recent-sessions/tasks.md). Active sessions: [`open-workspace-active-sessions`](../../specs/changes/archive/20261223-open-workspace-active-sessions/spec.md), whose [tasks](../../specs/changes/archive/20261223-open-workspace-active-sessions/tasks.md) hold what each program's listing, attach and stop were observed to do.

## Where things are

- Readers, one per program: [`sessions.rs`](../../crates/made-remote/src/sessions.rs) and its submodules. The app runs them on a worker for Local; the companion runs the same code inside the browse grant for SSH.
- What is active: [`active.rs`](../../crates/made-remote/src/sessions/active.rs) and one submodule per program; the app merges it with its own tabs, which decide the status of a session they run.
- Resume arguments exist once, in `resume_arguments`, and attach arguments in `attach_arguments`. State of the list: [`recent_sessions.rs`](../../crates/made-app/src/recent_sessions.rs); painting: [`recent_sessions_view.rs`](../../crates/made-app/src/recent_sessions_view.rs).

## Boundary

- The stores are undocumented internal formats that hold conversations. The user approved reading them for listing metadata only; the readers write nothing. The start of the first prompt appears only as the label of an untitled session.
- A format change is expected to happen: that program alone reports a failure and the others stay listed.
- Deleting was first left out and then asked for by the user; archiving stays out, since only Codex has a command for it. Four programs delete with their own command. Claude Code has none, so Made removes the two paths that `deleteSession` of Anthropic's Agent SDK removes, and nothing more, but the conversation file last: it is what lists the session, so a deletion cut short can be repeated.

## Constraints learned

- **An old table can look healthy.** OpenCode 2 copied `session` to `session_v2` and stopped updating the first, so reading it gave a plausible but stale list with no failure. Check a store against sessions created by the current version of its program, not only against its schema.
- **Exit codes differ:** `grok sessions delete` exits 0 for an unknown session, so the list is always read again after a deletion.
- **SQLite `mode=ro` still writes.** It rebuilds a stale `-shm` that a dead program left. `readonly_shm=1` prevents it; a database with neither `-wal` nor `-shm` is opened `immutable` and checked for changes afterwards. A `-wal` without `-shm` cannot be read without creating a file, so it fails after a few looks.
- **A missing folder is silent.** The PTY library starts a child in the home folder, without an error, when its folder is gone. Every path that starts or restarts a resumed session therefore checks the folder first and chooses the home folder itself.
- **Every program resumes by identifier from another folder** (observed 2026-12-23 with throwaway sessions whose folder was removed). Grok Build and OpenCode still name the original folder, Codex asks which of the two to use, and Claude Code and Antigravity work where they were started. The user chose the home folder over the nearest existing parent, where Grok Build and Antigravity asked for folder trust.
- **Being in that home folder is not a navigation.** Programs report it at once, so the explorer ignores it until they report another folder; otherwise the message that the folder is gone would vanish.
- **A slow store must not hold the grant.** The companion answers browse requests in turn, so the session read runs beside them on its own thread and shares only the output.
- **An exit code of 0 is no proof of a deletion.** `agy conversations clean` skips a conversation that a process has open and still exits 0, so the store is looked at afterwards.
- **Asking can start a service.** `opencode api` starts OpenCode's, so `opencode service status` is asked first; Codex's socket is only connected to.
- **Resuming a running session can start a second process on it.** Only Claude Code background sessions, OpenCode and Codex join; a session of Grok Build, Antigravity or an interactive `claude` in another terminal opens nothing.
- **Closing a tab does not stop a background session** it is attached to: the program's own stop does, so what runs a session decides how it is stopped, not where it shows.
- **A session that goes on on a server without Made** comes from the supervisors' own files, not from an agent's listing: [`kept.rs`](../../crates/made-remote/src/kept.rs), contract SSH-20 in [`ssh-remote-workspaces.md`](../../specs/ssh-remote-workspaces.md). It is asked for apart from the active sessions, so that a slow program does not hold it back.
- **No capability flag.** Staging compares the helper byte for byte, so an older helper already appears as update required.
- **The newest 200 are chosen by file time** for Claude Code and Grok Build, so a restore that resets file times can leave out active sessions beyond 200.
- **A remote Codex tab is known by the session its server names:** `reported_session` takes it from the snapshot, else the one it was opened for.
