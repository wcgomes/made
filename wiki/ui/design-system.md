# Design System

Made uses the implemented **Calm Editor** visual system: quiet dark chrome, one mint-green accent, layered surfaces, and high-contrast reading surfaces. The terminal is the hero; chrome recedes. The normative visual contract is [`specs/made-ui-ux.md`](../../specs/made-ui-ux.md). Implementation lives in [`theme.rs`](../../crates/made-app/src/theme.rs) and the views under [`crates/made-app/src`](../../crates/made-app/src).

## Intent

- Depth comes from layered tonal surfaces, 1px borders, 4px window gutters, and one soft painted shadow on the Explorer glass — not gradients or glows.
- One accent (mint green) marks the wordmark initial, primary action, focus, spinner, and splitter drag. Semantic teal/amber/red/blue mark a single status; success is a cooler teal than the accent. The lanes of the commit graph and the text of chat answers are the places with further colors; contract of the lanes: `Commit graph` in [`specs/made-ui-ux.md`](../../specs/made-ui-ux.md).
- Terminal and preview are high-contrast reading surfaces. The terminal card is glass on the primary screen and opaque in alternate-screen TUI mode; preview stays fully opaque. The header paints no band. Workspace-tab fills follow the [UI spec](../../specs/changes/archive/20261029-made-ui-ux-v1/spec.md). Selected-tab stroke follows the same spec. Explorer and the primary terminal card are the in-app glass surfaces.
- Hover and selection share one borderless fill language across header icons, Explorer rows, and Open workspace rows. Selected-tab stroke follows the [UI spec](../../specs/changes/archive/20261029-made-ui-ux-v1/spec.md); selection still changes fill and text opacity.
- Workspace tabs look editor-like: a shared 16px leading icon paints the terminal glyph on shell tabs and the vendored OpenCode SVG on active OpenCode tabs, one status dot at the tab corner shows busy (pulsing `ACCENT`), attention (`WARNING`), and idle (`TEXT_TERTIARY`), and the wordmark keeps its reserved 24px wide / 18px compact gaps before the right icon group with no divider ([UI spec](../../specs/made-ui-ux.md)). The header wordmark opens About, which reveals diagnostics on demand; OpenCode session detection remains headless, with no session-map UI while a dedicated all-TUI sessions screen is planned.
- No routine status bar, degraded banner, shell-running pill, path row, version row, empty preview, or session-map chrome.

## Core colors

