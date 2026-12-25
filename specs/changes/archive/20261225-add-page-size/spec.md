# Page size: changes to the Agent Browser specification

## ADDED Requirements

### Requirement: Page size (AB-15)

While a page is shown, the panel's toolbar MUST show the page's current size in the page's own pixels, and `Auto` while it follows the panel. Activating it MUST open a menu, reachable and usable by keyboard, that marks the current choice and offers:

- `Auto`, the choice of every new browser: the page takes the size of the panel and follows it;
- known sizes, each with its name, width and height: iPhone 15 and 16 (393×852), iPhone 16 Pro and 17 (402×874), Pixel 9 (412×923), Galaxy S25 (360×800), iPad (820×1180), iPad Pro (1024×1366), Laptop (1280×720) and Desktop (1920×1080);
- a custom size, with fields for width and height in the menu, applied with Enter. Each side MUST be from 240 to 3840; anything else is not applied, the fields are marked and the allowed range is in view;
- `Rotate`, which swaps the width and height of a size that does not follow the panel.

A chosen size MUST stay when the panel changes its size, the panel is hidden or another tab of Made is shown, and MUST apply to every tab of the page that is shown. A page larger than the panel MUST be shown whole and smaller, without distortion; a smaller one MUST NOT be enlarged. Pointer positions MUST stay right in both cases. The choice sets only the size, and ends with its browser. While the user comments on the page its size cannot be chosen.

A size that the agent set MUST stay, with the device it may emulate, when the panel is opened, resized or hidden, until the user chooses another or the agent does. Meanwhile the toolbar MUST mark the size as the agent's in words and in a color of attention, and the menu MUST say `Set by the agent` and `Changing it may affect its work`. The user MUST be able to choose another size at once: the latest choice, of the user or the agent, applies. When the agent puts back the size that it found, the earlier choice applies again. The size that the page of a new browser measures is never taken for the agent's, and the 1280×720 that the browser tells for it only until the page took a size from Made. A tab of the page in which the agent set a size MUST be left alone; while that size applies, a tab that had one of Made's takes it too. After a choice in the menu the keyboard focus returns to the size in the toolbar.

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

## MODIFIED Requirements

### Requirement: Fidelity and fluidity (AB-09)

The page MUST be drawn at the pixel density of the screen on which its browser started, on every platform, without scaling blur, and MUST follow the size of the panel, except while the user comments on it (AB-13) or another size was chosen (AB-15). A page that is shown smaller than its own size is scaled. Chrome takes the density only when it starts: after a move to a screen of another density the page MAY be scaled until its browser starts again. On a supported reference machine with a release build and a 1280×800 panel, the effect of a click or key on a simple page SHOULD be visible within 100 ms, and a scrolling page SHOULD be drawn at 30 frames per second or more. The browser MUST NOT block the UI thread or delay terminal input. Images MUST stream only while the page can be seen: not while the panel is hidden, another tab is shown, or the window is minimized or fully covered. A browser that is shown but does not change MUST keep the idle limits of `specs/resource-efficiency.md` (RE-01 and RE-08).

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
