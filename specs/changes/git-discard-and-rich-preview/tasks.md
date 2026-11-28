# Tasks: git-discard-and-rich-preview

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

Contract ref: `specs/changes/git-discard-and-rich-preview/` (every implementation handoff carries it). Base contract: this change builds on the active change `explorer-editing-and-git-actions`, whose implementation is already on this branch; `analyze` MUST confirm that each MODIFIED block's base text still matches that change's delta (or, for `Keyboard Focus and Accessibility` and `URL Open Confirmation Card`, the realized text) before implementation starts. Every phase is test-first: write the test, run it and confirm it fails for the intended reason, then implement until it passes. `[P]` marks a task that can run in parallel with the other `[P]` tasks of the same phase. Each task names one path. Paths marked (new) do not exist yet.

## Phase ownership and dependencies

Phases A–G can go to separate implementers. Each phase owns its new modules outright; the large existing files are shared by region and merge in the order below.

| Phase | Owns outright | Shared touch-points (region) | Depends on |
|---|---|---|---|
| A Header label + branch rows | `crates/made-app/src/file_view_label.rs` (new), `crates/made-app/tests/file_view_label.rs` (new) | `crates/made-app/src/branch_switcher.rs` and `crates/made-app/tests/branch_switcher.rs` (row painting; A before C), `crates/made-app/src/lib.rs` (one `mod` line), `crates/made-app/src/explorer_view.rs` (preview header region: `file_view_card_ui` label and pill) | None. |
| B Discard git core | `crates/made-remote/src/git_discard.rs` (new), `crates/made-remote/tests/git_discard.rs` (new), `crates/made-app/tests/scope_boundary.rs` | `crates/made-remote/src/git.rs` (`Template`, the closed write allowlist and one fixed read), `crates/made-remote/src/lib.rs` (one `mod` line), `crates/made-app/src/worktree.rs` and `crates/made-app/tests/worktree.rs` (a `DiscardOps` beside `BranchOps`) | None. |
| C Discard UI + local orchestration | `crates/made-app/src/git_discard_view.rs` (new), `crates/made-app/tests/git_discard.rs` (new), `crates/made-app/tests/git_pane/mod.rs` | `crates/made-app/src/theme.rs` (`IconGlyph` additions), `crates/made-app/src/explorer_view.rs` (git region: `local_git_body`, `git_body_ui`, `git_row_ui`; header region: `explorer_header_icons_ui` and the head line), `crates/made-app/src/ui.rs` (Undo all dialog host), `crates/made-app/src/explorer_file_ops.rs` (trash and permanent-delete entry points for one path), `crates/made-app/src/branch_switcher.rs` and `crates/made-app/tests/branch_switcher.rs` (disabled state from the shared busy gate, after A), `crates/made-app/src/workbench.rs` (local region: `pump_discards` and the write gate shared with `pump_branches`), `crates/made-app/src/app.rs` (quit abandon), `crates/made-app/src/lib.rs` | B1 merged. C2.4–C2.6 need F1.10 merged (explorer_view order). C3 needs C2. |
| D Remote discard parity | none | `crates/made-remote/src/protocol.rs` and `crates/made-remote/tests/protocol.rs` (D before G), `crates/made-remote/src/supervisor.rs` and `crates/made-remote/tests/supervisor.rs` (D before G), `crates/made-app/src/remote_workspace.rs` and `crates/made-app/tests/remote_workspace.rs` (D before G), `crates/made-app/src/explorer_view.rs` (remote region: `remote_git_body`), `crates/made-app/src/workbench.rs` (remote region), `tests/ssh/parity.py` (discard cases; D before G) | B1 and checkpoint C3. D2.4 needs F2.6 merged (workbench order). |
| E Markup model | `crates/made-explorer/src/markup/mod.rs` (new), `crates/made-explorer/src/markup/model.rs` (new), `crates/made-explorer/src/markup/markdown.rs` (new), `crates/made-explorer/src/markup/html.rs` (new), `crates/made-explorer/src/markup/links.rs` (new), `crates/made-explorer/tests/markup.rs` (new), `crates/made-explorer/tests/fixtures/markup/` (new), `crates/made-explorer/Cargo.toml` | `crates/made-explorer/src/lib.rs` (one feature-gated `mod` line), `.github/scripts/build-linux-companion.sh` and `.github/scripts/build-macos-companion.sh` (package guard) | None. |
| F Rendered view | `crates/made-app/src/rendered_view.rs` (new), `crates/made-app/tests/rendered_view.rs` (new), `crates/made-app/assets/document-fonts/` (new), `crates/made-app/tests/document_font_assets.rs` (new), `scripts/subset-document-fonts.sh` (new, only if subsetting), `crates/made-app/Cargo.toml` | `crates/made-app/src/render.rs` (embedded face registration), `crates/made-app/src/media_view.rs` (`isolated_options` font database), `crates/made-app/src/url_open.rs` (document origin and its unit tests), `crates/made-app/src/ui.rs` (card anchoring over the file view; after C), `crates/made-app/src/explorer_view.rs` (file-view dispatch arm and toggle; after A, before C), `crates/made-app/src/workbench.rs` (link open and reveal; after C3.3), `crates/made-app/src/lib.rs` | E checkpoint. A merged for the label call. F2.6 needs C3.3 merged. |
| G Image loading | `crates/made-platform/src/image_fetch.rs` (new), `crates/made-platform/tests/image_fetch.rs` (new), `crates/made-app/src/rendered_images.rs` (new), `crates/made-app/tests/rendered_images.rs` (new) | `crates/made-platform/src/lib.rs` (one `mod` line), `crates/made-platform/Cargo.toml`, `crates/made-remote/src/protocol.rs` and `crates/made-remote/tests/protocol.rs` (after D), `crates/made-remote/src/supervisor.rs` and `crates/made-remote/tests/supervisor.rs` (after D), `crates/made-app/src/rendered_view.rs` (image slots, after F), `crates/made-app/src/remote_file_view.rs` (local images of remote documents), `crates/made-app/tests/remote_workspace.rs` and `tests/ssh/parity.py` (rendered-document cases, after D), `crates/made-app/src/lib.rs` | G1 none. G2 needs E checkpoint. G3 needs checkpoint D. G4 needs checkpoint F and G3. |
| H Docs and integration verification | `README.md`, `tests/e2e/ux_validation.md` | none | All phases. |

