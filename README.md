<p align="center">
  <img src="crates/made-app/assets/app-icon/made-icon-512.png" alt="Made app icon" width="128" height="128">
</p>

<h1 align="center">MADE</h1>

<p align="center"><strong>Minimal Agentic Development Environment</strong></p>

Made is a native desktop workspace for working with coding agents in the terminal. Each tab opens a real shell and a file explorer straight away, on your machine or on an SSH server. Session follow, explorer directory syncing, tab titles and live status work natively with Antigravity CLI, Claude Code, Grok Build and OpenCode v2 — and you can run any other CLI agent normally in a terminal tab. If no agent is installed, Made works as a fast terminal with an explorer.

## Why Made

- **Terminal first, agents optional.** Each tab is a shell and an explorer. Made never installs, probes or waits for an agent, and never starts one on its own.
- **Built for any terminal agent, with native follow for popular CLIs.** Session follow, worktree/directory syncing, tab titles and live status dots work out of the box with Antigravity CLI, Claude Code, Grok Build and OpenCode v2, with no lock-in. Any other CLI agent runs normally inside a shell tab.
- **One screen to open any workspace.** Pick Local or an SSH host, paste a path or browse to it, see the repository's worktrees and their pending changes, then launch a Terminal or any detected agent directly in that folder or worktree.
- **SSH works like local.** Remote browsing, git and worktree views, terminals and agent TUIs work the same as on your machine. Remote sessions survive a dropped connection and reattach.
- **Careful with your repositories.** Made never saves a file or writes to git on its own. The only git writes are the branch switch, create and delete you start in the branch list, Undo on changed files, and the fetch, pull, push and publish you start in the Repos view. Automatic fetch runs only in repositories where you turn it on. Delete and Undo ask first, and nothing is forced except deleting an unmerged branch, which asks twice. Opening a repository never runs commands defined by that repository, and git hooks never run.
- **Native and quiet.** Built with Rust and `egui` on a PTY-backed terminal, with no webview. The calm dark design keeps the terminal in focus.

## Features

**Workspaces and tabs**
- Each tab runs its own shell, processes, explorer, preview and focus. Closing one tab leaves the others running.
- Shell tabs are named after the current folder and update when you `cd`. Agent tabs show the session title and fall back to the program name.
- A terminal or agent icon leads every tab. One status dot per tab shows busy (pulsing), idle or attention (yellow), the most urgent of its sessions. Pointing at a tab shows its session, status, folder, branch and SSH server.
- Shell cwd follow uses launch-local hooks for bash, zsh, fish and PowerShell, with support for paths that contain spaces or Unicode.

**Open workspace screen** (the `+` button, `--picker`, or closing the last tab)
- A host bar lists Local first, then your saved SSH hosts with their connection state and the agents detected on each. You add, edit, test and remove hosts from the same bar.
- Folder navigation uses an expandable folder tree and an editable address bar. Paste an absolute path and press Enter to jump to it.
- A git indicator and a Worktrees list (main worktree first) show change counts split into conflicted, staged, modified and untracked.
- Active sessions come first: what runs in your tabs, in the background of Claude Code, Codex or OpenCode, or in another terminal, with its status. Pick one to go to its tab or attach to it; delete one that Made can stop, after a confirmation, and it is stopped first.
- Recent sessions of the detected agents, on your machine or on the SSH host, are listed beside the folders in one list, newest first, with title, folder, branch and age. Pick one to resume it with its agent in its own folder; type to filter; point at one to delete it, after a confirmation. Without any agent on the host, the folders take the whole screen.
- Launch buttons appear in a fixed order: Terminal first, then each detected agent (Antigravity CLI, Claude Code, Grok Build, OpenCode). Cmd/Ctrl+Enter launches a Terminal.

**SSH remote workspaces**
- Made uses your installed OpenSSH, including your aliases, config, ProxyJump, keys or agent, and password or MFA prompts. Made never stores or logs credentials.
- When you connect to an unknown host, Made shows its OpenSSH fingerprint and waits for your approval. A changed host key is refused.
- The explorer, file view and editing, rendered documents, file operations, git view, branch list, Undo and session follow run against the server. Remote shells and sessions reattach after the connection drops, until a 24-hour detached lease expires.

