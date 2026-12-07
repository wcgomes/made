# Tasks: drop-macos-intel

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- Branch `perf/instanced-terminal-renderer` (PR #54), main checkout, no worktree.
- Desktop targets after the change: `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`; update channels `osx-arm64`, `linux-x64`, `win-x64`.
- Companion and remote hook targets after the change: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`.
- An Intel Mac server (`Darwin` + `x86_64`) must take the existing unsupported-target path; no new user-facing text.
- Third-party steps in `release.yml` and reusable workflows stay pinned to immutable versions (REL-01).

## Sweep
Every task removes all references in its paths found by `git grep -nE 'x86_64-apple-darwin|osx-x64|macos-x64|macos-15-intel|MacosX64|Darwin:x86_64|Darwin.{0,6}x86_64|macOS x64|macOS x86_64|Intel'` plus `target_arch = "x86_64"` paired with `target_os = "macos"`. Left as they are, and excluded from the checkpoint grep: `specs/changes/archive/**`, `specs/changes/drop-macos-intel/**`, `wiki/records/**`, `.agents/**`, dated "2026-10-28 snapshot" lines in the wiki, the statements that Intel is unsupported (README download row, the SSH-09 test), historical run evidence in `tests/e2e/*.md`, and the markup fixture `crates/made-explorer/tests/fixtures/markup/README.md` with the two `rendered_view.rs` tests that read it (a frozen copy of an older README). Comments that say "Intel" about something else (e.g. `made-platform/src/macos/spawn.rs`, `tests/pty_spawn.rs`) are reworded only if they describe Intel Macs as supported.

## 1. Code
- [x] 1.1 Remove `RemoteTarget::MacosX64` and every mapping to or from `x86_64-apple-darwin` / `Darwin:x86_64` (made-remote protocol, main, supervisor; made-app ssh_servers, app, workbench; made-platform ssh scripts and target lists, detach); remove the `osx-x64` update channel and other `macos`+`x86_64` cfg paths in made-platform; update tests (e.g. made-remote/tests/bootstrap.rs, made-app/tests/ssh_servers.rs) so an Intel Mac server is detected as unsupported; array lengths such as `COMPANION_TARGETS: [&str; 4]` (made-app `app.rs`, `tests/smoke_markers.rs`) become 3; stage-script tests in made-grok-hook and made-claude-hook, made-platform `tests/cross_platform.rs`, `detach.rs`/`update.rs`/`ssh.rs` tests, made-app `tests/claude_live.rs`, `explorer_view.rs` macOS-x86_64 timing branches and their `macos-15-intel` comments, and `tests/ssh/parity.py` follow. Test first: in `crates/made-app/tests/ssh_servers.rs`, a `Darwin`/`x86_64` probe gives `Err(ErrorCode::Unsupported)` (replacing the assertion that it maps to `MacosX64`), and nothing is staged (paths: crates/**, tests/ssh/**) (executor: builder, tier: standard)

## 2. Workflows and scripts
- [x] 2.1 Remove every `macos-15-intel` / `x86_64-apple-darwin` / `osx-x64` / `macos-x64` entry: `ci.yml` (matrix entry and its `test-threads`), `ci-macos.yml`, `ci-artifacts.yml` (desktop build and the companion artifact), `ci-ssh-remote.yml` (Intel companion job), `release.yml` (build matrix, companion assembly loop, install-verify rows), `upgrade-check.yml`; `.github/release-notes.md` (download row); scripts `release-assets.py`, `assemble-desktop-package.py`, `stage-desktop-package.py`, `smoke-installed.py` (three companions), `build-macos-companion.sh` (arm64 only), `stage-askpass.sh`, `stage-claude-plugin.sh`, `stage-companion.sh`, `stage-grok-plugin.sh`, `upgrade-check.py` (`channel()` exits with an error on a non-arm64 Mac) and the `test_*.py` expectations (paths: .github/**) (executor: builder, tier: standard)

## 3. Docs
- [x] 3.1 README downloads table and target list; wiki `operations/release-ci.md`, `testing/platform-matrix.md`, `testing/ci-platform-quirks.md`, `testing/strategy.md`, `architecture.md` and any other current page the sweep finds; `tests/e2e/ux_validation.md` and `grok_native_hook_validation.md` where they state current support (paths: README.md, wiki/**, tests/e2e/**) (executor: main)

## Checkpoint
- [ ] verify each MODIFIED requirement: the sweep grep finds nothing outside its stated exclusions; REL-01 through `test_release_workflow.py`/`test_release_assets.py`; SSH-09 "Intel Mac server refused" through the new `ssh_servers.rs` test; `cargo nextest run --workspace`, clippy, fmt, `.github/scripts/test_*.py`, `check-versions.py`; CI on PR #54 green
- [ ] On archive: update the Purpose paragraphs of `specs/release-distribution.md` and `specs/made-ui-ux.md` that list macOS x64
