//! Markdown that is still being written.
//!
//! [`MarkdownStream`] takes text in pieces and gives, after every one of them,
//! what [`super::parse_markdown`] gives for the whole text so far. The text is
//! kept in parts, each one or a few blocks. A part that no later text can
//! change is finished: it is parsed again only when a link or footnote it
//! mentions gets its definition later. The last part is the open end, which is
//! parsed again as a whole.
//!
//! **Where a part ends.** `comrak` reads lines, and what it carries from one
//! line to the next is the chain of open blocks. A line before which that chain
//! is certain to be empty can start a text of its own, and the blocks before it
//! are finished. [`cuts`] finds these lines from the parsed blocks. The raw HTML
//! elements that span blocks are the model's and not the parser's, so a part
//! also ends only where none is open.
//!
//! **What crosses parts.** Reference definitions, footnotes and the slugs of
//! headings. Definitions of finished parts are given to later ones through the
//! parser's callback for unknown references, which also tells what each part
//! looked up. Footnotes are numbered within their part, and [`Numbers`] turns
//! that into the numbers of the document. Slugs are made unique when asked for.
//!
//! **Bounds.** The parser bounds what references and short table rows can expand
//! to, but per text. The stream counts both over all parts.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, PoisonError};

use comrak::nodes::{AstNode, NodeValue};
use comrak::options::{BrokenLinkCallback, BrokenLinkReference};
use comrak::{parse_document, Arena, ResolvedReference};

use super::html::Builder;
use super::links::Slugger;
use super::markdown::{options, Allowance, Converter, Note as Counted};
use super::model::{
    Anchor, Block, Document, Footnote, Inline, List, ParseKey, SummaryHeading, Table,
};

/// What references may expand to beyond twice the length of the text, and the
/// cells short table rows may be given beyond that length: the floors of the
/// parser's own bounds.
const LINK_FLOOR: usize = 100_000;
const CELL_FLOOR: usize = 500_000;
/// Bytes of plain text that take as long as a cell of a table.
const CELL_WEIGHT: usize = 8;
/// Label of the texts that look a definition up. A document cannot use it to
/// more than its own confusion.
const PROBE: char = '\u{1}';
/// Label that ends what is put before a text: lookups count from there.
const BEGIN: char = '\u{2}';
/// Longest label of a reference, in bytes.
const LABEL_MAX: usize = 1000;
const BOM: char = '\u{feff}';

/// A footnote as a part mentions it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteRef {
    /// What names the footnote, see [`MarkdownStream::note`].
    pub key: Arc<str>,
    /// How often the part references it.
    pub references: usize,
}

/// The definition of a footnote.
pub struct Note {
    key: Arc<str>,
    /// The label as written.
    pub label: String,
    /// Its content. References in it are numbered by [`Self::refs`].
    pub blocks: Vec<Block>,
    /// The footnotes its content references.
    pub refs: Arc<[NoteRef]>,
}

#[derive(Debug)]
struct PartAnchor {
    /// A slug, not yet unique, or a name.
    name: String,
    heading: bool,
    block: usize,
    leaf: usize,
}

/// Some blocks of the document that follow each other.
#[derive(Default)]
pub struct Part {
    source: Range<usize>,
    /// Its blocks. The number of a footnote reference in them is its place in
    /// [`Self::refs`], from 1, and its occurrence counts within the part. The
    /// `anchor` of a heading is no slug.
    pub blocks: Vec<Block>,
    /// The footnotes it references, in order of first reference.
    pub refs: Arc<[NoteRef]>,
    notes: Vec<Note>,
    anchors: Vec<PartAnchor>,
    leaves: usize,
    /// The references it looked up that it does not define itself.
    lookups: Arc<HashSet<String>>,
    links: usize,
    cells: usize,
}

impl Part {
    /// Its text, as a range of bytes of the document.
    #[must_use]
    pub fn source(&self) -> Range<usize> {
        self.source.clone()
    }
}

/// What an update did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    /// The parts from this one on are new.
    pub from: usize,
}

/// Counts what was parsed, for tests and diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Work {
    /// Bytes given to the parser, those of definitions put before a text
    /// included.
    pub parsed: usize,
    /// Finished parts parsed again for a definition that came later.
    pub again: usize,
}

type Links = HashMap<String, Arc<ResolvedReference>>;

/// The definitions of some parts.
#[derive(Debug, Default)]
struct Names {
    links: Links,
    /// Part and place in it of each footnote.
    notes: HashMap<Arc<str>, (usize, usize)>,
}

impl Names {
    /// What a lookup of each of them asks for.
    fn labels(&self) -> impl Iterator<Item = String> + '_ {
        let notes = self.notes.keys().map(|key| note_label(key));
        self.links.keys().cloned().chain(notes)
    }
}

/// A Markdown text that grows at its end.
pub struct MarkdownStream {
    text: String,
    /// The last one is the open end.
    parts: Vec<Part>,
    /// Length of the text the parts are of.
    parsed: usize,
    /// Definitions of the finished parts, which are final: the first one of a
    /// label counts.
    names: Names,
    /// Those of the open end.
    open: Names,
    links: usize,
    cells: usize,
    work: Work,
    failed: bool,
}