Hotspot merge order:
- `crates/made-app/src/explorer_view.rs`: A (preview header) → F (file-view dispatch, F1.10) → C (git region, header icons and head line, C2.4–C2.6) → D (remote region).
- `crates/made-app/src/workbench.rs`: C (local, C3.3) → F (links, F2.6) → D (remote, D2.4).
- `crates/made-app/src/ui.rs`: C (C2.6) → F (F2.4).
- `crates/made-app/src/branch_switcher.rs` and its tests: A → C.
- `crates/made-remote/src/protocol.rs`, `crates/made-remote/src/supervisor.rs`, their tests, `crates/made-app/tests/remote_workspace.rs` and `tests/ssh/parity.py`: D → G.
- `crates/made-remote/src/git.rs` and `crates/made-app/src/worktree.rs`: B only; D builds on B through `git_discard.rs`.
- `crates/made-app/src/rendered_view.rs`: F → G.
- `crates/made-app/src/lib.rs`, `crates/made-explorer/src/lib.rs`, `crates/made-remote/src/lib.rs` and `crates/made-platform/src/lib.rs` receive one-line module registrations and merge trivially.

## A. Header label and branch rows

### A1. Mode label
- [ ] A1.1 Add failing tests for the label of every file view state: writable text clean and dirty, SVG/Markdown/HTML in `Rendered` and `Source`, dirty Markdown back in `Rendered`, read-only text, raster image, font, binary, oversized, loading, unavailable, deleted-on-disk with unsaved edits, retained document, conflicted file from Merge Changes, older-helper remote text, and the diff (`DIFF`) [P] (path: crates/made-app/tests/file_view_label.rs)
- [ ] A1.2 Implement a pure `mode_label` over the file view state returning `EDITOR`, `PREVIEW` or `DIFF` (path: crates/made-app/src/file_view_label.rs)
- [ ] A1.3 Register `file_view_label` (path: crates/made-app/src/lib.rs)
- [ ] A1.4 Replace the fixed `PREVIEW` section label in `file_view_card_ui` with `mode_label`, keep the read-only pill beside `PREVIEW` for read-only documents, and update the existing header assertions that expect `PREVIEW` for writable text (path: crates/made-app/src/explorer_view.rs)

### A2. Branch rows without a border
- [ ] A2.1 Add failing painted tests: no row paints a stroke in any state (rest, current, hover, focus, confirming), focus paints the inset `BG_SELECTED` fill with primary text, hover paints `BG_HOVER`, focus wins over hover, fills of the first and last rows stay inside the clip while scrolled, and trash/check/x buttons paint a complete inside focus ring [P] (path: crates/made-app/tests/branch_switcher.rs)
- [ ] A2.2 Remove `paint_focus_ring` from branch rows, paint the focus fill inset within the list clip, and use `paint_inside_focus_ring` for the row's icon buttons (path: crates/made-app/src/branch_switcher.rs)

