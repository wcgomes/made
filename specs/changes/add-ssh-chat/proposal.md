# Proposal: Chat in SSH Tabs

## Intent

Give an agent tab on an SSH server the same chat that a local agent tab has, with the agent, its sign-in and its files on the server.

## Scope

`chat-view` and `ssh-remote-workspaces`: agent tabs opened on a server with Antigravity, Claude Code, Codex, Grok Build or OpenCode get both modes and the switch, under the same rules as local ones.

## Non-goals

- Chat for SSH shell tabs or for an agent typed in a remote shell.
- Agent Desktop on a server.
- Installing or signing in an agent on the server, or giving it anything of the user's local sign-in.
- Older companions: they keep the terminal and say why there is no chat.

## Approach

The chat's connections (`made-chat`) run unchanged on the server, inside the tab's supervisor, which already outlives the SSH connection. Their events and actions travel through a second private channel in the tab's existing connection, built like the one of the browser panel. Details: [design.md](design.md).

## Decision index

- **On the server, not from here:** running each agent's protocol over SSH from this side would need its processes, stored files, sockets and loopback ports forwarded one by one, and would end the answer with every lost connection.
- **In the supervisor:** it lives 24 hours without a client, so an answer survives a lost connection as a terminal does.
- **Exactly-once events:** the supervisor numbers events and keeps those that this side has not confirmed. After a reconnect it sends only these. When more waits than it may keep, this side opens the conversation anew, without ending the agent's work.
- **One session per tab:** the switch replaces the child of the tab's pseudo-terminal in the running supervisor. A second SSH session would cost seconds and could ask for a password.
- **Trust per server:** a folder trusted here says nothing about the same path elsewhere.
