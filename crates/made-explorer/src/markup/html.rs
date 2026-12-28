//! Tolerant HTML tree builder for the allowed element subset.
//!
//! `html5gum` only tokenizes (WHATWG states, character references, comments,
//! raw text for `script` and `style`); this module is the small tree builder
//! on top of it. It knows only the elements `Rendered Markdown and HTML view`
//! allows, implements the few recovery rules that matter (an implied `</p>`
//! and `</li>`, misnesting, scoped end tags, the depth cap) and degrades
//! everything else to its text. The same [`Builder`] also takes the nodes the
//! Markdown converter produces, so raw HTML spanning several Markdown blocks
//! (`<details>` ... `</details>`) nests correctly.
//!
//! Attributes other than the ones named in the model are never read, so
//! `style`, `class` and event handlers cannot reach it.

use std::collections::BTreeMap;

use html5gum::{DefaultEmitter, HtmlString, Spanned, Token, Tokenizer};

use super::links::{classify, slug, Slugger};
use super::model::{
    plain_text, Align, Anchor, Block, Details, Dimension, Image, Inline, List, ListItem, ParseKey,
    SummaryHeading, Table, TableCell, TableRow, MAX_DEPTH,
};
use super::model::{Document, Footnote};

/// Largest number an ordered list may start at, as in browsers; any other
/// `start` counts as none.
const MAX_LIST_START: u64 = i32::MAX as u64;

/// How far a run of text and its formatting may exceed [`MAX_DEPTH`].
const TEXT_DEPTH: usize = 4;

type Attributes = BTreeMap<HtmlString, Spanned<HtmlString, ()>>;

/// Parses an HTML document or fragment.
pub(super) fn parse(source: &str, key: ParseKey) -> Document {
    let mut builder = Builder::new();
    builder.html_fragment(source, false);
    builder.finish(key, Vec::new())
}

/// The text of a raw HTML fragment that is flattened: its tags are left out
/// and so is the content of the elements that are never shown.
pub(super) fn visible_text(html: &str) -> String {
    let mut emitter = DefaultEmitter::<()>::default();
    emitter.naively_switch_states(true);
    let mut text = String::new();
    let mut skip: Option<(String, usize)> = None;
    for token in Tokenizer::new_with_emitter(html, emitter) {
        let Ok(token) = token;
        match token {
            Token::StartTag(tag) => {
                let name = String::from_utf8_lossy(&tag.name).into_owned();
                match &mut skip {
                    Some((skipped, depth)) if *skipped == name => *depth += 1,
                    Some(_) => {}
                    None if DROPPED.contains(&name.as_str()) => skip = Some((name, 1)),
                    None => {}
                }
            }
            Token::EndTag(tag) => {
                if let Some((skipped, depth)) = &mut skip {
                    if skipped.as_bytes() == tag.name.as_slice() {
                        *depth -= 1;
                        if *depth == 0 {
                            skip = None;
                        }
                    }
                }
            }
            Token::String(part) if skip.is_none() => {
                text.push_str(&String::from_utf8_lossy(&part.value));
            }
            _ => {}
        }
    }
    text
}

/// Elements whose whole content is dropped.
pub(super) const DROPPED: &[&str] = &[
    "script", "style", "template", "iframe", "object", "noscript", "textarea", "select", "button",
    "video", "audio", "canvas", "title", "head", "noembed", "noframes", "datalist", "applet",
    "frameset",
];

/// Start tags that may appear inside `head` without ending it.
const HEAD_CONTENT: &[&str] = &[
    "title", "meta", "link", "style", "script", "base", "noscript", "template",
];

/// Elements without an end tag, or whose tag is simply ignored.
const VOID_IGNORED: &[&str] = &[
    "area", "base", "col", "embed", "input", "link", "meta", "param", "source", "track", "wbr",
    "keygen", "frame", "html", "body", "colgroup", "caption", "tbody", "tfoot",
];

/// Block-level elements outside the subset: their children keep their own
/// structure, and their text stays in the flow as a separate block.
const FLOW_BLOCKS: &[&str] = &[
    "div",
    "center",
    "section",
    "article",
    "header",
    "footer",
    "nav",
    "main",
    "aside",
    "figure",
    "figcaption",
    "address",
    "form",
    "fieldset",
    "legend",
    "dl",
    "dt",
    "dd",
    "hgroup",
    "search",
    "dialog",
    "menu",
    "dir",
];

/// Elements that are block-level for the purpose of inline-only context.
const BLOCK_NAMES: &[&str] = &[
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "pre",
    "blockquote",
    "ul",
    "ol",
    "li",
    "details",
    "summary",
    "table",
    "thead",
    "tr",
    "td",
    "th",
    "hr",
    "xmp",
    "plaintext",
];

#[derive(Debug)]
enum Kind {
    Root,
    Flow,
    Para,
    Heading(u8),
    Pre,
    Quote,
    List {
        start: Option<u64>,
        items: Vec<ListItem>,
    },
    Item {
        checked: Option<bool>,
    },
    Details {
        open: bool,
        summary: Vec<Inline>,
        heading: Option<SummaryHeading>,
    },
    /// A `summary`, with the level of the heading in it, if any.
    Summary {
        level: Option<u8>,
    },
    Table {
        rows: Vec<TableRow>,
    },
    Row {
        header: bool,
        cells: Vec<TableCell>,
    },
    Cell {
        header: bool,
    },
    Emphasis,
    Strong,
    Strike,
    Inserted,
    Subscript,
    Superscript,
    Keyboard,
    Code,
    Link {
        target: super::links::LinkTarget,
        title: Option<String>,
    },
    Picture {
        dark: Option<String>,
    },
}

impl Kind {
    fn is_inline(&self) -> bool {
        matches!(
            self,
            Self::Emphasis
                | Self::Strong
                | Self::Strike
                | Self::Inserted
                | Self::Subscript
                | Self::Superscript
                | Self::Keyboard
                | Self::Code
                | Self::Link { .. }
                | Self::Picture { .. }
        )
    }

