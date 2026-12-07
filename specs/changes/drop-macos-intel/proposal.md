# Proposal: Drop the macOS Intel desktop build

## Intent
Apple sells no Intel Macs since 2023 and macOS 26 is the last release for them. Made's macOS x64 downloads are only its own CI: every release shows identical pkg and zip counts for arm64 and x64 (the upgrade check downloads both), and x64 update packages never exceed arm64's. The Intel runner is also CI's slowest job. Stop building, testing and publishing the macOS x64 desktop app.

## Scope
- `release-distribution`: REL-01 (release targets and assets), REL-03 (installed-layout acceptance platforms), REL-04 (supported OS baseline).
- CI, smoke, artifact, SSH-companion, release and upgrade-check workflows and their helper scripts; README and wiki release and platform pages.

## Non-goals
- The `x86_64-apple-darwin` SSH companion for remote servers that are Intel Macs stays, built and tested without an Intel runner.
- No in-app notice or migration for existing Intel installs: none are known to exist outside CI.
- No change to Rust code paths that still compile for `x86_64-apple-darwin` (the companion and `made-platform` headless need them).

## Approach
Remove the `macos-15-intel` entries from every workflow and the `osx-x64` channel from release and upgrade-check. Build the x86_64 companion on the Apple silicon runner with `--target x86_64-apple-darwin` and run its tests there under Rosetta 2. Older releases keep their published x64 assets; no later release publishes `releases.osx-x64.json`, so Intel installs stop finding updates.

## Decision index
- **Drop the desktop x64 target:** usage is CI only (user observation, confirmed by per-release download counts, 2026-12-07).
- **Keep the x86_64 companion:** remote Intel Mac servers remain supported; it is cross-built and run under Rosetta 2, so it needs no Intel runner (user decision, 2026-12-07).
- **No final x64 release with a notice:** nothing indicates real Intel users.
