//! Explorer file operation presentation (explorer-editing-and-git-actions,
//! C3.1): the context menu, the inline name field, the delete confirmation,
//! drag and drop, the failure notice, and the open document following a rename,
//! a move and a delete. Everything runs headlessly through a real
//! `ExplorerPane` in a bare egui context, with the real background workers and
//! the real filesystem.
//!
//! The operating-system trash is never touched by these tests: the delete flow
//! runs against a test trash (a folder outside the root) except for the macOS
//! and Linux tests that use a throw-away disk image or a test-scoped data home.

#[cfg(target_os = "linux")]
mod bounded_child;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Key, Modifiers, Pos2, Rect};
use made_app::explorer_file_ops::{
    dialog_action_id, drop_verdict, inline_field_id, menu_item_id, menu_items, notice_dismiss_id,
    rename_selection_len, target_folder, DeleteStage, DropVerdict, MenuItem, OpsTarget,
    Recoverability, TrashFn, TrashUsabilityFn,
};
use made_app::explorer_view::{ExplorerGitChrome, ExplorerPane, GitHeader, PreviewUiAction};
use made_app::{theme, DiagnosticLog};
use made_explorer::file_ops::NameRules;
use made_explorer::preview_refresh::watched_directories_under;
use made_explorer::root_switch::RootGeneration;
use made_explorer::tree::EntryKind;
use made_platform::trash::{TrashError, TrashUsability};

// ── Harness ─────────────────────────────────────────────────────────────────

/// How long a wait for a worker, the watcher or a repaint may take. Generous:
/// the suites run in parallel on a loaded machine, and a wait that is over
/// early costs nothing because every wait ends the moment its condition holds.
/// `MADE_TEST_PATIENCE_SECS` raises it further.
fn patience() -> Duration {
    let secs = std::env::var("MADE_TEST_PATIENCE_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(120);
    Duration::from_secs(secs)
}

const WIDTH: f32 = 1000.0;
const HEIGHT: f32 = 700.0;
/// The file view takes the left of the window, the explorer card the right.
const PREVIEW_RIGHT: f32 = 560.0;

struct Tree {
    ctx: egui::Context,
    pane: ExplorerPane,
    log: DiagnosticLog,
    layout: theme::Layout,
    time: f64,
    height: f32,
    pointer: Pos2,
    /// What the file view asked for in the latest frame.
    last_action: PreviewUiAction,
    cursor: egui::CursorIcon,
    /// The keys held while the pointer acts.
    held: Modifiers,
    copied: Option<String>,
}

impl Tree {
    fn new(root: &Path) -> Self {
        Self::sized(root, HEIGHT)
    }

    fn sized(root: &Path, height: f32) -> Self {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut tree = Self {
            ctx,
            pane: ExplorerPane::new(root, RootGeneration::INITIAL),
            log: DiagnosticLog::new(),
            layout: theme::Layout::for_window(WIDTH, height),
            time: 0.0,
            height,
            pointer: Pos2::ZERO,
            last_action: PreviewUiAction::None,
            cursor: egui::CursorIcon::Default,
            held: Modifiers::NONE,
            copied: None,
        };
        tree.pump_until(|tree| tree.pane.is_root_ready() && tree.pane.visible_row_count() > 0);
        tree.settle();
        tree
    }

    fn frame(&mut self, mut events: Vec<egui::Event>) -> egui::FullOutput {
        events.insert(0, egui::Event::ModifiersChanged(self.held));
        self.pane.tick(&mut self.log);
        self.time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(WIDTH, self.height),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let Self {
            ctx,
            pane,
            log,
            layout,
            height,
            last_action,
            ..
        } = self;
        let mut output = ctx.run_ui(raw, |ui| {
            let full = ui.max_rect();
            let left = Rect::from_min_max(full.min, egui::pos2(PREVIEW_RIGHT, *height));
            let right = Rect::from_min_max(egui::pos2(PREVIEW_RIGHT + 4.0, full.min.y), full.max);
            let mut preview = ui.new_child(egui::UiBuilder::new().max_rect(left));
            *last_action = pane.preview_ui(&mut preview, log, layout);
            let mut tree = ui.new_child(egui::UiBuilder::new().max_rect(right));
            pane.tree_ui(&mut tree, log, layout);
        });
        output.textures_delta.clear();
        self.cursor = output.platform_output.cursor_icon;
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.copied = Some(text.clone());
            }
        }
        output
    }

    fn render(&mut self) -> egui::FullOutput {
        self.frame(Vec::new())
    }

    fn settle(&mut self) -> egui::FullOutput {
        for _ in 0..3 {
            self.render();
        }
        self.render()
    }

    #[track_caller]
    fn pump_until(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + patience();
        loop {
            self.render();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "pump_until timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Wait for the worker and the tree to settle after an operation.
    fn idle(&mut self) {
        let mut quiet = 0;
        let deadline = Instant::now() + patience();
        while quiet < 12 {
            self.render();
            let busy = self
                .pane
                .file_ops()
                .inline()
                .is_some_and(|field| field.is_busy())
                || self
                    .pane
                    .file_ops()
                    .dialog()
                    .is_some_and(|dialog| dialog.stage() == DeleteStage::Working);
            quiet = if busy { 0 } else { quiet + 1 };
            assert!(Instant::now() < deadline, "idle timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn scope(&self) -> egui::Id {
        self.pane.ui_scope()
    }

    // ── Pointer and keys ────────────────────────────────────────────────────

    fn move_to(&mut self, pos: Pos2) {
        self.pointer = pos;
        self.frame(vec![egui::Event::PointerMoved(pos)]);
    }

    fn button(&mut self, button: egui::PointerButton, pressed: bool) {
        self.frame(vec![egui::Event::PointerButton {
            pos: self.pointer,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    }

    fn click_at(&mut self, pos: Pos2, button: egui::PointerButton) {
        self.move_to(pos);
        self.button(button, true);
        self.button(button, false);
        self.settle();
    }

    fn key_with(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            self.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
        self.render();
    }

    fn press(&mut self, key: Key) {
        for _ in 0..6 {
            self.time += 0.1;
            self.render();
        }
        self.key_with(key, Modifiers::NONE);
    }

    fn type_text(&mut self, text: &str) {
        self.frame(vec![egui::Event::Text(text.to_owned())]);
        self.render();
    }

    // ── Rows ────────────────────────────────────────────────────────────────

    fn row_rect(&mut self, path: &Path) -> Rect {
        let index = self
            .pane
            .visible_row_paths()
            .iter()
            .position(|row| row == path)
            .unwrap_or_else(|| panic!("{} is not a visible row", path.display()));
        self.ctx
            .read_response(self.pane.row_widget_id(index))
            .unwrap_or_else(|| panic!("row {index} was not painted"))
            .rect
    }

    fn click_row(&mut self, path: &Path) {
        let at = self.row_rect(path).center();
        self.click_at(at, egui::PointerButton::Primary);
    }

    fn right_click_row(&mut self, path: &Path) {
        let at = self.row_rect(path).center();
        self.click_at(at, egui::PointerButton::Secondary);
    }

    /// A point in the explorer card's tree area below every row.
    fn empty_area(&self) -> Pos2 {
        egui::pos2(PREVIEW_RIGHT + 180.0, self.height - 40.0)
    }

    fn right_click_empty(&mut self) {
        let at = self.empty_area();
        self.click_at(at, egui::PointerButton::Secondary);
    }

    fn focus_tree(&mut self) {
        let id = self.pane.tree_focus_id();
        self.ctx.memory_mut(|memory| memory.request_focus(id));
        self.settle();
    }

    /// Select `path` with the keyboard, so the tree keeps the focus.
    fn select_by_keyboard(&mut self, path: &Path) {
        self.focus_tree();
        self.press(Key::Home);
        for _ in 0..200 {
            if self.pane.selected_path() == Some(path) {
                return;
            }
            self.press(Key::ArrowDown);
        }
        panic!("could not select {}", path.display());
    }

    fn expand(&mut self, dir: &Path) {
        self.click_row(dir);
        let dir = dir.to_path_buf();
        self.pump_until(|tree| {
            tree.pane.is_dir_expanded(&dir)
                && tree
                    .pane
                    .visible_row_paths()
                    .iter()
                    .any(|row| row.parent() == Some(dir.as_path()))
        });
        self.settle();
    }

    fn widget(&self, id: egui::Id) -> Option<egui::Response> {
        self.ctx.read_response(id)
    }

    fn has_focus(&self, id: egui::Id) -> bool {
        self.ctx.memory(|memory| memory.has_focus(id))
    }

    /// Click `id` after it has been seen for longer than a delete action waits
    /// before it acts.
    fn click_widget(&mut self, id: egui::Id) {
        self.settle();
        for _ in 0..6 {
            self.time += 0.1;
            self.render();
        }
        let at = self
            .widget(id)
            .unwrap_or_else(|| panic!("widget {id:?} was not painted"))
            .rect
            .center();
        self.click_at(at, egui::PointerButton::Primary);
    }

    fn choose(&mut self, item: MenuItem) {
        let id = menu_item_id(self.scope(), item);
        self.click_widget(id);
    }

    fn field_text(&self) -> Option<String> {
        self.pane
            .file_ops()
            .inline()
            .map(|field| field.text().to_owned())
    }

    /// Type a name into the open inline field and confirm it.
    fn name_and_enter(&mut self, name: &str) {
        // The field exists once its folder is listed and its row is painted;
        // keys typed before that go to the tree, not to the field.
        let field = inline_field_id(self.scope());
        self.pump_until(|tree| tree.has_focus(field));
        // Replace whatever the field holds (a rename starts with the old name).
        self.key_with(Key::A, Modifiers::COMMAND);
        self.type_text(name);
        self.press(Key::Enter);
        self.idle();
    }

    /// Everything that tells why `from` was not renamed to `to`: what the tree
    /// shows, and what the operating system says to the same rename.
    fn why_not_renamed(&self, from: &Path, to: &Path) -> String {
        let ops = self.pane.file_ops();
        format!(
            "field {:?} with reason {:?}, notice {:?}, selection {:?}, focus {:?} \
             (field {:?}, tree {:?}), watched in it {:?}; the same rename now: {:?}",
            self.field_text(),
            ops.inline().and_then(|field| field.error()),
            ops.notice(),
            self.pane.selected_path(),
            self.ctx.memory(|memory| memory.focused()),
            inline_field_id(self.scope()),
            self.pane.tree_focus_id(),
            watched_directories_under(from),
            fs::rename(from, to)
        )
    }

    fn dialog_stage(&self) -> Option<DeleteStage> {
        self.pane.file_ops().dialog().map(|dialog| dialog.stage())
    }

    #[track_caller]
    fn wait_for_stage(&mut self, stage: DeleteStage) {
        self.pump_until(|tree| tree.dialog_stage() == Some(stage));
        self.settle();
    }
}

fn canonical_workspace(temp: &Path, files: &[(&str, &str)], dirs: &[&str]) -> PathBuf {
    let root = temp.join("root");
    fs::create_dir_all(&root).unwrap();
    for dir in dirs {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    for (name, content) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    root.canonicalize().unwrap()
}

fn output_text(output: &egui::FullOutput) -> String {
    fn visit(shape: &egui::Shape, text: &mut String) {
        match shape {
            egui::Shape::Text(shape) => {
                text.push_str(&shape.galley.job.text);
                text.push('\n');
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, text)),
            _ => {}
        }
    }
    let mut text = String::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut text);
    }
    text
}

fn text_positions(output: &egui::FullOutput, wanted: &str) -> Vec<Pos2> {
    fn visit(shape: &egui::Shape, wanted: &str, found: &mut Vec<Pos2>) {
        match shape {
            egui::Shape::Text(shape) if shape.galley.job.text == wanted => found.push(shape.pos),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, wanted, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, wanted, &mut found);
    }
    found
}

fn filled_rects(output: &egui::FullOutput, fill: egui::Color32) -> Vec<Rect> {
    fn visit(shape: &egui::Shape, fill: egui::Color32, rects: &mut Vec<Rect>) {
        match shape {
            egui::Shape::Rect(rect) if rect.fill == fill => rects.push(rect.rect),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, fill, rects)),
            _ => {}
        }
    }
    let mut rects = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, fill, &mut rects);
    }
    rects
}

fn textured_rects(output: &egui::FullOutput) -> Vec<Rect> {
    fn visit(shape: &egui::Shape, rects: &mut Vec<Rect>) {
        match shape {
            egui::Shape::Rect(rect) if rect.fill_texture_id() != egui::TextureId::default() => {
                rects.push(rect.rect);
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, rects)),
            _ => {}
        }
    }
    let mut rects = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut rects);
    }
    rects
}

/// A trash that moves entries into `bin`, outside the root, so a test can see
/// where an entry went and restore it. The operating-system trash is never used.
fn folder_trash(bin: &Path) -> TrashFn {
    let bin = bin.to_path_buf();
    Arc::new(move |path: &Path| {
        fs::create_dir_all(&bin).map_err(|error| TrashError::Unavailable {
            path: path.to_path_buf(),
            reason: error.to_string(),
        })?;
        let name = path.file_name().expect("a named entry");
        fs::rename(path, bin.join(name)).map_err(|error| TrashError::Unavailable {
            path: path.to_path_buf(),
            reason: error.to_string(),
        })
    })
}

/// A trash that reports itself unavailable and removes nothing.
fn unavailable_trash() -> TrashFn {
    Arc::new(|path: &Path| {
        Err(TrashError::Unavailable {
            path: path.to_path_buf(),
            reason: "no usable trash here".to_owned(),
        })
    })
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

// ── Context menu: items and target folders ──────────────────────────────────

#[test]
fn rows_offer_five_items_and_the_empty_area_only_the_two_creates() {
    let file = OpsTarget::Row {
        path: PathBuf::from("/w/a.txt"),
        kind: EntryKind::File,
    };
    let folder = OpsTarget::Row {
        path: PathBuf::from("/w/dir"),
        kind: EntryKind::Directory,
    };
    let all = [
        MenuItem::NewFile,
        MenuItem::NewFolder,
        MenuItem::CopyPath,
        MenuItem::Rename,
        MenuItem::Delete,
    ];
    assert_eq!(menu_items(&file), all);
    assert_eq!(menu_items(&folder), all);
    assert_eq!(
        menu_items(&OpsTarget::Rows(vec![
            (PathBuf::from("/w/a.txt"), EntryKind::File),
            (PathBuf::from("/w/dir"), EntryKind::Directory),
        ])),
        [MenuItem::Delete]
    );
    assert_eq!(
        menu_items(&OpsTarget::Empty),
        [MenuItem::NewFile, MenuItem::NewFolder],
        "the root is never renamed or deleted"
    );
}

#[test]
fn new_entries_target_the_folder_of_the_row_or_the_root() {
    let root = Path::new("/w");
    let row = |path: &str, kind| OpsTarget::Row {
        path: PathBuf::from(path),
        kind,
    };
    assert_eq!(
        target_folder(&row("/w/dir", EntryKind::Directory), root),
        Path::new("/w/dir"),
        "a folder row's own folder"
    );
    assert_eq!(
        target_folder(&row("/w/dir/a.txt", EntryKind::File), root),
        Path::new("/w/dir"),
        "a file row's folder"
    );
    assert_eq!(
        target_folder(&row("/w/dir/link", EntryKind::Symlink), root),
        Path::new("/w/dir"),
        "a symlink row's folder, even a link to a folder"
    );
    assert_eq!(target_folder(&OpsTarget::Empty, root), root);
}

#[test]
fn secondary_click_opens_the_menu_on_a_file_row_a_folder_row_and_the_empty_area() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a"), ("dir/b.txt", "b")], &[]);
    let mut tree = Tree::new(&root);

    tree.right_click_row(&root.join("a.txt"));
    let menu = tree.pane.file_ops().menu().expect("a menu on a file row");
    assert_eq!(menu.items().len(), 5);
    assert!(matches!(
        menu.target(),
        OpsTarget::Row {
            kind: EntryKind::File,
            ..
        }
    ));
    let items = menu.items();
    let text = output_text(&tree.render());
    for item in items {
        assert!(text.contains(item.label()), "{item:?} in\n{text}");
    }
    tree.press(Key::Escape);
    assert!(tree.pane.file_ops().menu().is_none());

    tree.right_click_row(&root.join("dir"));
    let menu = tree.pane.file_ops().menu().expect("a menu on a folder row");
    assert!(matches!(
        menu.target(),
        OpsTarget::Row {
            kind: EntryKind::Directory,
            ..
        }
    ));
    assert_eq!(menu.items().len(), 5);
    tree.press(Key::Escape);

    tree.right_click_empty();
    let menu = tree
        .pane
        .file_ops()
        .menu()
        .expect("a menu on the empty area");
    assert_eq!(menu.target(), &OpsTarget::Empty);
    assert_eq!(menu.items(), [MenuItem::NewFile, MenuItem::NewFolder]);
    let text = output_text(&tree.render());
    assert!(
        !text.contains("Rename") && !text.contains("Delete"),
        "{text}"
    );
}