| Token | Value | Use |
|---|---|---|
| `BG_CLEAR` | `rgba(10,11,14,215)` | Window clear/gutter without native effect; darker fallback for bright desktops. |
| `BG_CLEAR_NATIVE` | `rgba(10,11,14,135)` | Window clear when a native backdrop is applied. |
| `BG_CLEAR_SOLID` | `#0A0B0E` | Opaque window clear fallback. |
| `BG_CHROME` | `#14161B` | Opaque chrome fallback and focus gap. |
| `BG_TERMINAL` | `#0B0D10` | Opaque terminal canvas; alternate-screen TUI surface. |
| `BG_TERMINAL_GLASS` | `rgba(11,13,16,160)` | Primary-screen terminal card; sole primary terminal glass layer. |
| `BG_CARD` | `#171A20` | Preview, diagnostics, opaque card fallback. |
| `BG_HEADER` | `#14171C` | Opaque non-glass headers. |
| `BG_DEEP` | `#12151A` | Diagnostics log, preview gutter. |
| `BG_ELEVATED` | `#1B1F26` | Secondary buttons, chips, tooltips. |
| `BG_HOVER` | `#1D2129` | Row, icon and ghost-button hover; not outlined buttons or workspace tabs. |
| `BG_SELECTED` | `#222A35` | Selected row/icon/path-chip fill; not workspace tabs. |
| `BG_TAB_IDLE` | `rgba(0,0,0,84)` | Inactive workspace-tab fill. |
| `BG_TAB_HOVER` | `#151C18` | Workspace-tab hover fill; selected tabs keep their selected fill. |
| `BG_TAB_SELECTED` | `#1B231F` | Opaque selected workspace-tab fill. |
| `BG_CARD_GLASS` | `rgba(23,26,32,188)` | Explorer card fallback; no native backdrop. |
| `BG_CARD_GLASS_NATIVE` | `rgba(23,26,32,24)` | Explorer card over an applied native backdrop. |
| `BG_HEADER_GLASS` | `rgba(20,23,28,194)` | Explorer header fallback; no native backdrop. |
| `BG_HEADER_GLASS_NATIVE` | `rgba(20,23,28,32)` | Explorer header over an applied native backdrop. |
| `BORDER` | `#262B34` | Card borders and decorative separators. |
| `BORDER_HEADER` | `#20252D` | Header dividers inside cards. |
| `BORDER_CONTROL` | `#5E697B` | Control boundary and splitter hover capsule; never rely on `BORDER` alone. |
| `TEXT_PRIMARY` | `#E6E8EC` | Titles and active values. |
| `TEXT_SECONDARY` | `#BCC2CC` | Body and default labels. |
| `TEXT_TERTIARY` | `#9AA2B0` | Section labels, paths, metadata. |
| `TEXT_DISABLED` | `#7A8494` | Disabled only. |
| `ACCENT` | `#8BD5A7` | Wordmark initial, primary action, focus accent, spinner, splitter drag. |
| `ACCENT_HOVER` | `#A3E3BA` | Accent hover. |
| `ACCENT_PRESSED` | `#72BF8E` | Accent pressed. |
| `ACCENT_TEXT` | `#08140D` | Text on accent. |
| `ACCENT_TINT` | `#26352C` | Accent-tinted inset surfaces; hover of outlined and launch buttons. |
| `SUCCESS` | `#4FCFA8` | Connected, running, read-only; cool teal, distinct from the mint accent. |
| `WARNING` | `#E9B872` | Degraded, busy, attention, exited. |
| `ERROR` | `#E58A8A` | Error, workspace-tab close hover, hover of an icon that removes, cancels or ends something (`icon_action_toned`; one that confirms takes `ACCENT`), unsupported, failed. |
| `INFO` | `#8FB8E8` | Unread, informational. |
| `INFO_BAND` | `#2B415E` | Information to be noticed while it holds, without looking like a warning: the peek strip, with its edge, icons and button in `INFO`. |
| `FOCUS` | `#B8F0C9` | Focus ring. |
| `TERMINAL_CURSOR` | `#D7DDE7` | Terminal cursor; neutral terminal foreground, not the accent. |
| `SCROLL_TRACK` | `#14171D` | Terminal track only while the bar is hovered or dragged. |
| `SCROLL_THUMB` | `#626C7D` | Floating scrollbar thumb. |
| `SCROLL_THUMB_HOVER` | `#7A8494` | Thumb on bar hover or drag. |

Tints are opaque precomposited colors, not alpha fills. The persistent alpha surfaces are the window clear, Explorer card/header, primary-screen terminal card, the card of a chat, and idle workspace tabs. Hover and selected workspace tabs are opaque fills. The header itself paints no band. Inactive workspace tabs use `TEXT_SECONDARY` at 0.72 opacity; inactive header icons use `TEXT_TERTIARY` at 0.80 opacity; hover and selection restore full opacity.

## Glass and native backdrop

| Surface | Alpha |
|---|---:|
| Window backdrop/gutter, no native effect | 215/255 |
| Window backdrop/gutter, native applied | 135/255 |
| Floating workspace header | 0 (no band) |
| Hover workspace tab | 255 (`BG_TAB_HOVER`) |
| Selected workspace tab | 255 (`BG_TAB_SELECTED`) |
| Inactive workspace tab | 84/255 black |
| Explorer card, no native backdrop | 188/255 (`BG_CARD_GLASS`) |
| Explorer card, native applied | 24/255 (`BG_CARD_GLASS_NATIVE`) |
| Explorer header, no native backdrop | 194/255 (`BG_HEADER_GLASS`) |
| Explorer header, native applied | 32/255 (`BG_HEADER_GLASS_NATIVE`) |
| Terminal card, primary screen | 160/255 (`BG_TERMINAL_GLASS`) |
| Terminal card, alternate screen | 255 (`BG_TERMINAL`) |
| Card of a chat, no native backdrop | 188/255 (`BG_CHAT_GLASS`) |
| Card of a chat, native applied | 120/255 (`BG_CHAT_GLASS_NATIVE`) |
| Open workspace card | Explorer card pair (188 fallback, 24 native); inner fields, rows, pills and buttons opaque |
| Preview, diagnostics, tooltip, toast | 255 |

