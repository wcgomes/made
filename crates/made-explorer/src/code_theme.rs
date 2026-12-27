//! Made's own code colors, as a `syntect` theme.
//!
//! [`PALETTE`] gives each role of a source file one color and [`RULES`] maps
//! grammar scopes to roles. Every color has at least AA contrast (4.5) on the
//! dark file view card.

use syntect::highlighting::{
    Color, FontStyle, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings,
};

/// What a run of source text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Text,
    Muted,
    Keyword,
    Function,
    String,
    Type,
    Number,
    Accent,
    Error,
}

/// One RGB color for each [`Role`].
struct CodePalette {
    text: [u8; 3],
    /// Comments.
    muted: [u8; 3],
    /// Keywords, operators and markup tags.
    keyword: [u8; 3],
    /// Functions, headings and property names.
    function: [u8; 3],
    string: [u8; 3],
    /// Types and stylesheet class and id selectors.
    type_: [u8; 3],
    /// Numbers and other constants.
    number: [u8; 3],
    /// Attributes, macros, escapes and stylesheet variables.
    accent: [u8; 3],
    error: [u8; 3],
}

const PALETTE: CodePalette = CodePalette {
    text: [0xDA, 0xE0, 0xEA],
    muted: [0x7F, 0x8A, 0xA0],
    keyword: [0x74, 0xE0, 0xA0],
    function: [0x7D, 0xB6, 0xFF],
    string: [0xFF, 0xA0, 0x8C],
    type_: [0xF7, 0xC8, 0x73],
    number: [0xC9, 0x9C, 0xF5],
    accent: [0x5A, 0xD6, 0xDC],
    error: [0xFF, 0x80, 0x88],
};

impl CodePalette {
    const fn color(&self, role: Role) -> Color {
        let [r, g, b] = match role {
            Role::Text => self.text,
            Role::Muted => self.muted,
            Role::Keyword => self.keyword,
            Role::Function => self.function,
            Role::String => self.string,
            Role::Type => self.type_,
            Role::Number => self.number,
            Role::Accent => self.accent,
            Role::Error => self.error,
        };
        Color { r, g, b, a: 0xFF }
    }
}

/// Scope selectors and the role they are painted with. The most specific
/// selector wins, whatever its position.
const RULES: &[(&str, Role)] = &[
    ("comment, punctuation.definition.comment", Role::Muted),
    ("markup.quote", Role::Muted),
    ("keyword, storage", Role::Keyword),
    ("entity.name.tag, punctuation.definition.tag", Role::Keyword),
    ("variable.language", Role::Keyword),
    ("markup.inserted", Role::Keyword),
    (
        "entity.name.function, support.function, variable.function",
        Role::Function,
    ),
    ("entity.name.section, markup.heading", Role::Function),
    ("support.type.property-name", Role::Function),
    (
        "meta.mapping.key string, meta.mapping.key punctuation.definition.string",
        Role::Function,
    ),
    ("markup.underline.link", Role::Function),
    ("string, punctuation.definition.string", Role::String),
    // Code inside a string or a Markdown fence is code again.
    (
        "string meta.template.expression, string meta.interpolation, string source, \
         string meta.group.expansion, string variable.other, string variable.parameter, \
         markup.raw source, markup.raw text",
        Role::Text,
    ),
    ("markup.raw", Role::String),
    (
        "entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, \
         entity.name.trait, entity.name.namespace, entity.other.inherited-class, \
         support.type, support.class, storage.type.primitive",
        Role::Type,
    ),
    (
        "entity.other.attribute-name.class.css, entity.other.attribute-name.id.css, \
         entity.other.pseudo-class.css",
        Role::Type,
    ),
    ("constant, support.constant", Role::Number),
    ("keyword.other.unit", Role::Number),
    ("markup.changed", Role::Number),
    ("entity.other.attribute-name", Role::Accent),
    ("entity.name.macro, support.macro", Role::Accent),
    ("variable.annotation, meta.annotation", Role::Accent),
    ("constant.character.escape, string.regexp", Role::Accent),
    (
        "variable.other.sass, variable.declaration.sass, variable.other.less, \
         variable.declaration.less, variable.other.custom-property, support.type.custom-property",
        Role::Accent,
    ),
    // A stylesheet color or keyword value stays apart from numbers.
    (
        "support.constant.color.w3c-standard-color-name.css, \
         support.constant.property-value.css",
        Role::Text,
    ),
    ("invalid, markup.deleted", Role::Error),
];

/// Selectors that change the font style and keep the color.
const FONT_STYLES: &[(&str, FontStyle)] = &[
    ("markup.bold, markup.heading", FontStyle::BOLD),
    ("markup.italic", FontStyle::ITALIC),
];

/// Builds the theme used for every document.
pub(crate) fn code_theme() -> Theme {
    let selector = |text: &str| {
        text.parse::<ScopeSelectors>()
            .expect("code theme selectors are valid")
    };
    let colors = RULES.iter().map(|&(scope, role)| ThemeItem {
        scope: selector(scope),
        style: StyleModifier {
            foreground: Some(PALETTE.color(role)),
            ..StyleModifier::default()
        },
    });
    let font_styles = FONT_STYLES.iter().map(|&(scope, style)| ThemeItem {
        scope: selector(scope),
        style: StyleModifier {
            font_style: Some(style),
            ..StyleModifier::default()
        },
    });
    Theme {
        name: Some("Made".to_owned()),
        settings: ThemeSettings {
            foreground: Some(PALETTE.color(Role::Text)),
            ..ThemeSettings::default()
        },
        scopes: colors.chain(font_styles).collect(),
        ..Theme::default()
    }
}