/// `Set as terminal folder` is offered on folder rows only, and only while
/// the owner says the tab's terminal is a shell at its prompt; choosing it
/// hands the folder to the owner and changes nothing on disk.
#[test]
fn set_as_terminal_folder_is_offered_on_folder_rows_while_the_terminal_is_a_shell() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a"), ("dir/b.txt", "b")], &[]);
    let mut tree = Tree::new(&root);

    tree.right_click_row(&root.join("dir"));
    let menu = tree.pane.file_ops().menu().expect("a menu on a folder row");
    assert!(
        !menu.items().contains(&MenuItem::SetTerminalFolder),
        "not a shell"
    );
    tree.press(Key::Escape);

    tree.pane.file_ops_mut().set_terminal_folder_offered(true);
    tree.right_click_row(&root.join("a.txt"));
    let menu = tree.pane.file_ops().menu().expect("a menu on a file row");
    assert!(
        !menu.items().contains(&MenuItem::SetTerminalFolder),
        "a file row"
    );
    tree.press(Key::Escape);
    tree.right_click_empty();
    let menu = tree
        .pane
        .file_ops()
        .menu()
        .expect("a menu on the empty area");
    assert!(
        !menu.items().contains(&MenuItem::SetTerminalFolder),
        "the empty area"
    );
    tree.press(Key::Escape);

    tree.right_click_row(&root.join("dir"));
    let menu = tree.pane.file_ops().menu().expect("a menu on a folder row");
    assert_eq!(menu.items()[0], MenuItem::SetTerminalFolder);
    assert_eq!(menu.items().len(), 6);
    let text = output_text(&tree.render());
    assert!(text.contains("Set as terminal folder"), "{text}");
    tree.choose(MenuItem::SetTerminalFolder);
    assert!(tree.pane.file_ops().menu().is_none());
    assert_eq!(
        tree.pane.file_ops_mut().take_terminal_folder(),
        Some(root.join("dir"))
    );
    assert_eq!(tree.pane.file_ops_mut().take_terminal_folder(), None);
    assert!(root.join("dir/b.txt").is_file());
}

#[test]
fn shift_f10_opens_the_menu_for_the_focused_row_and_every_item_takes_the_keyboard() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a"), ("b.txt", "b")], &[]);
    let mut tree = Tree::new(&root);
    tree.select_by_keyboard(&root.join("b.txt"));

    tree.key_with(Key::F10, Modifiers::SHIFT);
    tree.settle();
    let menu = tree
        .pane
        .file_ops()
        .menu()
        .expect("the keyboard opens the menu");
    assert_eq!(
        menu.target(),
        &OpsTarget::Row {
            path: root.join("b.txt"),
            kind: EntryKind::File
        }
    );
    let scope = tree.scope();
    let ids: Vec<_> = menu
        .items()
        .iter()
        .map(|item| menu_item_id(scope, *item))
        .collect();
    assert!(tree.has_focus(ids[0]), "the first item has the keyboard");
    tree.press(Key::ArrowDown);
    assert!(tree.has_focus(ids[1]) && !tree.has_focus(ids[0]));
    for _ in 0..3 {
        tree.press(Key::ArrowDown);
    }
    assert!(tree.has_focus(ids[4]), "the last item");
    tree.press(Key::ArrowDown);
    assert!(tree.has_focus(ids[0]), "the focus wraps");

    // Enter on New Folder starts a new folder, the keyboard alone.
    tree.press(Key::ArrowDown);
    tree.press(Key::Enter);
    tree.settle();
    assert!(tree.pane.file_ops().menu().is_none());
    assert!(tree.pane.file_ops().inline().is_some_and(|field| matches!(
        field.kind(),
        made_app::explorer_file_ops::InlineKind::NewFolder { folder } if folder == &root
    )));
}

#[test]
fn the_menu_key_works_like_shift_f10_and_escape_returns_to_the_tree() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::Menu);
    tree.settle();
    assert!(tree.pane.file_ops().menu().is_some());
    tree.press(Key::Escape);
    tree.settle();
    assert!(tree.pane.file_ops().menu().is_none());
    assert!(
        tree.has_focus(tree.pane.tree_focus_id()),
        "focus is back in the tree"
    );
}

#[test]
fn new_file_is_created_in_the_selected_folder_the_selected_files_folder_and_the_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("docs/sub/x.txt", "x"), ("other/y.txt", "y")],
        &[],
    );
    let mut tree = Tree::new(&root);

    // A selected folder: the file lands inside it, selected and opened empty.
    tree.expand(&root.join("docs"));
    tree.right_click_row(&root.join("docs"));
    tree.choose(MenuItem::NewFile);
    tree.name_and_enter("notes.md");
    assert!(root.join("docs/notes.md").is_file());
    assert_eq!(
        tree.pane.selected_path(),
        Some(root.join("docs/notes.md").as_path())
    );
    tree.pump_until(|tree| tree.pane.editor_text().is_some());
    assert_eq!(
        tree.pane.editor_text(),
        Some(""),
        "an empty editable document"
    );
    assert_eq!(
        tree.pane.preview_path(),
        Some(root.join("docs/notes.md").as_path())
    );

    // A selected file inside a subfolder: the file lands in that folder.
    tree.expand(&root.join("docs/sub"));
    tree.right_click_row(&root.join("docs/sub/x.txt"));
    tree.choose(MenuItem::NewFile);
    tree.name_and_enter("notes.md");
    assert!(root.join("docs/sub/notes.md").is_file());
    assert_eq!(
        tree.pane.selected_path(),
        Some(root.join("docs/sub/notes.md").as_path())
    );

    // The empty area: the root.
    tree.right_click_empty();
    tree.choose(MenuItem::NewFile);
    tree.name_and_enter("notes.md");
    assert!(root.join("notes.md").is_file());
    assert_eq!(listing(&root), ["docs", "notes.md", "other"]);
}

#[test]
fn new_folder_is_created_expanded_and_selected() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);

    tree.right_click_empty();
    tree.choose(MenuItem::NewFolder);
    tree.name_and_enter("assets");

    assert!(root.join("assets").is_dir());
    assert_eq!(
        tree.pane.selected_path(),
        Some(root.join("assets").as_path())
    );
    tree.pump_until(|tree| tree.pane.is_dir_expanded(&root.join("assets")));
}

#[test]
fn a_collapsed_folder_expands_to_hold_the_new_entry() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("dir/a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    assert!(!tree.pane.is_dir_expanded(&root.join("dir")));

    tree.right_click_row(&root.join("dir"));
    tree.choose(MenuItem::NewFile);
    tree.pump_until(|tree| tree.pane.is_dir_expanded(&root.join("dir")));
    tree.settle();
    assert!(
        tree.widget(inline_field_id(tree.scope())).is_some(),
        "the field shows inside it"
    );
    tree.name_and_enter("b.txt");
    assert!(root.join("dir/b.txt").is_file());
}

// ── Inline name field ───────────────────────────────────────────────────────

#[test]
fn the_inline_field_keeps_the_row_geometry_and_shows_the_icon_of_the_typed_name() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a/b/c/leaf.txt", "x")], &[]);
    let mut tree = Tree::new(&root);
    tree.expand(&root.join("a"));
    tree.expand(&root.join("a/b"));
    tree.expand(&root.join("a/b/c"));
    let folder = root.join("a/b/c");
    let folder_rect = tree.row_rect(&folder);
    let depth = 2; // `c` is nested two folders deep

    tree.right_click_row(&folder);
    tree.choose(MenuItem::NewFile);
    tree.settle();
    tree.type_text("main.rs");
    let output = tree.settle();

    // The row sits first inside the folder, 24px high, and the text starts at
    // the child depth's offset (28 + 14 per level), like every other row.
    let field = tree
        .widget(inline_field_id(tree.scope()))
        .expect("the field");
    assert!(field.rect.height() <= 24.0 + 0.5, "{:?}", field.rect);
    let child_depth = depth + 1;
    let expected_left = folder_rect.left() + 28.0 + child_depth as f32 * 14.0;
    assert!(
        (field.rect.left() - expected_left).abs() < 0.5,
        "text starts at {} not {expected_left}",
        field.rect.left()
    );
    assert!(
        field.rect.center().y > folder_rect.bottom() - 0.5
            && field.rect.center().y < folder_rect.bottom() + 24.0,
        "the row is the first child of the folder"
    );

    // The icon slot holds the Rust file icon.
    let icon = tree
        .pane
        .file_ops()
        .inline()
        .unwrap()
        .icon()
        .expect("an icon");
    assert_eq!(
        Some(icon),
        made_app::explorer_icons::resolve("main.rs", EntryKind::File, false)
    );
    assert!(icon.name().contains("rust"), "{}", icon.name());
    let slot_center = egui::pos2(
        folder_rect.left() + 8.0 + child_depth as f32 * 14.0 + 8.0,
        field.rect.center().y,
    );
    assert!(
        textured_rects(&output)
            .iter()
            .any(|rect| (rect.center() - slot_center).length() < 1.0),
        "an icon is painted in the slot at {slot_center:?}"
    );

    // Enter creates, and the field goes.
    tree.press(Key::Enter);
    tree.idle();
    assert!(root.join("a/b/c/main.rs").is_file());
    assert!(tree.pane.file_ops().inline().is_none());
}

#[test]
fn escape_removes_the_inline_row_and_writes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.right_click_empty();
    tree.choose(MenuItem::NewFile);
    tree.settle();
    tree.type_text("draft.txt");
    assert!(tree.widget(inline_field_id(tree.scope())).is_some());

    tree.press(Key::Escape);
    tree.idle();

    assert!(tree.pane.file_ops().inline().is_none());
    assert_eq!(listing(&root), ["a.txt"], "nothing written");
    tree.settle();
    assert!(
        tree.widget(inline_field_id(tree.scope())).is_none(),
        "the row is gone"
    );
}

#[test]
fn moving_the_focus_away_without_enter_cancels() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.right_click_empty();
    tree.choose(MenuItem::NewFile);
    tree.settle();
    tree.type_text("draft.txt");

    tree.focus_tree();
    tree.idle();

    assert!(
        tree.pane.file_ops().inline().is_none(),
        "the field is cancelled"
    );
    assert_eq!(listing(&root), ["a.txt"]);
}

#[test]
fn rename_preselects_the_name_without_its_last_extension() {
    assert_eq!(
        rename_selection_len("report.final.pdf"),
        "report.final".len()
    );
    assert_eq!(rename_selection_len("archive.tar.gz"), "archive.tar".len());
    assert_eq!(rename_selection_len("notes.md"), "notes".len());
    assert_eq!(rename_selection_len("Makefile"), "Makefile".len());
    assert_eq!(rename_selection_len(".gitignore"), ".gitignore".len());
    assert_eq!(rename_selection_len("trailing."), "trailing.".len());

    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("report.final.pdf", "x")], &[]);
    let mut tree = Tree::new(&root);
    tree.select_by_keyboard(&root.join("report.final.pdf"));
    tree.press(Key::F2);
    tree.settle();

    assert_eq!(tree.field_text().as_deref(), Some("report.final.pdf"));
    let state = egui::TextEdit::load_state(&tree.ctx, inline_field_id(tree.scope()))
        .expect("the field has a text state");
    let range = state.cursor.char_range().expect("a selection");
    let (start, end) = (
        range.primary.index.0.min(range.secondary.index.0),
        range.primary.index.0.max(range.secondary.index.0),
    );
    assert_eq!(
        (start, end),
        (0, "report.final".chars().count()),
        "report.final is selected"
    );
}

#[test]
fn rename_keeps_the_folder_state_and_selects_the_renamed_entry() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("old/inner/child.txt", "c"), ("other.txt", "o")],
        &[],
    );
    let mut tree = Tree::new(&root);
    tree.expand(&root.join("old"));
    tree.expand(&root.join("old/inner"));
    tree.click_row(&root.join("old/inner/child.txt"));
    tree.select_by_keyboard(&root.join("old"));

    tree.press(Key::F2);
    tree.settle();
    tree.name_and_enter("renamed");

    assert!(
        root.join("renamed/inner/child.txt").is_file(),
        "{}",
        tree.why_not_renamed(&root.join("old"), &root.join("renamed"))
    );
    assert!(!root.join("old").exists());
    tree.pump_until(|tree| {
        tree.pane
            .visible_row_paths()
            .contains(&root.join("renamed/inner/child.txt"))
    });
    assert!(tree.pane.is_dir_expanded(&root.join("renamed")));
    assert!(tree.pane.is_dir_expanded(&root.join("renamed/inner")));
    assert_eq!(
        tree.pane.selected_path(),
        Some(root.join("renamed").as_path())
    );
}

// A shown file in an entry: the watch of its folder is out of the way while
// the entry is renamed, moved or deleted, and back afterwards.

const SHOWN: &str = "outer/old/inner/child.txt";

/// A tree that shows `outer/old/inner/child.txt`, with edits or without.
fn showing_a_file(root: &Path, dirty: bool) -> Tree {
    let mut tree = Tree::new(root);
    for folder in ["outer", "outer/old", "outer/old/inner"] {
        tree.expand(&root.join(folder));
    }
    let shown = root.join(SHOWN);
    if dirty {
        open_dirty(&mut tree, &shown, "!");
    } else {
        tree.click_row(&shown);
        tree.pump_until(|tree| tree.pane.editor_text().is_some() && !tree.pane.preview_loading());
    }
    assert_eq!(tree.pane.editor_text(), Some(shown_text(dirty)));
    assert_eq!(
        tree.pane.preview_watched_directory(),
        shown.parent().map(Path::to_path_buf)
    );
    assert_eq!(tree.pane.preview_watch_pauses(), Some((0, 0)));
    tree
}

/// The text of the shown file, with the edits of [`open_dirty`] or without.
fn shown_text(dirty: bool) -> &'static str {
    if dirty {
        "child\n!"
    } else {
        "child\n"
    }
}

fn shown_workspace(temp: &Path) -> PathBuf {
    canonical_workspace(temp, &[(SHOWN, "child\n"), ("target/t.txt", "t")], &[])
}

/// The shown file is at `path`, watched there, with its edits and its text,
/// and a change on disk is noticed there.
#[track_caller]
fn assert_shown_and_watched(tree: &mut Tree, path: &Path, dirty: bool) {
    assert_eq!(tree.pane.preview_path(), Some(path));
    assert_eq!(tree.pane.has_unsaved_edits(), dirty);
    let text = tree.pane.editor_text().expect("the document stays");
    assert_eq!(text, shown_text(dirty));
    assert_eq!(
        tree.pane.preview_watched_directory(),
        path.parent().map(Path::to_path_buf)
    );
    assert_eq!(tree.pane.preview_watch_pauses(), Some((1, 1)));
    // Let the read that covers the gap end, so that the watch is what notices.
    tree.idle();
    tree.pump_until(|tree| !tree.pane.preview_loading());
    fs::write(path, "changed on disk\n").unwrap();
    tree.pump_until(|tree| shows_the_change(tree, dirty));
}

/// Whether the file that was changed on disk is shown as changed: a clean
/// document is reloaded, a dirty one says so and keeps its edits.
fn shows_the_change(tree: &Tree, dirty: bool) -> bool {
    if dirty {
        tree.pane.notice().is_some() && tree.pane.editor_text() == Some(shown_text(dirty))
    } else {
        tree.pane.editor_text() == Some("changed on disk\n")
    }
}

#[test]
fn renaming_a_folder_two_levels_above_the_shown_file_keeps_it_shown_and_watched() {
    for dirty in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = shown_workspace(temp.path());
        let mut tree = showing_a_file(&root, dirty);

        tree.select_by_keyboard(&root.join("outer"));
        tree.press(Key::F2);
        tree.settle();
        tree.name_and_enter("renamed");

        assert!(
            root.join("renamed/old/inner/child.txt").is_file(),
            "{}",
            tree.why_not_renamed(&root.join("outer"), &root.join("renamed"))
        );
        assert_eq!(
            tree.pane.selected_path(),
            Some(root.join("renamed").as_path())
        );
        assert!(tree.pane.is_dir_expanded(&root.join("renamed/old/inner")));
        assert_shown_and_watched(&mut tree, &root.join("renamed/old/inner/child.txt"), dirty);
    }
}

#[test]
fn moving_a_folder_above_the_shown_file_keeps_it_shown_and_watched() {
    for dirty in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = shown_workspace(temp.path());
        let mut tree = showing_a_file(&root, dirty);

        tree.drag(&root.join("outer/old"), DragTo::Row(root.join("target")));
        tree.pump_until(|tree| {
            tree.pane.file_ops().notice().is_some()
                || tree.pane.selected_path() == Some(root.join("target/old").as_path())
        });

        assert_eq!(tree.pane.file_ops().notice(), None);
        assert_shown_and_watched(&mut tree, &root.join("target/old/inner/child.txt"), dirty);
    }
}

#[test]
fn the_shown_file_stays_scrolled_where_it_was_when_a_folder_above_it_is_renamed() {
    for name in ["renamed", "target"] {
        // `target` is taken: that rename is refused.
        let temp = tempfile::tempdir().unwrap();
        let lines: String = (0..400).map(|n| format!("line {n:03}\n")).collect();
        let root = canonical_workspace(temp.path(), &[(SHOWN, &lines), ("target/t.txt", "t")], &[]);
        let mut tree = Tree::new(&root);
        for folder in ["outer", "outer/old", "outer/old/inner"] {
            tree.expand(&root.join(folder));
        }
        tree.click_row(&root.join(SHOWN));
        tree.pump_until(|tree| tree.pane.editor_text().is_some() && !tree.pane.preview_loading());
        tree.move_to(egui::pos2(PREVIEW_RIGHT / 2.0, HEIGHT / 2.0));
        tree.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -2000.0),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        }]);
        for _ in 0..60 {
            tree.render();
        }
        // The first number in the gutter.
        let first_line = |tree: &mut Tree| {
            output_text(&tree.settle())
                .lines()
                .filter(|text| text.len() == 5)
                .find_map(|text| text.trim().parse::<usize>().ok())
                .expect("line numbers are painted")
        };
        let before = first_line(&mut tree);
        assert!(before > 50, "it is scrolled to {before}");

        tree.select_by_keyboard(&root.join("outer"));
        tree.press(Key::F2);
        tree.settle();
        tree.name_and_enter(name);
        if tree.field_text().is_some() {
            tree.press(Key::Escape);
        }
        tree.pump_until(|tree| !tree.pane.preview_loading());

        assert_eq!(root.join("outer").exists(), name == "target");
        assert_eq!(first_line(&mut tree), before);
    }
}

