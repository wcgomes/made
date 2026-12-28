//! Markdown to document model.
//!
//! `comrak` parses CommonMark with the GitHub Flavored Markdown extensions
//! (tables, task lists, strikethrough, extended autolinks, footnotes) into an
//! arena AST. This module walks it and feeds the shared [`Builder`], which also
//! receives every raw HTML fragment, so Markdown and HTML nest in one tree.
//!
//! Nothing here recurses deeper than the depth cap: a node that would exceed it
//! is flattened to its text with an iterative walk.

use std::collections::HashMap;

use comrak::nodes::{AstNode, NodeValue, TableAlignment};
use comrak::{parse_document, Arena, Options};

use super::html::{visible_text, Builder, MdNode};
use super::links::classify;
use super::model::{Align, Block, Document, Footnote, Image, Inline, ParseKey};

/// Parses GitHub Flavored Markdown.
pub(super) fn parse(source: &str, key: ParseKey) -> Document {
    let arena = Arena::new();
    let root = parse_document(&arena, source, &options());
    let mut converter = Converter::new(Builder::new());
    converter.blocks(root);
    let footnotes = converter.footnotes();
    converter.builder.finish(key, footnotes)
}

pub(super) fn options<'c>() -> Options<'c> {
    let mut options = Options::default();
    options.extension.strikethrough = true;
    options.extension.table = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    options.extension.footnotes = true;
    options
}

pub(super) struct Note {
    pub(super) label: String,
    pub(super) references: usize,
}

/// How much of what a parse can make out of little text is kept, or was.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Allowance {
    /// Bytes of link and image targets and titles.
    pub(super) links: usize,
    /// Empty cells at the end of table rows.
    pub(super) cells: usize,
}

pub(super) struct Converter<'a> {
    pub(super) builder: Builder,
    pub(super) allowance: Allowance,
    /// What was kept since [`Self::take_spent`].
    spent: Allowance,
    alignments: Vec<TableAlignment>,
    /// Footnote name to its 1-based number, assigned at the first reference.
    numbers: HashMap<String, usize>,
    pub(super) notes: Vec<Note>,
    definitions: HashMap<String, &'a AstNode<'a>>,
}

impl<'a> Converter<'a> {
    /// A converter that keeps all of what the parser made: the parser has
    /// bounds of its own for one text.
    pub(super) fn new(builder: Builder) -> Self {
        Self {
            builder,
            allowance: Allowance {
                links: usize::MAX,
                cells: usize::MAX,
            },
            spent: Allowance::default(),
            alignments: Vec::new(),
            numbers: HashMap::new(),
            notes: Vec::new(),
            definitions: HashMap::new(),
        }
    }

    /// Takes the footnotes referenced since the last time, in order of first
    /// reference. The next ones are numbered from 1 again.
    pub(super) fn take_notes(&mut self) -> Vec<Note> {
        self.numbers.clear();
        std::mem::take(&mut self.notes)
    }

    /// The content of a footnote and the footnotes referenced in it, which are
    /// numbered on their own.
    pub(super) fn footnote(&mut self, node: &'a AstNode<'a>) -> (Vec<Block>, Vec<Note>) {
        let numbers = std::mem::take(&mut self.numbers);
        let notes = std::mem::take(&mut self.notes);
        let saved = self.builder.detach();
        self.blocks(node);
        let blocks = self.builder.reattach(saved);
        self.numbers = numbers;
        (blocks, std::mem::replace(&mut self.notes, notes))
    }

    /// Whether a target of `len` bytes is kept.
    fn allow_link(&mut self, len: usize) -> bool {
        let Some(left) = self.allowance.links.checked_sub(len) else {
            return false;
        };
        self.allowance.links = left;
        self.spent.links += len;
        true
    }

    /// What was kept since the last time.
    pub(super) fn take_spent(&mut self) -> Allowance {
        std::mem::take(&mut self.spent)
    }

    fn blocks(&mut self, parent: &'a AstNode<'a>) {
        for child in parent.children() {
            self.block(child);
        }
    }

    fn inlines(&mut self, parent: &'a AstNode<'a>) {
        for child in parent.children() {
            self.inline(child);
        }
    }

