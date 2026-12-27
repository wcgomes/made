//! The colors of code that is still being written.
//!
//! A code block that grows keeps where its grammar is after its last complete
//! line. New lines go on from there, on a worker, and the last line, which more
//! text may complete, is highlighted from there on a copy. What is on screen
//! keeps its colors meanwhile.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use made_explorer::highlight::{
    can_highlight, HighlightProgress, Highlighter, HIGHLIGHT_SIZE_LIMIT, HIGHLIGHT_TIME_LIMIT,
};

use super::flow::{Code, Flow};
use super::pool::Pool;
use super::{language_extension, line_colors, CodeLines, HIGHLIGHT_BATCH, HIGHLIGHT_TOTAL};
use crate::metrics::ACTIVE_REPAINT_INTERVAL;

static POOL: LazyLock<Arc<Pool>> = LazyLock::new(|| Arc::new(Pool::new("made-code-colors", 2)));

/// The colors of code blocks by their index.
pub(super) type Colors = HashMap<u32, Arc<CodeLines>>;

/// How far a code block is highlighted.
#[derive(Clone, Default)]
struct Block {
    language: Option<String>,
    /// Where the grammar is after the lines that are done.
    progress: Option<HighlightProgress>,
    /// Its text is too long for colors.
    plain: bool,
    /// The complete lines that are done.
    lines: usize,
    /// Their length, without the end of the last one, and what they are.
    bytes: usize,
    print: u64,
    /// The line after them, as far as it was there.
    last: String,
    /// Time spent on it.
    spent: Duration,
}

fn print(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

impl Block {
    /// What follows the lines that are done in `text`, `None` when it does not
    /// begin with them.
    fn rest<'t>(&self, language: Option<&str>, text: &'t str) -> Option<&'t str> {
        if self.language.as_deref() != language {
            return None;
        }
        if self.lines == 0 {
            return Some(text);
        }
        let (done, rest) = text.split_at_checked(self.bytes)?;
        // The end of the last line of a block is not in its text.
        let rest = match rest {
            "" => rest,
            _ => rest.strip_prefix('\n')?,
        };
        (print(done) == self.print).then_some(rest)
    }

    /// Whether `rest`, which follows the lines that are done, has its colors.
    fn is_done(&self, rest: &str) -> bool {
        self.plain || rest.is_empty() || self.last == rest
    }

    fn give_up(&mut self, text: &str) {
        self.plain = true;
        self.progress = None;
        self.lines = text.split('\n').count();
        self.bytes = text.len();
        self.print = print(text);
        self.last.clear();
    }

    /// Highlights what follows the lines that are done in `text`, with `left`
    /// for it. Returns the colors of those lines.
    fn advance(
        &mut self,
        highlighter: &Highlighter,
        text: &str,
        left: Duration,
        alive: &dyn Fn() -> bool,
    ) -> CodeLines {
        let began = Instant::now();
        // The highlighter stops at its own limit: less is given as a later time.
        let ahead = self.spent.max(HIGHLIGHT_TIME_LIMIT.saturating_sub(left));
        let mut elapsed = || {
            if alive() {
                began.elapsed().saturating_add(ahead)
            } else {
                Duration::MAX
            }
        };
        if text.len() as u64 > HIGHLIGHT_SIZE_LIMIT {
            self.give_up(text);
            return CodeLines::new();
        }
        let rest = self.rest(self.language.as_deref(), text).unwrap_or(text);
        let start = rest.rfind('\n').map_or(0, |end| end + 1);
        let (complete, last) = rest.split_at(start);
        let begin = || {
            let extension = self.language.as_deref().and_then(language_extension);
            let path = extension.map(|extension| PathBuf::from(format!("code.{extension}")));
            highlighter.begin(path.as_deref().filter(|_| can_highlight(text)))
        };
        let mut progress = self.progress.take().unwrap_or_else(begin);
        let mut run = |progress: &mut HighlightProgress| {
            let mut lines = highlighter.advance(progress, complete, &mut elapsed)?;
            let mut tried = progress.clone();
            lines.extend(highlighter.advance(&mut tried, last, &mut elapsed)?);
            Some(lines)
        };
        let lines = run(&mut progress).or_else(|| {
            // The grammar failed: what follows is plain.
            progress = highlighter.begin(None);
            run(&mut progress)
        });
        let lines = lines.unwrap_or_default();
        let sources = complete.lines().chain([last]);
        let colors = lines.iter().zip(sources).map(|(line, source)| {
            let length: usize = line.spans.iter().map(|span| span.text.len()).sum();
            // A line that does not match its source keeps the plain color.
            if length == source.len() {
                line_colors(line)
            } else {
                Vec::new()
            }
        });
        let colors = colors.collect();
        if !complete.is_empty() {
            self.lines += complete.lines().count();
            self.bytes = text.len() - last.len() - 1;
            self.print = print(&text[..self.bytes]);
        }
        self.progress = Some(progress);
        last.clone_into(&mut self.last);
        self.spent += began.elapsed();
        colors
    }
}

/// A block that was highlighted.
struct Done {
    index: u32,
    block: Block,
    /// Lines whose colors were there, and those of the lines after them.
    before: usize,
    colors: CodeLines,
    /// Text that was highlighted.
    bytes: usize,
}

