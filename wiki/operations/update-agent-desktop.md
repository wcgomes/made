# Update agent-desktop

Agent Desktop runs a pinned `agent-desktop` release: version and SHA-256 per platform, of the archive and of each file taken from it, in [`agent-desktop.json`](../../.github/scripts/agent-desktop.json). It changes only with a Made release. Servers get none.

## Procedure

1. Read the [releases](https://github.com/vercel-labs/agent-desktop/releases) from the pinned version on. Look for new commands and global options, and for changes to the [details](#details-made-relies-on) below.
2. Set the version and hashes in that file. Compare the archives' hashes with the digests that GitHub publishes: `gh api repos/vercel-labs/agent-desktop/releases/tags/v<version> --jq '.assets[] | .name + " " + .digest'`.
3. Regenerate the licenses with `browser-notices.py --tool agent-desktop` ([header](../../.github/scripts/browser-notices.py)) and commit [`third-party/agent-desktop.txt`](../../third-party/agent-desktop.txt), with the new version in [`THIRD-PARTY-NOTICES.md`](../../THIRD-PARTY-NOTICES.md).
4. Compare `agent-desktop --help`, and that of `launch`, `batch` and `permissions`, with the lists in [`desktop_helper.rs`](../../crates/made-platform/src/desktop_helper.rs). A new way to start a sandbox, a server, a session, a prompt, a trace or a debugging port has to be refused there. A new global option is refused before the command until it is listed.
5. Build the workspace, run `scripts/stage-browser.sh`, then the tests, and those named `live_desktop_*`. On macOS they need the Accessibility permission for the application that starts them.
6. Run every command of the [skill](../../plugins/made-desktop/SKILL.md) on a throwaway document. The tool's own guides (`skills get desktop`, `skills get platform`) ship inside it, so the skill only has the basic loop, the rules, and what Made changes.

## Details Made relies on

| Detail | Symptom when it changes |
|---|---|
| `AGENT_DESKTOP_HOME` moves all state, and has to be private to the user (mode 700) | Commands fail, or `~/.agent-desktop` appears |
| `AGENT_DESKTOP_SESSION` with a name that was never started keeps references in `<home>/sessions/<name>/` and records no trace | References work across conversations, state stays after a tab closes, or traces of the screen on disk |
| `permissions` answers `data.accessibility.state` (`granted`, `denied`) without a prompt, on macOS | The control shows that the tool is not available |
| `status` answers `data.permissions.accessibility.state` on Linux, and its `suggestion` names `at-spi2-core` when that is missing | The same, or the wrong reason |
| Options that begin with a hyphen are no values, except after `launch --arg`; no abbreviations of options | A refused option gets through, or a harmless command is refused |
| `args` of a step in `batch` can also be a list without names; the helper refuses that form | A refused option gets through in a batch |
| On macOS only the clipboard commands use `agent-desktop-macos-helper`, and accept it by name, owner and mode, not by signature | Clipboard commands fail in the packaged application |
| On Wayland, input that takes the pointer or keyboard can need a consent dialog, which Made refuses to open | Such actions are not available there |

## Related

- [Update agent-browser](update-agent-browser.md)
- [Release and CI](release-ci.md)
