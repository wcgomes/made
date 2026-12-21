# Change Spec: rendered-code-copy-and-animated-media

## MODIFIED Requirements

### Requirement: Rendered Markdown and HTML view

A Markdown or HTML file that opens as an editable or read-only document under `File View and Editing` MUST open in the `Rendered` mode of a `Rendered`/`Source` toggle, like an SVG. This default presentation takes precedence over showing the document as text, exactly as an SVG's rendered view does; it does not change the document's editability, saving, size limit or unsaved-edit rules under `File View and Editing` and `Unsaved Edits Protection`, which apply unchanged in both modes: `Source` shows the document as text under `File View and Editing`, and `Rendered` shows it laid out natively. The rendered view MUST reflect the current source, including unsaved edits, and refresh with the document when it changes on disk. While the same file is read again, locally or over SSH, the document that is shown, its header, its info row and its scroll place MUST stay as they are; what is selected MUST stay selected while it and everything above it is the same, and MUST be deselected otherwise; a document that can no longer be shown MUST go with the read that says so. A read of it that takes longer than 1 second MUST show a small mark in the info row, with a tooltip and an accessible name, that moves nothing and goes with that read or with the connection; the `Source` mode shows no such mark. The document's unsaved state belongs to the document, not the mode: while it has unsaved edits, the unsaved indicator and Save, both the control and Cmd/Ctrl+S, MUST be available in both modes, and every prompt of `Unsaved Edits Protection` MUST apply. The mode MUST reset to `Rendered` for each newly opened file, except that a conflicted file opened from "Merge Changes" MUST open in `Source`. Binary, invalid-UTF-8 and oversized Markdown or HTML files keep the safe states of `File View and Editing`. Rendering MUST NOT use a webview runtime, MUST NOT run scripts and MUST NOT apply style sheets or `style` attributes; it MUST be drawn by the app's native interface.

A Markdown, HTML or SVG file MUST show its info text at the left and the `Rendered`/`Source` toggle, as one segmented control, at the right end of one thin row below the header and any notice band, in the same place in both modes, with the info text elided before it reaches the toggle, each half of the toggle a target of at least 24×24, and the size of an SVG shown in the same frame as its picture.

Markdown MUST render CommonMark with the GitHub Flavored Markdown extensions, as close to its github.com rendering as the native interface allows: headings `#` to `######` and setext headings at GitHub's relative sizes, with a bottom rule under level 1 and 2 headings and a muted level 6; paragraphs, hard and soft line breaks, emphasis, strong emphasis, strikethrough and inline code with a subtle code background that keeps its padding at both ends of a line, inside the text column or table cell; block quotes with a left bar, nested; ordered lists honoring their start number and unordered lists whose markers vary by depth, nested and mixed, loose or tight; block quotes and lists nested to a bounded depth of at least 32 levels, with deeper content degrading to text; task list items with a checked or unchecked box glyph that cannot be toggled; thematic breaks; tables with a bordered grid, a header row centered unless the column says otherwise, column alignment and inline content, as wide as their content up to the text column, whose cells wrap at word boundaries and which scroll horizontally when that cannot fit, except that a word longer than the widest column is broken, and that in a table inside a table cell, and beyond a bounded amount of a table's text, another word MAY be broken too; fenced and indented code blocks in monospace with horizontal scrolling and no wrapping; links, autolinks in angle brackets and GFM extended autolinks (`www.`, `http://`, `https://` and e-mail addresses); images; footnote references as superscript links to footnote definitions shown at the end with links back; entity and numeric character references decoded. A fenced code block whose info string names a language that `Syntax highlighting coverage` highlights MUST be highlighted with the same grammars and colors as the file view; any other code block MUST be plain monospace. Every non-empty code block (containing at least one non-empty byte of raw text), whether from Markdown or an HTML `<pre><code>` / `<pre>` element, MUST show an opaque icon-only copy control at least 24×24 (shrunk only when the block itself is narrower) pinned to the top-right corner of its visible area so it remains reachable while scrolling horizontally or vertically; the control MUST show a pointer cursor, the tooltip and accessible name `Copy code`, MUST be reachable by Tab with a visible focus ring and activated by pointer, Enter, or Space without clearing existing text selection or starting a selection drag, MUST copy the exact raw code block text stored for that block to the clipboard, and MUST show a brief check confirmation with tooltip and accessible name `Copied` for about 1.5 seconds before returning to idle without ongoing polling; clicking one of two identical code blocks MUST confirm only the clicked block. An empty code block MUST NOT show a copy control. Strong emphasis, emphasis and headings MUST be visually distinct from body text through weight and slant, not color alone.

Raw HTML in Markdown, and every HTML file, MUST be rendered through one safe element subset, the HTML GitHub allows in a README: `p`, `div`, `span`, `h1`–`h6`, `br`, `hr`, `b`, `strong`, `i`, `em`, `code`, `kbd`, `sub`, `sup`, `s`, `del`, `ins`, `pre`, `blockquote`, `ul`, `ol`, `li`, `a` with `href`, `img` with `src`, `alt`, `width`, `height` and `align`, `picture` with `source`, `details` with `summary`, and `table`, `thead`, `tbody`, `tr`, `th` and `td`; an HTML file also uses the document structure `html`, `head` (not shown) and `body`. The `align` attribute with `left`, `center` or `right` MUST align the content of `p`, `div`, `h1`–`h6`, `td` and `th`; `align` on `img` MAY be approximated by aligning the image in its line. `img` `width` and `height` in pixels or as a percentage of the content width MUST size the image, keeping its aspect ratio when only one is given. `details` MUST start collapsed unless it has the `open` attribute and toggle by pointer, Enter or Space on its `summary`. `kbd` MUST look like a key cap, and `sub` and `sup` MUST be lowered or raised and smaller. For `picture`, the first `source` whose `media` is `(prefers-color-scheme: dark)` MUST be chosen, because Made's theme is dark, and otherwise its `img`; a `source` with any other `media` MUST NOT be chosen; the first candidate of a `srcset` MUST be used. Comments, `script`, `style`, `template`, `iframe`, `object`, `embed`, `noscript`, form controls, media elements and `head` content MUST NOT be shown or executed. Every other element MUST degrade to its text content in the flow, every other attribute, including `style`, `class` and event handlers, MUST be ignored, and malformed markup (unclosed, misnested or unknown tags, stray `<` or `&`) MUST render as browsers would recover it or as text, never crash, stall or show a blank view. Nesting deeper than 64 levels MUST be flattened to text, and an element MUST NOT be able to cover content outside its own block or the file view.