    pub(super) fn block(&mut self, node: &'a AstNode<'a>) {
        let ast = node.data.borrow();
        match &ast.value {
            NodeValue::Document => self.blocks(node),
            NodeValue::Paragraph => self.framed_inlines(node, MdNode::Paragraph),
            NodeValue::Heading(heading) => {
                self.framed_inlines(node, MdNode::Heading(heading.level.clamp(1, 6)));
            }
            NodeValue::BlockQuote => self.framed_blocks(node, MdNode::Quote),
            NodeValue::List(list) => {
                let ordered = list.list_type == comrak::nodes::ListType::Ordered;
                self.framed_blocks(
                    node,
                    MdNode::List {
                        start: ordered.then(|| u64::try_from(list.start).unwrap_or(1)),
                        tight: list.tight,
                    },
                );
            }
            NodeValue::Item(_) => self.framed_blocks(node, MdNode::Item(None)),
            NodeValue::TaskItem(task) => {
                self.framed_blocks(node, MdNode::Item(Some(task.symbol.is_some())));
            }
            NodeValue::CodeBlock(code) => {
                let language = code.fenced.then(|| language_tag(&code.info)).flatten();
                let text = code
                    .literal
                    .strip_suffix('\n')
                    .unwrap_or(&code.literal)
                    .to_owned();
                self.builder.md_leaf(Block::CodeBlock { language, text });
            }
            NodeValue::HtmlBlock(html) => self.builder.html_fragment(&html.literal, false),
            NodeValue::ThematicBreak(_) => self.builder.md_leaf(Block::ThematicBreak),
            NodeValue::FootnoteDefinition(definition) => {
                self.definitions.insert(definition.name.clone(), node);
            }
            NodeValue::Table(table) => {
                let previous = std::mem::replace(&mut self.alignments, table.alignments.clone());
                self.framed_blocks(node, MdNode::Table);
                self.alignments = previous;
            }
            NodeValue::TableRow(row) => self.table_row(node, row.header),
            _ => self.flatten_block(node),
        }
    }

    fn table_row(&mut self, node: &'a AstNode<'a>, header: bool) {
        let Some(mark) = self.builder.md_open(MdNode::Row { header }) else {
            self.flatten_block(node);
            return;
        };
        // The parser gives a short row the cells it lacks.
        let filled = node
            .reverse_children()
            .take_while(|cell| !header && cell.first_child().is_none())
            .count();
        let cells = match self.allowance.cells.checked_sub(filled) {
            Some(left) => {
                self.allowance.cells = left;
                self.spent.cells += filled;
                usize::MAX
            }
            None => node.children().count() - filled,
        };
        for (column, cell) in node.children().enumerate().take(cells) {
            let align = match self.alignments.get(column) {
                Some(TableAlignment::Left) => Some(Align::Left),
                Some(TableAlignment::Center) => Some(Align::Center),
                Some(TableAlignment::Right) => Some(Align::Right),
                Some(TableAlignment::None) | None => None,
            };
            self.framed_inlines(cell, MdNode::Cell { header, align });
        }
        self.builder.md_close(mark);
    }

    fn framed_blocks(&mut self, node: &'a AstNode<'a>, open: MdNode) {
        match self.builder.md_open(open) {
            Some(mark) => {
                self.blocks(node);
                self.builder.md_close(mark);
            }
            None => self.flatten_block(node),
        }
    }

    fn framed_inlines(&mut self, node: &'a AstNode<'a>, open: MdNode) {
        match self.builder.md_open(open) {
            Some(mark) => {
                self.inlines(node);
                self.builder.md_close(mark);
            }
            None => self.flatten_block(node),
        }
    }

    fn inline(&mut self, node: &'a AstNode<'a>) {
        let ast = node.data.borrow();
        match &ast.value {
            NodeValue::Text(text) => self.builder.md_text(text),
            NodeValue::SoftBreak => self.builder.md_inline(Inline::SoftBreak),
            NodeValue::LineBreak => self.builder.md_inline(Inline::LineBreak),
            NodeValue::Code(code) => self.builder.md_inline(Inline::Code(code.literal.clone())),
            NodeValue::HtmlInline(html) => self.builder.html_fragment(html, true),
            NodeValue::Emph(_) => self.wrap(node, MdNode::Emphasis),
            NodeValue::Strong(_) => self.wrap(node, MdNode::Strong),
            NodeValue::Strikethrough(_) => self.wrap(node, MdNode::Strike),
            NodeValue::Insert => self.wrap(node, MdNode::Inserted),
            NodeValue::Subscript => self.wrap(node, MdNode::Subscript),
            NodeValue::Superscript => self.wrap(node, MdNode::Superscript),
            NodeValue::Link(link) if !self.allow_link(link.url.len() + link.title.len()) => {
                self.inlines(node);
            }
            NodeValue::Link(link) => self.wrap(
                node,
                MdNode::Link {
                    url: link.url.clone(),
                    title: link.title.clone(),
                },
            ),
            NodeValue::Image(link) => {
                let mut alt = String::new();
                collect_text(node, &mut alt, true);
                if !self.allow_link(link.url.len() + link.title.len()) {
                    self.builder.md_text(&alt);
                    return;
                }
                self.builder.md_inline(Inline::Image(Image {
                    source: classify(&link.url),
                    alt: alt.trim().to_owned(),
                    title: (!link.title.is_empty()).then(|| link.title.clone()),
                    width: None,
                    height: None,
                    align: None,
                }));
            }
            NodeValue::FootnoteReference(reference) => {
                let notes = &mut self.notes;
                let number = *self
                    .numbers
                    .entry(reference.name.clone())
                    .or_insert_with(|| {
                        notes.push(Note {
                            label: reference.name.clone(),
                            references: 0,
                        });
                        notes.len()
                    });
                let note = &mut self.notes[number - 1];
                note.references += 1;
                let occurrence = note.references;
                self.builder
                    .md_inline(Inline::FootnoteRef { number, occurrence });
            }
            _ => self.flatten_inline(node),
        }
    }