#[test]
fn a_rename_that_fails_puts_the_watch_of_the_shown_file_back() {
    #[cfg(unix)]
    if permissions::ignores_permissions() {
        return;
    }
    for dirty in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = shown_workspace(temp.path());
        let mut tree = showing_a_file(&root, dirty);
        let denied = Denied::renaming_old(&root);

        tree.select_by_keyboard(&root.join("outer/old"));
        tree.press(Key::F2);
        tree.settle();
        tree.name_and_enter("renamed");

        let notice = tree.pane.file_ops().notice().expect("a notice").to_owned();
        assert!(notice.contains("permission denied"), "{notice}");
        drop(denied);
        assert_shown_and_watched(&mut tree, &root.join(SHOWN), dirty);
    }
}

/// The delete confirmation of `outer`, confirmed, until it is answered.
fn delete_outer(tree: &mut Tree, root: &Path) {
    tree.select_by_keyboard(&root.join("outer"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
}

#[test]
fn a_folder_with_the_shown_file_goes_to_the_trash_with_no_watch_in_it() {
    for dirty in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = shown_workspace(temp.path());
        let mut tree = showing_a_file(&root, dirty);
        let trash = folder_trash(&temp.path().join("bin"));
        let watched = Arc::new(Mutex::new(None));
        let seen = Arc::clone(&watched);
        tree.pane.file_ops_mut().set_trash(Arc::new(move |path| {
            *seen.lock().unwrap() = Some(watched_directories_under(path));
            trash(path)
        }));

        delete_outer(&mut tree, &root);
        tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
        tree.idle();

        assert_eq!(tree.pane.file_ops().notice(), None);
        assert_eq!(*watched.lock().unwrap(), Some(Vec::new()));
        assert!(!root.join("outer").exists());
        assert!(!tree.pane.has_unsaved_edits(), "the document went with it");
        assert!(watched_directories_under(&root).is_empty());
    }
}

#[test]
fn a_trash_that_fails_puts_the_watch_back_and_a_change_made_meanwhile_is_noticed() {
    for dirty in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = shown_workspace(temp.path());
        let mut tree = showing_a_file(&root, dirty);
        let shown = root.join(SHOWN);
        let changed = shown.clone();
        tree.pane.file_ops_mut().set_trash(Arc::new(move |path| {
            assert!(watched_directories_under(path).is_empty());
            fs::write(&changed, "changed on disk\n").unwrap();
            Err(TrashError::NotFound {
                path: path.to_path_buf(),
            })
        }));

        delete_outer(&mut tree, &root);
        tree.pump_until(|tree| tree.pane.file_ops().notice().is_some());

        assert_eq!(tree.pane.preview_watch_pauses(), Some((1, 1)));
        assert_eq!(
            tree.pane.preview_watched_directory(),
            shown.parent().map(Path::to_path_buf)
        );
        tree.pump_until(|tree| shows_the_change(tree, dirty));
        assert_eq!(tree.pane.has_unsaved_edits(), dirty);
    }
}

#[test]
fn a_folder_with_the_shown_file_is_deleted_permanently() {
    for dirty in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = shown_workspace(temp.path());
        let mut tree = showing_a_file(&root, dirty);
        tree.pane.file_ops_mut().set_trash(unavailable_trash());

        delete_outer(&mut tree, &root);
        tree.wait_for_stage(DeleteStage::Permanent);
        assert_eq!(
            tree.pane.preview_watch_pauses(),
            Some((1, 1)),
            "the trash took it away and found no way to remove the folder"
        );
        tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
        tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
        tree.idle();

        assert_eq!(tree.pane.file_ops().notice(), None);
        assert!(!root.join("outer").exists());
        assert!(!tree.pane.has_unsaved_edits());
        assert!(watched_directories_under(&root).is_empty());
    }
}

/// Another tab shows a file of the folder: its watch is out of the way too.
#[test]
fn a_folder_with_a_file_another_tab_shows_is_renamed() {
    let temp = tempfile::tempdir().unwrap();
    let root = shown_workspace(temp.path());
    let mut other = showing_a_file(&root, false);
    let mut tree = Tree::new(&root);
    tree.select_by_keyboard(&root.join("outer"));
    tree.press(Key::F2);
    tree.settle();
    tree.name_and_enter("renamed");

    assert!(
        root.join("renamed").join("old").is_dir(),
        "{}",
        tree.why_not_renamed(&root.join("outer"), &root.join("renamed"))
    );
    assert_eq!(other.pane.preview_watch_pauses(), Some((1, 0)));
    other.pump_until(|tree| tree.pane.editor_text().is_none());
    assert_says_missing(&mut other);
}

#[track_caller]
fn assert_says_missing(tree: &mut Tree) {
    let text = output_text(&tree.settle());
    assert!(text.contains("no longer"), "it says so: {text}");
    assert!(!text.contains("child\n"), "the old text is gone: {text}");
}

fn rename_in(tree: &mut Tree, root: &Path, from: &str, to: &str) {
    tree.select_by_keyboard(&root.join(from));
    tree.press(Key::F2);
    tree.settle();
    tree.name_and_enter(to);
    assert!(
        root.join(to).join("old").is_dir(),
        "{}",
        tree.why_not_renamed(&root.join(from), &root.join(to))
    );
}

/// The other tab takes a look between the two renames, or it does not.
#[test]
fn a_folder_renamed_and_back_in_one_tab_is_still_watched_in_another() {
    for (dirty, looks) in [(false, false), (false, true), (true, false), (true, true)] {
        let temp = tempfile::tempdir().unwrap();
        let root = shown_workspace(temp.path());
        let mut other = showing_a_file(&root, dirty);
        let mut tree = Tree::new(&root);

        rename_in(&mut tree, &root, "outer", "away");
        if looks {
            if dirty {
                other.pump_until(|tree| tree.pane.notice().is_some());
                assert_eq!(other.pane.editor_text(), Some(shown_text(true)));
            } else {
                other.pump_until(|tree| tree.pane.editor_text().is_none());
                assert_says_missing(&mut other);
            }
        }
        rename_in(&mut tree, &root, "away", "outer");
        other.pump_until(|tree| {
            tree.pane.editor_text() == Some(shown_text(dirty)) && tree.pane.notice().is_none()
        });
        assert_shown_and_watched(&mut other, &root.join(SHOWN), dirty);
    }
}

#[test]
fn a_folder_trashed_in_one_tab_and_restored_by_another_program_is_shown_again_in_another() {
    let temp = tempfile::tempdir().unwrap();
    let root = shown_workspace(temp.path());
    let bin = temp.path().join("bin");
    let mut other = showing_a_file(&root, false);
    let mut tree = Tree::new(&root);
    tree.pane.file_ops_mut().set_trash(folder_trash(&bin));
    delete_outer(&mut tree, &root);
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    other.pump_until(|tree| tree.pane.editor_text().is_none());
    assert_says_missing(&mut other);

    fs::rename(bin.join("outer"), root.join("outer")).unwrap();
    other.pump_until(|tree| tree.pane.editor_text() == Some(shown_text(false)));
    assert_shown_and_watched(&mut other, &root.join(SHOWN), false);
}

#[test]
fn a_permanent_deletion_that_fails_puts_the_watch_back() {
    #[cfg(unix)]
    if permissions::ignores_permissions() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = shown_workspace(temp.path());
    let mut tree = showing_a_file(&root, false);
    tree.pane.file_ops_mut().set_trash(unavailable_trash());
    delete_outer(&mut tree, &root);
    tree.wait_for_stage(DeleteStage::Permanent);
    assert_eq!(tree.pane.preview_watch_pauses(), Some((1, 1)));

    let undeletable = Undeletable::new(&root.join(SHOWN));
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    drop(undeletable);

    assert!(tree.pane.file_ops().notice().is_some());
    assert!(root.join(SHOWN).is_file());
    assert_eq!(tree.pane.preview_watch_pauses(), Some((2, 2)));
    assert_eq!(
        tree.pane.preview_watched_directory(),
        root.join(SHOWN).parent().map(Path::to_path_buf)
    );
}

/// Keeps one file from being deleted until it is dropped: a program that shares
/// it with nobody has it open on Windows, its folder is read-only elsewhere.
struct Undeletable {
    #[cfg(windows)]
    _holder: fs::File,
    #[cfg(unix)]
    _locked: permissions::Locked,
}

impl Undeletable {
    fn new(file: &Path) -> Self {
        #[cfg(windows)]
        use std::os::windows::fs::OpenOptionsExt;
        Self {
            #[cfg(windows)]
            _holder: fs::OpenOptions::new()
                .read(true)
                .share_mode(0x1) // FILE_SHARE_READ
                .open(file)
                .unwrap(),
            #[cfg(unix)]
            _locked: permissions::Locked::new(file.parent().unwrap()),
        }
    }
}

/// Denies every rename of `outer/old` until it is dropped, as a program that
/// reads a file in it does on Windows; elsewhere its folder is made read-only.
struct Denied {
    #[cfg(windows)]
    _reader: fs::File,
    #[cfg(unix)]
    _locked: permissions::Locked,
}

impl Denied {
    fn renaming_old(root: &Path) -> Self {
        Self {
            #[cfg(windows)]
            _reader: fs::File::open(root.join("outer/old/inner/child.txt")).unwrap(),
            #[cfg(unix)]
            _locked: permissions::Locked::new(&root.join("outer")),
        }
    }
}

/// A tree with `outer/old/inner` expanded, under the rules of a Windows root.
fn expanded_folder(root: &Path) -> Tree {
    let mut tree = Tree::new(root);
    tree.pane.file_ops_mut().set_name_rules(NameRules::Windows);
    for folder in ["outer", "outer/old", "outer/old/inner"] {
        tree.expand(&root.join(folder));
    }
    tree
}

/// The same, with the name of `outer/old` being edited.
fn renaming_an_expanded_folder(root: &Path) -> Tree {
    let mut tree = expanded_folder(root);
    tree.select_by_keyboard(&root.join("outer/old"));
    tree.press(Key::F2);
    tree.settle();
    tree
}

#[test]
fn a_rename_on_a_windows_root_waits_for_a_reader_that_goes_away() {
    #[cfg(unix)]
    if permissions::ignores_permissions() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("outer/old/inner/child.txt", "c")], &[]);
    let mut tree = renaming_an_expanded_folder(&root);
    let denied = Denied::renaming_old(&root);
    let first = fs::rename(root.join("outer/old"), root.join("outer/probe"))
        .expect_err("the rename is denied while the reader is there");
    assert_eq!(
        first.kind(),
        std::io::ErrorKind::PermissionDenied,
        "{first:?}"
    );

    let reader = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(250));
        drop(denied);
    });
    tree.name_and_enter("renamed");
    reader.join().unwrap();

    assert!(
        root.join("outer/renamed/inner/child.txt").is_file(),
        "{}",
        tree.why_not_renamed(&root.join("outer/old"), &root.join("outer/renamed"))
    );
    assert!(tree.pane.file_ops().notice().is_none());
    tree.pump_until(|tree| tree.pane.is_dir_expanded(&root.join("outer/renamed/inner")));
}

#[test]
fn a_move_on_a_windows_root_waits_for_a_reader_that_goes_away() {
    #[cfg(unix)]
    if permissions::ignores_permissions() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("outer/old/inner/child.txt", "c"), ("target/t.txt", "t")],
        &[],
    );
    let mut tree = expanded_folder(&root);
    let denied = Denied::renaming_old(&root);

    let reader = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(250));
        drop(denied);
    });
    tree.drag(&root.join("outer/old"), DragTo::Row(root.join("target")));
    tree.pump_until(|tree| {
        tree.pane.file_ops().notice().is_some() || root.join("target/old/inner/child.txt").is_file()
    });
    reader.join().unwrap();

    assert_eq!(tree.pane.file_ops().notice(), None);
    assert!(root.join("target/old/inner/child.txt").is_file());
    assert!(!root.join("outer/old").exists());
}

/// A file that another program has open and shares with nobody for a moment,
/// as a virus scanner may.
#[cfg(windows)]
#[test]
fn a_file_that_a_program_shares_with_nobody_for_a_moment_is_renamed_and_moved() {
    use std::os::windows::fs::OpenOptionsExt;

    const ERROR_SHARING_VIOLATION: i32 = 32;
    const FILE_SHARE_READ: u32 = 0x1;

    fn held(path: &Path) -> fs::File {
        fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .unwrap()
    }
    fn release_soon(file: fs::File) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            drop(file);
        })
    }

    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a"), ("target/t.txt", "t")], &[]);
    let mut tree = Tree::new(&root);
    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::F2);
    tree.settle();
    let file = held(&root.join("a.txt"));
    let first = fs::rename(root.join("a.txt"), root.join("probe.txt"))
        .expect_err("the rename is refused while the file is held");
    assert_eq!(
        first.raw_os_error(),
        Some(ERROR_SHARING_VIOLATION),
        "{first:?}"
    );

    let holder = release_soon(file);
    tree.name_and_enter("b.txt");
    holder.join().unwrap();
    assert!(
        root.join("b.txt").is_file(),
        "{}",
        tree.why_not_renamed(&root.join("a.txt"), &root.join("b.txt"))
    );
    tree.pump_until(|tree| tree.pane.visible_row_paths().contains(&root.join("b.txt")));

    let holder = release_soon(held(&root.join("b.txt")));
    tree.drag(&root.join("b.txt"), DragTo::Row(root.join("target")));
    tree.pump_until(|tree| {
        tree.pane.file_ops().notice().is_some() || root.join("target/b.txt").is_file()
    });
    holder.join().unwrap();
    assert_eq!(tree.pane.file_ops().notice(), None);
    assert!(root.join("target/b.txt").is_file());
}

#[test]
fn a_rename_on_a_windows_root_that_stays_denied_says_so_and_changes_nothing() {
    #[cfg(unix)]
    if permissions::ignores_permissions() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("outer/old/inner/child.txt", "c")], &[]);
    let mut tree = renaming_an_expanded_folder(&root);
    let denied = Denied::renaming_old(&root);

    tree.name_and_enter("renamed");

    let notice = tree.pane.file_ops().notice().map(str::to_owned);
    assert!(
        notice.as_deref().is_some_and(
            |notice| notice.contains("renamed") && notice.contains("permission denied")
        ),
        "{notice:?}"
    );
    assert!(root.join("outer/old/inner/child.txt").is_file());
    assert!(!root.join("outer/renamed").exists());

    // Once the reader is gone, the same rename goes through.
    drop(denied);
    tree.select_by_keyboard(&root.join("outer/old"));
    tree.press(Key::F2);
    tree.settle();
    tree.name_and_enter("renamed");
    assert!(root.join("outer/renamed/inner/child.txt").is_file());
}

#[test]
fn invalid_and_taken_names_show_their_reason_inline_and_keep_the_field_open() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.right_click_empty();
    tree.choose(MenuItem::NewFile);
    tree.settle();

    tree.name_and_enter("a.txt");
    let error = tree
        .pane
        .file_ops()
        .inline()
        .expect("the field stays open")
        .error()
        .expect("with its reason")
        .to_owned();
    assert!(error.contains("already exists"), "{error}");
    let output = tree.settle();
    assert!(
        output_text(&output).contains(&error),
        "the reason is painted next to the field"
    );

    tree.name_and_enter("x/y");
    let error = tree
        .pane
        .file_ops()
        .inline()
        .unwrap()
        .error()
        .unwrap()
        .to_owned();
    assert!(error.to_lowercase().contains("separator"), "{error}");

    tree.name_and_enter("..");
    assert!(tree.pane.file_ops().inline().unwrap().error().is_some());
    assert_eq!(listing(&root), ["a.txt"], "nothing was written");

    // Typing again clears the reason; a good name then creates the file.
    tree.name_and_enter("b.txt");
    assert!(tree.pane.file_ops().inline().is_none());
    assert!(root.join("b.txt").is_file());
}

#[test]
fn windows_rules_apply_to_a_windows_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.pane.file_ops_mut().set_name_rules(NameRules::Windows);
    tree.right_click_empty();
    tree.choose(MenuItem::NewFile);
    tree.settle();
    for bad in ["CON", "a:b", "name."] {
        tree.name_and_enter(bad);
        assert!(
            tree.pane
                .file_ops()
                .inline()
                .is_some_and(|field| field.error().is_some()),
            "{bad} is refused"
        );
    }
    assert_eq!(listing(&root), ["a.txt"]);
}

#[cfg(unix)]
mod permissions {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A folder that cannot be written, restored when dropped.
    pub struct Locked(PathBuf);

    impl Locked {
        pub fn new(dir: &Path) -> Self {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o500)).unwrap();
            Self(dir.to_path_buf())
        }
    }

    impl Drop for Locked {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
        }
    }

    /// Whether this process ignores permissions (root).
    pub fn ignores_permissions() -> bool {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("probe");
        fs::create_dir(&dir).unwrap();
        let _locked = Locked::new(&dir);
        fs::write(dir.join("f"), "x").is_ok()
    }
}

