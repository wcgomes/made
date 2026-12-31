//! What the agent did between two of its texts, told in one line.
//!
//! The line counts the calls and thoughts by their kind. While the agent is at
//! it, the newest ones stand below; afterwards only what it made does, until
//! the user opens the block.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

use eframe::egui::{self, Color32, CornerRadius, FontId, Id, Rect, Ui};
use made_chat::{
    Conversation, FileChangeKind, Image, ImageSource, Item, ItemKind, ItemState, TaskKind, Tool,
    ToolUse,
};

use super::item::{paint_state, row_button, Cx};
use super::kit;
use super::request::fade_counts;
use crate::browser::{page_kind, PageKind};
use crate::theme::{self, paint_line_icon, LineIcon};

/// From this many on, calls and thoughts stand in a block.
pub(super) const TOGETHER: usize = 2;
/// The newest ones that show while the agent is at it.
const LATEST: usize = 3;
/// Images that show below a closed block.
const FEW: usize = 4;

/// Whether `item` is told in the line of a block. A subagent is not: it has a
/// card of its own.
pub(super) fn folds(item: &Item, conversation: &Conversation) -> bool {
    match &item.kind {
        ItemKind::Thinking(_) => true,
        ItemKind::Tool(tool) => {
            let task = tool.task.as_ref().and_then(|id| conversation.task(id));
            !matches!(tool.what, ToolUse::Delegate(_))
                && task.is_none_or(|task| task.kind != TaskKind::Subagent)
        }
        _ => false,
    }
}

/// Tells one state of a block from another.
pub(super) fn key<'a>(items: impl Iterator<Item = &'a Item>, live: bool) -> u64 {
    let mut hasher = DefaultHasher::new();
    live.hash(&mut hasher);
    for item in items {
        item.revision().hash(&mut hasher);
        std::mem::discriminant(&item.state).hash(&mut hasher);
    }
    hasher.finish()
}

/// The places of the newest items among those of a block at work. A thought
/// counts only while it is the last thing that happens.
pub(super) fn latest<'a>(
    items: impl DoubleEndedIterator<Item = &'a Item> + ExactSizeIterator,
) -> Vec<usize> {
    let last = items.len().saturating_sub(1);
    let shows = |(index, item): &(usize, &Item)| {
        !matches!(item.kind, ItemKind::Thinking(_))
            || (*index == last && item.state == ItemState::Running)
    };
    let newest = items.enumerate().rev().filter(shows).take(LATEST);
    newest.map(|(index, _)| index).collect()
}

/// What the agent made in a block, which shows while that is closed.
#[derive(Default)]
pub(super) struct Made {
    /// The newest images, and how many came before them.
    pub(super) images: Vec<Image>,
    pub(super) more: usize,
    pub(super) pages: Vec<(PathBuf, PageKind)>,
}

impl Made {
    /// Each file once, at its latest place.
    pub(super) fn of<'a>(items: impl DoubleEndedIterator<Item = &'a Item>) -> Self {
        let mut made = Self::default();
        let mut known = HashSet::new();
        for item in items.rev() {
            let ItemKind::Tool(tool) = &item.kind else {
                continue;
            };
            for image in tool.images.iter().rev() {
                let is_new = match &image.source {
                    ImageSource::File(path) => known.insert(path.as_path()),
                    _ => true,
                };
                if !is_new {
                    continue;
                }
                if made.images.len() < FEW {
                    made.images.push(image.clone());
                } else {
                    made.more += 1;
                }
            }
            for (path, kind) in pages(tool, item.state) {
                if !made.pages.iter().any(|(known, _)| *known == path) {
                    made.pages.push((path, kind));
                }
            }
        }
        made.images.reverse();
        made.pages.reverse();
        made
    }

    pub(super) fn is_empty(&self) -> bool {
        self.images.is_empty() && self.pages.is_empty()
    }
}

