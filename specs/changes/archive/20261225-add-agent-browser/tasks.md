# Tasks: add-agent-browser

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

The work started from a prototype for macOS with Claude Code, whose files the tasks below replaced. Behaviour that the prototype has and the spec requires must survive every task.

## Global constraints

- `agent-browser` 0.45.1. SHA-256: darwin-arm64 `2d066f18d715ef7e89eb5bd4026cd2a266e9532c9e1dcd07fe018bdf87183fc7`, linux-x64 `02a8212b11c45807eea77cee4dd3cd394f5b7574106d3b7f9d289fc23b934603`, win32-x64.exe `a90d64f8b010b0fcba570b4835ccbf8e5b6ca3b0ac9bc325ecb03fa96b19fa29`. Source of the pins: one file, read by the stage script, the tests and the release check.
- Targets: `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu` (glibc 2.35 or older symbols), `x86_64-pc-windows-msvc`.
- Installed names: `agent-browser[.exe]` beside `made-app`, which on macOS is `Contents/MacOS`; `skills/made-browser/bin/made-browser[.exe]` in each plugin package, like the packages' hook executables. Notices: `THIRD-PARTY-NOTICES-browser.txt` beside `LICENSE`. Development builds keep `browser/` beside the executable.
- `design.md` fixes the route from an agent's command to its browser: helper in the skill, published endpoint, answers, table of browsers, exit codes 75 and 77. Core files and the helper do not name the conversation variables; the integrations declare them and staging writes them.
- When the user chose the installed Chrome, Made adds `AGENT_BROWSER_EXECUTABLE_PATH` to its answer.
- Skill: one source, `plugins/made-browser/SKILL.md`, with the agents in `agents.json` beside it. The desktop stage, which `scripts/stage-browser.sh` also runs for a local build, copies it with the helper and the `agent` file to `skills/made-browser/` inside each of the five plugin packages after the shared `stage-*-plugin.sh` scripts ran, because `stage-companion.sh` calls the same scripts and SSH companion packages do not carry it. Their pinned artifact list in `crates/made-platform/src/ssh.rs` does not change.
- OS-specific code only in `made-platform` (`cross_platform` test). Core files do not name integrations (`integration_modules` test).
- Nothing about pages in logs: no address, title, text or CLI output that carries them.
- Tests that need the real CLI and a Chrome stay `#[ignore]` and run in the CI job of 4.4.
- Judge fluidity only with release builds.

## Interfaces

- 1.0 produces `TabState::displayed_conversation() -> Option<String>`; used by 1.3.
- 1.1 produces, in `made-platform`, `end_browser_processes(folder, pid_file, cli)` on all targets, which ends the processes whose command line names the browser's folder and the tree of the pid file; used by 1.3.
- 1.2 produces the `made-browser` binary and `made_platform::browser_endpoint`: `Request { agent, conversation, ancestors }`, `Claim`, `Answer::{Run { cli, env }, Refused(reason), NotReady(reason), Unknown}`, and `Endpoint::publish(data_dir, cli)` with a blocking `next()`; used by 1.3, 2.x and 4.1.
- 0.1 produces the facts that 1.2, 2.2, 2.3 and 2.4 build on, recorded in `design.md` only if they do not fit in the decision index.
- 2.1 produces the shared skill source; and its staging into the five packages; used by 2.2 to 2.5 and 4.1.
- 4.1 produces the staged layout above; used by 4.2 to 4.4.

## 0. Facts from real sessions