Activating a link, by pointer or by Enter while it has keyboard focus, MUST NOT navigate by itself. A pointer press MUST act only on the link, `summary`, or code block copy control it was on as it was shown then: when the document changed before the release and another target, or none, is in that place, or when something over the view owned the press, nothing MUST happen. An absolute `http` or `https` URL MUST be offered only through the document-origin card of `URL Open Confirmation Card`, which owns its placement over the file view, its keyboard operation and its single-card rule. A relative link that resolves under the path guard to a file inside the document's owning root MUST open that file in the file view, subject to `Unsaved Edits Protection` for the document it replaces, and a link fragment SHOULD then scroll to the matching heading; one that resolves to a folder inside that root MUST select and reveal that folder in the explorer file tree. For a retained document under `Unsaved Edits Protection`, locally and on an SSH workspace, a target inside its owning root but outside the current root MUST NOT be opened or revealed and MUST show a short notice saying so. A link that is only a fragment MUST scroll to the heading whose GitHub-style anchor matches, or to an element with that `id` or `name`, and do nothing when none matches. A relative link that resolves outside the owning root, through a symlink escape, or to nothing, and a link with any other scheme (`file:`, `javascript:`, `mailto:`, `data:` or another), MUST NOT be opened and MUST show a short notice saying why. Every link MUST show its target, sanitized, in a tooltip and MUST be shown in the link color and underlined, so it never relies on color alone.

The rendered view MUST scroll vertically, MUST use the app's hover-only scroll bars, MUST keep body text at least 10 px, and MUST allow selecting text and copying it with Cmd+C (Ctrl+C on Windows and Linux). Links, `summary` elements, and code block copy controls MUST be reachable by Tab with a visible focus ring, and Up, Down, Page Up, Page Down, Home and End MUST scroll it while it has focus; Escape MUST move focus to the file view card as in the editor. Parsing and layout MUST run off the UI thread or be bounded per frame so that a document up to the 2 MiB text limit never blocks input, and a stale result for a previous document or root MUST NOT be applied. On an SSH workspace the document text and its local images are read on the server under SSH-03, the targets of its relative links are resolved on the server inside the document's owning root, off the UI thread, and the rendered view with its toggle, mode label, unsaved-edit rules, links, document-origin card and remote images behaves as locally; a late answer for a previous document, root or connection MUST NOT be applied. When several relative links are activated before an answer arrives, only the latest MUST be followed. An answer that does not belong to the pending request, or that names a path outside the document's owning root, MUST be rejected with a notice and open or reveal nothing. While the connection is lost or not attached, or when no answer arrives within the RPC bound, activating a relative link MUST show the SSH-09 transport reason and MUST NOT be replayed after reconnect. When the companion helper cannot resolve links, activating a relative link MUST show a program-neutral reason while web links and fragments keep working.

#### Scenario: Code blocks have a copy button

- Given a Markdown document with a wide, tall multi-line fenced code block, an identical second copy of that block, an empty fenced code block, and an HTML `<pre><code>` block
- When the document is rendered, scrolled horizontally and vertically, some text is selected, and the user activates the copy control by pointer and by Tab followed by Enter or Space
- Then the wide block, its duplicate, and the HTML block each show a >=24×24 copy icon with tooltip and accessible name `Copy code` that remains reachable at the top-right while scrolled, activation does not clear the text selection or start a drag, copies the exact raw code text, and temporarily shows a check icon with tooltip and accessible name `Copied` only on the activated block before reverting after about 1.5 seconds without idle repaints, and the empty code block shows no copy control

#### Scenario: Markdown opens rendered with a source toggle

- Given a writable `notes.md` file
- When the user selects it, switches to `Source`, adds a heading without saving, and switches to `Rendered`
- Then it first shows rendered, the source is editable with the unsaved-changes indicator, the rendered view shows the new heading, Save and Cmd/Ctrl+S are available in both modes, and the file on disk is unchanged until the user saves

#### Scenario: Unsaved Markdown edits are protected in rendered mode

- Given a Markdown document with unsaved edits shown in `Rendered`
- When the user tries to close the file view, and separately selects another file
- Then the unsaved-edits prompt appears each time before anything is discarded

#### Scenario: Repository README renders like GitHub

- Given the repository's `README.md`
- When the user opens it rendered at 1280×800
- Then the app icon image shows centered at 128×128, `MADE` shows as a centered level 1 heading with its bottom rule, the bold subtitle paragraph is centered, `## Why Made` and the other section headings show at level 2 size with bottom rules, the bulleted lists show their bold lead-ins and inline code, the Install table shows its header and rows, code blocks show in monospace, and the block order matches the github.com rendering of the same file

#### Scenario: GitHub Flavored Markdown elements

- Given a Markdown file with a table with left, center and right aligned columns, a task list with checked and unchecked items, `~~struck~~` text, a bare `https://example.com` and a `www.example.com` autolink, a footnote reference with its definition, a setext heading and `&copy;` and `&#8212;` references
- When it is rendered
- Then the table shows aligned columns, the task items show checked and unchecked boxes that cannot be toggled, the struck text shows struck, both autolinks are links, the footnote reference is a superscript link to the definition shown at the end with a link back, the setext heading shows as a heading, and the references show as their characters

#### Scenario: Tables wrap before they scroll

