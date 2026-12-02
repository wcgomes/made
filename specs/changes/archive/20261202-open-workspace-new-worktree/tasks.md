# Tasks: open-workspace-new-worktree

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints

- Model the work on the worktree deletion of commit b73c9b6 (runner in `crates/made-remote/src/git_worktree.rs`, browse op in `protocol.rs`/`main.rs`, client in `remote_workspace.rs`, state in `app.rs`, UI in `ui.rs`, tests in `crates/made-app/tests/worktree.rs`, `ui_model.rs`, `crates/made-remote/tests/protocol.rs`, `filesystem.rs`).
- Fixed argument vector `WORKTREE_ADD_ARGUMENTS = ["worktree", "add", "--quiet", "--no-track", "--no-guess-remote", "-b"]`, then operands `<name>`, `<absolute path>`, `<full base ref>` (`refs/heads/<b>` or `refs/remotes/<r>/<b>`). New `Template::AddWorktree`, `is_write() == true`. Name validated by `git_branch::check_name` (make it `pub(crate)`), so it never starts with `-`; the path is absolute.
- Git floor of the project (git 2.24 per `git_branch.rs`) supports every flag above.
- File-filter gate: make `git_branch::allow_switch` `pub(crate)` and map its `Err(BranchOutcome::FileFilters)` to `WorktreeAddition::Refused` with the message `This repository defines its own file filters, so Made will not create a worktree here. You can create it in the terminal.`
- Hooks: two mechanisms, both required: `Template::is_write()` makes the runner set `core.hooksPath` to the null device (disables `post-checkout` in the hooks directory), and `hook_overrides` disables hooks defined in configuration, as the removal does. A test proves `post-checkout` does not run.
- Bare main worktree: the runner refuses (`This repository has no main worktree folder.`) when the first `worktree list` record is bare; the screen hides the action then. Bounded, sanitized messages via `git_branch::bounded`; `MAX_MESSAGE_CHARS` holds.
- Rust workspace lints apply; no new warnings; `cargo fmt`.

## Interfaces

- 1.1 produces in `made_remote::git_worktree`: `pub fn new_worktree_path(main: &Path, name: &str) -> Option<PathBuf>` (`None` when `<B>` is `.`/`..` or `main` has no parent or file name), `pub enum WorktreeBase { Local { name: String }, Remote { remote: String, name: String } }`, `pub enum WorktreeAddition { Added { path: PathBuf }, Refused { message: String }, Invalid { reason: String }, Unavailable { reason: String } }` (serde, `message()`, `is_bounded()`), `pub const WORKTREE_FILTERS_MESSAGE`, `pub fn check_worktree_name(name: &str) -> Result<(), String>` (check_name plus the `.`/`..` folder rule), and `GitRunner::add_worktree(&self, directory: &Path, name: &str, base: &WorktreeBase, control: &WriteControl) -> WorktreeAddition`; consumed by 1.2, 2.1, 3.1.
- 1.2 produces `BrowseOperation::{BrowseBranchList { path }, BrowseBranchListResult { path, offset, data: Chunk, done }, BrowseWorktreeAdd { path, name, base: WorktreeBase }, BrowseWorktreeAdded { outcome: WorktreeAddition }}`; the branch list is the JSON of `BranchListRead` sent in chunks like `BrowseGitResult` (each frame under `MAX_FRAME_BYTES`, total under `MAX_BRANCH_WIRE_BYTES`, reassembled and validated by the client), the add reply bounded like the removal's; consumed by 2.1.
- 2.1 produces in `made_app::remote_workspace`: browse methods `read_branches(path)` and `add_worktree(path, name, base)` and events `BrowseEvent::{Branches { path, read }, WorktreeAdded { outcome }}`; consumed by 3.1.
- 3.1 produces `AppModel` screen state `WorktreeCreate` (form open, name draft, base, branch read state, running, receiver) with methods `screen_open_new_worktree`, `screen_close_new_worktree`, `screen_new_worktree_*` setters, `screen_create_worktree`; consumed by 3.2.

