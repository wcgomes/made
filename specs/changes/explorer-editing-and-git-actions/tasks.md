# Tasks: explorer-editing-and-git-actions

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

Contract ref: `specs/changes/explorer-editing-and-git-actions/` (every implementation handoff carries it). Every phase is test-first: write the test, run it and confirm it fails for the intended reason, then implement until it passes. `[P]` marks a task that can run in parallel with the other `[P]` tasks of the same phase. Each task names one path. Paths marked (new) do not exist yet.

## Phase ownership and dependencies

Phases A–F can go to separate implementers. Each phase owns its new modules outright. The large existing files are shared by region and must be merged in the order given here.

| Phase | Owns outright | Shared touch-points (region) | Depends on |
|---|---|---|---|
| A Highlighting + media | `crates/made-explorer/src/highlight.rs`, `crates/made-explorer/tests/highlight.rs`, `crates/made-explorer/tests/fixtures/highlight/` (new), `crates/made-explorer/assets/syntaxes/` (new), `crates/made-explorer/src/media.rs` (new), `crates/made-explorer/tests/media.rs` (new), `crates/made-explorer/tests/fixtures/media/` (new), `crates/made-explorer/Cargo.toml`, `crates/made-app/src/media_view.rs` (new), `crates/made-app/tests/media_view.rs` (new), `crates/made-app/tests/highlight_render.rs` (new), `crates/made-app/Cargo.toml` | `crates/made-explorer/src/lib.rs` (one `mod` line), `crates/made-app/src/lib.rs` (one `mod` line), `crates/made-app/src/explorer_view.rs` (media arm of the file-view dispatch; contrast-lift fix only if A1.3 locates the CSS defect there) | A1 none. A2.8 needs checkpoint B2 (dispatch seam and editor for SVG Source). |
| B Editor + save + unsaved protection | `crates/made-explorer/src/document.rs` (new), `crates/made-explorer/tests/document.rs` (new), `crates/made-explorer/src/save.rs` (new), `crates/made-explorer/tests/save.rs` (new), `crates/made-explorer/src/preview.rs`, `crates/made-explorer/tests/preview.rs`, `crates/made-explorer/src/preview_refresh.rs`, `crates/made-explorer/tests/preview_refresh.rs`, `crates/made-app/src/editor_view.rs` (new), `crates/made-app/src/unsaved.rs` (new), `crates/made-app/tests/file_view_editing.rs` (new), `crates/made-app/tests/read_only_ui.rs` (retired), `crates/made-app/tests/unsaved_edits.rs` (new), `crates/made-app/src/app.rs` | `crates/made-explorer/src/lib.rs`, `crates/made-app/src/lib.rs`, `crates/made-app/src/explorer_view.rs` (preview region: `PreviewAction` … `preview_ui`, `preview_*` helpers), `crates/made-app/src/ui.rs` (left-surface dispatch, prompt dialog, notice band), `crates/made-app/src/workbench.rs` (local preview orchestration, root-change retention), `crates/made-app/tests/ui_model.rs` (realized preview tests only) | None. Lands its seams first; A2.8, C3.3, D2.3, D2.4 and F4.3 build on them. |
| C File operations + trash | `crates/made-explorer/src/file_ops.rs` (new), `crates/made-explorer/tests/file_ops.rs` (new), `crates/made-platform/src/trash.rs` (new), `crates/made-platform/tests/trash.rs` (new), `crates/made-platform/Cargo.toml`, `crates/made-app/src/explorer_file_ops.rs` (new), `crates/made-app/tests/explorer_file_ops.rs` (new), `crates/made-explorer/src/permanent_delete.rs` (new), `crates/made-explorer/tests/permanent_delete.rs` (new), `crates/made-remote/src/git_recoverable.rs` (new), `crates/made-remote/tests/git_recoverable.rs` (new) | `crates/made-explorer/src/lib.rs`, `crates/made-remote/src/lib.rs` (one `mod` line), `crates/made-remote/src/git.rs` (the closed read allowlist entry only, after D1.2), `crates/made-platform/src/lib.rs` (one `mod` line), `crates/made-app/src/lib.rs`, `crates/made-app/src/explorer_view.rs` (tree region: `explorer_tree_body_ui`, `explorer_tree_rows_ui`, selection and expansion) | C1 and C2 none. C3.3 needs checkpoint B3 (open created file, retarget on rename and move, delete warning). C4 needs C1.2 (the shared guard). C5.2 needs D1.2 merged (closed read allowlist and driver-scope helpers in `git.rs`). C3.2's delete flow needs C4 and C5. |
| D Git diff view | `crates/made-remote/src/git_diff.rs` (new), `crates/made-remote/tests/git_diff.rs` (new), `crates/made-app/src/diff_view.rs` (new), `crates/made-app/tests/diff_view.rs` (new) | `crates/made-remote/src/git.rs` (read allowlist and driver-scope helpers; D before E), `crates/made-remote/src/lib.rs`, `crates/made-app/src/worktree.rs` and `crates/made-app/tests/worktree.rs` (D before E), `crates/made-app/src/lib.rs`, `crates/made-app/src/explorer_view.rs` (git region: `local_git_body`, `git_body_ui`, `git_row_ui`; the diff arm of the left surface), `crates/made-app/src/ui.rs` (prompt wording only), `crates/made-app/src/workbench.rs` (local region: `pump_git_diff`) | D1 none. D2.3 and D2.4 need checkpoint B3 (editor for conflicted rows, prompt on selection, left-surface dispatch). |
| E Branch switcher + hardened writes | `crates/made-remote/src/git_branch.rs` (new), `crates/made-remote/tests/git_branch.rs` (new), `crates/made-app/src/branch_switcher.rs` (new), `crates/made-app/tests/branch_switcher.rs` (new), `crates/made-app/tests/scope_boundary.rs`, `crates/made-app/tests/unavailable_root.rs` | `crates/made-remote/src/git.rs` (after D), `crates/made-remote/src/lib.rs`, `crates/made-app/src/worktree.rs` and `crates/made-app/tests/worktree.rs` (after D), `crates/made-app/src/lib.rs`, `crates/made-app/src/explorer_view.rs` (header region: `explorer_card_ui` head line, `paint_repos_aside_ui`), `crates/made-app/src/workbench.rs` (local region: `pump_branches`, `abandon_branch_writes`), `crates/made-app/src/app.rs` (quit hook), `crates/made-remote/src/git.rs` (`read_metadata`: an unborn branch is read through `symbolic-ref`, only after the specific `rev-parse HEAD` failure) | E1 needs D1.2 merged (shared `git.rs` helpers). E2.3 needs checkpoint B2 (file views refresh after a switch). |
| F Remote parity for B–E | `crates/made-remote/src/protocol.rs`, `crates/made-remote/tests/protocol.rs`, `crates/made-remote/src/filesystem.rs`, `crates/made-remote/tests/filesystem.rs`, `crates/made-remote/src/supervisor.rs`, `crates/made-remote/tests/supervisor.rs`, `crates/made-app/src/remote_workspace.rs`, `crates/made-app/tests/remote_workspace.rs`, `tests/ssh/parity.py` | `crates/made-app/src/workbench.rs` (remote region: `remote_preview_ui` and remote preview sync; after B), `crates/made-app/src/explorer_view.rs` (remote region: `remote_explorer_ui`, `remote_git_body`, remote header; after C, D, E) | F1 none. F2 needs B1, A2.3, C1, C4 and C5. F3 needs D1 and E1. F4 needs B3, C3, D2 and E2. |
| G Integration verification | `tests/e2e/ux_validation.md` | none | All phases. |