/// Without the text, which may be a conversation.
impl std::fmt::Debug for MarkdownStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkdownStream")
            .field("bytes", &self.text.len())
            .field("parts", &self.parts.len())
            .field("work", &self.work)
            .finish_non_exhaustive()
    }
}

impl Default for MarkdownStream {
    fn default() -> Self {
        Self::new()
    }
}

impl MarkdownStream {
    /// An empty text.
    #[must_use]
    pub fn new() -> Self {
        Self {
            text: String::new(),
            parts: vec![Part::default()],
            parsed: 0,
            names: Names::default(),
            open: Names::default(),
            links: 0,
            cells: 0,
            work: Work::default(),
            failed: false,
        }
    }

    /// Adds `text` at the end. Nothing is parsed until [`Self::update`].
    pub fn push(&mut self, text: &str) {
        self.text.push_str(text);
    }

    /// The text so far.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The text the next update has to parse, empty when there is nothing new.
    #[must_use]
    pub fn pending(&self) -> &str {
        if self.parsed == self.text.len() {
            return "";
        }
        &self.text[self.open_start()..]
    }

    /// How much work the next update may be, in bytes of plain text: more than
    /// is pending where a few characters make many cells of a table or define
    /// what the finished parts mention.
    #[must_use]
    pub fn weight(&self) -> usize {
        let pending = self.pending();
        let mut weight = pending.len();
        if pending.contains("]:") {
            weight += self.text.len();
        }
        let (mut rows, mut columns) = (0_usize, 0);
        for line in pending.split(['\n', '\r']) {
            rows += 1;
            columns = columns.max(line.bytes().filter(|byte| *byte == b'|').count());
        }
        let cells = rows
            .saturating_mul(columns)
            .min(CELL_FLOOR.max(self.text.len()));
        weight.saturating_add(cells.saturating_mul(CELL_WEIGHT))
    }

    /// The parts as of the last update. The last one is the open end.
    #[must_use]
    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// What was parsed since the start.
    #[must_use]
    pub const fn work(&self) -> Work {
        self.work
    }

    /// The footnote named by `key`, a [`NoteRef::key`].
    #[must_use]
    pub fn note(&self, key: &str) -> Option<&Note> {
        let (part, index) = *self
            .names
            .notes
            .get(key)
            .or_else(|| self.open.notes.get(key))?;
        self.parts[part].notes.get(index)
    }

    fn open_start(&self) -> usize {
        self.parts.last().map_or(0, |part| part.source.start)
    }

    /// Parses what was added. `None` when nothing was.
    ///
    /// Should the parser fail, the text is shown as it is written.
    pub fn update(&mut self) -> Option<Change> {
        if self.parsed == self.text.len() {
            return None;
        }
        if !self.failed {
            let from = catch_unwind(AssertUnwindSafe(|| self.advance()));
            if let Ok(from) = from {
                self.parsed = self.text.len();
                return Some(Change { from });
            }
            self.failed = true;
            self.names = Names::default();
            self.open = Names::default();
        }
        self.parsed = self.text.len();
        self.parts = vec![Part {
            blocks: vec![Block::CodeBlock {
                language: None,
                text: self.text.clone(),
            }],
            leaves: 1,
            ..Part::default()
        }];
        Some(Change { from: 0 })
    }

