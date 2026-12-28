# Architecture

Made is a native Rust desktop application built on eframe/egui with one window and independent workspace tabs. Each tab is a live shell plus explorer; OpenCode v2 is an optional enhancement started by the user. This page describes the implemented structure and ownership boundaries. Product requirements stay in [`specs/changes/archive/20261029-opencode-session-follow-v1/spec.md`](../specs/changes/archive/20261029-opencode-session-follow-v1/spec.md); UI requirements stay in [`specs/made-ui-ux.md`](../specs/made-ui-ux.md). The explorer git view delta is archived at [`specs/changes/archive/20261031-explorer-git-view/spec.md`](../specs/changes/archive/20261031-explorer-git-view/spec.md). Editing, media views, explorer file operations, the diff view and branch writes are specified in [`specs/made-ui-ux.md`](../specs/made-ui-ux.md) and [`specs/opencode-session-follow.md`](../specs/opencode-session-follow.md), merged from the archived change [`explorer-editing-and-git-actions`](../specs/changes/archive/20261203-explorer-editing-and-git-actions/spec.md); rationale is in [ADR 0014](decisions/0014-editable-preview-and-branch-writes.md).

## Crate map

| Crate | Targets | Responsibility | Workspace dependencies |
|---|---|---|---|
| [`made-app`](../crates/made-app/src/lib.rs) | library + binary | Composition root: window, workspace collection, terminals, explorer/preview composition, Open workspace screen, diagnostics, metrics, CLI. | all domain crates |
| [`made-terminal`](../crates/made-terminal/src/lib.rs) | library | `TerminalCore` boundary, VT screen state, PTY adapter, input encoding, render model. | `made-platform` |
| [`made-platform`](../crates/made-platform/src/lib.rs) | library | Only OS-specific crate: PTY/ConPTY, shell launch and cwd hooks, process lifecycle and process groups, app paths, clipboard, IME, native backdrop, home resolution, OS trash, replacement-file permissions. | none |
| [`made-explorer`](../crates/made-explorer/src/lib.rs) | library | Lazy tree, watcher, canonical path guard, editable document with atomic save and version check, explorer file operations, media classification and decoding (feature `media-decode`, off by default), highlighting (syntect with two-face grammars and Made's own code theme), root generations. | `made-platform` with default features off (permissions and ownership of a save's temporary file) |
| [`made-chat`](../crates/made-chat/src/lib.rs) | library | Conversations of the agents for the chat: one connection per agent and the UI-free model of a conversation ([Chat](integration/chat.md)). | `made-platform` |
| [`made-grok-hook`](../crates/made-grok-hook/src/lib.rs) | library + binary `made-grok-status` | Native Grok session-status hook: reads one hook event from stdin within a ~2 s deadline, appends one JSONL line to `made-grok-status.jsonl`, always exits 0 with empty stdout. Replaced the Python `status.py`; see [ADR 0006](decisions/0006-native-grok-hook.md). | `made-hook-common`, `serde_json` |
| [`made-claude-hook`](../crates/made-claude-hook/src/lib.rs) | library + binary `made-claude-status` | Native Claude Code session-status hook for the session-only `claude-code-made` plugin: reads one hook event from stdin within a ~2 s deadline, appends one metadata-only JSONL record (with the process ancestry) to the tab's private spool, always exits 0 with empty stdout. See [Claude Code](integration/claude-code.md) and [ADR 0008](decisions/0008-claude-code-osc7501-session-plugin.md). | `made-hook-common`, `serde_json`, plus `libc` on Unix for the pid chain |
| [`made-hook-common`](../crates/made-hook-common/src/lib.rs) | library | Code both native hooks share: stdin chunk reader with the 2 s deadline, timestamp and JSON text helpers, field lookups, the panic-silent `main` wrapper and the Windows process snapshot for parent pids. Decoders, status rules and record formats stay in each hook. See [ADR 0009](decisions/0009-static-integration-modules.md). | none (`serde_json`, plus `windows-sys` on Windows) |
| [`made-bridge`](../crates/made-bridge/src/lib.rs) | library | Loopback WebSocket server, protocol state machine, session snapshots, config composition and immutability guard, token helpers. | none |

