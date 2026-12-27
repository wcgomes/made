# Proposal: Remove replaced versions from SSH servers

## Intent
Every release of Made stores its server part in a folder of its own, and none was ever removed. After seven updates one development container held about 106 MB of releases that nothing used.

## Scope
- The releases that Made stored on an SSH server.
- What the `Open workspace` screen does when its release is gone.
- Adds SSH-18 to the domain `ssh-remote-workspaces`.

## Non-goals
- The browser parts of SSH-17, which have rules of their own.
- Old releases on the user's computer.

## Approach
The tab's supervisor removes them when it starts, as it already does with old browser files. It looks at the program, the arguments and the environment of each process to find a release in use.

This spec was recorded after the implementation, at the user's request.

## Decision index
- **On the server, not from the app:** only the server knows which processes run, and SSH-06 allows no general remote delete command.
- **Removed as soon as nothing uses it, with 10 minutes of margin:** the user chose this over keeping a release for 7 days, which would have protected a shared home folder and an open older app. The margin covers a connection that has stored a release and not started it yet.
- **The environment counts:** a background Claude Code session keeps the plugin path of the release that started it.
- **Renamed before it is removed:** another program finds a release whole or not at all.