    fn advance(&mut self) -> usize {
        let finished = self.parts.len() - 1;
        let mut next = self.open_start();
        let before = std::mem::take(&mut self.open);
        // The labels that became final, and those the parts from `finished` to
        // `apart` were parsed without.
        let (mut new, mut later) = (HashSet::new(), HashSet::new());
        let mut apart = finished;
        self.parts.pop();
        loop {
            let mut parsed = self.parse(next..self.text.len(), End::Open);
            if let Some(part) = self.parts.last_mut() {
                part.source.end = part.source.end.max(parsed.lead);
            }
            let start = parsed.lead;
            let cut = parsed.done.last().map_or(start, |part| part.source.end);
            // A definition in the open end is not final, so the finished parts
            // must not have used it unnoticed: they are parsed on their own.
            let mixed = cut > start && !definition_labels(&self.text[cut..]).is_empty();
            if mixed {
                parsed = self.parse(start..cut, End::Closed);
                parsed.done.push(std::mem::take(&mut parsed.tail));
            }
            let first = self.parts.len();
            let mut labels = Vec::new();
            if cut > start {
                for (label, link) in parsed.links.drain() {
                    labels.push(label.clone());
                    self.names.links.entry(label).or_insert(link);
                }
            }
            for (index, part) in parsed.done.iter().enumerate() {
                self.links += part.links;
                self.cells += part.cells;
                for (place, note) in part.notes.iter().enumerate() {
                    labels.push(note_label(&note.key));
                    let at = (first + index, place);
                    let key = Arc::clone(&note.key);
                    self.names.notes.entry(key).or_insert(at);
                }
            }
            if apart > finished {
                later.extend(labels.iter().cloned());
            }
            new.extend(labels);
            self.parts.append(&mut parsed.done);
            if !mixed {
                self.open.links = parsed.links;
                let at = self.parts.len();
                for (place, note) in parsed.tail.notes.iter().enumerate() {
                    let key = Arc::clone(&note.key);
                    self.open.notes.entry(key).or_insert((at, place));
                }
                self.parts.push(parsed.tail);
                break;
            }
            apart = self.parts.len();
            next = cut;
        }
        later.extend(self.open.labels());

        // The parts that were finished before knew other definitions in the
        // open end.
        let mut changed = HashSet::new();
        for label in before.labels().chain(self.open.labels()).chain(new) {
            let same = match label.strip_prefix('^') {
                Some(key) if before.notes.contains_key(key) => self.note(key).is_some(),
                Some(key) if self.note(key).is_some() => false,
                _ => match (before.links.get(&label), self.link(&label)) {
                    (Some(old), Some(new)) => old.url == new.url && old.title == new.title,
                    (old, new) => old.is_none() && new.is_none(),
                },
            };
            if !same {
                changed.insert(label);
            }
        }
        let mut from = finished;
        // Mostly there is no definition to look for.
        let all = if changed.is_empty() && later.is_empty() {
            0..0
        } else {
            0..apart
        };
        for index in all {
            let labels = if index < finished { &changed } else { &later };
            if share(labels, &self.parts[index].lookups) {
                self.parse_again(index);
                from = from.min(index);
            }
        }
        from
    }

    fn link(&self, label: &str) -> Option<&Arc<ResolvedReference>> {
        let open = || self.open.links.get(label);
        self.names.links.get(label).or_else(open)
    }

    fn parse_again(&mut self, index: usize) {
        let source = self.parts[index].source.clone();
        self.links -= self.parts[index].links;
        self.cells -= self.parts[index].cells;
        let part = self.parse(source, End::Again(index)).tail;
        self.links += part.links;
        self.cells += part.cells;
        self.work.again += 1;
        self.parts[index] = part;
    }