Hotspot merge order:
- `crates/made-app/src/explorer_view.rs`: B (preview region) → A (media arm) → C (tree region) → D (git region) → E (header region) → F (remote region).
- `crates/made-app/src/ui.rs`: B → D.
- `crates/made-app/src/workbench.rs`: B (local) → F (remote).
- `crates/made-remote/src/git.rs`: D → E, with C5.2 (allowlist entries only) after D1.2. `crates/made-app/src/worktree.rs`: D → E.
- `crates/made-explorer/src/lib.rs`, `crates/made-app/src/lib.rs` and `crates/made-remote/src/lib.rs` receive one-line module registrations from several phases and merge trivially.

## A. Highlighting and media views

### A1. Highlighting coverage
- [x] A1.1 Add failing tests for the required language list, exact-name-then-longest-extension lookup (`Dockerfile`, `Dockerfile.dev`, `Containerfile`, `Makefile`, `GNUmakefile`, `.zshrc`, `.bashrc`, `Cargo.lock`), `.sass` highlighted as Sass rather than Haml, unknown extensions as plain text, and documents over 256 KiB as plain text [P] (path: crates/made-explorer/tests/highlight.rs)
- [x] A1.2 Add real-world stylesheet fixtures: a framework CSS file, a minified single-line CSS file, CSS with `@media`/`@import`/custom properties, SCSS with mixins and nesting, and CSS with a BOM and CRLF, all below 256 KiB, each with its license or provenance note [P] (path: crates/made-explorer/tests/fixtures/highlight/)
- [x] A1.3 Reproduce the reported uncolored CSS end to end through the app's document build (highlighting plus contrast lift, local and from remote bytes). Assert at least three distinct span colors per fixture and no plain fallback, and record the root cause found in the test's doc comment [P] (path: crates/made-app/tests/highlight_render.rs)
- [x] A1.4 Vendor offline grammars for SCSS, Sass, LESS, TOML, Dockerfile, TypeScript, TSX, JSX and INI, plus the SHOULD list where a maintained, license-compatible grammar exists, with a license and attribution file (path: crates/made-explorer/assets/syntaxes/)
- [x] A1.5 Enable loading of the bundled grammars at build or startup with no C dependency and no network access (path: crates/made-explorer/Cargo.toml)
- [x] A1.6 Implement the exact-name then longest-extension lookup, merge the bundled grammars, map `.sass` to Sass, and fix the CSS root cause when A1.3 locates it in the highlighter (path: crates/made-explorer/src/highlight.rs)
- [x] A1.7 If A1.3 locates the CSS root cause in document building or contrast lift, fix it in the preview region, merged after B2.5 (path: crates/made-app/src/explorer_view.rs)

### Checkpoint A1
- [x] verify `CSS and SCSS are colored`, `Real-world stylesheets are colored`, `Sass is not highlighted as another language`, `Names without an extension`, `Required languages are highlighted`, `Unknown and oversized documents` (Syntax highlighting coverage) pass in A1.1 and A1.3

