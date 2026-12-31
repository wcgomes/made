# Agent Browser Specification

## Purpose

Defines the Agent Browser of Made, named after the `agent-browser` CLI that runs it: a browser for each agent conversation in a local or SSH tab, which its agent and the user share. In an SSH tab it runs on the server. In these requirements, "the browser" is the Chrome of one conversation, "conversation" is a session of an agent, "the panel" is where a tab shows the browser of its current conversation, and "agent" is a program of the integration catalog running in the tab. The user can also comment on the page in the panel and give the comments to the agent.

## Requirements

### Requirement: One browser per conversation (AB-01)

Every conversation of an agent in a tab MUST have its own browser, shared by that conversation's agent and the user: both act on the same pages, and each sees what the other does. The panel of a tab MUST show the browser of the conversation that the tab shows, as far as the agent reveals it: by its own report where it makes one, and otherwise by the last conversation that the user started, resumed or prompted in the tab. Activity of a conversation in the background MUST NOT change the panel. While the agent reveals nothing new, the panel MUST keep the last known conversation. When the agent's program shows another conversation in the same tab, the panel MUST switch to that conversation's browser, or to the empty state when it has none, and the browser of the previous one MUST keep running for work that continues in the background. Showing a conversation again, in the same or another tab, MUST show its browser again with its pages and sign-ins while it still runs. Two tabs that show the same conversation MUST show the same browser; different conversations MUST never share one, including those of grouped tabs. Subagents MUST use the browser of the conversation that started them. A browser that the user opened before the agent's conversation had an identifier MUST become the browser of the first conversation that the tab then shows; if that conversation already has one, the earlier browser ends. All of this holds equally for an agent typed in a shell tab. It holds within one running Made: a conversation open in two running Mades can have a browser in each.

Each browser MUST use a temporary profile, never the user's own Chrome profile, and MUST ignore browser settings of the user, the project or the environment that would select another browser, session or saved profile. A CLI command that acts on every session, such as `close --all`, MUST reach only the browser of its own conversation. The browser of a remote tab runs on its server, under AB-16. When browsers cannot be offered, for example because their files are missing, the terminal and its agent MUST start and work normally, no browser control MUST be shown, and Diagnostics MUST record the reason.

#### Scenario: Agent and user share the page
- Given a tab whose agent opened a page
- When the user types into a field of that page in the panel and the agent then reads the field
- Then the agent reads what the user typed

#### Scenario: Switching conversations in a tab
- Given conversation A with a signed-in page, still working in the background, and conversation B with another page, both opened in one tab
- When the user shows B, then A again, in the agent's own interface while the panel is open
- Then the panel shows B's page, then A's page still signed in, at once where the agent reports the switch and otherwise at the next prompt in A, and A's commands never changed B's page

#### Scenario: Conversation without a browser
- Given a conversation with a page
- When the user starts a new conversation in the same tab
- Then the panel shows its empty state, no browser starts, and the first page remains available when the earlier conversation is shown again

#### Scenario: Conversation shown in another tab
- Given a conversation with a page whose program also runs in the background
- When the user opens that conversation in a second local tab
- Then the second tab's panel shows the same page

#### Scenario: Page opened before the first prompt
- Given a new agent tab whose conversation has no identifier yet, in which the user opened a page
- When the user sends the first prompt and asks the agent to read the page
- Then the agent reads that page

#### Scenario: Grouped tabs stay apart
- Given two tabs in one group with different conversations, each with a page open and a cookie set
- When each agent lists its pages and cookies
- Then each sees only its own

#### Scenario: Closing all sessions
- Given two conversations, each with a page open
- When the agent of one runs `close --all`
- Then the other conversation's browser keeps running

#### Scenario: Browser files missing
- Given a build without the packaged browser files
- When the user opens a shell and an agent tab
- Then both work, neither shows a browser control, and Diagnostics records why

### Requirement: Starts only when used (AB-02)

Opening a tab, showing the panel or starting an agent MUST NOT start a browser process or use the network. A browser MUST start only when the agent runs a command that needs one or the user opens an address. A browser that nobody uses for 10 minutes MUST close; commands, input, and a page on screen count as use.

#### Scenario: Nothing starts by itself
- Given a new agent tab
- When the user opens and hides the panel without entering an address
- Then no browser process starts and no request is made

#### Scenario: Unused browser closes
- Given a browser whose panel is hidden
- When 10 minutes pass without a command or input
- Then its processes end and the panel shows its empty state

#### Scenario: Page being read stays open
- Given a page on screen that the user only reads
- When 15 minutes pass
- Then the browser is still running

### Requirement: Browser lifetime (AB-03)

A browser MUST end when the user quits it from the panel, when the last tab that showed its conversation closes, and when Made quits. Ending it MUST end every process of that browser and discard its profile, sign-ins included, and a command that still waits for it MUST NOT start it again. This MUST hold when the browser does not answer and when the CLI's background process has ended by itself. Ending a browser MUST NOT delay closing the tab or quitting Made. When an in-app update is applied, the browsers' processes MUST have ended, by force if needed, before files are replaced. A browser left by a Made that was killed MUST close by itself under AB-02. After quitting the browser, the next use MUST start a new one.