#[cfg(unix)]
#[test]
fn a_failure_shows_a_dismissible_notice_naming_the_folder_and_the_reason() {
    use permissions::{ignores_permissions, Locked};
    if ignores_permissions() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("locked/keep.txt", "k"), ("ok.txt", "o")],
        &[],
    );
    let _locked = Locked::new(&root.join("locked"));
    let mut tree = Tree::new(&root);

    tree.right_click_row(&root.join("locked"));
    tree.choose(MenuItem::NewFile);
    tree.name_and_enter("new.txt");

    assert!(tree.pane.file_ops().inline().is_none(), "the field closes");
    let notice = tree.pane.file_ops().notice().expect("a notice").to_owned();
    assert!(notice.contains("locked"), "names the folder: {notice}");
    assert!(notice.contains("permission denied"), "says why: {notice}");
    let output = tree.settle();
    assert!(
        output_text(&output).contains("permission denied"),
        "it is painted in the card"
    );
    assert!(!locked_path_has(&root, "new.txt"));

    // The tree stays usable while the notice shows, and the notice dismisses.
    tree.click_row(&root.join("ok.txt"));
    assert_eq!(
        tree.pane.selected_path(),
        Some(root.join("ok.txt").as_path())
    );
    let dismiss = notice_dismiss_id(tree.scope());
    tree.click_widget(dismiss);
    assert!(tree.pane.file_ops().notice().is_none());
}

#[cfg(unix)]
fn locked_path_has(root: &Path, name: &str) -> bool {
    root.join("locked").join(name).exists()
}

#[test]
fn a_file_that_vanished_fails_the_rename_with_its_reason_and_changes_nothing_else() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("gone.txt", "g"), ("keep.txt", "k")], &[]);
    let mut tree = Tree::new(&root);
    tree.select_by_keyboard(&root.join("gone.txt"));

    tree.press(Key::F2);
    tree.settle();
    tree.pump_until(|tree| tree.has_focus(inline_field_id(tree.scope())));
    tree.key_with(Key::A, Modifiers::COMMAND);
    tree.type_text("renamed.txt");
    // The file vanishes only now, right before Enter: the watcher reports it
    // about 150 ms later, and a row that goes away takes its field with it.
    fs::remove_file(root.join("gone.txt")).unwrap();
    tree.key_with(Key::Enter, Modifiers::NONE);
    tree.idle();

    let notice = tree.pane.file_ops().notice().expect("a notice").to_owned();
    assert!(notice.contains("no longer exists"), "{notice}");
    assert_eq!(listing(&root), ["keep.txt"]);
    // The terminal-side of "usable": the tree still answers the keyboard.
    tree.select_by_keyboard(&root.join("keep.txt"));
}

// ── Delete: the confirmation variants and the flow ──────────────────────────

fn thirteen_item_folder(temp: &Path) -> PathBuf {
    let mut files: Vec<(String, &str)> = (0..11)
        .map(|index| (format!("docs/file{index:02}.txt"), "x"))
        .collect();
    files.push(("docs/open.txt".to_owned(), "open"));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, text)| (name.as_str(), *text))
        .collect();
    let root = canonical_workspace(temp, &refs, &[]);
    fs::create_dir(root.join("docs/sub")).unwrap();
    root
}

#[test]
fn delete_asks_with_the_trash_wording_the_count_and_the_unsaved_edits_warning() {
    let temp = tempfile::tempdir().unwrap();
    let root = thirteen_item_folder(temp.path());
    let mut tree = Tree::new(&root);
    tree.pane
        .file_ops_mut()
        .set_trash(folder_trash(&temp.path().join("bin")));
    tree.expand(&root.join("docs"));
    // The open document inside the folder has unsaved edits.
    tree.pane.open_preview(root.join("docs/open.txt"));
    tree.pump_until(|tree| tree.pane.editor_text().is_some() && !tree.pane.preview_loading());
    tree.settle();
    let editor = tree.pane.editor_id();
    tree.ctx.memory_mut(|memory| memory.request_focus(editor));
    tree.settle();
    tree.type_text("unsaved");
    tree.settle();
    assert!(tree.pane.has_unsaved_edits());

    tree.select_by_keyboard(&root.join("docs"));
    tree.press(Key::Delete);
    tree.pump_until(|tree| {
        tree.pane
            .file_ops()
            .dialog()
            .is_some_and(|dialog| dialog.items().is_some())
    });
    // The Trash answers on its own, before or after the count.
    tree.wait_for_stage(DeleteStage::Trash);
    let output = tree.settle();

    let dialog = tree.pane.file_ops().dialog().expect("the confirmation");
    assert_eq!(dialog.stage(), DeleteStage::Trash);
    assert!(dialog.loses_unsaved_edits());
    let text = dialog.text();
    let all = format!("{}\n{}", text.title, text.lines.join("\n"));
    assert!(all.contains("docs"), "names the folder: {all}");
    let bin = if cfg!(windows) {
        "Recycle Bin"
    } else {
        "Trash"
    };
    assert!(all.contains(bin), "says it moves to the {bin}: {all}");
    assert!(all.contains("13 items"), "states the item count: {all}");
    assert!(
        all.to_lowercase().contains("unsaved"),
        "warns about edits: {all}"
    );
    assert_eq!(text.confirm, Some("Move to Trash"));
    let painted = output_text(&output);
    assert!(
        painted.contains("Move to Trash") && painted.contains("Cancel"),
        "{painted}"
    );

    // Escape cancels and changes nothing, edits included.
    tree.press(Key::Escape);
    tree.settle();
    assert!(tree.pane.file_ops().dialog().is_none());
    assert!(root.join("docs/open.txt").is_file());
    assert!(tree.pane.has_unsaved_edits());
    assert!(
        !temp.path().join("bin").exists(),
        "nothing went to the trash"
    );
}

#[test]
fn confirming_a_trash_delete_removes_the_entry_and_closes_the_document_inside_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = thirteen_item_folder(temp.path());
    let mut tree = Tree::new(&root);
    let bin = temp.path().join("bin");
    tree.pane.file_ops_mut().set_trash(folder_trash(&bin));
    tree.expand(&root.join("docs"));
    tree.pane.open_preview(root.join("docs/open.txt"));
    tree.pump_until(|tree| tree.pane.editor_text().is_some());
    tree.settle();

    tree.right_click_row(&root.join("docs"));
    tree.choose(MenuItem::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();

    assert!(!root.join("docs").exists(), "the folder left the tree");
    assert!(
        bin.join("docs/file00.txt").is_file(),
        "with its contents, in the trash"
    );
    tree.pump_until(|tree| !tree.pane.visible_row_paths().contains(&root.join("docs")));
    tree.pump_until(|tree| {
        tree.last_action == PreviewUiAction::Close || tree.pane.preview_path().is_none()
    });
    assert!(
        tree.pane.preview_path().is_none(),
        "the document of the deleted folder closed"
    );
}

#[test]
fn a_file_row_is_deleted_by_the_keyboard_and_a_symlink_row_goes_as_the_link() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a"), ("b.txt", "b")], &[]);
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, "outside").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
    let mut tree = Tree::new(&root);
    let bin = temp.path().join("bin");
    tree.pane.file_ops_mut().set_trash(folder_trash(&bin));

    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.press(Key::Enter);
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    assert!(!root.join("a.txt").exists());
    assert!(bin.join("a.txt").is_file());

    #[cfg(unix)]
    {
        tree.select_by_keyboard(&root.join("link"));
        tree.press(Key::Delete);
        tree.wait_for_stage(DeleteStage::Trash);
        tree.press(Key::Enter);
        tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
        tree.idle();
        assert!(fs::symlink_metadata(root.join("link")).is_err());
        assert_eq!(
            fs::read_to_string(&outside).unwrap(),
            "outside",
            "the target stays"
        );
    }
}

#[test]
fn cmd_backspace_starts_a_delete_like_the_delete_key() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.select_by_keyboard(&root.join("a.txt"));
    let mac_cmd = Modifiers {
        mac_cmd: true,
        command: true,
        ..Modifiers::NONE
    };
    tree.key_with(Key::Backspace, mac_cmd);
    tree.settle();
    assert!(
        tree.pane.file_ops().dialog().is_some(),
        "Cmd+Backspace starts a delete"
    );
    tree.press(Key::Escape);
    tree.settle();
    assert!(tree.pane.file_ops().dialog().is_none());

    // A bare Backspace is not a delete.
    tree.press(Key::Backspace);
    tree.settle();
    assert!(tree.pane.file_ops().dialog().is_none());
}

#[test]
fn a_permanent_delete_without_git_says_it_is_permanent_and_never_mentions_the_trash() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("untracked.txt", "u")], &[]);
    let mut tree = Tree::new(&root);
    tree.pane.file_ops_mut().set_trash(unavailable_trash());

    tree.select_by_keyboard(&root.join("untracked.txt"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.press(Key::Enter); // Move to Trash: the trash is found unavailable
    tree.wait_for_stage(DeleteStage::Permanent);

    assert!(root.join("untracked.txt").is_file(), "nothing was removed");
    let dialog = tree.pane.file_ops().dialog().unwrap();
    let text = dialog.text();
    let all = format!("{}\n{}", text.title, text.lines.join("\n")).to_lowercase();
    assert!(all.contains("untracked.txt"));
    assert!(all.contains("permanently"), "{all}");
    assert!(all.contains("cannot be undone"), "{all}");
    assert!(!all.contains("trash") && !all.contains("recycle"), "{all}");
    assert_eq!(text.confirm, Some("Delete Permanently"));
    let painted = output_text(&tree.render());
    assert!(
        painted.contains("Delete Permanently") && painted.contains("Cancel"),
        "{painted}"
    );

    // Cancelling leaves the entry and its contents unchanged.
    tree.press(Key::Escape);
    tree.settle();
    assert!(tree.pane.file_ops().dialog().is_none());
    assert_eq!(fs::read_to_string(root.join("untracked.txt")).unwrap(), "u");

    // The permanent confirmation removes it, and only that.
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.press(Key::Enter);
    tree.wait_for_stage(DeleteStage::Permanent);
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    assert!(!root.join("untracked.txt").exists());
}

#[test]
fn a_recoverable_permanent_delete_needs_only_the_ordinary_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let root = thirteen_item_folder(temp.path());
    let mut tree = Tree::new(&root);
    tree.pane.file_ops_mut().set_trash(unavailable_trash());
    tree.pane
        .file_ops_mut()
        .set_recoverability_probe(Arc::new(|_| Recoverability::Recoverable));
    tree.expand(&root.join("docs"));
    tree.pane.open_preview(root.join("docs/open.txt"));
    tree.pump_until(|tree| tree.pane.editor_text().is_some());
    tree.settle();
    let editor = tree.pane.editor_id();
    tree.ctx.memory_mut(|memory| memory.request_focus(editor));
    tree.settle();
    tree.type_text("unsaved");
    tree.settle();

    tree.select_by_keyboard(&root.join("docs"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.press(Key::Enter);
    tree.wait_for_stage(DeleteStage::Ordinary);

    let dialog = tree.pane.file_ops().dialog().unwrap();
    let text = dialog.text();
    let all = format!("{}\n{}", text.title, text.lines.join("\n")).to_lowercase();
    assert!(all.contains("docs"));
    assert!(
        !all.contains("trash") && !all.contains("permanent") && !all.contains("recycle"),
        "{all}"
    );
    assert!(all.contains("unsaved"), "{all}");
    assert_eq!(text.confirm, Some("Delete"));
    assert_eq!(
        root.join("docs").read_dir().unwrap().count(),
        13,
        "nothing removed yet"
    );

    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    assert!(!root.join("docs").exists(), "the whole folder was removed");
}

#[test]
fn no_delete_action_is_offered_while_the_determination_runs() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.pane.file_ops_mut().set_trash(unavailable_trash());
    // The determination waits until the test lets it finish.
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    tree.pane
        .file_ops_mut()
        .set_recoverability_probe(Arc::new(move |_| {
            let _ = gate.lock().unwrap().recv();
            Recoverability::Recoverable
        }));

    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.press(Key::Enter);
    tree.wait_for_stage(DeleteStage::Determining);

    let dialog = tree.pane.file_ops().dialog().unwrap();
    assert_eq!(
        dialog.text().confirm,
        None,
        "no delete action while it runs"
    );
    let output = tree.settle();
    assert!(tree
        .widget(dialog_action_id(tree.scope(), "confirm"))
        .is_none());
    assert!(
        tree.widget(dialog_action_id(tree.scope(), "cancel"))
            .is_some(),
        "Cancel stays"
    );
    assert!(!output_text(&output).contains("Delete Permanently"));
    assert!(root.join("a.txt").is_file());

    release.send(()).unwrap();
    tree.wait_for_stage(DeleteStage::Ordinary);
    assert_eq!(
        tree.pane.file_ops().dialog().unwrap().text().confirm,
        Some("Delete")
    );
    tree.press(Key::Escape);
    tree.settle();
    assert!(
        root.join("a.txt").is_file(),
        "Escape cancels with nothing changed"
    );
}

#[test]
fn the_determination_is_repeated_after_the_confirmation_and_a_change_shows_the_permanent_confirmation(
) {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.pane.file_ops_mut().set_trash(unavailable_trash());
    let recoverable = Arc::new(AtomicBool::new(true));
    let probe = Arc::clone(&recoverable);
    tree.pane
        .file_ops_mut()
        .set_recoverability_probe(Arc::new(move |_| {
            if probe.load(Ordering::SeqCst) {
                Recoverability::Recoverable
            } else {
                Recoverability::NotRecoverable
            }
        }));

    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.press(Key::Enter);
    tree.wait_for_stage(DeleteStage::Ordinary);

    // The file is modified outside Made while the confirmation is open.
    fs::write(root.join("a.txt"), "changed").unwrap();
    recoverable.store(false, Ordering::SeqCst);
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.wait_for_stage(DeleteStage::Permanent);

    assert_eq!(
        fs::read_to_string(root.join("a.txt")).unwrap(),
        "changed",
        "nothing was removed"
    );
    let text = tree.pane.file_ops().dialog().unwrap().text();
    assert!(text.lines.join(" ").contains("cannot be undone"));
    assert_eq!(text.confirm, Some("Delete Permanently"));

    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    assert!(
        !root.join("a.txt").exists(),
        "removed only after the second confirmation"
    );
}

#[cfg(unix)]
#[test]
fn a_permanent_delete_that_fails_partway_says_part_of_the_entry_remains() {
    use permissions::{ignores_permissions, Locked};
    if ignores_permissions() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[
            ("folder/a.txt", "a"),
            ("folder/locked/stuck.txt", "s"),
            ("folder/free/b.txt", "b"),
        ],
        &[],
    );
    let _locked = Locked::new(&root.join("folder/locked"));
    let mut tree = Tree::new(&root);
    tree.pane.file_ops_mut().set_trash(unavailable_trash());

    tree.select_by_keyboard(&root.join("folder"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.press(Key::Enter);
    tree.wait_for_stage(DeleteStage::Permanent);
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();

    let notice = tree.pane.file_ops().notice().expect("a notice").to_owned();
    assert!(notice.contains("remains"), "{notice}");
    assert!(notice.contains("folder"), "{notice}");
    assert!(!root.join("folder/a.txt").exists(), "what could go is gone");
    assert!(!root.join("folder/free").exists());
    assert!(
        root.join("folder/locked/stuck.txt").is_file(),
        "the rest remains"
    );
    tree.pump_until(|tree| tree.pane.visible_row_paths().contains(&root.join("folder")));
}

// ── Delete against the real operating-system trash ──────────────────────────

#[cfg(target_os = "macos")]
mod real_trash_macos {
    use super::*;
    use std::process::Command;

    /// A disk image mounted at a temporary mount point, detached on drop. Its
    /// `.Trashes` is the trash NSFileManager uses for items on it, so the
    /// user's own Trash is never touched.
    struct Volume {
        mount_point: PathBuf,
    }

    impl Volume {
        fn attach(base: &Path) -> Option<Self> {
            let mount_point = base.join("volume");
            let mut last_error = String::new();
            for attempt in 0..5 {
                let image = base.join(format!("volume-{attempt}.dmg"));
                let created = run(Command::new("hdiutil")
                    .args(["create", "-size", "8m", "-fs", "APFS"])
                    .args(["-volname", "madetrash"])
                    .arg(&image));
                if let Err(error) = created {
                    last_error = error;
                    std::thread::sleep(Duration::from_millis(300));
                    continue;
                }
                fs::create_dir_all(&mount_point).ok()?;
                match run(Command::new("hdiutil")
                    .args(["attach", "-nobrowse", "-mountpoint"])
                    .arg(&mount_point)
                    .arg(&image))
                {
                    Ok(()) => return Some(Self { mount_point }),
                    Err(error) => last_error = error,
                }
            }
            eprintln!("hdiutil failed: {last_error}");
            None
        }

        /// Whether the volume's trash, `.Trashes/<uid>`, holds an entry whose
        /// name starts with `name`.
        fn trash_holds(&self, name: &str) -> bool {
            let uid = Command::new("id")
                .arg("-u")
                .output()
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
                .unwrap_or_default();
            fs::read_dir(self.mount_point.join(".Trashes").join(uid))
                .map(|entries| {
                    entries
                        .flatten()
                        .any(|entry| entry.file_name().to_string_lossy().starts_with(name))
                })
                .unwrap_or(false)
        }
    }

    impl Drop for Volume {
        fn drop(&mut self) {
            let _ = Command::new("hdiutil")
                .args(["detach", "-force"])
                .arg(&self.mount_point)
                .output();
        }
    }

    fn run(command: &mut Command) -> Result<(), String> {
        let output = command.output().map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    }

    #[test]
    fn a_file_and_a_folder_go_to_the_volumes_trash_and_the_users_trash_is_never_touched() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let Some(volume) = Volume::attach(&base) else {
            eprintln!("skipped: cannot attach a disk image on this host");
            return;
        };
        let root = volume.mount_point.canonicalize().unwrap().join("work");
        fs::create_dir_all(root.join("folder/nested")).unwrap();
        fs::write(root.join("made-ui-file.txt"), "file content").unwrap();
        fs::write(root.join("folder/nested/inner.txt"), "inner").unwrap();
        let mut tree = Tree::new(&root);

        for (name, trashed) in [("made-ui-file.txt", "made-ui-file"), ("folder", "folder")] {
            // Safety first: the item moves only when the platform says its
            // trash is the image's own, never the user's.
            let resolved = made_platform::trash::trash_dir_for(&root.join(name));
            if !resolved.is_some_and(|dir| dir.starts_with(&volume.mount_point)) {
                eprintln!("skipped: the trash for {name} is not inside the disk image");
                return;
            }
            tree.select_by_keyboard(&root.join(name));
            tree.press(Key::Delete);
            tree.wait_for_stage(DeleteStage::Trash);
            tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
            tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
            tree.idle();
            assert!(!root.join(name).exists(), "{name} left the tree");
            if !volume.trash_holds(trashed) {
                let listing = Command::new("find")
                    .arg(&volume.mount_point)
                    .args(["-maxdepth", "4"])
                    .output()
                    .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
                    .unwrap_or_default();
                panic!("{name} is not in the volume's trash:\n{listing}");
            }
            tree.pump_until(|tree| !tree.pane.visible_row_paths().contains(&root.join(name)));
        }
    }
}

#[cfg(target_os = "linux")]
mod real_trash_linux {
    use super::*;

    const CHILD: &str = "MADE_REAL_TRASH_CHILD";

    /// The freedesktop.org data home is set for a child process only, so no
    /// other test thread ever sees a changed environment: this test re-runs
    /// itself with `XDG_DATA_HOME` pointing at a temporary directory.
    #[test]
    fn a_file_goes_to_the_test_scoped_home_trash() {
        use crate::bounded_child::BoundedOutput as _;

        let name = "real_trash_linux::a_file_goes_to_the_test_scoped_home_trash";
        if std::env::var_os(CHILD).is_none() {
            let temp = tempfile::tempdir().unwrap();
            let data_home = temp.path().join("data");
            fs::create_dir_all(&data_home).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture"])
                .env(CHILD, temp.path())
                .env("XDG_DATA_HOME", &data_home)
                .bounded_output(None);
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let base = PathBuf::from(std::env::var_os(CHILD).unwrap());
        let data_home = base.join("data");
        let root = canonical_workspace(&base, &[("made-ui-file.txt", "file content")], &[]);
        let file = root.join("made-ui-file.txt");
        // Safety first: move only when the trash is the test-scoped one.
        if !made_platform::trash::trash_dir_for(&file)
            .is_some_and(|dir| dir.starts_with(&data_home))
        {
            eprintln!("skipped: the trash for the file is not the test-scoped one");
            return;
        }
        let mut tree = Tree::new(&root);

        tree.select_by_keyboard(&file);
        tree.press(Key::Delete);
        tree.wait_for_stage(DeleteStage::Trash);
        tree.press(Key::Enter);
        tree.pump_until(|tree| {
            tree.pane.file_ops().dialog().is_none()
                || tree.dialog_stage() == Some(DeleteStage::Permanent)
        });
        if tree.dialog_stage().is_none() {
            assert!(data_home.join("Trash/files/made-ui-file.txt").is_file());
            assert!(!file.exists());
        } else {
            // The trash turned out unusable: nothing was removed.
            assert!(file.is_file());
        }
    }
}

// ── Open document follows rename, move and delete ───────────────────────────

fn open_dirty(tree: &mut Tree, path: &Path, typed: &str) {
    tree.pane.open_preview(path.to_path_buf());
    tree.pump_until(|tree| tree.pane.editor_text().is_some() && !tree.pane.preview_loading());
    tree.settle();
    let editor = tree.pane.editor_id();
    tree.ctx.memory_mut(|memory| memory.request_focus(editor));
    tree.settle();
    tree.type_text(typed);
    tree.settle();
    assert!(tree.pane.has_unsaved_edits());
}

#[test]
fn renaming_a_file_and_then_moving_its_folder_keeps_the_edits_and_saves_at_the_new_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("docs/draft.txt", "draft"), ("elsewhere/keep.txt", "k")],
        &[],
    );
    let mut tree = Tree::new(&root);
    tree.expand(&root.join("docs"));
    open_dirty(&mut tree, &root.join("docs/draft.txt"), "!");

    // Rename the open file.
    tree.select_by_keyboard(&root.join("docs/draft.txt"));
    tree.press(Key::F2);
    tree.settle();
    tree.name_and_enter("final.txt");
    assert!(root.join("docs/final.txt").is_file());
    assert_eq!(
        tree.pane.unsaved_document_path(),
        Some(root.join("docs/final.txt").as_path())
    );
    assert!(tree.pane.has_unsaved_edits(), "the edits are kept");

    // Move its folder into another folder by dragging.
    tree.drag(&root.join("docs"), DragTo::Row(root.join("elsewhere")));
    tree.pump_until(|_| root.join("elsewhere/docs/final.txt").is_file());
    tree.idle();
    assert_eq!(
        tree.pane.unsaved_document_path(),
        Some(root.join("elsewhere/docs/final.txt").as_path())
    );
    assert!(tree.pane.has_unsaved_edits());

    // A later save writes the file at its current path.
    tree.ctx
        .memory_mut(|memory| memory.request_focus(tree.pane.editor_id()));
    tree.settle();
    tree.key_with(Key::S, Modifiers::COMMAND);
    tree.pump_until(|tree| !tree.pane.save_in_flight() && !tree.pane.has_unsaved_edits());
    assert!(fs::read_to_string(root.join("elsewhere/docs/final.txt"))
        .unwrap()
        .contains('!'));
    assert!(
        !root.join("docs").exists(),
        "nothing was written at the old path"
    );
}