    fn wrap(&mut self, node: &'a AstNode<'a>, open: MdNode) {
        match self.builder.md_open(open) {
            Some(mark) => {
                self.inlines(node);
                self.builder.md_close(mark);
            }
            None => self.flatten_inline(node),
        }
    }

    /// Builds the footnote list: definitions that were referenced, numbered in
    /// order of first reference.
    fn footnotes(&mut self) -> Vec<Footnote> {
        let mut footnotes = Vec::new();
        // A definition can hold references of its own, to itself, to an
        // earlier note or to a new one: the list grows while it is walked, and
        // the references are counted once every definition was built.
        let mut index = 0;
        while let Some(note) = self.notes.get(index) {
            let label = note.label.clone();
            if let Some(definition) = self.definitions.get(&label).copied() {
                let saved = self.builder.detach();
                self.blocks(definition);
                let blocks = self.builder.reattach(saved);
                footnotes.push(Footnote {
                    number: index + 1,
                    label,
                    references: 0,
                    blocks,
                });
            }
            index += 1;
        }
        for footnote in &mut footnotes {
            footnote.references = self.notes[footnote.number - 1].references;
        }
        footnotes
    }

    /// A block past the depth cap, or one the model has no place for, shown as
    /// its text.
    fn flatten_block(&mut self, node: &'a AstNode<'a>) {
        let mut text = String::new();
        collect_text(node, &mut text, false);
        self.builder.md_flat_paragraph(&text);
    }

    fn flatten_inline(&mut self, node: &'a AstNode<'a>) {
        let mut text = String::new();
        collect_text(node, &mut text, true);
        if !text.is_empty() {
            self.builder.md_text(&text);
        }
    }
}

/// Appends the text of `node` and its descendants, without recursion. Of raw
/// HTML only its visible text is kept: a flattened node must not smuggle markup
/// through, and must not lose text either.
fn collect_text<'a>(node: &'a AstNode<'a>, out: &mut String, single_line: bool) {
    for descendant in node.descendants() {
        match &descendant.data.borrow().value {
            NodeValue::Text(text) => out.push_str(text),
            NodeValue::Code(code) => out.push_str(&code.literal),
            NodeValue::CodeBlock(code) => {
                out.push_str(&code.literal);
                out.push(' ');
            }
            NodeValue::SoftBreak | NodeValue::LineBreak => out.push(' '),
            NodeValue::HtmlInline(html) => out.push_str(&visible_text(html)),
            NodeValue::HtmlBlock(html) => {
                out.push_str(&visible_text(&html.literal));
                out.push(' ');
            }
            NodeValue::FootnoteReference(reference) => {
                out.push_str("[^");
                out.push_str(&reference.name);
                out.push(']');
            }
            NodeValue::Paragraph
            | NodeValue::Heading(_)
            | NodeValue::Item(_)
            | NodeValue::TaskItem(_)
            | NodeValue::TableCell
                if !single_line && !out.ends_with(' ') =>
            {
                out.push(' ');
            }
            _ => {}
        }
    }
}

/// The language of a fenced block's info string: its first word, lowercased,
/// without a trailing `,options`, a leading `.` or braces. A file that it names,
/// as `rust:src/Main.rs` does, stays as written.
fn language_tag(info: &str) -> Option<String> {
    let word = info.split_whitespace().next()?;
    let word = word.trim_start_matches(['{', '.']);
    let word = word.split([',', '}']).next()?;
    if word.is_empty() {
        return None;
    }
    let file = match word.find([':', '/', '\\']) {
        Some(at) if word[at..].starts_with(':') => at,
        Some(_) => 0,
        None => word.len(),
    };
    Some(word[..file].to_lowercase() + &word[file..])
}
