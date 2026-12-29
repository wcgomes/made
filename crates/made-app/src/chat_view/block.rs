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
use super::request::paint_counts;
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

/// The line of a block.
#[derive(Default)]
pub(super) struct Summary {
    /// What was done, how often, and the word for that.
    counts: Vec<(LineIcon, usize, &'static str)>,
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
        let word = |count: usize, one: &'static str, many: &'static str| {
            if count == 1 {
                one
            } else {
                many
            }
        };
        summary.counts = vec![
            (
                LineIcon::Prompt,
                commands,
                word(commands, "command", "commands"),
            ),
            (LineIcon::Pen, edited.len() + unnamed, "edited"),
            (LineIcon::File, read.len(), "read"),
            (LineIcon::Folder, listed.len(), "listed"),
            (
                LineIcon::Search,
                searches,
                word(searches, "search", "searches"),
            ),
            (
                LineIcon::Globe,
                web,
                word(web, "web search", "web searches"),
            ),
            (LineIcon::Globe, opened, word(opened, "page", "pages")),
            (LineIcon::Spark, skills, word(skills, "skill", "skills")),
            (LineIcon::Bolt, tools, word(tools, "tool", "tools")),
            (
                LineIcon::Brain,
                thoughts,
                word(thoughts, "thought", "thoughts"),
            ),
        ];
        summary.counts.retain(|(_, count, _)| *count > 0);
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
        let counts = self.counts.iter().map(|(_, count, word)| (count, word));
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
    pub(super) fn paint(&self, ui: &Ui, rect: Rect, id: Id, open: bool, cx: &mut Cx<'_>) -> bool {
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
        let end = self.paint_counts(ui, rect.with_max_x(rect.left() + room), named, changed, lit);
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
        let count = |(_, count, word): &(LineIcon, usize, &'static str)| {
            let words = if named {
                format!("{count} {word}")
            } else {
                count.to_string()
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

    /// Returns where it ends.
    fn paint_counts(&self, ui: &Ui, rect: Rect, named: bool, changed: bool, lit: bool) -> f32 {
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
        let widths = widths.map(|(_, count, _)| count_width(ui, count.to_string()));
        let mut left: f32 = widths.clone().sum();
        for ((mark, count, word), width) in self.counts.iter().zip(widths) {
            let fits = at.x + left <= end || at.x + width + dots <= end;
            left -= width;
            if !named && !fits {
                let color = theme::TEXT_TERTIARY;
                at.x = kit::text(ui, at, "…", kit::font(14.0), color, 20.0) + BETWEEN;
                break;
            }
            icon(at, *mark, theme::TEXT_TERTIARY);
            at.x += ICON;
            let font = kit::font(14.0);
            let count = count.to_string();
            at.x = kit::text(ui, at, &count, font.clone(), theme::TEXT_PRIMARY, 80.0);
            if named {
                at.x = kit::text(
                    ui,
                    at,
                    &format!(" {word}"),
                    font,
                    quiet,
                    rect.right() - at.x,
                );
            }
            if let (LineIcon::Pen, true, Some((added, removed))) = (mark, changed, self.changed) {
                // It ends with room for what follows.
                at.x = paint_counts(ui, at + egui::vec2(7.0, 0.0), added, removed) - 7.0;
            }
            at.x += BETWEEN;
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
