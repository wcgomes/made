# Proposal: Chrome download on SSH servers

## Intent
In an SSH tab the Agent Browser needs a Chrome that is already on the server. Most development containers have none, so the feature stops at a message there while a local tab offers a download. The user wants the same experience in both, in release 0.8.1.

## Scope
- Domain `agent-browser`: AB-16 modified.
- One question for all that a server lacks; download, progress, failure, updates and removal of old versions on the server.
- A command to copy when system libraries are missing.

## Non-goals
- Installing system libraries: it needs administrator rights and a package manager, which AB-06 rules out for Made.
- Downloading through the user's computer for servers without network.
- Listing or uninstalling in About what is on servers.
- Systems without glibc, such as Alpine Linux: the companion itself does not run there, so their tabs have no browser.

## Decision index
- **The server downloads, not Made:** 200 MB would otherwise go twice through the network of the user. `agent-browser install`, already pinned and used locally, does it.
- **An installed Chrome wins without a question:** it is what AB-16 did, and nobody has to choose on every server.
- **The local download code moves to `made-platform` and is shared:** same files, locks and recovery on both sides.
- **The download belongs to the tab's supervisor:** it survives a lost connection and ends with the tab, so that nothing is left behind (AB-16, Lifetime).
- **No compatibility with an earlier channel:** the browser channel was in no release yet.

## Clarifications
- **Q:** Wait for 0.8.2, or hold 0.8.1 for it?
  **A:** Put it in 0.8.1.
- **Q:** May Made use `sudo` for missing libraries?
  **A:** No: the panel gives the command and the user runs it.