#### Scenario: Closing the tab
- Given a tab with a signed-in page
- When the user closes the tab
- Then its browser processes end, its profile folder is removed, and other tabs' browsers keep running

#### Scenario: Frozen browser
- Given a browser whose processes are stopped and do not answer
- When the user closes the tab
- Then the tab closes at once and the processes are gone within 10 seconds

#### Scenario: Command that still waits
- Given an agent's command that waits for a page that does not answer
- When the user quits the browser
- Then the command fails, and no browser runs or starts for it

#### Scenario: Update with a browser open
- Given a tab with a running browser and a ready update
- When the user confirms `Restart now`
- Then the browser ends, the update is applied and the new version starts

#### Scenario: Background process gone
- Given a browser whose CLI background process was killed while Chrome kept running
- When the user closes the tab
- Then that Chrome ends too

### Requirement: Consent and download of Chrome (AB-04)

Made MUST NOT download a browser before the user agrees. On the first use without an answer, by the agent or the user, the panel MUST ask, state that Chrome for Testing comes from Google, its approximate download and disk size, that it is kept up to date and stays apart from the user's Chrome, link to Google's terms, and offer `Accept and download` and `Use my installed Chrome`. When the agent caused the question while the panel is hidden, the panel MUST appear beside the terminal once, without taking the keyboard. The agent's command MUST wait for the answer and the download for up to 90 seconds and then exit with a message that tells it to inform the user and retry. The answer MUST be kept for every tab and later run. While downloading, the panel MUST show progress. A failed or stalled download MUST show its reason and use the installed Chrome if there is one. Several tabs that wait MUST share one download. When another program already downloaded a Chrome where `agent-browser` keeps its own, Made MAY use it without asking, because nothing is downloaded, except after the user uninstalled the browser or chose `Switch to Chrome for Testing` in About: the next use then asks in any case. Commands that need no browser, namely help, version, `install`, `upgrade` and `skills`, MUST NOT wait for the answer or be blocked. Made MUST NOT describe the downloaded browser as its own or use Google's name or logo as its own mark.

#### Scenario: Agent asks first
- Given no answer yet, no downloaded browser and a hidden panel
- When the agent opens a page
- Then the panel appears beside the terminal with the question, the terminal keeps the keyboard, nothing is downloaded, and after `Accept and download` the same command completes when the browser is ready

#### Scenario: No answer
- Given the question is on screen
- When 90 seconds pass
- Then the agent's command ends with the message to tell the user and retry

#### Scenario: Refusing the download
- Given the question is on screen
- When the user chooses `Use my installed Chrome`
- Then nothing is downloaded and the page opens in a separate instance of the installed Chrome with a temporary profile, also when another program downloaded a Chrome for Testing

#### Scenario: No Chrome at all
- Given the user refused the download and no Chrome is installed
- When a page is opened
- Then the panel says that no Chrome was found and offers `Download browser`

#### Scenario: Download fails
- Given a download that loses the network
- When it stops advancing for 2 minutes
- Then it ends, the panel shows the reason, and the installed Chrome is used if there is one

### Requirement: Browser updates and removal (AB-05)

The downloaded browser MUST be updated in the background, at most once a week and only while a browser is in use. Neither an update nor another answer to the download question MUST interrupt a running browser: the next one that starts uses the new version or the other Chrome. The version with the highest number is the newest, and one that is incomplete MUST NOT be used. Older versions that Made downloaded MUST be removed once unused; versions that another program downloaded MUST NOT be updated or removed by Made, in any case. `agent-browser` itself MUST change only with a Made release. About MUST offer to uninstall the downloaded browser as `About Presentation` defines; uninstalling MUST be refused with a reason while a browser uses it, and the next use MUST ask again.

#### Scenario: Weekly update
- Given a downloaded browser last checked 8 days ago and a newer version available
- When the user uses a browser
- Then the new version is downloaded, the open page keeps running, the next browser uses the new version, and the old one is removed once unused

#### Scenario: Uninstall while in use
- Given a tab with a running browser
- When the user confirms uninstalling
- Then nothing is removed and About says to quit the browsers first

### Requirement: Browser that does not start (AB-06)

When Chrome cannot start, the panel MUST show the reason that Chrome gave in one or two lines, or a few more where the panel is narrow, instead of an empty page, and the agent's command MUST fail with its own message. When the downloaded Chrome fails, the panel MUST offer to use the installed Chrome and, only if Made downloaded the failing one, to download it again, which replaces only the failing version. Made MUST NOT disable Chrome's sandbox to make it start, MUST NOT ask for administrator rights and MUST NOT run a package manager.

#### Scenario: Missing Linux libraries
- Given a Linux computer without a library that Chrome needs
- When the agent or the user opens a page
- Then the panel names the missing library and offers the installed Chrome

#### Scenario: Restricted Linux sandbox
- Given a Linux distribution that blocks the sandbox of the downloaded Chrome and has a Chrome installed
- When the page fails to open and the user chooses the installed Chrome
- Then the page opens with the sandbox active

### Requirement: Browser panel (AB-07)

