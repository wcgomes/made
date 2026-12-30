//! Explorer file operations of a remote workspace (explorer-editing-and-git-actions,
//! F4.4): the context menu, the inline name field, drag and drop and the delete
//! dialog of the local explorer, executed by the server through the remote
//! client API. The explorer is painted by the real remote explorer function in a
//! bare egui context; the server is a script that answers the frames the
//! workspace queues. Nothing here touches a host filesystem or a Trash.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Key, Modifiers, Pos2, Rect};
use made_app::explorer_file_ops::{
    dialog_action_id, menu_item_id, DeleteStage, DropVerdict, ExplorerFileOps, MenuItem,
    RemoteFileOpsPump, TreeEffect,
};
use made_app::explorer_view::{
    remote_explorer_ui_with, RemoteExplorerAction, RemoteExplorerCache, RemoteExplorerExtras,
    RemoteExplorerOptions, RemoteOpsContext,
};
use made_app::remote_workspace::{
    is_action_result, ConnectionState, RemoteFeatures, RemoteResult, RemoteWorkspace,
    NEEDS_UPDATED_HELPER,
};
use made_app::theme;
use made_explorer::tree::EntryKind;
use made_remote::protocol::{
    AuthorityId, DeleteWire, DirectoryEntry, EntryKind as WireKind, ErrorCode, FileFailure,
    FileOpReply, FileOpWire, Identity, Operation, RemotePath, TabCapability, WireEnvelope,
};

fn scope() -> egui::Id {
    egui::Id::unique("remote-ops-test")
}

const WIDTH: f32 = 420.0;
const HEIGHT: f32 = 600.0;

fn path(text: &str) -> RemotePath {
    RemotePath::new(text.as_bytes().to_vec()).unwrap()
}

struct Remote {
    ctx: egui::Context,
    workspace: RemoteWorkspace,
    ops: ExplorerFileOps,
    pump: RemoteFileOpsPump,
    cache: RemoteExplorerCache,
    layout: theme::Layout,
    root: RemotePath,
    time: f64,
    pointer: Pos2,
    /// The keys held while the pointer clicks.
    held: Modifiers,
    copied: Option<String>,
    results: Vec<RemoteResult>,
    effects: Vec<TreeEffect>,
    sent: Vec<Operation>,
    loses_unsaved: bool,
    last_text: String,
    positions: Vec<(String, Pos2)>,
}