### A2. Image, SVG and font views
- [x] A2.1 Add media fixtures: valid png/jpg/jpeg/gif/ico/webp/bmp/svg (one with an uppercase extension), animated GIF and WebP, an ICO with 16/32/256 images, a 6000×4000 image, a truncated PNG, a text file named `.jpg`, a PNG header declaring 100000×100000, an SVG with a script, external image and stylesheet references and a reference to another root file, malformed SVG, ttf/otf/woff/woff2, a corrupt ttf, and a font whose family name holds control and bidi characters. Generate the 20 MiB file at test time [P] (path: crates/made-explorer/tests/fixtures/media/)
- [x] A2.2 Add failing tests for media classification by case-insensitive extension, guarded bounded reads (16 MiB cap), decode bounds (16384 px per side, 128 MiB of pixels), safe states for corrupt, truncated, mismatched and oversized files, largest ICO image, first animation frame, and sanitized and bounded font names [P] (path: crates/made-explorer/tests/media.rs)
- [x] A2.3 Implement media classification, guarded bounded reads and off-thread decoding into UI-neutral image and font data (path: crates/made-explorer/src/media.rs)
- [x] A2.4 Add pure-Rust image and font decoding dependencies (including WOFF/WOFF2 decompression) that keep the no-prerequisite release baseline, behind a non-default cargo feature (or in app-side code) so `made-remote` does not link the decoders and the server needs only classification and the size cap (path: crates/made-explorer/Cargo.toml)
- [x] A2.5 Add failing view-model tests for natural size vs fit-down with aspect ratio kept, the meta line (format, dimensions, size), font samples at several sizes without OS registration, SVG rendered by default, the `Rendered`/`Source` toggle, rendering of unsaved source, unsaved indicator and Save available in both SVG modes with the unsaved-edits prompts applying, a render-error state for unparseable edited source, invalid SVG keeping Source available, image and font views refreshing within 1 second after a disk change, and SVG rendering that resolves no external, network or other-file reference [P] (path: crates/made-app/tests/media_view.rs)
- [x] A2.6 Implement the media view: textures, font sample, and SVG rendering with an empty resource resolver (path: crates/made-app/src/media_view.rs)
- [x] A2.7 Add any app-side rendering features needed (image formats for textures, per-view font loading) (path: crates/made-app/Cargo.toml)
- [x] A2.8 Wire media kinds into the file-view dispatch from B2.5, with the SVG Source mode using the editor from B2.4, the Save control and unsaved indicator available in both SVG modes, and no Save control for raster images and fonts (path: crates/made-app/src/explorer_view.rs)
- [x] A2.9 Register `media_view` (path: crates/made-app/src/lib.rs)
- [x] A2.10 Register `media` (path: crates/made-explorer/src/lib.rs)

### Checkpoint A2
- [x] verify every scenario of `Image, SVG and font view` (each image format, large and small images, animated and multi-image, unsafe or broken images, font sample, broken font, SVG rendered and source views, SVG unsaved edits in rendered mode, SVG cannot reach outside itself, invalid SVG) passes in A2.2 and A2.5

## B. Editor, save and unsaved-edit protection

### B1. Document model and guarded save
- [x] B1.1 Add failing tests for BOM retention, LF/CRLF/mixed detection, the predominant ending for typed line breaks (LF when none), no-final-newline retention, and byte-identical round trip without edits [P] (path: crates/made-explorer/tests/document.rs)
- [x] B1.2 Implement the document model that keeps exact text and line-ending facts (path: crates/made-explorer/src/document.rs)
- [x] B1.3 Add failing tests for all-or-nothing save (temp file then rename, old content intact on failure), permissions kept, a symlink inside the root saved through to its target with the link kept, an outside target refused, saves over 2 MiB refused, version check (size and content hash, the modification time recorded but not decisive) detecting a same-size disk change and ignoring a touch, recreation when the file was deleted and its folder exists, and a retained document's save confined to the guard of the root that owned it [P] (path: crates/made-explorer/tests/save.rs)
- [x] B1.4 Implement guarded save with version check, recreation and retained-root guard (path: crates/made-explorer/src/save.rs)
- [x] B1.5 Add failing tests that the loader reports editable vs read-only (no write permission, read-only filesystem) and a version stamp, and still returns binary, invalid-UTF-8 and over-limit states [P] (path: crates/made-explorer/tests/preview.rs)
- [x] B1.6 Implement writable detection and version stamps in the loader (path: crates/made-explorer/src/preview.rs)
- [x] B1.7 Register `document` and `save` modules (path: crates/made-explorer/src/lib.rs)

### Checkpoint B1
- [x] verify `Byte-exact round trip`, `Failed save keeps the edits`, `Symlinked documents`, `Oversized save refused`, and the loader half of `Read-only file` and `Binary, oversized and invalid-UTF-8 files` (File View and Editing) pass

### B2. Editable file view
- [x] B2.1 Write the editing contract tests to replace the read-only ones: the action set includes Save, the save shortcut maps to Save only while the file view is visible, F5 and Cmd/Ctrl+Shift+C keep their actions, and the binary, large and invalid-UTF-8 safe-state tests carry over (path: crates/made-app/tests/file_view_editing.rs)
- [x] B2.2 Retire the read-only preview test file once its surviving assertions live in B2.1 (path: crates/made-app/tests/read_only_ui.rs)
- [x] B2.3 Add failing headless UI tests for: Save disabled while clean and enabled while dirty, the `Unsaved changes` dot, the read-only label only for unwritable files, Tab inserting a tab, Escape moving focus to the card without closing, compact 720×480 header with Save and Close visible, clipboard and undo/redo in the editor, keystrokes shown without waiting for highlighting with colors updating shortly after the edit, no file-view keystroke reaching the hidden terminal, terminal Ctrl+S still reaching the terminal afterwards, and no write without explicit Save (path: crates/made-app/tests/file_view_editing.rs)
- [x] B2.4 Implement the editor widget: text editing with cursor and selection, clipboard scoped to editor focus, undo/redo, and highlighting computed off the UI thread and applied without blocking input (path: crates/made-app/src/editor_view.rs)
- [x] B2.5 Introduce the file-view dispatch (document, media, diff) and the editable header (Save, indicator, conditional read-only label, overflow at compact) in the preview region (path: crates/made-app/src/explorer_view.rs)
- [x] B2.6 Register `editor_view` (path: crates/made-app/src/lib.rs)
- [x] B2.7 Update the realized preview tests whose assertions no longer hold (the read-only label asserted for a writable file in the preview roundtrip test), keeping their roundtrip, header and root-change assertions (path: crates/made-app/tests/ui_model.rs)