    /// Parses the text at `range`.
    fn parse(&mut self, range: Range<usize>, end: End) -> Parsed {
        let again = match end {
            End::Again(part) => Some(part),
            End::Open | End::Closed => None,
        };
        let mut start = range.start;
        if start == 0 && self.text.starts_with(BOM) {
            start = BOM.len_utf8().min(range.end);
        }
        let source = &self.text[start..range.end];
        // A definition of `part` itself is found in its text.
        let note_of = |key: &str| {
            let open = || self.open.notes.get(key).filter(|_| again.is_some());
            let found = self.names.notes.get(key).or_else(open);
            found.filter(|(part, _)| again != Some(*part))
        };
        let keys = NoteKeys::of(source);
        let labels = definition_labels(source);
        let folded = fold(labels.iter().map(String::as_str));

        // What is known of other parts is put before the text.
        let mut prefix = String::new();
        let mut known = HashSet::new();
        for key in keys.keys() {
            if let Some((part, index)) = note_of(key) {
                if known.insert(Arc::clone(key)) {
                    let label = &self.parts[*part].notes[*index].label;
                    prefix.push_str(&format!("[^{label}]:\n"));
                }
            }
        }
        if !known.is_empty() {
            prefix.push('\n');
        }
        // The parser drops a footnote nobody references, and later text may.
        for label in keys.labels() {
            prefix.push_str(&format!("[^{label}] "));
        }
        if keys.labels().next().is_some() {
            prefix.push_str("\n\n");
        }
        let mut probes = Vec::new();
        let mut seen = HashSet::new();
        for (label, key) in labels.iter().zip(folded) {
            let Some(key) = key.filter(|key| seen.insert(key.clone())) else {
                continue;
            };
            match self.names.links.get(&key) {
                Some(link) => define(&mut prefix, label, link),
                None if again.is_none() => {
                    prefix.push_str(&format!("[{PROBE}][{label}]\n\n"));
                    probes.push(key);
                }
                None => {}
            }
        }
        // The parser takes such a mark at its start for that of the text.
        if !prefix.is_empty() || source.starts_with(BOM) {
            prefix.push_str(&format!("[{BEGIN}]\n\n"));
        }
        let above = prefix.bytes().filter(|byte| *byte == b'\n').count();

        let limit = |floor: usize, times: usize| floor.saturating_add(times * self.text.len());
        let allowance = Allowance {
            links: limit(LINK_FLOOR, 2).saturating_sub(self.links),
            cells: limit(CELL_FLOOR, 1).saturating_sub(self.cells),
        };
        let found = Arc::new(Mutex::new(Found {
            counting: prefix.is_empty(),
            left: allowance.links,
            labels: HashSet::new(),
        }));
        let resolver = Resolver {
            finals: &self.names.links,
            open: again.is_some().then_some(&self.open.links),
            found: Arc::clone(&found),
        };
        let mut options = options();
        options.parse.broken_link_callback = Some(Arc::new(resolver));
        let joined;
        let whole = if prefix.is_empty() {
            source
        } else {
            joined = prefix + source;
            &joined
        };
        let arena = Arena::new();
        let root = parse_document(&arena, whole, &options);
        self.work.parsed += whole.len();

        let mut links = Links::new();
        let mut asked = probes.into_iter();
        let mut tops = Vec::new();
        let mut notes = Vec::new();
        // The paragraph with the references above.
        let mut skip = keys.labels().next().is_some();
        for node in root.children() {
            let ast = node.data.borrow();
            let line = ast.sourcepos.start.line;
            let note = matches!(ast.value, NodeValue::FootnoteDefinition(_));
            if line > above {
                let top = Top {
                    node,
                    start: line - above - 1,
                    end: ast.sourcepos.end.line.saturating_sub(above + 1),
                };
                if note { &mut notes } else { &mut tops }.push(top);
            } else if note || std::mem::take(&mut skip) {
            } else if let Some(key) = asked.next() {
                if let Some(link) = first_link(node) {
                    links.insert(key, Arc::new(link));
                }
            }
        }
        // The parser puts them at the end, wherever they are.
        notes.sort_by_key(|note| note.start);

        let lines = lines(source, end == End::Open);
        let cuts = match end {
            End::Open => cuts(source, &lines, &tops, &notes),
            End::Closed => {
                let mut cuts = cuts(source, &lines, &tops, &notes);
                cuts.retain(|cut| *cut < lines.len());
                cuts
            }
            End::Again(_) => Vec::new(),
        };
        let lookups = {
            let mut found = found.lock().unwrap_or_else(PoisonError::into_inner);
            let mut labels = std::mem::take(&mut found.labels);
            // The parser does not ask for a footnote before another label.
            labels.extend(keys.keys().map(|key| note_label(key)));
            Arc::new(labels)
        };
        let mut making = Making {
            converter: Converter::new(Builder::in_parts()),
            keys,
            notes: Vec::new(),
        };
        making.converter.allowance = allowance;
        let place = |line: usize| lines.get(line).map_or(source.len(), |line| line.start);
        let mut done: Vec<Part> = Vec::new();
        let mut lead = range.start;
        let mut from = 0;
        let mut at = range.start;
        let take = |making: &mut Making<'_>, from: usize, to: usize, at: usize| {
            let text = &source[from..to];
            let mut part = making.take();
            part.source = at..start + to;
            if text.contains('[') {
                part.lookups = Arc::clone(&lookups);
            }
            part
        };
        let mut tops = tops.into_iter().peekable();
        let mut notes = notes.into_iter().peekable();
        for cut in cuts {
            while let Some(top) = tops.next_if(|top| top.start < cut) {
                making.converter.block(top.node);
            }
            while let Some(note) = notes.next_if(|note| note.start < cut) {
                making.define(note.node);
            }
            let to = place(cut);
            let blank = lines.iter().take(cut).rev();
            let blank = blank
                .take_while(|line| line.start >= from)
                .all(|line| line.blank);
            if blank && (range.start > 0 || !done.is_empty()) {
                // The part before takes blank lines, as they show nothing.
                match done.last_mut() {
                    Some(part) => part.source.end = start + to,
                    None => lead = start + to,
                }
                from = to;
                at = start + to;
            } else if making.converter.builder.is_at_root() {
                done.push(take(&mut making, from, to, at));
                from = to;
                at = start + to;
            }
        }
        for top in tops {
            making.converter.block(top.node);
        }
        for note in notes {
            making.define(note.node);
        }
        let tail = take(&mut making, from, source.len(), at);
        Parsed {
            lead,
            done,
            tail,
            links,
        }
    }

    /// The leaf that a fragment `name` leads to, as [`Anchor::leaf`] counts.
    #[must_use]
    pub fn anchor_leaf(&self, name: &str) -> Option<usize> {
        let anchors = self.anchors();
        anchors
            .iter()
            .find(|anchor| anchor.name == name)
            .map(|anchor| anchor.leaf)
    }

    /// The anchors of the document.
    fn anchors(&self) -> Vec<Anchor> {
        let named = self.slugs().into_iter().flatten();
        named.filter(|anchor| !anchor.name.is_empty()).collect()
    }

    /// Those of each part, with an empty name where a heading has no slug.
    fn slugs(&self) -> Vec<Vec<Anchor>> {
        let mut slugger = Slugger::new();
        let (mut block, mut leaf) = (0, 0);
        let mut all = Vec::with_capacity(self.parts.len());
        for part in &self.parts {
            let anchors = part.anchors.iter().map(|anchor| Anchor {
                name: if anchor.heading {
                    slugger.unique(anchor.name.clone())
                } else {
                    anchor.name.clone()
                },
                block: block + anchor.block,
                leaf: leaf + anchor.leaf,
            });
            all.push(anchors.collect());
            block += part.blocks.len();
            leaf += part.leaves;
        }
        all
    }

    /// The whole document, equal to what [`super::parse_markdown`] gives for
    /// [`Self::text`] once it is all parsed. It copies all of it.
    #[must_use]
    pub fn document(&self, key: ParseKey) -> Document {
        let mut numbers = Numbers::default();
        let mut blocks = Vec::new();
        for (part, anchors) in self.parts.iter().zip(self.slugs()) {
            let local = numbers.enter(&part.refs);
            let first = blocks.len();
            blocks.extend(part.blocks.iter().cloned());
            for block in &mut blocks[first..] {
                settle(block, &local, Some(&anchors));
            }
        }
        let mut footnotes = Vec::new();
        let mut index = 0;
        while let Some(note) = numbers.key(index + 1).and_then(|key| self.note(key)) {
            let local = numbers.enter(&note.refs);
            let mut content = note.blocks.clone();
            for block in &mut content {
                settle(block, &local, None);
            }
            index += 1;
            footnotes.push(Footnote {
                number: index,
                label: note.label.clone(),
                references: 0,
                blocks: content,
            });
        }
        for footnote in &mut footnotes {
            footnote.references = numbers.references(footnote.number);
        }
        Document {
            key,
            blocks,
            footnotes,
            anchors: self.anchors(),
        }
    }
}

