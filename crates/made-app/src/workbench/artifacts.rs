//! Going from the artifact that is open in the file view or the browser to the
//! one before or after it in the conversation (CV-17).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, CornerRadius, EventFilter, FontId, Id, Key, Modifiers, Rect, Sense, Stroke,
    StrokeKind, Ui, UiBuilder,
};
use made_chat::Image;

use super::remote_chat::{server_file, shown_path};
use super::{LeftSurface, Workbench};
use crate::browser::{BrowserLayout, PageState};
use crate::chat_view::{ArtifactName, ChatIntent};
use crate::explorer_view::ExplorerPane;
use crate::remote_file_view::RemoteFileView;
use crate::rendered_view::RenderedView;
use crate::theme::{self, IconGlyph};

/// The room of the bar below what is open, and the bar in it.
const ROOM: f32 = 36.0;
const BAR: egui::Vec2 = egui::vec2(136.0, 28.0);

/// The artifacts that the user opened.
#[derive(Default)]
pub(super) struct OpenArtifacts {
    /// By the path or name that the file view has for them.
    files: HashMap<PathBuf, ArtifactName>,
    /// The last one in the browser.
    page: Option<ArtifactName>,
    /// The user goes on from this one, to a newer one or not.
    step: Option<(ArtifactName, bool)>,
    /// The page that this leads to, until it is open.
    wanted: Option<PathBuf>,
    /// The keyboard goes to the bar once it is there.
    focus: bool,
}

/// Where the artifact that is open stands among all, from 1 on.
pub(crate) struct Turn {
    name: ArtifactName,
    at: usize,
    count: usize,
}

impl Workbench {
    fn artifact_path(&self, path: &Path) -> PathBuf {
        let folder = self.chat_directory();
        folder.map_or_else(|| path.to_path_buf(), |folder| folder.join(path))
    }

    /// Remembers which artifact a file or an image is that the user opens.
    pub(super) fn note_artifact(&mut self, intent: &ChatIntent) {
        let (shown, name) = match intent {
            ChatIntent::OpenFile { path, line: None } => {
                let path = self.artifact_path(path);
                let shown = if self.is_remote() {
                    server_file(&path).map(|path| shown_path(&path))
                } else {
                    std::fs::canonicalize(&path).ok()
                };
                let shown = shown.unwrap_or_else(|| path.clone());
                (shown, ArtifactName::File(path))
            }
            ChatIntent::OpenImage(image) => {
                let chat = self.modes.chat.as_ref();
                let Some(name) = chat.and_then(|chat| chat.view.artifact_of(image)) else {
                    // An artifact may have had the same name.
                    self.modes.artifacts.files.remove(&shown_name(image));
                    return;
                };
                (shown_name(image), name)
            }
            _ => return,
        };
        self.modes.artifacts.wanted = None;
        self.modes.artifacts.files.insert(shown, name);
    }

    /// The page `path` is open in the browser.
    pub(super) fn page_opened(&mut self, path: &Path) {
        let name = ArtifactName::File(self.artifact_path(path));
        // A page of a server comes later, when the user may write already.
        let writes = self.chat_field().zip(self.frame_ctx.as_ref());
        let writes = writes.is_some_and(|(field, ctx)| ctx.memory(|it| it.has_focus(field)));
        let artifacts = &mut self.modes.artifacts;
        artifacts.page = Some(name);
        let stepped = artifacts.wanted.take().is_some_and(|it| it == path);
        artifacts.focus = stepped || !writes;
        // The file view would cover it.
        if stepped && self.left_surface == LeftSurface::Preview {
            if self.has_unsaved_edits() {
                self.show_terminal_surface();
            } else {
                self.close_preview();
            }
        }
    }

    /// The page `path` could not be opened. The conversation says so at its
    /// place, which may not be on screen when the user went from one to the next.
    pub(super) fn step_failed(&mut self, path: &Path, why: &str) {
        let artifacts = &mut self.modes.artifacts;
        if artifacts.wanted.as_deref() == Some(path) {
            artifacts.wanted = None;
            let name = path.file_name().unwrap_or(path.as_os_str());
            self.set_notice(format!("{}: {why}", name.to_string_lossy()));
        }
    }

    /// Opens the artifact that the user went to. Whether there was one.
    pub(super) fn step_artifact(&mut self) -> bool {
        let Some((from, newer)) = self.modes.artifacts.step.take() else {
            return false;
        };
        let browser = self.browser.is_available();
        let view = self.artifacts_view();
        let Some(intent) = view.and_then(|view| view.artifact_beside(&from, newer, browser)) else {
            return false;
        };
        self.modes.artifacts.wanted = match &intent {
            ChatIntent::OpenPage(path) => Some(path.clone()),
            _ => None,
        };
        if self.live_chat().is_some() {
            self.carry_out(intent);
        } else {
            self.for_beside(|tab| tab.carry_out(intent));
        }
        true
    }

    fn turn(&self, name: &ArtifactName) -> Option<Turn> {
        let view = self.artifacts_view()?;
        let (at, count) = view.artifact_place(name, self.browser.is_available())?;
        let name = name.clone();
        (count > 1).then_some(Turn { name, at, count })
    }

    /// The turn of what the file view shows. A local tab gives its `explorer`.
    pub(crate) fn file_turn(&mut self, ui: &Ui, explorer: Option<&ExplorerPane>) -> Option<Turn> {
        let shown = match explorer {
            Some(explorer) => explorer.opened_path().map(Path::to_path_buf),
            None if self.remote_diff.is_some() => None,
            None => self.remote_file.as_ref().map(|file| {
                let image = file.image_name().map(PathBuf::from);
                image.unwrap_or_else(|| shown_path(file.path()))
            }),
        };
        let name = self.modes.artifacts.files.get(&shown?)?.clone();
        // The chat is covered and takes in nothing by itself.
        self.follow_artifacts(ui);
        self.turn(&name)
    }

