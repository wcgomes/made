//! The parts of a tooltip that tells several facts, one per line, each with its
//! mark in one aligned column.

use eframe::egui::{self, Color32, FontId, Sense, Ui};

use crate::integrations::Mark;
use crate::session_map::SessionActivity;
use crate::theme::{self, IconGlyph, MenuLeading};

const WIDTH: f32 = 560.0;
const ICON: f32 = 16.0;

/// A piece of a line in its own font and color.
pub(crate) type Run = (String, egui::TextFormat);

/// Set the tooltip's width and the space between its lines.
pub(crate) fn begin(ui: &mut Ui) {
    ui.set_max_width(WIDTH);
    ui.spacing_mut().item_spacing.y = 5.0;
}

pub(crate) fn run(text: &str, font: &FontId, color: Color32) -> Run {
    (
        text.to_owned(),
        egui::TextFormat::simple(font.clone(), color),
    )
}

/// What the tooltip is about, in bold.
pub(crate) fn title(ui: &mut Ui, text: &str, mark: impl FnOnce(&Ui, egui::Rect)) {
    let bold = bold_font(ui.ctx(), theme::TAB_SELECTED_FONT_SIZE);
    line(ui, vec![run(text, &bold, theme::TEXT_PRIMARY)], mark);
}

/// One fact in one color.
pub(crate) fn text(ui: &mut Ui, text: &str, color: Color32, mark: impl FnOnce(&Ui, egui::Rect)) {
    let font = FontId::proportional(theme::BUTTON_SIZE);
    line(ui, vec![run(text, &font, color)], mark);
}

/// A quiet fact without a mark.
pub(crate) fn note(ui: &mut Ui, note: &str) {
    text(ui, note, theme::TEXT_TERTIARY, |_, _| {});
}

/// What is wrong, or what an action takes along.
pub(crate) fn warning(ui: &mut Ui, warning: &str) {
    text(ui, warning, theme::WARNING, |ui, icon| {
        theme::paint_icon(ui.painter(), icon, IconGlyph::Warning, theme::WARNING);
    });
}

/// The status word beside its dot, then a quiet note.
pub(crate) fn status(ui: &mut Ui, status: Option<(SessionActivity, &str)>, note: Option<&str>) {
    let font = FontId::proportional(theme::BUTTON_SIZE);
    let mut runs = Vec::new();
    if let Some((status, word)) = status {
        let color = match status {
            SessionActivity::Attention => theme::WARNING,
            SessionActivity::Busy => theme::ACCENT,
            SessionActivity::Idle => theme::TEXT_SECONDARY,
        };
        runs.push(run(word, &font, color));
    }
    if let Some(note) = note {
        if !runs.is_empty() {
            runs.push(run(" · ", &font, theme::TEXT_TERTIARY));
        }
        runs.push(run(note, &font, theme::TEXT_TERTIARY));
    }
    if !runs.is_empty() {
        line(ui, runs, |ui, icon| {
            if let Some((status, _)) = status {
                crate::ui::paint_status_dot(ui, icon.center(), status, 1.0);
            }
        });
    }
}

/// A full folder path. The folder's own name stands out from what leads to it.
pub(crate) fn path(ui: &mut Ui, path: &str) {
    let font = FontId::proportional(theme::BUTTON_SIZE);
    let name = path
        .trim_end_matches(['/', '\\'])
        .rfind(['/', '\\'])
        .map_or(0, |separator| separator + 1);
    let (parent, name) = path.split_at(name);
    let runs = vec![
        run(parent, &font, theme::TEXT_TERTIARY),
        run(name, &font, theme::TEXT_PRIMARY),
    ];
    line(ui, runs, |ui, icon| {
        let kind = made_explorer::EntryKind::Directory;
        if let Some(folder) = crate::explorer_icons::resolve("", kind, false) {
            crate::explorer_view::paint_entry_icon(ui, icon.center(), folder);
        }
    });
}

pub(crate) fn branch(ui: &mut Ui, branch: &str) {
    text(ui, branch, theme::INFO, |ui, icon| {
        theme::paint_icon(ui.painter(), icon, IconGlyph::Branch, theme::INFO);
    });
}

/// A date and time beside a clock.
pub(crate) fn time(ui: &mut Ui, time: &str) {
    text(ui, time, theme::TEXT_TERTIARY, |ui, icon| {
        let stroke = egui::Stroke::new(1.25, theme::TEXT_TERTIARY);
        let center = icon.center();
        ui.painter().circle_stroke(center, 5.0, stroke);
        for hand in [egui::vec2(0.0, -3.0), egui::vec2(2.25, 0.0)] {
            ui.painter().line_segment([center, center + hand], stroke);
        }
    });
}

/// The mark of a program.
pub(crate) fn paint_mark(ui: &Ui, icon: egui::Rect, mark: Mark) {
    if let MenuLeading::Image { uri, bytes } = crate::ui::mark_leading(mark) {
        egui::Image::from_bytes(uri, bytes).paint_at(ui, icon);
    }
}

/// One line: a mark in the icon column, then `runs`, wrapped beside it.
pub(crate) fn line(ui: &mut Ui, runs: Vec<Run>, paint_mark: impl FnOnce(&Ui, egui::Rect)) {
    const GAP: f32 = 8.0;
    let left = ICON + GAP;
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = WIDTH - left;
    for (text, format) in &runs {
        job.append(text, 0.0, format.clone());
    }
    let text = job.text.clone();
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let first_row = galley.rows.first().map_or(0.0, |row| row.rect().height());
    let size = egui::vec2(left + galley.size().x, galley.size().y.max(ICON));
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
    // The mark is centered on the first row; a row lower than it is too.
    let row = first_row.max(ICON);
    let icon = egui::Rect::from_center_size(
        egui::pos2(rect.left() + ICON / 2.0, rect.top() + row / 2.0),
        egui::Vec2::splat(ICON),
    );
    paint_mark(ui, icon);
    ui.painter().galley(
        egui::pos2(rect.left() + left, rect.top() + (row - first_row) / 2.0),
        galley,
        theme::TEXT_SECONDARY,
    );
}

pub(crate) fn bold_font(ctx: &egui::Context, size: f32) -> FontId {
    let bold = crate::render::document_font(size, true, false);
    if ctx.fonts(|fonts| fonts.families().contains(&bold.family)) {
        bold
    } else {
        FontId::proportional(size)
    }
}
