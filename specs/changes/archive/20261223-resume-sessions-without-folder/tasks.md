# Tasks: resume-sessions-without-folder

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec. The spec was written after the implementation, at the user's request.

## Global constraints
- No protocol change: `ResumeCheck::FolderMissing` keeps its wire form and no longer stops a launch.

## 1. Launch
- [x] 1.1 Local plan, start and restart in the home folder (path: crates/made-app/src/workspace.rs, app.rs, workbench.rs, ui.rs, terminal_view.rs) (executor: main)
- [x] 1.2 Companion launch, path guard and follow-up shell from the home folder (path: crates/made-remote/src/main.rs, supervisor.rs) (executor: main)

## Checkpoint
- [x] verify Missing folder and The program of a missing folder ends (tests: launch_workspace.rs, session_resume.rs, workbench.rs, app.rs)

## 2. Explorer
- [x] 2.1 Local follow that ignores the start folder and installs a folder that is back (path: crates/made-app/src/session_follow.rs) (executor: main)
- [x] 2.2 The same over SSH, with Retry and no repeated requests (path: crates/made-app/src/remote_workspace.rs) (executor: main)
- [x] 2.3 Message (path: crates/made-app/src/explorer_view.rs) (executor: main)

## Checkpoint
- [x] verify Navigation from a missing folder (tests: session_follow.rs, remote_workspace.rs, explorer_view.rs)

## 3. List
- [x] 3.1 Row state and painting (path: crates/made-app/src/recent_sessions.rs, recent_sessions_view.rs) (executor: main)
- [x] 3.2 Tooltips of the Open workspace screen in the form of the workspace tab's, with the same facts (path: crates/made-app/src/tooltip.rs, ui.rs, recent_sessions_view.rs) (executor: main)

## Checkpoint
- [x] verify Unreadable folder and the row of Missing folder (tests: ui_model.rs)