- Given a table that fits the text column, one with sentences and inline code that does not, one whose longest words do not fit the pane, and one with words of 300 characters, at pane widths from 280 to 1400 points
- When each is rendered
- Then each shows a full grid of padded cells, with cells centered vertically, the header centered where its column names no alignment and every second body row tinted; the first is as wide as its content; the second fills the text column with its cells wrapped, no word broken, and scrolls only where its columns would be narrower than they need; the third scrolls horizontally with its words whole; and only the 300-character words are broken

#### Scenario: Inline code at the ends of a line

- Given paragraphs, list items, block quotes and left, centered and right aligned table cells with inline code that starts, ends or is broken over lines, some of it inside links, at many pane widths
- When they are rendered and the user activates such a link or selects and copies across it
- Then each piece of inline code keeps its padding at both ends inside the text column or cell, with no space of a line break on it, and the link area, the selection and the copied text follow the visible text

#### Scenario: Nested lists and block quotes

- Given a Markdown file with an ordered list starting at 3 that contains an unordered list three levels deep, a task list inside a list item, a block quote containing a list and a nested block quote, and block quotes and lists nested 32 and 200 levels deep
- When it is rendered
- Then numbering starts at 3, each nesting level is indented with depth-specific bullet markers, the task items render inside the item, and each quote level shows its own left bar; block quotes and lists nested 32 levels deep keep their structure, and in ones nested 200 levels deep the content beyond the bound shows as text with the app responsive

#### Scenario: Code blocks are highlighted

- Given fenced code blocks tagged `rust`, `ts`, `css`, `sh` and `unknownlang`, an untagged fence, an indented code block, and a code line wider than the pane
- When the document is rendered
- Then the `rust`, `ts`, `css` and `sh` blocks show the same syntax colors as the file view, the others show plain monospace, and the wide line scrolls horizontally without wrapping

#### Scenario: README HTML subset

- Given Markdown containing `<p align="center">`, `<div align="right">`, `<h2 align="center">`, `<img src="logo.png" width="50%">`, `<br>`, `<kbd>Ctrl</kbd>`, `H<sub>2</sub>O`, `x<sup>2</sup>`, `<details><summary>More</summary>hidden text</details>`, `<details open>` and a `<picture>` with a dark-scheme `source`, a light-scheme `source` and an `img`
- When it is rendered and the user activates `More` by pointer and then by Enter
- Then the paragraphs and heading are aligned as given, the image is half the content width with its aspect ratio kept, the line break, key cap, subscript and superscript show as on GitHub, the first details section starts collapsed and toggles each time while the open one starts expanded, and the picture shows the dark-scheme source

#### Scenario: HTML file renders a safe subset

- Given an HTML file with a `head` holding a `title`, `style` and `script`, a `body` with headings, lists, a table, an `onclick` attribute, a `style` attribute, an `iframe`, a `form` with inputs, a `video` and an unknown `<x-widget>Label</x-widget>` element
- When the user selects it
- Then it opens rendered with the headings, lists and table laid out, no script or event handler runs, no style sheet or `style` attribute changes the layout, the title, style, script, iframe, form controls and video are not shown, `Label` shows as text, and `Source` shows the HTML text

#### Scenario: Malformed HTML

- Given an HTML file with unclosed `<p>` and `<li>` tags, misnested `<b><i>x</b></i>`, a stray `<` and `&` in text, an unterminated comment and 200 nested `<div>` elements
- When it is rendered
- Then the content shows as browsers would recover it or as text, nesting beyond 64 levels is flattened to text, and the app stays responsive

#### Scenario: Link to the web asks first

- Given a rendered document with a link to `https://example.com/docs`
- When the user activates it by pointer, and later focuses it by Tab and presses Enter
- Then no browser opens until the user chooses Open on the confirmation card centered over the file view, the card shows `example.com` emphasized with the full URL, Open waits for the arming delay, Escape dismisses it, and Dismiss opens nothing

#### Scenario: Relative and fragment links

- Given a rendered `docs/guide.md` with links to `../README.md`, `api.md#errors`, `images/`, `#install`, `../../outside.md` that resolves outside the root, `missing.md`, `file:///etc/passwd` and `mailto:a@example.com`
- When the user activates each in turn
- Then `../README.md` and `api.md` open in the file view, the latter scrolled to its `Errors` heading when present, `images/` is revealed in the explorer, `#install` scrolls to the `Install` heading, and the outside, missing, `file:` and `mailto:` links open nothing and each show a short notice

#### Scenario: Remote links that cannot be followed

- Given a rendered document on an SSH workspace and, in turn, a lost connection, a server that does not answer within the RPC bound, an answer for another request, and an answer that names a path outside the document's owning root
- When the user activates a relative link in each, and the connection later returns
- Then the first two show the SSH-09 transport reason and nothing is opened after reconnect, the last two show a notice and open and reveal nothing, and the UI stays responsive

#### Scenario: Latest remote link wins

- Given a rendered document on an SSH workspace whose server answers slowly
- When the user activates one relative link and then another before the first answer arrives
- Then only the second target is opened, and the first answer is dropped

#### Scenario: Server helper without link resolution

- Given a server whose companion helper predates link resolution, first one without editing and then one that supports editing, because the user declined its update
- When the user opens a Markdown file and activates a relative link, a web link and a fragment
- Then the document renders from its text, read-only in the first and editable in `Source` in the second, the relative link shows a program-neutral reason, the web link shows the confirmation card, and the fragment scrolls

#### Scenario: Link from a document with unsaved edits

- Given a rendered Markdown document with unsaved edits and a relative link to another file
- When the user activates the link
- Then Made asks to Save, Don't Save or Cancel before replacing the document, and Cancel keeps the document and its edits

#### Scenario: Link of a retained document outside the current root

- Given a rendered document with unsaved edits kept open after the explorer root changed on its own to a folder inside its owning root, locally and on an SSH workspace
- When the user activates a relative link to a file of its owning root outside the current root, one to a folder there, and one to a file inside the current root
- Then the first two open and reveal nothing and each show a short notice, and the third asks to Save, Don't Save or Cancel before it replaces the document

