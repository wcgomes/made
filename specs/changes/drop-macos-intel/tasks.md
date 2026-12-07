# Tasks: drop-macos-intel

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- Branch `perf/instanced-terminal-renderer` (PR #54), main checkout, no worktree.
- Desktop targets after the change: `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`; update channels `osx-arm64`, `linux-x64`, `win-x64`.
- Companion and remote hook targets after the change: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`.
- An Intel Mac server (`Darwin` + `x86_64`) must take the existing unsupported-target path; no new user-facing text.
- Third-party steps in `release.yml` and reusable workflows stay pinned to immutable versions (REL-01).

## 1. Code
- [ ] 1.1 Remove `RemoteTarget::MacosX64` and every mapping to or from `x86_64-apple-darwin` / `Darwin:x86_64` (made-remote protocol, main, supervisor; made-app ssh_servers, app, workbench; made-platform ssh scripts and target lists, detach); remove the `osx-x64` update channel and other `macos`+`x86_64` cfg paths in made-platform; update tests (e.g. made-remote/tests/bootstrap.rs, made-app/tests/ssh_servers.rs) so an Intel Mac server is detected as unsupported. Test first: a `Darwin`/`x86_64` probe result is refused as unsupported and stages nothing (paths: crates/**) (executor: builder, tier: standard)

## 2. Workflows and scripts
- [ ] 2.1 Remove every `macos-15-intel` / `x86_64-apple-darwin` / `osx-x64` / `macos-x64` entry: `ci.yml` (matrix entry and its `test-threads`), `ci-macos.yml`, `ci-artifacts.yml` (desktop build and the companion artifact), `ci-ssh-remote.yml` (Intel companion job), `release.yml` (build matrix, companion assembly loop, install-verify rows), `upgrade-check.yml`; scripts `release-assets.py`, `assemble-desktop-package.py`, `stage-desktop-package.py`, `smoke-installed.py`, `build-macos-companion.sh`, `stage-*.sh`, `upgrade-check.py` and the `test_*.py` expectations (paths: .github/**) (executor: builder, tier: standard)

## 3. Docs
- [ ] 3.1 README downloads table and target list; wiki release, platform and SSH pages (paths: README.md, wiki/**) (executor: main)

## Checkpoint
- [ ] verify each MODIFIED requirement: no `x86_64-apple-darwin`, `osx-x64`, `macos-x64`, `macos-15-intel` or `MacosX64` left outside `specs/changes/archive/` and git history (grep); REL-01 through `test_release_workflow.py`/`test_release_assets.py`; SSH-09 unsupported Intel server through the new test; `cargo nextest run --workspace`, clippy, fmt, `.github/scripts/test_*.py`, `check-versions.py`; CI on PR #54 green
- [ ] On archive: update the Purpose paragraphs of `specs/release-distribution.md` and `specs/made-ui-ux.md` that list macOS x64