    /// The turn of the page in the browser.
    pub(crate) fn page_turn(&mut self, ui: &Ui, page: &PageState) -> Option<Turn> {
        let shows = self.browser.shows_file(page) && self.browser.feedback.is_none();
        if shows && self.browser.layout() == BrowserLayout::Full {
            self.follow_artifacts(ui);
        }
        let name = self.modes.artifacts.page.clone().filter(|_| shows);
        let turn = name.and_then(|name| self.turn(&name));
        self.modes.artifacts.focus &= turn.is_some();
        turn
    }

    /// What has the keyboard while the file view shows something that has no use
    /// for these arrow keys: all but an editor.
    fn view_focus(&self, explorer: Option<&ExplorerPane>) -> [Option<Id>; 2] {
        let (card, rendered) = match explorer {
            Some(explorer) => (explorer.preview_focus_id(), explorer.rendered_view()),
            None => {
                let file = self.remote_file.as_ref();
                let card = self.remote_preview_scope().with("preview-focus");
                (card, file.and_then(RemoteFileView::rendered_view))
            }
        };
        [Some(card), rendered.map(RenderedView::focus_id)]
    }

    /// The bar below the file view.
    pub(crate) fn file_turn_bar(
        &mut self,
        ui: &mut Ui,
        room: Rect,
        turn: &Turn,
        explorer: Option<&ExplorerPane>,
        active: bool,
    ) {
        let view = self.view_focus(explorer);
        self.turn_bar(ui, room, turn, view, active);
    }

    /// Draws `‹ 3 of 7 ›` into `room`. The arrow keys work while the keyboard is
    /// in it or in `view`.
    pub(crate) fn turn_bar(
        &mut self,
        ui: &mut Ui,
        room: Rect,
        turn: &Turn,
        view: [Option<Id>; 2],
        active: bool,
    ) {
        let bar = Rect::from_center_size(
            egui::pos2(room.center().x, room.bottom() - BAR.y / 2.0),
            egui::vec2(BAR.x.min(room.width()), BAR.y),
        );
        let id = Id::unique(("made-artifact-bar", self.pane_id()));
        let ends = [id.with("older"), id.with("newer")];
        let response = ui.interact(bar, id, Sense::click());
        let words = format!("{} of {}", turn.at, turn.count);
        let label = format!("Artifact {words}");
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, active, &label));
        if active && std::mem::take(&mut self.modes.artifacts.focus) || response.clicked() {
            response.request_focus();
        }
        let radius = CornerRadius::same(14);
        let line = if response.has_focus() {
            theme::ACCENT
        } else {
            theme::BORDER
        };
        let line = Stroke::new(1.0, line);
        ui.painter()
            .rect(bar, radius, theme::BG_CARD, line, StrokeKind::Inside);
        ui.painter().text(
            bar.center(),
            egui::Align2::CENTER_CENTER,
            &words,
            FontId::proportional(12.5),
            theme::TEXT_SECONDARY,
        );

        let mut newer = None;
        let steps = [
            (IconGlyph::Back, "Previous artifact (\u{2190})", turn.at > 1),
            (
                IconGlyph::Forward,
                "Next artifact (\u{2192})",
                turn.at < turn.count,
            ),
        ];
        for (index, (glyph, label, there)) in steps.into_iter().enumerate() {
            let layout = if index == 0 {
                egui::Layout::left_to_right(Align::Center)
            } else {
                egui::Layout::right_to_left(Align::Center)
            };
            let mut end = ui.new_child(
                UiBuilder::new()
                    .max_rect(bar.shrink2(egui::vec2(6.0, 0.0)))
                    .layout(layout),
            );
            let action = theme::icon_action_enabled(
                &mut end,
                ends[index],
                glyph,
                label,
                false,
                24.0,
                theme::BG_CARD,
                there && active,
            );
            if action.activated {
                newer = Some(index == 1);
            }
        }

        let focused = ui.memory(egui::Memory::focused);
        let held = focused.filter(|it| *it == id || ends.contains(it) || view.contains(&Some(*it)));
        if let Some(held) = held.filter(|_| active && !egui::Popup::is_any_open(ui.ctx())) {
            // Else they would move the keyboard to something beside it. A rendered
            // document keeps the other keys, which it has a use for.
            let rendered = view[1] == Some(held);
            let filter = EventFilter {
                horizontal_arrows: true,
                vertical_arrows: rendered,
                tab: rendered,
                escape: rendered,
            };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(held, filter));
            let key = |key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
            if key(Key::ArrowLeft) && turn.at > 1 {
                newer = Some(false);
            }
            if key(Key::ArrowRight) && turn.at < turn.count {
                newer = Some(true);
            }
        }
        if let Some(newer) = newer {
            self.modes.artifacts.step = Some((turn.name.clone(), newer));
            ui.ctx().request_repaint();
        }
    }
}

/// `area` without the room of the bar, and that room.
pub(crate) fn above_turn_bar(area: Rect, turn: Option<&Turn>) -> (Rect, Rect) {
    let room = if turn.is_some() { ROOM } else { 0.0 };
    area.split_top_bottom_at_y(area.bottom() - room)
}

/// What the file view calls an image that is no file.
fn shown_name(image: &Image) -> PathBuf {
    let name = image.name.as_ref();
    PathBuf::from(name.map_or("Image", |name| name.as_str()))
}
