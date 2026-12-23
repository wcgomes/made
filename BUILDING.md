# Building Made

How to build, run and test Made from source. To just use it, see [Install](README.md#install).

## Prerequisites

- **Rust stable** via `rustup`.
- **Linux x64 on X11 or Wayland**, **macOS arm64**, or **Windows x64**.
- **Antigravity**, **Claude Code**, **Codex**, **Grok Build** and **OpenCode v2** are optional. When any of `agy`, `claude`, `codex`, `grok` or `opencode` is on `PATH`, the Open workspace screen offers it as a launch button and Made enables session follow automatically. Made never launches an agent on its own, and any other CLI agent can be used normally in a terminal tab.
- **OpenSSH** and **git** are optional; OpenSSH is needed only for SSH workspaces.
- **Node.js 24** is only needed for the OpenCode plugin tests; the Antigravity, Claude Code, Codex and Grok Build hooks are native and need no interpreter.

## Supported targets

- `aarch64-apple-darwin`: macOS arm64
- `x86_64-unknown-linux-gnu`: Linux x64 on X11 and Wayland
- `x86_64-pc-windows-msvc`: Windows x64 with native OpenCode (ConPTY; WSL-hosted OpenCode is out of scope)

## Platform setup

Made is built natively on each supported OS; there is no supported cross-compilation step.

### Linux (x64, X11 or Wayland)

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

### macOS (arm64 or x64)

```bash
xcode-select --install
```

That provides the linker. Build with Rust from [rustup](https://rustup.rs); `rust-toolchain.toml` selects stable, which rustup installs on first use.

No extra system libraries are needed: Metal, CoreText, and the clipboard come from the OS.

### Windows (x64)

Build the Windows target natively, or run the Linux build under WSL2 (see [Linux](#linux-x64-x11-or-wayland)). WSL2 is a Linux host and does not exercise the Windows-specific paths: ConPTY, Acrylic, native clipboard, and IME.

Install [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the **Desktop development with C++** workload; the MSVC linker is required because `x86_64-pc-windows-msvc` is the only supported Windows target.

Install Rust from [rustup](https://rustup.rs), then confirm the host toolchain and build:

```powershell
rustup show   # expect x86_64-pc-windows-msvc
cargo build -p made-app
```

The binary lands at `target\debug\made-app.exe`.

## Build and run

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

For session follow, start `agy`, `claude`, `codex`, `grok` or `opencode` inside a tab, or launch it from the Open workspace screen when it is on `PATH`. Any other coding agent runs normally in a terminal tab.

## Test

```bash
cargo test --workspace

cd plugins/opencode-made
npm ci
npm test
npm run typecheck
```