### Checkpoint A
- [ ] verify `Header label per mode`, `Text file opens editable`, `Read-only document presentation`, `Preview header has no age counter or terminal action` (Full-Left Preview Presentation) pass in A1.1 and the updated header tests of A1.4, and the unchanged `Full-Left Preview Presentation` scenarios still pass
- [ ] verify `Current branch row has no border`, `Keyboard focus is visible without a ring`, `Icon buttons in a row keep their focus ring` (Branch list row states) pass in A2.1; the branch-list part of `Visible focus on persistent controls` (Keyboard Focus and Accessibility) passes in A2.1

## B. Discard git core

### B1. Closed discard writes
- [ ] B1.1 Add failing tests against real temporary repositories: restore of a modified, a deleted and a type-changed path to the index; unstage of a staged modification, addition, deletion, rename (both paths, including a previous path outside the explorer root) and submodule pointer; unstage in an unborn repository keeping the file, for both a `sha1` and a `sha256` repository, through the empty-tree source; an object-format read that echoes the flag text back with exit status 0 (git older than 2.29, simulated by a fake git program) treated as `sha1`; refusal when the object format read returns anything else; the `restore -h` probe selecting `--pathspec-from-file` or bounded operand batches, with a fake git that lacks the option; partially staged files in both directions; literal paths (`*.txt`, `a[1].txt`, `:x.md`, `-rf.txt`, a name with a space, one with a newline, one with non-UTF-8 bytes); a write over 5,000 paths passed through `--pathspec-from-file=- --pathspec-file-nul` with no argument-length failure; hooks of the hooks directory, a configured hooks path and configuration-defined hooks (including `post-index-change`) never run, and refusal when configured hooks cannot be determined; inherited `GIT_*` variables not reaching git; the restore filter gate (local-scope driver, old git with a global driver, failed scope read) with the exact message; unstage neutralizing repository drivers and failing closed on unreadable scopes; global LFS restore with real content; partial clone failing without transport; no submodule recursion; the write never killed past its soft deadline and reported as still running; the status re-read skipping paths whose state changed [P] (path: crates/made-remote/tests/git_discard.rs)
- [ ] B1.2 Change the scope audit first, in the same commit as B1.3: the branch write set stays exactly as today, a separate discard set is asserted to equal exactly eight vectors: `restore --worktree --` and `restore --staged --`, each in its plain and `--pathspec-from-file=- --pathspec-file-nul` form, and four `--source` vectors, `restore --staged --source=<sha1 empty tree> --` and `restore --staged --source=<sha256 empty tree> --` each in both forms; `rev-parse --show-object-format` and the `restore -h` probe are asserted to be read-only templates that write nothing, and the `restore` verb ban for `GIT_SOURCES` is relaxed only for the discard template constants and the probe constant; `reset`, `checkout`, `clean`, `rm` and `stash` stay banned everywhere (path: crates/made-app/tests/scope_boundary.rs)
- [ ] B1.3 Add the discard templates and the fixed `rev-parse --show-object-format` read to the typed template set, with `--literal-pathspecs`, and the `sha1` and `sha256` empty-tree constants (path: crates/made-remote/src/git.rs)
- [ ] B1.4 Implement restore and unstage requests, the filter gate for restore, status-style neutralization for unstage, the empty-tree unstage for unborn repositories, the once-per-program `restore -h` probe for `--pathspec-from-file` support, paths written NUL-separated to git's standard input where supported and otherwise passed as literal operands in bounded batches, the object-format echo treated as `sha1`, the per-path pre-write state check, bounded outcomes and the `WriteControl` reuse for soft deadlines and quit (path: crates/made-remote/src/git_discard.rs)
- [ ] B1.5 Register `git_discard` (path: crates/made-remote/src/lib.rs)
- [ ] B1.6 Add `git_discard.rs` to `GIT_SOURCES` with the same verb rule as B1.2, once B1.4 exists (path: crates/made-app/tests/scope_boundary.rs)
- [ ] B1.7 Add failing tests for a local `DiscardOps` worker: one write at a time, root-generation gating, stale results dropped, abandon at quit stopping git and its children [P] (path: crates/made-app/tests/worktree.rs)
- [ ] B1.8 Implement `DiscardOps` on the shared runner, mirroring `BranchOps` (path: crates/made-app/src/worktree.rs)

### Checkpoint B
- [ ] verify the local parts of every scenario of `Hardened git discard writes` except `Untracked deletion runs no git write` pass in B1.1 (the Undo all dialog part of `Repository-defined filters refuse a restore but not an unstage` passes in C1.1), `Stale discard results` (local) passes in B1.7, and the closed write set holds in B1.2 and B1.6

