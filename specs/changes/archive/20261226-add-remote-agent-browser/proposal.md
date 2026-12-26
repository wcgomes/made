# Proposal: Agent Browser in SSH tabs

## Intent
The Agent Browser exists only in local tabs (AB-01 forbade it for SSH), but agents that work in a development container or on a server need it most: the pages they build run there. The user wants the same panel in SSH tabs, with the server's own Chrome.

## Scope
- The browser panel, its commands and the agents' `made-browser` skill in SSH tabs, on every companion platform.
- Domains `agent-browser` (AB-01 modified, AB-16 added), `ssh-remote-workspaces` (SSH-17) and `release-distribution` (REL-13).

## Non-goals
- Downloading a Chrome to a server, or offering to. Later, if wanted.
- One browser shared by two SSH tabs that show the same conversation.
- Viewing a server's page in the browser of the user's computer, or forwarding ports.
- Windows servers: no companion exists for them.

## Approach
The tab's supervisor on the server owns the tab's browsers: it answers the agents' helper, starts the CLI and ends everything. The panel in Made stays as it is and reaches the browser through a private channel inside the tab's connection instead of files, processes and loopback ports. See `design.md`.

## Decision index
- **Browsers live in the supervisor, not in Made:** they survive a lost connection and the agent goes on without it.
- **One opaque channel in the protocol:** one additive operation carries a small protocol of its own, so that the tab's protocol, its limits and its root changes stay untouched. See design.md, "Channel".
- **A window of 128 KiB per direction:** more would put a whole image ahead of the terminal's output.
- **`agent-browser` is packaged for each companion platform and sent on first use:** downloading it on the server would need network there and a second trust path; staging it always would cost 23 MB on every server that never uses it.
- **Only the server's Chrome:** approved with the plan; Chrome for Testing would add a download, updates and removal on every server.
- **A browser per SSH tab:** each tab has its own supervisor. Sharing would need one more process per server.

## Clarifications
- **Q:** Same pull request for both problems?
  **A:** Yes, one branch and pull request, with a separate spec for each problem (`reap-remote-processes`).
- **Q:** `agent-browser` turns Chrome's sandbox off by itself in Docker, Podman and Kubernetes containers and as root. Refuse, ask, or open?
  **A:** Open: it is how `agent-browser` works, and the container isolates enough.
- **Q:** What if the server has no Chrome?
  **A:** The panel says so; downloading one is left for later.