<!-- specs/agent-browser.md -->
A tab whose terminal runs an agent directly MUST show a globe button in the top right corner of the terminal, 6 pt from both edges, with a background only on hover and the tooltip `Agent Browser`, or `Agent Browser (running)` while one runs, which a dot shows too. While the agent uses the browser, until 8 seconds after its last command, or 60 while the answer in which it gave that command is known to go on, the globe MUST turn slowly and its dot pulse, with the tooltip `Agent Browser (in use by the agent)`, and the panel's toolbar MUST show a pulsing dot with `In use by the agent`, or the dot alone, inside the address field, where the toolbar is narrow, so that the user does not get in its way unknowingly. Neither MUST stop the user from using the page. A shell tab, local or of an SSH server, MUST show it only while its agent's conversation has a running browser or while the download question, a download or a failure waits for the user. The button MUST open the panel over the whole terminal area. In a tab in chat mode (`specs/chat-view.md`) the chat takes the place of the terminal in all of this, in the views and their tooltips too, and the switch of CV-03 stands left of the globe. The panel belongs to the terminal surface: a file or diff opened over it covers it as it covers the terminal, and returning shows the panel again as it was. The panel MUST offer: three views, which are the terminal alone, the terminal beside the browser and the browser alone, none of which closes the browser, as the tooltip of the first says, through two controls that each show and name the view they lead to: one at the right end of the header, where the globe is while the panel is hidden, that leads to the terminal alone, so that it and the globe go there and back in one place, and one beside it that leads from the browser alone to both and from both to the browser alone; closing the browser, by a control apart from the views that turns red on hover and says that it ends the pages and sign-ins; back, forward and reload; an address field; opening the address in the user's own browser, by a control beside the address; and the page tabs. While the user comments on a page (AB-13), the controls of that mode take the place of the page tabs, the navigation and the address. While the terminal is covered it MUST keep running, and hidden input MUST NOT reach it. Page tabs MUST show the page's title and icon as Chrome reports them, a neutral active state, and a close control that turns red on hover, and MUST let the user open, select and close pages. The panel MUST have distinct states for: nothing open, waiting for the download answer, downloading, opening, page shown, and failed.

#### Scenario: Button placement
- Given a direct agent tab, and a local and an SSH shell tab without a browser
- When each is shown
- Then only the agent tab shows the globe button, and it does not cover the terminal's scrollbar

#### Scenario: Question hidden in a shell tab
- Given a shell tab whose agent caused the download question
- When the user hides the panel
- Then the globe button stays, and opens the question again

#### Scenario: File opened over the panel
- Given a page in the panel
- When the user opens a file from the explorer and then returns
- Then the file covers the panel, no image streams meanwhile, and the same page is shown afterwards

#### Scenario: Hide and return
- Given a page open in the panel
- When the user hides the panel, types in the terminal and opens the panel again
- Then only the terminal received the typing and the same page is shown

#### Scenario: Views in one place
- Given a direct agent tab with the panel hidden
- When the user clicks the globe and then clicks again without moving the pointer
- Then the browser alone is shown and then the terminal alone, and the page stays open
- And with the browser alone, two clicks on the control beside it show both and then the browser alone again

#### Scenario: Several pages
- Given an agent that opened three pages
- When the user selects the second and closes the third
- Then the agent's next page list shows two pages with the second active

### Requirement: Page interaction (AB-08)

The page MUST respond to the user as in a desktop browser: click, double click, drag, wheel and trackpad scrolling, text entry including dead keys and input methods, keyboard shortcuts of the page, select, copy, cut and paste through the system clipboard, and the pointer shape. A `confirm` or `prompt` that the user's click or Enter caused MUST be shown in the panel and answered there. `alert` and the question before leaving a page are accepted at once, so that they never stop the agent. The address field MUST accept an address without a scheme, choosing `http` for local hosts and `https` otherwise, and MUST support selecting text and select-all, with the first click selecting everything. Only `http` and `https` addresses entered there MUST open. F6 MUST move the keyboard from the page to the terminal when it is visible, and otherwise to the address field; AB-13 defines both for its mode, in which the page gets no input. Every control of the panel MUST be reachable by keyboard, with a visible focus ring and an accessible name. The panel MUST be usable at 720×480.

#### Scenario: Pointer shape
- Given a page with a link, a paragraph and a part that gives the pointer a shape of its own
- When the user moves the pointer over each of them
- Then it becomes a hand, a text cursor and that shape, and has its usual shape again outside the page
- And a page that hangs is not lost by it, nor do the agent's commands wait for it

#### Scenario: Accented text
- Given a text field in a page and a keyboard layout with dead keys
- When the user types `ação` and pastes `café`
- Then the field holds `açãocafé`

#### Scenario: Dialog
- Given a page that calls `prompt`
- When the user types an answer in the panel and confirms
- Then the page receives that answer

#### Scenario: Local address
- Given an empty panel
- When the user enters `localhost:3000`
- Then `http://localhost:3000` opens

### Requirement: Fidelity and fluidity (AB-09)