## C. Discard UI and local orchestration

### C1. Row model and Undo all model
- [ ] C1.1 Add failing model tests: which rows offer Undo (Changes, Staged, Untracked file rows; not Merge Changes, directory, submodule or intent-to-add Changes rows); tooltip and accessible names per section; inline question per section and trash usability (`Move … to Trash?`, `Recycle Bin` on Windows, `Delete … permanently?`); `Confirm` tooltips (`This cannot be undone.`, staged content lost); the `unsaved edits` marker; Confirm disabled while probing; trash-unavailable fallback to the permanent question; Cancel, Escape and focus-out restoring; Undo all counts per section, unchanged-row count, permanence and unrecoverable statements, open files with unsaved edits, filter refusal leaving only Cancel (the Undo all dialog part of `Repository-defined filters refuse a restore but not an unstage`); step order restore → unstage → delete, stop on failure, no deletion of files made untracked by unstage, trash-unavailable files kept; per-section result text [P] (path: crates/made-app/tests/git_discard.rs)
- [ ] C1.2 Implement the inline confirmation state machine, question texts with name-first truncation, the Undo all plan and dialog text, and the result summary (path: crates/made-app/src/git_discard_view.rs)
- [ ] C1.3 Register `git_discard_view` (path: crates/made-app/src/lib.rs)

### C2. Git view presentation
- [ ] C2.1 Add harness helpers to drive git-view rows, the Undo button, inline confirmation and the Undo all dialog by pointer and keyboard [P] (path: crates/made-app/tests/git_pane/mod.rs)
- [ ] C2.2 Add failing presentation tests with C2.1: the Undo button before the status dot only on hover or focus, Tab from the row reaching it with an unclipped inside focus ring and a 24×24 target, path truncation before it, activation not opening a diff, the inline confirmation painted in the row, `Undo all changes` shown before the view icons only while a row offers Undo and absent otherwise, the head line truncating before it with its hover text kept, and the dialog's keyboard operation with Escape choosing Cancel [P] (path: crates/made-app/tests/git_discard.rs)
- [ ] C2.3 Add the undo and undo-all glyphs (curved arrow; curved arrow over lines) to the app-drawn icon set (path: crates/made-app/src/theme.rs)
- [ ] C2.4 Paint the Undo button before the status dot on hover or focus with a 24×24 target and an inside focus ring, truncate the path before it, keep row activation separate from the button, and paint the inline confirmation in the row (path: crates/made-app/src/explorer_view.rs)
- [ ] C2.5 Show the `Undo all changes` icon action immediately before the Explorer and Source Control icons only while a row offers Undo, and truncate the head line before it (path: crates/made-app/src/explorer_view.rs)
- [ ] C2.6 Host the Undo all dialog as a workspace-owned, keyboard-operable dialog with Escape choosing Cancel (path: crates/made-app/src/ui.rs)

### C3. Orchestration
- [ ] C3.1 Expose the explorer's trash move and permanent link-safe deletion for one path so Undo reuses them without the git recoverability check (path: crates/made-app/src/explorer_file_ops.rs)
- [ ] C3.2 Add failing workbench tests: one write gate shared by discards and branch writes in a tab, controls disabled while a write runs, still-running state, results in the row or one explorer-card notice, status re-read before writing with skips reported, still-untracked check before each deletion, folders left empty kept after deleting untracked files, clean views refreshing, dirty views keeping edits with the disk-change or no-longer-exists notice, an open diff showing `No changes`, no document saved [P] (path: crates/made-app/tests/git_discard.rs)
- [ ] C3.3 Implement `pump_discards`, the shared write gate with `pump_branches`, the untracked deletion path through C3.1, and the result surfaces (path: crates/made-app/src/workbench.rs)
- [ ] C3.4 Abandon a running local discard at quit by stopping git and its children, reporting nothing further (path: crates/made-app/src/app.rs)
- [ ] C3.5 Add failing tests that branch-list rows, trash, create and remote-tracking actions are disabled and start nothing while a discard runs, reading the same shared busy state as C3.3, and re-enable when it finishes [P] (path: crates/made-app/tests/branch_switcher.rs)
- [ ] C3.6 Disable branch-list actions from the shared busy state instead of the branch-only busy flag (path: crates/made-app/src/branch_switcher.rs)

