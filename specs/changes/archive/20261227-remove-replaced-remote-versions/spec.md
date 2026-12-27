# Change Spec: remove-replaced-remote-versions

`SSH-…` belongs to the domain `ssh-remote-workspaces`.

## ADDED Requirements

### Requirement: Replaced versions leave the server (SSH-18)

When an SSH tab opens, Made MUST remove from the server, in the background, the releases of its server part that are older than the one the tab runs. The tab MUST NOT wait for it, and a failure MUST NOT affect the tab. No separate consent is needed: SSH-06's consent covers these app-owned files, and its rules for a differing set of the same version are unchanged.

A release MUST be kept while a process that the server lets Made see runs a program from it or names it in its arguments or environment, and for 10 minutes after a tab was last opened with it or it was last stored. Made MUST remove only private folders of the connected user that lie directly in its own folder of versions, are no links, and are named by a plain release number lower than its own, and what is left of such a removal that was interrupted. Development builds MUST remove nothing.

When the connection of the `Open workspace` screen to a server ends, the next connection MUST check that its version is stored there and, under SSH-06, store it again if it is gone.

Accepted limits: a use that the server cannot see, such as a tab on another computer that shares the home folder, does not protect a release; and a Made up to 0.8.2 that stays open while its release is removed cannot browse that server from the `Open workspace` screen until it is restarted or the server's entry is edited.

#### Scenario: Update
- Given a server that holds releases 0.8.0 and 0.8.1, unused for more than 10 minutes, and 0.9.0
- When the user opens an SSH tab with Made 0.8.2
- Then 0.8.0 and 0.8.1 are removed, 0.8.2 and 0.9.0 stay, and the tab opens as fast as before

#### Scenario: Release in use
- Given a tab of Made 0.8.1 that is open for more than 10 minutes, or a background Claude Code session that keeps the plugin path of 0.8.1
- When a tab opens on that server with Made 0.8.2
- Then 0.8.1 stays, and it is removed when a tab opens after that use ended

#### Scenario: Release about to start
- Given another computer whose Made 0.8.1 stored its release on the server a minute ago and starts it next
- When a tab opens there with Made 0.8.2
- Then 0.8.1 stays

#### Scenario: Files that are not a replaced release
- Given a link, a folder that others can read, a development build and Made's other data in the folder of versions
- When a tab opens
- Then all of them stay

#### Scenario: Release removed while the app is open
- Given the `Open workspace` screen of an app whose release was removed from the server
- When the connection fails and the user selects the server again
- Then the release is stored again and the folders are listed