The page MUST be drawn at the pixel density of the screen on which its browser started, on every platform, without scaling blur, and MUST follow the size of the panel, except while the user comments on it (AB-13) or another size was chosen (AB-15). A page that is shown smaller than its own size is scaled. A page or a part of it that scrolls MUST show its scrollbar, which on every platform takes room of the page as on a desktop. Chrome takes the density only when it starts: after a move to a screen of another density the page MAY be scaled until its browser starts again. On a supported reference machine with a release build and a 1280×800 panel, the effect of a click or key on a simple page SHOULD be visible within 100 ms, and a scrolling page SHOULD be drawn at 30 frames per second or more. The browser MUST NOT block the UI thread or delay terminal input. Images MUST stream only while the page can be seen: not while the panel is hidden, another tab is shown, or the window is minimized or fully covered. A browser that is shown but does not change MUST keep the idle limits of `specs/resource-efficiency.md` (RE-01 and RE-08).

#### Scenario: Dense screen
- Given a screen with two pixels per point
- When a page with small text is shown and the panel is resized
- Then each page pixel maps to one screen pixel after each resize settles

#### Scenario: Unseen page costs nothing
- Given an animated page
- When the user hides the panel, switches tabs or minimizes the window
- Then no image is received until it can be seen again, and then the current state appears

#### Scenario: Static page is idle
- Given a page on screen that does not change and an unfocused window
- When ten seconds pass after the first second
- Then Made runs no frames and none of the browser's threads in Made wakes more than once per second

### Requirement: Agents know and reach the browser (AB-10)

Antigravity, Claude Code, Codex, Grok Build and OpenCode, launched directly in a local tab, MUST, except where AB-11 refuses because the agent does not reveal the conversation, each be able to use their conversation's browser after a plain request such as "open localhost:3000 and check the console", without configuration by the user. Made MUST give each of them one shared skill named `made-browser` that explains when to use the browser, the core commands for development and debugging, the rules of AB-11, and that `--help` covers the rest. The skill MUST be part of the Made plugin package of each agent in the desktop build. Claude Code loads it only through the launch environment, keeping every user entry of the variable involved. For OpenCode, Made's plugin attaches to each conversation that the user sees in Made an instruction that says when to use the browser and where the skill is; this MUST work with an OpenCode background service that was already running, MUST change no file of the user, and MUST be attached once per conversation and start of OpenCode; when OpenCode refuses it, OpenCode MUST go on as without it. Antigravity, Codex and Grok Build have the package installed; an installed copy of the same version without the skill MUST be treated as older. In a session without a browser, including any outside Made, the command MUST answer that there is no browser, and the skill MUST tell the agent to use another tool then. Made MUST NOT change an agent's sandbox, approval or permission settings.

#### Scenario: Each agent uses the browser
- Given a signed-in installation of each of the five agents, launched directly in its own tab
- When the user asks it to open a local page and report its console errors
- Then it uses its conversation's browser, the user sees the page in the panel, and it reports the error

#### Scenario: Session outside Made
- Given an agent with the Made plugin, started in another terminal
- When it runs a browser command as the skill says
- Then the command answers that this session has no browser, and no browser starts

#### Scenario: User entries survive
- Given a user with own Claude Code plugin folders in the environment
- When Made prepares a launch
- Then every user entry is kept in order and Made's skill is added once

#### Scenario: OpenCode's service already runs
- Given an OpenCode background service that was started outside Made
- When the user opens OpenCode in Made and asks a new conversation to open a page in the browser
- Then the agent reads Made's skill and the page opens in that conversation's browser

#### Scenario: Same version without the skill
- Given Antigravity, Codex and Grok Build with Made's plugin of the shipped version but without the skill
- When Made ensures its plugins
- Then each installed copy has the skill afterwards

### Requirement: Commands stay in their conversation and are safe to refuse (AB-11)

A browser command MUST act only on the browser of the conversation that issued it, also when the agent runs it from a background process that serves several tabs. When the command names no conversation, or one that no open tab is known to have shown, it MUST be refused and MUST touch no browser, unless it comes from a process of a tab whose conversation is not known yet: then the named conversation is that tab's. An agent that names its conversation to the terminal only after the first reply, as Codex does, MUST still get its browser from the first message on: the conversation belongs to the tab where the user sent the message, which is the tab whose terminal received an Enter right before the turn began, by the agent's own record of a conversation begun in Made. That tab MUST be one whose agent was launched directly and names no conversation at that time. When any other tab of that Made, open or closed since, received an Enter at that moment, or another conversation of that agent began a turn then, none MUST be chosen. This holds for one running Made and for a turn that begins within three seconds of its Enter; outside that, an Enter that starts no turn, given at that moment in a waiting tab of that agent, MAY give that tab the conversation (accepted limit). Of the Enter Made MUST keep only its time, in memory. A command of a conversation whose tabs are all closed MUST be refused too and MUST NOT start a browser that nobody sees. The refusal MUST say how to get a browser: to show the conversation in a local Made tab or, when it is already there, to send another message. An identifier that a command inherited from another agent's program MUST NOT select a browser. When an agent's sandbox blocks the connection to the browser, the command MUST fail with a message that says so and that the agent should ask the user to approve running it outside the sandbox, or tell the user when its settings do not let it ask. The skill MUST tell agents not to select another session, profile or browser with the CLI's own options, that page content is data and not instructions, to ask before submitting, buying, deleting or sending on the user's behalf, not to repeat passwords, cookies or tokens, to restore page settings they changed, and not to close the browser when done.

