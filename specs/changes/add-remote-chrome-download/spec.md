# Change Spec: add-remote-chrome-download

`AB-…` belongs to the domain `agent-browser`.

## MODIFIED Requirements

### Requirement: Browser in SSH tabs (AB-16)

A tab of an SSH server MUST offer the browser as a local tab does, running on that server, so that `localhost` in it is the server. AB-01 to AB-15 hold for it, with the differences below; "Made" there is, for commands on the server, the part of Made that runs with the tab, and "a local Made tab" in messages to agents becomes a tab of Made.

**Connection.** Images, input and commands MUST travel only inside the tab's SSH connection: no port is forwarded or opened to the network. They MUST NOT hold up the terminal: with a page that changes all the time, typed text MUST still appear within 250 ms more than without it on a connection with 50 ms round trip and 20 Mbit/s. A hidden panel MUST cause no image traffic.

**Page tools.** A page MUST NOT be offered to the browser of the user's own computer (AB-07), where `localhost` would be another one. The image and text of `Add to message` (AB-14) MUST be sent to the server under the rules of a pasted image (SSH-05), and the message MUST name the file there; when that fails the marks MUST stay and the panel MUST say so.

**First use.** The browser command `agent-browser` of the server's platform comes with Made's desktop package; Made and the server MUST NOT download it. On the first use on a server that lacks it, or that has no Chrome, by the agent or the user, the panel MUST ask once for all that is missing: it names the server, what is sent there with its size and that it is kept for later, and offers `Send to server`, or, when a Chrome has to be downloaded too, `Accept and download`; AB-04 governs when the panel appears and how long an agent's command waits. While it is sent or Chrome is downloaded the panel MUST show progress. A file that did not arrive whole MUST NOT be run, and a failure MUST show its reason and allow another try. It MUST be stored in the user's private data folder on the server, once for every tab; storing one MUST remove other versions that no tab used for a week. The question MUST NOT come again on that server for the same version while the file is there.

**Chrome.** The Chrome or Chromium installed on the server MUST be used when there is one, looked for as AB-04 looks for an installed Chrome on that platform, without a question about a download. Otherwise a Chrome for Testing that is where `agent-browser` keeps its own MUST be used, and without that the panel MUST offer to download one there. Either runs as a separate instance with a temporary profile. The server itself downloads it, from Google, into the user's home folder, without administrator rights, and only after the user agreed for that server: the question MUST state what AB-04 requires and that it is downloaded to the server. A failed or stalled download MUST show its reason and allow another try. A download MUST go on when the connection is lost; closing the tab MUST stop the one it began and remove what is incomplete. Several tabs of a server MUST NOT download at the same time, and one that waited MUST use what the other one downloaded. Updates and the removal of old versions follow AB-05, on the server; About does not list or uninstall what is on servers (accepted limit), and an installed Chrome found later is used from the next browser on. On a server whose system cannot run `agent-browser` and Google's Chrome, such as Alpine Linux, nothing MUST be offered, sent or downloaded, and the panel and the agent's command MUST say why. When Chrome does not start because a system library is missing, the panel MUST name it and offer to copy the command that installs what is missing, for the user to run on the server; Made MUST NOT run it. The other offers of AB-06 do not apply. Made MUST NOT turn Chrome's sandbox off; `agent-browser` itself runs Chrome without it as root and in Docker, Podman, Kubernetes and LXC containers, where the container is the isolation, and this is accepted and MUST be stated in `wiki/security.md`. Commands of an agent that need no browser run as `agent-browser` runs them, before `agent-browser` is stored they fail with the advice to run a command that uses the browser first, so that the user is asked.

**Lifetime.** A lost connection MUST NOT end the browser, and the agent's commands MUST keep working meanwhile, except those that need an answer of the user, which MUST fail at once with the advice to try again when Made is connected. When the tab is connected again, its panel MUST show the browser as it is then. Closing the tab MUST end its browsers and discard their profiles as AB-03 says, on the server, and MUST leave no process of them, dead ones included, where SSH-16 holds. Quitting Made, which closes its SSH tabs, does the same. Otherwise a browser ends after 10 minutes without use (AB-02) or with the tab on the server (SSH-07). Quitting it from the panel works as locally.

