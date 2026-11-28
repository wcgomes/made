//! Optional syntax highlighting with plain-text fallback (Phase 2, tasks
//! 2.13-2.14).
//!
//! Highlighting is a SHOULD. `syntect` is used with its pure-Rust regex engine
//! so the explorer needs no C or oniguruma dependency. Grammars come from the
//! `two-face` crate (the `bat` project's curated set, compiled in, so they work
//! offline); their licenses are recorded in `assets/syntaxes/`. The language is
//! chosen by exact file name first, then by the longest matching extension.
//! Unsupported names, binary-looking content, oversized content, and any
//! highlighter error fall back to plain text with the same owned span shape.
//!
//! The output is UI-neutral: one [`HighlightedLine`] per source line, each with
//! foreground/font-style spans. `Highlighter` performs no filesystem access; the
//! caller passes text that already came through the preview loader and path
//! guard.

use std::collections::HashMap;
use std::path::Path;

use syntect::easy::HighlightLines;
use syntect::highlighting::{
    Color, FontStyle, ScopeSelectors, Style, StyleModifier, Theme, ThemeItem,
};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use two_face::theme::EmbeddedThemeName;

use crate::preview::BINARY_SNIFF_LEN;

/// Maximum text size that is syntax-highlighted (256 KiB).
///
/// This is deliberately much smaller than the 2 MiB preview limit: highlighting
/// is CPU-intensive and currently runs on the caller's thread. Larger files are
/// still previewed as plain text, but the UI thread never pays the highlighter
/// cost for them.
pub const HIGHLIGHT_SIZE_LIMIT: u64 = 256 * 1024;

/// Theme used for every document.
///
/// The former `base16-ocean.dark` leaves property names, most values and
/// punctuation in the default text color, so a stylesheet looked uncolored
/// apart from its selectors. Nord colors those scopes and keeps
/// every color readable on the dark file view card.
const DEFAULT_THEME: EmbeddedThemeName = EmbeddedThemeName::Nord;

/// Stylesheet scope overrides layered on Nord, as `(scope selector, RGB)`.
///
/// Nord paints a class or id selector, a property name and a color keyword with
/// the same nord7, so a SCSS file looked monochrome. These rules give tags,
/// property names, values, numbers and variables their own Nord-palette colors.
/// Every selector ends in `.css`, `.sass` or `.less`, so other languages keep
/// pure Nord. Class and id selectors stay nord7.
const STYLESHEET_OVERRIDES: &[(&str, (u8, u8, u8))] = &[
    // nord9: tag selectors.
    ("entity.name.tag.css", (0x81, 0xA1, 0xC1)),
    // nord8: property names.
    ("support.type.property-name.css", (0x88, 0xC0, 0xD0)),
    // nord4: keyword values such as `red`.
    (
        "support.constant.color.w3c-standard-color-name.css",
        (0xD8, 0xDE, 0xE9),
    ),
    ("support.constant.property-value.css", (0xD8, 0xDE, 0xE9)),
    // nord15: numbers, units and hex colors.
    ("constant.numeric.css", (0xB4, 0x8E, 0xAD)),
    ("constant.numeric.value.css", (0xB4, 0x8E, 0xAD)),
    ("constant.numeric.suffix.css", (0xB4, 0x8E, 0xAD)),
    ("constant.numeric.integer.decimal.css", (0xB4, 0x8E, 0xAD)),
    ("constant.numeric.float.decimal.css", (0xB4, 0x8E, 0xAD)),
    ("keyword.other.unit.css", (0xB4, 0x8E, 0xAD)),
    ("constant.other.color.rgb-value.css", (0xB4, 0x8E, 0xAD)),
    // nord6: Sass and LESS variables.
    ("variable.other.sass", (0xEC, 0xEF, 0xF4)),
    ("variable.declaration.sass", (0xEC, 0xEF, 0xF4)),
    ("variable.declaration.less", (0xEC, 0xEF, 0xF4)),
];

/// Lookup keys whose grammar is fixed regardless of what the bundled set
/// registers: `(lowercase key, grammar name, name shown to the user)`.
///
/// - `.sass` must be Sass, not Haml (both register it).
/// - `.mjs` and `.cjs` are JavaScript modules.
/// - `.jsx` uses the TSX grammar, which parses JSX, and is shown as JSX.
/// - `Containerfile` and `.gitconfig` are a Dockerfile and an INI-style file.
const FIXED_KEYS: &[(&str, &str, &str)] = &[
    ("sass", "Sass", "Sass"),
    ("mjs", "JavaScript", "JavaScript"),
    ("cjs", "JavaScript", "JavaScript"),
    ("jsx", "TypeScriptReact", "JSX"),
    ("containerfile", "Dockerfile", "Dockerfile"),
    (".gitconfig", "INI", "INI"),
];