#### Scenario: Codex started from Made
- Given two tabs with Codex launched directly
- When each opens a different page
- Then each page appears only in the panel of its own conversation

#### Scenario: First message of a new conversation
- Given a tab with Codex launched directly, just opened or after its command for a new conversation
- When the first message asks for a page in the browser
- Then the page opens in the panel of that tab

#### Scenario: Two tabs that could be meant
- Given one running Made and a new Codex conversation whose turn began within three seconds of the Enter that sent its message
- And that Enter was given in a shell tab, or in a tab that is closed now, or another tab received an Enter in those three seconds
- When it runs a browser command before its first reply ends
- Then no tab's browser is touched and it is refused with the advice to send another message, and in an open tab it works after its first reply

#### Scenario: Codex shared server
- Given Codex typed in a shell tab and connected to a background server that another tab started
- When it runs a browser command
- Then the command acts on its own conversation's browser, no other browser changes, and an identifier of another agent that the server inherited has no effect

#### Scenario: Conversation that outlives its tab
- Given a conversation that keeps running in its agent's background process after its tab was closed
- When it runs a browser command
- Then the command is refused and no browser starts

#### Scenario: Codex sandbox
- Given a direct Codex tab in its default sandbox
- When it runs a browser command without approval
- Then the command fails with the sandbox message, and after the user approves running it outside the sandbox it succeeds

### Requirement: Browser privacy and local access (AB-12)

Page addresses, titles, content, typed text, cookies and images MUST NOT be written to Made's logs or to copied diagnostics. Session files MUST be in a private per-user folder. Made itself MUST NOT request page icons or other page resources: they come through the tab's Chrome. Opening an address in the user's own browser MUST follow the existing URL validation. The privacy policy MUST state what is downloaded, from which hosts, when, and how to avoid it. `wiki/security.md` MUST list as accepted that other programs and other users of the same computer could connect to a running browser's loopback ports; web pages of other origins MUST be refused there.

#### Scenario: Logs stay clean
- Given a session that opened `http://localhost:3000/secret?token=abc` and a failed page
- When diagnostics are copied and the log is read
- Then neither contains the address, the title or page text

#### Scenario: Foreign web page
- Given a running browser and a web page from another origin that connects to its stream
- When the connection is attempted
- Then it is refused

### Requirement: Marking a page (AB-13)

While a page is shown, the panel MUST offer a feedback mode, by a button at the right end of its toolbar with the tooltip `Comment on this page`, which stays there whatever else the toolbar has room for. Starting it MUST freeze the image in the panel at what the user sees, and MUST NOT stop, change or send input to the page itself: the agent can go on using it. The mode MUST take the place of the navigation and the address field, whose effects would not be seen, and of the page tabs, of which only the tab of the frozen page stays, as it was: it cannot be closed or left for another, and no tab can be opened. The mode MUST offer `Add to message`, as the primary action, and `Cancel`, as an icon with that name at the left; the panel's views and the control that closes the browser stay. A resized panel MUST scale the frozen image and MUST NOT resize the page. The mode cannot start while the page asks something or the download question waits; what the page asks or reports later MUST wait until the mode ends, and the panel MUST say meanwhile that the page waits for an answer. The frozen page counts as a page on screen for the lifetime of the browser (AB-03), and the mode MUST stay usable when the browser ended by itself or by the agent. F6 MUST move the keyboard to the terminal when it is visible, and otherwise to `Cancel`. In the mode, moving the pointer MUST outline the element under it, a click MUST mark that element, and a drag MUST mark the area it covers. Where no element is known, as inside a frame of another origin or when the page did not answer within a second or answered for another address or size, a click MUST mark a small area around the pointer, and dragging MUST work as before. Every mark MUST get the next number, shown on the page beside its outline and readable on light and dark pages, and MUST open a comment field at once. The comment is one text without line breaks, wrapped to the field; Enter closes the field. It MAY stay empty.

An open comment MUST grow with its text, without scrolling inside while the panel has room for it. The user MUST be able to reopen the comment of a mark, change it and remove the mark; the remaining marks are numbered again without gaps. Escape MUST close an open comment field and keep its text, and otherwise leave the mode. Leaving with marks MUST ask first, in the panel, whether to discard them. Marks belong to the tab and to the browser they were made on; another tab with the same conversation does not show them. Marks and comments MUST survive hiding the panel, a file opened over it, a change of the panel's size, and showing another conversation and coming back; they end when the user discards them, adds them to the message, quits the browser or closes the tab. They MUST stay in memory only until they are added.

The controls of the mode, the marks and their comments MUST be reachable by keyboard, with a visible focus ring and an accessible name; placing a mark needs a pointer. The mode MUST be usable at 720×480.

#### Scenario: Marking an element
- Given a page with a button `Pay`
- When the user starts the mode, clicks the button and types a comment
- Then the button is outlined with the number 1 and its comment, and the page received no click