- [x] 0.1 With the user's consent, because it uses their signed-in accounts and quota, run one short session of each agent in a throwaway folder and record: for every agent, whether a command and a subagent's command carry the conversation's identifier, whether it equals the one Made's hooks report, and how soon Made learns of a switch; whether commands of `agy` receive the tab's environment, in each permission mode and with its sandbox; what in the process ancestry or environment identifies a command of the shared server, the same for Claude Code's background host (agent view) and Antigravity's shared server, which tab's environment a conversation has after the user shows it in another tab or its tab was closed, whether OpenCode's shared service passes each session's environment as its source says, and the text Codex shows when the sandbox blocks the socket. Correct the spec in place where a fact differs, and take outcome changes to the user. (executor: main)
  - Results so far (macOS; Claude Code 2.1.358, Codex 0.180.0, OpenCode 2.6.7, Grok 1.0.116, Antigravity 1.6.3; one command each, not repeated):

    | Agent | Command names its conversation | Tab environment arrives | Subagent |
    |---|---|---|---|
    | Claude Code | yes | yes | same identifier |
    | Codex, shared server | yes, two windows gave two identifiers | no; it carried a stale `CLAUDE_CODE_SESSION_ID` of another program | same `CODEX_SESSION_ID`, own `CODEX_THREAD_ID` |
    | Codex, `--no-daemon` and `codex exec` | not measured: no command ran in any attempt; `codex exec` reported "code-mode host timed out" twice; cause unknown | not measured | not measured |
    | OpenCode, shared service | yes | yes | own identifier and no tab environment; the parent must come from OpenCode |
    | Grok Build | yes | yes | no: the subagent has an identifier of its own, and its parent keeps `subagents/<id>/` |
    | Antigravity, print mode | yes | yes | not measured; a root identifier exists |

  - Measured on 2026-12-24 with the final code, macOS: Antigravity's interface opened the page in its conversation's browser after one approved command; a Grok subagent used the browser of the conversation that started it.
  - Measured on 2026-12-24 with the plain request "abra example.com no navegador e me diga o título": OpenCode with its service already running, Claude Code, Grok and Antigravity each read the skill and opened the page (Grok and Antigravity with the skill in the test folder, because a development build does not replace their installed plugin). Antigravity's sandbox blocked the first attempt; after the helper's message the agent ran it again outside the sandbox. An earlier pass for OpenCode was wrong: the agent had found the skill's file by searching.
  - Measured on 2026-12-25 with a build stamped 0.7.1, whose Made replaced its plugin of the same version without the skill in Codex, Grok and Antigravity: Antigravity opened the page after the plain request; Grok lists the skill, but its session had no quota left; Codex 0.180.0 opened pages from the second message on. Its first command was refused, with trusted hooks too: they run in the shared server without the tab's variables, and Codex names the conversation in the terminal only when its first reply ends. Fixed by matching Codex's own record of when the turn began with the Enter that sent the message, in exactly one tab. In a folder that the user has not trusted, Codex's policy (`sandbox_approval: false`) refuses to ask for a command outside the sandbox, so the browser cannot be used there.
  - Left open at archive: a Grok session with the installed plugin, Antigravity subagents, Antigravity's shared server, Claude Code's agent view, equality with the identifiers that Made's hooks report, how soon a switch arrives.

## Checkpoint
- [x] AB-10 and AB-11 hold for each agent as written, or the user decided on the difference (Grok: pending, below).

## 1. Sound core