**Explorer, preview and git**
- The full-height explorer can be hidden, restored and resized while the shell keeps running.
- A file view covers the terminal so you can read or edit a file, then return to the same shell without relaunching anything. Text files up to 2 MiB open as editable documents, and nothing is written until you save with the Save control or Cmd/Ctrl+S. Images, SVGs and fonts open in a viewer.
- Markdown and HTML files open rendered, close to GitHub's rendering, with a `Rendered` and `Source` toggle. Local images load from inside the workspace root. Remote `http` and `https` images load automatically, with no prompt; use Refresh to request them again. Web links open only after you confirm them, and relative links open the file in the file view.
- The explorer creates files and folders, renames, moves by drag and drop, and deletes. Delete moves to the system trash where one is usable. On SSH workspaces and where there is no trash, it is permanent: git-recoverable entries get the normal question, anything else says it cannot be undone.
- The source-control view groups changes, shows change dots on files and folders, and opens a unified or side-by-side diff for a changed file.
- The head line opens a branch list. You can switch to a local or remote-tracking branch, create a branch, and delete a local or remote branch after a confirmation. An unmerged local branch asks a second time.
- Undo on a changed row restores a modified file to its staged content, unstages a staged change, or deletes an untracked file. Undo all changes applies it to every row that offers Undo, after one confirmation. Made cannot recover discarded edits. Conflicted paths and submodules offer no Undo.
- The Repos icon shows small up and down carets when the branch is ahead of or behind its upstream. Below the branch line, the commit counts are the pull and push buttons (pull is fast-forward only), Publish appears for a branch without an upstream, and the fetch icon fetches. After your first successful sync Made asks once whether to fetch automatically every 5 minutes; the fetch icon's menu changes that later. Nothing prompts in a terminal or opens a console window.
- Every git command that reads the repository disables fsmonitor, protocol transports and lazy fetch, and filter drivers set by the repository are turned off for it. Fetch, pull, push and publish use your git and repository settings as a terminal would, with hooks disabled.

