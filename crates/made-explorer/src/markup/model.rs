//! UI-neutral document model shared by the Markdown and HTML parsers.
//!
//! The model is plain data: no egui, no network, no filesystem. A painter lays
//! the top-level [`Document::blocks`] out once per width; an [`Anchor`] names
//! the top-level block to scroll to, so a virtualized list needs no tree walk.
//!
//! Everything the model cannot express was already degraded by the parsers:
//! the model holds only the element subset of `Rendered Markdown and HTML view`
//! and never an attribute other than the ones named on its types.

use super::links::LinkTarget;
use crate::root_switch::RootGeneration;

/// Deepest element nesting a parsed document keeps. Anything deeper is
/// flattened to its text, in Markdown and HTML alike.
pub const MAX_DEPTH: usize = 64;

/// Identity of one parse, for stale-result rejection.
///
/// A parse started for one document revision under one root generation must
/// not be applied to a later revision or another root. The key is copied into
/// the [`Document`] it produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ParseKey {
    /// Root generation the document was loaded under.
    pub generation: RootGeneration,
    /// Monotonic revision of the document text (load, reload or edit).
    pub revision: u64,
}

impl ParseKey {
    /// Creates a key for `revision` of a document under `generation`.
    #[must_use]
    pub const fn new(generation: RootGeneration, revision: u64) -> Self {
        Self {
            generation,
            revision,
        }
    }
}

/// A parsed Markdown or HTML document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    /// Key of the parse that produced this document.
    pub key: ParseKey,
    /// Top-level blocks in source order.
    pub blocks: Vec<Block>,
    /// Footnote definitions, numbered in order of first reference. Shown after
    /// the blocks with a link back to each reference.
    pub footnotes: Vec<Footnote>,
    /// Fragment targets: heading slugs and `id` or `name` values.
    pub anchors: Vec<Anchor>,
}

impl Document {
    /// Returns `true` when this document was parsed for exactly `current`.
    ///
    /// A result for an older revision, or from another root generation, is
    /// stale and must be dropped.
    #[must_use]
    pub fn is_current(&self, current: ParseKey) -> bool {
        self.key == current
    }

    /// Finds the top-level block index for a fragment, as written in a link.
    ///
    /// The first anchor with that exact name wins. Headings come first in
    /// source order, so a heading slug and an `id` that collide resolve to
    /// whichever appears first in the document.
    #[must_use]
    pub fn anchor_block(&self, name: &str) -> Option<usize> {
        self.anchor(name).map(|anchor| anchor.block)
    }

    /// Finds the fragment target named `name`, the same one
    /// [`Document::anchor_block`] finds.
    #[must_use]
    pub fn anchor(&self, name: &str) -> Option<&Anchor> {
        self.anchors.iter().find(|anchor| anchor.name == name)
    }
}

/// A fragment target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    /// GitHub-style slug of a heading, or the `id` or `name` value of an
    /// element.
    pub name: String,
    /// Index into [`Document::blocks`] of the top-level block holding it.
    pub block: usize,
    /// The leaf it is in or before: how many leaves of [`Document::blocks`],
    /// in document order and at any depth, precede it. A leaf is a paragraph,
    /// a heading, a code block, a thematic break or a `summary` with content.
    pub leaf: usize,
}

/// Horizontal alignment from an `align` attribute or a table column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    /// `left`.
    Left,
    /// `center`.
    Center,
    /// `right`.
    Right,
}

/// A block-level element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// A paragraph, or text and inline elements that sat directly in a flow
    /// container.
    Paragraph {
        /// Effective alignment, inherited from an aligned container.
        align: Option<Align>,
        /// Inline content.
        content: Vec<Inline>,
    },
    /// A heading of level 1 to 6.
    Heading {
        /// Level, 1 to 6.
        level: u8,
        /// Effective alignment, inherited from an aligned container.
        align: Option<Align>,
        /// GitHub-style anchor slug, unique within the document.
        anchor: String,
        /// Inline content.
        content: Vec<Inline>,
    },
    /// A fenced or indented code block, or an HTML `pre`.
    CodeBlock {
        /// Lowercase language tag of a fenced block's info string, if any.
        language: Option<String>,
        /// The code, without the trailing newline of the last line.
        text: String,
    },
    /// A block quote.
    BlockQuote(Vec<Block>),
    /// An ordered or unordered list.
    List(List),
    /// A thematic break (`---`, `hr`).
    ThematicBreak,
    /// A table.
    Table(Table),
    /// A `details` disclosure.
    Details(Details),
}