// ── Footnote numbers ────────────────────────────────────────────────────────

/// Numbers the footnotes of a document whose parts are gone through in order,
/// and then the footnotes themselves.
#[derive(Debug, Default)]
pub struct Numbers {
    known: HashMap<Arc<str>, usize>,
    /// Each footnote and how often it was referenced so far.
    notes: Vec<(Arc<str>, usize)>,
}

/// The numbers of the footnotes of one part.
#[derive(Debug, Default)]
pub struct Local(Vec<(usize, usize)>);

impl Local {
    /// Number and occurrence in the document of a reference that has `number`
    /// and `occurrence` in its part.
    #[must_use]
    pub fn global(&self, number: usize, occurrence: usize) -> (usize, usize) {
        match number.checked_sub(1).and_then(|index| self.0.get(index)) {
            Some((number, before)) => (*number, before + occurrence),
            None => (number, occurrence),
        }
    }
}

impl Numbers {
    /// Goes on with a part that references `refs`.
    pub fn enter(&mut self, refs: &[NoteRef]) -> Local {
        let local = refs.iter().map(|note| {
            let notes = &mut self.notes;
            let number = *self.known.entry(Arc::clone(&note.key)).or_insert_with(|| {
                notes.push((Arc::clone(&note.key), 0));
                notes.len()
            });
            let count = &mut self.notes[number - 1].1;
            let before = *count;
            *count += note.references;
            (number, before)
        });
        Local(local.collect())
    }

    /// Takes back the last part that was entered, which references `refs`.
    pub fn leave(&mut self, refs: &[NoteRef]) {
        for note in refs.iter().rev() {
            let Some(number) = self.known.get(&note.key).copied() else {
                continue;
            };
            let count = &mut self.notes[number - 1].1;
            *count -= note.references;
            if *count == 0 {
                self.known.remove(&note.key);
                self.notes.pop();
            }
        }
    }

    /// What names footnote `number`.
    #[must_use]
    pub fn key(&self, number: usize) -> Option<&Arc<str>> {
        let index = number.checked_sub(1)?;
        self.notes.get(index).map(|(key, _)| key)
    }

    /// How often footnote `number` was referenced so far.
    #[must_use]
    pub fn references(&self, number: usize) -> usize {
        let note = number
            .checked_sub(1)
            .and_then(|index| self.notes.get(index));
        note.map_or(0, |(_, references)| *references)
    }
}

/// Gives `block` the numbers and slugs it has in the document.
fn settle(block: &mut Block, local: &Local, anchors: Option<&[Anchor]>) {
    let slug = |anchor: &mut String| {
        let place = anchor.parse().ok();
        if let Some(found) = place.and_then(|index: usize| anchors?.get(index)) {
            anchor.clone_from(&found.name);
        }
    };
    match block {
        Block::Paragraph { content, .. } => number(content, local),
        Block::Heading {
            anchor, content, ..
        } => {
            slug(anchor);
            number(content, local);
        }
        Block::CodeBlock { .. } | Block::ThematicBreak => {}
        Block::BlockQuote(children) => settle_all(children, local, anchors),
        Block::List(List { items, .. }) => {
            for item in items {
                settle_all(&mut item.blocks, local, anchors);
            }
        }
        Block::Table(Table { rows }) => {
            for cell in rows.iter_mut().flat_map(|row| &mut row.cells) {
                settle_all(&mut cell.blocks, local, anchors);
            }
        }
        Block::Details(details) => {
            if let Some(SummaryHeading { anchor, .. }) = &mut details.heading {
                slug(anchor);
            }
            number(&mut details.summary, local);
            settle_all(&mut details.blocks, local, anchors);
        }
    }
}