    /// Frames that hold only a run of inlines.
    fn is_leaf(&self) -> bool {
        matches!(
            self,
            Self::Para | Self::Heading(_) | Self::Summary { .. } | Self::Pre
        )
    }

    /// Frames whose children must be a particular frame.
    fn is_structural(&self) -> bool {
        matches!(
            self,
            Self::List { .. } | Self::Table { .. } | Self::Row { .. }
        )
    }
}

#[derive(Debug)]
struct Frame {
    kind: Kind,
    /// End-tag matching key; empty for frames made from Markdown.
    key: &'static str,
    blocks: Vec<Block>,
    inlines: Vec<Inline>,
    align: Option<Align>,
    /// Raw text of a `pre`.
    text: String,
    tight: bool,
}

impl Frame {
    fn new(kind: Kind, key: &'static str, align: Option<Align>) -> Self {
        Self {
            kind,
            key,
            blocks: Vec::new(),
            inlines: Vec::new(),
            align,
            text: String::new(),
            tight: false,
        }
    }
}

#[derive(Debug)]
struct Skip {
    tag: String,
    depth: usize,
    /// Begun by an inline fragment of a Markdown paragraph.
    inline: bool,
}

/// A frame stack set aside while a detached one is built.
#[derive(Debug)]
pub(super) struct Saved {
    frames: Vec<Frame>,
    overflow: Vec<&'static str>,
    barrier: usize,
    skip: Option<Skip>,
    anchors_enabled: bool,
    leaves: usize,
}

/// Position in the frame stack to return to when a Markdown node ends.
#[derive(Debug, Clone, Copy)]
pub(super) struct Mark {
    len: usize,
    barrier: usize,
}

#[derive(Debug)]
pub(super) struct Builder {
    frames: Vec<Frame>,
    /// Start tags beyond the depth cap, flattened to text; kept only so their
    /// end tags can be matched.
    overflow: Vec<&'static str>,
    /// End tags cannot close frames below this index.
    barrier: usize,
    skip: Option<Skip>,
    inline_context: bool,
    in_thead: bool,
    slugger: Slugger,
    anchors: Vec<Anchor>,
    anchors_enabled: bool,
    /// Leaves built so far, which [`Anchor::leaf`] counts.
    leaves: usize,
    /// Which of the anchors are headings, whose slugs are not made unique, when
    /// the document is built in parts. A heading then holds the index of its
    /// anchor in place of a slug.
    headings: Option<Vec<bool>>,
}

/// What was built of a document since the last part of it was taken.
#[derive(Debug)]
pub(super) struct Built {
    pub(super) blocks: Vec<Block>,
    /// Anchors, counted from the start of the part.
    pub(super) anchors: Vec<Anchor>,
    /// Which of them are headings.
    pub(super) headings: Vec<bool>,
    pub(super) leaves: usize,
}

impl Builder {
    pub(super) fn new() -> Self {
        Self {
            frames: vec![Frame::new(Kind::Root, "", None)],
            overflow: Vec::new(),
            barrier: 0,
            skip: None,
            inline_context: false,
            in_thead: false,
            slugger: Slugger::new(),
            anchors: Vec::new(),
            anchors_enabled: true,
            leaves: 0,
            headings: None,
        }
    }

    /// A builder for a document that is taken in parts, with [`Self::take`].
    pub(super) fn in_parts() -> Self {
        Self {
            headings: Some(Vec::new()),
            ..Self::new()
        }
    }

    // ---- results ---------------------------------------------------------

    pub(super) fn finish(mut self, key: ParseKey, footnotes: Vec<Footnote>) -> Document {
        self.overflow.clear();
        self.close_to(1);
        let mut root = self.frames.pop().expect("root frame");
        flush_run(&mut root);
        Document {
            key,
            blocks: root.blocks,
            footnotes,
            anchors: self.anchors,
        }
    }

    /// Whether nothing is open, so that what follows is built as it would be at
    /// the start of a document.
    pub(super) fn is_at_root(&self) -> bool {
        self.frames.len() == 1
            && self.frames[0].inlines.is_empty()
            && self.overflow.is_empty()
            && self.skip.is_none()
            && !self.in_thead
    }

    /// Ends what is open and takes all that was built since the last time.
    pub(super) fn take(&mut self) -> Built {
        self.overflow.clear();
        self.close_to(1);
        self.flush_top();
        Built {
            blocks: std::mem::take(&mut self.frames[0].blocks),
            anchors: std::mem::take(&mut self.anchors),
            headings: self
                .headings
                .as_mut()
                .map(std::mem::take)
                .unwrap_or_default(),
            leaves: std::mem::take(&mut self.leaves),
        }
    }

    /// Starts a fresh, detached stack and returns the one it replaced. Used for
    /// footnote definitions, which are not part of the main flow and whose
    /// headings are not fragment targets. Pair it with [`Builder::reattach`].
    pub(super) fn detach(&mut self) -> Saved {
        Saved {
            frames: std::mem::replace(&mut self.frames, vec![Frame::new(Kind::Root, "", None)]),
            overflow: std::mem::take(&mut self.overflow),
            barrier: std::mem::take(&mut self.barrier),
            skip: self.skip.take(),
            anchors_enabled: std::mem::replace(&mut self.anchors_enabled, false),
            leaves: self.leaves,
        }
    }

    /// Ends a detached stack, restores `saved` and returns the detached blocks.
    pub(super) fn reattach(&mut self, saved: Saved) -> Vec<Block> {
        self.overflow.clear();
        self.close_to(1);
        let mut root = self.frames.pop().expect("root frame");
        flush_run(&mut root);
        self.frames = saved.frames;
        self.overflow = saved.overflow;
        self.barrier = saved.barrier;
        self.skip = saved.skip;
        self.anchors_enabled = saved.anchors_enabled;
        self.leaves = saved.leaves;
        root.blocks
    }

    // ---- stack helpers ---------------------------------------------------

    fn top(&self) -> &Frame {
        self.frames.last().expect("root frame")
    }

    fn top_mut(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("root frame")
    }