/// A PNG of one color.
fn png(side: u32) -> Vec<u8> {
    let mut pixmap = resvg::tiny_skia::Pixmap::new(side, side).unwrap();
    pixmap.fill(resvg::tiny_skia::Color::BLACK);
    pixmap.encode_png().unwrap()
}

#[test]
fn the_images_and_links_of_a_moved_document_are_those_of_its_new_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[
            (
                "docs/guide.md",
                "![logo](img/logo.png)\n\n[next](next.md)\n",
            ),
            ("docs/next.md", "docs"),
            ("guides/next.md", "guides"),
            ("empty/keep.txt", "k"),
        ],
        &[],
    );
    for (folder, side) in [("docs", 10), ("guides", 20)] {
        fs::create_dir_all(root.join(folder).join("img")).unwrap();
        fs::write(root.join(folder).join("img/logo.png"), png(side)).unwrap();
    }
    let mut tree = Tree::new(&root);
    tree.expand(&root.join("docs"));
    tree.pane.open_preview(root.join("docs/guide.md"));
    let shown = |tree: &Tree| -> Option<Vec<f32>> {
        let view = tree.pane.rendered_view()?;
        let images = view.images()?;
        (!images.is_loading() && view.document().is_some()).then(|| {
            view.painted_images()
                .iter()
                .filter(|image| matches!(image.look, made_app::rendered_view::ImageLook::Shown(_)))
                .map(|image| image.rect.width())
                .collect()
        })
    };
    tree.pump_until(|tree| shown(tree) == Some(vec![10.0]));

    // Moved to a folder with another logo.
    tree.drag(
        &root.join("docs/guide.md"),
        DragTo::Row(root.join("guides")),
    );
    tree.pump_until(|tree| {
        root.join("guides/guide.md").is_file() && shown(tree) == Some(vec![20.0])
    });

    // Its parent folder renamed, with the logo in it: still shown.
    tree.idle();
    tree.select_by_keyboard(&root.join("guides"));
    tree.press(Key::F2);
    tree.settle();
    tree.name_and_enter("manual");
    tree.pump_until(|tree| {
        root.join("manual/guide.md").is_file() && shown(tree) == Some(vec![20.0])
    });
    // A link is one of the new folder.
    let link = tree
        .pane
        .rendered_view()
        .unwrap()
        .hits()
        .iter()
        .find(|hit| &*hit.raw == "next.md")
        .expect("the link")
        .rect
        .center();
    tree.click_at(link, egui::PointerButton::Primary);
    tree.pump_until(|tree| tree.pane.preview_path() == Some(root.join("manual/next.md").as_path()));

    // And moved where there is no logo: the alternative text.
    tree.pane.open_preview(root.join("manual/guide.md"));
    tree.pump_until(|tree| shown(tree) == Some(vec![20.0]));
    tree.expand(&root.join("manual"));
    tree.drag(
        &root.join("manual/guide.md"),
        DragTo::Row(root.join("empty")),
    );
    tree.pump_until(|tree| {
        root.join("empty/guide.md").is_file() && shown(tree) == Some(Vec::new())
    });
    let images = tree.pane.rendered_view().unwrap().images().unwrap();
    assert_eq!(
        images.failures(),
        [made_app::rendered_images::ImageFailure::Missing]
    );
}

#[test]
fn a_created_file_opens_through_the_unsaved_edits_prompt() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("open.txt", "open")], &[]);
    let mut tree = Tree::new(&root);
    open_dirty(&mut tree, &root.join("open.txt"), "!");

    tree.right_click_empty();
    tree.choose(MenuItem::NewFile);
    tree.name_and_enter("fresh.txt");

    assert!(root.join("fresh.txt").is_file(), "the file is created");
    let prompt = tree
        .pane
        .prompt_view()
        .expect("replacing the document asks first");
    assert_eq!(
        prompt.intent,
        made_app::unsaved::Intent::OpenFile(root.join("fresh.txt"))
    );
    assert!(tree.pane.has_unsaved_edits(), "the edits are still there");
    assert_eq!(
        tree.pane.selected_path(),
        Some(root.join("fresh.txt").as_path())
    );

    // Cancel keeps the document and its edits; the new file stays selected.
    tree.pane.answer_prompt(made_app::unsaved::Choice::Cancel);
    tree.settle();
    assert!(tree.pane.has_unsaved_edits());
    assert_eq!(
        tree.pane.unsaved_document_path(),
        Some(root.join("open.txt").as_path())
    );
}

// ── Drag and drop ───────────────────────────────────────────────────────────

enum DragTo {
    Row(PathBuf),
    Empty,
    Outside,
}

impl Tree {
    /// Drag the row `from` to `to` with the pointer, in steps, and release.
    fn drag(&mut self, from: &Path, to: DragTo) {
        self.begin_drag(from);
        self.hover_target(&to);
        self.button(egui::PointerButton::Primary, false);
        self.settle();
    }

    /// Press on the row and move beyond the drag threshold.
    fn begin_drag(&mut self, from: &Path) {
        self.begin_drag_with(from, egui::PointerButton::Primary);
    }

    fn begin_drag_with(&mut self, from: &Path, button: egui::PointerButton) {
        let start = self.row_rect(from).center();
        self.move_to(start);
        self.button(button, true);
        for step in 1..=3 {
            self.move_to(start + egui::vec2(step as f32 * 6.0, 0.0));
        }
    }

    fn hover_target(&mut self, to: &DragTo) {
        let target = match to {
            DragTo::Row(path) => self.row_rect(path).center(),
            DragTo::Empty => self.empty_area(),
            DragTo::Outside => egui::pos2(100.0, 300.0),
        };
        let from = self.pointer;
        for step in 1..=6 {
            let at = from + (target - from) * (step as f32 / 6.0);
            self.move_to(at);
        }
        self.render();
        self.render();
    }
}

#[test]
fn a_file_dragged_onto_a_folder_moves_into_it_and_stays_selected() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a"), ("target/t.txt", "t")], &[]);
    let mut tree = Tree::new(&root);

    tree.drag(&root.join("a.txt"), DragTo::Row(root.join("target")));
    tree.pump_until(|_| root.join("target/a.txt").is_file());
    tree.idle();

    assert!(!root.join("a.txt").exists());
    assert_eq!(
        tree.pane.selected_path(),
        Some(root.join("target/a.txt").as_path())
    );
}

#[test]
fn a_folder_dropped_on_a_file_row_moves_into_that_files_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("mover/m.txt", "m"), ("target/inside.txt", "i")],
        &[],
    );
    let mut tree = Tree::new(&root);
    tree.expand(&root.join("target"));

    tree.drag(
        &root.join("mover"),
        DragTo::Row(root.join("target/inside.txt")),
    );
    tree.pump_until(|_| root.join("target/mover/m.txt").is_file());
    tree.idle();

    assert!(!root.join("mover").exists());
    assert_eq!(
        tree.pane.selected_path(),
        Some(root.join("target/mover").as_path())
    );
}

#[test]
fn an_entry_dropped_on_the_empty_area_moves_to_the_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("dir/deep.txt", "d")], &[]);
    let mut tree = Tree::new(&root);
    tree.expand(&root.join("dir"));

    tree.drag(&root.join("dir/deep.txt"), DragTo::Empty);
    tree.pump_until(|_| root.join("deep.txt").is_file());
    tree.idle();

    assert!(!root.join("dir/deep.txt").exists());
    assert_eq!(
        tree.pane.selected_path(),
        Some(root.join("deep.txt").as_path())
    );
}

#[test]
fn a_moved_folder_keeps_its_expansion() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("mover/sub/s.txt", "s"), ("target/t.txt", "t")],
        &[],
    );
    let mut tree = Tree::new(&root);
    tree.expand(&root.join("mover"));
    tree.expand(&root.join("mover/sub"));

    tree.drag(&root.join("mover"), DragTo::Row(root.join("target")));
    tree.pump_until(|_| root.join("target/mover/sub/s.txt").is_file());
    tree.idle();
    tree.pump_until(|tree| tree.pane.is_dir_expanded(&root.join("target/mover/sub")));
    assert!(tree.pane.is_dir_expanded(&root.join("target/mover")));
}

#[test]
fn drops_onto_the_entry_itself_or_a_descendant_are_refused_with_a_message() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a/b/leaf.txt", "l")], &[]);
    let mut tree = Tree::new(&root);
    tree.expand(&root.join("a"));
    let before = listing(&root.join("a"));

    // `a` onto itself: nothing happens and nothing is said, as when a click
    // slips into a drag.
    tree.drag(&root.join("a"), DragTo::Row(root.join("a")));
    tree.idle();
    assert!(tree.pane.file_ops().notice().is_none());
    assert!(root.join("a/b/leaf.txt").is_file());

    // `a` onto its own subfolder: refused with its reason.
    tree.drag(&root.join("a"), DragTo::Row(root.join("a/b")));
    tree.idle();
    let notice = tree
        .pane
        .file_ops()
        .notice()
        .expect("a refusal message")
        .to_owned();
    assert!(
        notice.contains("itself or one of its subfolders"),
        "{notice}"
    );
    tree.click_widget(notice_dismiss_id(tree.scope()));
    assert_eq!(listing(&root.join("a")), before);
    assert_eq!(listing(&root), ["a"]);

    // `a/b` onto `a`: its folder already, so nothing changes and nothing is said.
    tree.drag(&root.join("a/b"), DragTo::Row(root.join("a")));
    tree.idle();
    assert!(tree.pane.file_ops().notice().is_none());
    assert!(root.join("a/b/leaf.txt").is_file());
}

#[test]
fn a_drop_onto_a_taken_name_is_refused_with_its_reason() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("Readme.md", "top"), ("docs/Readme.md", "inner")],
        &[],
    );
    let mut tree = Tree::new(&root);

    tree.drag(&root.join("Readme.md"), DragTo::Row(root.join("docs")));
    tree.pump_until(|tree| tree.pane.file_ops().notice().is_some());
    let notice = tree.pane.file_ops().notice().unwrap().to_owned();
    assert!(notice.contains("already exists"), "{notice}");
    assert_eq!(fs::read_to_string(root.join("Readme.md")).unwrap(), "top");
    assert_eq!(
        fs::read_to_string(root.join("docs/Readme.md")).unwrap(),
        "inner"
    );
}

#[test]
fn drop_verdicts_follow_the_row_under_the_pointer() {
    let root = Path::new("/w");
    let a = Path::new("/w/a");
    // A folder row targets itself; a file row targets its folder; the empty
    // area targets the root.
    assert_eq!(
        drop_verdict(
            Path::new("/w/f.txt"),
            Some((Path::new("/w/dir"), EntryKind::Directory)),
            root
        ),
        DropVerdict::Target(PathBuf::from("/w/dir"))
    );
    assert_eq!(
        drop_verdict(
            Path::new("/w/f.txt"),
            Some((Path::new("/w/dir/x.txt"), EntryKind::File)),
            root
        ),
        DropVerdict::Target(PathBuf::from("/w/dir"))
    );
    assert_eq!(
        drop_verdict(Path::new("/w/dir/f.txt"), None, root),
        DropVerdict::Target(PathBuf::from("/w"))
    );
    // Onto itself: refused without a word. A descendant, or a row inside the
    // dragged folder: refused with a message.
    assert_eq!(
        drop_verdict(a, Some((a, EntryKind::Directory)), root),
        DropVerdict::OntoItself
    );
    assert_eq!(
        drop_verdict(a, Some((Path::new("/w/a/b"), EntryKind::Directory)), root),
        DropVerdict::NotAllowed
    );
    assert_eq!(
        drop_verdict(a, Some((Path::new("/w/a/b/x.txt"), EntryKind::File)), root),
        DropVerdict::NotAllowed
    );
    assert_eq!(
        drop_verdict(
            Path::new("/w/f.txt"),
            Some((Path::new("/w/f.txt"), EntryKind::File)),
            root
        ),
        DropVerdict::OntoItself,
        "a file onto its own row"
    );
    // The folder it is already in: nothing happens.
    assert_eq!(
        drop_verdict(Path::new("/w/a/b"), Some((a, EntryKind::Directory)), root),
        DropVerdict::NoOp
    );
    assert_eq!(
        drop_verdict(
            Path::new("/w/f.txt"),
            Some((Path::new("/w/g.txt"), EntryKind::File)),
            root
        ),
        DropVerdict::NoOp,
        "a sibling file row is the same folder"
    );
    assert_eq!(
        drop_verdict(Path::new("/w/f.txt"), None, root),
        DropVerdict::NoOp
    );
}

