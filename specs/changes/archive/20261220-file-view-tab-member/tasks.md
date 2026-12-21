# Tasks: file-view-tab-member

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- Every file or diff view remains owned by a single `Workbench` (`WorkspaceId`); no second `WorkspaceId` is allocated for a file or diff.
- `TabStrip` in `crates/made-app/src/tab_strip.rs` continues to own workspace order and workspace groups; coupled file/diff members are never extractable or ungrouped independently.
- Do not edit or shift line counts inside `// BEGIN remote-path (AIA-02)` … `// END remote-path` blocks in core files (`crates/made-app/tests/integration_modules.rs` pins them).
- Keep all icon targets >= 24×24 (18px wide under space pressure), 16px icons, visible keyboard focus rings, and zero width change when swapping between terminal and file/diff.
- Every check must pass with zero clippy warnings (`cargo clippy -p made-app --tests -- -D warnings`) and clean formatting (`cargo fmt --check`).

## Interfaces
- Task 1.1 produces `Workbench::file_tab_member(&self) -> Option<FileTabMember>`, `Workbench::show_terminal_surface(&mut self)`, `Workbench::show_file_surface(&mut self)`, and `Workbench::request_close_file_view(&mut self)` consumed by Tasks 2.1 and 3.1.
- Task 2.1 produces `FileTabMember` on `WorkspaceTabInfo`, coupled member icon rendering/tooltips/width calculation, and `HeaderAction` / `TabAction` variants (`ShowTerminal(WorkspaceId)`, `ShowFile(WorkspaceId)`, `CloseFile(WorkspaceId)`) consumed by Task 3.1.
- Task 3.1 wires `HeaderAction` handling in `crates/made-app/src/ui.rs` / `crates/made-app/src/app.rs` so clicking/activating member icons and tab close dispatches to the owning `Workbench`.

## 1. Workbench coupled file/diff member state
- [x] 1.1 Add `FileTabMember` metadata helper (`label`, `path`, `mode`, `is_diff`, `dirty`, `focused`), `Workbench::file_tab_member()`, `Workbench::show_terminal_surface()`, `Workbench::show_file_surface()`, and `Workbench::request_close_file_view()` (honoring `Unsaved Edits Protection` for both local and remote files/diffs) (path: crates/made-app/src/workbench.rs) (executor: main)
- [x] 1.2 Add unit tests verifying that `show_terminal_surface()` hides an open file or diff without clearing it, `show_file_surface()` restores it with state intact, `request_close_file_view()` closes clean views and prompts on dirty documents, and opening a second file or diff replaces the first (path: crates/made-app/src/workbench.rs, crates/made-app/src/explorer_view.rs, crates/made-app/src/remote_file_view.rs) (executor: main)

## Checkpoint
- [x] verify `Switching between file view and terminal via tab member icons` and `Opening another file or diff replaces the workspace file member` at the workbench model layer

## 2. Tab strip presentation, layout, tooltips, and hit-testing
- [x] 2.1 Populate `WorkspaceTabInfo::file_member` from `Workbench::file_tab_member()`, extend slot width calculation to keep tab width invariant across terminal↔file swaps, and paint the coupled file/diff member as either the focused tab portion (file Material Icon Theme icon or diff glyph, basename label, SSH badge, `"Close file"`/`"Close diff"` close affordance, full tooltip) or as a non-draggable companion member icon placed first after the hairline (ahead of other grouped workspaces) with full tooltip, hover backdrop, and keyboard focus (path: crates/made-app/src/ui.rs) (executor: main)
- [x] 2.2 Ensure coupled file/diff member icons sense click+drag without starting a tab drag (so they cannot be extracted and never pass drag to the parent tab), omit `Remove from group` / `Ungroup` for ungrouped workspace+file slots and on the coupled member icon (keeping `Ungroup` on multi-workspace group tab bodies and `Open in current path` using the owning workspace's root), and restore the already-open file/diff when re-selected while hidden (path: crates/made-app/src/ui.rs, crates/made-app/src/workbench.rs) (executor: main)
- [x] 2.3 Add headless UI tests covering plain-tab file open forming a coupled group, diff open presentation, clicking terminal/file member icons, tab `×` closing only the file/diff, non-extractable file member drag, and `Ungroup` keeping the file coupled to its owning workspace (path: crates/made-app/src/ui.rs) (executor: main)

## Checkpoint
- [x] verify `Opening a file in a plain workspace tab forms a coupled tab group`, `Opening a diff in a workspace tab uses the same coupled member presentation`, `Closing the file view returns to the live terminal`, and `File member stays coupled across group operations and cannot be extracted`

## 3. Action wiring, unsaved-edits close, and verification
- [x] 3.1 Wire `ShowTerminal(WorkspaceId)`, `ShowFile(WorkspaceId)`, and `CloseFile(WorkspaceId)` from header/tab output to `AppModel` / `Workbench` (including Delete/Backspace on the tab when the file member is focused, and ensuring `CloseWorkspace` still triggers `Unsaved Edits Protection` when the terminal is focused with a dirty hidden file) (path: crates/made-app/src/ui.rs, crates/made-app/src/app.rs) (executor: main)
- [x] 3.2 Update any existing tests in `crates/made-app/tests/` or `crates/made-app/src/` whose assertions assumed closing a preview was the only way back to the terminal, and verify `Closing a workspace with an open file protects unsaved edits` (path: crates/made-app/src/ui.rs, crates/made-app/src/explorer_view.rs) (executor: main)
- [x] 3.3 Run `cargo fmt --check`, `cargo clippy -p made-app --tests -- -D warnings`, and all non-PTY test suites; dispatch independent `reviewer` with `verify` against `specs/changes/file-view-tab-member/` (path: specs/changes/file-view-tab-member/) (executor: main)

## Checkpoint
- [x] verify `Closing a workspace with an open file protects unsaved edits` and all scenarios in `specs/changes/file-view-tab-member/spec.md`
