# Change Spec: drop-macos-intel

Requirements are replaced whole in the domain named above each one.

## MODIFIED Requirements

<!-- domain: release-distribution -->
### Requirement: Tag-triggered release with per-target assets (REL-01)

Pushing a tag named `v<version>` MUST produce one GitHub Release for that version whose assets are built with the release profile for aarch64-apple-darwin, x86_64-unknown-linux-gnu and x86_64-pc-windows-msvc. Each target MUST have its end-user downloads plus the update payload and update metadata that REL-06 to REL-09 consume: for Windows x64, an installer; for macOS arm64, an installer package and a portable app archive; for Linux x64, one AppImage, which is the only Linux format. Every end-user download's file name MUST identify the version and the OS/architecture, so an end user can pick the right download without reading build details; update metadata files MAY use fixed names. Each release MUST publish a `SHA256SUMS` file listing the SHA-256 digest of every other asset in that release; it detects corruption and does not establish publisher authenticity. The release MUST become publicly visible only when every target's assets were built, packaged and passed REL-03 checks; a failure for any target MUST leave no partially published release visible to end users or update clients. Re-running the pipeline for a tag whose release is already published MUST fail rather than replace or delete published assets; re-running for a tag whose earlier run failed MUST discard that run's unpublished draft and MUST NOT publish its assets. Releases are stable versions only: a tag whose version carries a semantic-version prerelease suffix, whose version is not greater than the newest published stable release, or whose commit is not an ancestor of the repository's `main` branch, MUST be refused before anything is published, and each published release MUST be marked as the repository's latest release explicitly. creating, updating and deleting `v*` tags MUST be restricted to maintainers, publishing MUST pass a maintainer approval gate, and release builds MUST NOT restore build caches and MUST use third-party build steps pinned to immutable versions. Release notes MUST include the per-OS install and first-run steps required by REL-05.

#### Scenario: Tag produces a complete release

- Given a commit on `main`, whose sources carry the placeholder version (REL-02), is tagged `v0.2.0`
- When the tag is pushed
- Then one GitHub Release `v0.2.0` appears with release-profile downloads for Windows x64 and macOS arm64 (installer package and portable archive) and a Linux x64 AppImage, plus update data for all three targets; no macOS x64 download or update data is published; each download name shows `0.2.0` and its OS/architecture; and the notes contain per-OS install and first-run steps

#### Scenario: Checksums cover every asset

- Given a published release
- When a user downloads its assets and checks them against `SHA256SUMS`
- Then every asset except `SHA256SUMS` itself is listed and every digest matches

#### Scenario: One target fails

- Given a tag push where the Windows packaging step fails and the other three targets succeed
- When the pipeline finishes
- Then no release for that version is visible to end users and no update client is offered that version

#### Scenario: Re-run on a published tag

- Given release `v0.2.0` is already published
- When the pipeline is triggered again for `v0.2.0`
- Then the run fails and the published assets are unchanged

#### Scenario: Version not newer than the latest release refused

- Given `v0.3.0` is the newest published stable release
- When tag `v0.2.1` or `v0.3.0` is pushed for a new run
- Then the pipeline refuses the tag before publishing and the latest release remains `v0.3.0`

#### Scenario: Re-run after a failed run

- Given an earlier run for `v0.2.0` failed after creating an unpublished draft
- When the pipeline is re-run for `v0.2.0` and every target passes
- Then the old draft's assets are discarded, the published release contains only assets from the successful run, and it is marked latest

#### Scenario: Prerelease tag refused

- Given a commit on `main` is tagged `v0.3.0-beta.1`
- When the tag is pushed
- Then the pipeline fails before publishing and no GitHub Release or prerelease is created

#### Scenario: Tag on a commit outside main refused

- Given a commit that is not an ancestor of `origin/main`, such as one on an unmerged branch, is tagged `v0.2.0`
- When the tag is pushed
- Then the pipeline refuses the tag before publishing, names the missing ancestry and publishes nothing

#### Scenario: Non-tag pushes publish nothing

- Given a push to main or a pull request without a `v*` tag
- When CI runs
- Then no GitHub Release is created or modified

<!-- domain: release-distribution -->
### Requirement: Complete and launchable installed layout (REL-03)

An installed build MUST contain, at the locations the release build resolves them, the release-profile `made-app` executable, the app-owned `plugins/opencode-made` package without `node_modules`, the shipped `plugins/grok-made` package with the file set defined by `specs/changes/archive/20261123-grok-native-hook/` (realized as `Shipped Grok plugin install` in `specs/grok-session-follow.md`), which MUST include the native `made-grok-status` hook executable built for the release's target and no Python file, the shipped `plugins/claude-code-made` package with its manifest (`.claude-plugin/plugin.json`), `hooks/hooks.json`, README and the executable native hook `bin/made-claude-status` (`bin/made-claude-status.exe` on Windows) built for the release's target, the `remote/<target>/made-remote` companion for each of x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu and aarch64-apple-darwin matching the assembled companion manifest hashes, the platform-specific `made-askpass` helper, and the LICENSE file. Executable files MUST keep their executable permission where the OS uses one. The installed app MUST resolve the OpenCode plugin from its installation root (not a repository or development path), find the Grok plugin, the Claude Code plugin, companions and askpass, and MUST NOT download any of them at runtime. Before a release is published, the packaged build for each target MUST be launched from its installed layout and pass the existing smoke check with the plugin, Grok hook, Claude Code hook, companion and askpass resolution confirmed, and with its update location confirmed as the production repository.

#### Scenario: Fresh install launches with all components resolved

- Given Made freshly installed from a release on each of macOS arm64, Linux x64 and Windows x64
- When the user launches it and opens a folder
- Then a usable terminal and explorer appear, Diagnostics reports the OpenCode plugin source as the installed location, and the Grok plugin, all three companions and askpass are found without any network download

#### Scenario: Companion integrity in the installed layout

- Given an installed build
- When its four `remote/<target>/made-remote` files are hashed
- Then each hash matches the companion manifest assembled for that release, and each companion, the askpass helper and the native `made-grok-status` and `made-claude-status` hooks is executable on Unix-like systems, and `plugins/grok-made` contains no Python file

#### Scenario: Release blocked by a broken layout

- Given a packaged target whose installed layout lacks `plugins/opencode-made/package.json`
- When the pre-publish launch check runs
- Then the check fails and REL-01 prevents the release from being published

<!-- domain: release-distribution -->
### Requirement: Self-contained installation (REL-04)

On a supported OS baseline, an end user MUST be able to install and run Made with no prerequisite installation: no language runtime (such as Node.js, Python, .NET or Java), no package-manager dependency, no C/C++ runtime redistributable (such as the Microsoft Visual C++ Redistributable) and no separately installed installer or updater component. Everything the core app needs beyond the supported OS baseline MUST ship in the release package, and the installer and updater MUST satisfy the same rule for their own runtime needs. The core app is launch, the terminal with the user's shell, explorer, read-only preview, About and Diagnostics, and REL-06 to REL-11 updates. Optional external tools are not prerequisites: their absence MUST leave the core app usable and MUST produce only the unavailable or degraded states the realized specs already define. This rule covers the bundled plugin packages: `plugins/opencode-made`, `plugins/grok-made` and `plugins/claude-code-made`, including the Grok and Claude Code hooks, MUST NOT require anything beyond what the corresponding optional external tool itself provides; the Claude Code hook is a native executable that needs no interpreter or other prerequisite and keeps its executable bit. This depends on the now realized `Grok status hook` and `Shipped Grok plugin install` requirements in `specs/grok-session-follow.md` (archived change `specs/changes/archive/20261123-grok-native-hook/`), which replace the Python Grok hook with a native per-target executable and so remove the host python3 requirement; a release MUST NOT be published while a bundled plugin still needs a host runtime.

The supported OS baseline is: Windows 10 version 1809 or later and Windows 11, x64; macOS 12 or later on arm64 (Apple silicon); Intel Macs are not supported; Linux x64 with glibc 2.35 or later and a graphical desktop session. On Linux, the baseline is assumed to provide glibc, `libgcc_s.so.1`, libxkbcommon, the Wayland and X11 client libraries, EGL/GL and a Vulkan loader; Made MUST NOT depend on any other host library, and the release binaries MUST NOT require a glibc symbol version newer than 2.35. Binary inspection covers the ELF `NEEDED` entries; libraries loaded at runtime by name (libxkbcommon, Wayland, X11, EGL/GL and Vulkan) are covered by the fresh-distribution acceptance below. macOS release binaries MUST declare a minimum OS version of 12.0 or lower. Linux acceptance distributions are Ubuntu 22.04, Ubuntu 24.04 and the current Fedora release at release time. The Linux AppImage MUST launch and update without host FUSE support installed, meaning no libfuse library and no `fusermount` helper. When the AppImage extracts itself to run, the extraction target MUST be a private per-user location that other users cannot create, replace or write: a directory in the running user's home whose parent belongs to that user, named for the Made version and the image's content so that two builds of one version never share an extraction. This location is the control. As defence in depth, Made MUST NOT run from a reused extraction directory that is a symlink, is not owned by that user, or has any group or other permission bit (mode `077`) set, and MUST NOT run from an incomplete extraction, such as one cut short when extracting was interrupted; in those cases Made MUST either extract to a fresh directory owned by the user with mode `077` clear, or exit with a clear message, and an interrupted extraction MUST NOT leave Made unable to start.