### Checkpoint C
- [ ] verify every local scenario of `Git view discard actions` passes in C1.1, C2.2, C3.2 and C3.5 (`One write at a time` in C3.2 and C3.5), and `No other git write is offered`, `Discard actions stay closed`, `Banned explorer actions stay absent` (Source control writes limited to branches) pass in C2.2
- [ ] verify `Writes happen only on explicit user action` and `Write path traversal blocked` (Security and Local-Only Integration) pass with the discard cases in C3.2, `Untracked deletion runs no git write` (Hardened git discard writes) passes in C3.2, and the git-view part of `Visible focus on persistent controls` (Keyboard Focus and Accessibility) passes in C2.2

## D. Remote discard parity

### D1. Protocol and server
- [ ] D1.1 Add failing protocol tests for discard start, acknowledgement, status polling and completion frames, bounded paths and outcomes, zero-id and oversized frames rejected, and a capability flag for discards [P] (path: crates/made-remote/tests/protocol.rs)
- [ ] D1.2 Add the discard messages and capability flag mirroring the branch-write messages (path: crates/made-remote/src/protocol.rs)
- [ ] D1.3 Add failing supervisor tests: discards run through `git_discard` inside the remote root, untracked deletions are permanent and link-safe on the server, writes outlive a detach under the SSH-07 lease, stale epochs rejected [P] (path: crates/made-remote/tests/supervisor.rs)
- [ ] D1.4 Handle discard requests and the server-side untracked deletion in the companion (path: crates/made-remote/src/supervisor.rs)

### D2. Client
- [ ] D2.1 Add failing client tests: start-and-poll, still running past the RPC bound while connected, unknown outcome for unfinished steps on connection loss with no retry and a status re-read after reconnect, older companion making Undo unavailable with the program-neutral reason, permanent-deletion questions for untracked rows and the SSH Undo all dialog text [P] (path: crates/made-app/tests/remote_workspace.rs)
- [ ] D2.2 Implement the remote discard client and older-companion gating (path: crates/made-app/src/remote_workspace.rs)
- [ ] D2.3 Wire Undo and Undo all into the remote git view, with the permanent-deletion questions for untracked rows (path: crates/made-app/src/explorer_view.rs)
- [ ] D2.4 Route remote discard results and the shared write gate in the remote region, after F2.6 (path: crates/made-app/src/workbench.rs)
- [ ] D2.5 Add SSH container cases: remote discard of each section, Undo all, hooks marker absent on the server, filter refusal, connection loss mid-Undo all (path: tests/ssh/parity.py)

### Checkpoint D
- [ ] verify `Remote repository and worktree presentation`, `Remote discard`, `Connection lost during a discard`, `Older companion without branch support` (Remote Git parity (SSH-04)) pass in D2.1 and D2.5; `Undo all on an SSH workspace states permanence` and the SSH case of `Permanent deletion of an untracked file` (Git view discard actions) pass in D2.1; the SSH parts of `Repository hooks never run for a discard` and `Stale discard results` (Hardened git discard writes) pass in D1.3 and D2.5; the discard case of `Remote injection and containment attacks` (SSH-08) passes in D1.1 and D1.3

## E. Markup model

### E1. Parsing to a UI-neutral model
- [ ] E1.1 Add markup fixtures: a copy of the repository `README.md`, GFM elements (aligned table, task list, strikethrough, angle and extended autolinks, footnotes, setext headings, references), nested lists starting at 3 with mixed bullets and quotes, fenced code with `rust`, `ts`, `css`, `sh`, `unknownlang` and no tag, the README HTML subset (aligned blocks, sized images, `br`, `kbd`, `sub`, `sup`, `details` open and closed, `picture` with dark and light sources), an HTML page with head, scripts, styles, event and `style` attributes, iframe, form, video and an unknown element, malformed HTML (unclosed, misnested, stray `<` and `&`, unterminated comment, 200 nested `div`), and a generated 1.9 MiB stress document [P] (path: crates/made-explorer/tests/fixtures/markup/)
- [ ] E1.2 Add failing model tests for each fixture: block structure and order, heading levels and GitHub anchor slugs with duplicates, alignment, image sources with width/height/percentage and alt text, picture source choice, details state, dropped and degraded elements, ignored attributes, depth cap at 64, code block language tags, link and image source classification (web, relative file, root-relative, fragment, outside-root candidate, other scheme, `data:` image, `data:` non-image), and bounded parse time for the stress document; the test file is compiled only with the `markup` feature [P] (path: crates/made-explorer/tests/markup.rs)
- [ ] E1.3 Add a CommonMark/GFM parser and an HTML tokenizer as optional pure-Rust dependencies with default features off, behind a new non-default `markup` feature (path: crates/made-explorer/Cargo.toml)
- [ ] E1.4 Define the document model: blocks, inlines, alignment, images, links, anchors, code blocks with language (path: crates/made-explorer/src/markup/model.rs)
- [ ] E1.5 Convert the Markdown AST to the model, routing raw HTML through the HTML builder (path: crates/made-explorer/src/markup/markdown.rs)
- [ ] E1.6 Implement the tolerant HTML tree builder for the allowed subset with recovery rules, dropped elements, text degradation and the depth cap (path: crates/made-explorer/src/markup/html.rs)
- [ ] E1.7 Implement link and image source classification, percent-decoding, query and fragment stripping, and GitHub slugs, leaving path-guard resolution to the caller (path: crates/made-explorer/src/markup/links.rs)
- [ ] E1.8 Expose `parse_markdown` and `parse_html` with a revision key for stale-result rejection (path: crates/made-explorer/src/markup/mod.rs)
- [ ] E1.9 Register `markup` behind `#[cfg(feature = "markup")]` (path: crates/made-explorer/src/lib.rs)
- [ ] E1.10 Add the parser and tokenizer crates (and their markup-only dependencies) to the companion package guard regex, and fail the build if `cargo tree -p made-remote -e features` shows `feature "markup"` (path: .github/scripts/build-linux-companion.sh)
- [ ] E1.11 Apply the same guard and feature check to the macOS companion build (path: .github/scripts/build-macos-companion.sh)

