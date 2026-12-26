# Proposal: Leave no dead process on SSH servers

## Intent
On a server whose process 1 does not collect ended processes, common in containers started without an init, every SSH tab and every folder browse of Made left dead entries (zombies) in the process table until the server restarted. One development container held more than 7000, of which 87 were Made's own and most of the rest came from programs that agents run in terminals.

## Scope
- Made's own processes on the server: the connection frontend and the tab's supervisor.
- Processes that programs in a tab leave without a parent while the tab is open.
- Adds SSH-16 to the domain `ssh-remote-workspaces`.

## Non-goals
- Processes that already are zombies, and those that other programs, such as an editor's server, leave.
- Changing the container's configuration. Starting it with an init (`"init": true` in `devcontainer.json`) remains the complete fix.

## Approach
A parent waits for each process that Made starts: the SSH process is let go instead of killed when a connection ends in order, so that the server's own SSH daemon collects the frontend, and the frontend waits for the supervisor it started. On Linux the supervisor also becomes the parent of processes orphaned below it and collects them when they end.

## Decision index
- **Let SSH end by itself, bounded:** after a confirmed end the client closes its input and waits up to 10 s in the background, 1 s in total when Made quits. Killing `ssh` at once is what orphaned the frontend.
- **A connection cancelled before its first output is still killed:** a queued start request could otherwise begin a tab that nobody sees.
- **Collect orphans only after a delay:** the supervisor's own children are waited for by the code that started them. Only one that stays dead for some seconds is taken for an orphan, so that no one loses a result.
