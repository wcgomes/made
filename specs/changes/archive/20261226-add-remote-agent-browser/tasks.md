# Tasks: add-remote-agent-browser

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- `agent-browser` 0.45.1; new pin `aarch64-unknown-linux-gnu`: `agent-browser-linux-arm64`, SHA-256 `dfb777dc8730ed24ddbb9f832265307d3027c302660a04bd6c83f60fc7dc78c3`.
- Protocol stays major 1; new capability `browser: bool` with `#[serde(default)]`.
- Packaged at `remote/<target>/agent-browser`; stored on the server at `<data_dir>/browser/cli/<sha256>/agent-browser`, folders `0700`.
- OS-specific code only in `made-platform` (`cross_platform` test). Core files do not name integrations (`integration_modules` test).
- Nothing about pages in logs. Texts and specs in English. Idle tabs draw no frames and exchange nothing.
- Depends on `reap-remote-processes` 2.x for the browser's dead processes.

## Interfaces
- 1.1 produces `made_platform::browser_folder::Folder` (`is_alive`, `process`, `stream_port`, `chrome_port`, `env`, `end_processes`, `discard`), used by 2.2 and 3.1
- 2.1 produces `made_remote::browser_link::{Link, ToHost, ToPanel, Key, BrowserInfo}` and `RemoteClient::browser_link() -> Link`, used by 2.2 and 3.1

## 1. Shared parts
- [x] 1.1 Move the browser's folder, variables and ending to `made-platform` (path: crates/made-platform/src/browser_folder.rs, crates/made-app/src/browser/session.rs) (executor: main)
- [x] 1.2 Helper texts without "local"; `--help` while the CLI is not stored says to run a command first (path: crates/made-platform/src/browser_helper.rs, plugins/made-browser/SKILL.md) (executor: main)

## 2. Server
- [x] 2.1 Channel: operation, capability, messages, window; tests first (path: crates/made-remote/src/{browser_link,protocol,client,supervisor}.rs) (executor: main)
- [x] 2.2 Browser host: endpoint, conversations, browsers, run, connect, store, end with the tab; tests with a stand-in CLI (path: crates/made-remote/src/browser_host.rs, crates/made-remote/tests/browser_orphans.rs) (executor: main)
- [x] 2.3 Skill in the staged packages: lists, modes, stage scripts and tests (path: crates/made-remote/src/{main,grok,antigravity,codex}.rs, crates/made-platform/src/ssh.rs, crates/made-app/src/remote_session.rs, .github/scripts/stage-companion.sh) (executor: main)

## Checkpoint
- [x] `Lost connection`, `Nothing left after closing`, `Two tabs of one server`, `Older companion`, `Subagent`, `Interrupted sending`, `Second tab does not ask`: tests of 2.1 and 2.2

## 3. Panel
- [x] 3.1 `Launcher` local or remote; pool of a remote tab; state from the host (path: crates/made-app/src/browser/*.rs) (executor: main)
- [x] 3.2 Question, progress and errors of a server in the panel (path: crates/made-app/src/browser/view.rs) (executor: main)
- [x] 3.3 SSH tabs join, tell what they show and open the panel (path: crates/made-app/src/workbench.rs) (executor: main)

- [x] 3.4 `Add to message` through the upload of a pasted image; no button for the user's own browser (path: crates/made-app/src/browser/feedback_view.rs, crates/made-app/src/workbench.rs) (executor: main)
- [x] 3.5 The background session's id reaches Made, for the panel in Claude Code's agent view (path: crates/made-remote/src/{claude,protocol}.rs) (executor: main)

## Checkpoint
- [x] `First use asks before sending`, `No Chrome on the server`, `Declined companion update`: tests of 3.x

## 4. Package and documents
- [x] 4.1 Pin, fetch and package `agent-browser` per companion platform, with notices and tests (path: .github/scripts/, .github/workflows/{release,ci-artifacts,ci-ssh-remote}.yml, scripts/stage-browser.sh) (executor: main)
- [x] 4.2 README, PRIVACY, wiki (path: README.md, PRIVACY.md, wiki/security.md, wiki/operations/update-agent-browser.md) (executor: main)

## Checkpoint
- [x] `Terminal beside a moving page`: echo time through `made-remote --stdio` with `tc netem delay 25ms rate 20mbit` in a container, with and without the image stream
- [x] `Agent opens a page on the server`, `Skill reaches the server`, `Terminal beside a moving page`, `Nothing left after closing`, `Comment on a page`, the scenarios of AB-01: disposable arm64 container with a real agent and Chromium
- [x] `Package contents`: packaging tests