The Explorer card/header fills are conditional: `BG_CARD_GLASS` 188/255 and `BG_HEADER_GLASS` 194/255 when no native backdrop is applied (off, unsupported, or failed), or `BG_CARD_GLASS_NATIVE` 24/255 and `BG_HEADER_GLASS_NATIVE` 32/255 when the status reports a macOS HudWindow or Windows 11 Acrylic effect. Both pairs use the same RGB values and keep the border and shadow unchanged (with no inner top highlight); the native pair lets the material read through, while the fallback pair preserves legibility without blur.

macOS arm64 1280×800 native Explorer tint was visually approved by the user on 2026-10-28. With `MADE_NATIVE_BACKDROP=off`, the Explorer card/header rendered as 17,22,28 / 18,23,29 with primary text 196,201,210 and tertiary header text 128,134,147; primary/tertiary contrast measured 10.93:1 and 4.93:1, so it passed and the fallback was not darkened. Native Explorer tint contrast remains uncertified.

The primary-screen terminal card paints `BG_TERMINAL_GLASS` (160/255) as its sole glass layer. Workspace tabs do not use Explorer glass. Fills follow the [UI spec](../../specs/changes/archive/20261029-made-ui-ux-v1/spec.md). Selected-tab stroke follows the same spec. The workspace header paints no band fill, border, shadow, or highlight and floats directly over the clear/native backdrop. `BG_CLEAR` then renders as a solid `#0A0B0E` backdrop while the rest of the UI is unchanged. The no-native clear alpha is 215/255, while the native-effect clear stays 135/255; Xvfb without a compositor cannot visually validate blending over a light desktop, so the tokens are asserted by tests.

The card of a chat is darker than the Explorer by the user's choice, in the neutral tone of the terminal: green and blue tones muddied the colors behind the window, and below about 40% the hint in the message field falls under 4.5:1 over a light desktop (computed over an assumed material, not measured).

The colors of text in a chat answer are few by the user's choice of 2026-12-29, among pictures of the real app: soft cyan inline code, and since 2026-12-30 nothing else (the soft blue headings chosen with it did not please in use). Inline code in mint read as links; coral read as errors; amber bold text was heavy and means a warning elsewhere; mint list marks were tried and refused. Contract: CV-04 in [`specs/chat-view.md`](../../specs/chat-view.md).

Never stack the same translucent glass fill twice. On the primary screen the terminal card owns the only glass layer in the terminal surface: the body adds no second translucent fill, and there is no session strip. A card+body double composite raises effective alpha from 160/255 to ~219/255 and creates a visible seam; overlays must be opaque or absent. In alternate-screen TUI mode (`ALT_SCREEN`, used by OpenCode/vim/less) the terminal card, body, and chrome switch to opaque `BG_TERMINAL` 255/255.

`made-platform::native_backdrop` optionally layers an OS material behind the window:

- **macOS:** `NSVisualEffectView` HudWindow vibrancy, active state, inserted into the content view's superview directly below the content view ([source](../../crates/made-platform/src/native_backdrop.rs)). AppKit composites subviews above the parent view's layer, so a content-view subview would cover the wgpu `CAMetalLayer` and hide the UI.
- **Windows 11:** system Acrylic through the documented DWM backdrop API, on 22H2 (build 22621+) only; older builds use in-app glass. Native resize/drag performance is unverified; see the [ADR 0003 amendment](../decisions/0003-in-app-glass-native-backdrop.md).
- **Linux/unsupported compositor/failure:** `InAppGlass` with `applied=false` and an honest reason.
- `MADE_NATIVE_BACKDROP=auto` (default, including unset/unrecognized values) attempts the effect once on the first UI frame; `off` skips it. There is no retry or runtime material switch.
- The clear color uses alpha 135 only when the status says the native effect was applied.
- macOS arm64 HudWindow vibrancy and UI rendering were manually verified natively on 2026-10-28 in windowed, resized, and fullscreen states; Phase 15's exact glass alpha values and Phase 16's conditional Explorer tokens are headless/token-verified. The 1280×800 native Explorer tint was visually approved by the user on 2026-10-28; post-fix native terminal pixel parity and native contrast certification remain pending (the display was locked for the post-fix capture). Full native macOS UX remains pending, Windows remains compile-checked only, and Linux Xvfb confirms the fallback.