### Checkpoint B2
- [x] verify `Edit and save with the shortcut and the control`, `No automatic write`, `Read-only file`, `File view keeps terminal process and input isolated`, `Clean document refreshes and disappears`, the UI half of `Binary, oversized and invalid-UTF-8 files` (File View and Editing), `Highlighting follows edits without blocking` (Syntax highlighting coverage) and `Text file opens editable`, `Unsaved-changes indicator`, `Read-only document presentation`, `Preview terminal roundtrip`, `Syntax highlighting`, `Preview header has no age counter or terminal action`, `Keyboard use in the editor`, `Compact header` (Full-Left Preview Presentation) pass

### B3. Unsaved-edit protection
- [x] B3.1 Add failing state-machine tests for: prompts on close, other-file selection (explorer and git view), Refresh, tab close and quit; Save that fails cancelling the action; one quit prompt naming every dirty file; no prompt on tab switch or explorer hide; the disk-change band with Reload / Keep my edits; overwrite-or-cancel on a save after a disk change; deleted-on-disk then Save recreating; rename and move retargeting; a delete-warning flag; and the retained document across automatic root changes: it stays open as a clean view after save or discard, keeps Copy path and Refresh from its original path, allows further edits and saves to that path under its owning-root guard, survives later root changes, returns to the terminal on Close, and is replaced by a new-root selection with a prompt only while dirty; and a retained document still notices disk changes to its original file outside the new root's watcher (clean: refreshed within 1 second; dirty: the disk-change band) [P] (path: crates/made-app/tests/unsaved_edits.rs)
- [x] B3.2 Implement the unsaved-edit state machine (path: crates/made-app/src/unsaved.rs)
- [x] B3.3 Add failing tests that a clean refresh reloads, a dirty refresh never replaces edits and reports the disk change, and a deleted file reports unavailable [P] (path: crates/made-explorer/tests/preview_refresh.rs)
- [x] B3.4 Implement dirty-aware refresh (path: crates/made-explorer/src/preview_refresh.rs)
- [x] B3.5 Render the workspace-owned prompt dialog (Escape is Cancel) and the notice band inside the file view card, and the left-surface dispatch that later hosts the diff (path: crates/made-app/src/ui.rs)
- [x] B3.6 Route local file selection, Refresh and close through the prompts, and keep the retained document (dirty or clean) with its owning-root guard across automatic root changes until it is closed or replaced (path: crates/made-app/src/workbench.rs)
- [x] B3.7 Prompt on workspace-tab close and on application quit, with the single Save All / Don't Save / Cancel prompt (path: crates/made-app/src/app.rs)
- [x] B3.8 Add failing tests that integration-client messages, terminal output and session reports cause no workspace write, and that a save cannot reach outside the root through `..`, separators or an escaping symlink (path: crates/made-app/tests/file_view_editing.rs)
- [x] B3.9 Register `unsaved` (path: crates/made-app/src/lib.rs)

### Checkpoint B3
- [x] verify every scenario of `Unsaved Edits Protection` (including `Automatic root change keeps unsaved edits`, `Retained document stays open after save or discard` and `New-root selection replaces a retained document`), `Root change clears a clean file view`, `Disk-change notice band`, and `Writes happen only on explicit user action` plus the save half of `Write path traversal blocked` (Security and Local-Only Integration) pass

## C. Explorer file operations and trash

### C1. Guarded file operations
- [x] C1.1 Add failing tests for: name validation (empty, `.`, `..`, separators, NUL, and Windows reserved names, characters and trailing dot or space, with the Windows rules tested on every OS against a Windows-filesystem target and not applied to other filesystems); no overwrite or merge, including case-insensitive collisions; case-only rename; refusal of moves onto self or a descendant, no-op onto the current folder, and cross-filesystem refusal without copying; symlinked-ancestor escapes refused; rename, move and delete acting on the link; root not operable; failures leaving the disk unchanged; generation-tagged results; and no git invocation [P] (path: crates/made-explorer/tests/file_ops.rs)
- [x] C1.2 Implement guarded create, rename and move with no-replace semantics, plus name validation (path: crates/made-explorer/src/file_ops.rs)
- [x] C1.3 Register `file_ops` (path: crates/made-explorer/src/lib.rs)

Follow-up note (user decision: permanent delete without a usable trash): C1 stays as implemented. Its no-git rule keeps holding for create, rename and move; the permanent delete and its read-only recoverability determination live in C4 and C5, outside `file_ops`.

### C2. Operating-system trash
- [x] C2.1 Add failing tests that a file, a non-empty folder and a symlink move to the platform trash and can be restored (macOS Trash, Windows Recycle Bin, freedesktop.org home and per-volume trash), and that an unavailable trash returns an error with nothing removed [P] (path: crates/made-platform/tests/trash.rs)
- [x] C2.2 Implement trash behind the desktop feature, never falling back to permanent delete (path: crates/made-platform/src/trash.rs)
- [x] C2.3 Add the trash dependencies, if any, without new runtime prerequisites under `specs/release-distribution.md` (path: crates/made-platform/Cargo.toml)
- [x] C2.4 Register `trash` (path: crates/made-platform/src/lib.rs)

Follow-up note (user decision): C2 stays as implemented and the trash module still never deletes permanently. Its `TrashError::Unavailable`, with nothing removed, is now the trigger for the app-layer permanent-delete path of C3.2, built on C4 and C5, instead of a refusal.