fn text_items(output: &egui::FullOutput) -> Vec<(String, Pos2)> {
    fn visit(shape: &egui::Shape, found: &mut Vec<(String, Pos2)>) {
        match shape {
            egui::Shape::Text(shape) => {
                found.push((shape.galley.job.text.clone(), shape.pos));
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut found);
    }
    found
}

impl Remote {
    fn new(features: RemoteFeatures) -> Self {
        let entries: Vec<(Vec<u8>, WireKind)> = ["README.md", "notes.txt", "src"]
            .iter()
            .map(|name| {
                (
                    name.as_bytes().to_vec(),
                    if *name == "src" {
                        WireKind::Directory
                    } else {
                        WireKind::File
                    },
                )
            })
            .collect();
        Self::with_entries(features, entries)
    }

    /// A remote root whose listing holds `entries`: names are raw bytes, as a
    /// POSIX server's are.
    fn with_entries(features: RemoteFeatures, entries: Vec<(Vec<u8>, WireKind)>) -> Self {
        let root = path("/home/vscode");
        let mut workspace = RemoteWorkspace::new(
            Identity {
                authority: AuthorityId([5; 16]),
                tab: TabCapability::random().unwrap(),
                epoch: 1,
                generation: 1,
            },
            root.clone(),
        )
        .unwrap();
        workspace.set_features(features);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut remote = Self {
            ctx,
            workspace,
            ops: ExplorerFileOps::new_remote(),
            pump: RemoteFileOpsPump::default(),
            cache: RemoteExplorerCache::default(),
            layout: theme::Layout::for_window(WIDTH, HEIGHT),
            root: root.clone(),
            time: 0.0,
            pointer: Pos2::ZERO,
            held: Modifiers::NONE,
            copied: None,
            results: Vec::new(),
            effects: Vec::new(),
            sent: Vec::new(),
            loses_unsaved: false,
            last_text: String::new(),
            positions: Vec::new(),
        };
        remote.workspace.load_directory(root.clone()).unwrap();
        remote.serve(|request| match &request.operation {
            Operation::List { path } if path == &root => Some(Operation::Listed {
                path: path.clone(),
                entries: entries
                    .iter()
                    .map(|(name, kind)| DirectoryEntry {
                        path: RemotePath::new([b"/home/vscode/".as_slice(), name].concat())
                            .unwrap(),
                        kind: *kind,
                    })
                    .collect(),
                truncated: false,
                done: true,
            }),
            _ => None,
        });
        remote.settle();
        remote
    }

    fn all_features() -> RemoteFeatures {
        RemoteFeatures {
            editing: true,
            media: true,
            file_ops: true,
            git_diff: true,
            git_branches: true,
            git_discard: true,
            ..RemoteFeatures::default()
        }
    }

    /// Answer what the workspace queued. A request the script does not answer
    /// stays unanswered, as a slow server would leave it.
    fn serve(&mut self, answer: impl Fn(&WireEnvelope) -> Option<Operation>) {
        while let Some(request) = self.workspace.next_command() {
            self.sent.push(request.operation.clone());
            // A folder the explorer expanded lists as empty unless a test says
            // otherwise.
            let listed = match &request.operation {
                Operation::List { path } if path != &self.root => Some(Operation::Listed {
                    path: path.clone(),
                    entries: Vec::new(),
                    truncated: false,
                    done: true,
                }),
                _ => None,
            };
            if let Some(operation) = answer(&request).or(listed) {
                let reply =
                    WireEnvelope::new(request.identity.clone(), request.request_id, operation);
                if let Ok(Some(result)) = self.workspace.accept(reply) {
                    if is_action_result(&result) {
                        self.results.push(result);
                    }
                }
            }
        }
    }

    fn frame(&mut self, mut events: Vec<egui::Event>) -> egui::FullOutput {
        events.insert(0, egui::Event::ModifiersChanged(self.held));
        self.time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(WIDTH, HEIGHT))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.ops.begin_frame();
        let Self {
            ctx,
            workspace,
            ops,
            cache,
            layout,
            root,
            loses_unsaved,
            ..
        } = self;
        let loses = *loses_unsaved;
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(raw, |ui| {
            actions = remote_explorer_ui_with(
                ui,
                root,
                workspace.projection(),
                layout,
                RemoteExplorerOptions {
                    scope: scope(),
                    native_backdrop: false,
                    allow_root_retry: true,
                },
                cache,
                RemoteExplorerExtras {
                    history: None,
                    branches: None,
                    file_ops: Some(RemoteOpsContext {
                        ops,
                        loses_unsaved: &move |_| loses,
                    }),
                    discards: None,
                    ..Default::default()
                },
            );
        });
        output.textures_delta.clear();
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.copied = Some(text.clone());
            }
        }
        for action in actions {
            match action {
                RemoteExplorerAction::Select(path) => {
                    let _ = self.workspace.select(path);
                }
                RemoteExplorerAction::Expand(path) => {
                    let _ = self.workspace.expand(path);
                }
                RemoteExplorerAction::Collapse(path) => self.workspace.collapse(&path),
                _ => {}
            }
        }
        let lost = self.workspace.take_lost();
        let cache = &self.cache;
        self.pump.run(
            &mut self.ops,
            &mut self.workspace,
            &mut self.results,
            &lost,
            &|path: &Path| cache.remote_path(path),
        );
        for effect in self.ops.take_effects() {
            // What the owner does with them: a folder expands to hold a new row.
            if let TreeEffect::ExpandFolder(dir) = &effect {
                if let Some(path) = self.cache.remote_path(dir) {
                    if path != self.root {
                        let _ = self.workspace.expand(path);
                    }
                }
            }
            self.effects.push(effect);
        }
        self.positions = text_items(&output);
        self.last_text = self
            .positions
            .iter()
            .map(|(text, _)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        output
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.frame(Vec::new());
        }
    }

    fn name_pos(&self, name: &str) -> Pos2 {
        self.positions
            .iter()
            .find(|(text, _)| text == name)
            .map(|(_, pos)| *pos + egui::vec2(4.0, 6.0))
            .unwrap_or_else(|| panic!("{name} is not painted:\n{}", self.last_text))
    }

    fn click_at(&mut self, pos: Pos2, button: egui::PointerButton) {
        self.pointer = pos;
        self.frame(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.frame(vec![egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        self.settle();
    }

    fn right_click(&mut self, name: &str) {
        let at = self.name_pos(name);
        self.click_at(at, egui::PointerButton::Secondary);
    }

    fn right_click_empty(&mut self) {
        self.click_at(
            egui::pos2(WIDTH / 2.0, HEIGHT - 40.0),
            egui::PointerButton::Secondary,
        );
    }

    fn key(&mut self, key: Key) {
        for pressed in [true, false] {
            self.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
        }
        self.settle();
    }

    fn type_text(&mut self, text: &str) {
        self.frame(vec![egui::Event::Text(text.to_owned())]);
        self.settle();
    }

    fn widget_center(&self, id: egui::Id) -> Pos2 {
        self.ctx
            .read_response(id)
            .unwrap_or_else(|| panic!("widget not painted:\n{}", self.last_text))
            .rect
            .center()
    }

    fn choose(&mut self, item: MenuItem) {
        let at = self.widget_center(menu_item_id(scope(), item));
        self.click_at(at, egui::PointerButton::Primary);
    }

    fn dialog_action(&mut self, action: &str) {
        // Longer than the delete action waits before it acts.
        for _ in 0..6 {
            self.time += 0.1;
            self.settle();
        }
        let at = self.widget_center(dialog_action_id(scope(), action));
        self.click_at(at, egui::PointerButton::Primary);
    }

    fn stage(&self) -> Option<DeleteStage> {
        self.ops.dialog().map(|dialog| dialog.stage())
    }

    fn name_and_enter(&mut self, name: &str) {
        self.frame(vec![egui::Event::Key {
            key: Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        }]);
        self.type_text(name);
        self.key(Key::Enter);
    }

    fn sent_of(&self, wanted: fn(&Operation) -> bool) -> Vec<Operation> {
        self.sent
            .iter()
            .filter(|operation| wanted(operation))
            .cloned()
            .collect()
    }
}

fn created(name: &str) -> Operation {
    Operation::FileOpResult {
        reply: FileOpReply::Done {
            done: FileOpWire::Created {
                path: RemotePath::new([b"/home/vscode/".as_slice(), name.as_bytes()].concat())
                    .unwrap(),
                directory: false,
            },
        },
    }
}

#[test]
fn rows_offer_five_items_and_the_empty_area_only_the_two_creates() {
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click("README.md");
    let menu = remote.ops.menu().expect("a menu on a remote file row");
    assert_eq!(menu.items().len(), 5);
    for item in menu.items() {
        assert!(remote.last_text.contains(item.label()), "{item:?}");
    }
    remote.key(Key::Escape);
    assert!(remote.ops.menu().is_none());
    remote.right_click("src");
    assert_eq!(remote.ops.menu().unwrap().items().len(), 5);
    remote.key(Key::Escape);
    remote.right_click_empty();
    assert_eq!(
        remote.ops.menu().unwrap().items(),
        [MenuItem::NewFile, MenuItem::NewFolder]
    );
}

#[test]
fn a_new_file_is_created_by_the_server_in_the_target_folder_and_reported_as_an_effect() {
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click_empty();
    remote.choose(MenuItem::NewFile);
    remote.name_and_enter("todo.md");
    // The frame the server receives names the folder and the name as fields.
    remote.serve(|_| Some(created("todo.md")));
    remote.settle();
    let creates = remote.sent_of(|op| matches!(op, Operation::FileCreate { .. }));
    assert_eq!(
        creates,
        [Operation::FileCreate {
            folder: path("/home/vscode"),
            name: "todo.md".into(),
            directory: false
        }]
    );
    assert!(remote.ops.inline().is_none(), "the field closed on success");
    assert!(remote.effects.iter().any(|effect| matches!(
        effect,
        TreeEffect::Created { path, kind: EntryKind::File } if path == Path::new("/home/vscode/todo.md")
    )));
}

#[test]
fn a_folder_is_created_in_the_clicked_folder_and_an_invalid_name_never_leaves_the_client() {
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click("src");
    remote.choose(MenuItem::NewFolder);
    remote.name_and_enter("a/b");
    assert!(
        remote
            .ops
            .inline()
            .and_then(|field| field.error())
            .is_some(),
        "the reason shows inline"
    );
    remote.serve(|_| None);
    assert!(remote
        .sent_of(|op| matches!(op, Operation::FileCreate { .. }))
        .is_empty());
    remote.name_and_enter("docs");
    remote.serve(|_| Some(created("docs")));
    remote.settle();
    assert!(matches!(
        remote.sent_of(|op| matches!(op, Operation::FileCreate { .. })).as_slice(),
        [Operation::FileCreate { folder, name, directory: true }] if folder == &path("/home/vscode/src") && name == "docs"
    ));
}

#[test]
fn a_name_the_server_refuses_keeps_the_field_open_with_the_reason() {
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click_empty();
    remote.choose(MenuItem::NewFile);
    remote.name_and_enter("notes.txt");
    remote.serve(|_| {
        Some(Operation::FileOpResult {
            reply: FileOpReply::Failed {
                reason: FileFailure::NameTaken,
            },
        })
    });
    remote.settle();
    let field = remote.ops.inline().expect("the field stays open");
    assert!(field.error().is_some_and(|error| error.contains("already")));
    assert!(!remote
        .effects
        .iter()
        .any(|effect| matches!(effect, TreeEffect::Created { .. })));
}

#[test]
fn rename_and_move_run_on_the_server_and_a_refusal_is_a_notice() {
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click("README.md");
    remote.choose(MenuItem::Rename);
    remote.name_and_enter("READ.md");
    remote.serve(|_| {
        Some(Operation::FileOpResult {
            reply: FileOpReply::Done {
                done: FileOpWire::Moved {
                    from: path("/home/vscode/README.md"),
                    to: path("/home/vscode/READ.md"),
                    directory: false,
                },
            },
        })
    });
    remote.settle();
    assert!(remote.sent.contains(&Operation::FileRename {
        path: path("/home/vscode/README.md"),
        name: "READ.md".into()
    }));
    assert!(remote.effects.iter().any(|effect| matches!(
        effect,
        TreeEffect::Moved { from, to } if from == Path::new("/home/vscode/README.md") && to == Path::new("/home/vscode/READ.md")
    )));
    // A drop onto a folder moves into it; a server refusal is a notice.
    let env_free_move = |remote: &mut Remote| {
        remote.ops.begin_drag(
            PathBuf::from("/home/vscode/notes.txt"),
            EntryKind::File,
            Pos2::ZERO,
        );
        remote.ops.update_drag(
            Pos2::ZERO,
            Some(DropVerdict::Target(PathBuf::from("/home/vscode/src"))),
        );
        remote.ops.finish_drag_remote(true);
    };
    env_free_move(&mut remote);
    remote.settle();
    remote.serve(|_| {
        Some(Operation::FileOpResult {
            reply: FileOpReply::Failed {
                reason: FileFailure::OutsideRoot,
            },
        })
    });
    remote.settle();
    assert!(remote.sent.contains(&Operation::FileMove {
        path: path("/home/vscode/notes.txt"),
        destination: path("/home/vscode/src")
    }));
    let notice = remote.ops.notice().expect("a notice for the refusal");
    assert!(
        notice.contains("notes.txt") && notice.contains("outside"),
        "{notice}"
    );
}

#[test]
fn delete_goes_straight_to_the_servers_determination_with_no_trash_question() {
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click("notes.txt");
    remote.choose(MenuItem::Delete);
    // No probe stage: the first stage is the determination, and a DeleteCheck
    // is the only thing sent.
    assert_eq!(remote.stage(), Some(DeleteStage::Determining));
    remote.serve(|_| None);
    assert!(matches!(
        remote.sent.last(),
        Some(Operation::DeleteCheck { path: p }) if p == &path("/home/vscode/notes.txt")
    ));
    let text = remote.last_text.to_lowercase();
    assert!(
        !text.contains("trash") && !text.contains("recycle"),
        "{text}"
    );
}

#[test]
fn a_recoverable_entry_gets_the_ordinary_confirmation_and_the_determination_repeats() {
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click("notes.txt");
    remote.choose(MenuItem::Delete);
    remote.serve(|request| match &request.operation {
        Operation::DeleteCheck { path } => Some(Operation::DeleteChecked {
            path: path.clone(),
            recoverable: true,
        }),
        _ => None,
    });
    remote.settle();
    assert_eq!(remote.stage(), Some(DeleteStage::Ordinary));
    assert!(
        !remote.last_text.to_lowercase().contains("permanent"),
        "{}",
        remote.last_text
    );
    remote.dialog_action("confirm");
    remote.serve(|request| match &request.operation {
        Operation::DeletePermanent { recheck, .. } => {
            assert!(
                *recheck,
                "an ordinary confirmation repeats the determination"
            );
            Some(Operation::DeleteResult {
                outcome: DeleteWire::Removed {
                    path: path("/home/vscode/notes.txt"),
                    removed: 1,
                },
            })
        }
        _ => None,
    });
    remote.settle();
    assert!(remote.ops.dialog().is_none());
    assert!(remote.effects.iter().any(|effect| matches!(
        effect,
        TreeEffect::Deleted { path } if path == Path::new("/home/vscode/notes.txt")
    )));
}

#[test]
fn an_entry_git_cannot_restore_states_that_the_deletion_is_permanent_and_cannot_be_undone() {
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click("notes.txt");
    remote.choose(MenuItem::Delete);
    remote.serve(|request| match &request.operation {
        Operation::DeleteCheck { path } => Some(Operation::DeleteChecked {
            path: path.clone(),
            recoverable: false,
        }),
        _ => None,
    });
    remote.settle();
    assert_eq!(remote.stage(), Some(DeleteStage::Permanent));
    let text = remote.last_text.to_lowercase();
    assert!(
        text.contains("permanent") && text.contains("cannot be undone"),
        "{text}"
    );
    assert!(remote.last_text.contains("Delete Permanently"));
    remote.dialog_action("confirm");
    remote.serve(|request| match &request.operation {
        Operation::DeletePermanent { recheck, .. } => {
            assert!(!*recheck);
            None
        }
        _ => None,
    });
    assert!(matches!(
        remote.sent.last(),
        Some(Operation::DeletePermanent { recheck: false, .. })
    ));
}

#[test]
fn a_failed_stale_lost_or_timed_out_determination_counts_as_not_recoverable() {
    // A refusal.
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click("notes.txt");
    remote.choose(MenuItem::Delete);
    remote.serve(|_| {
        Some(Operation::Error {
            code: ErrorCode::Unavailable,
        })
    });
    remote.settle();
    assert_eq!(remote.stage(), Some(DeleteStage::Permanent));
    // A timeout.
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click("notes.txt");
    remote.choose(MenuItem::Delete);
    remote.serve(|_| None);
    let _ = remote.workspace.expire(
        std::time::Instant::now()
            + made_remote::protocol::RPC_BOUND
            + std::time::Duration::from_secs(1),
    );
    // The timeout is reported through the lost list.
    remote.settle();
    assert_eq!(remote.stage(), Some(DeleteStage::Permanent));
    // A lost connection.
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click("notes.txt");
    remote.choose(MenuItem::Delete);
    remote.serve(|_| None);
    remote.workspace.disconnect();
    remote.settle();
    assert_eq!(remote.stage(), Some(DeleteStage::Permanent));
    // The permanent confirmation over the lost connection fails with the SSH
    // reason and nothing is queued for later.
    remote.dialog_action("confirm");
    remote.serve(|_| None);
    assert!(remote
        .sent_of(|op| matches!(op, Operation::DeletePermanent { .. }))
        .is_empty());
    let shown = remote
        .ops
        .notice()
        .map(str::to_owned)
        .unwrap_or_else(|| remote.last_text.clone());
    assert!(shown.contains("The SSH connection was lost"), "{shown}");
    assert_eq!(remote.workspace.connection(), ConnectionState::Disconnected);
}

#[test]
fn a_change_between_the_check_and_the_deletion_shows_the_permanent_confirmation() {
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click("notes.txt");
    remote.choose(MenuItem::Delete);
    remote.serve(|request| match &request.operation {
        Operation::DeleteCheck { path } => Some(Operation::DeleteChecked {
            path: path.clone(),
            recoverable: true,
        }),
        _ => None,
    });
    remote.settle();
    remote.dialog_action("confirm");
    remote.serve(|_| {
        Some(Operation::DeleteResult {
            outcome: DeleteWire::NoLongerRecoverable,
        })
    });
    remote.settle();
    assert_eq!(remote.stage(), Some(DeleteStage::Permanent));
    assert!(
        !remote
            .effects
            .iter()
            .any(|effect| matches!(effect, TreeEffect::Deleted { .. })),
        "nothing was removed"
    );
}

#[test]
fn a_deletion_that_fails_partway_says_part_of_the_entry_remains() {
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click("src");
    remote.choose(MenuItem::Delete);
    remote.serve(|request| match &request.operation {
        Operation::DeleteCheck { path } => Some(Operation::DeleteChecked {
            path: path.clone(),
            recoverable: false,
        }),
        _ => None,
    });
    remote.settle();
    remote.dialog_action("confirm");
    remote.serve(|_| {
        Some(Operation::DeleteResult {
            outcome: DeleteWire::Partial {
                removed: 3,
                failures: 1,
            },
        })
    });
    remote.settle();
    assert!(remote
        .ops
        .notice()
        .is_some_and(|notice| notice.contains("remains")));
    assert!(remote
        .effects
        .iter()
        .any(|effect| matches!(effect, TreeEffect::PartiallyDeleted { .. })));
}

#[test]
fn an_older_helper_disables_every_item_that_writes_with_the_neutral_reason_and_sends_nothing() {
    let mut remote = Remote::new(RemoteFeatures::default());
    remote.ops.set_unavailable(Some(NEEDS_UPDATED_HELPER));
    remote.right_click("README.md");
    assert!(remote.ops.menu().is_some());
    assert!(
        remote.last_text.contains(NEEDS_UPDATED_HELPER),
        "the menu says why: {}",
        remote.last_text
    );
    // Choosing an item does nothing.
    let at = remote.widget_center(menu_item_id(scope(), MenuItem::Rename));
    remote.click_at(at, egui::PointerButton::Primary);
    assert!(remote.ops.inline().is_none());
    remote.key(Key::Escape);
    // The keys give the reason instead of starting anything.
    remote
        .ops
        .begin_rename(PathBuf::from("/home/vscode/README.md"), EntryKind::File);
    assert!(remote.ops.inline().is_none());
    assert_eq!(remote.ops.notice(), Some(NEEDS_UPDATED_HELPER));
    remote.serve(|_| None);
    assert!(remote
        .sent
        .iter()
        .all(|operation| matches!(operation, Operation::List { .. })));
    // Nothing the program is called appears in the reason.
    for program in ["OpenCode", "Grok", "Claude"] {
        assert!(!NEEDS_UPDATED_HELPER.contains(program));
    }
}

#[test]
fn a_remote_delete_warns_when_it_would_throw_away_unsaved_edits() {
    let mut remote = Remote::new(Remote::all_features());
    remote.loses_unsaved = true;
    remote.right_click("notes.txt");
    remote.choose(MenuItem::Delete);
    remote.serve(|request| match &request.operation {
        Operation::DeleteCheck { path } => Some(Operation::DeleteChecked {
            path: path.clone(),
            recoverable: true,
        }),
        _ => None,
    });
    remote.settle();
    assert!(
        remote.last_text.to_lowercase().contains("unsaved"),
        "{}",
        remote.last_text
    );
}

// ── Exact remote paths (the display of a row never identifies it) ───────────

fn raw(name: &[u8]) -> RemotePath {
    RemotePath::new([b"/home/vscode/".as_slice(), name].concat()).unwrap()
}

#[test]
fn the_display_of_a_remote_path_is_injective_and_inverts_exactly() {
    use made_app::explorer_file_ops::{remote_display_path, remote_from_display};
    let names: Vec<&[u8]> = vec![
        b"plain.txt",
        b"report\xff.txt",
        b"report\xfe.txt",
        "report\u{FFFD}.txt".as_bytes(),
        b"report%FF.txt",
        b"report%25.txt",
        b"back\\slash",
        b"\xc3",
        b"\xc3\xa9",
    ];
    let mut seen = std::collections::HashMap::new();
    for name in names {
        let remote = RemotePath::new([b"/h/".as_slice(), name].concat()).unwrap();
        let display = remote_display_path(&remote);
        assert_eq!(
            remote_from_display(&display).as_ref(),
            Some(&remote),
            "{display:?} must give its exact path back"
        );
        if let Some(other) = seen.insert(display.clone(), remote.clone()) {
            panic!("{remote:?} and {other:?} share the display {display:?}");
        }
    }
}

#[test]
fn rows_that_display_alike_are_acted_on_by_their_own_exact_paths() {
    let names: [&[u8]; 3] = [
        b"report\xff.txt",
        b"report\xfe.txt",
        "report\u{FFFD}.txt".as_bytes(),
    ];
    let entries = names.iter().map(|n| (n.to_vec(), WireKind::File)).collect();
    let mut remote = Remote::with_entries(Remote::all_features(), entries);
    // The rows tell the three apart.
    for marker in ["report\\xff.txt", "report\\xfe.txt", "report\u{FFFD}.txt"] {
        assert!(
            remote.last_text.contains(marker),
            "{marker} in {}",
            remote.last_text
        );
    }
    // Delete exactly the \xff one.
    remote.right_click("report\\xff.txt");
    remote.choose(MenuItem::Delete);
    remote.serve(|request| match &request.operation {
        Operation::DeleteCheck { path } => Some(Operation::DeleteChecked {
            path: path.clone(),
            recoverable: false,
        }),
        _ => None,
    });
    remote.settle();
    remote.dialog_action("confirm");
    remote.serve(|_| None);
    let checks = remote.sent_of(|op| matches!(op, Operation::DeleteCheck { .. }));
    assert_eq!(
        checks,
        [Operation::DeleteCheck {
            path: raw(names[0])
        }]
    );
    let deletes = remote.sent_of(|op| matches!(op, Operation::DeletePermanent { .. }));
    assert_eq!(
        deletes,
        [Operation::DeletePermanent {
            path: raw(names[0]),
            recheck: false
        }]
    );
    // Rename exactly the \xfe one.
    remote.key(Key::Escape);
    remote.right_click("report\\xfe.txt");
    remote.choose(MenuItem::Rename);
    remote.name_and_enter("renamed.txt");
    remote.serve(|_| None);
    let renames = remote.sent_of(|op| matches!(op, Operation::FileRename { .. }));
    assert_eq!(
        renames,
        [Operation::FileRename {
            path: raw(names[1]),
            name: "renamed.txt".into()
        }]
    );
    // The literal U+FFFD name is never named by any request.
    assert!(!remote.sent.iter().any(|operation| match operation {
        Operation::DeleteCheck { path } | Operation::DeletePermanent { path, .. } => {
            path == &raw(names[2])
        }
        Operation::FileRename { path, .. } => path == &raw(names[2]),
        _ => false,
    }));
}

#[test]
fn creating_and_moving_under_a_non_utf8_folder_names_the_exact_paths() {
    use made_app::explorer_file_ops::{remote_display_path, remote_from_display};
    let folder: &[u8] = b"dir\xff";
    let entries = vec![
        (folder.to_vec(), WireKind::Directory),
        (b"file.txt".to_vec(), WireKind::File),
    ];
    let mut remote = Remote::with_entries(Remote::all_features(), entries);
    remote.right_click("dir\\xff");
    remote.choose(MenuItem::NewFile);
    remote.name_and_enter("new.txt");
    let created = RemotePath::new(b"/home/vscode/dir\xff/new.txt".to_vec()).unwrap();
    let reply = created.clone();
    remote.serve(move |_| {
        Some(Operation::FileOpResult {
            reply: FileOpReply::Done {
                done: FileOpWire::Created {
                    path: reply.clone(),
                    directory: false,
                },
            },
        })
    });
    remote.settle();
    assert!(remote.sent.contains(&Operation::FileCreate {
        folder: raw(folder),
        name: "new.txt".into(),
        directory: false
    }));
    // The effect carries a path that is exactly the created one.
    let effect_path = remote
        .effects
        .iter()
        .find_map(|effect| match effect {
            TreeEffect::Created { path, .. } => Some(path.clone()),
            _ => None,
        })
        .expect("a creation effect");
    assert_eq!(remote_from_display(&effect_path), Some(created));
    // A move into the same folder names both paths exactly.
    remote.ops.begin_drag(
        remote_display_path(&raw(b"file.txt")),
        EntryKind::File,
        Pos2::ZERO,
    );
    remote.ops.update_drag(
        Pos2::ZERO,
        Some(DropVerdict::Target(remote_display_path(&raw(folder)))),
    );
    remote.ops.finish_drag_remote(true);
    remote.settle();
    remote.serve(|_| None);
    assert!(remote.sent.contains(&Operation::FileMove {
        path: raw(b"file.txt"),
        destination: raw(folder)
    }));
}

// ── Roots, overflow and the local executor ──────────────────────────────────

#[test]
fn a_root_change_fails_what_is_in_flight_with_a_notice_and_resets_the_dialogs() {
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click_empty();
    remote.choose(MenuItem::NewFile);
    remote.name_and_enter("late.txt");
    remote.serve(|_| None);
    assert!(remote.ops.inline().is_some_and(|field| field.is_busy()));
    remote.right_click("notes.txt");
    remote.choose(MenuItem::Delete);
    assert!(remote.ops.dialog().is_some());
    remote.pump.root_changed(
        &mut remote.ops,
        "The folder changed before the server answered.",
    );
    assert!(remote.ops.inline().is_none());
    assert!(remote.ops.dialog().is_none());
    assert!(remote.ops.menu().is_none());
    let notice = remote.ops.notice().expect("the user is told");
    assert!(
        notice.contains("changed before the server answered"),
        "{notice}"
    );
    // Nothing of the old root is sent or answered afterwards.
    remote.settle();
    remote.serve(|_| None);
    assert!(remote.pump.is_idle());
}

#[test]
fn a_success_that_arrived_with_the_root_change_is_told_as_finished_before_the_change() {
    use made_app::explorer_file_ops::{ROOT_CHANGED_FINISHED, ROOT_CHANGED_UNANSWERED};
    use made_remote::protocol::{FileOpReply, FileOpWire};
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click_empty();
    remote.choose(MenuItem::NewFile);
    remote.name_and_enter("late.txt");
    // The server answered, and the answer is waiting to be applied when the
    // root changes.
    let root = remote.root.as_bytes().to_vec();
    remote.serve(move |request| match &request.operation {
        Operation::FileCreate { .. } => {
            let mut path = root.clone();
            path.extend_from_slice(b"/late.txt");
            Some(Operation::FileOpResult {
                reply: FileOpReply::Done {
                    done: FileOpWire::Created {
                        path: RemotePath::new(path).unwrap(),
                        directory: false,
                    },
                },
            })
        }
        _ => None,
    });
    assert!(!remote.results.is_empty(), "the answer is waiting");
    remote
        .pump
        .root_changed_after(&mut remote.ops, &mut remote.results);
    assert_eq!(remote.ops.notice(), Some(ROOT_CHANGED_FINISHED));
    assert!(remote.results.is_empty(), "the answer was used up");
    assert!(
        remote.ops.take_effects().is_empty(),
        "nothing of the old root is applied to the new tree"
    );
    assert!(remote.pump.is_idle());
    // What the server never answered is still told as unanswered.
    remote.right_click_empty();
    remote.choose(MenuItem::NewFile);
    remote.name_and_enter("never.txt");
    remote.serve(|_| None);
    remote
        .pump
        .root_changed_after(&mut remote.ops, &mut remote.results);
    assert_eq!(remote.ops.notice(), Some(ROOT_CHANGED_UNANSWERED));
}

#[test]
fn too_many_unapplied_results_fail_the_operations_instead_of_vanishing() {
    let mut remote = Remote::new(Remote::all_features());
    remote.right_click_empty();
    remote.choose(MenuItem::NewFile);
    remote.name_and_enter("late.txt");
    remote.serve(|_| None);
    remote
        .pump
        .fail_all(&mut remote.ops, "Too many answers arrived at once.");
    assert!(remote.ops.inline().is_none());
    assert!(remote
        .ops
        .notice()
        .is_some_and(|notice| notice.contains("Too many answers")));
    assert!(remote.pump.is_idle());
}

#[test]
fn a_remote_environment_never_runs_a_local_operation() {
    let temp = tempfile::tempdir().unwrap();
    let mut local = ExplorerFileOps::new(made_explorer::file_ops::NameRules::Posix);
    let env = made_app::explorer_file_ops::OpsEnv::for_remote().expect("a remote environment");
    local.begin_new(temp.path().to_path_buf(), EntryKind::File);
    local.set_inline_text("must-not-exist.txt");
    local.submit_inline(&env);
    std::thread::sleep(std::time::Duration::from_millis(200));
    local.poll(Some(&env));
    assert!(
        !temp.path().join("must-not-exist.txt").exists(),
        "the placeholder environment reached the local filesystem"
    );
    assert!(local.notice().is_some());
}

// ── Several rows at once ────────────────────────────────────────────────────

impl Remote {
    /// Select `names` together: a click, then a click with Cmd or Ctrl on each.
    fn select_several(&mut self, names: &[&str]) {
        for (at, name) in names.iter().enumerate() {
            if at > 0 {
                self.held = Modifiers::COMMAND;
            }
            let pos = self.name_pos(name);
            self.click_at(pos, egui::PointerButton::Primary);
        }
        self.held = Modifiers::NONE;
        self.settle();
    }

    /// Serve until nothing more is asked, as the frames go by.
    fn serve_all(&mut self, answer: impl Fn(&WireEnvelope) -> Option<Operation>) {
        for _ in 0..8 {
            self.serve(&answer);
            self.settle();
        }
    }
}

#[test]
fn several_remote_rows_are_checked_and_deleted_one_after_the_other() {
    let mut remote = Remote::new(Remote::all_features());
    remote.select_several(&["README.md", "notes.txt"]);
    assert_eq!(remote.ops.marks().len(), 2);
    remote.right_click("notes.txt");
    assert_eq!(
        remote.ops.menu().expect("a menu").items(),
        [MenuItem::Delete]
    );
    remote.choose(MenuItem::Delete);
    let answer = |request: &WireEnvelope| match &request.operation {
        Operation::DeleteCheck { path } => Some(Operation::DeleteChecked {
            path: path.clone(),
            recoverable: true,
        }),
        Operation::DeletePermanent { path, recheck } => {
            assert!(*recheck, "each entry is determined again");
            Some(Operation::DeleteResult {
                outcome: DeleteWire::Removed {
                    path: path.clone(),
                    removed: 1,
                },
            })
        }
        _ => None,
    };
    remote.serve_all(answer);
    assert_eq!(remote.stage(), Some(DeleteStage::Ordinary));
    assert!(remote.last_text.contains("2 items"), "{}", remote.last_text);
    assert!(
        remote
            .sent_of(|operation| matches!(operation, Operation::DeletePermanent { .. }))
            .is_empty(),
        "nothing is removed before the confirmation"
    );
    remote.dialog_action("confirm");
    remote.serve_all(answer);
    assert!(remote.ops.dialog().is_none());
    assert_eq!(remote.ops.notice(), None);
    for name in ["/home/vscode/README.md", "/home/vscode/notes.txt"] {
        assert!(
            remote.effects.contains(&TreeEffect::Deleted {
                path: PathBuf::from(name)
            }),
            "{name}: {:?}",
            remote.effects
        );
    }
}

#[test]
fn a_remote_batch_goes_on_after_its_dialog_is_closed_and_after_a_refusal() {
    let mut remote = Remote::new(Remote::all_features());
    remote.select_several(&["README.md", "notes.txt"]);
    remote.right_click("notes.txt");
    remote.choose(MenuItem::Delete);
    // One that cannot be restored decides for all.
    remote.serve_all(|request| match &request.operation {
        Operation::DeleteCheck { path } => Some(Operation::DeleteChecked {
            path: path.clone(),
            recoverable: false,
        }),
        _ => None,
    });
    assert_eq!(remote.stage(), Some(DeleteStage::Permanent));
    remote.dialog_action("confirm");
    assert_eq!(remote.stage(), Some(DeleteStage::Working));
    remote.dialog_action("cancel");
    assert!(remote.ops.dialog().is_none());
    remote.serve_all(|request| match &request.operation {
        Operation::DeletePermanent {
            path: entry,
            recheck,
        } => {
            assert!(!*recheck);
            Some(Operation::DeleteResult {
                outcome: if entry == &path("/home/vscode/README.md") {
                    DeleteWire::Refused {
                        reason: FileFailure::PermissionDenied,
                    }
                } else {
                    DeleteWire::Removed {
                        path: entry.clone(),
                        removed: 1,
                    }
                },
            })
        }
        _ => None,
    });
    assert_eq!(
        remote
            .sent_of(|operation| matches!(operation, Operation::DeletePermanent { .. }))
            .len(),
        2
    );
    let notice = remote.ops.notice().expect("the refusal is told");
    assert!(notice.contains("README.md"), "{notice}");
    assert!(remote.effects.contains(&TreeEffect::Deleted {
        path: PathBuf::from("/home/vscode/notes.txt")
    }));
}

#[test]
fn several_remote_rows_move_and_a_failure_is_told_once() {
    let mut remote = Remote::new(Remote::all_features());
    let env = made_app::explorer_file_ops::OpsEnv::for_remote().unwrap();
    let sources = ["README.md", "notes.txt"].map(|name| Path::new("/home/vscode").join(name));
    remote
        .ops
        .submit_moves(&env, &sources, Path::new("/home/vscode/src"));
    remote.settle();
    remote.serve_all(|request| match &request.operation {
        Operation::FileMove { .. } => Some(Operation::FileOpResult {
            reply: FileOpReply::Failed {
                reason: FileFailure::PermissionDenied,
            },
        }),
        _ => None,
    });
    assert_eq!(
        remote
            .sent_of(|operation| matches!(operation, Operation::FileMove { .. }))
            .len(),
        2
    );
    let notice = remote.ops.notice().expect("the failures are told");
    assert!(
        notice.contains("README.md") && notice.contains("One more item failed"),
        "{notice}"
    );
}

#[test]
fn copy_path_copies_the_servers_path_and_is_offered_on_an_older_helper() {
    let mut remote = Remote::with_entries(
        Remote::all_features(),
        vec![(b"50%.txt".to_vec(), WireKind::File)],
    );
    remote.ops.set_unavailable(Some(NEEDS_UPDATED_HELPER));
    remote.right_click("50%.txt");
    remote.choose(MenuItem::CopyPath);
    assert_eq!(remote.copied.as_deref(), Some("/home/vscode/50%.txt"));
    assert!(remote.ops.menu().is_none());
}
