# Design: add-remote-agent-browser

## Flow
1. Agent runs `made-browser open …` on the server. The helper reads `<data_dir>/browser/instances/`, where each supervisor publishes itself like a running Made, and asks for claims.
2. The supervisor's browser host answers from what it knows: a browser of the conversation, a conversation that the tab shows (Made tells it), or a command below the tab's supervisor while no conversation is known. Before that it maps a subagent to its conversation by the agent's own records (OpenCode, Grok Build), and finds a new Codex conversation by the time of an Enter, all with the server's clock and files.
3. If the CLI is not stored yet, the host tells Made, which shows the question; the command waits. After consent Made sends the file over the channel.
4. The host answers `Run` with the CLI's path and the variables of that browser's folder, and the helper becomes the CLI.
5. The host reports the browser to Made. While the panel is on screen Made opens a connection through the channel to the browser's image stream, exactly the WebSocket that a local tab opens on a loopback port.

## Channel
`Operation::BrowserLink { credit, data }`, in both directions, under the attachment's request id from the server and an internal id from the client; it has no reply. `data` is a piece of a byte stream; `credit` returns the number of bytes the receiver took. A side never has more than 128 KiB unreturned. The stream ends with the attachment, and the next one starts anew with `Hello`.

The byte stream carries messages: `u32` length, then JSON header, `\0`, then raw bytes. To the server: `Hello` (pixel density, hash of the CLI that Made has, the conversations shown, the agent that names none yet), `Show`, `Nameless`, `Create`, `End`, `Run`, `Connect`, `Data`, `Close`, `Store`/`StorePart`. To Made: `State` (is the CLI stored, is there a Chrome, does a command wait, every browser with its conversation, process and count of commands), `Ran`, `Connected`, `Data`, `Close`, `Stored`. A message is at most 8 MiB. A malformed one ends the channel, never the tab. The server's pieces go in the data lane behind terminal output that is ready, at most two streamed frames at a time.

When the tab ends, the supervisor first ends every browser, then collects dead children, within the 8 s that its frontend waits.

`Connect` names a browser and one of two doors, the image stream or Chrome's debugging port. The host finds the port in the browser's own files; Made cannot name a port or address.

## Boundaries
- `made-platform`: what a browser is on disk (`browser_folder`: files, variables of the CLI, ending and discarding), helper, endpoint, orphans. Used by both sides.
- `made-remote::browser_link`: messages, framing, window. Used by both sides.
- `made-remote::browser_host`: the browsers of one tab on the server.
- `made-app::browser`: `Launcher` is either local or remote; the watcher, tasks and pages use it and not files or sockets. A remote tab has a pool of its own with one tab.

## Security
- The channel exists only inside an authenticated attachment. What it can do on the server is less than the tab's terminal can.
- The host runs one program, the stored CLI, with arguments from Made; the CLI file is verified by size and SHA-256, which Made sends with it, before it becomes executable, and is written to a private folder under a temporary name.
- Content of pages passes through the channel only while the panel is on screen or for an answer the panel asked for; neither side logs it.
- `--disable-dev-shm-usage` is added on servers, because containers have a `/dev/shm` of 64 MB. Made passes nothing that turns the sandbox off, but the CLI does so itself as root and in containers it recognizes (`/.dockerenv`, `/run/.containerenv`, cgroup names).