**Everyday details**
- **Clipboard image paste:** Cmd/Ctrl+V forwards the paste so agent TUIs read the image natively. Cmd/Ctrl+Shift+V saves the image as a private PNG (kept 7 days, at most 64 files) and pastes its path as a fallback.
- **About and diagnostics:** open About from the MADE wordmark. It shows the version and update controls, and reveals workspace, integration, log and metric details when you ask.
- **Calm Editor design:** dark surfaces with one mint accent. macOS vibrancy or Windows 11 Acrylic (22H2, build 22621, or newer) is optional, and other systems fall back to in-app glass.
- **Self-updating releases:** installers and a Linux AppImage update in place from GitHub Releases. See [Updates](#updates).

## Install

Download Made from the [latest GitHub Release](https://github.com/wcgomes/made/releases/latest). Nothing else needs to be installed first; Antigravity CLI, Claude Code, Grok Build, OpenCode, OpenSSH and git stay optional. Made installs for your user account only and never needs administrator rights.

| System | Download |
|---|---|
| Windows 10 (1809 or later) and Windows 11, x64 | `made-<version>-windows-x64-setup.exe` |
| macOS 12 or later, Apple silicon (Intel Macs are not supported) | `made-<version>-macos-arm64.pkg` (installer), or the `.zip` portable app |
| Linux x64 with glibc 2.35 or later (Ubuntu 22.04, Ubuntu 24.04, current Fedora) | `made-<version>-linux-x64.AppImage` |

Releases are not signed, so Windows SmartScreen and macOS Gatekeeper warn on first run. Open Made anyway for this app only, never by turning a protection off for the whole computer. The same warning can appear again after Made updates itself; the same steps apply.

- **Windows:** run the setup; at "Windows protected your PC" choose **More info**, then **Run anyway**. Made installs for your user, appears in the Start menu, and is removed from **Settings › Apps › Installed apps**.
- **macOS:** open the `.pkg` and choose **Install for me only**, or move the app from the `.zip` to the Applications folder in your home folder. On first open with macOS 15 or later, choose **Done**, then **System Settings › Privacy & Security › Open Anyway**, confirm **Open Anyway** and enter your login password. On macOS 12 to 14, Control-click Made, choose **Open**, then **Open**. The `.pkg` itself may need the same steps.
- **Linux:** mark the AppImage executable (file **Properties › Permissions**, or `chmod +x made-<version>-linux-x64.AppImage`) and double-click it. No FUSE package is needed.

### Updates

Made checks GitHub Releases at launch and once a day, downloads a newer release in the background and verifies it, then shows a small dot on the MADE wordmark. Open **About** and choose **Restart to update** when convenient; restarting closes every open workspace. To stop automatic checks, turn off **Check for updates automatically** in About; **Check for updates** still checks once when you ask. Builds run from source (`cargo run`) or development artifacts never update themselves. Because macOS builds are only ad-hoc signed, macOS may ask again for privacy permissions you granted Made (for example Files and Folders access) after an update; grant them again the same way.

Each release lists the SHA-256 of every file in `SHA256SUMS`. A matching digest shows a download is not corrupted; it does not prove who published it.

Maintainers: the release procedure is in [`wiki/operations/release-ci.md`](wiki/operations/release-ci.md).

## Quick start

### Prerequisites

- **Rust stable** via `rustup`.
- **Linux x64 on X11 or Wayland**, **macOS arm64**, or **Windows x64**.
- **Antigravity CLI**, **Claude Code**, **Grok Build** and **OpenCode v2** are optional. When any of `agy`, `claude`, `grok` or `opencode` is on `PATH`, the Open workspace screen offers it as a launch button and Made enables session follow automatically. Made never launches an agent on its own, and any other CLI agent can be used normally in a terminal tab.
- **OpenSSH** and **git** are optional; OpenSSH is needed only for SSH workspaces.
- **Node.js 24** is only needed for the OpenCode plugin tests; the Antigravity CLI, Claude Code and Grok Build hooks are native and need no interpreter.

### Platform setup

Made is built natively on each supported OS; there is no supported cross-compilation step.

#### Linux (x64, X11 or Wayland)

The wgpu renderer and the PTY layer need X11/Wayland/EGL/Vulkan development packages before the first build.

```bash
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  libxkbcommon-dev \
  libwayland-dev \
  libx11-dev \
  libegl1-mesa-dev \
  libgl1-mesa-dev \
  libvulkan-dev
```

Other distributions need the equivalent X11/Wayland/EGL/Vulkan development packages.

Build with Rust from [rustup](https://rustup.rs); `rust-toolchain.toml` selects stable with clippy and rustfmt, and rustup installs that toolchain on first use.

**Native Linux:** a working X11 or Wayland session is required; `wgpu` selects a hardware Vulkan or GL adapter when one is available.

**WSL2 with WSLg:** install the same packages inside the distribution and the window opens on the Windows desktop. GPU support depends on the WSL version and its Vulkan stack, so a machine without a usable adapter falls back to software rendering with `LIBGL_ALWAYS_SOFTWARE=1`. WSL2 is a Linux host, not a native Linux desktop, and it does not stand in for the Windows build.

Releases are built on Ubuntu 22.04 and checked against a glibc 2.35 baseline; CI development artifacts are built on Ubuntu 24.04. Building on a newer distribution links a newer glibc than older targets can run.

#### macOS (arm64 or x64)

```bash
xcode-select --install
```

That provides the linker. Build with Rust from [rustup](https://rustup.rs); `rust-toolchain.toml` selects stable, which rustup installs on first use.

No extra system libraries are needed: Metal, CoreText, and the clipboard come from the OS.

#### Windows (x64)

Build the Windows target natively, or run the Linux build under WSL2 (see [Linux](#linux-x64-x11-or-wayland)). WSL2 is a Linux host and does not exercise the Windows-specific paths: ConPTY, Acrylic, native clipboard, and IME.

Install [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the **Desktop development with C++** workload; the MSVC linker is required because `x86_64-pc-windows-msvc` is the only supported Windows target.

Install Rust from [rustup](https://rustup.rs), then confirm the host toolchain and build:

```powershell
rustup show   # expect x86_64-pc-windows-msvc
cargo build -p made-app
```

The binary lands at `target\debug\made-app.exe`.

### Build and run

```bash
cargo build -p made-app

# Open your home workspace
cargo run -p made-app

# Start on the Open workspace screen
cargo run -p made-app -- --picker

# Open a specific workspace
cargo run -p made-app -- /path/to/project

# Disable the optional native window backdrop
MADE_NATIVE_BACKDROP=off cargo run -p made-app
```

On PowerShell, set `$env:MADE_NATIVE_BACKDROP="off"` before launching.

For session follow, start `agy`, `claude`, `grok` or `opencode` inside a tab, or launch it from the Open workspace screen when it is on `PATH`. Any other coding agent runs normally in a terminal tab.

### Test

```bash
cargo test --workspace

cd plugins/opencode-made
npm ci
npm test
npm run typecheck
```

## Status

Made is an early **0.1.x** release: installable and self-updating, but not production-ready.

Automated tests and smoke checks pass in CI across the supported targets, and release builds pass an installed-layout smoke on hosted runners. Interactive native desktop validation is still pending. That covers IME, clipboard and pointer behavior, hardware-GPU pacing, live OpenCode workflows, live SSH workspaces (including remote browsing and worktree views on the Open workspace screen), and fresh-machine installs of the packaged artifacts. Shell cwd follow is verified with real bash; zsh, fish and PowerShell have unit coverage only. Native macOS vibrancy was checked manually on arm64 only; Windows 11 Acrylic (22H2+, build 22621) have not been validated interactively.

The file editor is a plain text editor: no LSP. Made does not stage, commit, stash, merge or rebase; pull is fast-forward only, and push sends only the current branch, never forced. Worktrees are created and deleted only from the Open workspace screen. Releases are installable and update themselves, but they are not signed or notarized.

## Supported targets

- `aarch64-apple-darwin`: macOS arm64
- `x86_64-unknown-linux-gnu`: Linux x64 on X11 and Wayland
- `x86_64-pc-windows-msvc`: Windows x64 with native OpenCode (ConPTY; WSL-hosted OpenCode is out of scope)

## Documentation

- [Made wiki](wiki/index.md)
- [Core product spec](specs/opencode-session-follow.md)
- [Antigravity CLI session follow spec](specs/antigravity-cli-session-follow.md)
- [UI/UX spec](specs/made-ui-ux.md)
- [Agent integration architecture](specs/agent-integration-architecture.md)
- [SSH remote workspaces spec](specs/ssh-remote-workspaces.md)
- [Resource efficiency spec](specs/resource-efficiency.md)
- [Release and auto-update spec](specs/release-distribution.md)
- [UX validation checklist (v1)](tests/e2e/ux_validation.md)
- [Release acceptance record](tests/e2e/release_validation.md)