#### Scenario: Conflicted Markdown opens as source

- Given a conflicted `README.md` listed in "Merge Changes"
- When the user activates its row
- Then the file opens in `Source` showing its conflict markers, and the toggle can switch it to `Rendered`

#### Scenario: Large document stays responsive

- Given a 1.9 MiB Markdown file with thousands of headings, lists, tables and code blocks
- When the user opens it rendered, scrolls through it, and types in the terminal of another tab meanwhile
- Then input is never blocked, the view becomes usable without freezing the app, and scrolling stays responsive

#### Scenario: Reading a shown document again

- Given an open Markdown document in `Rendered`, locally and on an SSH workspace, with a selection and scrolled in the local case, whose file a program keeps writing
- When it is read again with the same text, with a change below the selection, with a change in it, for longer than 1 second, and as a binary, oversized, unreadable or missing file
- Then nothing that is shown moves or disappears meanwhile and the selection and place stay, except that the change in it ends the selection; only the long read shows the mark, at the left of the info text, which goes with it; and what can no longer be shown goes in the frame that knows and comes back with the file

#### Scenario: A press acts only on what it was on

- Given a rendered document with links, a table and a `summary`, and a press on one of them
- When the file is read again with the same content, or is replaced before the release by one with another target, another text in front, or nothing there
- Then a click that a reload with the same content falls into still acts, a link or summary that is still the same acts, anything else does nothing, and the next whole click acts on what is shown

#### Scenario: Info row and toggle

- Given a Markdown, an HTML and an SVG file at several widths down to 260 points, with a notice band and with a long info text in other cases
- When it is shown in `Rendered` and in `Source`, switched by keyboard in one case
- Then the info text and the toggle share one thin row with one vertical center, nothing overlaps, the toggle does not move, the SVG's info follows the mode, and a file without a toggle keeps its info line

#### Scenario: Rendered view is keyboard operable

- Given a rendered document with links and a `details` section
- When the user focuses the view, presses Tab repeatedly, presses Page Down and End, and then Escape
- Then each link and summary receives a visible focus ring, the view scrolls, and Escape moves focus to the file view card while the view stays open

### Requirement: Image, SVG and font view

Made MUST show files with the extensions `png`, `jpg`, `jpeg`, `gif`, `ico`, `webp`, `bmp` and `svg`, matched case-insensitively, as images in the file view, and files with the extensions `ttf`, `otf`, `woff` and `woff2` as a font sample. An image MUST be shown at its natural size when it fits the pane and scaled down to fit otherwise, preserving its aspect ratio, centered on the opaque file view card. The meta line MUST show the format, the pixel dimensions and the file size. An animated GIF or animated WebP MUST animate through its decoded frames while visible, honoring its loop count (stopping on the last frame for finite repeats) and normalizing frame delays below 20 ms to 100 ms, capped at 60 s per frame. An animation MUST NOT schedule repaints while hidden or after a finite loop completes, and if frame decoding exceeds frame-count or pixel-byte bounds (300 frames or 128 MiB of decoded pixels), or a trailing frame is truncated after valid earlier frames decoded, the view MUST show the valid frames decoded within those bounds (or degrade cleanly to frame 0) without failing the whole image. An ICO that holds several images MUST show its largest. A font view MUST show the family and style names read from the font, sanitized and bounded, with the file name as fallback, and a sample rendered in that font at several sizes: the uppercase and lowercase Latin alphabet, the digits with common punctuation, and a pangram; characters the font lacks MAY show as missing-glyph marks. The font MUST be used only for that sample and MUST NOT be installed or registered with the operating system.

An SVG MUST open in the rendered view by default. The `Rendered`/`Source` toggle MUST switch to its source as a document under `File View and Editing`, editable and saved like any text file within the text size limit, and back; the rendered view MUST reflect the current source, including unsaved edits, and MUST show a render-error state, with the source still available, when that source does not parse. A declaratively animated SVG using SMIL (`<animate>`, `<animateTransform>`, `<animateMotion>`, `<set>`) or CSS `@keyframes` / `animation` MUST animate through bounded sampled frames while visible in `Rendered` mode, honoring its repeat behavior and scheduling no repaints when hidden, in `Source` mode, or after a finite repeat completes; if frame sampling exceeds frame, memory, or time budgets, the view MUST degrade cleanly to the frames rendered so far or static frame 0. An SVG's unsaved state belongs to the document, not the view mode: while its source has unsaved edits, the unsaved indicator and Save, both the control and Cmd/Ctrl+S, MUST be available in both `Rendered` and `Source` modes, and every prompt of `Unsaved Edits Protection` MUST apply. A source that does not render MUST show a clear message in the rendered view while the source stays available. Rendering an SVG MUST NOT run scripts, follow links, fetch network resources or read any file other than the SVG itself; data embedded in the SVG MAY be used.

Image and font files MUST be accepted up to 16 MiB. A decoded image MUST be bounded to at most 16384 pixels per side and 128 MiB of decoded pixel data. A file or image beyond those bounds, or one that fails to decode because it is corrupt, truncated, an unsupported variant or not of the type its extension claims, MUST show a clear safe message with the file size, MUST NOT show raw bytes and MUST NOT crash or stall the app. Decoding MUST run off the UI thread. Raster image and font views are read-only, show no Save control, and refresh within 1 second when the file changes on disk.

#### Scenario: Each image format is shown

- Given valid `png`, `jpg`, `jpeg`, `gif`, `ico`, `webp`, `bmp` and `svg` files, including one with an uppercase extension
- When the user selects each
- Then each shows as an image with its format, pixel dimensions and file size in the meta line

#### Scenario: Large and small images

- Given a 6000×4000 photo and a 16×16 icon
- When the user selects each at 1280×800 and at 720×480
- Then the photo is scaled down to fit with its aspect ratio kept, and the icon is shown at its natural size, centered