### Checkpoint E
- [ ] verify the model-level parts of `GitHub Flavored Markdown elements`, `Nested lists and block quotes`, `README HTML subset`, `HTML file renders a safe subset` and `Malformed HTML` (Rendered Markdown and HTML view) pass in E1.2
- [ ] verify `cargo tree -p made-remote -e features` lists neither `feature "markup"` nor the markup crates, and `crates/made-app/tests/no_webview.rs` still passes

## F. Rendered view

### F1. Painting, toggle and typography
- [ ] F1.1 Add failing view tests: Markdown and HTML open in `Rendered` with the toggle, `Source` editable, rendered view following unsaved edits, unsaved indicator and Save in both modes, prompts applying in `Rendered`, mode reset per file, conflicted files opening in `Source`, heading sizes and rules, emphasis in distinct faces, lists, quotes, task boxes, tables scrolling, code highlighted with the shared highlighter, `kbd`/`sub`/`sup`, details toggling by pointer, Enter and Space, alignment, hover-only scroll bars, body text never below 10 px, text selection and copy to the clipboard (SHOULD; recorded as skipped with its reason if not met), Tab through links and summaries with focus rings, scrolling keys, Escape to the card, no input blocking for the stress document, and the README block structure at 1280×800 with image placeholders [P] (path: crates/made-app/tests/rendered_view.rs)
- [ ] F1.2 Add the document faces: Ubuntu Bold, Ubuntu Light Italic if the pinned upstream release has it (otherwise Ubuntu Italic) and Ubuntu Bold Italic, and DejaVu Sans and DejaVu Sans Bold for SVG text, from pinned upstream releases, unmodified unless subset by F1.5 (path: crates/made-app/assets/document-fonts/)
- [ ] F1.3 Add the upstream license texts unchanged, `LICENSE-Ubuntu` (including the Ubuntu Font Licence conditions on derivatives) and `LICENSE-DejaVu` (path: crates/made-app/assets/document-fonts/)
- [ ] F1.4 Add the provenance README with the table used by `assets/terminal-font/README.md` (upstream project, pinned version, release asset URL and sha256, source face, license, what each face is used for) and the update procedure (path: crates/made-app/assets/document-fonts/README.md)
- [ ] F1.5 If any face is subset, add a reproducible, hash-pinned subsetting script that reproduces the committed files byte for byte and keeps all name records; skip when the faces ship unmodified (path: scripts/subset-document-fonts.sh)
- [ ] F1.6 Add an offline asset-audit test like `terminal_font_assets.rs`: exactly the expected files, release asset hashes, license texts present and unchanged, README rows matching the files (path: crates/made-app/tests/document_font_assets.rs)
- [ ] F1.7 Embed the faces with `include_bytes!` and register them as font families used only by the rendered view and the SVG text database (path: crates/made-app/src/render.rs)
- [ ] F1.8 Enable the `markup` feature of `made-explorer` and SVG text rendering, with `usvg` built without `system-fonts` and `memmap-fonts` (path: crates/made-app/Cargo.toml)
- [ ] F1.9 Give `isolated_options` a font database holding only the embedded DejaVu faces, still resolving no external, network or file reference, and add a test that SVG text renders without system fonts (path: crates/made-app/src/media_view.rs)
- [ ] F1.10 Add the Markdown and HTML arm to the file-view dispatch with the `Rendered`/`Source` toggle and the mode label from A1.2, before C2.4 merges (path: crates/made-app/src/explorer_view.rs)
- [ ] F1.11 Implement the rendered view: virtualized block layout per width, off-thread parse with stale-result rejection, link and summary focus, selectable text, image slots with alt-text placeholders (path: crates/made-app/src/rendered_view.rs)
- [ ] F1.12 Register `rendered_view` (path: crates/made-app/src/lib.rs)