    /// Whether `kind` fits under the depth cap. A container that only holds
    /// other frames needs room for them too, so its content is never left
    /// without a place; a run of text and its formatting may exceed the cap a
    /// little, so the text of the deepest container keeps its form.
    fn can_push(&self, kind: &Kind) -> bool {
        let room = match kind {
            Kind::List { .. } | Kind::Row { .. } => 2,
            Kind::Table { .. } => 3,
            _ => 1,
        };
        let cap = if kind.is_inline() || kind.is_leaf() {
            MAX_DEPTH + TEXT_DEPTH
        } else {
            MAX_DEPTH
        };
        self.frames.len() + room <= cap + 1
    }

    /// The `summary` being built directly inside this builder's scope.
    fn summary_index(&self) -> Option<usize> {
        let floor = self.barrier.max(1);
        (floor..self.frames.len())
            .rev()
            .take_while(|&index| {
                self.frames[index].kind.is_inline()
                    || matches!(self.frames[index].kind, Kind::Summary { .. })
            })
            .find(|&index| matches!(self.frames[index].kind, Kind::Summary { .. }))
    }

    /// Takes a heading or paragraph inside a `summary` as part of its label: a
    /// `summary` holds no blocks, and the first heading gives it its level.
    fn summary_block(&mut self, index: usize, heading: Option<u8>) {
        self.close_to(index + 1);
        self.flattened_break();
        if let Kind::Summary { level } = &mut self.top_mut().kind {
            *level = level.or(heading);
        }
    }

    /// Index in the root's block list where the next block built here lands.
    /// Transparent `div`-like frames splice into their parent, so they count.
    fn root_index(&self) -> usize {
        let mut index = self.frames[0].blocks.len();
        for frame in &self.frames[1..] {
            if matches!(frame.kind, Kind::Flow) {
                index += frame.blocks.len();
            } else {
                break;
            }
        }
        index
    }

    fn add_anchor(&mut self, name: &str) {
        if self.anchors_enabled && !name.is_empty() {
            let block = self.root_index();
            self.anchors.push(Anchor {
                name: name.to_owned(),
                block,
                leaf: self.leaves,
            });
            if let Some(headings) = &mut self.headings {
                headings.push(false);
            }
        }
    }

    /// The slug of a heading holding `content`, registered as a fragment
    /// target. Empty inside a footnote, whose headings are not targets.
    fn heading_anchor(&mut self, content: &[Inline]) -> String {
        if !self.anchors_enabled {
            return String::new();
        }
        let mut text = String::new();
        plain_text(content, &mut text);
        let block = self.root_index();
        if let Some(headings) = &mut self.headings {
            headings.push(true);
            self.anchors.push(Anchor {
                name: slug(text.trim()),
                block,
                leaf: self.leaves,
            });
            return (self.anchors.len() - 1).to_string();
        }
        let anchor = self.slugger.slug(text.trim());
        self.add_anchor(&anchor);
        anchor
    }

    fn close_to(&mut self, len: usize) {
        while self.frames.len() > len.max(1) {
            self.pop_frame();
        }
    }

    // ---- Markdown side ---------------------------------------------------

    /// Opens a frame for a Markdown container or leaf. `None` when the depth
    /// cap is reached; the caller then flattens the node to text.
    pub(super) fn md_open(&mut self, node: MdNode) -> Option<Mark> {
        let mut tight = false;
        let (kind, align) = match node {
            MdNode::Paragraph => (Kind::Para, None),
            MdNode::Heading(level) => (Kind::Heading(level), None),
            MdNode::Quote => (Kind::Quote, None),
            MdNode::List {
                start,
                tight: is_tight,
            } => {
                tight = is_tight;
                (
                    Kind::List {
                        start,
                        items: Vec::new(),
                    },
                    None,
                )
            }
            MdNode::Item(checked) => (Kind::Item { checked }, None),
            MdNode::Table => (Kind::Table { rows: Vec::new() }, None),
            MdNode::Row { header } => (
                Kind::Row {
                    header,
                    cells: Vec::new(),
                },
                None,
            ),
            MdNode::Cell { header, align } => (Kind::Cell { header }, align),
            MdNode::Emphasis => (Kind::Emphasis, None),
            MdNode::Strong => (Kind::Strong, None),
            MdNode::Strike => (Kind::Strike, None),
            MdNode::Inserted => (Kind::Inserted, None),
            MdNode::Subscript => (Kind::Subscript, None),
            MdNode::Superscript => (Kind::Superscript, None),
            MdNode::Link { url, title } => (
                Kind::Link {
                    target: classify(&url),
                    title: (!title.is_empty()).then_some(title),
                },
                None,
            ),
        };
        let inline = kind.is_inline();
        if let (Kind::Para | Kind::Heading(_), Some(index)) = (&kind, self.summary_index()) {
            let level = match kind {
                Kind::Heading(level) => Some(level),
                _ => None,
            };
            self.summary_block(index, level);
            let mark = Mark {
                len: self.frames.len(),
                barrier: self.barrier,
            };
            self.barrier = self.frames.len();
            return Some(mark);
        }
        let structural_child = matches!(
            kind,
            Kind::Item { .. } | Kind::Row { .. } | Kind::Cell { .. }
        );
        if inline {
            self.ensure_context();
        } else if !structural_child {
            self.prepare_block();
        }
        if !self.can_push(&kind) {
            return None;
        }
        let mark = Mark {
            len: self.frames.len(),
            barrier: self.barrier,
        };
        let align = match kind {
            Kind::Cell { .. } => align,
            Kind::Table { .. } | Kind::Row { .. } => None,
            _ if inline => None,
            _ => self.top().align,
        };
        let mut frame = Frame::new(kind, "", align);
        frame.tight = tight;
        self.frames.push(frame);
        self.barrier = self.frames.len();
        Some(mark)
    }

    /// Closes everything opened since `mark`, including unclosed raw HTML.
    pub(super) fn md_close(&mut self, mark: Mark) {
        self.overflow.clear();
        self.close_to(mark.len);
        self.barrier = mark.barrier;
        if self.skip.as_ref().is_some_and(|skip| skip.inline) {
            self.skip = None;
        }
    }