#### Scenario: Fresh Windows machine

- Given a fresh Windows 10 1809 x64 machine and a fresh Windows 11 x64 machine with only the OS defaults installed (no Visual C++ Redistributable, .NET, Node.js, Python, git, OpenCode or Grok)
- When the user runs the release installer and launches Made
- Then installation and launch succeed with no missing-DLL or missing-runtime error, and the terminal, explorer and preview work

#### Scenario: Fresh macOS machine

- Given a fresh macOS 12 or later machine on arm64 with no developer tools, Homebrew, OpenCode or Grok installed
- When the user installs Made from the release for that architecture and launches it after the REL-05 first-run steps
- Then Made launches and the terminal, explorer and preview work with no prompt to install additional software

#### Scenario: Fresh Linux desktop without FUSE

- Given fresh Ubuntu 22.04, Ubuntu 24.04 and current Fedora desktop installations, each in an X11 session and in a Wayland session, with no build packages, no libfuse or `fusermount`, OpenCode or Grok installed
- When the user downloads the AppImage, marks it executable and launches it
- Then Made launches and the terminal, explorer and preview work without installing any package

#### Scenario: AppImage extraction directory is private

- Given a pre-planted entry at the location the AppImage would reuse for extraction: a directory owned by another user, a directory owned by the user with a group or other permission bit set, and a symlink to a directory
- When the user launches the AppImage in each case
- Then Made does not run from that entry; Made either extracts to a fresh directory owned by the user with mode `077` clear and runs from it, or exits with a clear message

#### Scenario: Interrupted AppImage extraction

- Given an earlier extraction at the AppImage's extraction location that was cut short, with a file truncated or most files missing
- When the user launches the AppImage
- Then Made does not run from the incomplete extraction; it extracts afresh and starts, or exits with a clear message and starts on the next launch

#### Scenario: Dependency inspection

- Given the release binaries for each target, including the installer and updater binaries
- When their dynamic library dependencies are inspected
- Then Windows binaries depend only on DLLs provided by the supported Windows baseline, macOS binaries only on system frameworks and libraries with a declared minimum OS of 12.0 or lower, and Linux binaries' ELF `NEEDED` entries only on the listed Linux baseline libraries with no glibc symbol version newer than 2.35

#### Scenario: Optional tools absent

- Given an installed build on a machine without OpenCode, Grok, OpenSSH or git
- When the user opens a folder and uses the `+` menu, Explorer source-control view and SSH server management
- Then the core app remains usable, OpenCode and Grok rows are not offered, source-control status shows its realized failure state without blocking the file tree, and SSH reports its realized unavailable state

<!-- domain: ssh-remote-workspaces -->
### Requirement: Local preservation and truthful parity evidence (SSH-09)

All existing local workflows MUST remain available and MUST NOT wait for SSH test/detection/connectivity or change local path/security semantics. Remote work MUST remain asynchronous and bounded so stalled servers cannot block input/tab switching/preview return/Explorer controls in other workspaces. Diagnostics MUST identify selected authority, cwd/root/source, shell reporting capability, transport versus OpenCode integration status, remote Grok Build tier status under SSH-10, remote Claude Code status under SSH-11, supported versions and actionable failure reasons without adding routine technical chrome. Remote SSH transport reasons MUST be program-neutral under `Program-neutral wording`: `The SSH session is not attached.`, `The SSH connection was lost; the remote session state is unknown until it reconnects.`, and `The SSH session is connected.` for a tab not carrying OpenCode, including a fresh `Terminal SSH` tab before OpenCode is seen; OpenCode integration status stays in the OpenCode row. Acceptance MUST execute real local and remote workflows in a controlled environment, not only inspect source or mock a PTY. Evidence MUST record client/server OS/architecture/shell/OpenCode versions, network profile, workload, tab count, window size and backend, and distinguish automated/model/software-rendered evidence from native GUI evidence and untested combinations.

A scoped implementation archive of this change folder MAY proceed with environment combinations explicitly labeled `UNVERIFIED` and accepted by the requester, such as the unexecuted native reference slice and full client/server matrix; this records an honest evidence limit, does not satisfy the acceptance above, and MUST NOT remove or downgrade any product guarantee. The bounded Linux loopback CI smoke job is regression evidence for the protocol and harness surface only, not a substitute for the approved client/server matrix or native GUI evidence, and full release acceptance MUST remain blocked until the `UNVERIFIED` combinations execute and their results are recorded.

Initial remote targets MUST be Linux glibc x86_64/aarch64 (glibc 2.31 or newer) and macOS arm64 (macOS 12 or newer), with OpenSSH server, POSIX `sh`, sha256sum or shasum, and writable private user app data; a macOS x86_64 (Intel) server is an unsupported target. tmux MUST NOT be a target prerequisite. The companion MUST operate without a display server, GUI runtime, remote system clipboard, or tmux. Made MUST NOT install tmux or a Rust toolchain on the remote, or in a development container, to satisfy this change. bash, zsh and fish MUST support launch-local cwd reporting on these targets when installed; other shells retain honest launch-directory/latest-cwd fallback. Windows remotes and Linux musl targets are unsupported and MUST fail capability preflight explicitly. Client targets remain the existing macOS arm64/x64, Linux x64 X11/Wayland and Windows x64, using installed OpenSSH 8.4 or newer and working interactive prompt support. Remote OpenCode v2 is optional and must be detected on the remote user's executable path; no host executable is reused. Remote grok is likewise optional and detected under SSH-10 on the remote PATH and then in the remote user's install locations, and remote claude is likewise optional and detected only on the remote PATH under SSH-11. Remote python3, or any other interpreter or language runtime, MUST NOT be a prerequisite for any SSH-10 Grok Build tier, for the automatic hook install, for hook activity, or for SSH-11 Claude Code hook activity; its presence or absence MUST NOT change any tier, install outcome or diagnostics state, and Made MUST NOT install python3 or any other interpreter on the remote or in a development container.

Controlled acceptance MUST use at least two allocated client/server CPU cores, 4 GiB RAM, a 10,000-file fixture, three live tabs, RTT at most 50 ms, throughput at least 20 Mbit/s and no packet loss. With prerequisites/artifacts present and authentication completed, remote terminal plus first root listing SHOULD become usable within five seconds; reported cwd/session/view changes and visible file create/delete/rename/preview-change-or-stale MUST appear within two seconds; remote Git status SHOULD update within three seconds. Authentication, explicit consent and first artifact transfer MUST be measured separately and excluded only from the five-second warm-start budget. Nonterminal RPC MUST time out within ten seconds unless it is an explicitly displayed/cancellable auth/provision/upload operation; stalled work MUST NOT block the UI. Under a 250-ms RTT/1% loss profile and a 60-second outage, correctness, stale/unavailable feedback, bounded work and same-session reattach remain required, not the low-latency remote budgets. Existing local responsiveness targets remain unchanged; native hardware evidence and all unverified combinations MUST be labeled honestly.

#### Scenario: Intel Mac server refused
- Given a server whose probe reports `Darwin` and `x86_64`
- When the user tests or attaches it
- Then it is refused with the existing unsupported-target failure, and no companion, plugin or hook is staged on it

#### Scenario: Local regression under a stalled remote server

- Given an existing local shell/OpenCode workspace and an unreachable/stalled remote server
- When the user starts a remote test, then uses local cwd/session follow, explorer/Git/preview, image/text paste, tab switching and layout controls
- Then local behavior and targets remain unchanged, no network call blocks the UI, and diagnostics attribute failures only to the correct remote authority

#### Scenario: Controlled end-to-end parity evidence

- Given disposable controlled SSH servers matching the approved Q4 matrix, real remote shell/Git/OpenCode fixtures and the local baseline
- When the SSH-01 through SSH-11 scenarios and inherited local scenarios are executed, including actual interrupted SSH, wrong host key, bad authentication, denied provisioning, cross-tab spoofing and traversal/symlink attacks
- Then scenario-to-test evidence and measured budgets are recorded, real versus simulated/native evidence is labeled, and unsupported/untested behavior is not certified as parity

#### Scenario: Remote transport reasons are program-neutral

- Given a fresh `Terminal SSH` tab, a `Grok SSH` tab, a tab whose SSH connection drops, and a tab not yet attached
- When the user reveals About diagnostics for each
- Then the transport reason reads `The SSH session is connected.`, `The SSH session is connected.`, `The SSH connection was lost; the remote session state is unknown until it reconnects.` and `The SSH session is not attached.` respectively, none names OpenCode or another program, and OpenCode status appears only in its own row

<!-- domain: ssh-remote-workspaces -->
### Requirement: Remote Grok Build session follow and tab parity (SSH-10)