#### Scenario: Animated and multi-image files

- Given an animated GIF, an animated WebP, a GIF with frame delays below 20 ms, a finite-repeat animated GIF, an animated GIF exceeding the frame cap, and an ICO holding 16×16, 32×32 and 256×256 images
- When the user selects each and hides or closes the view
- Then the animated GIF and animated WebP advance through their decoded frames while visible, delays below 20 ms normalize to 100 ms, the finite-repeat GIF stops on its last frame without scheduling further repaints, the oversized animation keeps only the frames within bounds, hiding schedules no animation repaints, and the ICO shows its 256×256 image

#### Scenario: Animated SVG renders declaratively

- Given an SVG with SMIL (`<animate>`, `<animateTransform>`, `<animateMotion>`, or `<set>`), an SVG with CSS `@keyframes` animation, an animated SVG whose sampling exceeds the frame/time budget, and an SVG containing only a `<script>` that tries to animate an element
- When the user opens each in `Rendered` mode and switches one to `Source`
- Then the SMIL and CSS SVGs advance through multiple rendered frames while visible in `Rendered` mode, the over-budget SVG degrades cleanly to rendered frames so far or static frame 0, switching to `Source` stops animation repaint scheduling, and the script-only SVG executes no script and renders statically

#### Scenario: Unsafe or broken images

- Given a truncated PNG, a file named `.jpg` containing text, a 20 MiB image file, and a small file whose header declares 100000×100000 pixels
- When the user selects each
- Then each shows a clear safe message with the file size, no raw bytes are shown, and the app stays responsive

#### Scenario: Font sample

- Given valid `ttf`, `otf`, `woff` and `woff2` fonts
- When the user selects each
- Then the view shows the font's family and style names and the alphabet, digit and pangram samples rendered in that font at several sizes, and the font is not installed or used elsewhere in the app

#### Scenario: Broken font

- Given a corrupt `ttf` file and a font whose family name holds control and bidirectional-formatting characters
- When the user selects each
- Then the corrupt font shows a clear safe message, and the other shows a sanitized name, with the app staying responsive

#### Scenario: SVG rendered and source views

- Given an SVG file
- When the user selects it, switches to `Source`, edits the fill color without saving, and switches to `Rendered`
- Then it first shows rendered, the source is editable with the unsaved-changes indicator, the rendered view shows the edited color, and the file on disk is unchanged until the user saves

#### Scenario: SVG unsaved edits in rendered mode

- Given an SVG whose source has unsaved edits and the user has switched to `Rendered`
- When the user looks at the file view, presses Cmd/Ctrl+S, or tries to close the file view before saving
- Then the unsaved indicator and the Save control are shown in `Rendered` mode, the rendered view shows the edited source, Cmd/Ctrl+S saves it, and closing first shows the unsaved-edits prompt

#### Scenario: SVG cannot reach outside itself

- Given an SVG containing a script, an external image link, an external stylesheet reference and a reference to another file in the root
- When the user views it rendered
- Then no script runs, no network request is made, no other file is read, and the rest of the image renders or a clear message is shown

#### Scenario: Invalid SVG

- Given a file named `.svg` whose markup is malformed
- When the user selects it
- Then the rendered view shows a clear message and the `Source` view shows its text

### Requirement: Images in rendered documents

An image in a rendered document MUST be loaded off the UI thread, decoded with the bounded decoders of `Image, SVG and font view` (the same formats, 16 MiB per file, 16384 pixels per side and 128 MiB of decoded pixels), recognized by its content and not by its name or a declared type, and shown at the size `Rendered Markdown and HTML view` gives it, scaled down to fit the content width with its aspect ratio kept. An animated GIF, animated WebP, or declaratively animated SVG image (SMIL or CSS `@keyframes`) in a Markdown or HTML document MUST animate through its decoded or sampled frames while visible in the viewport, honoring its loop count and normalized frame delays, and MUST NOT schedule repaints while scrolled out of view, hidden, or after a finite repeat completes. All retained frames of an animated image, downscaled to displayed size (`<= 2048` pixels per side), MUST count against the document's 256 MiB decoded image memory budget, with an individual animated image capped at 32 MiB; when keeping multiple frames would exceed the per-image cap or the remaining document budget, the image MUST degrade cleanly to its first frame (or fewer frames within the cap) without raising the "some images were not loaded" note. An SVG image MUST be rendered as `Isolated SVG and font drawing` requires, so that it resolves no external, network or other-file reference, as `Image, SVG and font view` requires, and its text MUST be drawn with fonts bundled with Made only; that bundled-font text rule also applies to the SVG file view. While an image loads, its place MUST show its alternative text or a quiet placeholder; when it cannot be shown for any reason under this requirement, its place MUST show its alternative text, sanitized, with a broken-image mark, and the rest of the document MUST render normally. A decoded image MUST be retained only at its displayed size: it MUST be downscaled when decoded to at most the size at which the document shows it and at most 2048 pixels per side, and decoded again from its bytes only if it must be shown larger. When the bytes of a shown remote image are no longer kept and it must be shown larger, it MUST stay shown from the picture it has, scaled, and MUST NOT be requested again until the file view's Refresh, which requests it at most once within the same budgets and keeps the picture it has when that fails. Each document MUST stay within these budgets: at most 256 images, at most 256 MiB of decoded image memory, and at most 64 MiB of downloaded image bytes, counted as everything received on the connections (handshakes, headers and redirects included, also of fetches that fail), which each fetch in flight MAY exceed by up to 128 KiB, with only a small fixed number of fetches in flight, and at most 120 seconds of drawing under `Isolated SVG and font drawing`, of which at most 30 seconds that ended without a picture, the drawings ended because their image is asked for at another size included; an SVG that has not started when that much is spent is not drawn. The places that show one image MUST NOT end each other's drawing. Once a budget is reached, the remaining images MUST show their alternative text, and the document MUST show one quiet note that some images were not loaded.