struct Job {
    result: Receiver<(Vec<Done>, Duration)>,
    /// The job stops when this is gone.
    _wanted: Arc<()>,
}

/// The highlighting of the code of a document that grows.
pub(super) struct Coloring {
    owner: u64,
    blocks: HashMap<u32, Block>,
    job: Option<Job>,
    spent: Duration,
    /// Text that was highlighted, for tests and diagnostics.
    pub(super) work: usize,
}

impl Coloring {
    pub(super) fn new(owner: u64) -> Self {
        Self {
            owner,
            blocks: HashMap::new(),
            job: None,
            spent: Duration::ZERO,
            work: 0,
        }
    }

    pub(super) const fn is_running(&self) -> bool {
        self.job.is_some()
    }

    /// Drops the colors that are not those of `flow` any more, whose code
    /// blocks from `from` on were built again.
    pub(super) fn grown(&mut self, flow: &Flow, from: usize, colors: &mut Colors) {
        self.blocks.retain(|index, block| {
            (*index as usize) < from || Self::check(flow, *index, block, colors)
        });
    }

    /// Whether `block` is of code block `index`. Leaves only colors that fit.
    fn check(flow: &Flow, index: u32, block: &Block, colors: &mut Colors) -> bool {
        let rest = flow.codes.get(index as usize).and_then(|code| {
            let language = code.language.as_deref();
            block.rest(language, flow.code_text(code))
        });
        let Some(rest) = rest else {
            colors.remove(&index);
            return false;
        };
        if !rest
            .split('\n')
            .next()
            .is_some_and(|line| line.starts_with(&block.last))
        {
            if let Some(colors) = colors.get_mut(&index) {
                Arc::make_mut(colors).truncate(block.lines);
            }
        }
        true
    }

    /// Takes what a worker is done with.
    pub(super) fn poll(&mut self, flow: &Flow, colors: &mut Colors) {
        let Some(job) = &self.job else { return };
        let (done, spent) = match job.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.job = None;
                return;
            }
        };
        self.job = None;
        self.spent += spent;
        for done in done {
            self.work += done.bytes;
            let known = colors.get(&done.index).map_or(0, |colors| colors.len());
            // What it goes on from may be gone since.
            if known < done.before {
                continue;
            }
            let lines = Arc::make_mut(colors.entry(done.index).or_default());
            lines.truncate(if done.block.plain { 0 } else { done.before });
            lines.extend(done.colors);
            if Self::check(flow, done.index, &done.block, colors) {
                self.blocks.insert(done.index, done.block);
            } else {
                self.blocks.remove(&done.index);
            }
        }
    }

    /// Whether `code` waits for colors.
    fn waits(&self, flow: &Flow, index: u32, code: &Code) -> bool {
        let language = code.language.as_deref();
        if self.spent >= HIGHLIGHT_TOTAL || language.and_then(language_extension).is_none() {
            return false;
        }
        let text = flow.code_text(code);
        let Some(block) = self.blocks.get(&index) else {
            return !text.is_empty();
        };
        // They were compared when the text changed.
        let rest = match text.get(block.bytes..) {
            Some(rest) if block.lines > 0 => rest.strip_prefix('\n').unwrap_or(rest),
            _ => text,
        };
        !block.is_done(rest)
    }

    /// Highlights what waits for it among the blocks `wanted` on a worker.
    pub(super) fn start(&mut self, flow: &Flow, wanted: &[u32]) {
        if self.job.is_some() {
            return;
        }
        let mut blocks = Vec::new();
        for index in wanted {
            let code = &flow.codes[*index as usize];
            if !self.waits(flow, *index, code) {
                continue;
            }
            let block = self.blocks.get(index).cloned().unwrap_or_else(|| Block {
                language: code.language.clone(),
                ..Block::default()
            });
            blocks.push((*index, block, flow.code_text(code).to_owned()));
            if blocks.len() == HIGHLIGHT_BATCH {
                break;
            }
        }
        if blocks.is_empty() {
            return;
        }
        let (sender, result) = mpsc::channel();
        let wanted = Arc::new(());
        let alive = Arc::downgrade(&wanted);
        let left = HIGHLIGHT_TOTAL.saturating_sub(self.spent);
        let wake = crate::wake::ambient();
        let started = Pool::submit(&POOL, self.owner, move || {
            let began = Instant::now();
            let alive = || alive.strong_count() > 0;
            let highlighter = crate::editor_view::shared_highlighter();
            let mut done = Vec::with_capacity(blocks.len());
            for (index, mut block, text) in blocks {
                if !alive() {
                    return;
                }
                let before = block.lines;
                let left = left.saturating_sub(began.elapsed());
                let old = block
                    .rest(block.language.as_deref(), &text)
                    .map_or(0, str::len);
                let colors = block.advance(highlighter, &text, left, &alive);
                done.push(Done {
                    index,
                    block,
                    before,
                    colors,
                    bytes: old,
                });
            }
            // The document may be gone already.
            drop(sender.send((done, began.elapsed())));
            wake.wake_paced(ACTIVE_REPAINT_INTERVAL);
        });
        self.job = started.then_some(Job {
            result,
            _wanted: wanted,
        });
    }
}

impl Drop for Coloring {
    fn drop(&mut self) {
        POOL.cancel(self.owner);
    }
}