Shared touch-point note: C3.2 adds a side-effect-free usability probe, `trash_usable_for` and `trash_dir_for`, to `crates/made-platform/src/trash.rs`, with its tests in `crates/made-platform/tests/trash.rs`.

### C3. Explorer presentation
- [x] C3.1 Add failing tests for: context-menu items and target folders (pointer and Shift+F10, rows and empty area); F2 and Delete (Cmd+Backspace on macOS); an inline field keeping row geometry and the icon for the typed name; base-name preselection; inline validation; the delete confirmation variants (the Trash wording with count, unsaved-edits warning and `Move to Trash`; the ordinary `Delete` confirmation for a permanent delete recoverable from git, with no Trash or permanence wording; the permanent, cannot-be-undone `Delete Permanently` confirmation for every other permanent delete, locally without a usable trash and on SSH, including every undetermined recoverability; no delete action offered while the determination runs; Escape cancelling each); the flow when a confirmed move to the trash reports the trash unavailable (nothing removed, the matching confirmation shown, deletion only after it is given); the determination repeated after confirmation, falling back to the permanent confirmation when it is no longer recoverable; the notice for a partial failure that says part of the entry remains; drag threshold, the dragged name near the pointer, target fill without icon tint, not-allowed cue, auto-scroll and cancel; a dismissible failure notice; and no actions in the git view or the Open workspace tree [P] (path: crates/made-app/tests/explorer_file_ops.rs)
- [x] C3.2 Implement the context menu, inline name field, drag state and notice, and the delete flow: probe first whether the trash is usable, then the trash or, where it is not usable, the determination; on `TrashError::Unavailable` after confirming (and always on SSH) the recoverability determination from C5, the matching confirmation variant, the repeated determination after confirmation, then the C4 permanent delete (path: crates/made-app/src/explorer_file_ops.rs)
- [x] C3.3 Hook the operations into the tree rows: selection and expansion after results, opening a created file through the B3 prompts, retargeting the open document on rename and move, and the delete warning (path: crates/made-app/src/explorer_view.rs)
- [x] C3.4 Register `explorer_file_ops` (path: crates/made-app/src/lib.rs)

Shared touch-point note: C3 also changes `TreeModel::select` in `crates/made-explorer/src/tree.rs` so that a symlink row is selected as the link itself, not as its resolved target, which keyboard rename and delete of a symlink row need.

### C4. Permanent delete
- [x] C4.1 Add failing tests for: guarded permanent deletion of a file, a non-empty folder and a symlink inside the current root only; every symlink, at the top or inside a folder (to a file, to a folder, dangling), removed as a link and never followed, with the outside target and its contents unchanged; symlinked-ancestor escapes and the root refused; a partial failure (a child that cannot be removed) leaving the rest in place and reporting that part remains; generation-tagged results; and no git invocation [P] (path: crates/made-explorer/tests/permanent_delete.rs)
- [x] C4.2 Implement the guarded permanent delete (path: crates/made-explorer/src/permanent_delete.rs)
- [x] C4.3 Register `permanent_delete` (path: crates/made-explorer/src/lib.rs)

### C5. Git recoverability determination
- [x] C5.1 Add failing tests for: a tracked unmodified file, folder and symlink (recoverable); an untracked, an ignored, an unstaged-modified, a staged-modified (including staged-new) and a conflicted entry, and an entry flagged assume-unchanged or skip-worktree whose content differs from the commit (not recoverable); a folder holding one untracked file, one ignored file or an empty folder (not recoverable); an empty folder; an entry outside every working tree; git missing; a failed or timed-out status read; the fail-closed filter-scope refusal; submodule and nested-repository content; a symlink judged as the link and never followed; the flag reads (assume-unchanged and skip-worktree) done through the hardened read-only reads; the hardening shared with status reads (configuration overrides, scrubbed environment, optional locks off) and the output and time bounds; and no git write, with the read added to the closed read set as a read-only entry, every undetermined case returning not recoverable [P] (path: crates/made-remote/tests/git_recoverable.rs)
- [x] C5.2 Add the recoverability reads, status and the flag listing, to the closed read allowlist, after D1.2 (path: crates/made-remote/src/git.rs)
- [x] C5.3 Implement the determination on the hardened status and flag reads, from an entry path to recoverable or not recoverable (path: crates/made-remote/src/git_recoverable.rs)
- [x] C5.4 Register `git_recoverable` (path: crates/made-remote/src/lib.rs)

Note (C5): the determination also reads `rev-parse --show-superproject-working-tree` (closed read set, read-only) to tell an entry inside a submodule whose `.git` is a folder, forces `core.filemode=true` on its status read, and treats anything named `.git` (any letter case) at or under the entry as not recoverable, because git never lists it.

### C6. Denied renames on Windows

In `f4c2c7f`. Ticked for what the commit holds; independently reviewed PASS on 2026-12-01, and in the suite of `d82d806` (the numbers are in section 2 of the tasks of `git-discard-and-rich-preview`). Checkpoint C6 is its own because Checkpoint C was ticked before.

- [x] C6.1 Add tests that a rename and a move of a folder wait for a reader that goes away, that a rename that stays denied says so, changes nothing and works later, and on Windows that a file shared with nobody for a moment is renamed and moved (path: crates/made-app/tests/explorer_file_ops.rs)
- [x] C6.2 Try a denied rename or move again on a root with Windows name rules, with unit tests of which failures are tried again and how often (path: crates/made-app/src/explorer_file_ops.rs)
- [x] C6.3 Tell the Windows error that a file is shared with nobody (path: crates/made-platform/src/open_regular.rs)
- [x] C6.4 Export it (path: crates/made-platform/src/lib.rs)