/// The files for the browser that a call made. Before it is done they may not
/// be there yet.
pub(super) fn pages(
    tool: &Tool,
    state: ItemState,
) -> impl DoubleEndedIterator<Item = (PathBuf, PageKind)> + '_ {
    let done = state == ItemState::Done;
    let there = tool
        .changes
        .iter()
        .filter(move |change| done && change.kind != FileChangeKind::Deleted);
    there.filter_map(|change| Some((change.path.to_path_buf(), page_kind(&change.path)?)))
}

/// Time in which a call goes up into the line of its block, and in which that
/// line counts it.
const TURN: f64 = 0.18;
/// How far a number rolls, and how far from the left a new one comes.
const ROLL: f32 = 8.0;
const COME: f32 = 12.0;

/// How far something is that began at `since`, slower towards its end. `None`
/// when it is over.
pub(super) fn turned(since: f64, now: f64) -> Option<f32> {
    let time = ((now - since) / TURN).max(0.0) as f32;
    (time < 1.0).then(|| 1.0 - (1.0 - time).powi(3))
}

/// Whether what was drawn last at `drawn` is still on screen for the user. A
/// chat at work draws all the time, one in a hidden tab does not.
pub(super) fn in_sight(drawn: f64, now: f64) -> bool {
    now - drawn < 1.0
}

/// The numbers that the line of a block showed last, and those that change.
pub(super) struct Tally {
    known: Vec<(Kind, usize)>,
    turns: Vec<Turn>,
    /// When it was drawn last.
    drawn: f64,
}

struct Turn {
    kind: Kind,
    /// The number before, 0 for a new one.
    before: usize,
    /// How much of it showed when this began.
    shown: f32,
    since: f64,
}

/// A number on its way.
#[derive(Clone, Copy)]
struct Way {
    before: usize,
    share: f32,
    /// How much of it shows.
    shown: f32,
}

impl Default for Tally {
    fn default() -> Self {
        Self::new(f64::NEG_INFINITY)
    }
}

impl Tally {
    /// One without numbers. With a call that was `drawn` just now in the place
    /// of the line, all of its numbers are new.
    pub(super) fn new(drawn: f64) -> Self {
        Self {
            known: Vec::new(),
            turns: Vec::new(),
            drawn,
        }
    }

    pub(super) fn in_sight(&self, now: f64) -> bool {
        in_sight(self.drawn, now)
    }

    /// Takes the numbers of `line`, which is drawn now. Those of a line that
    /// comes into view do not move.
    pub(super) fn take(&mut self, line: &Summary, now: f64, moves: bool) {
        let moves = moves && self.in_sight(now);
        self.drawn = now;
        let is_known = self.known.len() == line.counts.len()
            && self
                .known
                .iter()
                .zip(&line.counts)
                .all(|(known, count)| *known == (count.kind, count.count));
        if !is_known && moves {
            for count in &line.counts {
                let known = self.known.iter().find(|(kind, _)| *kind == count.kind);
                let before = known.map_or(0, |(_, before)| *before);
                if before == count.count {
                    continue;
                }
                let whole = if before == 0 { 0.0 } else { 1.0 };
                let shown = self.of(count.kind, now).map_or(whole, |way| way.shown);
                self.turns.retain(|turn| turn.kind != count.kind);
                self.turns.push(Turn {
                    kind: count.kind,
                    before,
                    shown,
                    since: now,
                });
            }
        }
        if !is_known {
            self.known.clear();
            let counts = line.counts.iter();
            self.known
                .extend(counts.map(|count| (count.kind, count.count)));
        }
        self.turns
            .retain(|turn| moves && turned(turn.since, now).is_some());
    }

    /// Whether a number still moves.
    pub(super) fn turns(&self) -> bool {
        !self.turns.is_empty()
    }