    pub(super) fn md_leaf(&mut self, block: Block) {
        self.push_leaf_block(block);
    }

    pub(super) fn md_text(&mut self, text: &str) {
        self.push_text(text, false);
    }

    pub(super) fn md_inline(&mut self, inline: Inline) {
        self.push_inline(inline);
    }

    /// Adds a paragraph of plain text: a node flattened to its text.
    pub(super) fn md_flat_paragraph(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        self.prepare_block();
        let align = self.top().align;
        self.push_block_to_top(Block::Paragraph {
            align,
            content: vec![Inline::Text(text.to_owned())],
        });
    }

    // ---- block and inline insertion --------------------------------------

    /// Moves the pending run of the innermost frame into a paragraph.
    fn flush_top(&mut self) {
        let flushed = flush_run(self.top_mut());
        self.leaves += usize::from(flushed);
    }

    /// Prepares the stack for a new block: closes inline frames, closes a leaf
    /// block (a block tag implies the end of a `p`), supplies implied list
    /// and table parents, and flushes the pending run of text.
    fn prepare_block(&mut self) {
        while self.frames.len() > 1 && self.frames.len() > self.barrier {
            let top = self.top();
            if top.kind.is_inline() || top.kind.is_leaf() {
                self.pop_frame();
            } else {
                break;
            }
        }
        self.ensure_context();
        self.flush_top();
    }

    /// Supplies the implied `li`, `tr` and `td` for content placed directly in
    /// a list or table.
    fn ensure_context(&mut self) {
        loop {
            let implied = match self.top().kind {
                Kind::List { .. } => Kind::Item { checked: None },
                Kind::Table { .. } => Kind::Row {
                    header: false,
                    cells: Vec::new(),
                },
                Kind::Row { .. } => Kind::Cell { header: false },
                _ => return,
            };
            if !self.can_push(&implied) {
                return;
            }
            let align = matches!(implied, Kind::Item { .. })
                .then(|| self.top().align)
                .flatten();
            self.frames.push(Frame::new(implied, "", align));
        }
    }

    fn push_leaf_block(&mut self, block: Block) {
        self.prepare_block();
        self.push_block_to_top(block);
    }

    fn push_inline(&mut self, inline: Inline) {
        if self.skip.is_some() {
            return;
        }
        self.ensure_context();
        if self.top().kind.is_structural() {
            return;
        }
        let frame = self.top_mut();
        if matches!(frame.kind, Kind::Pre) {
            match inline {
                Inline::LineBreak | Inline::SoftBreak => frame.text.push('\n'),
                Inline::Text(text) | Inline::Code(text) => frame.text.push_str(&text),
                _ => {}
            }
            return;
        }
        push_merged(&mut frame.inlines, inline);
    }

    fn push_text(&mut self, text: &str, collapse: bool) {
        if self.skip.is_some() || text.is_empty() {
            return;
        }
        if matches!(self.top().kind, Kind::Pre) {
            let frame = self.top_mut();
            let text = if frame.text.is_empty() {
                text.strip_prefix('\n').unwrap_or(text)
            } else {
                text
            };
            frame.text.push_str(text);
            return;
        }
        if !collapse {
            self.push_inline(Inline::Text(text.to_owned()));
            return;
        }
        let top = self.top();
        let whitespace_only = text.chars().all(is_html_space);
        if whitespace_only
            && (top.kind.is_structural() || matches!(top.kind, Kind::Details { .. } | Kind::Root))
        {
            return;
        }
        let mut previous_space = matches!(
            top.inlines.last(),
            Some(Inline::Text(last)) if last.ends_with(' ')
        );
        let mut collapsed = String::with_capacity(text.len());
        for c in text.chars() {
            if is_html_space(c) {
                if !previous_space {
                    collapsed.push(' ');
                }
                previous_space = true;
            } else {
                collapsed.push(c);
                previous_space = false;
            }
        }
        if !collapsed.is_empty() {
            self.push_inline(Inline::Text(collapsed));
        }
    }

    // ---- popping ---------------------------------------------------------

