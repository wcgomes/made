# Tasks: open-external-files

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- Outside-workspace opens are read-only; writes stay under the existing root/retained-owner guards.
- Known TUI roots open directly; all other outside folders ask once per canonical folder and remember allow/deny in memory for the app session (per server over SSH).
- Shared read logic must be gated for SSH by a new `capabilities.outside_read` flag; older companions keep the existing refusal.
- Codex chat title uses `name` else `preview`, and still applies `thread/name/updated`.

## Interfaces
- `made-platform::tui_data_roots(home, environment)` returns canonical existing TUI root folders for local and remote capabilities.
- `made-explorer::paths::PathGuard` exposes shared read-only root grants and read resolution without widening `resolve_existing`, `resolve_for_create` or saves.
- `made-remote::protocol` adds optional `grant` fields on read operations and capability `outside_read` + `tui_roots`; server enforces the canonical grant folder and returns read-only document results for outside paths.
- `made-app::tab_mode::TabModes` stores app-session outside-folder decisions per host; `Workbench` owns the outside-folder prompt and carries out the pending local or remote open.

## 1. Shared roots and local read-only path guard
- [x] 1.1 Add `made_platform::tui_data_roots` with unit tests for default and env-overridden roots; update `made-remote/src/main.rs` capabilities and `made-app` local checks to use it (executor: main)
- [x] 1.2 Add read-only grants/resolution to `made-explorer::paths::PathGuard` with tests proving read opens work while `resolve_existing`, `resolve_for_create` and save remain strict; switch `PreviewLoader`, `MediaLoader`, `PreviewRefresher`, `markup::links::resolve_file` and `root_reader` to read resolution and non-writable outside text (executor: main)

## Checkpoint
- [x] `cargo test -p made-platform -p made-explorer` passes and verifies the read/write separation of the path guard.

## 2. Local outside-folder prompt and chat opens
- [x] 2.1 Add per-session outside-folder decisions to `TabModes` and an outside prompt to `Workbench`/`ui.rs` with Allow/Cancel and Escape, sanity-tested with UI model tests (executor: main)
- [x] 2.2 Gate local chat image/artifact/file opens and rendered-document outside links on root/TUI-root/remembered folder/prompt; grant read-only root on allow and open with line/anchor; add regression tests for direct, prompt, remember-allow, remember-deny and read-only behavior (executor: main)

## Checkpoint
- [x] `cargo test -p made-app` covers local outside opens and the prompt flow.

## 3. SSH companion outside read-only grant
- [x] 3.1 Extend protocol with gated `outside_read`, `tui_roots` and optional read `grant` on preview/media/document/document-image/link operations; update protocol validation, server filesystem read guards and remote workspace read paths, with protocol and remote tests proving outside reads are read-only and ungranted paths stay refused (executor: main)
- [x] 3.2 Gate SSH chat image/artifact/file opens on TUI server roots/remembered server folders/prompt; sync allowed folders into `RemoteWorkspace`; keep older helpers refusing with the existing message; add remote chat tests (executor: main)

## Checkpoint
- [x] `cargo test -p made-remote -p made-app` passes for remote outside reads and refusals.

## 4. Codex chat title fallback
- [x] 4.1 Emit Codex chat title from `thread.name` else `thread.preview`; add a `made-chat` test that an unnamed thread with preview shows the preview and is replaced by `thread/name/updated` (executor: main)

## Checkpoint
- [x] `cargo test -p made-chat codex` passes for the title fallback.

## 5. Documentation and verification
- [x] 5.1 Update `wiki/security.md` with the read-only outside behavior, session folder memory and accepted residual; run relevant crate tests and clippy/hygiene; then run `verify` (executor: main)