## 1. Runner and protocol

- [x] 1.1 Write tests first in `crates/made-app/tests/worktree.rs` (real git fixtures, as the deletion tests): create from a local and a remote-tracking base (branch at base, no upstream, path `<P>/worktrees/<R>/<B>` with `/`→`-`, parents created), from a linked worktree (same path rule), no `post-checkout` hook runs, refusals (existing branch, non-empty existing folder, repository filter driver, invalid names, base not in the list) create nothing; unit tests for `new_worktree_path`. Then implement in `crates/made-remote/src/git_worktree.rs`, `git.rs` (Template), `git_branch.rs` (visibility); re-export through `crates/made-app/src/worktree.rs` like the removal. (executor: main)
- [x] 1.2 Protocol and helper: tests in `crates/made-remote/tests/protocol.rs` (round trip, validation, unbounded message rejected) and `filesystem.rs` (helper creates a worktree and lists branches); implement in `protocol.rs` and `main.rs` (`browse_branch_list`, `browse_worktree_add`), update the closed-surface doc comments. (executor: main)

## Checkpoint

- [x] `cargo test -p made-remote` and the new `made-app` worktree tests pass; scenarios `A worktree is created from a chosen branch`, `Creating from a linked worktree uses the project folder`, `Refusals keep the form` hold at the runner level.

## 2. Remote client

- [x] 2.1 `crates/made-app/src/remote_workspace.rs`: browse purposes for the branch read and the add (the add gets the removal's long timeout and blocks aging like it), events, failure mapping (`The server did not say whether it created the worktree.`, then the list is read again), chunk reassembly of the branch list; tests in `crates/made-app/tests/remote_workspace.rs` or the existing browse test module. (executor: main)

## 3. Screen state and UI

- [x] 3.1 `crates/made-app/src/app.rs` (+ `open_workspace.rs`: `worktrees_shown()` true at every working-tree top level including a single worktree, with the launch-bar pills moving into the row; `new_worktree_available()`; selecting a path after the re-read; for SSH, `remote_workspace.rs` must list and count the single main worktree, today it counts only when `worktrees.len() > 1`): form state, local branch read on a worker, local add on a worker under `WriteControl` (soft deadline, abort on quit), SSH via 2.1, mutual exclusion with the deletion, close on host/root/target change and screen close, discard of stale results, select the created path after the list is read again, notice-line messages. Tests in `crates/made-app/tests/ui_model.rs` first. (executor: main)
- [x] 3.2 `crates/made-app/src/ui.rs`: `New worktree` icon (Plus glyph) at the right of the `WORKTREES` header in `worktrees_ui`; `new_worktree_form_ui` inside the Worktrees section between header and rows, with the section height budget in `open_workspace_ui` growing by the form (Branch field, From chooser popup list with Up/Down/Enter, Path line, inline name reason, Create/Cancel, busy states); Escape handling in `screen_keyboard`; new `ScreenCommand` variants. Headless UI tests in `ui_model.rs` for scenarios `Where the action appears`, `Name and base validation`, `Escape, busy state and changing target`, and the UI parts of `A worktree is created from a chosen branch` (Path line while typing, list re-read with the new worktree selected) and `Creating from a linked worktree uses the project folder` (From defaults to the linked worktree's branch). (executor: main)

## Checkpoint

- [x] All spec scenarios map to passing tests, including `Remote worktree creation` against the fake/loopback helper used by the existing remote browse tests.
- [ ] `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` pass.
- [ ] Run the app (`run` skill) and create a worktree from the screen on a scratch repository; screenshot the form. NOT RUN: macOS Accessibility/Screen Recording permission for driving the app was not granted; the headless egui UI tests drive the same form.

## 4. Records

- [x] 4.1 Review (fresh reviewer, security + UI lenses), `verify`, then ask the user before `archive`; at archive reconcile the flagged conflicts in the proposal and update `wiki/` (ADR 0012 consequences, security hardened-writes section). (executor: main)