    fn pop_frame(&mut self) {
        debug_assert!(self.frames.len() > 1);
        let mut frame = self.frames.pop().expect("a frame above the root");
        match std::mem::replace(&mut frame.kind, Kind::Root) {
            Kind::Root => {}
            Kind::Flow => {
                self.leaves += usize::from(flush_run(&mut frame));
                self.top_mut().blocks.append(&mut frame.blocks);
            }
            Kind::Para => {
                let content = take_content(&mut frame.inlines);
                if !content.is_empty() {
                    self.push_block_to_top(Block::Paragraph {
                        align: frame.align,
                        content,
                    });
                }
            }
            Kind::Heading(level) => {
                let content = take_content(&mut frame.inlines);
                if !content.is_empty() {
                    let anchor = self.heading_anchor(&content);
                    self.push_block_to_top(Block::Heading {
                        level,
                        align: frame.align,
                        anchor,
                        content,
                    });
                }
            }
            Kind::Pre => {
                let mut text = std::mem::take(&mut frame.text);
                if text.ends_with('\n') {
                    text.pop();
                }
                if !text.is_empty() {
                    self.push_block_to_top(Block::CodeBlock {
                        language: None,
                        text,
                    });
                }
            }
            Kind::Quote => {
                self.leaves += usize::from(flush_run(&mut frame));
                if !frame.blocks.is_empty() {
                    self.push_block_to_top(Block::BlockQuote(frame.blocks));
                }
            }
            Kind::List { start, items } => {
                if !items.is_empty() {
                    self.push_block_to_top(Block::List(List {
                        start,
                        tight: frame.tight,
                        items,
                    }));
                }
            }
            Kind::Item { checked } => {
                self.leaves += usize::from(flush_run(&mut frame));
                if let Kind::List { items, .. } = &mut self.top_mut().kind {
                    items.push(ListItem {
                        checked,
                        blocks: frame.blocks,
                    });
                }
            }
            Kind::Details {
                open,
                summary,
                heading,
            } => {
                self.leaves += usize::from(flush_run(&mut frame));
                self.push_block_to_top(Block::Details(Details {
                    open,
                    summary,
                    heading,
                    blocks: frame.blocks,
                }));
            }
            Kind::Summary { level } => {
                let content = take_content(&mut frame.inlines);
                let first = matches!(
                    &self.top().kind,
                    Kind::Details { summary, .. } if summary.is_empty()
                );
                if first {
                    let filled = !content.is_empty();
                    let heading = level.filter(|_| filled).map(|level| SummaryHeading {
                        level,
                        anchor: self.heading_anchor(&content),
                    });
                    if let Kind::Details {
                        summary,
                        heading: slot,
                        ..
                    } = &mut self.top_mut().kind
                    {
                        *summary = content;
                        *slot = heading;
                    }
                    self.leaves += usize::from(filled);
                    return;
                }
                if !content.is_empty() {
                    self.push_block_to_top(Block::Paragraph {
                        align: frame.align,
                        content,
                    });
                }
            }
            Kind::Table { rows } => {
                if !rows.is_empty() {
                    self.push_block_to_top(Block::Table(Table { rows }));
                }
            }
            Kind::Row { header, cells } => {
                if cells.is_empty() {
                    return;
                }
                let header = header || cells.iter().all(|cell| cell.header);
                if let Kind::Table { rows } = &mut self.top_mut().kind {
                    rows.push(TableRow { header, cells });
                }
            }
            Kind::Cell { header } => {
                self.leaves += usize::from(flush_run(&mut frame));
                if let Kind::Row { cells, .. } = &mut self.top_mut().kind {
                    cells.push(TableCell {
                        header,
                        align: frame.align,
                        blocks: frame.blocks,
                    });
                }
            }
            Kind::Emphasis => self.pop_inline(frame.inlines, Inline::Emphasis),
            Kind::Strong => self.pop_inline(frame.inlines, Inline::Strong),
            Kind::Strike => self.pop_inline(frame.inlines, Inline::Strikethrough),
            Kind::Inserted => self.pop_inline(frame.inlines, Inline::Inserted),
            Kind::Subscript => self.pop_inline(frame.inlines, Inline::Subscript),
            Kind::Superscript => self.pop_inline(frame.inlines, Inline::Superscript),
            Kind::Keyboard => self.pop_inline(frame.inlines, Inline::Keyboard),
            Kind::Code => {
                let mut text = String::new();
                plain_text(&frame.inlines, &mut text);
                if !text.is_empty() {
                    self.append_inline(Inline::Code(text));
                }
            }
            Kind::Link { target, title } => {
                if !frame.inlines.is_empty() {
                    self.append_inline(Inline::Link {
                        target,
                        title,
                        content: frame.inlines,
                    });
                }
            }
            Kind::Picture { dark } => {
                let image = frame.inlines.into_iter().find_map(|inline| match inline {
                    Inline::Image(image) => Some(image),
                    _ => None,
                });
                let image = match (image, dark) {
                    (Some(mut image), Some(dark)) => {
                        image.source = classify(&dark);
                        Some(image)
                    }
                    (Some(image), None) => Some(image),
                    (None, Some(dark)) => Some(Image {
                        source: classify(&dark),
                        alt: String::new(),
                        title: None,
                        width: None,
                        height: None,
                        align: None,
                    }),
                    (None, None) => None,
                };
                if let Some(image) = image {
                    self.append_inline(Inline::Image(image));
                }
            }
        }
    }

    fn pop_inline(&mut self, inlines: Vec<Inline>, wrap: fn(Vec<Inline>) -> Inline) {
        if !inlines.is_empty() {
            self.append_inline(wrap(inlines));
        }
    }

    /// Adds a finished inline to the frame below the one just popped.
    fn append_inline(&mut self, inline: Inline) {
        let frame = self.top_mut();
        if matches!(frame.kind, Kind::Pre) {
            return;
        }
        push_merged(&mut frame.inlines, inline);
    }

    fn push_block_to_top(&mut self, block: Block) {
        if matches!(
            block,
            Block::Paragraph { .. }
                | Block::Heading { .. }
                | Block::CodeBlock { .. }
                | Block::ThematicBreak
        ) {
            self.leaves += 1;
        }
        self.top_mut().blocks.push(block);
    }

    // ---- HTML ------------------------------------------------------------

    /// Tokenizes `html` and feeds it to the builder. `inline` is set for a
    /// fragment inside a Markdown paragraph, where block-level tags have no
    /// effect.
    pub(super) fn html_fragment(&mut self, html: &str, inline: bool) {
        let mut emitter = DefaultEmitter::<()>::default();
        emitter.naively_switch_states(true);
        let tokenizer = Tokenizer::new_with_emitter(html, emitter);
        let previous = std::mem::replace(&mut self.inline_context, inline);
        for token in tokenizer {
            let Ok(token) = token;
            match token {
                Token::StartTag(tag) => {
                    let name = String::from_utf8_lossy(&tag.name).into_owned();
                    self.start_tag(&name, &tag.attributes, inline);
                }
                Token::EndTag(tag) => {
                    let name = String::from_utf8_lossy(&tag.name).into_owned();
                    self.end_tag(&name);
                }
                Token::String(text) => {
                    let text = String::from_utf8_lossy(&text.value);
                    self.push_text(&text, true);
                }
                Token::Comment(_)
                | Token::Doctype(_)
                | Token::ProcessingInstruction(_)
                | Token::Error(_) => {}
            }
        }
        self.inline_context = previous;
    }