- [x] 1.0 `TabState::displayed_conversation` for the five integrations as `design.md` defines it, with OpenCode's root conversation from the session store. Tests with recorded reports: going back to an earlier conversation, activity in the background, agent view with one, no and several matches, and the spare daemon session's start. (path: `crates/made-app/src/integrations/`, `crates/made-remote/src/{claude.rs,sessions/opencode.rs}`) (executor: main)
- [x] 1.1 Ending a process tree on Windows, and finding leftover processes of a session on all targets, with tests on real child processes. (path: `crates/made-platform/src/process.rs`) (executor: builder, tier: standard) [P]
- [x] 1.2 Replace `scripts/made-browser.sh` with the native helper: as `design.md` describes, both sides of the endpoint included. Share the private socket and pipe code of `open_url.rs` instead of copying it, extended to concurrent clients on Windows. Tests use a fake CLI and a fake Made: each answer, several instances, a stale instance file, a foreign agent's variable, a blocked connection, odd arguments. (path: `crates/made-platform/src/{browser_helper,browser_endpoint,open_url}.rs`, `crates/made-platform/src/bin/made-browser.rs`, `crates/made-platform/Cargo.toml`) (executor: builder, tier: standard)
- [x] 1.3 Split `browser.rs` (2145 lines) by responsibility into `crates/made-app/src/browser/` (session and lifetime, tasks, stream, page list and icons, address) without behaviour change, moving `browser_chrome.rs` and `browser_view.rs` beside them; then fix, test first: every process of a session ends when the daemon died or froze (own temporary folder per session, passed only to the CLI and not to the tab's shell); no thread wakes more than once per second while a static page is shown, which removes the 8 ms read loop, the 500 ms title poll and the 100 ms consent poll, and the mark files `want` and `ready` with it; the table of browsers per conversation, with switching, several tabs on one conversation, adoption of a page opened before the first prompt, and the tab as fallback; one socket folder per browser, with `close --all` at its end; processes ended before an update is applied; session files and the socket length check per platform (`.port` on Windows, no length limit there); the downloaded browser's folder on Windows (`USERPROFILE`); uninstall limited to the versions Made downloaded; the lookup of the tools beside the executable in installed builds and in `browser/` in development builds. (path: `crates/made-app/src/browser/`) (executor: main)
- [x] 1.4 Failed starts (AB-06): reason in one or two lines, including the missing library and the blocked Linux sandbox, with `Download browser` and `Use my installed Chrome`; the second finds the installed Chrome (standard locations per platform, in `made-platform`) and adds it to the answer. Captured CLI outputs as fixtures. (path: `crates/made-app/src/browser/`, `crates/made-platform/src/`) (executor: main)

## Checkpoint
- [x] Tests cover AB-01, AB-02, AB-03, AB-04, AB-05 and AB-06 scenarios, including a killed and a stopped daemon; `RE-01` and `RE-08` counters stay within limits with a static page shown.

## 2. Agents

- [x] 2.1 Move the skill to its shared source, rename it `made-browser`, complete the rules of AB-11 (no other session or profile, sandbox approval, refusal), and stage it into the five packages in the desktop and development stages. Show the PowerShell form of the command where Windows agents need it. Remove `plugins/claude-code-browser/`. (path: `plugins/made-browser/`, `.github/scripts/stage-desktop-package.py`, `scripts/stage-browser.sh`) (executor: main)
- [x] 2.2 Claude Code: the skill comes with the existing plugin entry; remove `add_browser_tools` and `add_plugin`. OpenCode: the plugin attaches an instruction that names the package's skill to each conversation on screen. (path: `crates/made-app/src/integrations/claude_code/`, `plugins/opencode-made/`) (executor: main)
- [x] 2.3 Codex: skill copied by `stage_marketplace`; reinstall of an equal version that lacks it, only when the shipped package has one, because the SSH companion shares `codex::install`. Check first that `codex plugin add` replaces an equal version; if not, remove Made's own copy first. The conversation on screen is `displayed_session_id`, not the hook's. (path: `crates/made-app/src/integrations/codex/`, `crates/made-remote/src/codex.rs`, `plugins/codex-made/`) (executor: builder, tier: scoped)
- [x] 2.4 Antigravity: skill in the staged package, and reinstall of an equal version that lacks it. (path: `crates/made-app/src/integrations/antigravity/plugin.rs`) (executor: builder, tier: scoped) [P]
- [x] 2.5 Grok: remove Made's own older copy with `grok plugin uninstall grok-made --confirm`, then install; reinstall of an equal version that lacks the skill. An AppImage's package path changes with each version, so check that one copy remains there too. Check whether the SSH companion's Grok install has the same defect; if so, report it, do not fix it here. (path: `crates/made-app/src/integrations/grok/plugin.rs`) (executor: builder, tier: scoped) [P]

## Checkpoint
- [x] AB-11 scenarios pass with real Codex sessions (consent as in 0.1); `integration_modules`, `fake_integration` and the launch matrix pass; `Shipped Grok plugin install` and `Automatic idempotent Antigravity plugin install` scenarios pass, the install ones with throwaway homes.

## 3. Panel

- [x] 3.1 Compare the panel and About with AB-07, AB-08 and `About Presentation`, and close the gaps: dead keys and input methods, the globe button in a shell tab while a question waits, a file opened over the panel, a move between screens of different density (the scale is fixed at tab start today), keyboard reach and accessible names of every control, 720×480, each state of the panel. Tests per scenario. (path: `crates/made-app/src/browser/`, `crates/made-app/src/ui.rs`, `crates/made-app/src/workbench.rs`) (executor: main)
- [x] 3.2 Measure AB-09 with a release build and a local test page (sharpness at the screen's density, click to visible change, scrolling frame rate, idle wakeups, terminal input delay while a page animates) and fix what misses it. Record the numbers in `wiki/performance.md`. (executor: main)

## Checkpoint
- [x] AB-07, AB-08, AB-09, `About Presentation` and `Responsiveness and Lightness` scenarios have a passing test or a recorded measurement.

## 4. Release

- [x] 4.1 Stage the browser for the three targets from the pins, failing on a hash mismatch; build the helper that 2.1 stages; generate the notices from `agent-browser`'s source at the pinned tag (its license, its Rust crates, axe-core with its source location, the React hook, the embedded dashboard's packages) into a committed file that staging copies. (path: `scripts/stage-browser.sh`, `.github/scripts/stage-desktop-package.py`, `.github/scripts/test_*.py`) (executor: builder, tier: standard)
- [x] 4.2 macOS bundle: `agent-browser` in `Contents/MacOS`, the helpers executable in the plugin packages, all signed and verified after packing and after an update. (path: `.github/scripts/compose-macos-bundle.py`) (executor: builder, tier: scoped)
- [x] 4.3 Release checks: add both executables to the binary checks; allow `msvcrt.dll`, which every supported Windows provides, only for `agent-browser.exe`; extend the installed smoke, the upgrade check (with a browser open during the update) and the version checks. (path: `.github/workflows/{release,ci-artifacts}.yml`, `.github/scripts/{smoke-installed,upgrade-check,check-windows-imports,check-versions}.py`, `scripts/bump-version.sh`) (executor: builder, tier: scoped)
- [x] 4.4 CI job that runs the ignored browser tests with a real Chrome on macOS, Linux and Windows runners, plus one Linux run with the user-namespace restriction on. (path: `.github/workflows/`) (executor: builder, tier: standard)

## Checkpoint
- [ ] REL-03 and REL-04 scenarios pass in CI for the three targets. Pushing the branch to run CI needs the user's approval.

## 5. Delivery

- [x] 5.1 Test both AB-12 scenarios (clean logs and diagnostics; foreign origin refused by the pinned CLI). `PRIVACY.md`, `README.md`, `wiki/security.md` (accepted residuals of AB-12), `wiki/architecture.md`, the integration pages (`wiki/integration/grok.md` says that Made never runs Grok's uninstall), and `wiki/operations/update-agent-browser.md` for the helper, the skill's new place, the third hash and the notices. (executor: main)
- [x] 5.2 Full suite, clippy, formatting and Python tests; each of the five agents once in a real session (AB-10); a manual pass on macOS by the user. State which Windows and Linux behaviour was seen only in CI. (executor: main) The user's pass covered navigation, Claude Code and OpenCode; Codex and Antigravity were tried in driven tabs of Made. Grok is pending, below.
- [x] 5.3 Independent review of the whole change against this spec with the lenses security, performance, verification and experience; fix, re-review, then `verify`. (executor: main)

## Pending at archive (2026-12-25)

- A real Grok session that opens a page. Grok lists the installed skill, but refuses every message with error 402 (no credits). A failure there is a new change.
- The REL-03 and REL-04 scenarios on the installed packages, which run only in the release workflow: check them at the next release.
- Seen only in CI, never by hand: the browser on Windows and Linux. Its live tests there last ran before the change that finds the tab of Codex's first message; the general and smoke tests ran after it, on all three systems.
- Not measured: Antigravity's subagents and shared server, and a real Codex session on Windows.