A local image source, a relative path or a path beginning with `/`, MUST resolve against the document's folder, or for a leading `/` against the owning root, after percent-decoding and with any query or fragment removed, and MUST be read only when it resolves under the canonical path guard to a regular file inside the owning root; a path outside the root, a symlink whose target is outside the root, an absolute host path such as `C:\…`, and a `file:` URL MUST NOT be read. After the explorer renames or moves the open document, or a folder above it, its relative images MUST resolve against its new folder: the local ones are read again there, those that cannot be read show their alternative text, and loaded remote images stay shown without a new request. A `data:` URL MUST be accepted only when its media type is an image type and its decoded bytes are within the 16 MiB limit. Every other scheme, including `javascript:`, MUST NOT be loaded.

A remote image, an absolute `http` or `https` URL, MUST be loaded automatically, with no prompt, when the row that holds it is first laid out, which is when it is on screen or close to it; an image whose row was never laid out MUST NOT be requested. These rules apply: a URL with user information, control, whitespace or bidirectional-formatting characters, or longer than 2048 bytes, MUST NOT be requested; the host name MUST be resolved by Made, every resolved address MUST be checked, and the connection MUST be made only to an address that passed the check; an address that the IANA IPv4 or IPv6 Special-Purpose Address Registry marks as not globally reachable, which includes loopback, link-local, private-network (RFC 1918 and unique-local), the deprecated IPv6 site-local range `fec0::/10`, carrier-grade NAT, unspecified, benchmarking, reserved and documentation ranges, together with multicast and broadcast addresses and the IPv4-mapped and IPv4-embedded IPv6 forms of any refused IPv4 address, MUST NOT be contacted, and an image whose host resolves only to such addresses MUST fail; a URL whose port is on the bad-port list of the WHATWG Fetch standard MUST NOT be requested; Made MUST NOT use a system or environment proxy for these requests, so the address check cannot be bypassed; at most 5 redirects MUST be followed, each target passing the same URL, scheme, port and address checks before it is requested; a redirect to any other scheme, and a redirect from `https` to `http`, MUST fail; `https` MUST validate certificates; a request MUST carry no cookie, credential, authorization header or referrer, MUST NOT store cookies, and MUST identify itself only as Made, without user, machine, workspace or project details; a response body MUST be bounded to 16 MiB counted after any content decoding (such as gzip), and nothing beyond that bound MUST be read or decoded; a request MUST be abandoned when 15 seconds have passed since it started, covering name resolution, connection, every redirect hop and the body, and its bytes MUST count against the document's download budget, while an image reused from the session cache MUST NOT count against it; a non-success status or a body that is not a supported image MUST fail. The URL is sent only to the host it names; no file content travels with it. Loaded remote images MUST be kept only in memory for the running application, bounded in total, shared between documents by URL, and never written to disk; the file view's Refresh MUST retry images that failed, requesting a remote one again only when its bytes are not kept or were found to be no image that can be shown. For an SSH workspace, remote images MUST be requested by the client, never by the server, and local images MUST be read on the server through a bounded document-image read under the 16 MiB media cap, not limited to media extensions under SSH-03.

#### Scenario: Animated images play while visible in rendered documents

- Given a Markdown document and an HTML document containing an animated GIF, an animated WebP, a finite-repeat animated GIF, and a declaratively animated SVG, plus an animated image whose full frames exceed the 32 MiB per-image cap
- When each document is rendered with the images visible in the viewport, scrolled so an animated image leaves the viewport, and hidden
- Then each visible animated image advances through its frames while visible, the finite-repeat image stops on its final frame without scheduling further repaints, all retained frame pixels count against the document's 256 MiB decoded budget, the over-cap image degrades cleanly to fewer frames or frame 0 without showing the "some images were not loaded" note, and an animated image that is scrolled out of view or in a hidden tab does not advance or schedule repaints

#### Scenario: Local relative image

- Given `docs/guide.md` containing `![Logo](img/logo.png)`, `![Root](/assets/a.png)` and `<img src="img/logo%20dark.png">`, with those files inside the root
- When it is rendered
- Then each image shows, resolved against `docs/` for the relative paths and against the root for `/assets/a.png`, with the percent-encoded name decoded

#### Scenario: Image outside the root is refused

- Given a rendered document referencing `../../outside.png` that resolves outside the root, a symlink inside the root to an image outside it, `file:///etc/hosts`, `C:\Windows\x.png` and `javascript:alert(1)`
- When it is rendered
- Then none of them is read or loaded, each place shows its alternative text with a broken-image mark, and the rest of the document renders

#### Scenario: Remote badge images load automatically

- Given a README with three `https://img.shields.io/...` SVG badges and an `https://` PNG screenshot
- When the user opens it rendered with network access
- Then the images load without a prompt and show in place, the badge text is drawn, and opening the same README again in another tab reuses the loaded images without new requests

#### Scenario: Remote image to a private address is refused

- Given images whose URLs are `http://127.0.0.1/a.png`, `http://localhost/a.png`, `http://169.254.169.254/latest`, `http://10.0.0.5/a.png`, `http://100.64.0.1/a.png`, `http://198.18.0.1/a.png`, `http://[::1]/a.png`, `http://[::ffff:192.168.1.1]/a.png`, `http://[64:ff9b::a00:1]/a.png`, `http://[2002:c0a8:101::1]/a.png`, `http://[fc00::1]/a.png`, a public host name that resolves to `192.168.1.10`, a public host on port 25, and a public URL that redirects to `http://127.0.0.1/a.png`
- When the document renders
- Then no connection is made to any of those addresses, each image shows its alternative text, and the rest of the document renders

#### Scenario: Redirects are bounded and re-checked

- Given a remote image that redirects six times, one that redirects to `file:///etc/passwd`, an `https` image that redirects to an `http` URL, and one that redirects twice to a valid public image
- When the document renders
- Then the first three fail and show their alternative text, and the fourth loads

#### Scenario: Huge and invalid images