#[test]
fn a_small_pointer_movement_is_a_click_not_a_drag() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a"), ("dir/b.txt", "b")], &[]);
    let mut tree = Tree::new(&root);
    let start = tree.row_rect(&root.join("a.txt")).center();
    tree.move_to(start);
    tree.button(egui::PointerButton::Primary, true);
    tree.move_to(start + egui::vec2(2.0, 0.0));
    assert!(tree.pane.file_ops().drag().is_none(), "below the threshold");
    tree.button(egui::PointerButton::Primary, false);
    tree.settle();
    assert!(tree.pane.file_ops().drag().is_none());

    tree.begin_drag(&root.join("a.txt"));
    assert!(
        tree.pane.file_ops().drag().is_some(),
        "beyond the threshold"
    );
    tree.press(Key::Escape);
    tree.button(egui::PointerButton::Primary, false);
    tree.idle();
}

#[test]
fn the_drag_shows_its_name_the_target_fill_and_the_not_allowed_cue() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("moving.txt", "m"), ("target/t.txt", "t")],
        &[],
    );
    let mut tree = Tree::new(&root);

    tree.begin_drag(&root.join("moving.txt"));
    // Over a folder row: that row takes the row fill, icons untinted, and the
    // dragged name follows the pointer.
    tree.hover_target(&DragTo::Row(root.join("target")));
    let output = tree.render();
    let drag = tree.pane.file_ops().drag().expect("a drag");
    assert_eq!(
        drag.verdict(),
        Some(&DropVerdict::Target(root.join("target")))
    );
    let target_rect = tree.row_rect(&root.join("target"));
    assert!(
        filled_rects(&output, theme::BG_SELECTED)
            .iter()
            .any(|rect| rect.center().y == target_rect.center().y),
        "the folder row shows the selection fill"
    );
    let pointer = tree.pointer;
    let names = text_positions(&output, "moving.txt");
    assert!(
        names.iter().any(|at| (*at - pointer).length() < 60.0),
        "the dragged name {names:?} is near the pointer {pointer:?}"
    );
    assert_ne!(tree.cursor, egui::CursorIcon::NotAllowed);

    // Over its own row: no target and the not-allowed cue.
    tree.hover_target(&DragTo::Row(root.join("moving.txt")));
    tree.render();
    let drag = tree.pane.file_ops().drag().unwrap();
    assert_eq!(drag.verdict(), Some(&DropVerdict::OntoItself));
    assert_eq!(tree.cursor, egui::CursorIcon::NotAllowed);

    // Over the empty area: the whole tree is the target.
    tree.hover_target(&DragTo::Empty);
    assert_eq!(
        tree.pane.file_ops().drag().unwrap().verdict(),
        Some(&DropVerdict::NoOp),
        "the root already holds the file"
    );

    tree.press(Key::Escape);
    tree.button(egui::PointerButton::Primary, false);
    tree.idle();
    assert!(root.join("moving.txt").is_file());
}

#[test]
fn escape_and_a_release_outside_the_tree_cancel_a_drag() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("mover/m.txt", "m"), ("target/t.txt", "t")],
        &[],
    );
    let mut tree = Tree::new(&root);

    // Escape while over a valid target.
    tree.begin_drag(&root.join("mover"));
    tree.hover_target(&DragTo::Row(root.join("target")));
    assert!(tree.pane.file_ops().drag().unwrap().verdict().is_some());
    tree.press(Key::Escape);
    tree.render();
    assert!(tree
        .pane
        .file_ops()
        .drag()
        .is_none_or(|drag| drag.is_cancelled()));
    tree.button(egui::PointerButton::Primary, false);
    tree.idle();
    assert!(root.join("mover/m.txt").is_file(), "nothing moved");
    assert!(tree.pane.file_ops().drag().is_none());

    // Released outside the tree.
    tree.begin_drag(&root.join("mover"));
    tree.hover_target(&DragTo::Row(root.join("target")));
    tree.hover_target(&DragTo::Outside);
    assert!(tree.pane.file_ops().drag().unwrap().verdict().is_none());
    tree.button(egui::PointerButton::Primary, false);
    tree.idle();
    assert!(root.join("mover/m.txt").is_file());
    assert!(!root.join("target/mover").exists());
    assert!(
        tree.pane.file_ops().notice().is_none(),
        "a cancel says nothing"
    );
}

#[test]
fn holding_the_pointer_near_the_bottom_edge_scrolls_a_long_tree() {
    let temp = tempfile::tempdir().unwrap();
    let files: Vec<(String, &str)> = (0..80)
        .map(|index| (format!("f{index:03}.txt"), "x"))
        .collect();
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, text)| (name.as_str(), *text))
        .collect();
    let root = canonical_workspace(temp.path(), &refs, &[]);
    let mut tree = Tree::sized(&root, 420.0);

    tree.begin_drag(&root.join("f000.txt"));
    let bottom = egui::pos2(PREVIEW_RIGHT + 150.0, 420.0 - 10.0);
    tree.move_to(bottom);
    let before = tree.pane.file_ops().scroll_offset();
    for _ in 0..30 {
        tree.move_to(bottom);
    }
    let after = tree.pane.file_ops().scroll_offset();
    assert!(
        after > before + 40.0,
        "the tree scrolled: {before} -> {after}"
    );

    tree.press(Key::Escape);
    tree.button(egui::PointerButton::Primary, false);
    tree.idle();
}

// ── Symlinks ────────────────────────────────────────────────────────────────

#[cfg(unix)]
#[test]
fn rename_and_delete_act_on_a_symlink_row_as_the_link_and_leave_the_target_alone() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("plain.txt", "p")], &[]);
    let outside = temp.path().canonicalize().unwrap().join("outside");
    fs::create_dir_all(outside.join("inner")).unwrap();
    fs::write(outside.join("secret.txt"), "secret").unwrap();
    fs::write(outside.join("inner/deep.txt"), "deep").unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("file-link")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("dir-link")).unwrap();
    let mut tree = Tree::new(&root);
    let bin = temp.path().join("bin");
    tree.pane.file_ops_mut().set_trash(folder_trash(&bin));

    // Rename the file link, by keyboard: only the link is renamed.
    tree.select_by_keyboard(&root.join("file-link"));
    tree.press(Key::F2);
    tree.settle();
    tree.name_and_enter("renamed-link");
    assert!(fs::symlink_metadata(root.join("renamed-link")).is_ok());
    assert!(fs::symlink_metadata(root.join("file-link")).is_err());
    assert_eq!(
        fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "secret"
    );
    assert_eq!(
        tree.pane.selected_path(),
        Some(root.join("renamed-link").as_path()),
        "the renamed link stays selected at its new path"
    );

    // Delete the folder link from its context menu: the link goes, its
    // target folder and everything in it stay.
    tree.right_click_row(&root.join("dir-link"));
    tree.choose(MenuItem::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    assert!(fs::symlink_metadata(root.join("dir-link")).is_err());
    assert!(
        fs::symlink_metadata(bin.join("dir-link")).is_ok(),
        "the link itself was trashed"
    );
    assert_eq!(
        fs::read_to_string(outside.join("inner/deep.txt")).unwrap(),
        "deep"
    );

    // A permanent delete of the remaining link removes the link only too.
    tree.pane.file_ops_mut().set_trash(unavailable_trash());
    tree.select_by_keyboard(&root.join("renamed-link"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.press(Key::Enter);
    tree.wait_for_stage(DeleteStage::Permanent);
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    assert!(fs::symlink_metadata(root.join("renamed-link")).is_err());
    assert_eq!(
        fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "secret"
    );
}

// ── Other surfaces and the root ─────────────────────────────────────────────

#[test]
fn the_git_view_offers_no_file_operation() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.pane.apply_git_chrome(ExplorerGitChrome {
        header: GitHeader {
            show_icon: true,
            branch: Some("main".to_owned()),
            ..GitHeader::default()
        },
        status: None,
        failed: false,
        loading: false,
        serial: 0,
    });
    tree.settle();
    tree.click_widget(tree.scope().with("source-control"));
    tree.settle();
    assert!(tree.pane.source_control_open(), "the git view is showing");

    // A secondary click anywhere in the body, and the keys.
    tree.click_at(tree.empty_area(), egui::PointerButton::Secondary);
    assert!(tree.pane.file_ops().menu().is_none());
    tree.focus_tree();
    for (key, modifiers) in [
        (Key::F2, Modifiers::NONE),
        (Key::Delete, Modifiers::NONE),
        (Key::F10, Modifiers::SHIFT),
        (Key::Menu, Modifiers::NONE),
    ] {
        tree.key_with(key, modifiers);
    }
    tree.settle();
    let file_ops = tree.pane.file_ops();
    assert!(
        file_ops.menu().is_none() && file_ops.inline().is_none() && file_ops.dialog().is_none()
    );
    assert_eq!(listing(&root), ["a.txt"]);
}

#[test]
fn the_root_is_never_offered_rename_or_delete() {
    // The root is no row, and the empty area's menu has only the creates.
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    assert!(!tree.pane.visible_row_paths().contains(&root));
    tree.right_click_empty();
    let menu = tree.pane.file_ops().menu().unwrap();
    assert!(!menu.items().contains(&MenuItem::Rename) && !menu.items().contains(&MenuItem::Delete));
    tree.press(Key::Escape);
}

#[test]
fn a_result_for_a_previous_root_is_not_applied() {
    use made_app::explorer_file_ops::{ExplorerFileOps, OpsEnv};
    use made_explorer::paths::PathGuard;

    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let started = OpsEnv {
        guard: PathGuard::new(&root).unwrap(),
        generation: RootGeneration::INITIAL,
    };
    let mut ops = ExplorerFileOps::default();
    ops.begin_new(root.clone(), EntryKind::File);
    ops.set_inline_text("late.txt");
    ops.submit_inline(&started);
    let _ = ops.take_effects();

    // Shell follow switches the root while the operation is in flight: the
    // result is for the previous generation and changes nothing.
    let current = OpsEnv {
        generation: started.generation.next(),
        ..started.clone()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !root.join("late.txt").exists() {
        assert!(Instant::now() < deadline, "the operation ran");
        std::thread::sleep(Duration::from_millis(5));
    }
    for _ in 0..40 {
        ops.poll(Some(&current));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        ops.take_effects().is_empty(),
        "no effect for a previous generation"
    );
    assert!(ops.notice().is_none());
}

// ── Drag: which button, how long, where the pointer is ──────────────────────

impl Tree {
    /// A frame in which the explorer is not painted, as when it is hidden.
    fn frame_without_tree(&mut self) {
        self.pane.tick(&mut self.log);
        self.time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(WIDTH, self.height),
            )),
            time: Some(self.time),
            ..Default::default()
        };
        let _ = self.ctx.run_ui(raw, |_ui| {});
    }
}

#[test]
fn only_the_primary_button_drags() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("mover/m.txt", "m"), ("target/t.txt", "t")],
        &[],
    );
    let mut tree = Tree::new(&root);

    for button in [egui::PointerButton::Secondary, egui::PointerButton::Middle] {
        // A flick over another folder with that button held.
        tree.begin_drag_with(&root.join("mover"), button);
        assert!(
            tree.pane.file_ops().drag().is_none(),
            "{button:?} starts no drag"
        );
        tree.hover_target(&DragTo::Row(root.join("target")));
        assert!(tree.pane.file_ops().drag().is_none());
        tree.button(button, false);
        tree.idle();
        // A secondary release may open the menu; it never moves anything.
        tree.press(Key::Escape);
        assert!(
            root.join("mover/m.txt").is_file(),
            "{button:?}: nothing moved"
        );
        assert!(!root.join("target/mover").exists());
        assert!(tree.pane.file_ops().notice().is_none());
    }
}

#[test]
fn a_long_press_without_movement_is_a_click_and_opens_the_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a"), ("dir/b.txt", "b")], &[]);
    let mut tree = Tree::new(&root);

    let at = tree.row_rect(&root.join("a.txt")).center();
    tree.move_to(at);
    tree.button(egui::PointerButton::Primary, true);
    tree.time += 2.0; // held far longer than a click
    tree.render();
    tree.time += 2.0;
    tree.render();
    assert!(
        tree.pane.file_ops().drag().is_none(),
        "held still is no drag"
    );
    tree.button(egui::PointerButton::Primary, false);
    tree.settle();

    assert!(tree.pane.file_ops().drag().is_none());
    assert_eq!(
        tree.pane.preview_path(),
        Some(root.join("a.txt").as_path()),
        "it opened"
    );
    assert!(root.join("a.txt").is_file() && root.join("dir").is_dir());
}

#[test]
fn a_pointer_that_leaves_the_window_cancels_the_drag() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("mover/m.txt", "m"), ("target/t.txt", "t")],
        &[],
    );
    let mut tree = Tree::new(&root);
    tree.begin_drag(&root.join("mover"));
    tree.hover_target(&DragTo::Row(root.join("target")));
    assert!(tree.pane.file_ops().drag().unwrap().verdict().is_some());

    tree.frame(vec![egui::Event::PointerGone]);
    tree.render();
    assert_eq!(
        tree.pane.file_ops().drag().unwrap().verdict(),
        None,
        "a pointer that is gone is outside the tree"
    );
    // The button comes up outside the window.
    tree.frame(vec![egui::Event::PointerButton {
        pos: egui::pos2(-20.0, -20.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    tree.idle();

    assert!(tree.pane.file_ops().drag().is_none());
    assert!(root.join("mover/m.txt").is_file(), "nothing moved");
    assert!(!root.join("target/mover").exists());
}

#[test]
fn a_drag_does_not_outlive_a_frame_without_the_tree() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("mover/m.txt", "m"), ("target/t.txt", "t")],
        &[],
    );
    let mut tree = Tree::new(&root);
    tree.begin_drag(&root.join("mover"));
    tree.hover_target(&DragTo::Row(root.join("target")));
    assert!(tree.pane.file_ops().drag().is_some());

    // The explorer is hidden, and the button comes up while it is.
    tree.frame_without_tree();
    tree.frame_without_tree();
    assert!(tree.pane.file_ops().drag().is_none(), "the drag is dropped");
    tree.button(egui::PointerButton::Primary, false);
    tree.idle();
    assert!(root.join("mover/m.txt").is_file());
    assert!(
        !root.join("target/mover").exists(),
        "nothing moved on return"
    );
}

#[test]
fn a_drag_of_an_entry_that_vanished_ends() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(
        temp.path(),
        &[("a.txt", "a"), ("b.txt", "b"), ("dir/c.txt", "c")],
        &[],
    );
    let mut tree = Tree::new(&root);
    tree.begin_drag(&root.join("a.txt"));
    assert!(tree.pane.file_ops().drag().is_some());
    fs::remove_file(root.join("a.txt")).unwrap();
    tree.pump_until(|tree| tree.pane.file_ops().drag().is_none());
    tree.button(egui::PointerButton::Primary, false);
    tree.idle();
    assert_eq!(listing(&root), ["b.txt", "dir"]);
}

#[test]
fn f2_and_delete_only_act_without_modifiers() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.select_by_keyboard(&root.join("a.txt"));
    for (key, modifiers) in [
        (Key::F2, Modifiers::SHIFT),
        (Key::F2, Modifiers::CTRL),
        (Key::Delete, Modifiers::SHIFT),
        (Key::Delete, Modifiers::CTRL),
    ] {
        tree.key_with(key, modifiers);
        tree.settle();
        let ops = tree.pane.file_ops();
        assert!(
            ops.inline().is_none() && ops.dialog().is_none(),
            "{key:?} {modifiers:?}"
        );
    }
}

// ── Delete: asking the platform whether the trash is usable first ───────────

fn usability(answer: TrashUsability) -> TrashUsabilityFn {
    Arc::new(move |_| answer)
}

/// A trash that must never be asked: a location with no usable trash is not
/// tried.
fn trash_never_asked(asked: &Arc<AtomicBool>) -> TrashFn {
    let asked = Arc::clone(asked);
    Arc::new(move |path: &Path| {
        asked.store(true, Ordering::SeqCst);
        Err(TrashError::Unavailable {
            path: path.to_path_buf(),
            reason: "must not be asked".to_owned(),
        })
    })
}

#[test]
fn a_location_with_no_trash_skips_the_trash_question_and_never_mentions_the_trash() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a"), ("b.txt", "b")], &[]);
    let mut tree = Tree::new(&root);
    let asked = Arc::new(AtomicBool::new(false));
    let ops = tree.pane.file_ops_mut();
    ops.set_trash_usability(usability(TrashUsability::Unavailable));
    ops.set_trash(trash_never_asked(&asked));
    let recoverable = Arc::new(AtomicBool::new(false));
    let probe = Arc::clone(&recoverable);
    ops.set_recoverability_probe(Arc::new(move |_| {
        if probe.load(Ordering::SeqCst) {
            Recoverability::Recoverable
        } else {
            Recoverability::NotRecoverable
        }
    }));

    // Not recoverable: the permanent confirmation, straight away.
    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Permanent);
    let text = tree.pane.file_ops().dialog().unwrap().text();
    let all = format!("{}\n{}", text.title, text.lines.join("\n")).to_lowercase();
    assert!(
        all.contains("permanently") && all.contains("cannot be undone"),
        "{all}"
    );
    assert!(!all.contains("trash") && !all.contains("recycle"), "{all}");
    assert_eq!(text.confirm, Some("Delete Permanently"));
    tree.press(Key::Escape);
    tree.settle();

    // Recoverable: the ordinary confirmation, still without the trash.
    recoverable.store(true, Ordering::SeqCst);
    tree.select_by_keyboard(&root.join("b.txt"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Ordinary);
    let text = tree.pane.file_ops().dialog().unwrap().text();
    let all = format!("{}\n{}", text.title, text.lines.join("\n")).to_lowercase();
    assert!(
        !all.contains("trash") && !all.contains("permanent"),
        "{all}"
    );
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    assert!(!root.join("b.txt").exists());
    assert!(root.join("a.txt").is_file());
    assert!(!asked.load(Ordering::SeqCst), "the trash was never tried");
}