### F2. Links and the document-origin card
- [ ] F2.1 Add failing link tests: web links only through the card; relative file links opening in the file view with the unsaved-edits prompt; folder links revealing the folder; fragment scrolling; outside-root, symlink-escape, missing, `file:`, `mailto:` and `javascript:` links showing a notice; tooltips with sanitized targets; underlined link style [P] (path: crates/made-app/tests/rendered_view.rs)
- [ ] F2.2 Add failing unit tests in the module's test block: a document origin, keyboard operation (`Dismiss` focused first, Tab and Shift+Tab, Enter on Open only once armed, Escape dismissing), one visible card per pane (a terminal-origin card shown only while the terminal is visible and otherwise pending unarmed, a document request replacing only a pending document card with re-arming and never a terminal card, both origins pending at once, closing the file view removing a pending document card), terminal-origin coalescing and refusal unchanged, count-only diagnostics (path: crates/made-app/src/url_open.rs)
- [ ] F2.3 Implement the document origin, per-origin pending cards and the visible-surface rule in the prompt model (path: crates/made-app/src/url_open.rs)
- [ ] F2.4 Paint a document-origin card centered over the file view card with its scrim, keyboard focus and focus return to the file view card, after C2.6 (path: crates/made-app/src/ui.rs)
- [ ] F2.5 Route web link activation from the rendered view to the pane's prompt (path: crates/made-app/src/rendered_view.rs)
- [ ] F2.6 Route relative link activation to the file view and folder reveal under the owning root's path guard, after C3.3 (path: crates/made-app/src/workbench.rs)

### Checkpoint F
- [ ] verify `Markdown opens rendered with a source toggle`, `Unsaved Markdown edits are protected in rendered mode`, `GitHub Flavored Markdown elements`, `Nested lists and block quotes`, `Code blocks are highlighted`, `README HTML subset`, `HTML file renders a safe subset`, `Malformed HTML`, `Conflicted Markdown opens as source`, `Large document stays responsive` and `Rendered view is keyboard operable` (Rendered Markdown and HTML view) pass in F1.1; `Link to the web asks first`, `Relative and fragment links` and `Link from a document with unsaved edits` pass in F2.1
- [ ] verify `A document link card is keyboard operable`, `One visible card per pane` and `Document link while a terminal card is pending` (URL Open Confirmation Card) pass in F2.2, the unchanged card scenarios still pass, and the asset audit F1.6 and the SVG text test of F1.9 pass

## G. Image loading

### G1. Hardened fetcher
- [ ] G1.1 Add failing fetcher tests with an injectable resolver and a local test server treated as public: URL rejection (user information, controls, bidi, over 2048 bytes, non-http schemes); a table of refused addresses derived from the IANA special-purpose registries with listed cases (`127.0.0.1`, `0.0.0.0`, `10.0.0.5`, `100.64.0.1`, `169.254.169.254`, `172.16.0.1`, `192.0.0.1`, `192.0.2.1`, `192.168.1.1`, `198.18.0.1`, `198.51.100.1`, `203.0.113.1`, `224.0.0.1`, `240.0.0.1`, `255.255.255.255`, `::`, `::1`, `fe80::1`, `fec0::1`, `fc00::1`, `2001:db8::1`, `ff02::1`, `::ffff:192.168.1.1`, `64:ff9b::a00:1`, `2002:c0a8:101::1`) and accepted public cases; connecting only to the checked address; names resolving only to refused addresses; ports on the Fetch bad-port list refused; manual redirects capped at 5, each re-checked, redirect to another scheme and `https` to `http` failing; proxy disabled with `HTTP_PROXY`, `HTTPS_PROXY` and `ALL_PROXY` set; no cookie, authorization or referrer header and a `Made` user agent; a 16 MiB cap on decoded bytes with a gzip bomb stopping at the cap; 15 s end to end including a slow DNS answer and a slow redirect chain; non-success status failing; the resolver API behavior of the pinned client version [P] (path: crates/made-platform/tests/image_fetch.rs)
- [ ] G1.2 Pin the HTTP client to an exact version for its resolver API, disable proxy support and cookies, and add no webview or C dependency (path: crates/made-platform/Cargo.toml)
- [ ] G1.3 Implement the fetcher with the registry-derived address policy, bad-port list, resolve-check-connect resolver, manual redirects, end-to-end deadline and decoded-byte bound (path: crates/made-platform/src/image_fetch.rs)
- [ ] G1.4 Register `image_fetch` under the desktop feature (path: crates/made-platform/src/lib.rs)