- Given a remote image whose body is 20 MiB, a gzip-encoded response of 100 KiB that decodes to 1 GiB, a remote PNG whose header declares 100000×100000 pixels, a remote URL that returns HTML with status 200, a remote image that never finishes sending, a chain of four redirects that each wait 5 seconds, and a `data:text/html` image source
- When the document renders
- Then no more than 16 MiB of the first is read, no more than 16 MiB of the gzip response is decoded, the never-finishing request and the slow redirect chain are each abandoned 15 seconds after they started, each shows its alternative text, and the app stays responsive

#### Scenario: Requests carry nothing identifying

- Given a capturing test server treated as a public address, and `HTTP_PROXY` and `HTTPS_PROXY` set in Made's environment
- When a document with an image from that server renders
- Then the request goes directly to the server, carries no cookie, authorization or referrer header, and its user agent names only Made

#### Scenario: Offline rendering

- Given no network access and a README with remote images
- When the user opens it rendered, then restores network access and activates Refresh
- Then the document renders at once with alternative text in place of the remote images, and after Refresh the images load

#### Scenario: Image limits per document

- Given a Markdown file with 300 distinct small remote images, a second file with 40 remote images of 2 MiB each, a third file with 20 local 4000×4000 images shown at 400 px wide, a fourth file with 40 local SVGs that each would draw for a minute, followed by a PNG, and a fifth file that shows each of several such SVGs at two sizes and in a list
- When each is rendered
- Then the first loads at most 256 images, the second stops downloading at the 64 MiB budget, the remaining images of both show their alternative text with one quiet note that some images were not loaded, the third keeps each image at no more than its displayed size and within 256 MiB of decoded image memory, and the fourth draws no further SVG once 30 seconds of drawing ended without a picture, shows its PNG, and shows the same note, and the fifth ends with every SVG failed or not drawn, within the same 30 seconds, with one drawing process per SVG and not one per frame

#### Scenario: Remote workspace images

- Given an SSH workspace whose README references a local `assets/icon.png` and a remote `https://` badge, and a capture of the server's network activity
- When the user opens the README rendered
- Then the local image is read on the server through a bounded document-image read under the 16 MiB media cap, not limited to media extensions, the badge is requested by the client, and the server makes no request to the badge host

#### Scenario: Images load as their rows are laid out

- Given a long Markdown file with a remote image at its top and another 500 rows below, and a capture of Made's requests
- When the user opens it rendered, waits, and then scrolls to the end
- Then only the first image is requested before the scroll, and the second one is requested without a prompt when its row is laid out

#### Scenario: Open document is renamed or moved

- Given `docs/guide.md` open and rendered with `img/logo.png` shown from `docs/img/logo.png`, a remote image shown, and a different `guides/img/logo.png`
- When the user moves `docs/guide.md` to `guides/` in the explorer
- Then the logo of `guides/img/logo.png` is shown, the remote image stays shown without a new request, and after a move to a folder without that image its place shows the alternative text

#### Scenario: Larger picture of an image that is no longer kept

- Given a shown remote image whose bytes were dropped from the in-memory cache by other images
- When the pane grows so the image is shown larger, and the user then activates Refresh
- Then the image stays shown, scaled, with no request before Refresh, and Refresh requests it once and shows it at the larger size

### Requirement: Isolated SVG and font drawing

An SVG shown in a file view, an SVG image of a rendered document and a font shown in a file view MUST be parsed, measured and drawn only in a separate process of Made, the drawing process, on the machine Made runs on, whether the bytes are local, downloaded, from a `data:` URL or read over SSH. Made's own process MUST NOT parse or draw them, with no exception or fallback: when the drawing process cannot be started, ends without an answer or answers with anything invalid, Made MUST show the reason in the file view, in plain words and for a font with the file size, with an SVG's source still available, or the alternative text with the broken-image mark in a rendered document. Recognizing that bytes are an SVG, and the icons and fonts that ship inside Made, are not affected.

The drawing process MUST be Made's own installed program, needing no further file in a package, and MUST show no window. It MUST NOT read or write app data, workspace files or preferences, register as a running instance of Made, run update, install or agent steps, start another process, or use the network. It MUST receive only the bytes of the one SVG or font and the size to draw at, and for a rendered-document SVG the maximum pixel bytes allowed for multi-frame animation, and MUST NOT be given Made's environment beyond what the operating system needs to start a program, Made's working folder or Made's open files; on Windows a handle that Made itself marked inheritable at that moment is the one exception. No path, URL or name of the user, machine, workspace or project is given to it. Its limits MUST be in force before it receives any of those bytes. Each drawing process draws one SVG or font (one or more sampled frames for a declaratively animated SVG) and ends.

A drawing MUST be ended when 5 seconds have passed since its process received the request, or when it asks for more than 512 MiB of memory, or when it needs more stack than it has; none of these may end or stall Made or show an error dialog, and on macOS and Linux none may leave a crash report or core file; an entry in the Windows error-reporting log is allowed. At most three drawing processes MUST exist at once in the whole app, at most one of them for file views. The file view that is shown MUST go first: the drawing of a file view that is no longer shown MUST be ended and done again when that view is shown, so that a shown SVG or font is refreshed within the time `Image, SVG and font view` requires whatever other file views asked for. A drawing that has to wait for its turn MUST NOT fail for it, and the wait MUST NOT count toward its 5 seconds. However many drawings failed before, a later one MUST be drawn. A drawing process MUST be ended, without waiting for its 5 seconds, when the file view or document that asked for it closes, when its image is no longer named, or when a newer source or size replaces its request, which a size does once no place shown asks for the old one and the image is not shown yet; when Made exits, crashes or is killed, its drawing processes MUST end too, at once where the operating system reports it and in every case within 20 seconds.