### Checkpoint C6
- [ ] verify `Rename and move wait for a passing reader on a Windows root` passes in `a_rename_on_a_windows_root_waits_for_a_reader_that_goes_away`, `a_move_on_a_windows_root_waits_for_a_reader_that_goes_away`, `a_rename_on_a_windows_root_that_stays_denied_says_so_and_changes_nothing` and, on Windows only, `a_file_that_a_program_shares_with_nobody_for_a_moment_is_renamed_and_moved` (tests/explorer_file_ops.rs), and in `a_denied_operation_on_a_windows_root_is_tried_again_a_bounded_number_of_times`, `a_denied_operation_on_a_posix_root_is_not_tried_again`, `another_failure_is_not_tried_again` and `a_file_shared_with_nobody_is_tried_again_where_the_error_means_that` (src/explorer_file_ops.rs)
  - [v] All of these passed in the Windows `Build and test` job of CI run 46636441130 on `f539458`. Open: the same job on a commit that holds `9a50cee`.

### Checkpoint C7
- [ ] verify `Folder above a shown file is renamed, moved or deleted` passes in `renaming_a_folder_two_levels_above_the_shown_file_keeps_it_shown_and_watched`, `moving_a_folder_above_the_shown_file_keeps_it_shown_and_watched`, `the_shown_file_stays_scrolled_where_it_was_when_a_folder_above_it_is_renamed`, `a_rename_that_fails_puts_the_watch_of_the_shown_file_back`, `a_folder_with_the_shown_file_goes_to_the_trash_with_no_watch_in_it`, `a_trash_that_fails_puts_the_watch_back_and_a_change_made_meanwhile_is_noticed`, `a_folder_with_the_shown_file_is_deleted_permanently` and `a_permanent_deletion_that_fails_puts_the_watch_back`, and `Shown file of another tab` in `a_folder_with_a_file_another_tab_shows_is_renamed`, `a_folder_renamed_and_back_in_one_tab_is_still_watched_in_another` and `a_folder_trashed_in_one_tab_and_restored_by_another_program_is_shown_again_in_another` (explorer_file_ops.rs)
  - The tasks are G10 of `git-discard-and-rich-preview`. The suite of `d82d806` passed on macOS; open: the Windows job, where a shown file held the folder, and Linux. The other tab's document is not followed to the new place, only its own tab's is.

### Checkpoint C
- [x] verify every local scenario of `Explorer File Operations` and `Explorer file operation presentation`, including `Git-recoverable delete without a trash`, `Delete not recoverable from git without a trash`, `A folder is recoverable only if all its contents are`, `Outside a repository or recoverability undetermined`, `Symlinks are judged as the link`, `Change between the check and the deletion`, `Trash found unavailable after confirming`, `Permanent deletion that fails partway`, `Permanent delete confirmation states permanence` and `Recoverable delete confirmation is ordinary` (the SSH variants at model level), and the operations half of `Write path traversal blocked`, pass

## D. Git change diff view

### D1. Hardened diff read
- [x] D1.1 Add failing tests for: no external diff or textconv run (repository config and `GIT_EXTERNAL_DIFF`); the filter-driver rules on working-tree diffs (local-scope `clean` not run, old git neutralizing all drivers, fail-closed → unavailable); a 2 MiB bound; per-section comparison (staged vs last commit, working tree vs staged, untracked all added, deleted all removed, rename both paths); binary, mode-only and submodule-id results; and the diff reads added to the closed read set as read-only entries, with no git write added [P] (path: crates/made-remote/tests/git_diff.rs)
- [x] D1.2 Extend the closed read allowlist with the diff reads and expose the driver-scope helpers to sibling modules (path: crates/made-remote/src/git.rs)
- [x] D1.3 Implement the hardened diff read and parse it into bounded structured hunks (path: crates/made-remote/src/git_diff.rs)
- [x] D1.4 Register `git_diff` (path: crates/made-remote/src/lib.rs)
- [x] D1.5 Add failing tests that the app wrapper allows only the new diff reads and runs them off the UI thread with root generations (path: crates/made-app/tests/worktree.rs)
- [x] D1.6 Implement the diff read wrapper (path: crates/made-app/src/worktree.rs)

### D2. Diff presentation
- [x] D2.1 Add failing tests for: unified rows with old/new numbers and `+`/`-` markers; side-by-side alignment with filler and shared vertical scroll; the toggle kept for the session and not restored after restart; header contents, with Open file absent for deleted files; binary, oversized, mode-only, submodule, `Diff unavailable`, stale and `No changes` states; no staging action; and a "Merge Changes" row routed to the editable file view [P] (path: crates/made-app/tests/diff_view.rs)
- [x] D2.2 Implement the diff view model and rendering (path: crates/made-app/src/diff_view.rs)
- [x] D2.3 Route git-view file rows to the diff, conflicted rows to the editor, and directory rows to nothing, through the B3 selection prompt (path: crates/made-app/src/explorer_view.rs)
- [x] D2.4 Add the diff arm to the left surface, with Close returning to the terminal and root changes clearing the diff (path: crates/made-app/src/explorer_view.rs; `ui.rs` only gains the prompt wording for the diff intent)
- [x] D2.5 Register `diff_view` (path: crates/made-app/src/lib.rs)

### Checkpoint D
- [x] verify every scenario of `Git change diff view`, `Git-view row shows an icon and a status dot` (Git-view row icon and status dot), and `Diff reads never run repository conversions` (Hardened read-only git reads) pass locally

## E. Branch switcher and hardened git writes

