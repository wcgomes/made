# Test Strategy

Made's tests are layered: fast domain/model tests, real PTY/bridge integration tests, an OpenCode TUI smoke, the historical Phase 0 plugin gate, and a Linux/Xvfb UX validation pass. The **normative scenario list** is the 97-row core/UI checklist plus supplemental `UP-*` visual-polish rows in [`tests/e2e/ux_validation.md`](../../tests/e2e/ux_validation.md); the 2026-10-26 results are summarized in the [v1 evidence record](../records/20261026-v1-evidence.md). Requirements remain in [`specs/changes/archive/20261029-opencode-session-follow-v1/spec.md`](../../specs/changes/archive/20261029-opencode-session-follow-v1/spec.md) and [`specs/changes/archive/20261029-made-ui-ux-v1/spec.md`](../../specs/changes/archive/20261029-made-ui-ux-v1/spec.md); do not treat this page as a substitute for the checklist or those specs.

## Layers and commands

| Layer | Command | What it covers |
|---|---|---|
| Rust workspace | `cargo test --workspace` | Unit, model, PTY, bridge, explorer, platform and app tests across all crates. Current Linux baseline: 658 passed, 0 failed, 2 ignored across 49 binaries. |
| Format/lint | `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings` | House style and warnings-as-errors. |
| App UI model | `cargo test -p made-app --test ui_model` | Mint header accent, fallback clear alpha 215, 26/24 card-edge header geometry and wordmark gaps, `+` placement, Sessions/Explorer order, wordmark About trigger (pointer and Enter/Space, active-workspace gating, no fill, focus ring), About default content, fixed compact/expanded height, active accent toggle, animated on-demand diagnostics reveal/reset, workspace-tab states per the [UI spec](../../specs/changes/archive/20261029-made-ui-ux-v1/spec.md) and scaled red close, faded splitter, no-outline Explorer/picker rows, picker tree expansion/keyboard/path chip/minimal scroll, Explorer animation, preview roundtrip, scrollbars, primary-screen terminal glass/alternate-screen opaque terminal surface, exactly-one-glass-layer fixture at 1280/720, conditional Explorer glass (native 24/32 vs fallback 188/194) with fallback Explorer contrast coverage, quiet chrome, Diagnostics previous-log absent/present/copy/tooltip, 720 warning containment, and startup `.1` permission states. |
| Workspace tabs | `cargo test -p made-app --test workspace_tabs` | Independent PTYs/roots/bridges, close-owner, hidden output, deleted-cwd recovery. |
| Launch / Open workspace | `cargo test -p made-app --test launch_workspace`; `workspace_picker`; `open_workspace`; `invalid_workspace` | Home default, explicit path, Open workspace screen model and folder tree, fallback errors. |
| Session follow/focus | `cargo test -p made-app --test session_follow`; `session_focus`; `degraded`; `diagnostics` | Root precedence, status transitions, focus timeout, diagnostics, 4 KiB message cap, 512 KiB text budget, previous-log path/copy data. |
| Bridge | `cargo test -p made-bridge` | Protocol, auth/replacement, snapshot bounds, config injection/immutability, security. |
| Explorer | `cargo test -p made-explorer` | Tree, watcher, root generation, preview guards, path guard. |
| Terminal | `cargo test -p made-terminal` | VT emulation, input encoding, PTY/ConPTY behavior. |
| Platform | `cargo test -p made-platform` | Paths, shell integration, contract tests, native backdrop, exact-threshold log rotation, lock symlink/directory/permission/timeout refusal, public rename-failure refusal, mode preservation, and barrier-synchronized append/rotation. |
| Plugin | `cd plugins/opencode-made && npm test && npm run typecheck` | Lifecycle, handshake, state bounds, focus, reconnect, redaction. Current: 39/39 plus typecheck. |
| Phase 0 gate (historical) | Harness removed after the gate | Real OpenCode v2.1.4 TUI: load, auth, tabs, worktree location, focus, reconnection, config immutability. 19/19 + 5/5; outcomes in the [Phase 0 record](../records/20261025-phase-0-gate.md). |
| Real TUI smoke | `cargo test -p made-app --test opencode_tui -- --nocapture` | PTY/TerminalCore runs a real OpenCode TUI when installed; skips otherwise. |
| App smoke | `cargo run -p made-app -- --smoke-test` | Creates the window, pumps frames, prints `made smoke: OK`, exits. |
| Session-follow E2E | `tests/e2e/run-session-follow-e2e.sh` | Real window plus synthetic plugin: bridge -> root follow -> explorer. Not real OpenCode evidence. |