    fn start_tag(&mut self, name: &str, attributes: &Attributes, inline_fragment: bool) {
        if let Some(skip) = &mut self.skip {
            if skip.tag == "head" {
                if HEAD_CONTENT.contains(&name) {
                    return;
                }
                self.skip = None;
            } else {
                if skip.tag == name {
                    skip.depth += 1;
                }
                return;
            }
        }
        // Inside a `pre` only text, `br` and the elements that are dropped
        // matter; formatting tags are ignored.
        if matches!(self.top().kind, Kind::Pre) && self.overflow.is_empty() {
            match name {
                "br" => self.push_inline(Inline::LineBreak),
                _ if DROPPED.contains(&name) => self.begin_skip(name, inline_fragment),
                _ => {}
            }
            return;
        }
        if DROPPED.contains(&name) {
            self.begin_skip(name, inline_fragment);
            return;
        }
        let attrs = Attrs(attributes);
        if self.overflow_active() {
            if let Some(key) = overflow_key(name) {
                self.overflow_start(key);
                return;
            }
        }
        if self.inline_context && (BLOCK_NAMES.contains(&name) || FLOW_BLOCKS.contains(&name)) {
            return;
        }
        match name {
            "br" => self.push_inline(Inline::LineBreak),
            "hr" => self.push_leaf_block(Block::ThematicBreak),
            "img" => {
                let image = image_from(&attrs);
                self.push_inline(Inline::Image(image));
            }
            "source" => {
                if let Kind::Picture { dark } = &mut self.top_mut().kind {
                    if dark.is_none() && media_is_dark(attrs.get("media").as_deref()) {
                        *dark = attrs.get("srcset").and_then(|s| first_candidate(&s));
                    }
                }
            }
            _ if VOID_IGNORED.contains(&name) => {
                if name == "tbody" || name == "tfoot" {
                    self.in_thead = false;
                }
            }
            "thead" => self.in_thead = true,
            "a" => self.start_link(&attrs),
            "b" | "strong" => self.open_inline(Kind::Strong, "strong_b"),
            "i" | "em" => self.open_inline(Kind::Emphasis, "em_i"),
            "s" | "del" => self.open_inline(Kind::Strike, "s_del"),
            "ins" => self.open_inline(Kind::Inserted, "ins"),
            "sub" => self.open_inline(Kind::Subscript, "sub"),
            "sup" => self.open_inline(Kind::Superscript, "sup"),
            "kbd" => self.open_inline(Kind::Keyboard, "kbd"),
            "code" => self.open_inline(Kind::Code, "code"),
            "picture" => self.open_inline(Kind::Picture { dark: None }, "picture"),
            "p" => match self.summary_index() {
                Some(index) => self.summary_block(index, None),
                None => self.open_block(Kind::Para, "p", align_of(&attrs)),
            },
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name.as_bytes()[1] - b'0';
                match self.summary_index() {
                    Some(index) => self.summary_block(index, Some(level)),
                    None => self.open_block(Kind::Heading(level), "h", align_of(&attrs)),
                }
            }
            "pre" => self.open_block(Kind::Pre, "pre", None),
            "xmp" | "plaintext" => self.open_block(Kind::Pre, "pre", None),
            "blockquote" => self.open_block(Kind::Quote, "blockquote", None),
            "ul" | "ol" => {
                let start = (name == "ol")
                    .then(|| {
                        attrs
                            .get("start")
                            .and_then(|s| s.trim().parse::<u64>().ok())
                            .filter(|start| *start <= MAX_LIST_START)
                    })
                    .map(|start| start.unwrap_or(1));
                let key = if name == "ol" { "ol" } else { "ul" };
                self.open_block(
                    Kind::List {
                        start,
                        items: Vec::new(),
                    },
                    key,
                    None,
                );
                if matches!(self.top().kind, Kind::List { .. }) && self.top().key == key {
                    self.top_mut().tight = true;
                }
            }
            "li" => self.open_item(),
            "details" => {
                let open = attrs.has("open");
                self.open_block(
                    Kind::Details {
                        open,
                        summary: Vec::new(),
                        heading: None,
                    },
                    "details",
                    None,
                );
            }
            "summary" => self.open_summary(),
            "table" => self.open_block(Kind::Table { rows: Vec::new() }, "table", None),
            "tr" => self.open_row(),
            "td" | "th" => self.open_cell(name == "th", align_of(&attrs)),
            _ if FLOW_BLOCKS.contains(&name) => {
                let align = if name == "div" {
                    align_of(&attrs)
                } else {
                    None
                };
                self.open_block(Kind::Flow, "div", align);
            }
            _ => {}
        }
        if let Some(id) = attrs.get("id") {
            self.add_anchor(id.trim());
        }
        if name == "a" {
            if let Some(anchor) = attrs.get("name") {
                self.add_anchor(anchor.trim());
            }
        }
    }

    fn begin_skip(&mut self, name: &str, inline: bool) {
        self.skip = Some(Skip {
            tag: name.to_owned(),
            depth: 1,
            inline,
        });
    }

    fn end_tag(&mut self, name: &str) {
        if let Some(skip) = &mut self.skip {
            if skip.tag == name {
                skip.depth -= 1;
                if skip.depth == 0 {
                    self.skip = None;
                }
            }
            return;
        }
        if matches!(self.top().kind, Kind::Pre) && self.overflow.is_empty() {
            if matches!(name, "pre" | "xmp") {
                self.pop_frame();
            }
            return;
        }
        if self.inline_context && (BLOCK_NAMES.contains(&name) || FLOW_BLOCKS.contains(&name)) {
            return;
        }
        let key = match name {
            "b" | "strong" => "strong_b",
            "i" | "em" => "em_i",
            "s" | "del" => "s_del",
            "ins" => "ins",
            "sub" => "sub",
            "sup" => "sup",
            "kbd" => "kbd",
            "code" => "code",
            "picture" => "picture",
            "a" => "a",
            "p" => "p",
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "h",
            "pre" | "xmp" => "pre",
            "blockquote" => "blockquote",
            "ul" => "ul",
            "ol" => "ol",
            "li" => "li",
            "details" => "details",
            "summary" => "summary",
            "table" => "table",
            "tr" => "tr",
            "td" | "th" => "td",
            "thead" => {
                self.in_thead = false;
                return;
            }
            _ if FLOW_BLOCKS.contains(&name) => "div",
            _ => return,
        };
        self.close_matching(key);
    }

    /// Closes the nearest open element with `key` and everything above it.
    fn close_matching(&mut self, key: &'static str) {
        if self.overflow_end(key) {
            return;
        }
        let inline_target = matches!(
            key,
            "strong_b"
                | "em_i"
                | "s_del"
                | "ins"
                | "sub"
                | "sup"
                | "kbd"
                | "code"
                | "picture"
                | "a"
        );
        let table_target = matches!(key, "table" | "tr" | "td");
        let floor = self.barrier.max(1);
        let mut found = None;
        for index in (floor..self.frames.len()).rev() {
            let frame = &self.frames[index];
            if frame.key == key {
                found = Some(index);
                break;
            }
            if inline_target && !frame.kind.is_inline() {
                break;
            }
            if !table_target && matches!(frame.kind, Kind::Cell { .. } | Kind::Table { .. }) {
                break;
            }
        }
        if let Some(index) = found {
            self.close_to(index);
        }
    }

    fn open_inline(&mut self, kind: Kind, key: &'static str) {
        self.ensure_context();
        if !self.can_push(&kind) {
            self.overflow.push(key);
            return;
        }
        self.frames.push(Frame::new(kind, key, None));
    }

    fn open_block(&mut self, kind: Kind, key: &'static str, own: Option<Align>) {
        self.prepare_block();
        if !self.can_push(&kind) {
            self.overflow.push(key);
            self.flattened_break();
            return;
        }
        let align = match kind {
            Kind::Table { .. } => None,
            _ => own.or(self.top().align),
        };
        self.frames.push(Frame::new(kind, key, align));
    }

    fn open_item(&mut self) {
        // An `li` ends the previous `li` of the nearest list and, without a
        // list, makes an implied one.
        let floor = self.barrier.max(1);
        let list = (floor..self.frames.len()).rev().find(|&index| {
            matches!(self.frames[index].kind, Kind::List { .. })
                && !self.frames[index + 1..]
                    .iter()
                    .any(|f| matches!(f.kind, Kind::Cell { .. } | Kind::Table { .. }))
        });
        match list {
            Some(index) => self.close_to(index + 1),
            None => self.open_block(
                Kind::List {
                    start: None,
                    items: Vec::new(),
                },
                "ul",
                None,
            ),
        }
        if !matches!(self.top().kind, Kind::List { .. }) {
            return;
        }
        let item = Kind::Item { checked: None };
        if !self.can_push(&item) {
            self.overflow.push("li");
            return;
        }
        let align = self.top().align;
        self.frames.push(Frame::new(item, "li", align));
    }

    fn open_summary(&mut self) {
        let in_details =
            matches!(self.top().kind, Kind::Details { .. }) && self.overflow.is_empty();
        if !in_details {
            // A stray `summary` is a plain block of text.
            self.open_block(Kind::Para, "summary", None);
            return;
        }
        let summary = Kind::Summary { level: None };
        if !self.can_push(&summary) {
            self.overflow.push("summary");
            return;
        }
        self.flush_top();
        self.frames.push(Frame::new(summary, "summary", None));
    }

    fn open_row(&mut self) {
        let Some(table) = self.find_table() else {
            return;
        };
        self.close_to(table + 1);
        let row = Kind::Row {
            header: self.in_thead,
            cells: Vec::new(),
        };
        if !self.can_push(&row) {
            self.overflow.push("tr");
            return;
        }
        self.frames.push(Frame::new(row, "tr", None));
    }

    fn open_cell(&mut self, header: bool, align: Option<Align>) {
        let Some(table) = self.find_table() else {
            return;
        };
        let row = (table + 1..self.frames.len())
            .rev()
            .find(|&index| matches!(self.frames[index].kind, Kind::Row { .. }));
        match row {
            Some(index) => self.close_to(index + 1),
            None => {
                self.close_to(table + 1);
                self.open_row();
            }
        }
        if !matches!(self.top().kind, Kind::Row { .. }) {
            return;
        }
        let cell = Kind::Cell { header };
        if !self.can_push(&cell) {
            self.overflow.push("td");
            return;
        }
        self.frames.push(Frame::new(cell, "td", align));
    }

    /// Nearest open `table` within this builder's scope.
    fn find_table(&self) -> Option<usize> {
        let floor = self.barrier.max(1);
        (floor..self.frames.len())
            .rev()
            .find(|&index| matches!(self.frames[index].kind, Kind::Table { .. }))
    }

    fn start_link(&mut self, attrs: &Attrs<'_>) {
        // A link never contains another link: the new one ends the old.
        let floor = self.barrier.max(1);
        for index in (floor..self.frames.len()).rev() {
            let frame = &self.frames[index];
            if !frame.kind.is_inline() {
                break;
            }
            if matches!(frame.kind, Kind::Link { .. }) {
                self.close_to(index);
                break;
            }
        }
        let href = attrs.get("href").unwrap_or_default();
        if href.trim().is_empty() {
            return;
        }
        let title = attrs.get("title").filter(|t| !t.is_empty());
        self.open_inline(
            Kind::Link {
                target: classify(&href),
                title,
            },
            "a",
        );
    }

    // ---- depth overflow --------------------------------------------------

    fn overflow_active(&self) -> bool {
        !self.overflow.is_empty()
    }

    /// Records a start tag beyond the depth cap so its text stays in the flow.
    fn overflow_start(&mut self, key: &'static str) {
        self.overflow.push(key);
        if is_block_key(key) {
            self.flattened_break();
        }
    }

    /// A line break standing for a flattened block boundary.
    fn flattened_break(&mut self) {
        let inlines = &mut self.top_mut().inlines;
        if !matches!(inlines.last(), None | Some(Inline::SoftBreak)) {
            inlines.push(Inline::SoftBreak);
        }
    }

    /// Handles an end tag while flattened elements are open. Returns `true`
    /// when the tag was consumed.
    fn overflow_end(&mut self, key: &'static str) -> bool {
        if self.overflow.is_empty() {
            return false;
        }
        if let Some(index) = self.overflow.iter().rposition(|open| *open == key) {
            self.overflow.truncate(index);
            if is_block_key(key) {
                self.flattened_break();
            }
            return true;
        }
        // A tag for an element below the cap closes every flattened one.
        self.overflow.clear();
        false
    }
}