### E1. Branch reads and writes
- [x] E1.1 Add failing tests for: no hook ever running (hooks directory and configured hooks path; `post-checkout`, `reference-transaction`, `pre-commit`; and hooks defined in configuration, `hook.<name>.command`, with the write refused with a reason when configured hooks cannot be determined or disabled); scrubbed `GIT_*` environment; no credential prompt or editor opened; the output bound; a slow write never killed at a time limit (still-running state after a reasonable time, an implementation constant of 3 s, no second write meanwhile, result shown when git finishes, list re-read, no stale `.git/index.lock`) and a local write abandoned at app quit only by stopping git and all its child processes; submodule recursion off; partial clone failing without network; the filter gate (local smudge refuses the switch and the remote-tracking choice with no branch left behind, while create-at-HEAD and delete still work; global LFS works, skipped and labeled when git-lfs is absent; old git refuses only when a driver exists; unreadable scopes refuse); names never read as options; git's refusal surfaced for a dirty tree; unmerged delete, current-branch delete and branch-in-worktree refused; create at HEAD and at a detached HEAD; invalid names; remote-tracking resolution (create tracking, switch to existing tracking, refuse non-tracking with the exact message); the branch list excluding symbolic remote HEADs and never fetching; and a hardened branch-list read [P] (path: crates/made-remote/tests/git_branch.rs)
- [x] E1.2 Add the branch-list read to the closed read allowlist, after D1.2 (path: crates/made-remote/src/git.rs)
- [x] E1.3 Implement the branch list and the closed write set (switch, create with optional upstream, safe delete) with directory and configured hooks disabled (refusing when configured hooks cannot be determined or disabled), the filter gate, lock-taking runs, bounded output and no kill at a time limit (path: crates/made-remote/src/git_branch.rs)
- [x] E1.4 Register `git_branch` (path: crates/made-remote/src/lib.rs)
- [x] E1.5 Add failing tests that the only git writes are the three branch operations and that the read allowlist stays read-only (path: crates/made-app/tests/scope_boundary.rs)
- [x] E1.6 Add failing wrapper tests for generation- and epoch-gated branch reads and writes, after D1.5 (path: crates/made-app/tests/worktree.rs)
- [x] E1.7 Implement the branch wrapper (path: crates/made-app/src/worktree.rs)

### E2. Branch list presentation
- [x] E2.1 Add failing tests for: the head line as a keyboard-reachable `Switch branch` control that keeps its existing hover text; list order (local with current first, then `Remote branches`); the current marker; activating the current branch row closing the list with no change; the create row pinned last; the trash shown only on hover or focus of non-current local rows; inline confirm and cancel; git messages inline; the busy state with a single operation, the still-running state after the same 3 s constant with no kill, the result shown when git finishes and the list re-read, and, when the list was closed meanwhile, the head line updated and a refusal shown once as a dismissible notice in the explorer card and not again at the next open; close triggers; Up/Down/Enter/Delete; `Branches unavailable`; sanitized and truncated hostile names; and the unborn-branch repository [P] (path: crates/made-app/tests/branch_switcher.rs)
- [x] E2.2 Implement the branch list popup (path: crates/made-app/src/branch_switcher.rs)
- [x] E2.3 Make the head line the activatable control and anchor the popup, in the header region (path: crates/made-app/src/explorer_view.rs)
- [x] E2.4 Add a failing test that a switch to a branch missing the explorer root folder shows that the folder no longer exists while the terminal keeps running, then make it pass (path: crates/made-app/tests/unavailable_root.rs)
- [x] E2.5 Register `branch_switcher` (path: crates/made-app/src/lib.rs)

Note (E2): `GitRunner::read_metadata` falls back to the existing `BranchCurrent` read (`symbolic-ref`) only when `rev-parse --abbrev-ref HEAD` fails because `HEAD` is an unknown revision (a branch with no commit), never after a timeout or any other failure, so the git view and head line exist for an unborn branch.

### E3. Bare repositories

In `0d636de`. Ticked for what the commit holds; independently reviewed PASS on 2026-12-01 (round 2; its last nits were fixed after it and not reviewed again), and in the suite of `d82d806`.

- [x] E3.1 Extend `an_embedded_bare_repository_is_not_used_for_reads_or_writes` to every shape git takes for one, to a git that does not know `safe.bareRepository`, and to what must stay usable (path: crates/made-remote/tests/git_branch.rs)
- [x] E3.2 Add tests of the refusal and its status, of the filesystem bound and of what git finds first (path: crates/made-remote/tests/git_pipes/mod.rs)
- [x] E3.3 Look for a bare repository before every git process of the runner (path: crates/made-remote/src/git.rs)

### Checkpoint E3
- [x] verify `Embedded bare repository is not used` (Hardened git branch writes) passes in `an_embedded_bare_repository_is_not_used_for_reads_or_writes` (git_branch.rs) and `a_bare_repository_is_refused_with_git_s_own_status`, `a_bare_repository_on_another_filesystem_is_not_found` and `what_git_finds_before_a_bare_repository_is_left_to_git` (git_pipes)
  - Evidence: the suite of `d82d806` on macOS, git 2.54; [v] `an_embedded_bare_repository_is_not_used_for_reads_or_writes` passed in the Linux and the Windows `Build and test` jobs of CI run 46636441130 on `f539458`, and the Linux companion jobs (git 2.30) passed on `f539458` and `d82d806`.
  - The emulated old git and the cases of links, pipes and modes run on Unix only; discards share the runner and have no test of their own for it.

### Checkpoint E
- [x] verify every scenario of `Branch switcher`, `Source control writes limited to branches`, `Hardened git branch writes`, and `Branch list read is hardened` (Hardened read-only git reads) pass locally

## F. Remote parity for B–E