CI runs `cargo nextest run --workspace --profile ci` (config in [`.config/nextest.toml`](../../.config/nextest.toml)) and the doctests with `cargo test --doc`. Each test runs in its own process, so a `static Mutex` in a test file no longer serializes tests; use a nextest test group (`one-at-a-time`) for tests that must run alone. Locally, `cargo nextest run --workspace` took 341 s against 901 s for `cargo test --workspace` (2026-12-07, M4). Run local suites with `env -u BROWSER` when the shell was opened from Made: `launch_env_characterization` goldens fail with `BROWSER` set.

## Scenario validation

[`tests/e2e/ux_validation.md`](../../tests/e2e/ux_validation.md) maps every core-spec scenario to a method (automated, Xvfb, real shell/spike, manual pending) and evidence. It has 97 pre-split scenario rows plus thirteen supplemental `UP-*` rows covering workspace launch, integration loading, shell follow, tabs, layout, session follow, worktrees, session map, preview, explorer updates, degraded state, terminal fidelity, cross-platform delivery, security, responsiveness, diagnostics, scope boundary, and the 2026-10-26/27 visual refinements.

The 2026-10-26 snapshot is in the [v1 evidence record](../records/20261026-v1-evidence.md); the current status below supersedes its baseline. A row is not “passed” merely because a model test exists; native/manual rows require native evidence.

## Evidence layout

| Location | Contents |
|---|---|
| [`tests/e2e/ux_validation.md`](../../tests/e2e/ux_validation.md) | Normative 97-row scenario checklist, supplemental `UP-*` rows, and evidence method. |
| [v1 evidence record](../records/20261026-v1-evidence.md) | Baseline, verified behavior, open gaps, and performance summary. |
| [Performance](../performance.md) | Final release software measurements and method. |
| [Platform matrix](platform-matrix.md) | Build/automated coverage versus native runtime evidence. |
| [CI platform quirks](ci-platform-quirks.md) | Non-obvious ConPTY, macOS, path, close-drain, and timing behavior. |

The wiki carries distilled outcomes only. Screenshots are ad hoc validation artifacts and are intentionally not committed or maintained here; raw logs, JSON, and historical runs are also excluded.

## Isolation rules

Every app-level run **must** isolate user state; unisolated app-model tests can write the real `~/.local/state/made/log` during shutdown. Run the workspace tests only with all of `HOME`, `USERPROFILE`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME`, `TMPDIR`, and `XDG_RUNTIME_DIR` under a scratch root:

```bash
root=/tmp/opencode/made-log-rotation-20261027/verify-home
rm -rf "$root"
mkdir -p "$root/home" "$root/tmp" "$root/runtime"
chmod 700 "$root/runtime"
HOME="$root/home" \
USERPROFILE="$root/home" \
XDG_CONFIG_HOME="$root/home/.config" \
XDG_DATA_HOME="$root/home/.local/share" \
XDG_STATE_HOME="$root/home/.local/state" \
XDG_CACHE_HOME="$root/home/.cache" \
TMPDIR="$root/tmp" \
XDG_RUNTIME_DIR="$root/runtime" \
  cargo test --workspace
```

Direct runs use the same environment:

```bash
HOME="$root/home" \
USERPROFILE="$root/home" \
XDG_CONFIG_HOME="$root/home/.config" \
XDG_DATA_HOME="$root/home/.local/share" \
XDG_STATE_HOME="$root/home/.local/state" \
XDG_CACHE_HOME="$root/home/.cache" \
TMPDIR="$root/tmp" \
XDG_RUNTIME_DIR="$root/runtime" \
  cargo run -p made-app -- --smoke-test /path/to/workspace