Remote Grok support MUST mirror the local Grok Build contract for the covered flows. Remote grok detection MUST first be the same bounded metadata-only PATH lookup performed on the server: it MUST ignore empty and relative PATH entries, MUST NOT spawn grok, MUST NOT check a version, MUST NOT install the plugin itself (the separate automatic install below follows detection), MUST NOT write anything on the server, and MUST NOT delay terminal or explorer startup. When that PATH lookup finds no grok, detection MUST fall back to the remote user's install locations `$HOME/.grok/bin/grok`, `$HOME/.local/bin/grok` and `$HOME/.cargo/bin/grok`, in that order, accepting the first one that is an executable regular file, because Grok's installer exposes `~/.grok/bin` only through interactive shell startup files that a non-interactive remote command never reads. The fallback MUST be metadata-only with the same guarantees as the PATH lookup, a grok found on PATH MUST always win over any install location, and a missing, non-executable or non-regular candidate MUST be skipped without failing detection. Whichever executable detection finds MUST be the single grok every consumer uses: the `Grok SSH` offer on the launch bar, the `Grok SSH` launch, the automatic plugin install and the capability report of an attached session MUST NOT disagree, so no consumer may report grok missing when detection found it. Choosing `Grok SSH` MUST start the detected remote grok absolute path with the single argument `dashboard` as SSH-01 defines, and typing `grok` in a remote shell MUST remain valid, MUST NOT be replaced, and MUST NOT be given the `dashboard` argument. While remote OpenCode is not connected in the tab, Claude Code is not present in the tab under SSH-11, and the tab's remote target is a living grok process, or the tab's remote shell has at least one open Grok session, the tab MUST use the local Grok Build program label and the official 16px `grok.svg` mark in the leading icon slot, even before any session exists; its tooltip MUST be the session summary when sessions exist and MUST omit the workspace path. When that grok is no longer running and the tab has no open Grok sessions, the tab MUST return to the remote shell label and terminal glyph, unless Claude Code is present, in which case SSH-11 owns them. When remote OpenCode is connected, the label, leading icon and dots MUST stay OpenCode's even when Grok sessions exist. When remote OpenCode is not connected and Claude Code is present under SSH-11, the label, leading icon and dots MUST be Claude Code's even when Grok sessions exist.

Made MUST treat the remote `$GROK_HOME/active_sessions.json` (`~/.grok/active_sessions.json` when `GROK_HOME` is unset on the server) as the inventory of sessions that remote Grok still has open, refreshed about once a second by the owning companion. A row belongs to this tab only when its process id is the tab's managed terminal process or a descendant of it, determined by live remote PID ancestry at read time; a stale, exited or foreign pid MUST NOT count. The inventory supplies session id, directory and attachment order and does not supply status. An unreadable or missing file, a truncated or malformed row, more than one matching interpretation of a malformed row, or a row outside this tab MUST NOT move the explorer or change tab presentation, and ingestion MUST stay bounded. This inventory tier requires no grok-made plugin and no Grok-home write.

Hook ingestion requires a grok-made plugin equal to or newer than the shipped one installed in the remote Grok home: when such a plugin is present, whether the SSH-10 automatic install put it there or the user installed it themselves (in which case Made performs no Grok-home write), Made MUST ingest the remote `$GROK_HOME/made-grok-status.jsonl` lines appended after the current attachment starts, applying the same event semantics as the local contract: session start and prompt submission move the explorer without waiting for the next inventory refresh, a session start shows idle, a prompt submission shows working, questions and permission requests show attention, finished stops and idles show idle, failures show attention, cancellations show idle, session end removes the dot, and parallel sessions keep distinct dots. Hook data is server-global, so Made MUST apply an event only to a tab whose process ancestry owns that session, and MUST NOT leak sessions, dots or explorer moves between tabs on the same server.

Remote explorer follow MUST behave identically to the local Grok contract: the newest attachment for this tab moves the explorer to that session's directory, a prompt in an older session keeps the explorer there instead of being stolen back, focusing an already-open session without a new attach or prompt MUST NOT move the explorer, and when no Grok session remains open for the tab and no OpenCode or Claude Code source applies the explorer MUST return to the remote shell-cwd fallback. Remote OpenCode keeps precedence: a connected remote OpenCode session, or its usable sessionless view directory under SSH-06, MUST keep the root and dots. A live owned remote Claude Code session directory, or its agent-view selection, under SSH-11 MUST also keep the root over Grok, and a usable Grok directory reported while Claude Code holds the root MUST be retained for when Claude Code exits. An open Grok session MUST win over the remote shell cwd only while OpenCode is not connected and the tab has no live owned remote Claude Code session. Every Grok-reported directory MUST be validated against the owning remote authority like any SSH-02 report and MUST NOT be canonicalized, opened or resolved against the host filesystem. Repeated A→B→C switches between Grok sessions, Claude Code sessions, OpenCode sessions and shell directories MUST land on the correct root each time.

Open/close lifecycle MUST be honest: a session appears when it first becomes owned, disappears when its process is gone or its session end is reported, and disconnect or exit clears that tab's stale Grok activity and dots before restoring the presentation above. On reconnect the client MUST discard previous-epoch Grok state and apply a fresh snapshot; events and snapshots from a previous attachment, stale revisions, or identities that do not match the owning tab MUST be discarded, and late or duplicated events MUST NOT double-apply. Corrupt, truncated or oversized ingestion MUST fail bounded and honest without breaking the terminal or filesystem.

Remote Grok activity has exactly two honest capability tiers. Made's own Grok-home write, running the official installer, is automatic: it has no approval card, prompt, setting or per-server/version choice, any previously recorded per-server Grok install approval has no effect, and it is not a precondition for reading hook state that an already-installed plugin supplies. When no grok-made equal to or newer than the shipped one is installed in the remote Grok home, which is the case before the automatic install has completed, when the automatic install failed, or when only an older copy is installed, Made MUST keep the inventory tier: owned session inventory, cwd follow, open/close lifecycle and running indication continue, while hook-driven activity/status dots and prompt-event timing are unavailable; sessions seen only in the inventory MUST show idle, and diagnostics MUST say visibly and honestly that session-status hooks are unavailable and why, without degrading the terminal or filesystem. Made MUST automatically run the official `grok plugin install <staged-plugin> --trust` with the grok executable that detection found, without any prompt or approval, as soon as both of these hold for a server: the companion of the server's current version has been staged under the SSH-06 staging consent, or an existing matching companion has been verified and reused under SSH-06, so that the shipped `plugins/grok-made` package in the private remote version directory has been verified by hash under the SSH-06 staging rules; and remote grok detection under this requirement found grok. Neither condition alone suffices: with no staged or verified companion, including after a refused or cancelled staging consent, which writes nothing as SSH-06 defines, and with a same-version mismatch that still awaits the SSH-06 `Update companion` approval, Made MUST NOT run the installer, and with no detected grok there is nothing to install into. The staged package MUST contain the native session-status hook built for the server's own target, the same Linux glibc or macOS operating system and CPU architecture as the companion staged for that server, with the executable mode SSH-06 requires, so the installed hook runs there with no interpreter or runtime prerequisite. The install MUST run on background work and MUST NOT block, delay or gate terminal or explorer startup, the `Grok SSH` offer or launch, typing `grok` in a remote shell, SSH-06 companion readiness or any remote browse operation, and Grok started before the install completes MUST still start and use the inventory tier. A pre-existing or user-self-installed grok-made equal to or newer than the shipped one MAY supply full hook activity, and because Made then performs no Grok-home write, the installer MUST NOT run. That action MUST be bounded and idempotent per server and version: an installed grok-made version equal to or newer than the shipped one MUST skip the command, a missing or older install MUST run it once, and a newer installed copy MUST be left in place; a failed install MUST NOT be retried in a loop, and only a later explicit attach or companion verification MAY run it again under the same rule. Made MUST NOT run the installer outside this trigger, MUST NOT hand-edit the user's Grok `config.toml` or any other Grok-home file, MUST NOT redirect or set `GROK_HOME` for the remote user, and MUST NOT pass OpenCode's plugin environment to Grok. The installer persistently installs and enables the plugin in the remote user's existing Grok home so existing settings, sessions and authentication remain visible; because plugin hooks attach when Grok starts, they apply only to Grok sessions started after the install, and Made MUST disclose that limit in the revealed diagnostics of the remote Grok Build row. The presence or absence of python3 or any other interpreter on the server MUST NOT gate the hook tier or the install, and MUST NOT be reported as a failure reason; uninstall remains the user's own `grok plugin uninstall grok-made --confirm` and Made MUST NOT run it. A failed install MUST still let the user start and use Grok with the inventory tier whenever no grok-made equal to or newer than the shipped one is otherwise installed, MUST be reported as an honest degraded reason, and MUST leave the terminal and inventory follow usable; a refused SSH-06 staging consent leaves no companion and therefore no install, with no Made write on the server.

