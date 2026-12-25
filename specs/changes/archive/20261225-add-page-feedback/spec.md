# Change Spec: add-page-feedback

## ADDED Requirements

### Requirement: Marking a page (AB-13)

While a page is shown, the panel MUST offer a feedback mode, by a button in its toolbar with the tooltip `Comment on this page`. Starting it MUST freeze the image in the panel at what the user sees, and MUST NOT stop, change or send input to the page itself: the agent can go on using it. The mode MUST take the place of the navigation and the address field, whose effects would not be seen, and of the page tabs, of which only the tab of the frozen page stays, as it was: it cannot be closed or left for another, and no tab can be opened. The mode MUST offer `Add to message`, as the primary action, and `Cancel`, as an icon with that name at the left; the panel's views and the control that closes the browser stay. A resized panel MUST scale the frozen image and MUST NOT resize the page. The mode cannot start while the page asks something or the download question waits; what the page asks or reports later MUST wait until the mode ends, and the panel MUST say meanwhile that the page waits for an answer. The frozen page counts as a page on screen for the lifetime of the browser (AB-03), and the mode MUST stay usable when the browser ended by itself or by the agent. F6 MUST move the keyboard to the terminal when it is visible, and otherwise to `Cancel`. In the mode, moving the pointer MUST outline the element under it, a click MUST mark that element, and a drag MUST mark the area it covers. Where no element is known, as inside a frame of another origin or when the page did not answer within a second or answered for another address or size, a click MUST mark a small area around the pointer, and dragging MUST work as before. Every mark MUST get the next number, shown on the page beside its outline and readable on light and dark pages, and MUST open a comment field at once. The comment is one text without line breaks, wrapped to the field; Enter closes the field. It MAY stay empty.

The user MUST be able to reopen the comment of a mark, change it and remove the mark; the remaining marks are numbered again without gaps. Escape MUST close an open comment field and keep its text, and otherwise leave the mode. Leaving with marks MUST ask first, in the panel, whether to discard them. Marks belong to the tab and to the browser they were made on; another tab with the same conversation does not show them. Marks and comments MUST survive hiding the panel, a file opened over it, a change of the panel's size, and showing another conversation and coming back; they end when the user discards them, adds them to the message, quits the browser or closes the tab. They MUST stay in memory only until they are added.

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

`Add to message` MUST put the feedback into the terminal of that tab as a paste: first one image of the whole frozen page with the outlines and numbers, then a text. The image MUST reach the agent as an image pasted by the user does, attached and not as a path to read about, for each agent that turns a pasted image path into an attachment; all five integrated agents MUST do so in their versions tested for the release. Made MUST NOT read or change the system clipboard for it, MUST NOT press Enter or otherwise send the message, and MUST NOT paste a line break into a program that did not enable bracketed paste. What the user had typed in the message field MUST stay.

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

## MODIFIED Requirements

### Requirement: Browser panel (AB-07)

A tab whose terminal runs an agent directly MUST show a globe button in the top right corner of the terminal, 6 pt from both edges, with a background only on hover and the tooltip `Agent Browser`, or `Agent Browser (running)` while one runs, which a dot shows too. While the agent uses the browser, until 8 seconds after its last command, or 60 while the answer in which it gave that command is known to go on, the globe MUST turn slowly and its dot pulse, with the tooltip `Agent Browser (in use by the agent)`, and the panel's toolbar MUST show a pulsing dot with `In use by the agent`, or the dot alone, inside the address field, where the toolbar is narrow, so that the user does not get in its way unknowingly. Neither MUST stop the user from using the page. A shell tab MUST show it only while its agent's conversation has a running browser or while the download question, a download or a failure waits for the user. The button MUST open the panel over the whole terminal area. The panel belongs to the terminal surface: a file or diff opened over it covers it as it covers the terminal, and returning shows the panel again as it was. The panel MUST offer: three views, which are the terminal alone, the terminal beside the browser and the browser alone, none of which closes the browser, as the tooltip of the first says; closing the browser, by a control apart from the views that turns red on hover and says that it ends the pages and sign-ins; back, forward and reload; an address field; opening the address in the user's own browser; and the page tabs. While the user comments on a page (AB-13), the controls of that mode take the place of the page tabs, the navigation and the address. While the terminal is covered it MUST keep running, and hidden input MUST NOT reach it. Page tabs MUST show the page's title and icon as Chrome reports them, a neutral active state, and a close control that turns red on hover, and MUST let the user open, select and close pages. The panel MUST have distinct states for: nothing open, waiting for the download answer, downloading, opening, page shown, and failed.

#### Scenario: Button placement
- Given a direct agent tab and a shell tab without a browser
- When both are shown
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

#### Scenario: Several pages
- Given an agent that opened three pages
- When the user selects the second and closes the third
- Then the agent's next page list shows two pages with the second active

### Requirement: Page interaction (AB-08)

The page MUST respond to the user as in a desktop browser: click, double click, drag, wheel and trackpad scrolling, text entry including dead keys and input methods, keyboard shortcuts of the page, select, copy, cut and paste through the system clipboard, and the pointer shape. A `confirm` or `prompt` that the user's click or Enter caused MUST be shown in the panel and answered there. `alert` and the question before leaving a page are accepted at once, so that they never stop the agent. The address field MUST accept an address without a scheme, choosing `http` for local hosts and `https` otherwise, and MUST support selecting text and select-all, with the first click selecting everything. Only `http` and `https` addresses entered there MUST open. F6 MUST move the keyboard from the page to the terminal when it is visible, and otherwise to the address field; AB-13 defines both for its mode, in which the page gets no input. Every control of the panel MUST be reachable by keyboard, with a visible focus ring and an accessible name. The panel MUST be usable at 720×480.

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

The page MUST be drawn at the pixel density of the screen on which its browser started, on every platform, without scaling blur, and MUST follow the size of the panel, except while the user comments on it (AB-13). Chrome takes the density only when it starts: after a move to a screen of another density the page MAY be scaled until its browser starts again. On a supported reference machine with a release build and a 1280×800 panel, the effect of a click or key on a simple page SHOULD be visible within 100 ms, and a scrolling page SHOULD be drawn at 30 frames per second or more. The browser MUST NOT block the UI thread or delay terminal input. Images MUST stream only while the page can be seen: not while the panel is hidden, another tab is shown, or the window is minimized or fully covered. A browser that is shown but does not change MUST keep the idle limits of `specs/resource-efficiency.md` (RE-01 and RE-08).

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
