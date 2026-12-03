# 0015: Git Sync Consent and Repository Configuration

**Status:** Accepted 2026-12-03 (change archived 2026-12-03). Contract: [`specs/made-ui-ux.md`](../../specs/made-ui-ux.md) and SSH-04/SSH-08 of [`specs/ssh-remote-workspaces.md`](../../specs/ssh-remote-workspaces.md), merged from the change [`explorer-git-sync`](../../specs/changes/archive/20261203-explorer-git-sync/spec.md); alternatives in its [design](../../specs/changes/archive/20261203-explorer-git-sync/design.md).

## Context

The Repos view gains ahead/behind carets and a strip with pull, push, publish and fetch. These are the first git operations that touch the network, and the first that can run without a click (automatic fetch). The first plan neutralized repository-scoped configuration (scope queries, restored global values, refusals); building it showed keys git does not let the command line override (`remote.<r>.uploadpack`/`receivepack` take the first value in git 2.54) and helpers with an `unknown` scope (Apple git's bundled `osxkeychain`).

## Decision

- Automatic fetch is off per repository until the user turns it on: a `Fetch automatically every 5 minutes?` notice after the first successful manual sync, remembered, and a checkable item in the fetch control's menu. Zed keeps automatic fetch off by default; fetching every opened repository from the first open was rejected.
- Sync operations use repository configuration as `git` in a terminal or VS Code after Workspace Trust would; only guards that do not depend on it stay: hooks off, no prompts without a terminal, no console window, maintenance and submodules off, flags that pin the write scope, validated names after `--end-of-options`.
- Pull is fast-forward only; a branch without upstream gets Publish; local and SSH workspaces behave the same.

## Consequences

- A user who syncs a hostile clone runs the programs its configuration names, as a terminal `git fetch` would; hooks still never run ([Security](../security.md#sync-writes)).
- Credential-helper and agent windows can appear; Made, git and ssh never prompt.
- Every git process the runner starts now hides its Windows console, closing the older gap for reads.
