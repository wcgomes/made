# 0014: Editable Preview and the First Workspace and Git Writes

**Status:** Accepted 2026-11-28 (change archived 2026-12-03). Contract: [`specs/made-ui-ux.md`](../../specs/made-ui-ux.md), [`specs/opencode-session-follow.md`](../../specs/opencode-session-follow.md) and [`specs/ssh-remote-workspaces.md`](../../specs/ssh-remote-workspaces.md), merged from the change [`explorer-editing-and-git-actions`](../../specs/changes/archive/20261203-explorer-editing-and-git-actions/spec.md); alternatives and reasoning are in its [design](../../specs/changes/archive/20261203-explorer-editing-and-git-actions/design.md) and [proposal](../../specs/changes/archive/20261203-explorer-editing-and-git-actions/proposal.md).

## Context

V1 was deliberately closed: the preview had no write path, source control was read-only, and the security model assumed Made never changes the workspace. Users still had to leave Made to fix a typo, rename a file or switch a branch.

## Decision

- The full-left preview becomes the file view: an editor with explicit save, media views and a diff. It stays the only file surface instead of adding an editor pane or editor tabs, so the realized layout, terminal roundtrip and focus rules are kept.
- Writes are a closed set of user-initiated operations, not a file API: save, create, rename, move and delete locally and over SSH, plus the three git writes switch, create and safe delete of a branch. Everything else stays prohibited by name.
- Repository code never runs from a click: branch writes disable hooks (including config-defined ones), refuse a switch when repository-scoped filters exist, and are never killed at a deadline.
- Delete prefers the OS trash and is permanent otherwise (always on SSH), with the warning depending on whether git can restore the entry.

## Consequences

- The "read-only preview / no write path / no git write" statements are gone from the wiki; the trust boundary now includes workspace writes ([Security](../security.md#file-view-and-writes), [hardened git writes](../security.md#hardened-git-writes)).
- `made-explorer` depends on `made-platform` ([Architecture](../architecture.md#crate-map)).
- Hooks users rely on (git-lfs, husky) do not run for branch operations started in Made.
- The Open workspace screen stays read-only; the SSH realized spec's Purpose sentence is updated only at archive.

## Amendment 2026-11-29

The decision above is kept as accepted. Since then the git write set has grown by the discard writes (restore working-tree files, unstage index entries) of the change `git-discard-and-rich-preview`; the "three git writes" and "branch writes disable hooks" statements describe the decision at the time. The current set, what each write does and never does, and the unchanged rule that hooks never run are in [Security](../security.md#hardened-git-writes). The change `explorer-git-sync` (2026-12-03) adds sync writes, which use repository configuration as is; see [ADR 0015](0015-git-sync-consent-and-repository-config.md).