```

`--smoke-test` with a workspace starts the real workbench and can read real app paths/config. The folder-less form stays on the Open workspace surface so CI does not start a shell in the user's home. `unset WAYLAND_DISPLAY` when forcing X11; set `LIBGL_ALWAYS_SOFTWARE=1` for software rendering. The per-test re-exec isolation in `ui_model`/`workspace_tabs` adds `TMPDIR`/`XDG_RUNTIME_DIR`; the top-level command must still set them for every other app test.

Tests that construct an `AppModel` or add saved SSH server metadata must run through the existing isolated child helper (`isolated()` in `ui_model` and `workspace_tabs`), which re-execs the test binary with a temp HOME and a `MADE_*_TEST_HOME` marker, instead of building the model in the parent test process. Every registry-capable helper must assert that the resolved app-data directory starts with that temp root before its first write, and before any `AppModel` construction in that helper, failing closed otherwise; `add_ssh_metadata` persists immediately, so there is no safe later check.

Do not set `TMPDIR` (or other app-path variables) for the whole test process: `IsolatedAppPaths` in [`ui.rs`](../../crates/made-app/src/ui.rs) swaps them under a lock that only its own users take, so any other test running in that process reads the swapped values. A test that needs a private `TMPDIR` uses the private child helper (`private_home`). A helper that re-executes the test binary does so explicitly (`current_exe` in the test), and product code never defaults to its own program for this: the drawing child needs `isolated_render::set_program`, so a unit test cannot start its own harness.

The SSH parity script ([`tests/ssh/parity.py`](../../tests/ssh/parity.py)) has the scenario `root-change-answer-lost`: the connection goes with the answer to a root change, and the resumed client must be told the generation and select the root again under it. Tests that wait for remote media or images must pump them (`pump_images` in the harness of [`remote_workspace.rs`](../../crates/made-app/tests/remote_workspace.rs)), or the media never arrives. The app-data scan in `app_data_isolation.rs` matches functions by name, so a local variable may not share the name of an isolating helper. After `rsync -a` into a private copy of the sources, touch the sources: so that cargo sees them as changed. (The last point is from the maintainers, not checked in code.)

Tests that hold git hold it at a gate, never at a fixed sleep: a file the test opens when it is ready (`Gate` in [`worktree.rs`](../../crates/made-app/tests/worktree.rs)), a wait of five minutes at most, opened when the test ends however it ends, and ended with its folder. Slow macOS runners missed fixed delays. Polling loops treat a missing file as not yet written, because git removes and recreates files on a restore (`text_or_none` in `tests/ssh/parity.py`). A remote bench test that runs longer than 3 s of real time sets the safety net off (`without_safety_net`), so every request it counts has another cause. Tests of the info row settle before they read a frame, and tests of media wait until the loop pumps.

Frames the client queues are written by another thread: a test that drains the written frames after a pump must first wait for the frame it means to drop (`pump_until` in the `workbench.rs` remote tests), or one still on its way is left for the test to answer or not.

Test-module conventions the scans rely on: `#[cfg(test)]` directly followed by `mod tests`, and that module last in its file, so no production code follows it unscanned (`app_data_isolation.rs`, `integration_modules.rs`). The tests of `made-remote`'s `git.rs` live in [`tests/git_pipes`](../../crates/made-remote/tests/git_pipes/mod.rs) and are pulled in by `#[path]`, because the scope audit allows exactly one `Command::new(` in the git sources (`scope_boundary.rs`). In fixtures with a `post-index-change` hook, read status with `--no-optional-locks`: a plain status writes the index and would run the hook. Test git that may touch credentials must reset `credential.helper` in its temp HOME: on macOS Apple git's bundled system gitconfig sets `osxkeychain`, which pops Keychain dialogs on the developer's desktop under a temp HOME (the runner scrubs `GIT_CONFIG*`, so `GIT_CONFIG_NOSYSTEM` cannot be used). Mutation snapshots must be keyed by crate-qualified paths: `made-app` and `made-remote` both have `git_sync.rs`.