/// Grammar names that are shown under a friendlier language name.
const DISPLAY_NAMES: &[(&str, &str)] = &[("TypeScriptReact", "TSX"), ("Less", "LESS")];

/// Names beginning with these prefixes are Dockerfiles (`Dockerfile.dev`).
const DOCKERFILE_PREFIXES: &[&str] = &["dockerfile.", "containerfile."];

/// RGB foreground color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
}

impl Rgb {
    /// Creates an RGB color.
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

impl Default for Rgb {
    fn default() -> Self {
        Self {
            r: 220,
            g: 223,
            b: 228,
        }
    }
}

/// Font style attached to a span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextStyle {
    /// Foreground color.
    pub foreground: Rgb,
    /// Bold text.
    pub bold: bool,
    /// Italic text.
    pub italic: bool,
    /// Underlined text.
    pub underline: bool,
}

/// A contiguous run of text with one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledSpan {
    /// Text in the run, excluding the line terminator.
    pub text: String,
    /// Span style.
    pub style: TextStyle,
}

/// One rendered source line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HighlightedLine {
    /// Styled runs. Empty source lines have no spans.
    pub spans: Vec<StyledSpan>,
}

impl HighlightedLine {
    /// Reconstructs the plain text of the line from its spans.
    #[must_use]
    pub fn text(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }
}

/// Result of highlighting one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightedFile {
    /// Syntax name when highlighting was applied.
    pub syntax: Option<String>,
    /// Visible lines in source order.
    pub lines: Vec<HighlightedLine>,
    /// `true` when the plain-text fallback was used.
    pub plain_text: bool,
}

impl HighlightedFile {
    /// Returns `true` when highlighting was applied.
    #[must_use]
    pub const fn is_highlighted(&self) -> bool {
        !self.plain_text
    }