fn settle_all(blocks: &mut [Block], local: &Local, anchors: Option<&[Anchor]>) {
    for block in blocks {
        settle(block, local, anchors);
    }
}

fn number(inlines: &mut [Inline], local: &Local) {
    for inline in inlines {
        match inline {
            Inline::FootnoteRef { number, occurrence } => {
                (*number, *occurrence) = local.global(*number, *occurrence);
            }
            Inline::Emphasis(children)
            | Inline::Strong(children)
            | Inline::Strikethrough(children)
            | Inline::Inserted(children)
            | Inline::Subscript(children)
            | Inline::Superscript(children)
            | Inline::Keyboard(children)
            | Inline::Link {
                content: children, ..
            } => self::number(children, local),
            Inline::Text(_)
            | Inline::Code(_)
            | Inline::SoftBreak
            | Inline::LineBreak
            | Inline::Image(_) => {}
        }
    }
}

// ── One parse ───────────────────────────────────────────────────────────────

/// What comes after a text that is parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// Text that is not there yet.
    Open,
    /// The start of a text of its own.
    Closed,
    /// The same, for this finished part, which stays one part.
    Again(usize),
}

struct Parsed {
    /// Where the blank lines end that belong to the part before.
    lead: usize,
    /// The finished parts.
    done: Vec<Part>,
    /// The rest.
    tail: Part,
    /// The reference definitions in the text whose labels were not known.
    links: Links,
}

/// Builds parts from top-level nodes.
struct Making<'a> {
    converter: Converter<'a>,
    keys: NoteKeys,
    notes: Vec<Note>,
}

impl<'a> Making<'a> {
    fn define(&mut self, node: &'a AstNode<'a>) {
        let label = match &node.data.borrow().value {
            NodeValue::FootnoteDefinition(definition) => definition.name.clone(),
            _ => return,
        };
        let key = self.keys.key(&label);
        let (blocks, notes) = self.converter.footnote(node);
        self.notes.push(Note {
            key,
            label: preserved(&label),
            blocks,
            refs: self.refs(notes),
        });
    }

    fn refs(&self, notes: Vec<Counted>) -> Arc<[NoteRef]> {
        let refs = notes.into_iter().map(|note| NoteRef {
            key: self.keys.key(&note.label),
            references: note.references,
        });
        refs.collect()
    }

    fn take(&mut self) -> Part {
        let built = self.converter.builder.take();
        let notes = self.converter.take_notes();
        let anchors = built.anchors.into_iter().zip(built.headings);
        let spent = self.converter.take_spent();
        Part {
            source: 0..0,
            blocks: built.blocks,
            refs: self.refs(notes),
            notes: std::mem::take(&mut self.notes),
            anchors: anchors
                .map(|(anchor, heading)| PartAnchor {
                    name: anchor.name,
                    heading,
                    block: anchor.block,
                    leaf: anchor.leaf,
                })
                .collect(),
            leaves: built.leaves,
            lookups: Arc::default(),
            links: spent.links,
            cells: spent.cells,
        }
    }
}

/// What a parse looked up.
struct Found {
    /// The text itself was reached.
    counting: bool,
    /// Bytes the references may still expand to.
    left: usize,
    labels: HashSet<String>,
}

struct Resolver<'k> {
    finals: &'k Links,
    open: Option<&'k Links>,
    found: Arc<Mutex<Found>>,
}

impl BrokenLinkCallback for Resolver<'_> {
    fn resolve(&self, reference: BrokenLinkReference<'_>) -> Option<ResolvedReference> {
        let label = reference.normalized;
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        if !found.counting {
            found.counting = label.chars().eq([BEGIN]);
            return None;
        }
        if label.is_empty() {
            return None;
        }
        if !found.labels.contains(label) {
            found.labels.insert(label.to_owned());
        }
        let open = self.open.and_then(|open| open.get(label));
        let link = self.finals.get(label).or(open)?;
        found.left = found.left.checked_sub(link.url.len() + link.title.len())?;
        Some(ResolvedReference::clone(link))
    }
}

fn share(a: &HashSet<String>, b: &HashSet<String>) -> bool {
    let (few, many) = if a.len() < b.len() { (a, b) } else { (b, a) };
    few.iter().any(|label| many.contains(label))
}

/// The target of the link `node` starts with.
fn first_link<'a>(node: &'a AstNode<'a>) -> Option<ResolvedReference> {
    match &node.first_child()?.data.borrow().value {
        NodeValue::Link(link) => Some(ResolvedReference::new(&*link.url, &*link.title)),
        _ => None,
    }
}

/// Writes a definition of `label` as `link`.
fn define(out: &mut String, label: &str, link: &ResolvedReference) {
    let quote = |text: &str, out: &mut String| {
        for c in text.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\0' => out.push(c),
                c if c.is_ascii() && !c.is_ascii_alphanumeric() => {
                    out.push_str(&format!("&#{};", u32::from(c)));
                }
                c => out.push(c),
            }
        }
    };
    out.push_str(&format!("[{label}]: <"));
    quote(&link.url, out);
    out.push('>');
    if !link.title.is_empty() {
        out.push_str(" \"");
        quote(&link.title, out);
        out.push('"');
    }
    out.push_str("\n\n");
}

