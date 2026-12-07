# Change Spec: drop-macos-intel

## MODIFIED Requirements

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

### Requirement: Complete and launchable installed layout (REL-03)

An installed build MUST contain, at the locations the release build resolves them, the release-profile `made-app` executable, the app-owned `plugins/opencode-made` package without `node_modules`, the shipped `plugins/grok-made` package with the file set defined by `specs/changes/archive/20261123-grok-native-hook/` (realized as `Shipped Grok plugin install` in `specs/grok-session-follow.md`), which MUST include the native `made-grok-status` hook executable built for the release's target and no Python file, the shipped `plugins/claude-code-made` package with its manifest (`.claude-plugin/plugin.json`), `hooks/hooks.json`, README and the executable native hook `bin/made-claude-status` (`bin/made-claude-status.exe` on Windows) built for the release's target, the `remote/<target>/made-remote` companion for each of x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu, x86_64-apple-darwin and aarch64-apple-darwin matching the assembled companion manifest hashes, the platform-specific `made-askpass` helper, and the LICENSE file. The x86_64-apple-darwin companion stays for SSH servers that are Intel Macs, although the desktop app no longer ships for them: before a release, its tests MUST still run by executing that build (for example under Rosetta 2 on Apple silicon). Executable files MUST keep their executable permission where the OS uses one. The installed app MUST resolve the OpenCode plugin from its installation root (not a repository or development path), find the Grok plugin, the Claude Code plugin, companions and askpass, and MUST NOT download any of them at runtime. Before a release is published, the packaged build for each target MUST be launched from its installed layout and pass the existing smoke check with the plugin, Grok hook, Claude Code hook, companion and askpass resolution confirmed, and with its update location confirmed as the production repository.

#### Scenario: Fresh install launches with all components resolved

- Given Made freshly installed from a release on each of macOS arm64, Linux x64 and Windows x64
- When the user launches it and opens a folder
- Then a usable terminal and explorer appear, Diagnostics reports the OpenCode plugin source as the installed location, and the Grok plugin, all four companions and askpass are found without any network download

#### Scenario: Companion integrity in the installed layout

- Given an installed build
- When its four `remote/<target>/made-remote` files are hashed
- Then each hash matches the companion manifest assembled for that release, and each companion, the askpass helper and the native `made-grok-status` and `made-claude-status` hooks is executable on Unix-like systems, and `plugins/grok-made` contains no Python file

#### Scenario: Release blocked by a broken layout

- Given a packaged target whose installed layout lacks `plugins/opencode-made/package.json`
- When the pre-publish launch check runs
- Then the check fails and REL-01 prevents the release from being published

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