    /// Reconstructs the plain text, one line per [`HighlightedFile::lines`]
    /// entry. Line terminators are not included.
    #[must_use]
    pub fn text(&self) -> String {
        self.lines
            .iter()
            .map(HighlightedLine::text)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Reusable pure-Rust syntax highlighter.
///
/// Construction loads the bundled default syntax and theme sets once. The value
/// is immutable afterwards and can be reused across preview loads, including on
/// a background thread.
#[derive(Debug, Clone)]
pub struct Highlighter {
    syntaxes: SyntaxSet,
    /// Lowercase file name or extension to `(syntax index, shown name)`.
    index: HashMap<String, (usize, String)>,
    theme: Theme,
    default_style: TextStyle,
}

impl Highlighter {
    /// Creates a highlighter with the default syntax and theme sets.
    #[must_use]
    pub fn new() -> Self {
        let syntaxes = two_face::syntax::extra_newlines();
        let index = build_index(&syntaxes);
        let mut theme = two_face::theme::extra().get(DEFAULT_THEME).clone();
        theme.scopes.extend(stylesheet_overrides());
        let default_style = default_style(&theme);
        Self {
            syntaxes,
            index,
            theme,
            default_style,
        }
    }

    /// Returns the default foreground style used by the fallback.
    #[must_use]
    pub const fn default_style(&self) -> TextStyle {
        self.default_style
    }

    /// Highlights `text` for `path`, or returns a plain-text fallback.
    ///
    /// The exact file name selects the syntax first, then the longest matching
    /// extension. Unknown names, NUL bytes in the
    /// first 8 KiB, content over [`HIGHLIGHT_SIZE_LIMIT`], and parser errors all
    /// return owned plain spans instead of failing.
    #[must_use]
    pub fn highlight(&self, path: &Path, text: &str) -> HighlightedFile {
        if should_use_plain_text(text) {
            return self.plain(text);
        }

        let Some((syntax, shown)) = self.find_syntax(path) else {
            return self.plain(text);
        };

        let mut highlighter = HighlightLines::new(syntax, &self.theme);
        let mut lines = Vec::new();
        for line in source_lines(text) {
            let mut source = String::with_capacity(line.len() + 1);
            source.push_str(line);
            source.push('\n');

            match highlighter.highlight_line(&source, &self.syntaxes) {
                Ok(spans) => lines.push(styled_line(spans)),
                Err(_) => return self.plain(text),
            }
        }

        HighlightedFile {
            syntax: Some(shown.to_owned()),
            lines,
            plain_text: false,
        }
    }

    /// Finds the grammar and the language name to show for `path`: exact file
    /// name, then `Dockerfile.<suffix>`, then the longest matching extension.
    fn find_syntax(&self, path: &Path) -> Option<(&SyntaxReference, &str)> {
        let name = path.file_name()?.to_str()?.to_ascii_lowercase();
        let hit = |key: &str| {
            self.index
                .get(key)
                .map(|(position, shown)| (&self.syntaxes.syntaxes()[*position], shown.as_str()))
        };
        if let Some(found) = hit(&name) {
            return Some(found);
        }
        if DOCKERFILE_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            return hit("dockerfile");
        }
        // `a.b.c` tries `b.c` and then `c`; a leading dot belongs to the name.
        name.match_indices('.')
            .filter(|(position, _)| *position > 0)
            .map(|(position, _)| &name[position + 1..])
            .filter(|extension| !extension.is_empty())
            .find_map(hit)
    }

    /// Returns plain text spans without consulting the syntax set.
    #[must_use]
    pub fn plain(&self, text: &str) -> HighlightedFile {
        let lines = source_lines(text)
            .map(|line| HighlightedLine {
                spans: if line.is_empty() {
                    Vec::new()
                } else {
                    vec![StyledSpan {
                        text: line.to_string(),
                        style: self.default_style,
                    }]
                },
            })
            .collect();
        HighlightedFile {
            syntax: None,
            lines,
            plain_text: true,
        }
    }
}

impl Default for Highlighter {
    fn default() -> Self {
        Self::new()
    }
}

fn build_index(syntaxes: &SyntaxSet) -> HashMap<String, (usize, String)> {
    let shown = |name: &str| {
        DISPLAY_NAMES
            .iter()
            .find(|(grammar, _)| *grammar == name)
            .map_or(name, |(_, shown)| *shown)
            .to_owned()
    };
    let mut index = HashMap::new();
    // Later grammars win, as `SyntaxSet::find_syntax_by_extension` does.
    for (position, syntax) in syntaxes.syntaxes().iter().enumerate() {
        for extension in &syntax.file_extensions {
            index.insert(
                extension.to_ascii_lowercase(),
                (position, shown(&syntax.name)),
            );
        }
    }
    for (key, grammar, display) in FIXED_KEYS {
        if let Some(position) = syntaxes
            .syntaxes()
            .iter()
            .position(|syntax| syntax.name == *grammar)
        {
            index.insert((*key).to_owned(), (position, (*display).to_owned()));
        }
    }
    index
}

fn should_use_plain_text(text: &str) -> bool {
    text.len() as u64 > HIGHLIGHT_SIZE_LIMIT
        || text
            .as_bytes()
            .iter()
            .take(BINARY_SNIFF_LEN)
            .any(|byte| *byte == 0)
}

fn source_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

fn styled_line(spans: Vec<(Style, &str)>) -> HighlightedLine {
    let spans = spans
        .into_iter()
        .filter_map(|(style, text)| {
            let text = text.strip_suffix('\n').unwrap_or(text);
            if text.is_empty() {
                None
            } else {
                Some(StyledSpan {
                    text: text.to_string(),
                    style: text_style(style),
                })
            }
        })
        .collect();
    HighlightedLine { spans }
}

fn stylesheet_overrides() -> impl Iterator<Item = ThemeItem> {
    STYLESHEET_OVERRIDES
        .iter()
        .map(|&(selector, (r, g, b))| ThemeItem {
            scope: selector
                .parse::<ScopeSelectors>()
                .expect("stylesheet override selectors are valid"),
            style: StyleModifier {
                foreground: Some(Color { r, g, b, a: 0xFF }),
                ..StyleModifier::default()
            },
        })
}

fn default_style(theme: &Theme) -> TextStyle {
    let foreground = theme
        .settings
        .foreground
        .map(|color| Rgb::new(color.r, color.g, color.b))
        .unwrap_or_default();
    TextStyle {
        foreground,
        bold: false,
        italic: false,
        underline: false,
    }
}

fn text_style(style: Style) -> TextStyle {
    TextStyle {
        foreground: Rgb::new(style.foreground.r, style.foreground.g, style.foreground.b),
        bold: style.font_style.contains(FontStyle::BOLD),
        italic: style.font_style.contains(FontStyle::ITALIC),
        underline: style.font_style.contains(FontStyle::UNDERLINE),
    }
}