`TRANSLUCENT_WINDOW` in [`theme.rs`](../../crates/made-app/src/theme.rs) is the transparency kill switch. When false, the window is opaque and uses no native backdrop. The UI has no OS branch; platform selection stays in `made-platform`.

## Typography

UI text uses bundled egui fonts: **Ubuntu-Light** proportional and **Hack** monospace. Ubuntu-Light has one weight, so `.strong()` changes color rather than weight. Hierarchy comes from size, color, and letter spacing.

The text coverage curve is chosen per frame from `ctx.pixels_per_point()` by `theme::sync_text_color_transfer` / `theme::text_color_transfer` in [`theme.rs`](../../crates/made-app/src/theme.rs). Below 1.5 ppp (1x, 125%) it uses `LOW_DPI_TEXT_COLOR_TRANSFER` = `Gamma(0.8)`, because egui's dark default `TwoCoverageMinusCoverageSq` makes 1–2 px stems look bold; at ≥1.5 ppp (150%+, Retina) it keeps egui's dark default. Selection is OS-independent and uses effective ppp, so egui zoom counts; this is deliberate, since glyphs are rasterized at effective ppp. In egui 0.37 changing `visuals.text_options` rebuilds the font atlas on the next pass, so writes are guarded by an equality check against `global_style()`.

The terminal grid uses egui family `Name("terminal")` (`TERMINAL_FACES`, `install_terminal_font` in [`render.rs`](../../crates/made-app/src/render.rs), called from `theme::install`), identical on every OS. Face order: bundled **DejaVu Sans Mono** subset (2.37), bundled **Iosevka Term Extended Regular** symbols-only subset (v34.9.1, OFL) for ⏵ ⏺ ⎿ and Powerline, then egui's Monospace chain (Hack, Ubuntu-Light, egui-icons), then eframe's system fonts. Assets and licenses live in `crates/made-app/assets/terminal-font/`, regenerated by `scripts/subset-terminal-fonts.sh`. Not user-configurable. Rationale and rejected alternatives: [ADR 0010](../decisions/0010-bundled-dejavu-terminal-font.md).

- Cell at 13pt: 7.83 × 15.125pt, same as Hack. DejaVu lacks `USE_TYPO_METRICS`, so egui uses its hhea metrics.
- DejaVu covers 24 of 27 Claude Code symbols, the Iosevka subset the other 3; none fall through to Hack or system fonts.
- Non-ASCII glyphs from a fallback face are centered in their cell(s), shrunk if more than 1% wider, and placed on the primary baseline, snapped to device pixels. ASCII and primary-font glyphs draw unchanged.
- Box drawing, blocks, braille (absent from DejaVu), ✕ ✖, and spinner squares ■ ⬝ are drawn as cell geometry; ✗ ✘ come from DejaVu.
- Residuals: DejaVu's ✻ ✳ ✽ are slightly heavier than its text; Iosevka's ⏺ sits slightly smaller and 1px higher than DejaVu's ●; egui's app-wide text alpha curve renders edges darker than CoreText.

| Role | Size / line | Family |
|---|---:|---|
| Brand `MADE` | 14 / 18, tracking 1.8 | Hack |
| Workspace tab, selected | 13.0 / centered | Ubuntu-Light |
| Workspace tab, inactive | 12.5 / centered | Ubuntu-Light |
| Body | 12.5 / 18 | Ubuntu-Light |
| Button | 12 / 16 | Ubuntu-Light |
| Section label | 10.5 / 14, uppercase, 0.6 tracking | Ubuntu-Light |
| Meta | 10.5 / 15 | Ubuntu-Light |
| Micro | 10 / 14 | Ubuntu-Light |
| Terminal | 13.0 / 15.125 | DejaVu Sans Mono |
| Preview code | 13.0 / 18 | Hack |
| Preview line number | 10.5 / 18 | Hack |
| Diagnostics value/log | 10.5 / 16 and 15 | Hack |