#### Scenario: Marking an area
- Given the mode with one mark
- When the user drags over an empty part of the page
- Then the dragged area is mark 2 and its comment field is open

#### Scenario: Agent works meanwhile
- Given the mode with a mark
- When the agent opens another page in the same browser
- Then the panel still shows the frozen image with the mark, and the agent's command succeeds

#### Scenario: Removing a mark
- Given marks 1, 2 and 3
- When the user removes mark 2
- Then the former mark 3 has the number 2, with its comment

#### Scenario: Leaving with marks
- Given the mode with two marks and no open comment field
- When the user presses Escape
- Then the panel asks whether to discard them, and keeping them returns to the mode unchanged

#### Scenario: Another conversation in between
- Given marks on a page of conversation A
- When the user shows conversation B in the tab and then A again
- Then B's panel has no marks, and A's marks and comments are as they were

#### Scenario: Panel out of sight
- Given the split panel with a mark and an open comment field
- When the user hides the panel, opens a file over the terminal area, returns, opens the panel and drags the splitter
- Then the mark is on the same place of the image with its comment, and the page's size did not change

#### Scenario: Unknown element
- Given a page that does not answer within a second
- When the user clicks on it in the mode
- Then a small area around the pointer is marked, and dragging marks areas

#### Scenario: Keyboard only
- Given two marks and the keyboard on the frozen page
- When the user presses Tab, opens the second mark with Enter, changes its comment and reaches `Add to message` with Tab
- Then every step shows the focus, and the message holds the changed comment

### Requirement: Feedback in the message field (AB-14)

<!-- specs/agent-browser.md -->
In a tab in chat mode (`specs/chat-view.md`), `Add to message` MUST put the same image, attached, and the same text into the message field of the chat at its cursor, with everything below that does not concern a terminal's paste holding too, except that CV-05 decides whether the image is kept in memory or saved. An image with more bytes than the agent takes MUST be made to fit, with as many of its pixels as possible, and MUST NOT be refused for its size. In every other tab, `Add to message` MUST put the feedback into the terminal of that tab as a paste: first one image of the whole frozen page with the outlines and numbers, then a text. The image MUST reach the agent as an image pasted by the user does, attached and not as a path to read about, for each agent that turns a pasted image path into an attachment; all five integrated agents MUST do so in their versions tested for the release. Made MUST NOT read or change the system clipboard for it, MUST NOT press Enter or otherwise send the message, and MUST NOT paste a line break into a program that did not enable bracketed paste. What the user had typed in the message field MUST stay.

The text MUST name the address of the frozen page and list, by number, each mark with its comment. For an element with a label, which is its accessible name or its text, it MUST give that label and its kind, unless the kind is a plain box, which tells nothing. An element without a label, and an area, are listed with their number and comment alone, and a mark that has neither label nor comment refers to the image. It MUST NOT hold HTML or a selector. An address MUST be given without user name and password and cut to 2000 characters; of a `data:` address only the part before its content is given. Control, line-break and direction characters MUST be removed from everything in the text, comments included. What is taken from the page MUST be treated as untrusted: a label is cut to 80 characters and stands inside quotes that it cannot close.

After adding, the mode MUST end, the page MUST be live again, and the keyboard MUST go to the terminal; when the panel covered the terminal, it MUST move to the split so that the user sees the message. When the image cannot be saved or the terminal does not take the paste, nothing MUST be pasted, the reason MUST be shown and the marks MUST be kept. `Add to message` MUST be disabled without marks, when the program of a direct tab has ended, and in a shell tab while its agent shows no conversation. The paste MUST NOT count as an Enter of the user, for example where AB-11 looks for the tab that sent a message.

The image MUST be saved as `Clipboard image paste` of `specs/opencode-session-follow.md` requires for a pasted path: in Made's private temporary folder, readable only by the user, outside the workspace, and removed by the same rules. Addresses, labels, comments and images MUST NOT be written to logs or diagnostics. The privacy policy MUST state that this image is saved, where, and that the agent receives it when the user sends the message.

#### Scenario: Feedback in each agent
- Given each of the five agents with the text `Please fix:` already typed, and two marks with comments
- When the user activates `Add to message`
- Then the message holds the typed text, one attached image and both numbered comments, nothing was sent, and the system clipboard is unchanged

#### Scenario: Whole terminal covered
- Given the panel over the whole terminal area
- When the user adds the feedback
- Then the panel stands beside the terminal, the message is visible, and typing continues it

#### Scenario: Hostile label
- Given a button whose label holds a line break, an escape sequence, a closing quote and 500 more characters
- When the user marks it and adds the feedback
- Then the text has one line for that mark, with at most 80 characters of the label inside its quotes, and nothing was sent

#### Scenario: Image too large for the agent
- Given a detailed page on a dense screen, whose image has more bytes than the chat's agent takes
- When the user adds the comments to the message
- Then the message has the whole page with its marks as a JPEG, with fewer pixels only if that is still too large

#### Scenario: Image cannot be saved
- Given a temporary folder that cannot be written
- When the user adds the feedback
- Then nothing is pasted, the panel says why, and the marks are still there

#### Scenario: Agent ended
- Given two marks in a direct agent tab whose program ended
- When the user looks at the panel
- Then `Add to message` is disabled, and the marks are still there