Guard the guard with the non-destructive canary: re-run one helper in a child whose HOME is a disposable directory but with the isolation marker removed, then assert that the helper panics and that no registry file exists anywhere under that canary root. This detects ambient writes without touching the developer's real registry; the canary must never call the unisolated helper in the parent process, and a full workspace run must still leave the real registry unchanged.

## Current status

- Rust: 658 passed, 0 failed, 2 ignored across 49 binaries on Linux x64 WSL2; fmt/clippy clean.
- CI: all workflows observed green on Linux, macOS x64/arm64, and Windows x64 at the 2026-10-28 snapshot (macOS x64 was dropped on 2026-12-07), including workspace tests, display/native smoke, and development artifacts. This is automated/smoke evidence, not native UX validation.
- Release: `release.yml` runs an installed-layout smoke per target and form, and `upgrade-check.yml` updates the previous release in place; the native Grok hook has Rust tests ported 1:1 plus a packaged-hook test with no Python on PATH. Build/CI Python scripts under `.github/scripts` have their own tests. See the [release record](../records/20261106-v0-1-0-release.md).
- Plugin: 39/39 and typecheck pass.
- Phase 0: 19/19 gate plus 5/5 supporting against OpenCode v2.1.4.
- UI/behavior: Linux automated/headless evidence for launch, tabs, preview, Explorer, glass fallback, conditional Explorer glass, and primary/alternate terminal surfaces, picker, bash cwd, deleted-cwd recovery, 10k startup, final software performance, bounded diagnostics-log rotation/retention and previous-log presentation, and the current visual refinements (mint accent, darker 215 fallback clear, card-edge 26/24 header with 42/36 content top, right-side wordmark with 24/18 gaps, `+` after tabs, Sessions/Explorer order, MADE wordmark About trigger and About diagnostics active/animated reveal, workspace-tab states per the [UI spec](../../specs/changes/archive/20261029-made-ui-ux-v1/spec.md), scaled red close, faded splitter, no-outline rows, inline picker tree expansion/keyboard/path chip/minimal scroll, fading scrollbars).
- Not validated: native Linux desktop, full native macOS UX, and Windows/ConPTY runtime UX (green CI smoke is not native evidence), native log-lock/reparse behavior, final-exit log failure visibility (stderr only), real zsh/fish/PowerShell, live real-OpenCode switching, native IME/clipboard/mouse, hardware-GPU pacing, Windows native backdrop rendering, Phase 15 post-fix terminal pixel parity, native Explorer tint contrast, packaged artifact launch.

Related: [Platform matrix](platform-matrix.md), [CI platform quirks](ci-platform-quirks.md), [Performance](../performance.md), [v1 evidence](../records/20261026-v1-evidence.md).

Idle and wake tests ([`idle_harness`](../../crates/made-app/tests/idle_harness/mod.rs), `idle_repaint.rs`, `idle_wake.rs`, `idle_hidden.rs`) run `AppModel::logic` and `ui` inside one egui pass on the real clock, as eframe does; `AppHarness::render` runs `logic` outside a pass, which loses repaint requests and has no fonts (`ctx.fonts` panics there). egui's `set_request_repaint_callback` fires only when a request shortens the pending delay, so a test that must see every wake uses `set_repaint_observer`. `idle_wake.rs` counts a wake only when its cause is outside the frame-cadence files; settle waits until the explorer watcher install is done, because a late install under load wakes the window.

The terminal grid paints its glyphs as cached `Shape::Mesh`es (see [Performance](../performance.md#terminal-frame-cost)), so a frame's shapes carry no terminal text: a test that checks what the terminal shows reads `TerminalPane::painted_text` (with `grid_paint_count` when it must prove a paint happened); scanning `Shape::Text` finds only UI labels.

## Trying a plugin change with real agents

Antigravity, Codex and Grok use the plugin that Made installed for the user, not the one beside the running build. A development build has version `0.0.0-dev`, which never replaces an installed release, so a session started from it still runs the old plugin and the change seems not to work. Build a copy stamped with the installed release's own number (`scripts/bump-version.sh`): that replaces the installed plugin only where the version rule of its spec says so, as for a copy without the skill. Never stamp a number that is not released yet, because the real release would then keep the test copy. Claude Code and OpenCode load the package beside the running build.
