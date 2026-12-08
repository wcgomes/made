# Proposal: Drop macOS Intel everywhere

## Intent
Apple sells no Intel Macs since 2023 and macOS 26 is the last release for them. Made's macOS x64 downloads are only its own CI: every release shows identical pkg and zip counts for arm64 and x64 (the upgrade check downloads both), and x64 update packages never exceed arm64's. The Intel runner is also CI's slowest job. Remove macOS Intel from Made entirely: the desktop app, its update channel, the SSH companion and hooks for Intel Mac servers, and every workflow, script, test and document that builds or describes them.

## Scope
- Contract (MODIFIED, in `spec.md`): `release-distribution` REL-01, REL-03, REL-04; `ssh-remote-workspaces` SSH-09, SSH-10, SSH-11; `grok-session-follow` "Grok status hook", "Shipped Grok plugin install"; `opencode-session-follow` "Cross-Platform Delivery"; `claude-code-session-follow` "Claude Code session events".
- Code: the `MacosX64` remote target and its detection, staging and naming; the `osx-x64` update channel and any `macos` + `x86_64` code paths; their tests.
- CI, smoke, artifact, SSH-companion, release and upgrade-check workflows and helper scripts; README and wiki.

## Non-goals
- No backward compatibility, migration or notice for Intel installs or Intel Mac servers (user decision, 2026-12-07). An Intel Mac server is refused like any other unsupported target.
- Published releases keep their existing assets; nothing is deleted from GitHub.

## Decision index
- **Remove all macOS Intel support, including the companion:** usage is CI only (per-release download counts); the user asked for nothing to remain (2026-12-07).
- **Intel Mac servers become unsupported targets:** they take the existing unsupported-target path (clear refusal, nothing staged), not a new message.

## Clarifications
- **Q:** Keep the `x86_64-apple-darwin` SSH companion for Intel Mac servers?
  **A:** No; remove everything Intel, with no support or compatibility path (user decision, 2026-12-07).