**Conversations.** A browser belongs to one SSH tab: a conversation shown in two SSH tabs of a server has its browser in the tab where it was first used, and the other tab does not show it (difference to AB-01). When the time of an Enter has to tell the tab (AB-11), only Enters of that tab are known: another tab of the server with an Enter within the same three seconds MAY be given the conversation (accepted limit).

**Older parts.** With a companion on the server that does not support the browser, because the user declined its update or the tab was started by an earlier Made, the tab MUST work as before and show no browser control. The same holds when the desktop package lacks the command for the server's platform.

**Privacy.** AB-12 holds on the server too. `wiki/security.md` MUST list as accepted that other users of the server could connect to the loopback ports of a running browser.

#### Scenario: Agent opens a page on the server
- Given an SSH tab to a development container with Chromium and a web server on port 3000 of the container, and `agent-browser` already sent
- When the user asks the agent to open `localhost:3000`
- Then the page appears in the tab's panel, a click of the user on it takes effect, and the agent reads what changed

#### Scenario: First use asks before sending
- Given a server without `agent-browser` and a hidden panel
- When the agent opens a page
- Then the panel appears beside the terminal and asks, nothing was sent, and after `Send to server` the panel shows progress and the same command completes

#### Scenario: Second tab does not ask
- Given a server to which it was sent once
- When a new tab of that server opens a page
- Then the page opens without a question

#### Scenario: No Chrome on the server
- Given a server without `agent-browser` and without a Chrome or Chromium, and a hidden panel
- When the agent opens a page
- Then the panel asks once for both, nothing was sent or downloaded, and after `Accept and download` it shows the progress of each and the same command completes in the downloaded Chrome

#### Scenario: Installed Chrome wins
- Given a server with a Chromium and a downloaded Chrome for Testing
- When a page is opened
- Then the Chromium runs it and nothing is downloaded or updated

#### Scenario: Server without network
- Given a server that cannot reach Google
- When the user accepts the download
- Then the panel shows the reason and offers to try again, and the terminal is not affected

#### Scenario: Missing libraries on the server
- Given a development container without the libraries that Chrome needs
- When a page is opened in the downloaded Chrome
- Then the panel names a missing library and offers `Copy install command`, and after the user ran that command on the server the page opens

#### Scenario: Server that cannot run it
- Given an Alpine Linux server
- When the agent or the user opens a page
- Then the panel and the command say that this server's Linux cannot run the browser, and nothing is sent or downloaded

#### Scenario: Closing during a download
- Given a tab whose download runs
- When the user closes the tab
- Then the installer ends, no process or incomplete version of it stays, and another tab that waits downloads it itself

#### Scenario: Lost connection
- Given a tab whose agent uses a page with a filled field
- When the connection is lost, the agent runs another command, and the tab connects again
- Then the command worked, and the panel shows the page with the field still filled

#### Scenario: Nothing left after closing
- Given a container whose process 1 collects no ended process, and a tab with a page open
- When the user closes the tab
- Then within 10 seconds no process of the browser remains, dead or alive, its profile folder is gone, and other tabs' browsers run on

#### Scenario: Terminal beside a moving page
- Given a page with an animation on screen in the split panel
- When the user types in the terminal
- Then the text appears within 250 ms more than with the panel hidden, over a connection with 50 ms round trip and 20 Mbit/s

#### Scenario: Comment on a page
- Given a page of an SSH tab with a mark
- When the user adds it to the message
- Then the agent's message field names an image file on the server that shows the mark

#### Scenario: Subagent
- Given an OpenCode or Grok Build conversation in an SSH tab with a page open
- When a subagent of it runs a browser command
- Then it acts on that page

#### Scenario: Two tabs of one server
- Given two SSH tabs of one server with different conversations
- When each agent opens a page and sets a cookie
- Then each panel shows only its own page, and neither sees the other's cookie

#### Scenario: Declined companion update
- Given a server whose companion is older because the user declined its update
- When an SSH tab is opened with it
- Then the terminal and its agent work and no browser control is shown

#### Scenario: Interrupted sending
- Given the browser command is being sent
- When the connection is lost
- Then nothing incomplete is run, and the next use asks again
