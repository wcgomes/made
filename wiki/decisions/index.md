# Decisions

- [0001: OpenCode Plugin and Loopback Bridge](0001-opencode-plugin-loopback-bridge.md) — plugin, bridge, protocol — Chosen OpenCode integration boundary and rejected alternatives.
- [0002: Terminal-First Workspace Tabs](0002-terminal-first-workspace-tabs.md) — tabs, shell-first, preview — Workspace model with independent live tabs and optional integration.
- [0003: In-App Glass and Native Backdrop](0003-in-app-glass-native-backdrop.md) — glass, vibrancy, Acrylic — Portable glass fallback with optional macOS/Windows materials.
- [0004: Alacritty Terminal Fallback](0004-alacritty-terminal-fallback.md) — VT, alacritty, TerminalCore — Terminal core substitution due to missing Zig toolchain.
- [0005: Home-Default Startup](0005-home-default-startup.md) — home, picker, precedence — Default home workspace with explicit picker and fallback.
- [0006: Native Grok Status Hook](0006-native-grok-hook.md) — hook, Rust, python3 — Interpreter-free Grok status hook replacing the Python script.
- [0007: GitHub Releases and Velopack](0007-github-releases-velopack-unsigned.md) — releases, auto-update, unsigned — Release channel, updater, unsigned builds, single version source.
- [0008: Claude Code via OSC 7501 and Session Plugin](0008-claude-code-osc7501-session-plugin.md) — OSC 7501, plugin, window-title — Two-channel Claude Code integration, rejected alternatives, bounded title rule.
- [0009: Static Integration Modules](0009-static-integration-modules.md) — trait list, ranks, follow policy — Compile-time integration modules, not a plugin system.
- [0010: Bundled DejaVu Terminal Font](0010-bundled-dejavu-terminal-font.md) — terminal font, DejaVu, glyph coverage — Bundled DejaVu Sans Mono plus Iosevka symbols for the terminal grid.
- [0011: BROWSER Helper and URL Socket](0011-browser-helper-url-socket.md) — BROWSER, made-open, URL card — Ask-before-open URL routing via helper and same-user socket.
- [0012: Open Workspace Screen](0012-open-workspace-screen.md) — Open workspace, picker, SSH hosts — One screen replaces picker, plus menu and SSH window.
- [0013: Integrated Title Bar and Tab Groups](0013-integrated-title-bar-and-tab-groups.md) — title bar, tab groups, caption buttons — Per-OS integrated header band and presentation-only tab groups.
- [0014: Editable Preview and Branch Writes](0014-editable-preview-and-branch-writes.md) — editing, save, branch writes, trash — First workspace and git writes, all user-initiated.
- [0015: Git Sync Consent and Repository Config](0015-git-sync-consent-and-repository-config.md) — sync, automatic fetch, consent — Network git writes, per-repository consent, configuration used as is.