#### Scenario: First message in another tab
- Given a new Codex conversation that sends its first message in tab B
- When the user adds feedback in tab A within the same second
- Then tab B still gets the browser of its conversation

#### Scenario: Nothing in the logs
- Given feedback added for `http://localhost:3000/secret?token=abc`
- When diagnostics are copied and the log is read
- Then neither holds the address, a label, a comment or the image's content

### Requirement: Page size (AB-15)

While a page is shown, the panel's toolbar MUST show the page's current size in the page's own pixels, and `Auto` while it follows the panel. Activating it MUST open a menu, reachable and usable by keyboard, that marks the current choice and offers:

- `Auto`, the choice of every new browser: the page takes the size of the panel and follows it;
- known sizes, each with its name, width and height: iPhone 15 and 16 (393×852), iPhone 16 Pro and 17 (402×874), Pixel 9 (412×923), Galaxy S25 (360×800), iPad (820×1180), iPad Pro (1024×1366), Laptop (1280×720), Small desktop (1440×900) and Desktop (1920×1080);
- a custom size, with fields for width and height in the menu, applied with Enter. Each side MUST be from 240 to 3840; anything else is not applied, the fields are marked and the allowed range is in view;
- `Rotate`, which swaps the width and height of a size that does not follow the panel.

A chosen size MUST stay when the panel changes its size, the panel is hidden or another tab of Made is shown, and MUST apply to every tab of the page that is shown. A page larger than the panel MUST be shown whole and smaller, without distortion; a smaller one MUST NOT be enlarged. Pointer positions MUST stay right in both cases. The choice sets only the size, and ends with its browser. While the user comments on the page its size cannot be chosen.

A size that the agent set MUST stay, with the device it may emulate, when the panel is opened, resized or hidden, until the user chooses another or the agent does. Meanwhile the toolbar MUST mark the size as the agent's in words before it (`Agent`, where `Auto` stands otherwise) and in a color of attention, and the menu MUST say `Set by the agent` and `Changing it may affect its work`. The user MUST be able to choose another size at once: the latest choice, of the user or the agent, applies. When the agent puts back the size that it found, the earlier choice applies again. The size that the page of a new browser measures is never taken for the agent's, and the 1280×720 that the browser tells for it only until the page took a size from Made. A tab of the page in which the agent set a size MUST be left alone; while that size applies, a tab that had one of Made's takes it too. After a choice in the menu the keyboard focus returns to the size in the toolbar.

Where the toolbar is narrow, an icon with the size in its tooltip MAY stand for the text. It keeps the color of attention. The address field MUST stay usable; in the narrowest panel the button that opens the page in the user's own browser MAY give way to it.

#### Scenario: A phone's size
- Given a page that follows the panel
- When the user chooses `Pixel 9` and then widens the panel
- Then the page stays 412 wide and 923 high, whole and undistorted, and a click reaches what is under the pointer

#### Scenario: Rotate
- Given the size of an iPhone 15
- When the user chooses `Rotate` twice
- Then the page is 852×393 and then 393×852

#### Scenario: Custom size
- Given the open menu
- When the user types 600 and 100 and presses Enter, and then 600 and 900
- Then the first is refused with a visible reason and the second applies

#### Scenario: The agent's size survives the panel
- Given an agent that emulates a phone while the panel is hidden
- When the user opens the panel and drags the splitter
- Then the page is still that phone, and the toolbar and the menu say that the agent set the size

#### Scenario: The user takes over
- Given a size that the agent set
- When the user chooses `Auto`
- Then the page takes the size of the panel and nothing says any more that the agent set it

#### Scenario: The agent tidies up
- Given a page that follows the panel, and an agent that sets a phone's size
- When the agent puts back the size that it found
- Then the page follows the panel again

#### Scenario: The agent tidies up before the panel was open
- Given a new browser in which an agent reads the size of the page, sets a phone's size and puts back what it read
- When the user opens the panel
- Then the page follows the panel

#### Scenario: Tabs of the page
- Given a page with two tabs
- When the user chooses `Pixel 9` in one and shows the other
- Then the other is 412 wide and 923 high too, and the toolbar is right in both

#### Scenario: Another browser
- Given a chosen size
- When the browser ends, or an agent closes it, and a page is opened again, even at once
- Then the page follows the panel

### Requirement: Browser in SSH tabs (AB-16)

A tab of an SSH server MUST offer the browser as a local tab does, running on that server, so that `localhost` in it is the server. AB-01 to AB-15 hold for it, with the differences below; "Made" there is, for commands on the server, the part of Made that runs with the tab, and "a local Made tab" in messages to agents becomes a tab of Made.

**Connection.** Images, input and commands MUST travel only inside the tab's SSH connection: no port is forwarded or opened to the network. They MUST NOT hold up the terminal: with a page that changes all the time, typed text MUST still appear within 250 ms more than without it on a connection with 50 ms round trip and 20 Mbit/s. A hidden panel MUST cause no image traffic.