The OpenCode plugin is TypeScript outside the Cargo workspace at [`plugins/opencode-made`](../plugins/opencode-made/README.md). The Phase 0 gate harness was removed after the gate; its outcomes are preserved in the [Phase 0 gate record](records/20261025-phase-0-gate.md), with integration details in [OpenCode bridge](integration/opencode.md).

## Dependency direction

```text
made-app (binary + library, composition root)
├── made-terminal ──> made-platform
├── made-bridge
├── made-explorer ──> made-platform
└── made-platform (leaf, OS capabilities)
```

Rules enforced across the workspace:

1. `made-app` is the only composition root; no crate depends on it.
2. Domain crates do not form cycles. `made-terminal` and `made-explorer` may depend on `made-platform` (the explorer with default features off); `made-bridge` is an independent sibling.
3. `made-platform` is a leaf and owns OS capabilities, not product behavior.
4. OS-specific code and APIs live only in `made-platform`; the exceptions are test-only fixture selection, the Windows GUI-subsystem crate attribute in `made-app` `main.rs` (see [CI platform quirks](testing/ci-platform-quirks.md)), and the standalone native status hooks, `made-grok-hook` (parent pid), `made-claude-hook` (pid chain, file lock) and their shared `made-hook-common` (Windows process snapshot), which make small `cfg`-selected `libc`/`windows-sys` calls because they cannot depend on the app crates. [`cross_platform.rs`](../crates/made-platform/tests/cross_platform.rs) enforces this. An OS-specific startup step in `made-app` calls a `made-platform` wrapper that is a no-op elsewhere (`attach_parent_console`, `adopt_login_shell_path`).
5. Only `made-bridge` binds a network socket.
6. Only the plugin calls OpenCode APIs. `made-app` consumes normalized snapshots and never parses terminal output or talks to OpenCode.
7. Only `made-explorer` reads workspace file contents for display, and workspace writes (save, create, rename, move, delete) are explicit user actions in the owning tab that go through its path guard; integration clients, terminal output and server messages cannot request one. Git metadata, status, diffs and the branch list are resolved by [`made-app::worktree`](../crates/made-app/src/worktree.rs) over the shared hardened runner; the only git writes are the closed set in Security (see [Security](security.md#hardened-git-writes)). Bridge config code is the only reader of the user's OpenCode config.
8. Owned values and events cross crate boundaries; the app event loop owns UI state and no cross-crate mutable singleton exists.

`made-remote` is the SSH server-side companion, `made-askpass` the SSH password helper, and `made-open` (a `made-platform` binary) the `BROWSER` helper that routes pane URL requests to the confirmation card ([URL open requests](runtime/terminal-first.md#url-open-requests)); all ship in the release layout (`made-app`, `plugins/`, `remote/<target>/made-remote`, `made-askpass`, `made-open`, `agent-browser`, `agent-desktop` with its helper, `LICENSE`, `THIRD-PARTY-NOTICES.md`, `third-party/`). On servers, `made-open` is a symlink to `made-remote`. Release packaging and updates are described in [Release and CI](operations/release-ci.md) and [ADR 0007](decisions/0007-github-releases-velopack-unsigned.md).

The Agent Browser ([`made-app::browser`](../crates/made-app/src/browser/mod.rs)) runs the pinned `agent-browser` CLI shipped beside `made-app`. One `Pool` per process keeps one browser per agent conversation; a tab shows the browser of the conversation on its screen. `made-browser` (a `made-platform` binary) ships inside the agents' plugins with a skill and connects an agent's command to its conversation's browser. The user can comment on a frozen image of the page ([`feedback`](../crates/made-app/src/browser/feedback.rs)); the marked image and the text are pasted into the terminal in one write. Design: [`add-agent-browser`](../specs/changes/archive/20261225-add-agent-browser/design.md).

Agent Desktop, Made's computer use ([`made-app::desktop`](../crates/made-app/src/desktop/mod.rs)) lets a conversation's agent run the pinned `agent-desktop` CLI while the user has it on there. The browser's `Pool` tells it which conversation each tab shows, and both share the way from a command to its conversation: `made-desktop`, a `made-platform` binary in the same plugins, reaches a second endpoint of the same kind. Made starts the tool itself only to ask whether it can work (the permission on macOS, the accessibility service on Linux), in a new process each time, because a running process does not hear when macOS withdraws it. SSH tabs have none.

Heavy UI/GPU dependencies are confined to `made-app`: eframe 0.37 brings egui, winit, and wgpu. Domain crates stay UI-free. `made-terminal` uses alacritty_terminal 0.26 behind `TerminalCore`; `made-explorer` uses notify, syntect and two-face; `made-bridge` uses tungstenite, serde, sha2, getrandom, and thiserror.

## Supported targets

Made uses one source tree and one UI workflow for **macOS arm64**, **Linux x64 on X11 and Wayland**, and **Windows x64** with native OpenCode. WSL-hosted OpenCode is not a substitute for native Windows support; it remains out of scope. Build and automated coverage is defined for all three targets, while native runtime validation is tracked in the [platform matrix](testing/platform-matrix.md).

## Runtime model

[`AppModel`](../crates/made-app/src/app.rs) owns an ordered collection of workspaces keyed by stable `WorkspaceId` and one active id. A [`Workbench`](../crates/made-app/src/workbench.rs) is the complete per-tab runtime. It owns:

- one terminal pane, PTY/process session, and launch-local shell bootstrap;
- one explorer root/generation/tree/watcher/file view (document or media, plus a document kept open across an automatic root change) and its width/visibility;
- one loopback bridge, token, pane id, and optional OpenCode connection/state;
- session-follow precedence, session map/focus state, worktree metadata, diagnostics, and metrics;
- left-surface state (`Terminal` or `Preview`) and focus transfer.

Opening another folder creates a new workbench without disturbing siblings. Closing a workspace shuts down only its own PTY/process group, bridge, queues, watcher, bootstrap, and pending work; late results are generation- or id-gated. Closing the final workspace shows the Open workspace screen and starts no process. There is no restart persistence.

Module boundaries in `made-app`:

| Module | Responsibility |
|---|---|
| [`app.rs`](../crates/made-app/src/app.rs) | Workspace collection, active id, Open workspace transitions, per-tab ticking, shutdown. |
| [`ui.rs`](../crates/made-app/src/ui.rs) | Calm Editor composition, header/tabs, explorer and preview surfaces, diagnostics, Open workspace screen. |
| [`theme.rs`](../crates/made-app/src/theme.rs) | Tokens, style installation, glass painting, clear color and transparency switch. |
| [`workbench.rs`](../crates/made-app/src/workbench.rs) | One workspace runtime: shell/PTY, root follow, bridge, optional OpenCode, diagnostics, metrics. |
| [`terminal_view.rs`](../crates/made-app/src/terminal_view.rs), [`render.rs`](../crates/made-app/src/render.rs) | Terminal input/visibility, selection/copy/IME, damage-driven grid rendering. |
| [`explorer_view.rs`](../crates/made-app/src/explorer_view.rs) | Full-height tree and source-control view, full-left file view, per-workspace width/visibility. |
| [`editor_view.rs`](../crates/made-app/src/editor_view.rs), [`unsaved.rs`](../crates/made-app/src/unsaved.rs) | The editable document surface (own clipboard-key translation, line gutter) and the unsaved-edit rulebook shared by local and remote file views. |
| [`media_view.rs`](../crates/made-app/src/media_view.rs) | Image, SVG and font views. |
| [`rendered_images.rs`](../crates/made-app/src/rendered_images.rs), [`isolated_render.rs`](../crates/made-app/src/isolated_render.rs) | Images of a rendered document (one `DocumentImages` entry per source, which can serve several places at different widths, drawn at the largest asked) and SVG/font drawing in a bounded child process ([Security](security.md#untrusted-drawings)). |
| [`explorer_file_ops.rs`](../crates/made-app/src/explorer_file_ops.rs) | Create/rename/move/delete flow: confirmation choice (trash, git-recoverable or permanent), off-thread execution, stale-result gating. |
| [`diff_view.rs`](../crates/made-app/src/diff_view.rs), [`branch_switcher.rs`](../crates/made-app/src/branch_switcher.rs) | Git change diff (unified/side-by-side) and the branch list popup; the workbench runs their reads and writes off the UI thread through `worktree::BranchOps`. |
| [`commit_history_view.rs`](../crates/made-app/src/commit_history_view.rs), [`commit_graph.rs`](../crates/made-app/src/commit_graph.rs) | `COMMITS` section of the git view and its lane layout. One `CommitHistory` decides what to read and when for both transports; `worktree::GitHistoryReads` (local) and `Workbench::sync_remote_history` (SSH) only run it. A commit's file is a `DiffTarget` with a commit, shown by the diff view. |
| [`remote_file_view.rs`](../crates/made-app/src/remote_file_view.rs) | The same file view for SSH tabs; saves and operations leave as requests the companion executes. |
| [`integrations/`](../crates/made-app/src/integrations/mod.rs) | The `Integration` trait, descriptors, ranks, the static `PRODUCT` list and one module per integration (`opencode`, `grok`, `claude_code`) plus `shared` helpers. The core iterates the list at every seam. See [Adding an integration](integration/adding-an-integration.md). |
| [`session_follow.rs`](../crates/made-app/src/session_follow.rs) | Root precedence by declared integration rank, follow policy application, generations, unavailable roots. |
| [`session_map.rs`](../crates/made-app/src/session_map.rs), [`session_focus.rs`](../crates/made-app/src/session_focus.rs) | Optional session data and focus correlation/timeout. |
| [`integration_status.rs`](../crates/made-app/src/integration_status.rs) | Inactive, connected, degraded, unsupported states and reasons. |
| [`diagnostics.rs`](../crates/made-app/src/diagnostics.rs) | Selected workspace identity, cwd capability/root/source, versions, bounded redacted log. |
| [`metrics.rs`](../crates/made-app/src/metrics.rs) | Startup, cwd, activation, preview/layout, input and frame budgets. |

## Data flow

### Shell workspace

```text
launch / Open workspace / home folder
  -> platform shell launch plan (user profile + launch-local OSC 7 emitter)
  -> PTY shell in workspace folder
  -> terminal input/output + VT state
  -> validated OSC 7 cwd (bounded local absolute path)
  -> session_follow arbitration -> explorer root generation
  -> tree / watcher / preview in the owning tab
```

OpenCode is not in this path and cannot gate startup or normal shell use.

### Optional OpenCode follow

```text
OpenCode v2 TUI (user-run child inside the workspace PTY)
  -> app-owned plugin over loopback WebSocket
  -> made-bridge (per-workspace token/pane; validates hello/version/revision)
  -> normalized SessionSnapshot
  -> session_follow root precedence: connected active session directory
     > usable connected view directory (tabs enabled, no active session)
     > most recent live owned Claude Code session directory (local or remote, while OpenCode is not connected)
     > newest open Grok session directory (local or remote, while OpenCode is not connected)
     > latest shell cwd
  -> explorer root in that tab
  -> disconnect/exit falls back to the live Claude Code session, then the newest open Grok session, then latest shell cwd
```

The authoritative root order and fallback details are defined in [Root precedence](runtime/terminal-first.md#root-precedence). The connected view directory is cleared on disconnect/exit, unsupported integration, session tabs becoming unavailable, or a new connection epoch.

A snapshot or event from another workspace, an unauthenticated client, a foreign disconnect, or a stale epoch cannot change a healthy workspace. Focus requests are scoped to the owning bridge and to open sessions.

### Preview and layout

Explorer selection -> canonical path guard -> loader/refresh -> full-left file view (editable document, read-only document, or media view; a git change opens the diff on the same surface). The PTY keeps running with bounded hidden output while the file view is visible. A root change clears a clean file view and stale reads; a document with unsaved edits is kept under the guard of the root that owned it. Explorer hide/restore/resize is per workspace and never touches the shell process.

### Git observation

[`made-app::worktree`](../crates/made-app/src/worktree.rs) also reads closed-allowlist git status (`GitCommand::Status`) off the UI thread. The explorer paints that snapshot and does not invoke git. Diff and branch-list reads use the same runner; the branch switcher starts the only writes. Porcelain v1 paths are always relative to the repository root, even with pathspec `.`. `read_status` canonicalizes the explorer root and toplevel before `resolve_status_path` strips the prefix. On macOS, `/var` versus `/private/var` drops every entry otherwise.

## Threading and bounded work

- The app event loop owns UI state; background workers report through bounded channels.
- PTY reads run off the UI thread; VT parsing runs on the UI thread in `TerminalPane::pump` ([`terminal_view.rs`](../crates/made-app/src/terminal_view.rs)). A visible pane parses for at most 7 ms per frame (1024 events / 4 MiB); a hidden pane for 1 ms (32 KiB), plus one large drain (8192 events / 4 MiB / 12 ms) when its 300 ms coalescing window is due, and never paints its grid.
- The explorer tree keeps its listings on a watcher `Created` event and schedules their reload, because late FSEvents name paths that are already listed ([`tree.rs`](../crates/made-explorer/src/tree.rs)); the cached listings stay visible until the reload lands.
- The explorer tree's reloads wait in one queue ([`explorer_view.rs`](../crates/made-app/src/explorer_view.rs) `reload_queue`): at most 64 start per tick, and only while no request waits for the worker; a request the worker's backlog drops goes back to the queue, and a folder is wanted when it is loaded, expanded or in `pending_expand`.
- Tree loads and preview reads run off the UI thread, are cancellable, and carry root generations. Git status runs off the UI thread on `made-git-status` and is generation-gated; the path-prefix rule is under Git observation.
- Frames are event-driven: an idle window runs no frames (spec: [`resource-efficiency`](../specs/resource-efficiency.md)). Every worker calls a wake after the send it announces, outside locks the UI thread takes: domain crates take a plain `Wake` callback (`Arc<dyn Fn() + Send + Sync>`, no egui); [`wake.rs`](../crates/made-app/src/wake.rs) `AppWake` turns it into a repaint. `wake()` asks for a 1 ms repaint, because egui runs two passes for a zero delay; paced wakes dedupe through an `armed_until` atomic, because egui sends one winit event each time a requested delay shrinks. Hidden-tab terminal output wakes coalesced (300 ms); every other remote delivery wakes at once. Deadlines (notice TTL, reconnect backoff, update check) are re-requested inside the frame, since egui drops `request_repaint_after` made outside a pass.
- Background threads block until data, a state change or a deadline: SSH client and companion loops wait on a bell/condvar with the next protocol deadline; PTY, watcher debounce and bridge accept block. Remaining periodic work is ≥1 s (PTY exit fallback, Grok inventory while rows exist, `~/.grok` existence check), except Claude spool reads (250 ms client / 50 ms companion) while a Claude Code session is live.
- Dropping an `FsWatcher` on macOS joins the FSEvents thread (≥250 ms); explorer and Grok watchers are dropped on the `made-offload-drop` thread ([`offload.rs`](../crates/made-app/src/offload.rs)). One app-wide Grok watcher serves all tabs.
- The terminal grid is drawn by Made's own wgpu pipeline in an egui paint callback ([`grid_gpu/`](../crates/made-app/src/grid_gpu/)); glyph pixels come from egui's fonts, copied once into the grid's atlas, which is rebuilt when the font atlas generation (font, scale or `TextOptions`) changes. Panes without a wgpu render state (headless tests) draw no grid.
- Active repaint cadence (14 ms) applies only while output flows, a pump hit its cap, or input/animation is in progress. The pulse and the turning globe of a working agent last for hours, and a frame draws the whole window: the pulse asks for a frame only when its color takes its next step (`next_busy_step`), the globe runs at 20 frames per second (`BUSY_REPAINT_INTERVAL`), and beside it the pulse shows in the same frames. Paint timing uses an end-of-pass callback so activation, cwd, preview, and layout metrics end at the first submitted paint pass.
- Bridge socket/accept threads never block the event loop. One pending state snapshot per authenticated epoch is kept and replaced in place; lifecycle events outrank best-effort notices.
- Hidden-tab queues and scrollback are bounded; final software measurements recorded zero hidden-grid paints.

## Shared-contract ownership

| Contract | Owner | Consumers |
|---|---|---|
| `SessionSnapshot`, session records, protocol messages | `made-bridge::state`, `made-bridge::server` | `made-app` |
| Integration list, descriptors, ranks, follow and env policy | `made-app::integrations` | menu, launch, follow, tabs, diagnostics |
| Integration status and reasons | `made-app::integration_status` | views, diagnostics |
| Workspace root, effective root/source, rank-based precedence | `made-app::session_follow` | views, explorer root |
| Root generation and stale-event rejection | `made-explorer::root_switch` | tree, watcher, file view |
| Canonical path guard | `made-explorer::paths` | tree, file view, watcher, file operations |
| Document, version check and atomic save | `made-explorer::document`, `save` | `made-app::editor_view`, `remote_file_view`, the companion |
| Unsaved-edit rules | `made-app::unsaved` | local and remote file views |
| Create/rename/move/delete, permanent delete, OS trash | `made-explorer::file_ops`, `permanent_delete`; `made-platform::trash` | `made-app::explorer_file_ops`, the companion |
| Terminal screen/render model | `made-terminal::emulation` | `made-app::render`, terminal view |
| Platform capabilities, launch plans, app paths, backdrop status | `made-platform` | `made-terminal`, `made-app` |
| OpenCode config composition and no-write guard | `made-bridge::config`, `config_guard` | app launch path |
| Git status, diff, commit history, branch list, branch writes and discard writes; porcelain path prefix | `made-app::worktree` over `made-remote::git` | source-control view, commit list, diff view, branch switcher |

`made-explorer` receives an already-validated canonical path plus a generation token, not an app-owned `WorkspaceRoot`. `made-app` keeps the richer root/source/display model.

## Change discipline

- Do not introduce a reverse dependency to reuse app types; move shared models upstream or pass owned values.
- Do not duplicate snapshots, path guards, or platform traits in sibling crates.
- Do not add OS branches outside `made-platform`.
- Do not name an integration in core code outside the delimited remote paths (`// BEGIN remote-path (AIA-02)` regions and the whole-file remote modules); add a module and a `PRODUCT` line instead (see [Adding an integration](integration/adding-an-integration.md)). The documented exceptions are two named categories. (1) The session-channel status vocabulary, which names OpenCode because OpenCode owns the session channel: `ReasonCode::OpenCode*` and its sentences in `integration_status.rs`, the `opencode_version` peer fields in the diagnostics snapshot, the connected pill label `opencode_pill_label`, and the OpenCode copy in the sessions surfaces and session-channel log lines. (2) Preserved product copy / scope declaration (AIA-01): the restart confirmation text in `ui.rs` (`restart_confirmation_text`) and `ScopeBoundary.separate_opencode_server` in `integration_status.rs`. They are explicit allow-lists pinned in `crates/made-app/tests/integration_modules.rs`: each row names the integrations it excuses (the `integration_status.rs` row excuses only OpenCode, so a Grok or Claude Code hit there fails) and its line count, and the number of lines inside remote-path regions is pinned per core file. A new core line that names an integration, a widened remote-path region, or a stale allow-list row fails that test.
- Do not add a network listener outside `made-bridge`.
- Keep shell and explorer usable when optional integration is absent, disconnected, or unsupported.
- Keep hidden workspaces bounded and never paint inactive grids.
- Record deviations in the relevant spec change before implementation.