/// Kinds of Markdown nodes the converter opens as frames.
pub(super) enum MdNode {
    Paragraph,
    Heading(u8),
    Quote,
    List { start: Option<u64>, tight: bool },
    Item(Option<bool>),
    Table,
    Row { header: bool },
    Cell { header: bool, align: Option<Align> },
    Emphasis,
    Strong,
    Strike,
    Inserted,
    Subscript,
    Superscript,
    Link { url: String, title: String },
}

struct Attrs<'a>(&'a Attributes);

impl Attrs<'_> {
    fn get(&self, name: &str) -> Option<String> {
        self.0
            .get(name.as_bytes())
            .map(|value| String::from_utf8_lossy(&value.value).into_owned())
    }

    fn has(&self, name: &str) -> bool {
        self.0.contains_key(name.as_bytes())
    }
}

fn is_html_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

fn push_merged(inlines: &mut Vec<Inline>, inline: Inline) {
    if let Inline::Text(text) = &inline {
        if let Some(Inline::Text(last)) = inlines.last_mut() {
            last.push_str(text);
            return;
        }
    }
    inlines.push(inline);
}

/// Moves the pending run of a flow frame into a paragraph block. Returns
/// whether there was one.
fn flush_run(frame: &mut Frame) -> bool {
    if frame.kind.is_leaf() || frame.inlines.is_empty() {
        return false;
    }
    let content = take_content(&mut frame.inlines);
    if content.is_empty() {
        return false;
    }
    frame.blocks.push(Block::Paragraph {
        align: frame.align,
        content,
    });
    true
}

