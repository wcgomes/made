# Tasks: reap-remote-processes

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- OS-specific code only in `made-platform` (`cross_platform` test).
- Limits: SSH let go for 10 s, 1 s in total at quit; frontend waits 8 s for the supervisor.

## 1. Made's own processes (done in 4f63ddb)
- [x] 1.1 `SshProcess::detach`, `ssh::end_all` with tests (path: crates/made-platform/src/ssh.rs, crates/made-platform/tests/ssh.rs, crates/made-platform/tests/ssh_end_all.rs) (executor: main)
- [x] 1.2 The frontend waits for its supervisor after a confirmed close (path: crates/made-remote/src/main.rs, crates/made-platform/src/detach.rs, crates/made-remote/tests/session_resume.rs) (executor: main)
- [x] 1.3 Folder browses and quitting let SSH end by itself (path: crates/made-app/src/remote_workspace.rs, crates/made-app/src/app.rs, crates/made-app/src/ssh_servers.rs) (executor: main)

## 2. Orphans of the tab
- [x] 2.1 `made_platform::orphans`: become the parent of orphans, find dead children in `/proc`, collect those still dead after 5 s; no-op elsewhere. Linux tests: an orphan is collected, a child with a slow waiter keeps its result (path: crates/made-platform/src/orphans.rs) (executor: main)
- [x] 2.2 The supervisor starts it before its first child (path: crates/made-remote/src/main.rs) (executor: main)

## Checkpoint
- [x] `Closing tabs`, `Browsing folders`, `Quitting`: counted over real SSH in a container with `sleep` as process 1, before and after
- [x] `Orphan of a program in the tab`, `Results are not lost`: tests of 2.1 on Linux and the same container