// ── Labels ──────────────────────────────────────────────────────────────────

/// What a lookup of the footnote `key` asks for.
fn note_label(key: &str) -> String {
    format!("^{key}")
}

/// How the parser compares `labels`, `None` for one no reference can name. The
/// parser itself is asked, as it folds case by the tables of Unicode.
fn fold<'l>(labels: impl Iterator<Item = &'l str>) -> Vec<Option<String>> {
    let mut text = String::new();
    let mut count = 0;
    for label in labels {
        text.push_str(&format!("[{PROBE}][{label}]\n\n"));
        count += 1;
    }
    if count == 0 {
        return Vec::new();
    }
    let mut options = options();
    options.parse.broken_link_callback = Some(Arc::new(|reference: BrokenLinkReference<'_>| {
        Some(ResolvedReference::new(reference.normalized, ""))
    }));
    let arena = Arena::new();
    let root = parse_document(&arena, &text, &options);
    let mut folded: Vec<_> = root
        .children()
        .map(|node| {
            let label = first_link(node)?.url;
            (!label.is_empty() && !label.chars().eq([PROBE])).then_some(label)
        })
        .collect();
    folded.resize(count, None);
    folded
}

/// What names each footnote label of a text.
#[derive(Debug, Default)]
struct NoteKeys(HashMap<String, Arc<str>>);

impl NoteKeys {
    fn of(source: &str) -> Self {
        let mut labels: Vec<String> = Vec::new();
        let mut rest = source;
        while let Some(at) = rest.find("[^") {
            rest = &rest[at + 2..];
            // No reference can name a label with a bracket in it.
            let end = rest.find(['[', ']']);
            let end = end.filter(|end| rest.as_bytes()[*end] == b']');
            if let Some(end) = end.filter(|end| (1..=LABEL_MAX).contains(end)) {
                labels.extend(single_line(&rest[..end]));
            }
        }
        labels.sort_unstable();
        labels.dedup();
        let marked: Vec<String> = labels.iter().map(|label| note_label(label)).collect();
        let folded = fold(marked.iter().map(String::as_str));
        let mut keys = HashMap::new();
        for (label, folded) in labels.into_iter().zip(folded) {
            if let Some(key) = folded.as_deref().and_then(|key| key.strip_prefix('^')) {
                let key: Arc<str> = key.trim().into();
                keys.insert(preserved(&label), Arc::clone(&key));
                keys.insert(label, key);
            }
        }
        Self(keys)
    }

    fn labels(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }

    fn keys(&self) -> impl Iterator<Item = &Arc<str>> {
        self.0.values()
    }

    /// What names the footnote `label`. One no other part can name is told apart
    /// by its letters.
    fn key(&self, label: &str) -> Arc<str> {
        match self.0.get(label).or_else(|| self.0.get(&preserved(label))) {
            Some(key) => Arc::clone(key),
            None => preserved(label).to_lowercase().into(),
        }
    }
}

/// `label` with every run of white space as one space, as the parser keeps it.
fn preserved(label: &str) -> String {
    let words: Vec<&str> = label.split_whitespace().collect();
    words.join(" ")
}

/// `label` without line breaks. In a quote its lines start with the marks of
/// the quote, which only look like a part of it.
fn single_line(label: &str) -> Vec<String> {
    if !label.contains(['\n', '\r']) {
        return vec![label.to_owned()];
    }
    let lines = || label.split(['\n', '\r']);
    let join = |lines: Vec<&str>| lines.join(" ");
    let mark = |c: char| matches!(c, ' ' | '\t' | '>');
    let mut quoted = lines();
    let first = quoted.next().unwrap_or_default();
    let quoted = std::iter::once(first).chain(quoted.map(|line| line.trim_start_matches(mark)));
    let (plain, quoted) = (join(lines().collect()), join(quoted.collect()));
    if plain == quoted {
        vec![plain]
    } else {
        vec![plain, quoted]
    }
}

/// The labels before a colon in `source`: every one it defines and, as in code,
/// some it does not.
fn definition_labels(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut labels = Vec::new();
    let mut open = None;
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += usize::from(bytes.get(at + 1).is_some_and(u8::is_ascii_punctuation)),
            b'[' => open = Some(at + 1),
            b']' => {
                let start = open.take().filter(|_| bytes.get(at + 1) == Some(&b':'));
                if let Some(start) = start.filter(|start| at - start <= LABEL_MAX) {
                    let label = &source[start..at];
                    let note = label.starts_with('^') && !label.contains([' ', '\t', '\n', '\r']);
                    if !note && !label.trim().is_empty() {
                        labels.extend(single_line(label));
                    }
                }
            }
            _ => {}
        }
        at += 1;
    }
    labels
}

// ── Where a text can be cut ─────────────────────────────────────────────────

