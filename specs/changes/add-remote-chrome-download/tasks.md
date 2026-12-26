# Tasks: add-remote-chrome-download

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- `agent-browser` 0.45.1 writes `N/198 MB (P%)` while it downloads, and needs no administrator rights for `install`.
- Notes at `<data_dir>/browser/chrome`; Chrome at `~/.agent-browser/browsers/chrome-<version>`, as locally.
- OS-specific code only in `made-platform`. Texts in English.

## 1. Shared
- [ ] 1.1 Move the download to `made-platform`, with a way to stop it and a check whether the system can run it (path: crates/made-platform/src/browser_chrome.rs, crates/made-app/src/browser/chrome.rs) (executor: main)

## 2. Server
- [ ] 2.1 `ToHost::Download`, `HostState.chrome` with its states and `HostState.libraries` (path: crates/made-remote/src/browser_link.rs) (executor: main)
- [ ] 2.2 Host: find, download after the command is stored, progress, failure, wait of the agents' commands, update, old versions, end with the tab; tests with a stand-in installer (path: crates/made-remote/src/browser_host.rs) (executor: main)

## 3. Panel
- [ ] 3.1 One question for what is missing, progress, failure, unsupported system, `Copy install command`; tests (path: crates/made-app/src/browser/{server,session,mod,view}.rs) (executor: main)

## Checkpoint
- [ ] Each scenario of the change maps to a test of 2.2 or 3.1, or to the run in a container of 4.1

## 4. Delivery
- [ ] 4.1 Real run in a Debian and an Alpine container (executor: main)
- [ ] 4.2 README, PRIVACY, wiki/security.md, wiki/operations/update-agent-browser.md (executor: main)
