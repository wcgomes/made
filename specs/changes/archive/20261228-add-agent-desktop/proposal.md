# Proposal: Agent Desktop

## Intent

Let agents operate the user's native desktop applications from Made, the same way for every agent and operating system, because only some agents have computer use of their own in the terminal. Made is a facilitator: it delivers the tool, lets the user turn it on for a conversation, and shows when that conversation uses it.

## Scope

A new `agent-desktop` domain: the per-conversation switch and its status, how agents learn of and reach the tool, the operating system's permission, limits and privacy. Agents: Antigravity, Claude Code, Codex, Grok Build and OpenCode in local tabs. Targets: macOS arm64, Linux x64 and Windows x64. Release packages gain the tool, its helper and its skill.

## Non-goals

- SSH and other remote tabs.
- A panel, a history of actions, images of windows, an approval per application, or a reservation of an application for one conversation.
- Sandboxes and virtual machines, the MCP server, the C library and the cursor overlay of `agent-desktop`.
- Controlling or showing computer use that does not go through Made: an agent's own, another installed copy, or scripts. The switch is not a security barrier.
- Equal abilities on every system: they are those of `agent-desktop` there.
- Changing an agent's sandbox, approval or permission settings, or signing Made with a Developer ID.

## Approach

Made ships a pinned `agent-desktop` CLI. Agents call it through a native `made-desktop` helper, which asks the running Made before each command, by the route that `made-browser` uses today. Made refuses while the conversation's switch is off, and otherwise answers with the tool's path and the conversation's own namespace. A short skill of ours says when and how to use it and sends the agent to the guides inside the pinned binary for the rest.

## Decision index

- **Engine:** `agent-desktop` 1.4.1, pinned by version and hash: a native executable for all three targets, under Apache-2.0, that needs no Node.js. On macOS and Linux it comes with a helper executable that must stay beside it.
- **Switch, off by default:** decided by the user. It is offered in every local agent conversation and turned on per conversation, because operating the user's own applications is more sensitive than a page in an isolated browser.
- **No panel:** the applications are already on the user's screen, so a control with a status is enough.
- **Shared desktop:** a conversation gets its own namespace for snapshots and references, not its own desktop. `agent-desktop` lets actions take turns but not whole tasks: in the test, two writers in one text field lost nothing but interleaved. The skill warns of it; Made reserves nothing.
- **Namespace without a trace:** Made passes a session name that has no manifest, which `agent-desktop` accepts as a namespace that records no trace. All conversations share one state folder, so that nothing depends on whether the turn-taking works across folders.
- **Physical input (`--headed`):** allowed only after the user agreed in the conversation, by instruction of the skill. Blocking it would leave Windows and Linux too limited, where typing in some fields, focusing or scrolling needs it.
- **Wayland:** physical input can need a consent dialog of the desktop there, which only the refused permission prompt of the tool opens. It then stays unavailable; semantic actions work. This is one of the differences between systems, which the README mentions and the wiki describes.
- **Older systems:** decided by the user: no work on compatibility with old systems, so no detection and no special handling. This does not tie Made or the feature to the minimum versions of `agent-desktop`; none is stated as a requirement.
- **One table of conversations:** the switch uses the table of tabs and conversations that the browser has, and a second published endpoint for its commands, so that attribution (AB-11) has one implementation and the browser's messages do not change.
- **Two layers of guidance:** unlike the guide of `agent-browser`, the ones of `agent-desktop` agree with our rules and always match the pinned binary, so they are used and not copied. Our skill holds only what is Made's, a basic loop, and what overrides them: the command name, no session options, and permission through Made.
- **Refused commands:** `sandbox`, `mcp` and session management are outside the scope; permission prompts belong to Made's control; `launch --cdp` opens a port without authentication through which any local program can control the application, and only the known arguments and variables that open one are recognised, so that other uses of them stay possible; a trace would keep content that AD-07 forbids to keep; the cursor overlay is outside the scope and outlives its command.
- **Claude Code on macOS:** it has the control too, although it has computer use of its own. The control names Agent Desktop, so that `off` does not seem to speak of Claude Code's own feature, and the skill prefers the agent's own when it is on.
- **Permission on macOS:** granted to Made. In the test macOS held Made responsible also for the background servers of Codex and OpenCode that were started in it, and the grant worked without a restart. Every program in Made's terminals then has it, also while the switch is off; this is accepted and told to the user before they grant it.
- **Permission after an update:** Made's ad-hoc signature changes with each build, so macOS may drop the grant while its list still shows Made as on. Not tested. Made detects the missing grant and explains how to renew it; a Developer ID would be the real remedy and is a separate decision.
- **Codex's sandbox:** it hides the grant, and `agent-desktop` then wrongly reports a missing permission. The helper asks Made first, which the sandbox blocks as well, so the agent gets the message about the sandbox instead.
- **Plugin versions:** the skill reaches installed plugins with the version of the release that brings it; no rule for copies of the same version is added.

## Evidence

Test on 2026-12-27, macOS 27.2.1 arm64, `agent-desktop` 1.4.1, TextEdit, from a Made tab: OpenCode 2.6.7 and Codex 0.180.0 (outside its sandbox) read, typed and read back in separate windows at the same time without error while another application stayed in front. Codex in its default sandbox got `PERM_DENIED` although the permission was granted. Not tested: Windows, Linux, the other three agents, applications other than TextEdit, Codex's approval prompt, and the grant after an update of Made.

## Clarifications

- **Q:** Is Made only a facilitator with a status per conversation?
  **A:** Yes.
- **Q:** Is it available in all sessions?
  **A:** The switch is available in all of them; none is turned on automatically.
- **Q:** Must Made stop an agent from using other installed tools or its own computer use?
  **A:** No, that is outside Made's control.
- **Q:** Use the skill of `agent-desktop` or our own?
  **A:** A short one of ours that sends the agent to theirs.
