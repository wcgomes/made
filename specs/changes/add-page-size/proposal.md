# Page size in the browser panel

## Why

The page always takes the size of the panel. The user cannot see it as on a phone, a tablet or a common screen, and opening the panel changes a size that the agent set for its work, which also ends a phone that it emulates.

## What changes

- The panel's toolbar shows the page's size. A click opens a menu with sizes of known devices and screens, a custom size, a rotation, and `Auto`, which follows the panel as before.
- A size that the agent set stays until someone chooses another. The toolbar and the menu say that it is the agent's.

## Not included

- Emulating a device: touch, scale and the name the page sees. The CLI cannot take a device's name back once it is set. The agent can still do it.
- Remembering the size for the next browser, or a list that the user edits.
- Zooming into a page larger than the panel.

## Decisions

- **Menu instead of the next size at each click.** Clicking through would lay the page out in sizes nobody wants. Agreed with the user.
- **Own list.** The CLI's only list is its error for an unknown device, without sizes. The sizes were measured by setting each of its devices with agent-browser 0.45.1; Laptop and Desktop are common screens.
- **Who set the size.** The stream tells each new size but not who set it. Made knows the sizes it asked for; any other is the agent's. The size of a new browser counts as nobody's: the skill asks agents to put the size back, and an agent that does so must not leave the page fixed. The stream tells 1280×720 for it, but its page measures less, by the frame of Chrome's window (1280×633 on macOS and Linux, 1264×625 on Windows), and that is what an agent reads. So 1240 to 1280 by 560 to 719 is nobody's at any time, and 1280×720 only until the page took a size from Made; an agent that wants one of these in that case loses it to the user's choice.
- **Latest choice wins,** without a question. The mark in the toolbar and the sentence in the menu are the warning.
- **The choice belongs to the browser,** not to a tab of Made or of the page. The CLI keeps a size for each tab of the page but tells one for all, and cuts the image of every tab to that one. So Made gives the size to a tab when it is shown with another one. A tab that the agent opens starts with the last size and with the phone that it emulates, though one that the page opens does not, so while the size is the agent's only tabs that Made gave a size are changed. Three cases stay wrong until someone chooses a size, since asking the page or setting its size again would cost more: the agent sets one tab while the panel is hidden and leaves another on screen, or gives two tabs different sizes, or sizes one tab while another has never been on screen since the browser started or since a size changed unseen. The choice ends with the browser's process.