struct Line {
    start: usize,
    end: usize,
    /// Its end is there, so nothing can be added to it.
    complete: bool,
    blank: bool,
}

/// The lines of `source`, as the parser sees them. While it is `open`, a
/// carriage return at its end may be half of a line ending.
fn lines(source: &str, open: bool) -> Vec<Line> {
    let bytes = source.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    while start < bytes.len() {
        let rest = &bytes[start..];
        let found = rest.iter().position(|byte| matches!(byte, b'\n' | b'\r'));
        let mut end = start + found.map_or(rest.len(), |at| at + 1);
        let mut complete = found.is_some();
        if complete && bytes[end - 1] == b'\r' {
            if bytes.get(end) == Some(&b'\n') {
                end += 1;
            } else if end == bytes.len() && open {
                complete = false;
            }
        }
        let blank = bytes[start..end]
            .iter()
            .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'));
        lines.push(Line {
            start,
            end,
            complete,
            blank,
        });
        start = end;
    }
    lines
}

/// A block of the root, with its first and last line.
struct Top<'a> {
    node: &'a AstNode<'a>,
    start: usize,
    end: usize,
}

/// The lines of `source`, whose blocks are `tops` and whose footnotes are
/// `notes`, before which nothing is open whatever is added at its
/// end, except the first one. The last may be the one after its end.
///
/// The parser says where a block starts and ends, but not always truly: a
/// paragraph loses the definitions it starts with, and what ends with its
/// content does not count definitions there. Only what is certain is used.
fn cuts(source: &str, lines: &[Line], tops: &[Top<'_>], notes: &[Top<'_>]) -> Vec<usize> {
    let mut cuts = Vec::new();
    // Lines inside a block that a blank line does not end.
    let mut literal: Vec<(usize, usize)> = Vec::new();
    for (index, top) in tops.iter().enumerate() {
        let ast = top.node.data.borrow();
        let (start, end) = (top.start, top.end);
        let mut ends_itself = false;
        let mut ends_at_blank = false;
        // A paragraph and what is made of one can start in another line.
        let mut starts_there = true;
        match &ast.value {
            NodeValue::Heading(heading) => {
                ends_itself = true;
                starts_there = !heading.setext;
            }
            NodeValue::ThematicBreak(_) => ends_itself = true,
            NodeValue::CodeBlock(code) if code.fenced => {
                ends_itself = code.closed;
                literal.push((start, end));
            }
            NodeValue::HtmlBlock(html) if html.block_type <= 5 => {
                // Another block after it shows that it ended.
                ends_itself = index + 1 < tops.len();
                literal.push((start, end));
            }
            NodeValue::HtmlBlock(_) | NodeValue::BlockQuote => ends_at_blank = true,
            NodeValue::Paragraph | NodeValue::Table(_) => {
                ends_at_blank = true;
                starts_there = false;
            }
            NodeValue::CodeBlock(_) | NodeValue::List(_) => {}
            _ => starts_there = false,
        }
        if starts_there && lines.get(start).is_some_and(|line| line.complete) {
            cuts.push(start);
        }
        let last = lines.get(end).is_some_and(|line| line.complete);
        let next = lines.get(end + 1);
        if last && (ends_itself || ends_at_blank && next.is_some_and(|l| l.complete && l.blank)) {
            cuts.push(end + 1);
        }
    }
    // A footnote may be in another block, but not at the start of a line.
    for note in notes {
        let first = note.node.data.borrow().sourcepos.start.column == 1;
        if first && lines.get(note.start).is_some_and(|line| line.complete) {
            cuts.push(note.start);
        }
    }
    // After a blank line only a list, code or a footnote can go on, and none of
    // them does with a line that is not indented and starts no item.
    let mut inside = literal.iter().peekable();
    for (index, pair) in lines.windows(2).enumerate() {
        let (before, line) = (&pair[0], &pair[1]);
        let index = index + 1;
        while inside.next_if(|(_, end)| *end < index).is_some() {}
        if before.blank
            && !line.blank
            && inside.peek().is_none_or(|(start, _)| *start >= index)
            && !may_continue(&source[line.start..line.end], line.complete)
        {
            cuts.push(index);
        }
    }
    cuts.retain(|cut| *cut > 0);
    cuts.sort_unstable();
    cuts.dedup();
    cuts
}

/// Whether `line`, after a blank one, can belong to a list, code or footnote
/// before it, now or once it is `complete`.
fn may_continue(line: &str, complete: bool) -> bool {
    let rest = line.strip_prefix(' ').unwrap_or(line);
    let marks = |rest: &str| match rest.bytes().next() {
        None => !complete,
        Some(byte) => matches!(byte, b' ' | b'\t' | b'\n' | b'\r'),
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    match rest.as_bytes().get(digits) {
        None => !complete || digits == 0,
        Some(b' ' | b'\t') if digits == 0 => true,
        Some(b'-' | b'+' | b'*') if digits == 0 => marks(&rest[1..]),
        Some(b'.' | b')') if digits > 0 => marks(&rest[digits + 1..]),
        Some(_) => false,
    }
}