### G2. Image sources, decoding and cache
- [ ] G2.1 Add failing loader tests: local relative and root-relative resolution under the owning root's path guard with percent-decoding; outside-root, symlink-escape, `file:`, host-absolute and `javascript:` sources refused; `data:` images accepted only for image types within 16 MiB; content sniffing over names and declared types; bounded decoding (16 MiB, 16384 px, 128 MiB) with first frames; downscaling on decode to the displayed size and at most 2048 px per side, decoding again from cached bytes when shown larger; per-document budgets of 256 images, 256 MiB decoded memory and 64 MiB downloaded bytes with the remaining images showing alternative text and one quiet note; SVG images through the isolated renderer with bundled-font text; in-memory cache shared by URL, bounded and never written to disk, with images reused from it costing no download budget in another document; Refresh retrying failures; stale results dropped [P] (path: crates/made-app/tests/rendered_images.rs)
- [ ] G2.2 Implement the image loader, budgets and session cache on the bounded media decoders and the G1 fetcher, off the UI thread with a small fixed concurrency (path: crates/made-app/src/rendered_images.rs)
- [ ] G2.3 Register `rendered_images` (path: crates/made-app/src/lib.rs)

### G3. Remote local images
- [ ] G3.1 Add failing protocol tests for a bounded document-image read of a regular file inside the root, independent of its extension, with the 16 MiB cap, chunking under the frame limit, a capability flag, and rejection of oversized or malformed frames [P] (path: crates/made-remote/tests/protocol.rs)
- [ ] G3.2 Add the document-image read messages and capability flag, after D1.2 (path: crates/made-remote/src/protocol.rs)
- [ ] G3.3 Add failing supervisor tests: the read refuses traversal, symlink escape and non-regular files on the server, honors the cap, and is not limited to media extensions [P] (path: crates/made-remote/tests/supervisor.rs)
- [ ] G3.4 Handle the document-image read in the companion, after D1.4 (path: crates/made-remote/src/supervisor.rs)
- [ ] G3.5 Read local images of remote documents through the document-image read, with older companions yielding alternative text (path: crates/made-app/src/remote_file_view.rs)
- [ ] G3.6 Add failing remote tests: a remote README's inside image read on the server, an outside image refused with alternative text, a relative link opening the remote file, remote images requested by the client, and rendering from text on an older companion, including one that supports media views but not the document-image read, with local images showing alternative text and the program-neutral reason [P] (path: crates/made-app/tests/remote_workspace.rs)
- [ ] G3.7 Add SSH container cases capturing server network activity while a rendered README with `https://` images and local images is open, after D2.5 (path: tests/ssh/parity.py)

### G4. Wiring
- [ ] G4.1 Fill rendered-view image slots from the loader, with alternative text and a broken-image mark on failure, the budget note, and in-place layout updates (path: crates/made-app/src/rendered_view.rs)

### Checkpoint G
- [ ] verify every scenario of `Images in rendered documents` passes in G1.1 and G2.1 (`Remote workspace images` in G3.6 and G3.7), `Rendered documents read only inside their root` (Security and Local-Only Integration) passes in G2.1 for images and F2.1 for links, `Remote rendered document` (SSH-03) passes in G3.3 and G3.6, and `Remote images are fetched by the client only` (SSH-08) passes in G3.7
- [ ] verify `Repository README renders like GitHub` (Rendered Markdown and HTML view) passes as a painted test with its local icon image loaded, and `crates/made-app/tests/no_webview.rs` still passes with the new dependencies

## H. Docs and integration verification
- [ ] H1 Update README claims for both changes: replace "Made never writes to git" and "read-only" source-control and preview wording with the editable file view (explicit save), rendered Markdown and HTML, explorer file operations, branch switch/create/delete and Undo/Undo all with their hardening and confirmations, automatic remote images in rendered documents, and the limitations line; keep "no webview" (path: README.md)
- [ ] H2 Add manual checks at 1280×800 and 720×480 for the header labels, branch rows (no clipped border, focus fill), Undo hover and inline confirmation, the Undo all dialog and head line truncation, the repository README side by side with its github.com rendering, image loading online and offline, and the document-origin link card over the file view (path: tests/e2e/ux_validation.md)

## Checkpoint H
- [ ] verify `Repository README renders like GitHub` by the H2 side-by-side check, and every spec scenario maps to a passing automated test or a recorded H2 check
