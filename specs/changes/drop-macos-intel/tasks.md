# Tasks: drop-macos-intel

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- Branch `perf/instanced-terminal-renderer` (same PR #54); main checkout; no new branch.
- Desktop targets after the change: `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`. Update channels: `osx-arm64`, `linux-x64`, `win-x64`.
- Companion targets unchanged: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-apple-darwin`, `aarch64-apple-darwin`.
- Third-party steps in `release.yml` and `ci-ssh-remote.yml` stay pinned to immutable versions (REL-01).

## 1. Workflows and scripts
- [ ] 1.1 Remove the `macos-15-intel` desktop entries: `ci.yml` (matrix entry and its `test-threads`), `ci-macos.yml`, `ci-artifacts.yml` (desktop build), `release.yml` (build matrix `osx-x64` and the install-verify `osx-x64` pkg/zip rows), `upgrade-check.yml` (OS list, excludes, x64 patterns) (paths: .github/workflows/*.yml) (executor: builder, tier: standard)
- [ ] 1.2 Companion: `ci-ssh-remote.yml` builds and tests `x86_64-apple-darwin` on `macos-15` (Apple silicon), installing Rosetta 2 first (`softwareupdate --install-rosetta --agree-to-license`) so `cargo test --target x86_64-apple-darwin` executes; same for any `ci-artifacts.yml` companion artifact built on the Intel runner (paths: .github/workflows/ci-ssh-remote.yml, .github/workflows/ci-artifacts.yml, .github/scripts/build-macos-companion.sh if needed) (executor: builder, tier: standard)
- [ ] 1.3 Scripts and their tests: `release-assets.py` drops `osx-x64`; `test_release_assets.py`, `test_release_workflow.py` expect three desktop channels; `upgrade-check.py` refuses a non-arm64 Mac; desktop-target lists that include `x86_64-apple-darwin` only as a desktop target lose it (companion lists keep it) (paths: .github/scripts/*) (executor: builder, tier: standard)
- [ ] 1.4 Docs: README downloads table and target list, wiki release and platform pages (paths: README.md, wiki/**) (executor: main)

## Checkpoint
- [ ] verify REL-01 "Tag produces a complete release" through `test_release_workflow.py` and `test_release_assets.py`; REL-04 "Fresh macOS machine" wording; REL-03 companion clause through the `ci-ssh-remote.yml` run on the PR (the x86_64 companion tests executed under Rosetta); `python3 .github/scripts/check-versions.py`; all `.github/scripts/test_*.py`; CI on PR #54 green
- [ ] On archive: update the Purpose paragraph of `specs/release-distribution.md` (target list) alongside the merged requirements