/// A list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    /// Number of the first item of an ordered list; `None` for a bulleted one.
    pub start: Option<u64>,
    /// `true` when the items are tight (no blank lines between them).
    pub tight: bool,
    /// The items.
    pub items: Vec<ListItem>,
}

/// One list item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    /// `Some` for a task list item: whether its box is checked. Never
    /// toggleable.
    pub checked: Option<bool>,
    /// Item content.
    pub blocks: Vec<Block>,
}

/// A table; Markdown tables and HTML tables share this shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    /// Rows in source order, header rows first.
    pub rows: Vec<TableRow>,
}

/// One table row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRow {
    /// `true` for a header row.
    pub header: bool,
    /// Cells in column order.
    pub cells: Vec<TableCell>,
}

/// One table cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableCell {
    /// `true` for `th`.
    pub header: bool,
    /// Column alignment (Markdown) or `align` of the cell (HTML).
    pub align: Option<Align>,
    /// Cell content. A Markdown cell holds at most one paragraph.
    pub blocks: Vec<Block>,
}

/// A `details` element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    /// `true` when it starts expanded (`open`).
    pub open: bool,
    /// Content of its `summary`; empty when it has none, in which case the
    /// painter shows its own label.
    pub summary: Vec<Inline>,
    /// The heading inside the `summary`, if any.
    pub heading: Option<SummaryHeading>,
    /// The disclosed content.
    pub blocks: Vec<Block>,
}

/// A heading inside a `summary`: the whole summary reads as one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryHeading {
    /// Level, 1 to 6.
    pub level: u8,
    /// GitHub-style anchor slug; empty inside a footnote.
    pub anchor: String,
}

/// An inline element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    /// Text, entities already decoded.
    Text(String),
    /// Inline code.
    Code(String),
    /// A soft line break (a space in flow).
    SoftBreak,
    /// A hard line break (`br`, trailing backslash or two spaces).
    LineBreak,
    /// Emphasis (`em`, `i`).
    Emphasis(Vec<Inline>),
    /// Strong emphasis (`strong`, `b`).
    Strong(Vec<Inline>),
    /// Struck text (`s`, `del`, `~~x~~`).
    Strikethrough(Vec<Inline>),
    /// Inserted text (`ins`), drawn underlined.
    Inserted(Vec<Inline>),
    /// Subscript.
    Subscript(Vec<Inline>),
    /// Superscript.
    Superscript(Vec<Inline>),
    /// A key cap (`kbd`).
    Keyboard(Vec<Inline>),
    /// A link; activating it never navigates by itself.
    Link {
        /// The classified target.
        target: LinkTarget,
        /// The `title`, shown with the target.
        title: Option<String>,
        /// Link text.
        content: Vec<Inline>,
    },
    /// An image.
    Image(Image),
    /// A footnote reference, drawn as a superscript link to the definition.
    FootnoteRef {
        /// 1-based number, in order of first reference.
        number: usize,
        /// Which reference to this footnote this is, from 1; the definition
        /// links back to each.
        occurrence: usize,
    },
}

/// An image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// The classified source.
    pub source: LinkTarget,
    /// Alternative text, plain.
    pub alt: String,
    /// The `title`.
    pub title: Option<String>,
    /// Requested width.
    pub width: Option<Dimension>,
    /// Requested height.
    pub height: Option<Dimension>,
    /// `align` of an `img`; a painter without floats approximates it by
    /// aligning the image in its line.
    pub align: Option<Align>,
}

/// An image size from `width` or `height`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dimension {
    /// A size in pixels, at most 16384.
    Pixels(u32),
    /// A percentage of the content width, 1 to 100.
    Percent(u32),
}

/// A footnote definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Footnote {
    /// 1-based number, in order of first reference.
    pub number: usize,
    /// The label as written (`[^label]`).
    pub label: String,
    /// How many references point here.
    pub references: usize,
    /// Definition content.
    pub blocks: Vec<Block>,
}

/// Appends the plain text of `inlines` to `out`, the text a heading slug is
/// made from. Images and footnote references contribute nothing.
pub(crate) fn plain_text(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text(text) | Inline::Code(text) => out.push_str(text),
            Inline::SoftBreak | Inline::LineBreak => out.push(' '),
            Inline::Emphasis(children)
            | Inline::Strong(children)
            | Inline::Strikethrough(children)
            | Inline::Inserted(children)
            | Inline::Subscript(children)
            | Inline::Superscript(children)
            | Inline::Keyboard(children)
            | Inline::Link {
                content: children, ..
            } => plain_text(children, out),
            Inline::Image(_) | Inline::FootnoteRef { .. } => {}
        }
    }
}