No text below 10px. `Style.text_styles`: Small 10.0, Body 12.5, Button 12.0, Heading 20.0, Monospace 13.0. Card titles are section labels, not `Heading`. The selected tab label is 13.0px versus 12.5px inactive; this small size difference is the non-color selection cue and does not change tab width or animate layout.

## Spacing, radii, and motion

- Base rhythm 4pt, practical spacing 8pt. Spacing scale: 2, 4, 6, 8, 10, 12, 16, 20, 24, 32.
- Window gutter 4; terminal↔Explorer pane gap 4 (`pane_gap`; `gap` 8/6 for other spacing); workspace strip and tabs 26/24, centered in a 38/34 header band (6/5 above and below); card content top 38/34; card header 34/30; card content padding 12/10; tree row 24 (Explorer and Open workspace); workspace-tab radius 6; buttons 26–28; interactive targets at least 24×24.
- Global spacing: `item_spacing(8,6)`, `button_padding(10,4)`, `interact_size(28,26)`, `window_margin 14`, `indent 14`, `tooltip_width 320`, `animation_time 0.12`.
- Header geometry: the row spans gutter..width-gutter with no extra horizontal padding; tabs start at the card/window content left edge (macOS: after the traffic lights; Windows/Linux: the icon group ends before the caption buttons, see [Layout and Controls](layout-and-controls.md#integrated-title-bar)); the wordmark sits before the right icon group with a reserved 24/18 strip-side gap and an exact 24/18 icon-side gap; the last icon’s 26/24 target, selected/hover fill, and focus ring all end exactly at the card right (`content.right`) with no gutter overhang on macOS; the 14px glyph stays centered in its target with normal optical padding.
- Floating scrollbars are overlay-only: 8px expanded bar, 3px thin thumb, 24px minimum handle, and zero allocated width. They are hidden at rest, fade in on scroll-area hover, and expand with a faint track only on bar hover or drag.
- Shadows: `SHADOW_FLOAT` for floating overlays, `SHADOW_POPUP`, `SHADOW_TOAST`, and `GLASS_SHADOW` for the Explorer card/header. `GLASS_SHADOW` matches the card's edges and radius with only a 2 px band below, and the glass header is inset 0.5 px: the translucent fill made the earlier offset shadow bleed at the corners. The floating header/selected tab and terminal/preview cards have no shadow.
- Motion is limited to spinners, the terminal cursor blink (~530 ms on/off only while focused and when the terminal reports a blinking style), hover-triggered scrollbar fades (~120–160 ms), the Explorer splitter fade (~0.14 s), the Explorer hide/show width transition (~150 ms, quadratic ease-out), the About diagnostics fade/height reveal (~220 ms), the tab-drag ghost lift (~0.12 s), the group-drop preview fade (~0.12 s), the group focus-swap crossfade (~0.18 s), the turning globe and pulsing dot while an agent uses its browser, the arrival of the words that say so (0.2 s), the call that goes up into the line of its block in the chat (0.18 s), and standard control animation. Tabs never animate width; the close X is hidden at rest, appears on hover/focus at a fixed size, and never changes its 24×24 hit rect. No essential information exists only in motion.
- The terminal cursor uses `TERMINAL_FOREGROUND` `#D7DDE7`, not the mint accent, so mint stays interaction chrome. A steady reported style or an unfocused pane keeps the cursor steady and visible; input resets the pane's stable blink epoch to the on phase, and the view schedules a repaint only at the next phase boundary instead of adding an idle 16 ms loop.

## Contrast and interaction

Key opaque-surface ratios: primary/card 14.21:1; secondary/card 9.73:1; tertiary/card 6.78:1; accent/card 10.10:1; accent text/accent 10.91:1; success/success tint 7.12:1; focus/card 13.56:1; terminal foreground/background 14.15:1; control border/card 3.14:1. `BORDER` is decorative and never the sole boundary of an interactive control. Native glass/blur contrast is not certified.

| Element | Rest | Hover | Selected/Active |
|---|---|---|---|
| Workspace tab | `BG_TAB_IDLE`; `TEXT_SECONDARY` 12.5px at 0.72 | `BG_TAB_HOVER`; primary label | `BG_TAB_SELECTED`; `TEXT_PRIMARY` 13.0px; stroke in the [UI spec](../../specs/changes/archive/20261029-made-ui-ux-v1/spec.md); no underline or dot |
| Workspace tab close | hidden; 24×24 target reserved | visible at fixed 14px; no fill; `ERROR` glyph on direct X hover; parent tab uses its hover fill (selected keeps `BG_TAB_SELECTED`); “Close workspace” suppresses the parent path tooltip | n/a |
| Open workspace `+` | tab-strip icon; tertiary at 0.80; focus ring; Enter/Space | `BG_HOVER`; primary | n/a |
| Header icon | transparent; `TEXT_TERTIARY` at 0.80 | borderless radius-6 `BG_HOVER`; primary | `BG_SELECTED`; primary; no border or accent bar |
| Explorer row | transparent | borderless radius-6 `BG_HOVER` | inset radius-6 `BG_SELECTED`; primary text; no border, accent bar, or focus outline |
| Open workspace folder/worktree row | transparent | borderless radius-6 `BG_HOVER` | inset radius-6 `BG_SELECTED`; primary text; thin stroked chevron; no border, accent bar, or focus outline |
| Explorer splitter | paints nothing; 6 px hit area centered on the 4 px gap | filled, fully rounded 2×32 capsule fades in at partial-opacity `BORDER_CONTROL` over 0.14 s | drag: same capsule in restrained `ACCENT` |
| Open workspace launch button | borderless `BG_SELECTED`; secondary label | `ACCENT_TINT`; primary label | pressed `BG_HOVER`; all buttons share this style, no accent fill |
| File view `Rendered`/`Source` toggle (`row_segmented`) | one 16 px outlined box in the 24 px row, radius 5; outline and divider `BORDER_CONTROL`; 10 px labels, tertiary | soft fill of that half at half the selected strength; secondary label | selected half `BG_SELECTED`; primary label; inside 1.5 px `FOCUS` ring |
| Outlined button (`secondary_*`, plain `egui::Button`) | `BG_ELEVATED`; `BORDER_CONTROL` outline; secondary label | `ACCENT_TINT`; `BORDER_CONTROL_HOVER` outline; primary label. `BG_HOVER` is too close to `BG_ELEVATED` to be seen there | `BG_SELECTED` |
| Primary action | `ACCENT`; disabled `BG_CARD` with a `TEXT_DISABLED` label | `ACCENT_HOVER` | `ACCENT_PRESSED` |

- Focus is a 2px surface-colored gap plus 1.5px `FOCUS` outside ring; inside clipped scroll areas use a 1.5px inside ring. Never rely on fill change alone. Rings paint only after a keyboard move of focus (`:focus-visible` style, `track_focus_visible` in [`theme.rs`](../../crates/made-app/src/theme.rs)): focus given by a click or set by Made when a dialog or form opens shows none. Decided 2026-12-04 because the always-on ring around a dialog's default button read as a heavy green border; tests that focus a widget directly call `note_keyboard_focus` first. Deliberate exception: Explorer tree rows/container and Open workspace folder/worktree rows paint no focus ring; their focus/selection is the inset `BG_SELECTED` fill plus primary text. All other controls keep their rings; the workspace-tab close uses an inside ring.
- Keyboard focus entering the Explorer with no prior selection selects the first visible row without opening a preview.
- Selected-tab stroke follows the [UI spec](../../specs/changes/archive/20261029-made-ui-ux-v1/spec.md). There is no underline, dot, or width animation. The selected tab is `BG_TAB_SELECTED` at 13px primary; hover is `BG_TAB_HOVER` at 12.5px primary; idle stays `BG_TAB_IDLE` with reduced-opacity secondary text.
- Explorer file and directory rows show full-color Material Icon Theme icons in the existing 16px slot; folders use the theme's closed and expanded variants with a brighter expanded label, and file icons follow the theme mapping. Symlink, other/special, and error rows keep `@`, `?`, and `!`. Row height, inset, radius, text start at 28px plus 14px per depth, fills, label colors, and the icon/label optical center are unchanged, with no border, accent side bar, or extra expansion fill. The authoritative change is [`explorer-file-icons`](../../specs/explorer-file-icons.md).
- The Open workspace folder tree keeps the former picker's tree and keyboard model (`Open Workspace Folder Navigation` in the [UI spec](../../specs/made-ui-ux.md)); layout is in [Layout and controls](layout-and-controls.md#open-workspace-screen).
- Scrollbars are hidden at rest. The floating overlay fades in as a thumb over about 120–160 ms when the scroll area is hovered, expands and strengthens on bar hover/drag with a faint track only then, and fades out on leave. They allocate zero width and never shift layout. The custom terminal scrollback bar matches this behavior: full 8px hit area, thumb only on pane hover, and a track only on bar hover/drag.
- Status uses shape + text + color: busy spinner, attention `!`, unread number, renaming `*`, tree error `!`, and shell state text. Success is a cooler teal than the mint accent, and no status relies on hue alone.
- Git status colors reuse existing tokens. Letters and folder-dot colors are in the [UI spec](../../specs/made-ui-ux.md), painted by `change_kind_color` and `folder_mark_color` in [`explorer_view.rs`](../../crates/made-app/src/explorer_view.rs).
- Close hover carries the `ERROR` tone plus the parent hover/selected fill and label; visibility is driven by hover/focus, not motion, so the state is not cue-only. The pointer-only Explorer divider is not a keyboard stop; its fade is independent of the 6px hit area, resize cursor, and tooltip, and the window-header Explorer toggle remains the keyboard hide/restore path.
- `accesskit` is not enabled in `Cargo.toml`. Icon actions set tooltip and `Response::widget_info` names, but platform screen-reader exposure is not claimed.

## Implementation notes

- Theme install runs once per egui context behind `theme_ready`; headless UI tests use the same path.
- `paint_glass_card` and `paint_glass_card_header` paint the Explorer alpha/shadow/highlight treatment. Workspace tabs paint `BG_TAB_IDLE`, `BG_TAB_HOVER`, or `BG_TAB_SELECTED`. Selected-tab stroke follows the [UI spec](../../specs/changes/archive/20261029-made-ui-ux-v1/spec.md). `wordmark_galley` lays out through egui's galley cache. Never cache a galley across frames outside egui: in egui 0.37 the font atlas is rebuilt when `text_options` change or the atlas passes ~80% full, and only egui's own galley cache is invalidated, so a manually cached galley keeps stale UVs and renders garbled glyphs.
- `paint_disclosure` (a thin stroked chevron) now serves only the Open workspace tree; Explorer rows paint the resolved icon texture instead; `BG_TAB_IDLE` supplies the idle workspace-tab fill. close visibility is state-driven at a fixed glyph size (no scale), and `splitter_opacity` drives the supplementary splitter fade.
- Explorer icons are vendored from Material Icon Theme v5.40.0 under `crates/made-app/assets/material-icons/`, embedded at build time by `crates/made-app/build.rs`, and refreshed only by replacing the complete pinned set and updating the vendored README and counts.
- `scroll_style` installs floating overlay scrollbars with dormant track/thumb opacity 0 and zero allocated width; the terminal paints its own matching scrollback bar. `wordmark_galley` and the brand-gap layout place the wordmark 24px (18 compact) before the right icon group without a divider; `wordmark_about_action` turns the header wordmark into the About trigger, `wordmark_brand` paints the non-interactive About brand, and the Open workspace card keeps the brand-only `wordmark`.
- Root frame has margin but no fill, otherwise the translucent backdrop is hidden.
- Terminal card border is overpainted after content so the inset body fill cannot cover it; the body is transparent on the primary screen and opaque `BG_TERMINAL` on the alternate screen.
- `native_options.clipboard_shortcuts = false` so terminal copy/paste semantics are not consumed by egui-winit.
- The app icon (dark window tile, mint `>_` prompt and agent spark, dark-green explorer sidebar) is sourced from `crates/made-app/assets/app-icon/made-icon.svg`; generation and per-platform wiring are in [Release and CI](../operations/release-ci.md#app-icon).

Related: [Layout and controls](layout-and-controls.md), [ADR 0003](../decisions/0003-in-app-glass-native-backdrop.md), [UI spec](../../specs/made-ui-ux.md), [Git view archive](../../specs/changes/archive/20261031-explorer-git-view/spec.md).