    fn of(&self, kind: Kind, now: f64) -> Option<Way> {
        let turn = self.turns.iter().find(|turn| turn.kind == kind)?;
        let share = turned(turn.since, now)?;
        Some(Way {
            before: turn.before,
            share,
            shown: turn.shown + (1.0 - turn.shown) * share,
        })
    }
}

/// What the line of a block counts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Command,
    Edited,
    Read,
    Listed,
    Search,
    WebSearch,
    Page,
    Skill,
    Tool,
    Thought,
}

struct Count {
    kind: Kind,
    icon: LineIcon,
    count: usize,
    word: &'static str,
}

/// The line of a block.
#[derive(Default)]
pub(super) struct Summary {
    /// What was done, how often, and the word for that.
    counts: Vec<Count>,
    /// Lines added and removed.
    changed: Option<(usize, usize)>,
    /// What did not go well.
    ended: Vec<(ItemState, usize, &'static str, Color32)>,
}

impl Summary {
    /// `changed` has the lines that each of the items added and removed.
    pub(super) fn of<'a>(items: impl Iterator<Item = (&'a Item, Option<(usize, usize)>)>) -> Self {
        let mut summary = Self::default();
        let (mut edited, mut read, mut listed) = (HashSet::new(), HashSet::new(), HashSet::new());
        let (mut commands, mut searches, mut web, mut opened) = (0, 0, 0, 0);
        let (mut skills, mut tools, mut thoughts, mut unnamed) = (0, 0, 0, 0);
        let (mut failed, mut refused, mut interrupted) = (0, 0, 0);
        for (item, changed) in items {
            let went = match item.state {
                ItemState::Running | ItemState::Done => true,
                ItemState::Failed => {
                    failed += 1;
                    false
                }
                ItemState::Refused => {
                    refused += 1;
                    false
                }
                ItemState::Interrupted => {
                    interrupted += 1;
                    false
                }
            };
            let ItemKind::Tool(tool) = &item.kind else {
                thoughts += 1;
                continue;
            };
            match &tool.what {
                ToolUse::Command { .. } => commands += 1,
                ToolUse::Search { .. } => searches += 1,
                ToolUse::WebSearch(_) => web += 1,
                ToolUse::Fetch(_) => opened += 1,
                ToolUse::Skill(_) => skills += 1,
                ToolUse::Delegate(_) | ToolUse::Other(_) => tools += 1,
                // What did not happen is not told as done.
                _ if !went => {}
                ToolUse::Read(file) => {
                    read.insert(file.as_path());
                }
                ToolUse::List(folder) => {
                    listed.insert(folder.as_path());
                }
                ToolUse::Edit(files) => {
                    edited.extend(files.iter().map(|file| file.as_path()));
                    unnamed += usize::from(files.is_empty());
                    if let Some((added, removed)) = changed {
                        let sum = summary.changed.get_or_insert((0, 0));
                        *sum = (sum.0 + added, sum.1 + removed);
                    }
                }
            }
        }
        let count = |kind, icon, count, one, many| Count {
            kind,
            icon,
            count,
            word: if count == 1 { one } else { many },
        };
        let files = edited.len() + unnamed;
        summary.counts = vec![
            count(
                Kind::Command,
                LineIcon::Prompt,
                commands,
                "command",
                "commands",
            ),
            count(Kind::Edited, LineIcon::Pen, files, "edited", "edited"),
            count(Kind::Read, LineIcon::File, read.len(), "read", "read"),
            count(
                Kind::Listed,
                LineIcon::Folder,
                listed.len(),
                "listed",
                "listed",
            ),
            count(
                Kind::Search,
                LineIcon::Search,
                searches,
                "search",
                "searches",
            ),
            count(
                Kind::WebSearch,
                LineIcon::Globe,
                web,
                "web search",
                "web searches",
            ),
            count(Kind::Page, LineIcon::Globe, opened, "page", "pages"),
            count(Kind::Skill, LineIcon::Spark, skills, "skill", "skills"),
            count(Kind::Tool, LineIcon::Bolt, tools, "tool", "tools"),
            count(
                Kind::Thought,
                LineIcon::Brain,
                thoughts,
                "thought",
                "thoughts",
            ),
        ];
        summary.counts.retain(|count| count.count > 0);
        summary.ended = vec![
            (ItemState::Failed, failed, "failed", theme::ERROR),
            (ItemState::Refused, refused, "refused", theme::WARNING),
            (
                ItemState::Interrupted,
                interrupted,
                "interrupted",
                theme::TEXT_TERTIARY,
            ),
        ];
        summary.ended.retain(|(_, count, ..)| *count > 0);
        summary
    }

    /// The line in words, with the lines changed at the end.
    pub(super) fn words(&self) -> String {
        let counts = self.counts.iter().map(|it| (&it.count, &it.word));
        let ended = self.ended.iter().map(|(_, count, word, _)| (count, word));
        let parts: Vec<String> = counts
            .chain(ended)
            .map(|(count, word)| format!("{count} {word}"))
            .collect();
        let mut words = parts.join(", ");
        if let Some((added, removed)) = self.changed {
            words += &format!(", {added} lines added, {removed} removed");
        }
        words
    }

    /// Returns whether it was activated.
    pub(super) fn paint(
        &self,
        ui: &Ui,
        rect: Rect,
        id: Id,
        open: bool,
        tally: &Tally,
        cx: &mut Cx<'_>,
    ) -> bool {
        let words = self.words();
        let name = format!("{words}. {}", if open { "Close" } else { "Open" });
        let reach = rect.expand2(egui::vec2(8.0, 0.0));
        let (response, pressed) = row_button(ui, reach, id, &name, cx);
        let radius = CornerRadius::same(8);
        let lit = response.hovered() || response.has_focus();
        if lit {
            ui.painter().rect_filled(reach, radius, kit::PANEL);
        }
        let room = rect.width() - CHEVRON;
        let shown = [(true, true), (false, true), (false, false)]
            .into_iter()
            .find(|(named, changed)| self.width(ui, *named, *changed) <= room);
        let (named, changed) = shown.unwrap_or((false, false));
        let room = rect.with_max_x(rect.left() + room);
        let end = self.paint_counts(ui, room, (named, changed), lit, |kind| {
            tally.of(kind, cx.now)
        });
        let icon = if open {
            LineIcon::ChevronDown
        } else {
            LineIcon::ChevronRight
        };
        let at = egui::pos2(end + 3.0, rect.center().y);
        paint_line_icon(ui.painter(), at, 15.0, icon, theme::TEXT_TERTIARY);
        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), reach, radius);
        }
        if !named {
            response.on_hover_text(words);
        }
        pressed
    }

    /// How wide the line is, with or without the words and the lines changed.
    fn width(&self, ui: &Ui, named: bool, changed: bool) -> f32 {
        let count = |it: &Count| {
            let words = if named {
                format!("{} {}", it.count, it.word)
            } else {
                it.count.to_string()
            };
            count_width(ui, words)
        };
        let changed = self.changed.filter(|_| changed);
        let changed = changed.map_or(0.0, |(added, removed)| {
            let words = format!("+{added}\u{2212}{removed}");
            wide(ui, words, kit::bold(12.5)) + 14.0
        });
        self.counts.iter().map(count).sum::<f32>() + changed + self.ended_width(ui, true)
    }

    fn ended_width(&self, ui: &Ui, named: bool) -> f32 {
        let ended = self.ended.iter();
        ended
            .map(|(_, count, word, _)| count_width(ui, ended_words(*count, word, named)))
            .sum()
    }

    /// `way` tells of a number that moves.
    /// Returns where the line ends.
    fn paint_counts(
        &self,
        ui: &Ui,
        rect: Rect,
        (named, changed): (bool, bool),
        lit: bool,
        way: impl Fn(Kind) -> Option<Way>,
    ) -> f32 {
        let quiet = if lit {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_TERTIARY
        };
        let mut at = rect.left_center();
        let icon = |at: egui::Pos2, icon, color| {
            let center = at + egui::vec2(8.0, 0.0);
            paint_line_icon(ui.painter(), center, 16.0, icon, color);
        };
        // What went wrong is told before anything else where not all fits.
        let dots = wide(ui, "…".to_owned(), kit::font(14.0)) + BETWEEN;
        let ended_named = named || self.ended_width(ui, true) + dots <= rect.width();
        let end = rect.right() - self.ended_width(ui, ended_named) + 0.5;
        let widths = self.counts.iter();
        let widths = widths.map(|it| count_width(ui, it.count.to_string()));
        let mut left: f32 = widths.clone().sum();
        for (it, width) in self.counts.iter().zip(widths) {
            let fits = at.x + left <= end || at.x + width + dots <= end;
            left -= width;
            if !named && !fits {
                let color = theme::TEXT_TERTIARY;
                at.x = kit::text(ui, at, "…", kit::font(14.0), color, 20.0) + BETWEEN;
                break;
            }
            let way = way(it.kind);
            // A new one comes from the left, and what follows makes room.
            let come = way.map_or(1.0, |way| way.shown);
            let start = at.x;
            let away = COME * (1.0 - come);
            at.x -= away;
            icon(at, it.icon, theme::TEXT_TERTIARY.gamma_multiply(come));
            at.x += ICON;
            let font = kit::font(14.0);
            let color = theme::TEXT_PRIMARY.gamma_multiply(come);
            let number = |count: usize, down: f32, shown: f32| {
                let at = at + egui::vec2(0.0, down);
                let color = color.gamma_multiply(shown);
                kit::text(ui, at, &count.to_string(), font.clone(), color, 80.0)
            };
            at.x = match way.filter(|way| way.before > 0) {
                Some(Way { before, share, .. }) => {
                    // It rolls the way the number goes.
                    let way = if it.count > before { ROLL } else { -ROLL };
                    number(before, -way * share, 1.0 - share);
                    number(it.count, way * (1.0 - share), share)
                }
                None => number(it.count, 0.0, 1.0),
            };
            if named {
                let words = format!(" {}", it.word);
                let quiet = quiet.gamma_multiply(come);
                at.x = kit::text(ui, at, &words, font, quiet, rect.right() - at.x);
            }
            if let (Kind::Edited, true, Some((added, removed))) = (it.kind, changed, self.changed) {
                // It ends with room for what follows.
                let left = at + egui::vec2(7.0, 0.0);
                at.x = fade_counts(ui, left, added, removed, come) - 7.0;
            }
            at.x = start + (at.x + away + BETWEEN - start) * come;
        }
        for (state, count, word, color) in &self.ended {
            paint_state(ui, at + egui::vec2(8.0, 0.0), *state);
            at.x += ICON;
            let words = ended_words(*count, word, ended_named);
            at.x = kit::text(ui, at, &words, kit::font(14.0), *color, rect.right() - at.x);
            at.x += BETWEEN;
        }
        at.x
    }
}

fn ended_words(count: usize, word: &str, named: bool) -> String {
    if named {
        format!("{count} {word}")
    } else {
        count.to_string()
    }
}

fn wide(ui: &Ui, words: String, font: FontId) -> f32 {
    let color = Color32::PLACEHOLDER;
    ui.painter().layout_no_wrap(words, font, color).size().x
}

/// The room that one count takes, with its icon.
fn count_width(ui: &Ui, words: String) -> f32 {
    ICON + wide(ui, words, kit::font(14.0)) + BETWEEN
}

/// Room for an icon and before its number.
const ICON: f32 = 21.0;
const BETWEEN: f32 = 14.0;
/// Room for the mark that tells whether the block is open.
const CHEVRON: f32 = 14.0;
