# Change Spec: reap-remote-processes

`SSH-…` belongs to the domain `ssh-remote-workspaces`. In it, "dead process" is one that ended and whose entry its parent has not collected.

## ADDED Requirements

### Requirement: No dead process left on the server (SSH-16)

Closing an SSH tab or a folder browse, in order and with the connection working, MUST leave no process of Made on the server, dead ones included, also where process 1 of the server collects none. This MUST hold when Made quits with such connections open, as far as they end within the time that quitting gives them. Closing a tab or quitting Made MUST NOT wait longer for it than SSH-07 allows. While a Linux tab is open, a process that a program in the tab left without a parent MUST be collected within 30 seconds after it ends; it MUST NOT be ended by this, and closing the tab MUST treat it as before. A write of the user that goes on after the close (SSH-07) MUST NOT be stopped by this requirement.

Accepted limits: a dead process can remain after a connection that was lost, after one that was cancelled before the server answered, and for a program that ends after its tab closed or for a helper such as `git` that was still running at that moment; and the tab's supervisor itself where a write of the user kept it running for more than a few seconds after the close.

#### Scenario: Closing tabs in a container without an init
- Given a container whose process 1 is `sleep`, and an SSH tab with a shell that finished starting
- When the user closes the tab, five times over
- Then no process of Made remains in the container, dead or alive

#### Scenario: Browsing folders
- Given the same container
- When the user opens and closes the folder browser of that server ten times
- Then no process of Made remains

#### Scenario: Quitting
- Given an open folder browse of that container
- When the user quits Made
- Then Made ends in the usual time and the server keeps no process of it

#### Scenario: Orphan of a program in the tab
- Given an SSH tab in that container
- When a command in its shell starts a background process that loses its parent and ends later
- Then its entry is gone within 30 seconds, and the shell and its other processes go on

#### Scenario: Results are not lost
- Given a tab in which git runs often and the terminal's program exits with code 3
- When orphans are being collected at that time
- Then every git result arrives and the tab reports the exit code 3