### F1. Protocol
- [x] F1.1 Add failing tests for: new operations (conditional save with expected version and owning-root identity, chunked media read bounded to 16 MiB, create/rename/move/permanent delete, the recoverability read for a delete, diff read, branch list, branch writes as a start request acknowledged within the RPC bound plus a completion frame or bounded polling, each RPC under 10 s); capability flags that default to false for an older companion; frame and size bounds; authority, epoch and generation routing; and rejection of malformed or stale frames [P] (path: crates/made-remote/tests/protocol.rs)
- [x] F1.2 Implement the protocol additions, additive within the current major version (path: crates/made-remote/src/protocol.rs)

### F2. Server filesystem
- [x] F2.1 Add failing tests for: server-side conditional byte-exact save; saves of the retained document, dirty or clean, confined to its owning root; containment and non-regular refusal; the media cap; create, rename and move via the shared guarded operations; permanent recursive delete that removes symlinks without following them; a partial-failure report; the recoverability reads (status and assume-unchanged or skip-worktree flags) executed on the server with the hardened reads and no git write, returning not recoverable for every undetermined case and every flagged entry; and no host path use [P] (path: crates/made-remote/tests/filesystem.rs)
- [x] F2.2 Implement the server filesystem operations by reusing the `document`, `save`, `file_ops`, `permanent_delete` and `media` modules of made-explorer and the `git_recoverable` determination of this crate, using only media classification and the size cap, not the image or font decoders, which sit behind a non-default cargo feature (A2.4) (path: crates/made-remote/src/filesystem.rs)

### F3. Supervisor
- [x] F3.1 Add failing tests for: tab-scoped dispatch of the new operations; writes only from client requests and never replayed after reattach; diff, branch and recoverability operations executed with the hardening, with no hook marker (directory or configured) written on the server; a slow branch write never killed at a time limit, not subject to the companion's 9 s git deadline, with its completion delivered to the attached client after the RPC bound, and a write left running when the client quits or detaches; and outcome-unknown reporting only when the connection drops mid-operation [P] (path: crates/made-remote/tests/supervisor.rs)
- [x] F3.2 Implement dispatch and capability advertisement (path: crates/made-remote/src/supervisor.rs)

### F4. Client
- [x] F4.1 Add failing tests for: requests carrying authority, epoch and generation; the save-conflict mapping; save during disconnection failing with the SSH-09 reason while edits are kept and nothing is replayed; an older companion making actions unavailable with a program-neutral reason; the delete confirmation variant (ordinary or permanent) selected from the server's recoverability result, with a lost connection, a malformed or stale reply or a refusal counting as not recoverable, and the determination repeated after confirmation; a branch write still running past the client's RPC bound with the connection alive shown as still running with no failure or unknown mapping, its result shown and the list re-read on completion, unknown outcome only on connection loss; and stale replies rejected [P] (path: crates/made-app/tests/remote_workspace.rs)
- [x] F4.2 Implement the remote client operations (path: crates/made-app/src/remote_workspace.rs)
- [x] F4.3 Serve the editor, media, diff and branch list over the remote workspace in the remote preview orchestration, after B3 (path: crates/made-app/src/workbench.rs)
- [x] F4.4 Hook explorer file operations, diff activation and the branch switcher into the remote explorer, after C3, D2 and E2 (path: crates/made-app/src/explorer_view.rs)
- [x] F4.5 Add controlled SSH parity scenarios for remote edit and save, save conflict, save during disconnection, file operations, permanent delete with an outside symlink, recoverable and not recoverable deletes (tracked unmodified, untracked, ignored, modified, flagged assume-unchanged or skip-worktree, a folder with one untracked file, outside a repository, git missing), media, diff, branch operations with directory and configured hooks, a branch switch outlasting the ten-second RPC bound, connection loss mid-operation, and an older companion (path: tests/ssh/parity.py)

### Checkpoint F
- [x] verify every scenario of `Remote explorer and preview parity (SSH-03)`, `Remote Git parity (SSH-04)` and `Remote security and private state (SSH-08)`, and the SSH variants of `Repository hooks never run`, `Config-defined hooks never run`, `Slow branch switch completes`, `Repository-controlled hooks never execute on selection` and `Diff reads never run repository conversions`, pass in F1–F4 tests and the F4.5 harness, with environment combinations that were not executed labeled `UNVERIFIED` as SSH-09 requires

## G. Integration verification

- [x] G1 Run the workspace test suite, clippy with warnings denied, and formatting checks with every phase merged, and fix newly introduced warnings without suppression (path: Cargo.toml)
  - Workspace run: fmt and clippy clean; only pre-existing environmental failures remain (made-platform `shell_integration`: `private_cwd_sink_reports_without_any_terminal_output_and_keeps_profiles` and `real_installed_shells_preserve_startup_files_and_emit_local_reports`; made-terminal `pty`: `real_bash_reports_initial_and_cd_preserving_rc_hooks_and_relaunch_cleanup`), all failing on base 5968a03.
- [ ] G2 Record a manual native GUI validation pass at 1280×800 and 720×480 for editing, prompts, media, file operations with drag and drop, diff toggle and the branch list (EG-M02, EG-M11 to EG-M15), separating native from headless evidence (path: tests/e2e/ux_validation.md)

## Checkpoint G
- [ ] verify every scenario of `specs/changes/explorer-editing-and-git-actions/spec.md` maps to a passing test or a recorded, labeled evidence item, and that `Minimal Workspace Layout` and every unmodified realized requirement still pass

## Supporting files

Files added without a task of their own:

- `crates/made-app/src/remote_file_view.rs`
- `crates/made-app/tests/remote_file_ops.rs`, `crates/made-app/tests/recoverable_delete.rs`
- `crates/made-platform/src/file_replace.rs`, `crates/made-platform/src/open_regular.rs` and their tests
- Test harness modules: `app_harness`, `git_pane`, `git_repo`, `painted` and `file_view_harness` under `crates/made-app/tests/`