Revealed About diagnostics MUST show the same single Grok Build row treatment for a remote workspace, driven by that tab's remote detection, automatic install and running state rather than the host's, using the realized Grok wording for shared states, including the installing, hooks unavailable and ready states, and a bounded honest reason for remote-only states such as inventory-only mode or a failed or absent install, where a failed install names its bounded machine reason (for example the installer's own failure label or that the install needed interactive authentication) and never raw failure text; the installing and ready rows begin with the shared Grok sentence and end with the disclosure that hooks apply only to Grok sessions started after the install; this row MUST be the only place the install outcome is reported, with no separate approval, progress or result card; the row MUST stay hidden until diagnostics are revealed and out of routine chrome, and copied diagnostics MUST include it.

#### Scenario: Remote Grok detection, direct launch and sessionless branding

- Given server A with grok detected on its remote PATH and no session open, and server B without grok
- When the user opens the remote launch choices and chooses `Grok SSH` on A
- Then only A offers the row, the launch starts A's grok executable with the single argument `dashboard` directly in a new tab bound to A and its selected remote directory with no shell first or separate picker, the current tab keeps running, no plugin configuration is injected, the tab is branded `Grok Build` with the official mark before any session exists, and a manual `grok` typed in A's remote shell is not given that argument

#### Scenario: Grok installed only in the user's install location

- Given server A has grok only at `$HOME/.grok/bin/grok`, which its non-interactive remote PATH does not include, and no grok on that PATH, and server B has no grok in any detected location
- When the user selects A on the Open workspace screen, tests the connection, and chooses `Grok SSH`, and the companion is staged or reused so the automatic plugin install runs, then attaches a session
- Then A's launch bar offers `Grok SSH` and B's does not, the launch starts that `$HOME/.grok/bin/grok` binary with the single argument `dashboard`, the automatic install runs with the same binary, the attached session's capability report shows grok present, detection never spawns grok and writes nothing on the server, and claude detection on A is unaffected

#### Scenario: PATH wins and install locations are tried in order

- Given a server with grok both on its remote PATH and at `$HOME/.grok/bin/grok`, a second server with non-executable or non-regular candidates at `$HOME/.grok/bin/grok` and an executable grok at `$HOME/.local/bin/grok`, and a third server with grok only at `$HOME/.cargo/bin/grok`
- When detection runs on each server
- Then the first server uses its PATH grok, the second skips the unusable candidate and uses the `$HOME/.local/bin/grok` binary, the third uses the `$HOME/.cargo/bin/grok` binary, and no grok is spawned or written on any of them

#### Scenario: Inventory-only follow before the plugin is installed

- Given a remote tab whose server has no grok-made equal to or newer than the shipped one installed, because the automatic install is still running, failed or was not reached, with unreadable-inventory, foreign-pid-row and malformed-row variants available
- When sessions start and end for this tab's process tree and the once-a-second inventory refresh runs
- Then owned sessions appear and move the explorer to their directories, foreign, stale and malformed rows change nothing, each owned session shows an idle dot, session end removes the dot and the explorer returns to the remote shell cwd, the inventory read itself installs nothing and asks for nothing, and the terminal and filesystem remain usable

#### Scenario: Automatic install enables hook activity

- Given a supported server with grok present, no python3 or other interpreter installed or on its PATH, no grok-made installed, and a companion of the current version that was just staged under the SSH-06 staging consent
- When Made verifies the staged `plugins/grok-made` hashes, automatically runs the official `grok plugin install <staged-plugin> --trust` with the detected grok executable on background work, and the user starts a new Grok session and submits a prompt
- Then no Grok-specific approval card or prompt ever appears, the install runs exactly once for that version without editing `config.toml`, the new session moves the explorer without waiting for the inventory refresh, its dot shows working and then attention on a question, hooks apply only to sessions started after the install and that limit is disclosed in the revealed diagnostics, and the dots match the local Grok Build treatment

#### Scenario: Reused matching companion triggers the install

- Given a server with grok present and no grok-made installed whose matching companion was staged earlier, plus a same-version mismatch variant awaiting the SSH-06 `Update companion` approval
- When the user connects and opens a remote workspace tab and, in the mismatch variant, first refuses and later approves the update
- Then the matching companion is verified and reused without rewriting and the install runs automatically once with no approval of any kind, the mismatch variant runs no install and writes nothing while the update is unapproved, and after the approved update is swapped and verified the install runs automatically once under the same rule

#### Scenario: Staging consent refused means no companion and no install

- Given a server with grok detected, no staged companion and no grok-made installed
- When the user refuses or cancels the SSH-06 companion staging consent
- Then no app-owned remote file is written, no companion and no `plugins/grok-made` package exist on the server, the Grok install command never runs, no Grok-home byte changes, the attempt fails clearly and stays retryable as SSH-06 defines, and no Grok-specific prompt appears

#### Scenario: Automatic install never blocks and reports through diagnostics

- Given one server whose install takes several seconds, and one where the install command fails
- When the tab attaches and the user keeps using the terminal and explorer, chooses `Grok SSH` and types `grok` in a shell before the install ends, then reveals About diagnostics
- Then the terminal, explorer and both Grok launches never wait on the install, a Grok session started before completion starts normally with inventory-tier follow and no hook dots, the Grok row begins with `Installing the Grok Build plugin.` while the install runs and then with `Grok Build session follow is ready.` once the install succeeded and Grok is running, each followed by the disclosure that hooks apply only to Grok sessions started after the install, on the failing server it states that session-status hooks are unavailable because the install failed and ends with the bounded honest reason, the failure is not retried in a loop and never claims hook readiness, and a Grok session started after a successful install produces hook dots

#### Scenario: Staged hook matches each server's target

- Given one Linux glibc aarch64 server and one macOS arm64 server, both supported, with grok present and the companion staged
- When Made stages the shipped package on each and runs the automatic install
- Then each staged and installed grok-made carries the hook built for that server's operating system and architecture, verified by hash and executable mode under SSH-06, and a new Grok session on each server produces hook lines that drive working and attention dots

#### Scenario: Install idempotence and failure keep honest tiers

- Given one server whose installed grok-made equals the shipped version, one with a newer installed copy, and one where the install command fails
- When the companion is staged or reused and detection finds grok on each
- Then equal and newer installs skip the command and stay in place, the failed server records an honest degraded reason, none of them hand-edits Grok configuration or redirects `GROK_HOME`, every variant still lets Grok start with the inventory tier or full hook activity as the installed version allows, and no variant retries in a loop or claims hook readiness it does not have

#### Scenario: OpenCode precedence and Grok tab presentation

- Given a remote tab with a connected remote OpenCode session and two open Grok sessions, and a second remote tab whose OpenCode exited while two Grok sessions remain
- When Grok events and session changes arrive on both tabs
- Then the OpenCode tab keeps the OpenCode program label, icon, dots and root, the other tab shows the Grok Build program label, official mark and Grok dots, each Grok session's directory wins over the shell cwd only in its own tab, and no session, dot or root crosses between the tabs

#### Scenario: Two tabs on one server do not leak Grok sessions

- Given two remote tabs on one server, each with its own Grok session, and the server-global hook log receiving events for both
- When events for both sessions are appended and one tab disconnects
- Then each tab applies only events owned by its own process ancestry, including identical session identifiers disambiguated by ancestry, the disconnected tab clears its stale activity and presentation without touching the other tab, and the surviving tab keeps its own root, dots and terminal

#### Scenario: Disconnect, reconnect and stale Grok state

- Given a remote Grok tab following session B when the SSH transport drops, with hook events appended during the outage
- When the tab reconnects before lease expiry and receives a fresh snapshot
- Then the tab discards pre-disconnect activity and dots, discards events and revisions from the previous attachment, applies the fresh snapshot only after identity and revision checks pass, does not move the explorer for corrupt or truncated ingestion, and preserves terminal continuity under SSH-07

#### Scenario: Remote Grok diagnostics stay honest and hidden until revealed

- Given remote workspaces in the inventory-only, installing, ready, not-running and install-failed states
- When the user reveals About diagnostics and copies the report
- Then exactly one Grok Build row per workspace appears beside the OpenCode pill driven by that tab's remote state, inventory-only and failure states state the honest reason instead of claiming readiness, no state mentions python3, the row stays out of header/tab/explorer/terminal chrome, and the copied report includes the Grok and OpenCode sentences

<!-- domain: ssh-remote-workspaces -->
### Requirement: Remote Claude Code launch and status (SSH-11)

Remote Claude Code support MUST mirror the local Claude Code contract of `specs/claude-code-session-follow.md` for these flows: `Claude Code presence`, `Claude Code launch`, `Program status protocol in the terminal`, the session-only plugin and its `Claude Code session events`, `Claude Code session ownership and liveness`, `Claude Code explorer follow and precedence` including `/cd` follow through `claude agents --json`, `Claude Code agent-view session follow`, `Claude Code tab presentation` including the hook-derived session title and status fallback, `Claude Code channel fallback`, the `Claude Code diagnostics row` and `Claude Code privacy and observation boundary`. In that mirror, "local tab" means the remote tab, the tab's terminal process is the remote managed terminal process that SSH-07's supervisor owns, process ancestry, liveness and the listing are evaluated on the owning server, and every directory is a remote path of that server; the deltas below take precedence over the local wording. Remote claude detection MUST be the same bounded metadata-only remote PATH lookup as SSH-01: it MUST ignore empty and relative PATH entries, MUST NOT spawn claude, MUST NOT check a version, MUST NOT install or load a plugin, and MUST NOT delay terminal or explorer startup.

Choosing `Claude Code SSH` MUST start the detected remote claude absolute path with no arguments directly as a new tab bound to that server and its selected remote directory, with no shell first and no separate folder picker, while the current tab keeps running; that launch MUST NOT receive OpenCode's plugin environment and MUST NOT add any command-line argument. An out-of-date companion that cannot start Claude Code MUST yield the existing update-required state from SSH-06, never a shell fallback. Typing `claude` in a supported remote shell MUST remain valid and MUST NOT be replaced by the menu.

The shipped Claude Code plugin package, with its native session-event hook built for the server's own target (the same Linux glibc or macOS operating system and CPU architecture as the companion staged for that server) and the executable mode SSH-06 requires, MUST be staged and verified as part of the SSH-06 companion artifact set in the private remote version directory, so that the hook runs on the server with no interpreter, language runtime or separately installed package. The staging of the Claude Code package MUST be authorized by the existing SSH-06 per-server/version companion staging consent and needs no separate Claude Code consent; a refused staging consent writes no app-owned remote file, exactly as SSH-06 defines. On the server, Made MUST add the staged plugin's directory to `CLAUDE_CODE_PLUGIN_DIRS` and bind that tab's private remote spool in the environment of every `Claude Code SSH` launch and of every supported remote shell tab, so that `claude` typed in a remote shell loads the plugin as locally typed `claude` does. The variable MUST be composed on the server from the remote user's own value with the local rules: every existing entry kept in its original order, Made's entry added once and not again when already present, and no user entry overwritten, reordered or dropped. The host's value of `CLAUDE_CODE_PLUGIN_DIRS`, the host plugin path and the host spool path MUST NOT be sent to the server. Directly launched remote OpenCode and Grok tabs MUST NOT receive the Claude Code entry or spool binding, and the Grok launch still injects no plugin configuration. When the staged package is missing or unreadable for a tab, including a tab attached to a supervisor started from artifacts that predate the package, Made MUST still start the shell and Claude Code, MUST NOT add an entry that points to it, MUST NOT restart or replace the running supervisor, and MUST record that Claude Code session-status hooks are unavailable for that tab. Made MUST NOT run `claude plugin install` or any `claude` subcommand on the server other than the `claude agents --json` listing below, and Claude Code started on the server outside a Made tab MUST be unaffected. Claude Code parity MUST NOT write anything on the server outside app-owned remote storage: Made MUST NOT create, edit, delete or read any file of the remote user's Claude Code configuration or state, including everything under `~/.claude/**`, and SSH-10's automatic Grok install remains the single write outside app-owned storage.

The hook MUST append records to the tab's remote spool with exactly the fields, status derivation, title sanitization, 4 KiB record bound, 1 MiB spool bound and never-block, always-succeed behavior of `Claude Code session events`. Each remote spool MUST be in private app-owned remote storage, never in the workspace or in the remote user's Claude Code home, with directory mode 0700 and file mode 0600, created without following symlinks. The spool MUST be per-session runtime state owned by that tab's supervisor, removed by that supervisor when SSH-07 owned-session teardown ends the tab's managed terminal session and on detached-lease expiry (a Claude Code session ending does not remove it), and swept at helper start only when its owning supervisor is no longer running, leaving every live supervisor's spool intact; while the server is unreachable no removal MUST be claimed. The server side MUST apply only records appended after the tab's managed session started, MUST ignore malformed, truncated or oversized records without moving the explorer or changing presentation, and MUST NOT apply a spool owned by another tab, another Made client, or an earlier managed session.

Ownership and liveness MUST be determined on the server from live remote process ancestry: a session belongs to the tab only when the Claude Code process that ran its hook is that tab's managed terminal process or a descendant of it within 32 parent hops at ingestion; records from a process outside the tab, already exited at first ingestion or unresolvable MUST be ignored, which includes Claude Code started inside a tmux server or another process outside the tab's managed process tree that inherited the tab's environment. Owned processes MUST be checked for exit about once a second, each live owned process MUST have at most one current session, and separate processes MUST remain separate sessions. Hook data from different tabs on the same server, and from different Made clients attached to the same server user, MUST NOT cross tabs.

Only owned-session state MUST cross the SSH transport to the client: session identity, session directory, derived status, the sanitized session title, the recency needed to choose among sessions, and the listing-derived directory and agent-view selection results, scoped to the owning tab, connection epoch and root generation. Prompt text, the protocol `msg` field, notification message text, tool names, inputs and outputs, transcript paths or contents, environment values and any listing field other than `pid`, `cwd`, `kind` and `name` MUST NOT be stored, logged or relayed by the server side and MUST NOT be stored, logged, displayed or copied by the client. The client MUST reject relayed state for another tab, a previous epoch or a stale revision, MUST NOT double-apply late or duplicated state, and corrupt, truncated or oversized relay data MUST fail bounded without breaking the terminal or filesystem.

Remote explorer follow MUST apply the local hook-record and listing semantics, including trigger bursts, counted listings, at most one move per trigger from the owning tab, the about 5-second listing age limit and the agent-view selection by the tab's own sanitized and normalized remote terminal title. The listing MUST run on the owning server with the remote claude absolute path found by that server's detection and exactly the arguments `agents --json`, directly without a shell, with standard input closed, as the leader of its own process group, never in parallel with its previous run, killed with its process group after about 2 seconds or when every tab it serves, or the helper, is torn down, and only on the local trigger set observed for the remote tab: the tab starts owning a live session, the user submits input to that tab (Enter or Return, or pasted text containing a newline), or the tab's terminal title, as seen while a Claude Code protocol status is live in that tab, changes. The client MUST detect these triggers for its remote tab, checking input only for a submitted line, and MUST send the server a bounded trigger that carries no input bytes and no title text; one listing worker per server user MUST serve every remote tab of that client on that server, so runs for those tabs never run in parallel and one run serves them all. No listing MUST run while no trigger is pending, an idle live session MUST run none, and when claude was not detected on that server no listing runs and hook-driven follow continues. Any listing failure MUST change nothing. The published listing result kept in private app-owned remote storage MUST be removed when the last supervisor of that server user that can run the listing ends, and swept at helper start when no such supervisor is running. Every reported or listed directory MUST be validated against the owning remote authority like any SSH-02 report and MUST NOT be canonicalized, opened or resolved against the host filesystem; a relative, missing or unreadable directory MUST NOT move the explorer. Under the SSH-09 controlled profile, hook-driven moves and `/cd` follow after Enter MUST appear within the SSH-09 two-second budget instead of the local about 250 ms and about one second.

Remote explorer root precedence MUST be: a connected remote OpenCode session directory or its usable sessionless view directory under SSH-06, then the agent-view selection or the live owned remote Claude Code session directory, then open remote Grok sessions under SSH-10, then the latest validated remote shell cwd, then the remote launch directory. A Claude Code directory reported while remote OpenCode holds the root MUST be retained for when OpenCode releases it, a usable Grok directory reported while Claude Code holds the root MUST be retained for when Claude Code exits, and with more than one live owned session the most recently started, prompted or moved session wins. Claude Code presence known only from the status protocol, without a live owned session, MUST NOT move or hold the root. Remote tab presentation MUST be: while remote OpenCode is connected or its directly launched process is alive, OpenCode's label, icon and dots under SSH-06; otherwise, while Claude Code is present, the Claude Code program label, the Claude Code mark, one dot per lineage of live owned sessions as `Claude Code tab presentation` defines it (a session the server finds running under another owned session shares the dot of the tab's current session) or exactly one protocol dot, the local status precedence (protocol, then hook-derived, then idle), the local tooltip title rule (the tab's own remote terminal title while a protocol status is live, then the latest owned hook session title, then `Claude Code`) and accessible name, with Grok Build presentation yielding to it; otherwise SSH-10's Grok Build presentation; otherwise the remote shell label and terminal glyph. Every remote tab MUST also carry the SSH host badge, the `SSH: <server display name> (<[user@]host[:port]>)` first tooltip line and the `on SSH host <server display name>` accessible-name part defined by `Brand and Workspace Tabs` in `specs/made-ui-ux.md`. The tooltip MUST otherwise omit the workspace path, the server identity MUST remain inspectable under SSH-09, and the OS window title MUST stay `Made`. Repeated switches between OpenCode, Claude Code, Grok sessions and shell directories MUST land on the correct root each time.

Disconnect MUST clear that tab's remote Claude Code protocol status, dots, title and session-driven root before the SSH-07 stale presentation applies. Remote Claude Code and its hooks keep running under SSH-07, and the server side MUST keep that tab's owned-session state while its managed session lives. After reattach, the client MUST discard previous-epoch Claude Code state, MUST apply a fresh snapshot of the tab's live owned sessions, their current directories and hook-derived status only after identity and revision checks pass, MUST wait for a fresh emission rather than replay earlier protocol status, and MUST NOT replay individual records written during the outage. Lease expiry or supervisor loss MUST end the tab's sessions without a successful-reattach claim, under SSH-07.

Revealed About diagnostics MUST show the single Claude Code row for a remote workspace with the local states, pills and sentences of `Claude Code diagnostics row`, driven by that tab's remote detection, staged-package state, presence, live owned sessions and observed protocol status rather than the host's: `Checking for Claude Code.` and `Claude Code is not on PATH.` from remote detection, `Claude Code is not running.`, `Claude Code is starting.`, `Claude Code session-status hooks are unavailable.` when the staged package is unavailable for that tab or no live owned session arrived within the grace period, `Waiting for Claude Code status; it appears after the next interaction.` with the inactive pill when the tab attached or re-attached to a Claude Code session that was already live before the attach (the attach-time owned-session snapshot already holds a live owned session) and no status emission has been observed since, ending as soon as one is observed, or when the first hook-derived status change (a non-nested session that starts or whose activity changes) after the attach is at least the grace period old without one, `Claude Code status protocol is unavailable.`, and the ready pill with `Claude Code session follow is ready.` when a live owned session exists and the status protocol is observed. The waiting state is remote-only, MUST NOT cache or replay a status on the server or the client, and MUST NOT apply to a Claude Code that started after the attach. The former remote sentence `Claude Code session-status hooks are unavailable over SSH.` is retired and MUST NOT be shown; a bounded remote-only reason, such as a tab on an older supervisor, MAY appear only in the sectioned diagnostics detail, not in the row sentence. No state mentions python3 or another interpreter, the row MUST stay hidden until diagnostics are revealed and out of routine chrome, and copied diagnostics MUST include it.

#### Scenario: Claude Code SSH row and direct launch load the staged plugin

- Given server A has claude on its remote PATH and a verified staged companion set including the Claude Code package, server B does not have claude, both supported and reachable, and A's remote user has no `CLAUDE_CODE_PLUGIN_DIRS`
- When the user opens each server's remote launch choices and chooses `Claude Code SSH` on A
- Then only A offers `Claude Code SSH`, A's detected claude starts with no arguments directly in a new tab bound to A and its selected remote directory with no shell first or separate picker while the current tab keeps running, that Claude Code loads the server-staged plugin for that session only with a spool bound to that tab, no host path or host variable value is sent, and B's choices omit Claude Code without affecting its terminal

#### Scenario: Shell-typed remote claude and existing plugin directories

- Given a supported remote shell tab on a server whose remote user's `CLAUDE_CODE_PLUGIN_DIRS` already holds two user entries
- When the user types `claude` in that remote shell
- Then Claude Code starts normally, the variable holds the two user entries in their original order plus Made's single server-staged entry, both the user's plugins and Made's plugin load, and no file of the remote user's Claude Code configuration changes

#### Scenario: Remote hook follow and hook-derived status without the protocol

- Given a remote Claude Code session with Made's staged plugin loaded and the status protocol unavailable, for example with `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1`
- When its session starts in another remote directory, the user submits a prompt, Claude Code requests a permission, the turn stops, and the user renames the session and submits a prompt
- Then the explorer moves to the session's remote directory within the SSH-09 budget, the single dot is idle, busy, attention and idle in turn, the tooltip begins with the renamed title, and the explorer, dots and title of no other tab change

#### Scenario: Remote `/cd` follow through the server listing

- Given a remote tab following a live owned Claude Code session on a server where claude was detected
- When the user types `/cd` to another readable remote directory, presses Enter and submits no prompt
- Then the listing runs on that server, the explorer switches to that remote directory within the SSH-09 budget, the next hook record carrying the same directory leaves it there, and an idle session with no trigger runs no listing

#### Scenario: Remote agent-view session follow

- Given a remote tab with a live owned session, a live protocol status, and a server listing with exactly one background entry named `Spec task` in a remote directory
- When the user opens that session from Claude Code's agent view and the remote terminal title becomes `✳ Spec task`, and later the title changes to `✳ Claude Code`
- Then the explorer follows the background entry's remote directory while the title is unchanged and returns to the owned session's directory after the title change, and duplicate names, no live protocol status or no live owned session select nothing

#### Scenario: Remote precedence matches local precedence

- Given a remote tab with open Grok sessions under SSH-10, and a second remote tab with remote OpenCode connected
- When the user starts Claude Code in each tab and later exits it in the first
- Then the first tab shows `Claude Code`, its mark and only Claude Code dots with the root on the Claude Code session directory while it is present, then returns to `Grok Build`, the Grok mark, Grok dots and the Grok session's directory, and the second tab keeps OpenCode's label, icon, dots and root throughout and moves to the Claude Code session directory if OpenCode disconnects while that session is live

#### Scenario: Foreign, tmux and other-tab processes are not claimed

- Given two remote tabs on one server, a Claude Code started inside a tmux server launched from the first tab's shell, and a Claude Code in a separate SSH login of the same server user with a copied spool binding
- When each Claude Code fires hook events
- Then each tab applies only sessions owned by its own managed process ancestry, the tmux and foreign sessions are claimed by no tab, and no label, dot, title or explorer root crosses between the tabs

#### Scenario: Remote disconnect and reconnect

- Given a remote tab following Claude Code session B with a busy dot when the SSH transport drops, while the remote Claude Code keeps running and its hooks report a prompt and a shell-command `cd` directory change during the outage
- When the tab reconnects before lease expiry
- Then the disconnect clears the Claude Code status, dots, title and session-driven root, no stale dot or previous-epoch state is applied after reconnect, the fresh snapshot after the completing resnapshot frame restores the session's current directory and hook-derived status, protocol status waits for a fresh emission, no outage record is replayed individually, and the same PTY session is preserved

#### Scenario: Out-of-date companion and older supervisor

- Given a server whose staged companion predates the Claude Code package, and separately a tab still attached to a supervisor of an older Made version (a same-version supervisor started from older artifacts is an accepted residual, relying on every release being strictly newer than the last, which the tag-driven release enforces; see the proposal decision index)
- When the user chooses `Claude Code SSH` on the first server, and types `claude` in the older tab's shell
- Then the first shows the existing SSH-06 update-required state without starting a shell or other program and writes nothing for Claude Code before an approved update, any approved update follows the SSH-06 staging rules, and the older tab keeps running unchanged with Claude Code started without a Made plugin entry and its diagnostics row reporting session-status hooks unavailable

#### Scenario: Staging consent declined

- Given a server with claude on its remote PATH and no staged companion
- When the user refuses the SSH-06 companion staging consent, which covers the Claude Code package
- Then no app-owned remote file is written, the attempt fails clearly and stays retryable as SSH-06 defines, and no Claude Code plugin, spool or hook exists on the server

#### Scenario: Remote hooks disabled keep protocol status only

- Given remote claude 2.1.295 or later started with `--bare` in a supported remote shell tab outside tmux
- When Claude Code sends the capability probe, emits `working`, `blocked` and `done`, sets its window title, and later exits
- Then Made answers the probe through that remote terminal, the tab shows `Claude Code`, the Claude Code mark and one dot that is busy, attention and idle in turn, the tooltip starts with the sanitized remote title, the explorer stays on the remote root chosen without Claude Code, the diagnostics row reports session-status hooks unavailable, no other tab changes, and after exit the tab returns to the remote shell label and terminal glyph

#### Scenario: Claude missing or undetected on the server

- Given server A without claude, and server B where the bounded detection did not find claude but the user's interactive remote shell PATH starts a claude
- When the user opens launch choices and works in remote shells on both
- Then neither offers `Claude Code SSH`, A's diagnostics row says `Claude Code is not on PATH.`, B's shell-typed Claude Code still loads the staged plugin and follows hook records, no listing runs on B, and no terminal or explorer behavior breaks on either

#### Scenario: Remote listing failures change nothing

- Given a remote tab following a live owned session, and a server listing that exits non-zero, times out, prints malformed output or has no entry for the session's pid
- When hook records with new remote directories arrive
- Then the explorer follows the hook records exactly as without the listing and no listing failure moves the explorer or changes presentation

#### Scenario: Remote directories are validated on the server

- Given a remote session whose hook records or listing report a relative path, a missing remote directory, an unreadable remote directory, and a path that exists only on the host
- When the reports are ingested
- Then none moves the explorer, nothing is opened or resolved on the host, and nothing in the report is executed

#### Scenario: Remote privacy markers never retained or relayed

- Given remote Claude Code sessions whose prompts, permission notifications, protocol `msg` fields and tool data contain unique marker strings
- When every remote spool, relay frame, server-side log, client log, diagnostics row and copied diagnostics report is searched
- Then no marker string is found, and the remote user's Claude Code configuration and state files are byte-for-byte unchanged and were not read by Made

#### Scenario: Staged hook matches each server's target

- Given one Linux glibc aarch64 server and one macOS arm64 server, both supported, with no python3 or other interpreter on PATH
- When Made stages the companion set on each and a remote Claude Code session starts there
- Then each staged Claude Code package carries the hook built for that server's operating system and architecture, verified by hash and executable mode under SSH-06, and the hook writes owned records that move the explorer and drive the dot

#### Scenario: Remote Claude Code diagnostics

- Given remote workspaces where claude is undetected, not running, started less than about 10 seconds ago with no live owned session, running with `--bare` for longer than the grace period, running with a live owned session and no session-level emission for longer than the grace period, and running with a live owned session and observed emissions
- When the user reveals About diagnostics and copies the report
- Then each row is driven by that tab's remote state with `Claude Code is not on PATH.`, `Claude Code is not running.`, `Claude Code is starting.`, `Claude Code session-status hooks are unavailable.`, `Claude Code status protocol is unavailable.` and the ready pill with `Claude Code session follow is ready.` respectively, no row mentions an interpreter, the rows stay out of routine chrome, and the copied report includes them

#### Scenario: Remote Claude Code login opens only after confirmation

- Given a `Claude Code SSH` tab, or claude typed in a remote shell, that starts a login and runs `$BROWSER` with its sign-in URL
- When the request reaches the attached client
- Then the tab shows the URL card `from <server>` with the host emphasized, the host browser opens that URL only when the user chooses Open, Copy places the URL on the host clipboard, and when the client is detached the helper fails so claude prints the URL in the terminal instead

<!-- domain: grok-session-follow -->
### Requirement: Grok status hook

Made MUST ship the Grok plugin at `plugins/grok-made`. The user removes it with `grok plugin uninstall grok-made --confirm`. Made MUST NOT hand-edit the user's Grok `config.toml`. The plugin's session-status hook MUST be a native executable built for the operating system and CPU architecture of the machine where that plugin copy is installed, and running it MUST NOT require Python or any other interpreter, language runtime, or separately installed package on that machine. The supported hook platforms are the local client targets macOS arm64, Linux glibc x64 and Windows x64, and the remote targets of SSH-09, Linux glibc x86_64/aarch64 and macOS arm64. The plugin MUST register the hook for exactly these Grok events and matchers, each with a 5-second timeout: `SessionStart`, `UserPromptSubmit`, `PreToolUse` and `PostToolUse` matching `ask_user_question|AskUserQuestion|AskQuestion`, `Stop`, `StopFailure`, `StopCancelled`, `Notification` matching `idle_prompt|permission_prompt`, and `SessionEnd`.

On each run the hook MUST read one JSON value from standard input without waiting for standard input to close, waiting at most about two seconds in total; leading whitespace MUST be ignored, and invalid UTF-8 bytes MUST be decoded as replacement characters rather than abort reading. If no complete value arrives within that bound, input ends first, or the first value is not a JSON object, the hook MUST write no line. In the rules below, a field's text is its value when that value is a non-empty string and is otherwise empty, and the first of several named fields with non-empty text wins. The event name is the text of `hookEventName` or `hook_event_name`, compared case-insensitively with `-` treated as `_`. The notification type is the text of `notificationType` or `notification_type`, compared case-insensitively. The tool is an asking tool when the text of `toolName` or `tool_name`, compared case-insensitively, is `ask_user_question`, `askuserquestion` or `askquestion`. A stop is still active when `stopHookActive` or `stop_hook_active` is present with a value other than `false`, `null`, a numeric zero such as `0` or `0.0`, an empty string, an empty array or an empty object. The status MUST be the first match of these rules, in order: event `session_start` or `sessionstart` is `idle`; event `user_prompt_submit` or `userpromptsubmit` is `working`; event `pre_tool_use` or `pretooluse` with an asking tool is `attention`; event `post_tool_use` or `posttooluse` with an asking tool is `working`; notification type `permission_prompt` is `attention`; notification type `idle_prompt` is `idle`; event `stop_failure` or `stopfailure` is `error`; event `stop_cancelled`, `stopcancelled`, `session_end` or `sessionend` is `idle`; event `stop` is `working` when the stop is still active and `idle` otherwise. Input matching no rule MUST write no line.

For a matched status the hook MUST append exactly one line, a UTF-8 JSON object followed by a newline, to `$GROK_HOME/made-grok-status.jsonl`, where `GROK_HOME` is used when set to a non-empty value and `~/.grok` under the running user's home directory is used otherwise, creating the missing parent directory, and MUST append each line with a single write so concurrent hook runs never interleave partial lines when that log is on a local filesystem; a log on a network filesystem has no such guarantee. The object MUST carry exactly these fields: `at`, the UTC time the line is written at second precision formatted `YYYY-MM-DDTHH:MM:SSZ`; `sessionId`, the text of `sessionId` or `session_id`; `pid`, the integer process id of the hook process's parent, which is the Grok process that ran the hook, and any launch indirection introduced by this change MUST NOT change which process that is; `cwd`, the text of `cwd`; `event`, the event name text exactly as received; `notification`, the notification type text exactly as received; and `status`, one of `idle`, `working`, `attention` or `error`. Absent text fields MUST be written as empty strings. The hook MUST write nothing to standard output and MUST exit with status 0 for every input and every failure, including malformed input, an unwritable log and any internal error, so it never denies, blocks or alters a tool or a prompt. Made MUST apply only lines appended after Made starts.

#### Scenario: Session start and prompt move the explorer immediately

- Given the plugin is installed and Grok is running in a Made tab
- When a session starts or the user submits a prompt in a session
- Then the explorer switches to that session's directory without waiting for the next inventory refresh, a start shows idle, and a prompt shows working

#### Scenario: Question and permission show attention

- Given a Grok session is working in a Made tab
- When Grok asks `ask_user_question` or raises a permission notification
- Then that session's dot becomes attention, and after the user answers `ask_user_question` the dot returns to working

#### Scenario: Turn end and session end

- Given a Grok session is working or waiting
- When the turn stops, fails, is cancelled, goes idle, or the session ends
- Then a stop that still has hook work in progress stays working, a finished stop or idle notification is idle, a failure is attention, a cancellation is idle, and session end removes that session's dot

#### Scenario: Parallel sessions stay distinct

- Given three Grok sessions are open in the same tab
- When each receives its own prompt, question, or stop
- Then each dot follows only that session's events

#### Scenario: Every registered event maps to its status

- Given the installed native hook
- When the hook receives each registered event in both camelCase and snake_case field spellings, including `Stop` with and without an active stop hook, `PreToolUse` and `PostToolUse` for an asking tool, `Notification` for `permission_prompt` and `idle_prompt`, and a notification type that matches no rule
- Then each mapped input appends one line whose `status` equals the status the rules above give, and the unmatched input appends no line

#### Scenario: Line carries exactly the seven fields

- Given `GROK_HOME` is unset and a Grok process runs the hook for a prompt event carrying `sessionId` `s1`, `cwd` `/work/a` and `hookEventName` `UserPromptSubmit`
- When the hook runs
- Then `~/.grok/made-grok-status.jsonl` gains one line whose object has exactly `at` in UTC `YYYY-MM-DDTHH:MM:SSZ` form, `sessionId` `s1`, `pid` equal to that Grok process's id, `cwd` `/work/a`, `event` `UserPromptSubmit`, `notification` empty and `status` `working`, and with `GROK_HOME` set to a non-empty directory the same line goes to that directory's `made-grok-status.jsonl`, creating the directory if missing

#### Scenario: Standard input left open

- Given Grok writes one complete JSON event object to the hook's standard input and keeps standard input open
- When the hook runs
- Then it appends the line and exits with status 0 without waiting for standard input to close, and well within the 5-second timeout

#### Scenario: Malformed, empty or late input writes nothing

- Given hook runs whose standard input is closed empty, stays open with no data, carries truncated JSON, carries invalid JSON, or carries a JSON array or string instead of an object
- When each run ends
- Then no line is appended, the hook writes nothing to standard output, it exits with status 0, and runs whose input never completes finish after about two seconds

#### Scenario: Failures never deny

- Given the log directory cannot be created or the log file cannot be written
- When the hook runs for a mapped event
- Then it writes nothing to standard output, exits with status 0, and the tool or prompt proceeds unchanged

#### Scenario: Concurrent hook runs append whole lines

- Given several Grok sessions whose hooks run at the same moment against the same `made-grok-status.jsonl` on a local filesystem
- When each hook appends its line
- Then the log gains one complete, parseable line per run and no line is interleaved with another

#### Scenario: No Python on the machine

- Given a supported local or remote machine with no `python`, `python3` or other interpreter installed or on PATH, and the plugin installed there
- When Grok sessions start, receive prompts and questions, stop and end
- Then the hook appends the same lines the Python hook appended on a machine with Python, except that a valid multibyte UTF-8 character split across two reads stays intact instead of becoming replacement characters, and session follow, dots and diagnostics behave as with Python present

<!-- domain: grok-session-follow -->
### Requirement: Shipped Grok plugin install

After PATH detection reports grok, Made MUST ensure the shipped `plugins/grok-made` package is installed by running `grok plugin install <absolute shipped path> --trust` with the grok executable that lookup found. In a release, the shipped package is the install-root `plugins/grok-made` copy beside `plugins/opencode-made`. In a development run, the shipped package is the build-staged copy of the repository's `plugins/grok-made` that contains the built hook; the repository's `plugins/grok-made` holds source only and MUST NOT itself be installed. `<absolute shipped path>` is the shipped package directory's absolute path, and a missing shipped package MUST be treated as an install failure. The shipped package MUST contain the session-status hook executable built for the operating system and CPU architecture Made runs on, so the copy that `grok plugin install` installs runs on that machine without any interpreter, runtime or other prerequisite, and Grok MUST be able to run that installed hook through the plugin's hook registration on every supported local platform. The shipped package MUST NOT contain a Python hook, any other interpreted hook, or any test file. The shipped `plugin.json` `version` is governed by the bundled-manifest version rule of the release-distribution contract (REL-02) and is not otherwise constrained here. That command is not part of launching Grok and is not a hand edit of `config.toml`. Made MUST compare the `version` field of the shipped `plugin.json` with the `version` field of the installed grok-made `plugin.json` as dotted numeric versions. Equal versions MUST skip the install command. A missing grok-made install, or an installed version lower than the shipped version, MUST run that command. An installed version higher than the shipped version MUST be left in place. The version check and the install command MUST be separate from the metadata-only PATH lookup and MUST NOT block shell, explorer, or Grok startup. Supplying a catalog to the menu without running PATH detection MUST NOT install the plugin. If the install command fails, Made MUST still let the user start Grok, and Made MUST record for Grok session follow that session-status hooks are unavailable. Made MUST NOT hand-edit the user's Grok `config.toml` and MUST NOT pass OpenCode's plugin environment to Grok.

#### Scenario: Missing or older plugin is installed

- Given PATH detection reports grok and grok-made is missing or its installed `plugin.json` version is lower than the shipped version
- When Made ensures the shipped plugin
- Then it runs `grok plugin install` with the absolute path of the shipped `plugins/grok-made` and `--trust`, and it does not hand-edit `config.toml`

#### Scenario: Shipped package matches the host

- Given Made installed on macOS arm64, Linux x64 or Windows x64 with no Python installed
- When Made installs the shipped plugin and a Grok session started afterwards submits a prompt
- Then the installed hook is the executable built for that host, it runs, and its line moves the explorer and shows working

#### Scenario: Development run installs only the staged copy

- Given a development run whose build staged a copy of `plugins/grok-made` with the built hook, and a variant where that staged copy is missing
- When Made ensures the shipped plugin
- Then the staged copy's absolute path is passed to `grok plugin install`, the repository's source `plugins/grok-made` is never passed, and in the missing variant Made runs no install command and records that session-status hooks are unavailable while Grok still starts

#### Scenario: Same version skips install

- Given PATH detection reports grok and the installed grok-made `plugin.json` version equals the shipped version
- When Made ensures the shipped plugin
- Then it does not run `grok plugin install`

#### Scenario: Newer installed copy stays

- Given PATH detection reports grok and the installed grok-made `plugin.json` version is higher than the shipped version
- When Made ensures the shipped plugin
- Then Made does not run the install command and leaves the installed copy in place

#### Scenario: Ensuring the plugin does not block startup

- Given PATH detection reports grok
- When Made starts the shell and explorer, or the user starts Grok
- Then those do not wait on the version check or on `grok plugin install`

#### Scenario: Catalog without detection does not install

- Given the menu is given a Grok catalog entry and PATH detection did not run
- When the menu is shown
- Then Made does not run `grok plugin install`

#### Scenario: Install failure leaves hooks unavailable

- Given PATH detection reported grok and `grok plugin install` fails
- When the user starts Grok from the menu or by typing grok in a shell
- Then Grok still starts, Made records for Grok session follow that session-status hooks are unavailable, Made does not hand-edit `config.toml`, Made does not pass OpenCode's plugin environment to Grok, and the shell-typed grok is not given the `dashboard` argument

<!-- domain: opencode-session-follow -->
### Requirement: Cross-Platform Delivery

Made MUST build from one source tree for macOS arm64, Linux x64 on X11 and Wayland, and Windows x64 using the native OpenCode v2 distribution. Platform-specific behavior MUST be isolated so the observable workflow is the same on every supported platform. The UI structure and responsive presentation are owned by the UI spec. The window frame is the one deliberate per-OS difference: the native macOS traffic lights over the integrated title bar versus the app-drawn Windows and Linux caption buttons (`Integrated Window Title Bar` in the UI spec); every panel, workflow and session-follow behavior stays the same. CI MUST produce development artifacts for every supported target.

#### Scenario: CI builds all targets

- Given the main branch
- When CI runs
- Then it produces development artifacts for macOS arm64, Linux x64, and Windows x64

#### Scenario: Linux X11 and Wayland

- Given a Linux x64 build
- When it runs under X11 and under Wayland
- Then the app starts, the terminal runs OpenCode, and session follow works in both display-server sessions, and the integrated title bar drags, maximizes and restores, and the window resizes from every edge, in both

#### Scenario: Windows native OpenCode

- Given a Windows x64 build
- When the user runs the native OpenCode v2 distribution
- Then the terminal, session follow, explorer, and preview work without a WSL dependency

#### Scenario: macOS

- Given a macOS build for arm64
- When the user runs OpenCode v2
- Then the terminal and session follow work

#### Scenario: No per-OS UI rewrite

- Given the supported platform builds
- When their UI is compared
- Then the same panels, workflows, and session-follow behavior are present, with no per-OS UI rewrite, and the only difference is the window frame: native traffic lights on macOS, app-drawn caption buttons on Windows and Linux

<!-- domain: claude-code-session-follow -->
### Requirement: Claude Code session events

The shipped plugin's hook MUST run asynchronously for these Claude Code events: session start, session end, prompt submission, turn stop, turn stop failure, permission request, notification, and working-directory change. The hook MUST be a native executable built for the local client target it ships with, MUST run on macOS arm64 and Linux glibc x64, and SHOULD run on Windows x64; where Claude Code on Windows cannot run the hook, Windows MUST fail open with session-status hooks reported unavailable. Running the hook MUST NOT require an interpreter, language runtime or separately installed package. The hook MUST NOT delay, block, deny or alter any prompt, tool, permission or session, MUST write nothing to standard output, and MUST exit successfully for every input and every failure. For each event it MUST append at most one record to the spool of the Made tab whose environment started that Claude Code, and MUST write nothing when it cannot identify that spool. A record MUST carry only the time, the Claude Code session id, the working directory that event reports, the event kind, the notification type, the derived status, the session title when the event carries one, and the process ancestry needed by `Claude Code session ownership and liveness`; it MUST NOT carry prompt text, tool names, tool inputs or outputs, notification message text, transcript paths or contents, model output, environment values, or any other payload field. The derived status MUST be: session start is idle; prompt submission is working; permission request is attention; a permission-prompt notification is attention; an idle-prompt notification is idle; turn stop is idle; turn stop failure is error; working-directory change keeps the session's current status; session end ends the session. A session title carried by an event, such as the first prompt submission after the user renames the session, is untrusted and MUST be sanitized by replacing control characters and newlines with spaces and removing bidirectional and format control characters and truncated to at most 120 characters before it is recorded. Each spool MUST be in Made's private per-user application directory and readable and writable only by the current user (directory mode 0700 and file mode 0600 on POSIX), MUST NOT follow a symlink, MUST stay at or below 1 MiB, and MUST NOT receive a record larger than 4 KiB. A full, missing or unwritable spool MUST NOT block or fail Claude Code, and reaching the size bound MUST NOT stop later events from being applied. Made MUST apply only records appended after the tab started, MUST ignore malformed, truncated or oversized records without moving the explorer or changing presentation, MUST delete a tab's spool when the tab closes, MUST never apply a spool owned by another Made instance or an earlier run, and MUST remove a leftover spool only when the Made instance that owns it is no longer running, leaving every concurrently running instance's spools intact.

#### Scenario: Prompt submission is recorded without the prompt

- Given Claude Code with Made's plugin is running in a local tab
- When the user submits a prompt containing a unique marker string
- Then the tab's spool gains one record with status working and the session id and directory, and the marker string appears in no spool, log, diagnostics row or copied diagnostics report

#### Scenario: Permission request and notifications

- Given a Claude Code session is working in a local tab and the status protocol is unavailable
- When Claude Code requests a permission, later raises a permission-prompt notification, and later an idle-prompt notification
- Then the session's dot becomes attention on the request without waiting for the notification, stays attention on the permission-prompt notification, and becomes idle on the idle-prompt notification

#### Scenario: Turn stop and stop failure

- Given a Claude Code session is working in a local tab and the status protocol is unavailable
- When the turn stops, and in another turn the stop fails
- Then the dot is idle after the stop and attention after the failure

#### Scenario: Hook never blocks Claude Code

- Given the tab's spool is unwritable, its size bound is reached, or the hook receives malformed input
- When Claude Code fires any registered event
- Then Claude Code continues without delay, denial or visible error, the hook writes nothing to standard output and exits successfully, and later events are applied once the spool is writable again

#### Scenario: Spool is private and bounded

- Given Made is running on a POSIX system with Claude Code sessions in two tabs
- When the spools are inspected after many events
- Then each spool is in Made's private per-user directory with directory mode 0700 and file mode 0600, no spool exceeds 1 MiB, no record exceeds 4 KiB, and no symlinked spool path was written

#### Scenario: Stale, malformed and earlier records are ignored

- Given a tab's spool contains records written before the tab started, a truncated record and a malformed record, spools remain from an earlier Made run that has exited, and a second Made instance is running with its own spools
- When Made ingests the spool and starts up
- Then none of those records moves the explorer or changes presentation, the exited run's spools are removed without being applied, and the second instance's spools are neither applied nor removed

#### Scenario: Closing the tab removes its spool

- Given a local tab with a Claude Code spool
- When the user closes the tab
- Then that tab's spool is deleted and other tabs' spools are unchanged