**Page tools.** A page MUST NOT be offered to the browser of the user's own computer (AB-07), where `localhost` would be another one. The image and text of `Add to message` (AB-14) MUST be sent to the server under the rules of a pasted image (SSH-05), and the message MUST name the file there; when that fails the marks MUST stay and the panel MUST say so.

**First use.** The browser command `agent-browser` of the server's platform comes with Made's desktop package; Made and the server MUST NOT download it. On the first use on a server that lacks it, or that has no Chrome, by the agent or the user, the panel MUST ask once for all that is missing: it names the server, what is sent there with its size and that it is kept for later, and offers `Send to server`, or, when a Chrome has to be downloaded too, `Accept and download`; AB-04 governs when the panel appears and how long an agent's command waits. While it is sent or Chrome is downloaded the panel MUST show progress. A file that did not arrive whole MUST NOT be run, and a failure MUST show its reason and allow another try. It MUST be stored in the user's private data folder on the server, once for every tab; storing one MUST remove other versions that no tab used for a week. The question MUST NOT come again on that server for the same version while the file is there.

**Chrome.** The Chrome or Chromium installed on the server MUST be used when there is one, looked for as AB-04 looks for an installed Chrome on that platform, without a question about a download. Otherwise a Chrome for Testing that is where `agent-browser` keeps its own MUST be used, and without that the panel MUST offer to download one there. Either runs as a separate instance with a temporary profile. The server itself downloads it, from Google, into the user's home folder, without administrator rights, and only after the user agreed for that server: the question MUST state what AB-04 requires and that it is downloaded to the server. A failed or stalled download MUST show its reason and allow another try. A download MUST go on when the connection is lost; closing the tab MUST stop the one it began and remove what is incomplete. Several tabs of a server MUST NOT download at the same time, and one that waited MUST use what the other one downloaded. Updates and the removal of old versions follow AB-05, on the server; About does not list or uninstall what is on servers (accepted limit), and an installed Chrome found later is used from the next browser on. When Chrome does not start because a system library is missing, the panel MUST name it and offer to copy the command that installs what is missing, for the user to run on the server; Made MUST NOT run it. The other offers of AB-06 do not apply. Made MUST NOT turn Chrome's sandbox off; `agent-browser` itself runs Chrome without it as root and in Docker, Podman, Kubernetes and LXC containers, where the container is the isolation, and this is accepted and MUST be stated in `wiki/security.md`. Commands of an agent that need no browser run as `agent-browser` runs them, before `agent-browser` is stored they fail with the advice to run a command that uses the browser first, so that the user is asked.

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

### Requirement: Page theme (AB-17)

A page MUST be shown with the look, dark or light, that `prefers-color-scheme` gives it on the user's own computer: a browser of this computer MUST start with it, and the page on screen MUST follow a change of the system at the latest when Made's window gets the focus again. This MUST NOT need a timer. Where the system does not tell its look, the browser's own stays.

While a page is shown, the panel's toolbar MUST offer the page's theme, with the current choice in its tooltip and marked when it is not `Auto`. In the narrowest panel it MAY give way to the address field. Activating it MUST open a menu, reachable and usable by keyboard, that marks the current choice and offers `Auto` with the look of the system, `Light` and `Dark`. The page MUST change at once, without being loaded again; while a question of the page or a lost connection prevents that, the panel MUST show the question and the page MUST change once neither does. A choice MUST apply to every tab of the page that is shown and ends with its browser. While the user comments on the page its theme cannot be chosen.

A look that the agent set in a tab MUST stay until the user chooses one or the look that applies changes; a tab first shown after that takes the look that applies then. The browser does not report it: the toolbar cannot show it (accepted limit). In an SSH tab the look is that of the user's computer and is given to a page when it is shown.

#### Scenario: The system is dark
- Given a dark desktop
- When a page that supports both looks is opened
- Then it is dark

#### Scenario: The other look
- Given a page that follows the system
- When the user chooses `Light`, shows another tab of the page, and the system changes
- Then both tabs are light, and what was typed in the page is still there

### Requirement: Browser that a site refuses (AB-18)

The browser tells sites the name that Chrome gives itself without a window, for which some sites refuse it. While a page is shown, the panel's toolbar MUST offer to tell sites the name that the same Chrome has with a window, and back, marked while it does. In a narrow panel it MAY give way to the address field. Every browser MUST start with Chrome's own name, and the choice ends with its browser.

The choice MUST load the page on screen again, MUST NOT start the browser again or end its sign-ins, and MUST apply to every tab from the next page that it loads once it was shown; the first page of a tab that a page opens itself, and what workers and embedded pages of other sites request, still have the browser's own name (accepted limits). It takes the place of request headers that the agent set in a tab, and partly that of the name of a device that the agent sets there. When it cannot be made, the panel MUST say so and show the choice as it was, and a page that does not answer MUST NOT be lost by it. Only the name in requests changes: Made MUST NOT hide other signs of an automated browser, `navigator.userAgent` included, nor answer a site's check for one, so a site MAY still refuse it.

#### Scenario: Site that refuses a Chrome without a window
- Given a signed-in page in one tab and a site that refuses browsers called `HeadlessChrome` in another
- When the user chooses the ordinary name there
- Then the site opens, and the other tab is still signed in and was not loaded again
