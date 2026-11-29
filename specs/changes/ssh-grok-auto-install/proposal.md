# Proposal: SSH Grok plugin automatic install

## Intent
The remote Grok Build plugin install asks for a separate per-server/version approval that no other integration needs and that the local Grok contract does not have, so the extra card is inconsistent and confusing. Made should install the official plugin by itself once the server is ready, as it already does locally after PATH detection.

## Scope
Modifies SSH-06 (the staged `plugins/grok-made` is kept for the automatic installer), SSH-08 (the single authorized write outside app-owned storage is now automatic, plus the matching scenario), SSH-09 (the consented hook install wording in the target prerequisites) and SSH-10 (trigger, background execution, idempotence, failure tier, diagnostics reporting and the affected scenarios) in `specs/ssh-remote-workspaces.md`, and SSH-11's closing sentence naming that install. No change is needed in `specs/grok-session-follow.md` or `specs/made-ui-ux.md`, which describe only the local install and generic staging consent notices.

## Non-goals
- No change to the SSH-06 per-server/version staging consent, the `Update companion` approval, or what staging writes.
- No change to remote grok detection, the inventory tier, hook ingestion semantics, `Grok SSH` launch, Claude Code (SSH-11) or OpenCode behavior.
- No change to the local Grok install contract, which is the model this change mirrors.
- No new setting to turn the install off and no uninstall by Made.

## Approach
Once the companion of the server's current version is staged under the existing SSH-06 consent, or an existing matching companion is verified and reused, and remote grok detection found grok, Made runs the official `grok plugin install <staged plugins/grok-made> --trust` on background work with no prompt. Idempotence, the limits on `config.toml`, `GROK_HOME` and uninstall, and the inventory-tier fallback on failure stay as they are. The install outcome is reported only through the existing remote Grok diagnostics row.

## Decision index
- **Trigger is companion staged-or-verified AND grok detected:** the installer needs the verified staged package, and staging consent is already the user's authorization for app-owned remote files; a refused staging consent therefore means no companion and no install.
- **No separate Grok consent and no card:** Grok is the only integrated TUI that needs a persistent install; OpenCode gets launch injection and Claude Code a session-only plugin directory, and the local Grok install is already automatic. Previously stored per-server approvals have no effect.
- **Single write outside app-owned storage is kept:** SSH-08's boundary now names the automatic install, still the only write in the personal Grok home, still no `config.toml` edit, no `GROK_HOME` redirection and no uninstall.
- **Background and non-blocking:** terminal, explorer, `Grok SSH` and manual `grok` never wait on the install; Grok started before it completes uses the inventory tier.
- **Same idempotence, no retry loop:** equal or newer installed copy skips, missing or older runs once, newer stays; a failure is not retried in a loop and keeps the inventory tier with an honest reason.
- **Mismatched same-version companion blocks the install:** until the approved SSH-06 update has been swapped and verified, no install runs, because the staged package is not trusted.
- **Disclosure moves to diagnostics:** the limit that hooks apply only to Grok sessions started after the install was shown with the consent card; it now appears in the revealed Grok diagnostics row, which is also the only place the outcome (installing, hooks unavailable, ready) is reported. The staging consent text is not changed by this proposal.
- **Local contract and local files untouched:** `specs/grok-session-follow.md` and `specs/made-ui-ux.md` need no edit.
