# Tasks: repos-commit-history

Readiness: the user approved the mock on 2026-12-23; `analyze` must pass before implementation continues; review runs `verify` against the persisted spec.

## Global constraints
- Work in the worktree `feat-commit-graph`, branch `feat/commit-graph`. No push or pull request until the user asks.
- UI strings in English, as in `spec.md`. Page 200, cap 5,000 commits and 5,000 files, row 24px, wire cap 8 MiB, diff cap 2 MiB.
- No new git argument outside `READ_ONLY_GIT_ARGUMENTS`.

## Interfaces
- 1.1 produces `GitRunner::read_history(&Path, &HistoryQuery) -> HistoryRead` and `CommitId`; consumed by 1.3, 3.1 and 4.1.
- 1.2 produces `DiffSide::{CommitChange { commit, parent }, CommitContent { commit }, CommitToWorkingTree { commit }}`; consumed by 3.3 and 4.1.
- 1.3 produces `Operation::{HistoryRead { query }, HistoryResult { offset, data, done }}` and `Capabilities::git_history`; consumed by 4.1.
- 2.1 produces the graph rows (node column, color, line segments, lanes below); consumed by 3.2.

## 1. Reads and protocol
A first draft of 1.1 to 1.3 was written before this spec. `made-remote` compiles, it is uncommitted and has no tests: review it against the spec.
- [x] 1.1 Commit list and commit files, with real-repository tests (path: crates/made-remote/src/git_history.rs, git.rs, tests/git_history.rs) (executor: main)
- [x] 1.2 Commit sides of the diff read, with tests and the `made-app` match arms it needs to compile (path: crates/made-remote/src/git_diff.rs, tests/git_diff.rs, crates/made-app/src/diff_view.rs, explorer_view.rs) (executor: main)
- [x] 1.3 Protocol operation, capability and supervisor (path: crates/made-remote/src/protocol.rs, supervisor.rs, client.rs, filesystem.rs, main.rs, tests/protocol.rs, tests/supervisor.rs) (executor: main)

## Checkpoint
- [x] verify the read side of Hostile repository, Detached and unborn HEAD, Merge and root commits, Workspace in a subfolder, Unchanged references

## 2. Graph
- [x] 2.1 Lane layout as a pure function, tests first (path: crates/made-app/src/commit_graph.rs) (executor: main)

## Checkpoint
- [x] verify the layout side of Branches and merges

## 3. Local interface
- [x] 3.1 Off-thread history reads (path: crates/made-app/src/worktree.rs, workbench.rs) (executor: main)
- [x] 3.2 Section, divider, rows, references, hover and paging (path: crates/made-app/src/commit_history_view.rs, explorer_view.rs, theme.rs) (executor: main)
- [x] 3.3 Commit file view with the three-state choice (path: crates/made-app/src/diff_view.rs, explorer_view.rs, workbench.rs, ui.rs) (executor: main)

## Checkpoint
- [x] verify Branches and merges, Detached and unborn HEAD, Merge and root commits, Workspace in a subfolder, Unchanged references, Recovery, Root change, Many references and position, Keyboard, Split view, Section states, Unpushed commit, Long history, Expand a commit, Three views of one file, Current file changes, Deleted file, Unsaved edits

## 4. SSH interface
- [x] 4.1 Remote reads, section and commit file view (path: crates/made-app/src/remote_workspace.rs, workbench.rs, explorer_view.rs) (executor: main)

## Checkpoint
- [x] verify Same history over SSH, Older helper, Connection lost, Hostile repository over SSH

## 5. Delivery
- [x] 5.1 `cargo fmt`, `clippy -D warnings`, `cargo nextest run --workspace`, and a visual check of the running app against the mock (executor: main)
- [x] 5.2 Independent review and `verify`; then archive before the final commit, as the user asked on 2026-12-23 (executor: main)