/// Takes a run of inlines with the whitespace at both ends trimmed. Empty when
/// nothing but whitespace was in it.
fn take_content(inlines: &mut Vec<Inline>) -> Vec<Inline> {
    let mut content = std::mem::take(inlines);
    let leading = content
        .iter()
        .take_while(|inline| match inline {
            Inline::Text(text) => text.chars().all(is_html_space),
            Inline::SoftBreak => true,
            _ => false,
        })
        .count();
    content.drain(..leading);
    if let Some(Inline::Text(first)) = content.first_mut() {
        let trimmed = first.trim_start_matches(is_html_space);
        if trimmed.len() != first.len() {
            *first = trimmed.to_owned();
        }
    }
    while matches!(
        content.last(),
        Some(Inline::SoftBreak) | Some(Inline::Text(_))
    ) {
        match content.last_mut() {
            Some(Inline::Text(last)) => {
                let trimmed = last.trim_end_matches(is_html_space).len();
                if trimmed == 0 {
                    content.pop();
                } else {
                    last.truncate(trimmed);
                    break;
                }
            }
            _ => {
                content.pop();
            }
        }
    }
    content
}

fn align_of(attrs: &Attrs<'_>) -> Option<Align> {
    parse_align(attrs.get("align").as_deref())
}

fn parse_align(value: Option<&str>) -> Option<Align> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "left" => Some(Align::Left),
        "center" => Some(Align::Center),
        "right" => Some(Align::Right),
        _ => None,
    }
}

fn image_from(attrs: &Attrs<'_>) -> Image {
    Image {
        source: classify(&attrs.get("src").unwrap_or_default()),
        alt: attrs.get("alt").unwrap_or_default(),
        title: attrs.get("title").filter(|title| !title.is_empty()),
        width: attrs.get("width").and_then(|v| parse_dimension(&v)),
        height: attrs.get("height").and_then(|v| parse_dimension(&v)),
        align: align_of(attrs),
    }
}

/// Parses `width` or `height`: pixels (`128`, `128px`) or a percentage.
pub(super) fn parse_dimension(value: &str) -> Option<Dimension> {
    let value = value.trim().to_ascii_lowercase();
    let (number, percent) = match value.strip_suffix('%') {
        Some(number) => (number, true),
        None => (value.strip_suffix("px").unwrap_or(&value), false),
    };
    let number: f64 = number.trim().parse().ok()?;
    if !number.is_finite() || number < 0.5 {
        return None;
    }
    if percent {
        Some(Dimension::Percent(number.round().min(100.0) as u32))
    } else {
        Some(Dimension::Pixels(number.round().min(16_384.0) as u32))
    }
}

/// The only `media` a source may have to be chosen: Made's theme is dark.
fn media_is_dark(media: Option<&str>) -> bool {
    media.is_some_and(|media| {
        let compact: String = media
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect();
        compact == "(prefers-color-scheme:dark)"
    })
}

/// First URL of a `srcset`.
fn first_candidate(srcset: &str) -> Option<String> {
    let trimmed = srcset.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    let url: &str = trimmed.split(char::is_whitespace).next()?;
    let url = url.trim_end_matches(',');
    (!url.is_empty()).then(|| url.to_owned())
}

/// Matching key of a start tag that is flattened by the depth cap.
fn overflow_key(name: &str) -> Option<&'static str> {
    Some(match name {
        "b" | "strong" => "strong_b",
        "i" | "em" => "em_i",
        "s" | "del" => "s_del",
        "ins" => "ins",
        "sub" => "sub",
        "sup" => "sup",
        "kbd" => "kbd",
        "code" => "code",
        "picture" => "picture",
        "a" => "a",
        "p" => "p",
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "h",
        "pre" | "xmp" => "pre",
        "blockquote" => "blockquote",
        "ul" => "ul",
        "ol" => "ol",
        "li" => "li",
        "details" => "details",
        "summary" => "summary",
        "table" => "table",
        "tr" => "tr",
        "td" | "th" => "td",
        _ if FLOW_BLOCKS.contains(&name) => "div",
        _ => return None,
    })
}

fn is_block_key(key: &str) -> bool {
    !matches!(
        key,
        "strong_b" | "em_i" | "s_del" | "ins" | "sub" | "sup" | "kbd" | "code" | "picture" | "a"
    )
}