#[test]
fn nothing_is_offered_while_the_trash_is_being_asked_about() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    tree.pane
        .file_ops_mut()
        .set_trash_usability(Arc::new(move |_| {
            let _ = gate.lock().unwrap().recv();
            TrashUsability::Usable
        }));
    tree.pane
        .file_ops_mut()
        .set_trash(folder_trash(&temp.path().join("bin")));

    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Probing);
    let output = tree.settle();
    assert_eq!(tree.pane.file_ops().dialog().unwrap().text().confirm, None);
    assert!(tree
        .widget(dialog_action_id(tree.scope(), "confirm"))
        .is_none());
    let painted = output_text(&output);
    assert!(
        !painted.contains("Move to Trash") && !painted.contains("Delete Permanently"),
        "{painted}"
    );

    release.send(()).unwrap();
    tree.wait_for_stage(DeleteStage::Trash);
    assert_eq!(
        tree.pane.file_ops().dialog().unwrap().text().confirm,
        Some("Move to Trash")
    );
    tree.press(Key::Escape);
    tree.settle();
    assert!(root.join("a.txt").is_file());
}

#[test]
fn an_unknown_trash_asks_the_trash_question_and_falls_back_after_confirming() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.pane
        .file_ops_mut()
        .set_trash_usability(usability(TrashUsability::Unknown));
    tree.pane.file_ops_mut().set_trash(unavailable_trash());

    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.press(Key::Enter);
    tree.wait_for_stage(DeleteStage::Permanent);
    assert!(
        root.join("a.txt").is_file(),
        "nothing removed before the second confirmation"
    );
    tree.press(Key::Escape);
    tree.settle();
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a");
}

#[test]
fn a_usable_trash_asks_the_trash_question() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    let bin = temp.path().join("bin");
    tree.pane
        .file_ops_mut()
        .set_trash_usability(usability(TrashUsability::Usable));
    tree.pane.file_ops_mut().set_trash(folder_trash(&bin));
    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    assert!(bin.join("a.txt").is_file());
}

// ── Delete: dismissing a delete that is running ─────────────────────────────

#[test]
fn a_running_delete_can_be_dismissed_and_its_failure_is_a_notice() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    tree.pane
        .file_ops_mut()
        .set_trash_usability(usability(TrashUsability::Usable));
    tree.pane
        .file_ops_mut()
        .set_trash(Arc::new(move |path: &Path| {
            let _ = gate.lock().unwrap().recv();
            Err(TrashError::Unavailable {
                path: path.to_path_buf(),
                reason: "gone".to_owned(),
            })
        }));

    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.press(Key::Enter);
    tree.wait_for_stage(DeleteStage::Working);
    let painted = output_text(&tree.render());
    assert!(painted.contains("Close"), "{painted}");

    // Escape closes the dialog; the delete goes on.
    tree.press(Key::Escape);
    tree.settle();
    assert!(tree.pane.file_ops().dialog().is_none());

    // The same entry cannot be asked about again while it runs.
    tree.focus_tree();
    tree.press(Key::Delete);
    tree.settle();
    assert!(tree.pane.file_ops().dialog().is_none(), "no second dialog");
    let notice = tree
        .pane
        .file_ops()
        .notice()
        .expect("a brief notice")
        .to_owned();
    assert!(notice.contains("still being deleted"), "{notice}");

    release.send(()).unwrap();
    tree.pump_until(|tree| {
        tree.pane
            .file_ops()
            .notice()
            .is_some_and(|notice| notice.contains("nothing was removed"))
    });
    let notice = tree.pane.file_ops().notice().unwrap().to_owned();
    assert!(
        notice.contains("a.txt") && notice.contains("nothing was removed"),
        "{notice}"
    );
    assert!(root.join("a.txt").is_file());

    // Once it is done the entry can be asked about again.
    tree.focus_tree();
    tree.press(Key::Delete);
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_some());
}

#[test]
fn a_dismissed_delete_that_succeeds_removes_the_row() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a"), ("b.txt", "b")], &[]);
    let mut tree = Tree::new(&root);
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let bin = temp.path().join("bin");
    let mover = folder_trash(&bin);
    tree.pane
        .file_ops_mut()
        .set_trash_usability(usability(TrashUsability::Usable));
    tree.pane
        .file_ops_mut()
        .set_trash(Arc::new(move |path: &Path| {
            let _ = gate.lock().unwrap().recv();
            mover(path)
        }));
    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.press(Key::Enter);
    tree.wait_for_stage(DeleteStage::Working);
    tree.click_widget(dialog_action_id(tree.scope(), "cancel"));
    assert!(tree.pane.file_ops().dialog().is_none());

    release.send(()).unwrap();
    tree.pump_until(|tree| !tree.pane.visible_row_paths().contains(&root.join("a.txt")));
    assert!(bin.join("a.txt").is_file());
    assert!(
        tree.pane.file_ops().notice().is_none(),
        "a success needs no notice"
    );
}

// ── A new file opens as empty text ──────────────────────────────────────────

#[test]
fn a_new_file_opens_as_an_empty_editable_text_document_whatever_its_extension() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);

    for name in ["new.png", "new.ttf", "new.md"] {
        tree.right_click_empty();
        tree.choose(MenuItem::NewFile);
        tree.name_and_enter(name);
        tree.pump_until(|tree| {
            tree.pane.editor_text() == Some("")
                && tree.pane.preview_path() == Some(root.join(name).as_path())
        });
        assert!(
            tree.pane.media().is_none(),
            "{name}: no media view over an empty file"
        );
        assert!(tree.pane.preview_document().is_some(), "{name}");
    }
}

#[test]
fn a_new_svg_opens_in_its_source_mode() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.right_click_empty();
    tree.choose(MenuItem::NewFile);
    tree.name_and_enter("new.svg");

    tree.pump_until(|tree| {
        tree.pane.editor_text() == Some("")
            && tree.pane.svg_mode() == Some(made_app::media_view::SvgMode::Source)
    });
    tree.settle();
    assert!(
        tree.widget(tree.pane.editor_id()).is_some(),
        "the empty source is the editor"
    );
}

// ── Probes and queues must not hold file operations up ──────────────────────

fn env_for(root: &Path) -> made_app::explorer_file_ops::OpsEnv {
    made_app::explorer_file_ops::OpsEnv {
        guard: made_explorer::paths::PathGuard::new(root).unwrap(),
        generation: RootGeneration::INITIAL,
    }
}

fn poll_until(
    ops: &mut made_app::explorer_file_ops::ExplorerFileOps,
    env: &made_app::explorer_file_ops::OpsEnv,
    mut done: impl FnMut(&mut made_app::explorer_file_ops::ExplorerFileOps) -> bool,
) {
    let deadline = Instant::now() + patience();
    loop {
        ops.poll(Some(env));
        if done(ops) {
            return;
        }
        assert!(Instant::now() < deadline, "poll_until timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_slow_trash_question_does_not_hold_file_operations_up_and_times_out_to_unknown() {
    use made_app::explorer_file_ops::ExplorerFileOps;

    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let env = env_for(&root);
    let mut ops = ExplorerFileOps::default();
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    ops.set_trash_usability(Arc::new(move |_| {
        // A network mount that never answers.
        let _ = gate.lock().unwrap().recv();
        TrashUsability::Unavailable
    }));
    ops.set_trash_probe_timeout(Duration::from_millis(300));

    ops.begin_delete(&env, root.join("a.txt"), EntryKind::File, false);
    assert_eq!(ops.dialog().unwrap().stage(), DeleteStage::Probing);

    // While the question hangs, a create goes through at once.
    ops.begin_new(root.clone(), EntryKind::File);
    ops.set_inline_text("while-probing.txt");
    ops.submit_inline(&env);
    poll_until(&mut ops, &env, |_| root.join("while-probing.txt").is_file());
    poll_until(&mut ops, &env, |ops| ops.inline().is_none());

    // The question is not answered in time: the Trash is taken to be unknown,
    // and the dialog asks the Trash question, whose attempt settles it.
    poll_until(&mut ops, &env, |ops| {
        ops.dialog()
            .is_some_and(|dialog| dialog.stage() == DeleteStage::Trash)
    });
    assert!(root.join("a.txt").is_file(), "nothing was removed");

    // The late answer, "unavailable", changes nothing.
    release.send(()).unwrap();
    for _ in 0..40 {
        ops.poll(Some(&env));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(ops.dialog().unwrap().stage(), DeleteStage::Trash);
}

#[test]
fn a_full_queue_keeps_the_stage_and_says_so() {
    use made_app::explorer_file_ops::ExplorerFileOps;

    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a"), ("b.txt", "b")], &[]);
    let env = env_for(&root);
    let mut ops = ExplorerFileOps::default();
    ops.set_trash_usability(usability(TrashUsability::Usable));
    // The first delete holds the worker until the test lets it go.
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    ops.set_trash(Arc::new(move |path: &Path| {
        let _ = gate.lock().unwrap().recv();
        Err(TrashError::Unavailable {
            path: path.to_path_buf(),
            reason: "later".to_owned(),
        })
    }));
    ops.begin_delete(&env, root.join("a.txt"), EntryKind::File, false);
    poll_until(&mut ops, &env, |ops| {
        ops.dialog()
            .is_some_and(|dialog| dialog.stage() == DeleteStage::Trash)
    });
    ops.confirm_delete(&env);
    assert_eq!(ops.dialog().unwrap().stage(), DeleteStage::Working);
    ops.cancel_delete(); // dismissed: it runs on in the background

    // A second delete reaches its confirmation, then the queue fills up.
    ops.begin_delete(&env, root.join("b.txt"), EntryKind::File, false);
    poll_until(&mut ops, &env, |ops| {
        ops.dialog()
            .is_some_and(|dialog| dialog.stage() == DeleteStage::Trash)
    });
    for index in 0..64 {
        ops.submit_move(
            &env,
            &root.join("b.txt"),
            &root.join(format!("nowhere{index}")),
        );
    }
    ops.dismiss_notice();
    ops.confirm_delete(&env);

    assert_eq!(
        ops.dialog().unwrap().stage(),
        DeleteStage::Trash,
        "the confirmation is still the one the user saw"
    );
    let notice = ops.notice().expect("a notice").to_owned();
    assert!(notice.contains("busy"), "{notice}");
    release.send(()).unwrap();
}

// ── Delete: a click or a key meant for something else ───────────────────────

impl Tree {
    /// A click at a place, in the frames a hand needs for it and no more.
    fn quick_click(&mut self, pos: Pos2) {
        self.move_to(pos);
        self.button(egui::PointerButton::Primary, true);
        self.button(egui::PointerButton::Primary, false);
    }

    fn enter(&mut self, pressed: bool, repeat: bool) {
        self.frame(vec![egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed,
            repeat,
            modifiers: Modifiers::NONE,
        }]);
    }

    fn pass_time(&mut self) {
        for _ in 0..40 {
            self.render();
        }
    }
}

/// `Cancel` keeps its place while the dialog finds out what the delete does,
/// so a click on its way to Cancel never lands on the delete action.
#[test]
fn cancel_keeps_its_place_when_the_delete_action_appears() {
    for answer in [TrashUsability::Usable, TrashUsability::Unavailable] {
        let temp = tempfile::tempdir().unwrap();
        let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
        let mut tree = Tree::new(&root);
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let ops = tree.pane.file_ops_mut();
        ops.set_trash_usability(Arc::new(move |_| {
            let _ = gate.lock().unwrap().recv();
            answer
        }));
        ops.set_trash(folder_trash(&temp.path().join("bin")));
        ops.set_recoverability_probe(Arc::new(|_| Recoverability::NotRecoverable));
        tree.select_by_keyboard(&root.join("a.txt"));
        tree.press(Key::Delete);
        tree.wait_for_stage(DeleteStage::Probing);
        let cancel = dialog_action_id(tree.scope(), "cancel");
        let place = tree.widget(cancel).unwrap().rect;
        let aim = place.center();
        tree.move_to(aim);
        release.send(()).unwrap();
        let shown = if answer == TrashUsability::Usable {
            DeleteStage::Trash
        } else {
            DeleteStage::Permanent
        };
        tree.pump_until(|tree| tree.dialog_stage() == Some(shown));
        tree.settle();
        let now = tree.widget(cancel).unwrap().rect;
        assert_eq!(now, place, "Cancel keeps its place ({answer:?})");
        tree.quick_click(aim);
        tree.idle();
        assert_eq!(tree.dialog_stage(), None, "the click cancels ({answer:?})");
        assert!(root.join("a.txt").is_file(), "{answer:?}");
    }
}

/// The delete action waits whenever the dialog changes what it asks: the rest
/// of a double click, a held key and an early Enter confirm nothing.
#[test]
fn a_changed_delete_question_waits_before_it_acts() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    let ops = tree.pane.file_ops_mut();
    ops.set_trash_usability(usability(TrashUsability::Usable));
    ops.set_trash(unavailable_trash());
    ops.set_recoverability_probe(Arc::new(|_| Recoverability::NotRecoverable));
    let confirm = dialog_action_id(tree.scope(), "confirm");

    // An early Enter, and a held one, on the action the focus starts on.
    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::Delete);
    tree.pump_until(|tree| tree.dialog_stage() == Some(DeleteStage::Trash));
    tree.render();
    tree.enter(true, false);
    assert_eq!(tree.dialog_stage(), Some(DeleteStage::Trash), "early Enter");
    for _ in 0..40 {
        tree.enter(true, true);
    }
    assert_eq!(tree.dialog_stage(), Some(DeleteStage::Trash), "held Enter");
    tree.enter(false, false);

    // A double click on `Move to Trash`, whose question turns permanent.
    tree.pass_time();
    let aim = tree.widget(confirm).unwrap().rect.center();
    tree.quick_click(aim);
    tree.pump_until(|tree| tree.dialog_stage() == Some(DeleteStage::Permanent));
    for _ in 0..4 {
        tree.quick_click(aim);
    }
    assert_eq!(
        tree.dialog_stage(),
        Some(DeleteStage::Permanent),
        "the second click does nothing"
    );
    assert!(root.join("a.txt").is_file());

    // Later it acts.
    tree.pass_time();
    let aim = tree.widget(confirm).unwrap().rect.center();
    tree.quick_click(aim);
    tree.pump_until(|tree| tree.dialog_stage().is_none());
    assert!(!root.join("a.txt").exists());
}

/// A folder that takes the place of the file while it is being deleted is kept
/// with everything in it: the deletion of one file is never recursive.
#[test]
fn the_permanent_deletion_of_one_file_never_removes_a_folder_that_takes_its_place() {
    use made_app::explorer_file_ops::delete_path_permanently;
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("slot/file", "a")], &["spare"]);
    fs::write(root.join("spare/precious"), "precious").unwrap();
    let env = env_for(&root);
    let target = root.join("slot/file");
    let (parked, spare) = (root.join("parked"), root.join("spare"));
    let stop = Arc::new(AtomicBool::new(false));
    let swapper = {
        let (stop, target, parked, spare) = (
            Arc::clone(&stop),
            target.clone(),
            parked.clone(),
            spare.clone(),
        );
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                if fs::rename(&target, &parked).is_err() {
                    fs::write(&parked, "a").unwrap();
                }
                fs::rename(&spare, &target).unwrap();
                std::thread::yield_now();
                fs::rename(&target, &spare).unwrap();
                // A deletion that opened the file before it was parked
                // removes it there: that is the file, so put one back.
                match fs::rename(&parked, &target) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        fs::write(&target, "a").unwrap()
                    }
                    other => other.unwrap(),
                }
            }
        })
    };
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut intact = true;
    while intact && Instant::now() < deadline {
        let _ = delete_path_permanently(&env, &target);
        intact = !swapper.is_finished();
    }
    stop.store(true, Ordering::SeqCst);
    let swapped = swapper.join();
    assert!(swapped.is_ok(), "the folder was removed");
    let found = [&spare, &target].map(|place| place.join("precious").is_file());
    assert!(found.contains(&true), "the folder kept what is in it");
}