What the drawing process answers is untrusted: Made MUST accept only a picture (or bounded sequence of frames for an SVG) within the size it asked for and with exactly the length that size and frame count have, within 2048 pixels per side for an SVG (1024 pixels per side when a file-view SVG returns multiple frames), at most 90 frames and 32 MiB of total pixels across all frames for an animated SVG (and, when `frame_count > 1`, within the caller's `max_anim_bytes` cap for a document SVG), a valid repeat count (`Infinite` or `Finite(n)` with `n >= 1`), and 4096 pixels per side and 32 MiB with exactly 1 frame for a font, a finite natural size within 16384 per side, and names bounded, sanitized and shown as plain text; every reason shown is a text of Made's own. Frame delays in multi-frame SVG answers MUST be normalized (delays below 20 ms become 100 ms, capped at 60 s). A build is the same when its version and the number of its drawing protocol (version 2) are the same. When Made's program was replaced, as by an update, and no longer is the same build, Made MUST NOT send it the bytes and MUST say that Made has to be restarted to show the file. A failure that is not the content's, such as a drawing process that cannot be started, MUST NOT drop a downloaded image from the in-memory cache.

A font sample MUST be shown as the picture the drawing process drew, with the texts and sizes `Image, SVG and font view` requires, wrapped to the width of the view at its display scale, and drawn again when either changes, with the earlier picture kept meanwhile; in a view wider than the picture bound the sample is drawn at the bound and scaled. Made's own process MUST NOT lay out text with a font file the user opened. A font that could not be drawn MUST NOT be tried again for another width or scale, only after the file changed or Refresh.

#### Scenario: Animated SVG draws frames only in the drawing process

- Given a declaratively animated SVG, a static SVG, a font request, and forged drawing-process answers with frame count 0, frame count > 90, font frame count > 1, multi-frame `Ask::View` side > 1024, invalid repeat tag or `Finite(0)`, and multi-frame total bytes exceeding the allowed cap
- When each is handled by the drawing protocol
- Then the animated SVG evaluates SMIL and CSS animations and rasterizes all frames solely inside the drawing process under protocol v2, the static SVG returns exactly 1 frame with zero animation sampling overhead, and every invalid multi-frame answer is rejected before pixel allocation

#### Scenario: Hostile SVG ends only its own drawing

- Given in turn, as a file view and as an image of a rendered document, SVGs with: 200,000 nested groups, also inside an entity hidden from a simple scan by a comment in the document type; 12,000 patterns, markers and `feImage` filters that each refer to the next; nested markers and nested patterns 12 levels deep with 10 uses each; `use` elements and entities that multiply; and filters and layers that need gigabytes
- When each is shown
- Then Made keeps running and answering input, each shows its reason or its alternative text within the limits, Made's memory does not grow by what the drawing asked for, no error dialog appears and, on macOS and Linux, no crash report, and the next ordinary SVG is shown

#### Scenario: Hostile SVGs do not disable later ones

- Given a rendered document with four SVGs of nested patterns that each hold the processor, followed by two ordinary SVG badges and a PNG, and a second document with an ordinary SVG
- When the first is opened and then, while it loads, the second
- Then at most three drawing processes exist at any moment, the badges and the PNG are shown after the four have shown their alternative text, the SVG of the second document is shown without waiting for all of the first, and no drawing process is left

#### Scenario: Hostile font

- Given a 1.1 KB font whose composite glyphs refer to each other so that the work doubles per level, a CFF font whose outlines call subroutines the same way, a font with 65,535 long `name` records, and a small WOFF2 that expands to gigabytes, each opened locally and over SSH
- When the user opens each, resizes the pane and zooms
- Then the UI thread stays responsive, each shows a message with the file size or its sample within the limits, a failed one is not drawn again by the resize or the zoom, and an ordinary font opened next shows its sample

#### Scenario: Drawing process reaches nothing

- Given Made started with a secret in its environment, an open workspace and a private home, and a probe of a drawing process that records its environment, working folder, open files, and the files and connections it makes
- When an SVG and a font are shown
- Then the drawing process has no variable of Made's environment but those needed to start a program, its working folder is not the workspace, it holds only its own input, output and error output besides what the operating system maps to load a program and, on Windows, a handle that Made itself marked inheritable at that moment, it creates no file and connection, and no window or second running instance appears

#### Scenario: Closing ends the drawing

- Given an SVG file view and a rendered document that each draw an SVG that takes 5 seconds
- When the user closes the first, edits the second so the image is no longer named, and in a third case types in the SVG's source while it draws
- Then each drawing process ends at once and the newest source is the one drawn

#### Scenario: Shown file view goes first

- Given one tab whose file view draws an SVG that takes 5 seconds, and another tab whose file view shows a font
- When the user switches to the font's tab and the font file changes on disk
- Then the new font shows within 1 second, the SVG's drawing is ended, and it is drawn again when its tab is shown

#### Scenario: Made is killed while it draws

- Given a drawing that takes 5 seconds
- When Made is killed
- Then the drawing process ends at once, and in every case within 20 seconds

#### Scenario: Drawing process cannot be used

- Given in turn that Made's program was removed, that it was replaced by another build, and that the operating system refuses to start a process
- When the user opens an SVG, a font and a rendered document with a local and a remote SVG
- Then each file view says why, after a replacement that Made has to be restarted, the SVG's source stays available, the images show their alternative text, nothing is drawn in Made's own process, and once a process can be started again Refresh shows the remote image without a new request

#### Scenario: Invalid answer

- Given a drawing process that answers with a size larger than asked, zero, a length that does not fit its size, a natural size that is no number, a name with control and bidirectional-formatting characters, part of an answer, and nothing at all
- When Made reads each
- Then none is shown as a picture, Made allocates no more than the asked size needs, the name is shown sanitized, and Made keeps running

#### Scenario: Ordinary SVGs and fonts look as before

- Given shields.io-style badges, the repository icon, an SVG with text, an SVG with 24 full-canvas layers, and `ttf`, `otf`, `woff` and `woff2` fonts
- When each is shown, at display scales 1 and 2
- Then each SVG shows its drawing with bundled-font text at its displayed size, the font view shows its names and samples at several sizes wrapped to the pane, and a document with ten badges shows them all