/// The key that opens the dialog, held or pressed again at once, confirms
/// nothing and does not close it; Escape and Cancel close it at once.
#[test]
fn the_key_that_opens_the_delete_dialog_answers_nothing_in_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.pane
        .file_ops_mut()
        .set_trash(folder_trash(&temp.path().join("bin")));
    // Enter on the menu's Delete item.
    tree.select_by_keyboard(&root.join("a.txt"));
    tree.key_with(Key::F10, Modifiers::SHIFT);
    tree.settle();
    let item = menu_item_id(tree.scope(), MenuItem::Delete);
    tree.ctx.memory_mut(|memory| memory.request_focus(item));
    tree.settle();
    tree.enter(true, false);
    assert!(tree.dialog_stage().is_some(), "it opened");
    for _ in 0..40 {
        tree.enter(true, true);
    }
    tree.enter(false, false);
    assert!(
        matches!(
            tree.dialog_stage(),
            Some(DeleteStage::Probing | DeleteStage::Trash)
        ),
        "a held Enter answers nothing: {:?}",
        tree.dialog_stage()
    );
    tree.frame(vec![egui::Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    assert_eq!(tree.dialog_stage(), None, "Escape closes it at once");

    // The Delete key, held and pressed again.
    tree.settle();
    tree.select_by_keyboard(&root.join("a.txt"));
    for repeat in [false, true, true] {
        tree.frame(vec![egui::Event::Key {
            key: Key::Delete,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers: Modifiers::NONE,
        }]);
    }
    tree.pump_until(|tree| tree.dialog_stage() == Some(DeleteStage::Trash));
    tree.press(Key::Delete);
    assert_eq!(tree.dialog_stage(), Some(DeleteStage::Trash));
    let cancel = dialog_action_id(tree.scope(), "cancel");
    let aim = tree.widget(cancel).unwrap().rect.center();
    tree.quick_click(aim);
    assert_eq!(tree.dialog_stage(), None, "Cancel closes it at once");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a");
}

/// A press that began before the delete action acts does not confirm, and
/// hovering, focusing and pressing do not restart its delay.
#[test]
fn an_early_press_on_the_delete_action_confirms_nothing_and_does_not_restart_its_delay() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    let bin = temp.path().join("bin");
    let ops = tree.pane.file_ops_mut();
    ops.set_trash_usability(usability(TrashUsability::Usable));
    ops.set_trash(folder_trash(&bin));
    tree.select_by_keyboard(&root.join("a.txt"));
    tree.press(Key::Delete);
    tree.pump_until(|tree| tree.dialog_stage() == Some(DeleteStage::Trash));
    let confirm = dialog_action_id(tree.scope(), "confirm");
    tree.settle();
    let aim = tree.widget(confirm).unwrap().rect.center();
    for _ in 0..3 {
        tree.quick_click(aim);
        tree.move_to(aim - egui::vec2(0.0, 40.0));
        tree.ctx.memory_mut(|memory| memory.request_focus(confirm));
        tree.render();
    }
    tree.move_to(aim);
    tree.button(egui::PointerButton::Primary, true);
    for _ in 0..20 {
        tree.render();
    }
    tree.button(egui::PointerButton::Primary, false);
    assert_eq!(tree.dialog_stage(), Some(DeleteStage::Trash));
    assert!(root.join("a.txt").is_file(), "a press from before");
    // The half second is over since the question appeared, whatever happened.
    tree.quick_click(aim);
    tree.pump_until(|tree| tree.dialog_stage().is_none());
    assert!(bin.join("a.txt").is_file());
}

// ── The selected menu item ──────────────────────────────────────────────────

/// The rectangles of the accent-coloured strokes painted.
fn focus_rings(output: &egui::FullOutput) -> usize {
    fn visit(shape: &egui::Shape) -> usize {
        match shape {
            egui::Shape::Rect(rect) => usize::from(rect.stroke.color == theme::FOCUS),
            egui::Shape::Vec(shapes) => shapes.iter().map(visit).sum(),
            _ => 0,
        }
    }
    output
        .shapes
        .iter()
        .map(|clipped| visit(&clipped.shape))
        .sum()
}

#[test]
fn the_last_input_selects_the_menu_item_with_the_hover_fill_and_no_ring() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a")], &[]);
    let mut tree = Tree::new(&root);
    tree.right_click_row(&root.join("a.txt"));
    let scope = tree.scope();
    let items = tree.pane.file_ops().menu().expect("a menu").items();
    let rects: Vec<Rect> = items
        .iter()
        .map(|item| tree.widget(menu_item_id(scope, *item)).unwrap().rect)
        .collect();
    let selected = |tree: &mut Tree| {
        let output = tree.settle();
        assert_eq!(focus_rings(&output), 0, "no item has a ring");
        let fills = filled_rects(&output, theme::BG_HOVER);
        let at: Vec<usize> = (0..rects.len())
            .filter(|index| fills.contains(&rects[*index]))
            .collect();
        assert_eq!(at.len(), 1, "one item is selected: {at:?}");
        at[0]
    };
    assert_eq!(selected(&mut tree), 0);
    // The pointer takes the selection, and the keyboard goes on from it.
    tree.move_to(rects[2].center());
    assert_eq!(selected(&mut tree), 2);
    tree.press(Key::ArrowDown);
    assert_eq!(selected(&mut tree), 3, "a pointer at rest selects nothing");
    tree.move_to(rects[1].center());
    assert_eq!(selected(&mut tree), 1);
    // Enter runs the item the pointer selected.
    tree.move_to(rects[3].center());
    tree.settle();
    tree.press(Key::Enter);
    tree.settle();
    assert!(tree.pane.file_ops().inline().is_some(), "Rename started");
}

#[test]
fn copy_path_copies_the_path_and_is_not_offered_for_several_rows() {
    let temp = tempfile::tempdir().unwrap();
    let root = canonical_workspace(temp.path(), &[("a.txt", "a"), ("b.txt", "b")], &[]);
    let mut tree = Tree::new(&root);
    let (a, b) = (root.join("a.txt"), root.join("b.txt"));
    tree.right_click_row(&a);
    tree.choose(MenuItem::CopyPath);
    assert_eq!(tree.copied.as_deref(), a.to_str());
    tree.click_row(&a);
    tree.click_row_holding(&b, Modifiers::COMMAND);
    tree.right_click_row(&b);
    let menu = tree.pane.file_ops().menu().expect("a menu");
    assert_eq!(menu.items(), [MenuItem::Delete]);
}

// ── Several rows at once ────────────────────────────────────────────────────

impl Tree {
    fn click_row_holding(&mut self, path: &Path, held: Modifiers) {
        self.held = held;
        self.click_row(path);
        self.held = Modifiers::NONE;
        self.settle();
    }

    fn marked(&self) -> Vec<String> {
        self.pane
            .file_ops()
            .marks()
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }
}

fn five_files(temp: &Path) -> PathBuf {
    canonical_workspace(
        temp,
        &[
            ("a.txt", "a"),
            ("b.txt", "b"),
            ("c.txt", "c"),
            ("d.txt", "d"),
            ("dir/in.txt", "i"),
        ],
        &[],
    )
}

#[test]
fn modifier_clicks_select_several_rows_without_opening_them() {
    let temp = tempfile::tempdir().unwrap();
    let root = five_files(temp.path());
    let mut tree = Tree::new(&root);
    tree.click_row(&root.join("a.txt"));
    assert!(tree.marked().is_empty(), "one row is the plain selection");
    tree.click_row_holding(&root.join("c.txt"), Modifiers::COMMAND);
    assert_eq!(tree.marked(), ["a.txt", "c.txt"]);
    assert_eq!(
        tree.pane.selected_path(),
        Some(root.join("c.txt").as_path())
    );
    assert_eq!(
        tree.pane.preview_path(),
        Some(root.join("a.txt").as_path()),
        "only the plain click opened its file"
    );
    tree.click_row_holding(&root.join("dir"), Modifiers::COMMAND);
    assert!(!tree.pane.is_dir_expanded(&root.join("dir")));
    // All of them have the selection fill.
    let rects: Vec<Rect> = ["a.txt", "c.txt", "dir"]
        .iter()
        .map(|name| tree.row_rect(&root.join(name)))
        .collect();
    let output = tree.render();
    let fills = filled_rects(&output, theme::BG_SELECTED);
    for rect in rects {
        assert!(
            fills.iter().any(|fill| fill.center() == rect.center()),
            "{rect:?} in {fills:?}"
        );
    }
    // The same click again takes a row out, and the selection stays on one of
    // the others.
    tree.click_row_holding(&root.join("dir"), Modifiers::COMMAND);
    assert_eq!(tree.marked(), ["a.txt", "c.txt"]);
    assert!(tree
        .pane
        .selected_path()
        .is_some_and(|path| tree.pane.file_ops().is_marked(path)));
    // Shift selects up to the row.
    tree.click_row(&root.join("b.txt"));
    assert!(tree.marked().is_empty(), "a plain click selects one row");
    tree.click_row_holding(&root.join("d.txt"), Modifiers::SHIFT);
    assert_eq!(tree.marked(), ["b.txt", "c.txt", "d.txt"]);
    tree.click_row_holding(&root.join("a.txt"), Modifiers::SHIFT);
    assert_eq!(tree.marked(), ["a.txt", "b.txt"], "from where it started");
    // A click below the rows leaves one.
    let empty = tree.empty_area();
    tree.click_at(empty, egui::PointerButton::Primary);
    assert!(tree.marked().is_empty());
}

#[test]
fn shift_and_the_arrows_extend_the_selection_and_a_plain_arrow_ends_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = five_files(temp.path());
    let mut tree = Tree::new(&root);
    tree.select_by_keyboard(&root.join("b.txt"));
    tree.key_with(Key::ArrowDown, Modifiers::SHIFT);
    tree.key_with(Key::ArrowDown, Modifiers::SHIFT);
    tree.settle();
    assert_eq!(tree.marked(), ["b.txt", "c.txt", "d.txt"]);
    tree.key_with(Key::ArrowUp, Modifiers::SHIFT);
    tree.settle();
    assert_eq!(tree.marked(), ["b.txt", "c.txt"]);
    tree.press(Key::ArrowDown);
    tree.settle();
    assert!(tree.marked().is_empty());
}

#[test]
fn collapsing_a_folder_takes_what_it_hides_out_of_the_selection() {
    let temp = tempfile::tempdir().unwrap();
    let root = five_files(temp.path());
    let mut tree = Tree::new(&root);
    tree.expand(&root.join("dir"));
    tree.click_row(&root.join("a.txt"));
    tree.click_row_holding(&root.join("dir/in.txt"), Modifiers::COMMAND);
    assert_eq!(tree.marked().len(), 2);
    tree.click_row(&root.join("dir"));
    assert!(tree.marked().is_empty());
}

#[test]
fn several_rows_are_deleted_with_one_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let root = five_files(temp.path());
    let mut tree = Tree::new(&root);
    let bin = temp.path().join("bin");
    tree.pane.file_ops_mut().set_trash(folder_trash(&bin));
    tree.expand(&root.join("dir"));
    tree.click_row(&root.join("a.txt"));
    tree.click_row_holding(&root.join("c.txt"), Modifiers::COMMAND);
    tree.click_row_holding(&root.join("dir/in.txt"), Modifiers::COMMAND);
    tree.click_row_holding(&root.join("dir"), Modifiers::COMMAND);
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    let dialog = tree.pane.file_ops().dialog().unwrap();
    assert_eq!(
        dialog.paths().count(),
        3,
        "what a selected folder holds goes with it"
    );
    let text = dialog.text();
    let all = format!("{}\n{}", text.title, text.lines.join("\n"));
    for expected in ["3 items", "a.txt", "c.txt", "dir"] {
        assert!(all.contains(expected), "{expected}: {all}");
    }
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    assert_eq!(listing(&root), ["b.txt", "d.txt"]);
    assert_eq!(listing(&bin), ["a.txt", "c.txt", "dir"]);
    assert!(tree.marked().is_empty());
    assert_eq!(tree.pane.file_ops().notice(), None);
}

#[test]
fn what_the_trash_cannot_take_of_several_is_asked_about_again() {
    let temp = tempfile::tempdir().unwrap();
    let root = five_files(temp.path());
    let mut tree = Tree::new(&root);
    let bin = temp.path().join("bin");
    let takes = folder_trash(&bin);
    let refuses = unavailable_trash();
    let ops = tree.pane.file_ops_mut();
    ops.set_trash(Arc::new(move |path: &Path| {
        if path.ends_with("b.txt") {
            refuses(path)
        } else {
            takes(path)
        }
    }));
    tree.click_row(&root.join("a.txt"));
    tree.click_row_holding(&root.join("c.txt"), Modifiers::SHIFT);
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.wait_for_stage(DeleteStage::Permanent);
    assert_eq!(listing(&bin), ["a.txt", "c.txt"]);
    let dialog = tree.pane.file_ops().dialog().unwrap();
    assert!(dialog.text().title.contains("b.txt"), "{:?}", dialog.text());
    assert!(root.join("b.txt").is_file());
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    assert!(!root.join("b.txt").exists());
}

#[test]
fn one_entry_git_cannot_restore_makes_the_whole_confirmation_permanent() {
    let temp = tempfile::tempdir().unwrap();
    let root = five_files(temp.path());
    for (lost, stage) in [
        ("none", DeleteStage::Ordinary),
        ("b.txt", DeleteStage::Permanent),
    ] {
        let mut tree = Tree::new(&root);
        let ops = tree.pane.file_ops_mut();
        ops.set_trash_usability(usability(TrashUsability::Unavailable));
        ops.set_recoverability_probe(Arc::new(move |path: &Path| {
            if path.ends_with(lost) {
                Recoverability::NotRecoverable
            } else {
                Recoverability::Recoverable
            }
        }));
        tree.click_row(&root.join("a.txt"));
        tree.click_row_holding(&root.join("c.txt"), Modifiers::SHIFT);
        tree.press(Key::Delete);
        tree.wait_for_stage(stage);
        tree.press(Key::Escape);
        tree.settle();
        assert!(tree.pane.file_ops().dialog().is_none());
        assert_eq!(listing(&root).len(), 5, "nothing was removed");
    }
}

#[test]
fn one_failure_among_several_deletes_is_told_and_the_rest_goes_on() {
    let temp = tempfile::tempdir().unwrap();
    let root = five_files(temp.path());
    let mut tree = Tree::new(&root);
    let bin = temp.path().join("bin");
    let takes = folder_trash(&bin);
    tree.pane
        .file_ops_mut()
        .set_trash(Arc::new(move |path: &Path| {
            if path.ends_with("a.txt") {
                Err(TrashError::NotFound {
                    path: path.to_path_buf(),
                })
            } else {
                takes(path)
            }
        }));
    tree.click_row(&root.join("a.txt"));
    tree.click_row_holding(&root.join("c.txt"), Modifiers::SHIFT);
    tree.press(Key::Delete);
    tree.wait_for_stage(DeleteStage::Trash);
    tree.click_widget(dialog_action_id(tree.scope(), "confirm"));
    tree.pump_until(|tree| tree.pane.file_ops().dialog().is_none());
    tree.idle();
    assert_eq!(listing(&bin), ["b.txt", "c.txt"]);
    let notice = tree.pane.file_ops().notice().expect("a notice");
    assert!(notice.starts_with("Could not delete \"a.txt\""), "{notice}");
}

#[test]
fn dragging_one_of_several_rows_moves_them_all() {
    let temp = tempfile::tempdir().unwrap();
    let root = five_files(temp.path());
    let mut tree = Tree::new(&root);
    tree.expand(&root.join("dir"));
    tree.click_row(&root.join("a.txt"));
    tree.click_row_holding(&root.join("c.txt"), Modifiers::SHIFT);
    tree.begin_drag(&root.join("b.txt"));
    tree.hover_target(&DragTo::Row(root.join("dir")));
    assert!(output_text(&tree.render()).contains("3 items"));
    tree.button(egui::PointerButton::Primary, false);
    tree.pump_until(|_| {
        ["a.txt", "b.txt", "c.txt"]
            .iter()
            .all(|name| root.join("dir").join(name).is_file())
    });
    tree.idle();
    assert_eq!(listing(&root), ["d.txt", "dir"]);
    assert_eq!(
        tree.marked(),
        ["a.txt", "b.txt", "c.txt"],
        "the moved rows stay selected"
    );
    // A row that is not one of them moves alone.
    tree.drag(&root.join("d.txt"), DragTo::Row(root.join("dir")));
    tree.pump_until(|_| root.join("dir/d.txt").is_file());
    assert!(tree.marked().is_empty());
}

#[test]
fn more_rows_than_the_queue_holds_move_and_every_taken_name_is_counted() {
    let temp = tempfile::tempdir().unwrap();
    let names: Vec<String> = (0..50).map(|index| format!("f{index:02}.txt")).collect();
    let mut files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "x")).collect();
    files.extend([("dir/f00.txt", "taken"), ("dir/f01.txt", "taken")]);
    let root = canonical_workspace(temp.path(), &files, &[]);
    let mut tree = Tree::new(&root);
    let env = env_for(&root);
    let sources: Vec<PathBuf> = names.iter().map(|name| root.join(name)).collect();
    tree.pane
        .file_ops_mut()
        .submit_moves(&env, &sources, &root.join("dir"));
    tree.pump_until(|tree| tree.pane.file_ops().notice().is_some());
    assert_eq!(listing(&root), ["dir", "f00.txt", "f01.txt"]);
    assert_eq!(
        fs::read_to_string(root.join("dir/f00.txt")).unwrap(),
        "taken"
    );
    let notice = tree.pane.file_ops().notice().unwrap();
    assert!(
        notice.contains("f00.txt") && notice.contains("One more item failed"),
        "{notice}"
    );
}

#[test]
fn a_group_is_not_dropped_into_one_of_its_own_folders() {
    let root = Path::new("/w");
    let sources = [
        (PathBuf::from("/w/a.txt"), EntryKind::File),
        (PathBuf::from("/w/dir"), EntryKind::Directory),
    ];
    let judge = |path: &str, kind| {
        made_app::explorer_file_ops::group_drop_verdict(
            &sources,
            Some((Path::new(path), kind)),
            root,
        )
    };
    assert_eq!(
        judge("/w/dir", EntryKind::Directory),
        DropVerdict::OntoItself
    );
    assert_eq!(
        judge("/w/dir/sub", EntryKind::Directory),
        DropVerdict::NotAllowed
    );
    assert_eq!(judge("/w/b.txt", EntryKind::File), DropVerdict::NoOp);
    assert_eq!(
        judge("/w/other", EntryKind::Directory),
        DropVerdict::Target(PathBuf::from("/w/other"))
    );
}
