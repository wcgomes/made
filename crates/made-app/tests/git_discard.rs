//! Undo in the git view (C1 and C2): which rows offer it, the inline question
//! with its check and cancel, the Undo all dialog, the order and the stopping
//! of the steps, and the texts of the results, painted headlessly through
//! egui.
//!
//! The rows come from porcelain status text through the same grouping the
//! git view uses, so a partially staged file, a rename and a conflict are what
//! git reports. Nothing here runs git or touches a trash: the steps are
//! driven by hand with the outcomes the discard core would answer.

mod app_harness;
mod git_pane;
mod git_repo;
mod painted;
mod private_home;
mod support;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Key, Modifiers};
use made_app::git_discard_view::{
    Ask, Checks, DialogChoice, DiscardIds, Discards, Effect, Place, RowRef, RowView, Section, Slot,
    Step, UntrackedOutcome, CANCEL_LABEL, CANNOT_UNDO, CONFIRM_LABEL, KEEPS_EDITS, STAGED_LOST,
    UNDO_ALL_CONFIRM, UNDO_ALL_LABEL, UNDO_ALL_TITLE, UNSAVED_NOTE,
};
use made_app::theme;
use made_app::worktree::{
    group_status, parse_porcelain_v1_z, record_states, DiscardKind, DiscardOutcome, DiscardReport,
    FileAfter, GitStatusSnapshot, PathOutcome, PathResult, RecordedState, SkipReason,
    DISCARD_FILE_FILTERS_MESSAGE,
};
use made_remote::git::COPY_LETTER;
use painted::output_text;

// ── Rows from porcelain status ──────────────────────────────────────────────

const TOP: &str = "/work";

/// The snapshot of `records` (porcelain `XY path`, a rename or copy followed
/// by its previous path) in a root that is the top level.
fn snapshot(records: &[&str]) -> GitStatusSnapshot {
    let mut text = records.join("\0");
    text.push('\0');
    group_status(
        &parse_porcelain_v1_z(text.as_bytes()),
        Path::new(TOP),
        Some(Path::new(TOP)),
    )
}

fn rows(records: &[&str]) -> Vec<RowView> {
    RowView::rows_of(&snapshot(records), &BTreeSet::new())
}

fn find<'a>(rows: &'a [RowView], section: Section, name: &str) -> &'a RowView {
    rows.iter()
        .find(|row| row.section == section && row.relative == Path::new(name))
        .unwrap_or_else(|| panic!("no {section:?} row {name}"))
}

fn discards(place: Place) -> Discards {
    let mut discards = Discards::new(place, false);
    discards.set_root(PathBuf::new());
    discards
}

/// The real recorded state of a file named `name` holding `content`, in a
/// temporary working tree. Reads and hashes only.
fn recorded(name: &str, content: &str) -> RecordedState {
    let dir = tempfile::tempdir().unwrap();
    let flat = name.replace(['/', '\\'], "_");
    std::fs::write(dir.path().join(&flat), content).unwrap();
    record_states(dir.path(), &[PathBuf::from(flat)]).remove(0)
}

/// What the interface calls the Trash here.
const TRASH: &str = if cfg!(windows) {
    "Recycle Bin"
} else {
    "Trash"
};

fn effects(discards: &mut Discards) -> Vec<Effect> {
    std::iter::from_fn(|| discards.take_effect()).collect()
}

/// The ticket of the single record effect that is waiting.
fn record_ticket(effects: &[Effect]) -> (made_app::git_discard_view::Ticket, Vec<PathBuf>) {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Record { ticket, paths } => Some((*ticket, paths.clone())),
            _ => None,
        })
        .expect("a record effect")
}

fn probe_ticket(effects: &[Effect]) -> (made_app::git_discard_view::Ticket, Vec<PathBuf>) {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::ProbeTrash { ticket, paths } => Some((*ticket, paths.clone())),
            _ => None,
        })
        .expect("a trash probe effect")
}

/// Open the inline question of `row`, answer what it waits for (the record,
/// and the trash when `trash` is given), and return it ready.
fn ask_ready(discards: &mut Discards, row: &RowView, trash: Option<bool>) {
    assert!(discards.ask(row), "the question did not open");
    let waiting = effects(discards);
    for effect in &waiting {
        match effect {
            Effect::Record { ticket, paths } => {
                let states = paths
                    .iter()
                    .map(|path| recorded(&path.to_string_lossy(), "recorded"))
                    .collect();
                discards.recorded(*ticket, states);
            }
            Effect::ProbeTrash { ticket, paths } => {
                discards.trash_known(*ticket, vec![trash.expect("a trash answer"); paths.len()]);
            }
            _ => {}
        }
    }
}

// ── Which rows offer Undo, and their names ──────────────────────────────────

/// Scenario `Undo actions appear on hover and focus` (rows), `Excluded rows`.
#[test]
fn rows_offer_undo_by_section_and_never_for_merge_directories_submodules_or_intent_to_add() {
    let submodule = PathBuf::from("/work/sub");
    let snapshot = snapshot(&[
        " M changed.txt",
        "M  staged.txt",
        "?? new.txt",
        "UU conflict.txt",
        "?? folder/",
        " M sub",
        "M  sub",
        " A planned.txt",
    ]);
    let rows = RowView::rows_of(&snapshot, &BTreeSet::from([submodule]));
    let offers = |section, name: &str| find(&rows, section, name).offers_undo();
    assert!(offers(Section::Changes, "changed.txt"));
    assert!(offers(Section::Staged, "staged.txt"));
    assert!(offers(Section::Untracked, "new.txt"));
    assert!(!offers(Section::Merge, "conflict.txt"), "Merge Changes");
    assert!(!offers(Section::Untracked, "folder"), "a directory row");
    assert!(!offers(Section::Changes, "sub"), "a submodule in Changes");
    assert!(
        offers(Section::Staged, "sub"),
        "a staged submodule unstages"
    );
    assert!(
        !offers(Section::Changes, "planned.txt"),
        "a path recorded only as intended to add"
    );
}

/// Scenario `Undo actions appear on hover and focus` (names).
#[test]
fn tooltips_and_accessible_names_say_what_undo_does_per_section() {
    let rows = rows(&[" M a.txt", "M  b.txt", "?? c.txt", "UU m.txt"]);
    assert_eq!(
        find(&rows, Section::Changes, "a.txt").undo_label().unwrap(),
        "Discard changes to a.txt"
    );
    assert_eq!(
        find(&rows, Section::Staged, "b.txt").undo_label().unwrap(),
        "Unstage b.txt"
    );
    assert_eq!(
        find(&rows, Section::Untracked, "c.txt")
            .undo_label()
            .unwrap(),
        "Delete c.txt"
    );
    assert_eq!(
        find(&rows, Section::Merge, "m.txt").undo_label(),
        None,
        "a conflicted row has no Undo to name"
    );
}

/// Names are sanitized in labels and questions: controls, bidi controls and
/// terminal escapes never reach the text.
#[test]
fn names_are_sanitized_in_labels_and_questions() {
    let rows = rows(&[" M evil\u{202e}gpj.txt", "?? tab\tname\u{1b}[2J"]);
    let changes = find(&rows, Section::Changes, "evil\u{202e}gpj.txt");
    let label = changes.undo_label().unwrap();
    assert_eq!(label, "Discard changes to evilgpj.txt");
    let untracked = rows
        .iter()
        .find(|row| row.section == Section::Untracked)
        .unwrap();
    let label = untracked.undo_label().unwrap();
    assert!(
        !label.contains('\u{1b}') && !label.contains('\t'),
        "{label:?}"
    );
    let question = Ask::Discard.question(&label);
    assert!(!question.text().contains('\u{202e}'));
}

#[cfg(unix)]
#[test]
fn unix_names_that_are_not_text_are_carried_as_bytes_and_offer_undo() {
    use std::os::unix::ffi::OsStrExt;
    let mut text = b" M bad-".to_vec();
    text.extend_from_slice(&[0xff, 0xfe]);
    text.extend_from_slice(b".txt\0 M good.txt\0");
    let snapshot = group_status(
        &parse_porcelain_v1_z(&text),
        Path::new(TOP),
        Some(Path::new(TOP)),
    );
    let rows = RowView::rows_of(&snapshot, &BTreeSet::new());
    let bad = rows
        .iter()
        .find(|row| row.relative.as_os_str().as_bytes().starts_with(b"bad-"))
        .unwrap();
    assert!(
        bad.offers_undo(),
        "Unix names are bytes: the name is carried"
    );
    assert!(find(&rows, Section::Changes, "good.txt").offers_undo());
}

#[test]
fn rows_whose_name_was_replaced_by_the_decoder_offer_no_undo() {
    // Where names are text, a name in other bytes was decoded with U+FFFD and
    // stands for no file; made-platform reports that through `exact_relative`.
    let snapshot = snapshot(&[" M ok.txt"]);
    let mut rows = RowView::rows_of(&snapshot, &BTreeSet::new());
    assert!(rows[0].offers_undo());
    rows[0].set_exact(false);
    assert!(!rows[0].offers_undo());
}

// ── Questions ───────────────────────────────────────────────────────────────

/// Scenario `Discard a modified file`, `Unstage keeps the working tree`,
/// `Delete an untracked file to the trash`, `Permanent deletion of an
/// untracked file` (the question texts).
#[test]
fn the_question_keeps_its_action_words_and_cuts_the_name_first() {
    assert_eq!(
        Ask::Discard.question("a.txt").text(),
        "Discard changes to a.txt?"
    );
    assert_eq!(Ask::Unstage.question("a.txt").text(), "Unstage a.txt?");
    assert_eq!(
        Ask::Trash { windows: false }.question("scratch.log").text(),
        "Move scratch.log to Trash?"
    );
    assert_eq!(
        Ask::Trash { windows: true }.question("scratch.log").text(),
        "Move scratch.log to Recycle Bin?"
    );
    assert_eq!(
        Ask::Permanent.question("scratch.log").text(),
        "Delete scratch.log permanently?"
    );
    let long = "x".repeat(300);
    let cut = Ask::Trash { windows: false }.question(&long).text();
    assert!(cut.starts_with("Move x"), "{cut}");
    assert!(cut.ends_with("… to Trash?"), "{cut}");
    assert!(cut.chars().count() < 100, "the name is bounded: {cut}");
    let cut = Ask::Discard.question(&long);
    assert_eq!(cut.lead(), "Discard changes to ");
    assert_eq!(cut.tail(), "?");
}

/// Scenario `Discard a modified file`, `Staged content that exists only in the
/// index`, `Discard of a file open with unsaved edits` (the `Confirm`
/// tooltips).
#[test]
fn confirm_tooltips_state_what_cannot_be_undone() {
    let mut rows = rows(&[" M a.txt", "M  b.txt", "A  c.txt", " D c.txt", "?? d.txt"]);
    let mut model = discards(Place::Local);
    let a = find(&rows, Section::Changes, "a.txt").clone();
    ask_ready(&mut model, &a, None);
    let view = model.inline().unwrap();
    assert_eq!(view.question.text(), "Discard changes to a.txt?");
    assert!(
        view.confirm_tooltip.ends_with(CANNOT_UNDO),
        "{}",
        view.confirm_tooltip
    );
    assert!(view.confirm_tooltip.starts_with(CONFIRM_LABEL));
    model.cancel();

    let b = find(&rows, Section::Staged, "b.txt").clone();
    ask_ready(&mut model, &b, None);
    let view = model.inline().unwrap();
    assert_eq!(view.question.text(), "Unstage b.txt?");
    assert_eq!(
        view.confirm_tooltip, CONFIRM_LABEL,
        "unstaging loses nothing"
    );
    model.cancel();

    // A staged addition whose working file was deleted: its staged content
    // exists only in the index.
    RowView::mark_missing(&mut rows);
    let c = find(&rows, Section::Staged, "c.txt").clone();
    assert!(c.working_missing);
    ask_ready(&mut model, &c, None);
    let view = model.inline().unwrap();
    assert!(
        view.confirm_tooltip.contains(STAGED_LOST),
        "{}",
        view.confirm_tooltip
    );
    model.cancel();

    let d = find(&rows, Section::Untracked, "d.txt").clone();
    ask_ready(&mut model, &d, Some(false));
    let view = model.inline().unwrap();
    assert_eq!(view.question.text(), "Delete d.txt permanently?");
    assert!(view.confirm_tooltip.ends_with(CANNOT_UNDO));
    model.cancel();

    ask_ready(&mut model, &d, Some(true));
    let view = model.inline().unwrap();
    assert_eq!(view.question.text(), "Move d.txt to Trash?");
    assert!(
        !view.confirm_tooltip.contains(CANNOT_UNDO),
        "a move to the trash can be undone there"
    );
}

/// Scenario `Discard of a file open with unsaved edits`.
#[test]
fn the_unsaved_edits_marker_follows_the_question_for_changes_and_untracked_only() {
    let rows = rows(&[" M a.txt", "M  a.txt", "?? n.txt"]);
    let mut model = discards(Place::Local);
    model.set_unsaved(BTreeSet::from([
        PathBuf::from("/work/a.txt"),
        PathBuf::from("/work/n.txt"),
    ]));
    let changes = find(&rows, Section::Changes, "a.txt").clone();
    ask_ready(&mut model, &changes, None);
    let view = model.inline().unwrap();
    assert!(view.unsaved);
    assert!(
        view.confirm_tooltip.contains(KEEPS_EDITS),
        "{}",
        view.confirm_tooltip
    );
    assert!(view.confirm_tooltip.contains(CANNOT_UNDO));
    model.cancel();

    let untracked = find(&rows, Section::Untracked, "n.txt").clone();
    ask_ready(&mut model, &untracked, Some(true));
    assert!(model.inline().unwrap().unsaved);
    assert!(model
        .inline()
        .unwrap()
        .confirm_tooltip
        .contains(KEEPS_EDITS));
    model.cancel();

    // Unstaging leaves the working-tree file alone.
    let staged = find(&rows, Section::Staged, "a.txt").clone();
    ask_ready(&mut model, &staged, None);
    let view = model.inline().unwrap();
    assert!(!view.unsaved);
    assert!(!view.confirm_tooltip.contains(KEEPS_EDITS));
}

/// Scenario `Partially staged file`: the two rows keep their own meanings.
#[test]
fn a_partially_staged_file_keeps_two_independent_rows() {
    let rows = rows(&["MM both.txt"]);
    let changes = find(&rows, Section::Changes, "both.txt");
    let staged = find(&rows, Section::Staged, "both.txt");
    assert_ne!(changes.row_ref(), staged.row_ref());
    assert_eq!(changes.undo_label().unwrap(), "Discard changes to both.txt");
    assert_eq!(staged.undo_label().unwrap(), "Unstage both.txt");

    let mut model = discards(Place::Local);
    ask_ready(&mut model, &changes.clone(), None);
    assert_eq!(model.inline().unwrap().row, changes.row_ref());
    model.confirm();
    let Some(Step::Restore(request)) = model.next_step() else {
        panic!("a restore");
    };
    assert_eq!(request.kind, DiscardKind::Restore);
    assert_eq!(request.targets.len(), 1);
    assert_eq!(request.targets[0].letter, 'M');

    let mut model = discards(Place::Local);
    ask_ready(&mut model, &staged.clone(), None);
    model.confirm();
    let Some(Step::Unstage(request)) = model.next_step() else {
        panic!("an unstage");
    };
    assert_eq!(request.kind, DiscardKind::Unstage);
    assert_eq!(request.targets[0].state, None, "an unstage records nothing");
}

// ── The inline state machine ────────────────────────────────────────────────

/// Scenario `Inline confirmation cancels`, and the check waiting for the
/// recorded state.
#[test]
fn confirm_waits_for_the_recorded_state_and_the_trash_answer() {
    let rows = rows(&[" M a.txt", "?? n.txt"]);
    let mut model = discards(Place::Local);

    let a = find(&rows, Section::Changes, "a.txt").clone();
    assert!(model.ask(&a));
    let waiting = effects(&mut model);
    let (ticket, paths) = record_ticket(&waiting);
    assert_eq!(paths, vec![PathBuf::from("a.txt")]);
    assert!(
        model.inline().unwrap().probing,
        "the state is being recorded"
    );
    assert!(!model.inline().unwrap().can_confirm);
    assert!(
        !model.confirm(),
        "Confirm before the state arrived acts on nothing"
    );
    assert!(model.next_step().is_none());
    model.recorded(ticket, vec![recorded("a.txt", "x")]);
    assert!(model.inline().unwrap().can_confirm);
    assert!(model.confirm());
    assert!(matches!(model.next_step(), Some(Step::Restore(_))));
    assert!(model.is_busy());
    let mut model = discards(Place::Local);

    // A local untracked file also waits for its trash.
    let n = find(&rows, Section::Untracked, "n.txt").clone();
    assert!(model.ask(&n));
    let waiting = effects(&mut model);
    let (record, _) = record_ticket(&waiting);
    let (probe, probed) = probe_ticket(&waiting);
    assert_eq!(probed, vec![PathBuf::from("/work/n.txt")]);
    model.recorded(record, vec![recorded("n.txt", "x")]);
    assert!(
        !model.inline().unwrap().can_confirm,
        "the trash is not known"
    );
    assert!(!model.confirm());
    model.trash_known(probe, vec![true]);
    assert!(model.inline().unwrap().can_confirm);
}

#[test]
fn an_answer_for_another_question_changes_nothing() {
    let rows = rows(&[" M a.txt", " M b.txt"]);
    let mut model = discards(Place::Local);
    let a = find(&rows, Section::Changes, "a.txt").clone();
    assert!(model.ask(&a));
    let (first, _) = record_ticket(&effects(&mut model));
    model.cancel();
    let b = find(&rows, Section::Changes, "b.txt").clone();
    assert!(model.ask(&b));
    let (second, _) = record_ticket(&effects(&mut model));
    assert_ne!(first, second, "asking again records anew");
    model.recorded(first, vec![recorded("a.txt", "old")]);
    assert!(
        !model.inline().unwrap().can_confirm,
        "a state recorded for a closed question is not this question's"
    );
}

#[test]
fn closing_a_question_tells_the_recorder_to_drop_its_state() {
    let rows = rows(&[" M a.txt"]);
    let mut model = discards(Place::Local);
    let a = find(&rows, Section::Changes, "a.txt").clone();
    assert!(model.ask(&a));
    let (ticket, _) = record_ticket(&effects(&mut model));
    model.cancel();
    assert!(model.inline().is_none());
    assert!(effects(&mut model)
        .iter()
        .any(|effect| matches!(effect, Effect::Close { ticket: closed } if *closed == ticket)));
}

/// Scenario `Permanent deletion of an untracked file`, `Trash found
/// unavailable after confirming`.
#[test]
fn ssh_and_unavailable_trash_ask_for_permanent_deletion_and_a_failed_move_falls_back() {
    let rows = rows(&["?? n.txt"]);
    let n = find(&rows, Section::Untracked, "n.txt").clone();

    let mut ssh = discards(Place::Ssh);
    assert!(ssh.ask(&n));
    let waiting = effects(&mut ssh);
    assert!(
        !waiting
            .iter()
            .any(|effect| matches!(effect, Effect::ProbeTrash { .. })),
        "an SSH workspace has no trash to probe"
    );
    let (ticket, _) = record_ticket(&waiting);
    ssh.recorded(ticket, vec![recorded("n.txt", "x")]);
    assert_eq!(
        ssh.inline().unwrap().question.text(),
        "Delete n.txt permanently?"
    );

    // The trash is found unavailable only after confirming.
    let mut local = discards(Place::Local);
    ask_ready(&mut local, &n, Some(true));
    assert_eq!(
        local.inline().unwrap().question.text(),
        "Move n.txt to Trash?"
    );
    assert!(local.confirm());
    let Some(Step::Delete { request, modes, .. }) = local.next_step() else {
        panic!("a deletion");
    };
    assert_eq!(request.targets.len(), 1);
    assert_eq!(modes, vec![made_app::git_discard_view::Mode::Trash]);
    local.deleted(vec![UntrackedOutcome::TrashUnavailable]);
    assert!(!local.is_busy(), "nothing runs: the row asks again");
    let again = local.inline().expect("the row asks again");
    assert_eq!(again.question.text(), "Delete n.txt permanently?");
    assert!(!again.can_confirm, "asking again records the state anew");
    assert!(!local.confirm());
    let (ticket, _) = record_ticket(&effects(&mut local));
    local.recorded(ticket, vec![recorded("n.txt", "x")]);
    assert!(
        local.result().is_none(),
        "nothing was removed, nothing to report"
    );
    assert!(local.confirm());
    let Some(Step::Delete { modes, .. }) = local.next_step() else {
        panic!("a deletion");
    };
    assert_eq!(modes, vec![made_app::git_discard_view::Mode::Permanent]);
}

/// Scenario `Excluded rows`: Undo cannot be asked on a row that offers none,
/// nor while another discard runs.
#[test]
fn undo_is_refused_on_excluded_rows_and_while_a_write_runs() {
    let rows = rows(&[" M a.txt", "UU c.txt", " M b.txt"]);
    let mut model = discards(Place::Local);
    assert!(!model.ask(find(&rows, Section::Merge, "c.txt")));
    let a = find(&rows, Section::Changes, "a.txt").clone();
    ask_ready(&mut model, &a, None);
    assert!(model.confirm());
    assert!(
        !model.ask(find(&rows, Section::Changes, "b.txt")),
        "one write at a time"
    );
    assert!(
        !model.open_undo_all(&rows),
        "no Undo all while a write runs"
    );
}

// ── Undo all: plan, counts and the dialog ───────────────────────────────────

fn mixed_rows() -> Vec<RowView> {
    rows(&[
        " M m1.txt",
        " M m2.txt",
        "A  staged-add.txt",
        "MM partial.txt",
        "?? u1.txt",
        "?? u2.txt",
        "?? u3.txt",
        "UU conflict.txt",
    ])
}

fn open_dialog(model: &mut Discards, rows: &[RowView]) -> made_app::git_discard_view::Ticket {
    assert!(model.open_undo_all(rows), "the dialog did not open");
    let waiting = effects(model);
    let ticket = waiting
        .iter()
        .find_map(|effect| match effect {
            Effect::Checks { ticket } => Some(*ticket),
            _ => None,
        })
        .expect("the checks are asked for");
    if let Some((record, paths)) = waiting.iter().find_map(|effect| match effect {
        Effect::Record { ticket, paths } => Some((*ticket, paths.clone())),
        _ => None,
    }) {
        let states = paths
            .iter()
            .map(|path| recorded(&path.to_string_lossy(), "recorded"))
            .collect();
        model.recorded(record, states);
    }
    if let Some((probe, paths)) = waiting.iter().find_map(|effect| match effect {
        Effect::ProbeTrash { ticket, paths } => Some((*ticket, paths.clone())),
        _ => None,
    }) {
        model.trash_known(probe, vec![true; paths.len()]);
    }
    assert!(waiting
        .iter()
        .any(|effect| matches!(effect, Effect::Checks { .. })));
    model.checks_done(ticket, Checks::Passed);
    ticket
}

/// Scenario `Undo all with mixed sections`.
#[test]
fn undo_all_counts_every_section_and_what_stays_unchanged() {
    let rows = mixed_rows();
    let mut model = discards(Place::Local);
    model.set_unsaved(BTreeSet::from([PathBuf::from("/work/m1.txt")]));
    open_dialog(&mut model, &rows);
    let dialog = model.dialog().unwrap();
    assert_eq!(dialog.title, UNDO_ALL_TITLE);
    assert_eq!(
        dialog.counts.changes, 3,
        "two modified and the partially staged file"
    );
    assert_eq!(
        dialog.counts.staged, 2,
        "the addition and the partially staged file"
    );
    assert_eq!(dialog.counts.trashed, 3);
    assert_eq!(dialog.counts.deleted, 0);
    assert_eq!(dialog.counts.unchanged, 1, "the conflicted file");
    let text = dialog.lines.join("\n");
    assert!(
        text.contains("Changes: 3 files restored to their staged content"),
        "{text}"
    );
    assert!(
        text.contains("Staged Changes: 2 files unstaged, their content kept in the working tree"),
        "{text}"
    );
    assert!(
        text.contains("Untracked: 3 files moved to the Trash"),
        "{text}"
    );
    assert!(text.contains("1 row left unchanged"), "{text}");
    assert!(
        dialog
            .warnings
            .iter()
            .any(|line| line.contains("cannot be recovered")),
        "{:?}",
        dialog.warnings
    );
    assert_eq!(dialog.unsaved, vec!["m1.txt".to_owned()]);
    assert!(
        dialog.unsaved_note.contains("editor keeps"),
        "{}",
        dialog.unsaved_note
    );
    assert!(dialog.can_confirm);
}

#[test]
fn undo_all_says_when_an_untracked_file_goes_to_the_recycle_bin_or_is_deleted_for_good() {
    let rows = rows(&["?? u1.txt", "?? u2.txt"]);
    let mut windows = Discards::new(Place::Local, true);
    windows.set_root(PathBuf::new());
    open_dialog(&mut windows, &rows);
    let text = windows.dialog().unwrap().lines.join("\n");
    assert!(
        text.contains("Untracked: 2 files moved to the Recycle Bin"),
        "{text}"
    );
    assert!(
        windows.dialog().unwrap().warnings.is_empty(),
        "a move to the trash loses nothing: {:?}",
        windows.dialog().unwrap().warnings
    );

    // Both kinds at once, as the trash can be usable for one file only.
    let mut both = discards(Place::Local);
    assert!(both.open_undo_all(&rows));
    let waiting = effects(&mut both);
    let (ticket, paths) = probe_ticket(&waiting);
    both.trash_known(ticket, vec![true, false]);
    let (record, record_paths) = record_ticket(&waiting);
    both.recorded(
        record,
        record_paths
            .iter()
            .map(|path| recorded(&path.to_string_lossy(), "x"))
            .collect(),
    );
    both.checks_done(record, Checks::Passed);
    assert_eq!(paths.len(), 2);
    let dialog = both.dialog().unwrap();
    assert_eq!((dialog.counts.trashed, dialog.counts.deleted), (1, 1));
    let text = dialog.lines.join("\n");
    assert!(
        text.contains("Untracked: 1 file moved to the Trash, 1 deleted permanently"),
        "{text}"
    );
    assert!(dialog
        .warnings
        .iter()
        .any(|line| line.contains("cannot be recovered")));
}

/// Scenario `Undo all on an SSH workspace states permanence`.
#[test]
fn undo_all_on_ssh_states_permanence_on_the_server() {
    let rows = rows(&[" M m.txt", "?? u1.txt", "?? u2.txt"]);
    let mut model = discards(Place::Ssh);
    open_dialog(&mut model, &rows);
    let dialog = model.dialog().unwrap();
    let text = dialog.lines.join("\n");
    assert!(
        text.contains("Untracked: 2 files deleted permanently on the server"),
        "{text}"
    );
    assert!(dialog
        .warnings
        .iter()
        .any(|line| line.contains("cannot be recovered")));
    assert_eq!(dialog.counts.deleted, 2);
    assert_eq!(dialog.counts.trashed, 0);
}

/// `While the trash usability, the checks ... or the recording of the files'
/// states are pending, it MUST NOT offer Undo All.`
#[test]
fn undo_all_waits_for_the_recording_the_trash_and_the_checks() {
    let rows = rows(&[" M m.txt", "?? u.txt"]);
    let mut model = discards(Place::Local);
    assert!(model.open_undo_all(&rows));
    let waiting = effects(&mut model);
    let (ticket, paths) = record_ticket(&waiting);
    let (probe, _) = probe_ticket(&waiting);
    assert!(model.dialog().unwrap().pending);
    assert!(!model.dialog().unwrap().can_confirm);
    assert!(
        !model.confirm_undo_all(),
        "Undo All before the checks acts on nothing"
    );
    model.recorded(
        ticket,
        paths
            .iter()
            .map(|path| recorded(&path.to_string_lossy(), "x"))
            .collect(),
    );
    assert!(
        !model.dialog().unwrap().can_confirm,
        "the trash and the checks wait"
    );
    model.trash_known(probe, vec![true]);
    assert!(!model.dialog().unwrap().can_confirm, "the checks wait");
    model.checks_done(ticket, Checks::Passed);
    assert!(model.dialog().unwrap().can_confirm);
    assert!(!model.dialog().unwrap().pending);
}

/// `Repository-defined filters refuse a restore but not an unstage` (the dialog
/// part).
#[test]
fn a_filter_refusal_leaves_only_cancel_when_the_dialog_restores_files() {
    let rows = rows(&[" M m.txt", "M  s.txt"]);
    let mut model = discards(Place::Local);
    let ticket = open_dialog(&mut model, &rows);
    model.checks_done(
        ticket,
        Checks::RestoreRefused(DISCARD_FILE_FILTERS_MESSAGE.to_owned()),
    );
    let dialog = model.dialog().unwrap();
    assert!(!dialog.can_confirm);
    assert!(dialog.cancel_only);
    assert_eq!(
        dialog.refusal.as_deref(),
        Some(DISCARD_FILE_FILTERS_MESSAGE)
    );
    assert!(!model.confirm_undo_all());

    // Without a working-tree restore the filters are not in the way.
    let rows = rows_only_staged();
    let mut model = discards(Place::Local);
    let ticket = open_dialog(&mut model, &rows);
    model.checks_done(
        ticket,
        Checks::RestoreRefused(DISCARD_FILE_FILTERS_MESSAGE.to_owned()),
    );
    let dialog = model.dialog().unwrap();
    assert!(dialog.can_confirm);
    assert!(!dialog.cancel_only);
    assert!(dialog.refusal.is_none());
}

fn rows_only_staged() -> Vec<RowView> {
    rows(&["M  s.txt"])
}

#[test]
fn cancelling_the_dialog_changes_nothing_and_drops_what_was_recorded() {
    let rows = mixed_rows();
    let mut model = discards(Place::Local);
    let ticket = open_dialog(&mut model, &rows);
    model.cancel_undo_all();
    assert!(model.dialog().is_none());
    assert!(!model.is_busy());
    assert!(effects(&mut model)
        .iter()
        .any(|effect| matches!(effect, Effect::Close { ticket: closed } if *closed == ticket)));
    assert!(model.next_step().is_none());
}

#[test]
fn undo_all_is_offered_only_while_a_row_offers_undo() {
    assert!(RowView::any_undo(&mixed_rows()));
    assert!(!RowView::any_undo(&rows(&["UU c.txt", "?? folder/"])));
    assert!(!RowView::any_undo(&[]));
    let mut model = discards(Place::Local);
    assert!(
        !model.open_undo_all(&rows(&["UU c.txt"])),
        "nothing to undo opens no dialog"
    );
}

// ── The steps of an Undo all ────────────────────────────────────────────────

fn report(results: Vec<(&str, PathOutcome)>) -> DiscardOutcome {
    DiscardOutcome::Finished(DiscardReport {
        paths: results
            .into_iter()
            .map(|(path, outcome)| PathResult {
                path: PathBuf::from(path),
                outcome,
            })
            .collect(),
        message: None,
    })
}

fn confirmed_run(rows: &[RowView]) -> Discards {
    let mut model = discards(Place::Local);
    open_dialog(&mut model, rows);
    assert!(model.confirm_undo_all());
    model
}

/// `Undo All MUST act only on the rows listed ..., in this order`.
#[test]
fn undo_all_runs_restore_then_unstage_then_delete_and_each_step_names_its_rows() {
    let rows = mixed_rows();
    let mut model = confirmed_run(&rows);
    let Some(Step::Restore(restore)) = model.next_step() else {
        panic!("the restores come first");
    };
    assert_eq!(restore.kind, DiscardKind::Restore);
    let names: Vec<_> = restore.targets.iter().map(|t| t.path.clone()).collect();
    assert_eq!(
        names,
        vec![
            PathBuf::from("m1.txt"),
            PathBuf::from("m2.txt"),
            PathBuf::from("partial.txt")
        ]
    );
    assert!(restore.targets.iter().all(|target| target.state.is_some()));
    assert!(model.next_step().is_none(), "one step at a time");
    model.restored(report(
        names
            .iter()
            .map(|name| (name.to_str().unwrap(), PathOutcome::Done))
            .collect(),
    ));

    let Some(Step::Unstage(unstage)) = model.next_step() else {
        panic!("then the unstages");
    };
    assert_eq!(unstage.kind, DiscardKind::Unstage);
    let names: Vec<_> = unstage.targets.iter().map(|t| t.path.clone()).collect();
    assert_eq!(
        names,
        vec![
            PathBuf::from("partial.txt"),
            PathBuf::from("staged-add.txt")
        ]
    );
    assert!(unstage.targets.iter().all(|target| target.state.is_none()));
    model.unstaged(report(vec![
        ("partial.txt", PathOutcome::Done),
        ("staged-add.txt", PathOutcome::Done),
    ]));

    let Some(Step::Delete { request, modes, .. }) = model.next_step() else {
        panic!("the deletions come last");
    };
    assert_eq!(request.targets.len(), 3);
    assert_eq!(modes.len(), 3);
    assert!(
        !request
            .targets
            .iter()
            .any(|target| target.path == Path::new("staged-add.txt")),
        "the file made untracked by the unstage was not confirmed as a row"
    );
    model.deleted(vec![UntrackedOutcome::Trashed; 3]);
    assert!(model.next_step().is_none());
    assert!(!model.is_busy());
    let result = model.result().expect("a result");
    assert!(result.is_complete());
}

/// Scenario `Undo all stops at a failed step`.
#[test]
fn a_failed_step_stops_the_later_steps_and_the_result_says_nothing_was_undone() {
    let rows = mixed_rows();
    let mut model = confirmed_run(&rows);
    let Some(Step::Restore(_)) = model.next_step() else {
        panic!("a restore");
    };
    model.restored(DiscardOutcome::Refused {
        message: "fatal: Unable to create '.git/index.lock': File exists.".to_owned(),
    });
    assert!(
        model.next_step().is_none(),
        "nothing is unstaged or deleted"
    );
    assert!(!model.is_busy(), "the gate is released");
    let text = model.result().unwrap().lines().join("\n");
    assert!(
        text.contains("index.lock"),
        "git's message is shown: {text}"
    );
    assert!(text.contains("Staged Changes: not attempted"), "{text}");
    assert!(text.contains("Untracked: not attempted"), "{text}");
    assert!(!text.contains("Done"), "nothing was done: {text}");
}

#[test]
fn a_failed_unstage_stops_the_deletions_but_keeps_what_was_restored() {
    let rows = mixed_rows();
    let mut model = confirmed_run(&rows);
    model.next_step();
    model.restored(report(vec![
        ("m1.txt", PathOutcome::Done),
        ("m2.txt", PathOutcome::Done),
        ("partial.txt", PathOutcome::Done),
    ]));
    model.next_step();
    model.unstaged(report(vec![
        ("partial.txt", PathOutcome::NotDone),
        ("staged-add.txt", PathOutcome::NotAttempted),
    ]));
    assert!(model.next_step().is_none());
    let text = model.result().unwrap().lines().join("\n");
    assert!(
        text.contains("Changes: 3 done"),
        "what was written stays done: {text}"
    );
    assert!(text.contains("Untracked: not attempted"), "{text}");
    assert!(text.contains("still staged"), "{text}");
}

/// `a path that is skipped ... is not a failed step`; `Skipped restore keeps its
/// staged change`.
#[test]
fn a_skipped_restore_keeps_the_staged_change_and_does_not_stop_later_steps() {
    let rows = rows(&[
        "MM skipped.txt",
        "MM fine.txt",
        "R  new.txt",
        "old.txt",
        " M new.txt",
    ]);
    let mut model = confirmed_run(&rows);
    let Some(Step::Restore(restore)) = model.next_step() else {
        panic!("a restore");
    };
    let names: Vec<_> = restore
        .targets
        .iter()
        .map(|t| t.path.to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["fine.txt", "new.txt", "skipped.txt"]);
    model.restored(report(vec![
        ("fine.txt", PathOutcome::Done),
        ("new.txt", PathOutcome::Skipped(SkipReason::MissingContent)),
        (
            "skipped.txt",
            PathOutcome::Skipped(SkipReason::MissingContent),
        ),
    ]));
    let Some(Step::Unstage(unstage)) = model.next_step() else {
        panic!("the skip is not a failure: the unstage runs");
    };
    let names: Vec<_> = unstage
        .targets
        .iter()
        .map(|t| t.path.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        vec!["fine.txt"],
        "the skipped file and the rename of the skipped file keep their staged change"
    );
    model.unstaged(report(vec![("fine.txt", PathOutcome::Done)]));
    assert!(model.next_step().is_none(), "no untracked rows");
    let text = model.result().unwrap().lines().join("\n");
    assert!(
        text.contains("skipped.txt") && text.contains(SkipReason::MissingContent.message()),
        "{text}"
    );
    assert!(
        text.contains("unstage was skipped because its restore was skipped"),
        "{text}"
    );
    assert!(
        text.contains("new.txt"),
        "the rename is reported as a pair: {text}"
    );
    assert!(!text.contains("old.txt"), "{text}");
}

#[test]
fn a_path_written_but_still_changed_is_not_unstaged_and_is_reported() {
    let rows = rows(&["MM kept.txt"]);
    let mut model = confirmed_run(&rows);
    model.next_step();
    model.restored(report(vec![("kept.txt", PathOutcome::StillChanged)]));
    assert!(
        model.next_step().is_none(),
        "its only unstage is held back; nothing else is left"
    );
    let text = model.result().unwrap().lines().join("\n");
    assert!(text.contains("still listed as changed"), "{text}");
    assert!(
        text.contains("unstage was skipped because git wrote it but it is still listed as changed"),
        "{text}"
    );
}

/// `A file that becomes untracked because it was unstaged MUST NOT be deleted`;
/// `a path that is both staged and untracked ... its Untracked row MUST be
/// skipped and reported`.
#[test]
fn a_file_removed_from_the_index_and_kept_on_disk_is_not_deleted_by_undo_all() {
    // `git rm --cached` of a file whose copy stays on disk: staged deletion
    // and untracked at once.
    let rows = rows(&["D  both.txt", "?? both.txt", "?? plain.txt"]);
    let mut model = confirmed_run(&rows);
    let Some(Step::Unstage(unstage)) = model.next_step() else {
        panic!("the unstage first");
    };
    assert_eq!(unstage.targets.len(), 1);
    model.unstaged(report(vec![("both.txt", PathOutcome::Done)]));
    let Some(Step::Delete { request, .. }) = model.next_step() else {
        panic!("a deletion");
    };
    let names: Vec<_> = request.targets.iter().map(|t| t.path.clone()).collect();
    assert_eq!(names, vec![PathBuf::from("plain.txt")]);
    model.deleted(vec![UntrackedOutcome::Trashed]);
    let text = model.result().unwrap().lines().join("\n");
    assert!(text.contains("both.txt"), "{text}");
    assert!(
        text.contains("tracked again because it was unstaged"),
        "{text}"
    );
}

/// `An untracked file whose move to the trash fails as unavailable MUST be kept
/// and reported`.
#[test]
fn trash_unavailable_files_are_kept_and_reported_in_undo_all() {
    let rows = rows(&["?? a.txt", "?? b.txt"]);
    let mut model = confirmed_run(&rows);
    let Some(Step::Delete { request, .. }) = model.next_step() else {
        panic!("a deletion");
    };
    assert_eq!(request.targets.len(), 2);
    model.deleted(vec![
        UntrackedOutcome::Trashed,
        UntrackedOutcome::TrashUnavailable,
    ]);
    let text = model.result().unwrap().lines().join("\n");
    assert!(text.contains("Untracked: 1 done"), "{text}");
    assert!(text.contains("b.txt"), "{text}");
    assert!(
        text.contains(
            "kept: the trash is not available and nothing is deleted permanently without asking"
        ),
        "{text}"
    );
}

/// `Scenario Written but still changed ...`, `changed since you asked`.
#[test]
fn skip_reasons_point_to_the_terminal_and_name_only_paths_inside_the_root() {
    // The explorer root is `inside` in the top level; rows are relative to it.
    let snapshot = group_status(
        &parse_porcelain_v1_z(b" M inside/a.txt\0 M inside/b.txt\0"),
        Path::new("/work/inside"),
        Some(Path::new("/work")),
    );
    let rows = RowView::rows_of(&snapshot, &BTreeSet::new());
    let mut model = Discards::new(Place::Local, false);
    model.set_root(PathBuf::from("inside"));
    model.set_unsaved(BTreeSet::new());
    open_dialog(&mut model, &rows);
    assert!(model.confirm_undo_all());
    let Some(Step::Restore(request)) = model.next_step() else {
        panic!("a restore");
    };
    assert_eq!(request.root, PathBuf::from("inside"));
    let paths: Vec<_> = request.targets.iter().map(|t| t.path.clone()).collect();
    assert_eq!(
        paths,
        vec![PathBuf::from("inside/a.txt"), PathBuf::from("inside/b.txt")],
        "the request carries top-level paths, byte for byte"
    );
    model.restored(report(vec![
        (
            "inside/a.txt",
            PathOutcome::Skipped(SkipReason::ChangedSinceAsked),
        ),
        ("outside/secret.txt", PathOutcome::Done),
    ]));
    let text = model.result().unwrap().lines().join("\n");
    assert!(text.contains("a.txt: changed since you asked"), "{text}");
    assert!(
        !text.contains("inside/"),
        "paths are shown inside the root: {text}"
    );
    assert!(
        !text.contains("secret.txt"),
        "a path outside the explorer root is never named: {text}"
    );
    for reason in [
        SkipReason::Submodule,
        SkipReason::MissingContent,
        SkipReason::OtherEntries,
        SkipReason::Unmerged,
    ] {
        assert!(
            reason.message().contains("terminal"),
            "{reason:?} points to the terminal"
        );
    }
}

// ── Results ─────────────────────────────────────────────────────────────────

/// `The result of every discard ... MUST say what was done, what was skipped and
/// what was not attempted ... a path whose outcome Made cannot establish MUST
/// be reported as unknown`.
#[test]
fn results_name_done_skipped_not_attempted_and_unknown_per_section() {
    let rows = rows(&[" M a.txt", " M b.txt", " M c.txt", " M d.txt", " M e.txt"]);
    let mut model = confirmed_run(&rows);
    model.next_step();
    model.restored(report(vec![
        ("a.txt", PathOutcome::Done),
        (
            "b.txt",
            PathOutcome::Skipped(SkipReason::NoLongerAsConfirmed),
        ),
        ("c.txt", PathOutcome::NotAttempted),
        ("d.txt", PathOutcome::Unknown),
        (
            "e.txt",
            PathOutcome::Incomplete {
                file: FileAfter::Removed,
                staged_readable: false,
            },
        ),
    ]));
    let lines = model.result().unwrap().lines();
    let text = lines.join("\n");
    assert!(
        text.contains("Changes: 1 done, 1 skipped, 1 not done, 1 not attempted, 1 unknown"),
        "{text}"
    );
    assert!(
        text.contains("b.txt: The change is no longer as you confirmed it, so it was left alone."),
        "{text}"
    );
    assert!(text.contains("c.txt: Not attempted."), "{text}");
    assert!(
        text.contains("d.txt: Made could not establish what happened to this file."),
        "{text}"
    );
    assert!(
        text.contains(
            "e.txt: The working-tree file was removed and not written again. Its staged content could not be read."
        ),
        "{text}"
    );
}

#[test]
fn the_incomplete_restore_wording_follows_the_file_and_its_staged_content() {
    for (file, readable, expect) in [
        (
            FileAfter::Removed,
            true,
            "removed and not written again. Its staged content is intact",
        ),
        (
            FileAfter::Emptied,
            true,
            "left empty. Its staged content is intact",
        ),
        (
            FileAfter::Changed,
            true,
            "changed but not restored. Its staged content is intact",
        ),
        (
            FileAfter::Removed,
            false,
            "removed and not written again. Its staged content could not be read",
        ),
        (
            FileAfter::Emptied,
            false,
            "left empty. Its staged content could not be read",
        ),
        (
            FileAfter::Changed,
            false,
            "changed but not restored. Its staged content could not be read",
        ),
    ] {
        let rows = rows(&[" M a.txt"]);
        let mut model = confirmed_run(&rows);
        model.next_step();
        model.restored(report(vec![(
            "a.txt",
            PathOutcome::Incomplete {
                file,
                staged_readable: readable,
            },
        )]));
        let text = model.result().unwrap().lines().join("\n");
        assert!(text.contains(expect), "{file:?} {readable}: {text}");
    }
}

#[test]
fn a_git_failure_message_is_sanitized_bounded_and_shown() {
    let rows = rows(&[" M a.txt"]);
    let mut model = confirmed_run(&rows);
    model.next_step();
    model.restored(DiscardOutcome::Refused {
        message: format!("fatal: \u{1b}[31mboom\u{202e}\n{}", "x".repeat(2000)),
    });
    let text = model.result().unwrap().lines().join("\n");
    assert!(text.contains("fatal:"), "{text}");
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{202e}'),
        "{text:?}"
    );
    assert!(text.chars().count() < 900, "the message is bounded");
}

#[test]
fn long_lists_are_shortened_to_counts_after_the_first_names() {
    let records: Vec<String> = (0..12).map(|n| format!(" M f{n:02}.txt")).collect();
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    let rows = rows(&records);
    let mut model = confirmed_run(&rows);
    model.next_step();
    model.restored(report(
        (0..12)
            .map(|n| {
                (
                    Box::leak(format!("f{n:02}.txt").into_boxed_str()) as &str,
                    PathOutcome::Skipped(SkipReason::Unreadable),
                )
            })
            .collect(),
    ));
    let lines = model.result().unwrap().lines();
    let text = lines.join("\n");
    assert!(text.contains("Changes: 12 skipped"), "{text}");
    assert!(text.contains("f00.txt"), "{text}");
    assert!(text.contains("and 7 more"), "{text}");
    assert!(!text.contains("f11.txt"), "the tail is a count: {text}");
}

#[test]
fn a_single_row_result_is_a_short_text_for_its_row_and_nothing_when_done() {
    let rows = rows(&[" M a.txt", " M b.txt"]);
    let mut model = discards(Place::Local);
    let a = find(&rows, Section::Changes, "a.txt").clone();
    ask_ready(&mut model, &a, None);
    assert!(model.confirm());
    model.next_step();
    model.restored(report(vec![("a.txt", PathOutcome::Done)]));
    let result = model.result().unwrap();
    assert!(result.is_complete());
    assert_eq!(result.row_text(), None, "the row disappears");

    let b = find(&rows, Section::Changes, "b.txt").clone();
    ask_ready(&mut model, &b, None);
    assert!(model.confirm());
    model.next_step();
    model.restored(report(vec![(
        "b.txt",
        PathOutcome::Skipped(SkipReason::ChangedSinceAsked),
    )]));
    let result = model.result().unwrap();
    assert_eq!(
        result.row_text().as_deref(),
        Some("changed since you asked")
    );
    let surface = model.surface(&|_: &RowRef| true);
    assert_eq!(
        surface.rows,
        vec![(b.row_ref(), "changed since you asked".to_owned())]
    );
    assert_eq!(surface.notice, None);
    let surface = model.surface(&|_: &RowRef| false);
    assert!(surface.rows.is_empty());
    assert_eq!(
        surface.notice.as_deref(),
        Some("b.txt: changed since you asked")
    );
    model.dismiss_result();
    assert!(model.result().is_none());
}

#[test]
fn an_unknown_outcome_after_an_internal_failure_releases_the_gate_and_asks_for_a_reread() {
    let rows = rows(&[" M a.txt"]);
    let mut model = confirmed_run(&rows);
    model.next_step();
    assert!(model.is_busy());
    model.restored(DiscardOutcome::Unknown {
        reason: "Something failed inside Made".to_owned(),
    });
    assert!(!model.is_busy());
    let text = model.result().unwrap().lines().join("\n");
    assert!(text.contains("unknown"), "{text}");
    assert!(model.result().unwrap().reread());
}

/// `Slow discard completes`.
#[test]
fn a_running_discard_reports_still_running_without_ending() {
    let rows = rows(&[" M a.txt"]);
    let mut model = confirmed_run(&rows);
    model.next_step();
    assert!(model.is_busy());
    assert!(!model.is_still_running());
    model.still_running();
    assert!(model.is_still_running());
    assert!(model.is_busy(), "git is never killed at a time limit");
}

// ── Requests carry the exact bytes ──────────────────────────────────────────

/// `A staged rename ... a copy row sent with letter C`.
#[test]
fn a_rename_unstages_both_paths_and_a_copy_is_sent_with_the_copy_letter() {
    let rows = rows(&["R  new.txt", "old.txt", "C  copy.txt", "orig.txt"]);
    let mut model = confirmed_run(&rows);
    let Some(Step::Unstage(request)) = model.next_step() else {
        panic!("an unstage");
    };
    let rename = request
        .targets
        .iter()
        .find(|target| target.path == Path::new("new.txt"))
        .unwrap();
    assert_eq!(rename.letter, 'R');
    assert_eq!(rename.original.as_deref(), Some(Path::new("old.txt")));
    let copy = request
        .targets
        .iter()
        .find(|target| target.path == Path::new("copy.txt"))
        .unwrap();
    assert_eq!(copy.letter, COPY_LETTER);
    assert_ne!(copy.letter, 'R', "a copy is never sent as a rename");
}

/// Duties of the caller of the reviewed core: the copy letter is `P`, a path
/// has one letter in one request, and the untracked guard belongs to one
/// confirmation, after the unstage.
#[test]
fn a_copy_passes_the_copy_letter_unchanged() {
    assert_eq!(COPY_LETTER, 'P');
    let rows = rows(&["C  copy.txt", "orig.txt"]);
    let mut model = confirmed_run(&rows);
    let Some(Step::Unstage(request)) = model.next_step() else {
        panic!("an unstage");
    };
    assert_eq!(request.targets[0].letter, 'P');
}

#[test]
fn a_path_has_one_letter_in_one_request() {
    // A staged rename's new path is also the previous path of nothing else; a
    // path that two rows of one section name is sent once.
    let mut rows = rows(&["M  a.txt", "M  b.txt"]);
    rows.push(rows[0].clone());
    let mut model = discards(Place::Local);
    open_dialog(&mut model, &rows);
    assert!(model.confirm_undo_all());
    let Some(Step::Unstage(request)) = model.next_step() else {
        panic!("an unstage");
    };
    let mut paths: Vec<_> = request.targets.iter().map(|t| t.path.clone()).collect();
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), request.targets.len(), "no path twice");
}

#[test]
fn each_confirmation_has_its_own_untracked_guard_that_comes_after_the_unstage() {
    let rows = rows(&["M  s.txt", "?? n.txt"]);
    let mut model = confirmed_run(&rows);
    assert!(matches!(model.next_step(), Some(Step::Unstage(_))));
    assert!(
        model.next_step().is_none(),
        "no deletion while the unstage runs"
    );
    model.unstaged(report(vec![("s.txt", PathOutcome::Done)]));
    let Some(Step::Delete {
        confirmation: first,
        ..
    }) = model.next_step()
    else {
        panic!("a deletion");
    };
    assert!(
        model.next_step().is_none(),
        "the deletion is handed out once"
    );
    model.deleted(vec![UntrackedOutcome::Trashed]);

    // Another confirmation of the same row is a new one.
    let rows = rows_untracked();
    let mut again = discards(Place::Local);
    ask_ready(&mut again, &rows[0], Some(true));
    assert!(again.confirm());
    let Some(Step::Delete {
        confirmation: second,
        ..
    }) = again.next_step()
    else {
        panic!("a deletion");
    };
    again.deleted(vec![UntrackedOutcome::TrashUnavailable]);
    let (ticket, _) = record_ticket(&effects(&mut again));
    again.recorded(ticket, vec![recorded("n.txt", "x")]);
    assert!(again.confirm());
    let Some(Step::Delete {
        confirmation: third,
        ..
    }) = again.next_step()
    else {
        panic!("a deletion");
    };
    assert_ne!(second, third, "the fallback is a new confirmation");
    let _ = first;
}

fn rows_untracked() -> Vec<RowView> {
    rows(&["?? n.txt"])
}

#[cfg(unix)]
#[test]
fn requests_use_the_exact_bytes_of_the_row_below_the_explorer_root() {
    use std::os::unix::ffi::OsStrExt;
    let mut text = b" M sub/odd-".to_vec();
    text.extend_from_slice(&[0xff, 0x01]);
    text.extend_from_slice(b".txt\0");
    let snapshot = group_status(
        &parse_porcelain_v1_z(&text),
        Path::new("/work/sub"),
        Some(Path::new("/work")),
    );
    let rows = RowView::rows_of(&snapshot, &BTreeSet::new());
    let mut model = Discards::new(Place::Local, false);
    model.set_root(PathBuf::from("sub"));
    let row = rows[0].clone();
    ask_ready(&mut model, &row, None);
    assert!(model.confirm());
    let Some(Step::Restore(request)) = model.next_step() else {
        panic!("a restore");
    };
    assert_eq!(request.root, PathBuf::from("sub"));
    let path = request.targets[0].path.as_os_str().as_bytes().to_vec();
    assert_eq!(path, b"sub/odd-\xff\x01.txt".to_vec());
}

#[test]
fn two_names_that_display_alike_stay_two_rows() {
    // Different bytes, the same sanitized text.
    let rows = rows(&[" M a\u{200b}b.txt", " M ab.txt"]);
    let first = rows
        .iter()
        .find(|row| row.relative == Path::new("a\u{200b}b.txt"))
        .unwrap();
    let second = find(&rows, Section::Changes, "ab.txt");
    assert_eq!(first.undo_label(), second.undo_label());
    assert_ne!(first.row_ref(), second.row_ref());
}

// ── Painted: the row ────────────────────────────────────────────────────────

const ROW_HEIGHT: f32 = 24.0;
/// What the git view reserves at the right of a row for its status dot.
const DOT_RESERVE: f32 = 20.0;

/// Rows laid out like the git view lists them, painting what the module paints
/// for each and the stand-ins of what the view paints itself (its fill, its
/// path and its status dot).
struct Rows {
    ctx: egui::Context,
    model: Discards,
    rows: Vec<RowView>,
    ids: DiscardIds,
    width: f32,
    time: f64,
    /// Rows whose own activation fired, by index.
    activated: Vec<usize>,
    /// Where the module said the path text may reach, by row.
    text_right: Vec<f32>,
    replaced: Vec<bool>,
    left: Vec<f32>,
    busy_elsewhere: bool,
    /// The accessible names of what was clicked, in order.
    clicked: Vec<String>,
}

impl Rows {
    fn new(rows: Vec<RowView>, place: Place, width: f32) -> Self {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
        });
        let mut model = discards(place);
        model.set_unsaved(BTreeSet::new());
        let count = rows.len();
        let mut painted = Self {
            ctx,
            model,
            rows,
            ids: DiscardIds::new(egui::Id::unique("git-view")),
            width,
            time: 10.0,
            activated: Vec::new(),
            text_right: vec![0.0; count],
            replaced: vec![false; count],
            left: vec![0.0; count],
            busy_elsewhere: false,
            clicked: Vec::new(),
        };
        painted.settle();
        painted
    }

    fn row_id(index: usize) -> egui::Id {
        egui::Id::unique(("git-row", index))
    }

    fn row_rect(&self, index: usize) -> egui::Rect {
        egui::Rect::from_min_size(
            egui::pos2(0.0, 10.0 + index as f32 * (ROW_HEIGHT + 2.0)),
            egui::vec2(self.width, ROW_HEIGHT),
        )
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(self.width + 40.0, 400.0),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let ctx = self.ctx.clone();
        let mut output = ctx.run_ui(raw, |ui| {
            for index in 0..self.rows.len() {
                let rect = self.row_rect(index);
                let keyboard = Discards::keyboard_in_row(
                    &ctx,
                    &self.ids,
                    &self.rows[index].row_ref(),
                    Self::row_id(index),
                );
                let response = ui.interact(rect, Self::row_id(index), egui::Sense::click());
                if response.clicked() {
                    self.activated.push(index);
                }
                // Everything of the row is clipped to its rectangle, as the
                // git view's list clips to what it shows.
                let mut row_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                row_ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                let painter = row_ui.painter().clone();
                if response.hovered() {
                    painter.rect_filled(
                        rect.shrink2(egui::vec2(4.0, 0.0)),
                        egui::CornerRadius::same(6),
                        theme::BG_HOVER,
                    );
                }
                let dot = egui::pos2(rect.right() - 11.0, rect.center().y);
                painter.circle_filled(dot, 3.0, theme::WARNING);
                let slot = Slot {
                    rect,
                    text_left: rect.left() + 28.0,
                    controls_right: rect.right() - DOT_RESERVE,
                    row_id: Self::row_id(index),
                    keyboard,
                    gate_busy: self.busy_elsewhere,
                };
                let paint = self
                    .model
                    .row_ui(&mut row_ui, &self.ids, &self.rows[index], &slot);
                self.left[index] = paint.left;
                self.replaced[index] = paint.replaced;
                self.text_right[index] = paint.text_right;
                if !paint.replaced {
                    theme::paint_ellipsized_centered(
                        &painter,
                        slot.text_left,
                        rect.center().y,
                        self.rows[index].display_path(),
                        egui::FontId::proportional(12.5),
                        theme::TEXT_SECONDARY,
                        (paint.text_right - slot.text_left).max(1.0),
                    );
                }
            }
        });
        output.textures_delta.clear();
        for event in &output.platform_output.events {
            if let egui::output::OutputEvent::Clicked(info) = event {
                self.clicked.extend(info.label.clone());
            }
        }
        output
    }

    fn settle(&mut self) -> egui::FullOutput {
        self.frame(Vec::new());
        self.frame(Vec::new())
    }

    fn pointer_button(position: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn move_pointer(&mut self, position: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(position)]);
        self.settle();
    }

    fn hover_row(&mut self, index: usize) {
        let rect = self.row_rect(index);
        self.move_pointer(egui::pos2(rect.left() + 60.0, rect.center().y));
    }

    fn leave(&mut self) {
        self.frame(vec![egui::Event::PointerGone]);
        self.settle();
    }

    fn has_widget(&self, id: egui::Id) -> bool {
        self.ctx.read_response(id).is_some()
    }

    fn response(&self, id: egui::Id) -> egui::Response {
        self.ctx
            .read_response(id)
            .unwrap_or_else(|| panic!("widget {id:?} was not painted"))
    }

    /// Click `id` after it has been seen for longer than a confirming action
    /// waits before it acts.
    fn click(&mut self, id: egui::Id) {
        self.settle();
        for _ in 0..6 {
            self.time += 0.1;
            self.settle();
        }
        let position = self.response(id).rect.center();
        self.frame(vec![egui::Event::PointerMoved(position)]);
        self.frame(vec![Self::pointer_button(position, true)]);
        self.frame(vec![Self::pointer_button(position, false)]);
        self.settle();
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        for _ in 0..6 {
            self.time += 0.1;
            self.settle();
        }
        for pressed in [true, false] {
            self.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
        self.settle();
    }

    fn focus(&mut self, id: egui::Id) {
        self.ctx.memory_mut(|memory| memory.request_focus(id));
        self.settle();
    }

    fn has_focus(&self, id: egui::Id) -> bool {
        self.ctx.memory(|memory| memory.has_focus(id))
    }

    fn row_ref(&self, index: usize) -> RowRef {
        self.rows[index].row_ref()
    }

    fn undo(&self, index: usize) -> egui::Id {
        self.ids.undo(&self.row_ref(index))
    }

    fn confirm(&self, index: usize) -> egui::Id {
        self.ids.confirm(&self.row_ref(index))
    }

    fn cancel(&self, index: usize) -> egui::Id {
        self.ids.cancel(&self.row_ref(index))
    }

    /// Answer every effect the model waits for with a ready state.
    fn answer(&mut self, trash: bool) {
        for effect in effects(&mut self.model) {
            match effect {
                Effect::Record { ticket, paths } => {
                    let states = paths
                        .iter()
                        .map(|path| recorded(&path.to_string_lossy(), "x"))
                        .collect();
                    self.model.recorded(ticket, states);
                }
                Effect::ProbeTrash { ticket, paths } => {
                    self.model.trash_known(ticket, vec![trash; paths.len()]);
                }
                Effect::Checks { .. } | Effect::Close { .. } => {}
            }
        }
        self.settle();
    }

    fn text(&mut self) -> String {
        output_text(&self.settle())
    }
}

fn row_set() -> Vec<RowView> {
    rows(&[
        " M a.txt",   // 0 Changes
        "M  b.txt",   // 1 Staged
        "?? c.txt",   // 2 Untracked
        "UU d.txt",   // 3 Merge
        "?? folder/", // 4 directory
    ])
    .into_iter()
    .collect()
}

/// Rows in the order `row_set` lists them, whatever the grouping order.
fn ordered(rows: Vec<RowView>) -> Vec<RowView> {
    let order = ["a.txt", "b.txt", "c.txt", "d.txt", "folder"];
    order
        .iter()
        .map(|name| {
            rows.iter()
                .find(|row| row.relative == Path::new(name))
                .unwrap()
                .clone()
        })
        .collect()
}

fn painted_rows(place: Place) -> Rows {
    Rows::new(ordered(row_set()), place, 320.0)
}

/// Scenario `Undo actions appear on hover and focus`.
#[test]
fn the_undo_button_shows_only_on_hover_or_focus_and_only_on_rows_that_offer_it() {
    let mut rows = painted_rows(Place::Local);
    for index in 0..5 {
        assert!(!rows.has_widget(rows.undo(index)), "row {index} at rest");
    }
    for index in 0..5 {
        rows.hover_row(index);
        let offers = rows.rows[index].offers_undo();
        assert_eq!(
            rows.has_widget(rows.undo(index)),
            offers,
            "row {index} hovered"
        );
        rows.leave();
        assert!(!rows.has_widget(rows.undo(index)), "row {index} left");
    }
    // Keyboard focus on the row reveals it, as hover does.
    rows.focus(Rows::row_id(1));
    assert!(rows.has_widget(rows.undo(1)));
    assert!(!rows.has_widget(rows.undo(0)));
}

/// The names the button exposes.
#[test]
fn the_undo_button_has_its_tooltip_and_accessible_name() {
    let mut rows = painted_rows(Place::Local);
    for (index, name) in [
        (0, "Discard changes to a.txt"),
        (1, "Unstage b.txt"),
        (2, "Delete c.txt"),
    ] {
        rows.hover_row(index);
        let id = rows.undo(index);
        let position = rows.response(id).rect.center();
        rows.move_pointer(position);
        for _ in 0..4 {
            rows.frame(Vec::new());
        }
        let output = rows.frame(Vec::new());
        assert!(output_text(&output).contains(name), "{name}");
        rows.leave();
    }
}

/// `at least 24×24`, `before the status dot`, `the path text MUST truncate
/// before it rather than be covered`.
#[test]
fn the_undo_button_is_24_square_before_the_dot_and_the_path_truncates_before_it() {
    let mut rows = Rows::new(
        rows(&[" M a-very-long-directory-name/with/a/very-long-file-name-indeed.txt"]),
        Place::Local,
        260.0,
    );
    rows.hover_row(0);
    let button = rows.response(rows.undo(0)).rect;
    assert_eq!(button.size(), egui::vec2(24.0, 24.0));
    let row = rows.row_rect(0);
    assert!(
        button.right() <= row.right() - DOT_RESERVE + 0.5,
        "before the dot: {button:?} in {row:?}"
    );
    assert!(row.contains_rect(button), "inside the row");
    assert!(
        rows.text_right[0] <= button.left(),
        "the path stops at the button: {} vs {}",
        rows.text_right[0],
        button.left()
    );
    assert!(!rows.replaced[0]);
    // At rest the path may use the room the button takes when shown.
    rows.leave();
    assert!(rows.text_right[0] > button.left());
}

/// `Tab reaches it`, shown by its color and unclipped.
#[test]
fn tab_from_the_row_reaches_undo_and_shows_it_by_its_color_unclipped() {
    let mut rows = painted_rows(Place::Local);
    rows.focus(Rows::row_id(0));
    assert!(rows.has_focus(Rows::row_id(0)));
    rows.key(Key::Tab, Modifiers::NONE);
    assert!(
        rows.has_focus(rows.undo(0)),
        "Tab from the row reached Undo"
    );
    let button = rows.response(rows.undo(0)).rect;
    for _ in 0..12 {
        rows.settle();
    }
    let output = rows.settle();
    let row = rows.row_rect(0);
    assert_clipped_nowhere(&output, row);
    // Focus is told by the glyph's color, with no ring and no fill.
    assert_toned_without_box(&output, button, theme::TEXT_PRIMARY);
    // Enter on it asks the question; the row itself did not activate.
    rows.key(Key::Enter, Modifiers::NONE);
    assert!(rows.model.inline().is_some());
    assert!(rows.activated.is_empty(), "the row did not open anything");
}

/// No painted fill, ring or text of the row reaches beyond what is visible.
#[track_caller]
fn assert_clipped_nowhere(output: &egui::FullOutput, row: egui::Rect) {
    fn visit(shape: &egui::Shape, clip: egui::Rect, row: egui::Rect) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, clip, row)),
            shape => {
                let bounds = shape.visual_bounding_rect();
                if !bounds.is_finite() || bounds.width() == 0.0 {
                    return;
                }
                // Only what the row painted: shapes of the row's own band.
                if bounds.center().y < row.top() || bounds.center().y > row.bottom() {
                    return;
                }
                assert!(
                    clip.expand(0.01).contains_rect(bounds),
                    "{shape:?} reaches {bounds:?}, beyond its clip {clip:?}"
                );
                assert!(
                    row.expand(0.01).contains_rect(bounds),
                    "{shape:?} reaches {bounds:?}, beyond the row {row:?}"
                );
            }
        }
    }
    for clipped in &output.shapes {
        visit(&clipped.shape, clipped.clip_rect, row);
    }
}

/// `Activating it MUST NOT activate the row`.
#[test]
fn activating_undo_does_not_activate_the_row_and_cancel_leaves_everything() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(0);
    rows.click(rows.undo(0));
    assert!(rows.activated.is_empty(), "no diff or file view opens");
    assert!(rows.model.inline().is_some(), "the question opened");
    assert!(
        rows.clicked
            .contains(&"Discard changes to a.txt".to_owned()),
        "the accessible name of Undo: {:?}",
        rows.clicked
    );
    rows.click(rows.confirm(0));
    assert!(
        rows.clicked
            .iter()
            .any(|name| name == "Confirm. This cannot be undone."),
        "the accessible name of the check carries its warning: {:?}",
        rows.clicked
    );
    rows.answer(false);
    rows.click(rows.cancel(0));
    assert!(rows.clicked.contains(&CANCEL_LABEL.to_owned()));
    assert!(rows.model.inline().is_none());
    assert!(rows.activated.is_empty());
    assert!(!rows.model.is_busy());
}

/// `the inline confirmation painted in the row`, `keeping the row geometry`.
#[test]
fn the_question_replaces_the_row_text_inside_the_row_with_check_and_cancel() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(0);
    rows.click(rows.undo(0));
    rows.answer(false);
    let text = rows.text();
    assert!(text.contains("Discard changes to a.txt?"), "{text}");
    assert!(
        !text.contains("\na.txt\n"),
        "the path text is replaced: {text}"
    );
    assert!(rows.replaced[0]);
    let row = rows.row_rect(0);
    let confirm = rows.response(rows.confirm(0)).rect;
    let cancel = rows.response(rows.cancel(0)).rect;
    assert_eq!(confirm.size(), egui::vec2(24.0, 24.0));
    assert_eq!(cancel.size(), egui::vec2(24.0, 24.0));
    assert!(confirm.right() <= cancel.left(), "check, then x");
    assert!(row.contains_rect(confirm) && row.contains_rect(cancel));
    assert!(cancel.right() <= row.right() - DOT_RESERVE + 0.5);
    assert!(!rows.has_widget(rows.undo(0)), "Undo is replaced");
    let output = rows.settle();
    assert_clipped_nowhere(&output, row);
    // The rows around it are unchanged.
    assert_eq!(rows.row_rect(0).height(), ROW_HEIGHT);
}

/// `the name truncates first`.
#[test]
fn a_narrow_row_keeps_the_action_words_and_truncates_the_name() {
    let long = "a-name-that-is-much-too-long-for-a-narrow-row-".repeat(3);
    let mut rows = Rows::new(rows(&[&format!(" M {long}.txt")]), Place::Local, 250.0);
    rows.hover_row(0);
    rows.click(rows.undo(0));
    rows.answer(false);
    let output = rows.settle();
    let text = output_text(&output);
    assert!(text.contains("Discard changes to "), "{text}");
    assert!(text.contains('?'), "{text}");
    assert!(text.contains('…'), "the name was cut: {text}");
    let left = rows.response(rows.confirm(0)).rect.left();
    let shapes = text_bounds(&output, rows.row_rect(0));
    assert!(
        shapes.iter().all(|bounds| bounds.right() <= left + 0.5),
        "the question does not run under the buttons: {shapes:?} vs {left}"
    );
    assert_clipped_nowhere(&output, rows.row_rect(0));
}

fn text_bounds(output: &egui::FullOutput, row: egui::Rect) -> Vec<egui::Rect> {
    fn visit(shape: &egui::Shape, row: egui::Rect, found: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, row, found)),
            egui::Shape::Text(text) => {
                let bounds = text.visual_bounding_rect();
                // The dot reserve lies right of everything the module paints.
                if bounds.center().y >= row.top()
                    && bounds.center().y <= row.bottom()
                    && !text.galley.job.text.is_empty()
                {
                    found.push(bounds);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, row, &mut found);
    }
    found
}

/// The check and the cancel never act before the recorded state arrived.
#[test]
fn clicking_confirm_before_the_state_is_recorded_starts_nothing() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(0);
    rows.click(rows.undo(0));
    // The record is not answered yet.
    assert!(rows.model.inline().unwrap().probing);
    assert!(
        rows.has_widget(rows.confirm(0)),
        "the check is painted, disabled"
    );
    rows.click(rows.confirm(0));
    assert!(rows.model.next_step().is_none(), "nothing started");
    assert!(!rows.model.is_busy());
    assert!(rows.model.inline().is_some(), "the question stays");
    // Enter on the disabled check does nothing either.
    rows.key(Key::Enter, Modifiers::NONE);
    assert!(rows.model.next_step().is_none());
    // Cancel works at any time.
    rows.click(rows.cancel(0));
    assert!(rows.model.inline().is_none());
    // Once answered, the check acts.
    rows.hover_row(0);
    rows.click(rows.undo(0));
    rows.answer(false);
    rows.click(rows.confirm(0));
    assert!(matches!(rows.model.next_step(), Some(Step::Restore(_))));
}

/// The check starts focus on Cancel so a held Enter cannot confirm.
#[test]
fn keyboard_focus_starts_on_cancel_and_tab_order_is_check_then_cancel() {
    let mut rows = painted_rows(Place::Local);
    rows.focus(Rows::row_id(0));
    rows.key(Key::Tab, Modifiers::NONE);
    rows.key(Key::Enter, Modifiers::NONE);
    rows.answer(false);
    assert!(rows.model.inline().is_some());
    assert!(rows.has_focus(rows.cancel(0)), "the safe button has focus");
    rows.key(Key::Tab, Modifiers::SHIFT);
    assert!(
        rows.has_focus(rows.confirm(0)),
        "Shift+Tab reaches the check"
    );
    rows.key(Key::Enter, Modifiers::NONE);
    assert!(
        matches!(rows.model.next_step(), Some(Step::Restore(_))),
        "Enter on the check confirms"
    );
}

/// Scenario `Inline confirmation cancels`.
#[test]
fn cancel_escape_and_moving_focus_to_another_row_restore_the_row() {
    let mut rows = painted_rows(Place::Local);
    let start = |rows: &mut Rows| {
        rows.hover_row(0);
        rows.click(rows.undo(0));
        rows.answer(false);
        assert!(rows.model.inline().is_some());
    };
    start(&mut rows);
    rows.click(rows.cancel(0));
    assert!(rows.model.inline().is_none(), "Cancel");
    assert!(!rows.replaced[0]);

    start(&mut rows);
    rows.key(Key::Escape, Modifiers::NONE);
    assert!(rows.model.inline().is_none(), "Escape");

    start(&mut rows);
    rows.focus(Rows::row_id(1));
    assert!(rows.model.inline().is_none(), "focus moved to another row");
    assert!(!rows.model.is_busy());
    assert!(rows.model.next_step().is_none(), "nothing was changed");
}

#[test]
fn clicking_elsewhere_restores_the_row() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(0);
    rows.click(rows.undo(0));
    rows.answer(false);
    assert!(rows.has_focus(rows.cancel(0)));
    let nowhere = egui::pos2(rows.width + 20.0, 380.0);
    rows.frame(vec![egui::Event::PointerMoved(nowhere)]);
    rows.frame(vec![Rows::pointer_button(nowhere, true)]);
    rows.frame(vec![Rows::pointer_button(nowhere, false)]);
    rows.settle();
    assert!(rows.model.inline().is_none());
}

/// `Confirm` tooltips as painted.
#[test]
fn the_confirm_tooltip_is_painted_with_its_warning() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(0);
    rows.click(rows.undo(0));
    rows.answer(false);
    let position = rows.response(rows.confirm(0)).rect.center();
    rows.move_pointer(position);
    for _ in 0..4 {
        rows.frame(Vec::new());
    }
    let text = output_text(&rows.frame(Vec::new()));
    assert!(text.contains("Confirm. This cannot be undone."), "{text}");
}

/// `the row MUST also show unsaved edits after the question`.
#[test]
fn the_unsaved_edits_marker_is_painted_after_the_question() {
    let mut rows = painted_rows(Place::Local);
    rows.model
        .set_unsaved(BTreeSet::from([PathBuf::from("/work/a.txt")]));
    rows.hover_row(0);
    rows.click(rows.undo(0));
    rows.answer(false);
    let output = rows.settle();
    let positions = text_positions(&output);
    let question = positions
        .iter()
        .find(|(text, _)| text.contains("Discard changes to"))
        .expect("the question");
    let marker = positions
        .iter()
        .find(|(text, _)| text.contains(UNSAVED_NOTE))
        .expect("the unsaved edits marker");
    assert!(marker.1.x > question.1.x, "after the question");
    assert_clipped_nowhere(&output, rows.row_rect(0));
    // Not for a staged row, which leaves the working-tree file alone.
    rows.click(rows.cancel(0));
    rows.hover_row(1);
    rows.click(rows.undo(1));
    rows.answer(false);
    assert!(!rows.text().contains(UNSAVED_NOTE));
}

fn text_positions(output: &egui::FullOutput) -> Vec<(String, egui::Pos2)> {
    fn visit(shape: &egui::Shape, found: &mut Vec<(String, egui::Pos2)>) {
        match shape {
            egui::Shape::Text(text) => found.push((text.galley.job.text.clone(), text.pos)),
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

/// `its row ... MUST show a busy state; every other Undo button ... disabled`.
#[test]
fn a_running_discard_shows_busy_in_its_row_and_disables_every_other_undo() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(0);
    rows.click(rows.undo(0));
    rows.answer(false);
    rows.click(rows.confirm(0));
    assert!(matches!(rows.model.next_step(), Some(Step::Restore(_))));
    let text = rows.text();
    assert!(text.contains("Working…"), "{text}");
    assert!(!rows.has_widget(rows.confirm(0)), "the controls are gone");
    rows.model.still_running();
    assert!(rows.text().contains("Still running…"));
    // Another row's Undo is shown disabled and starts nothing.
    rows.hover_row(2);
    assert!(rows.has_widget(rows.undo(2)));
    rows.click(rows.undo(2));
    assert!(
        rows.model.inline().is_none(),
        "no second question while a write runs"
    );
    assert!(
        rows.activated.is_empty(),
        "a disabled Undo does not open the row either"
    );
    let output = rows.settle();
    assert_clipped_nowhere(&output, rows.row_rect(2));
}

#[test]
fn another_write_in_the_tab_disables_undo_too() {
    let mut rows = painted_rows(Place::Local);
    rows.busy_elsewhere = true;
    rows.hover_row(0);
    assert!(rows.has_widget(rows.undo(0)));
    rows.click(rows.undo(0));
    assert!(rows.model.inline().is_none());
    assert!(rows.model.next_step().is_none());
}

/// `A refusal, skip or failure MUST appear in its row while that row is
/// visible`.
#[test]
fn a_skip_appears_in_its_row_and_can_be_dismissed() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(0);
    rows.click(rows.undo(0));
    rows.answer(false);
    rows.click(rows.confirm(0));
    rows.model.next_step();
    rows.model.restored(report(vec![(
        "a.txt",
        PathOutcome::Skipped(SkipReason::ChangedSinceAsked),
    )]));
    let output = rows.settle();
    let text = output_text(&output);
    assert!(text.contains("changed since you asked"), "{text}");
    assert!(rows.replaced[0], "in the row, replacing its path text");
    assert_clipped_nowhere(&output, rows.row_rect(0));
    let dismiss = rows.ids.dismiss(&rows.row_ref(0));
    rows.click(dismiss);
    assert!(rows.model.result().is_none());
    assert!(!rows.replaced[0]);
}

#[test]
fn nothing_is_clipped_in_any_state_of_any_row_at_two_widths() {
    for width in [190.0_f32, 320.0] {
        let mut rows = Rows::new(ordered(row_set()), Place::Local, width);
        for index in 0..3 {
            rows.hover_row(index);
            assert_clipped_nowhere(&rows.settle(), rows.row_rect(index));
            rows.click(rows.undo(index));
            assert_clipped_nowhere(&rows.settle(), rows.row_rect(index));
            rows.answer(true);
            assert_clipped_nowhere(&rows.settle(), rows.row_rect(index));
            rows.focus(rows.confirm(index));
            assert_clipped_nowhere(&rows.settle(), rows.row_rect(index));
            rows.click(rows.cancel(index));
            rows.leave();
        }
    }
}

// ── Painted: the Undo all button and dialog ─────────────────────────────────

/// The Undo all header action and the dialog, in a window of `size`.
struct DialogView {
    ctx: egui::Context,
    model: Discards,
    ids: DiscardIds,
    size: egui::Vec2,
    time: f64,
    layout: theme::Layout,
    choice: Option<DialogChoice>,
    button_clicks: usize,
    dialog_rect: Option<egui::Rect>,
    busy_elsewhere: bool,
    /// A dialog of the app is over everything.
    covered: bool,
}

impl DialogView {
    fn new(size: egui::Vec2, place: Place) -> Self {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.interaction.tooltip_delay = 0.0;
        });
        Self {
            ctx,
            model: discards(place),
            ids: DiscardIds::new(egui::Id::unique("git-view")),
            size,
            time: 5.0,
            layout: theme::Layout::for_window(size.x, size.y),
            choice: None,
            button_clicks: 0,
            dialog_rect: None,
            busy_elsewhere: false,
            covered: false,
        }
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let ctx = self.ctx.clone();
        let mut output = ctx.run_ui(raw, |ui| {
            let body = egui::Rect::from_min_size(egui::Pos2::ZERO, self.size);
            let bar = egui::Rect::from_min_size(
                egui::pos2(self.size.x - 120.0, 4.0),
                egui::vec2(100.0, 28.0),
            );
            let mut bar_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(bar)
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
            );
            if self.model.undo_all_ui(
                &mut bar_ui,
                &self.ids,
                24.0,
                theme::BG_CARD,
                self.busy_elsewhere,
            ) {
                self.button_clicks += 1;
            }
            if self.model.dialog().is_some() {
                let mut dialog = self.model.dialog_ui(ui, body, &self.layout, &self.ids);
                if let Some(rect) = dialog.rect.take() {
                    self.dialog_rect = Some(rect);
                }
                if let Some(choice) = dialog.choice {
                    self.choice = Some(choice);
                }
            }
            if self.covered {
                egui::Modal::new(egui::Id::unique("over-all")).show(ui.ctx(), |ui| {
                    ui.label("over it all");
                });
            }
        });
        output.textures_delta.clear();
        output
    }

    fn settle(&mut self) -> egui::FullOutput {
        self.frame(Vec::new());
        self.frame(Vec::new())
    }

    fn answer(&mut self) {
        for effect in effects(&mut self.model) {
            match effect {
                Effect::Record { ticket, paths } => {
                    let states = paths
                        .iter()
                        .map(|path| recorded(&path.to_string_lossy(), "x"))
                        .collect();
                    self.model.recorded(ticket, states);
                }
                Effect::ProbeTrash { ticket, paths } => {
                    self.model.trash_known(ticket, vec![true; paths.len()]);
                }
                Effect::Checks { ticket } => self.model.checks_done(ticket, Checks::Passed),
                Effect::Close { .. } => {}
            }
        }
        self.settle();
    }

    /// Click `id` after it has been seen for longer than a confirming action
    /// waits before it acts.
    fn click(&mut self, id: egui::Id) {
        self.settle();
        for _ in 0..6 {
            self.time += 0.1;
            self.settle();
        }
        let position = self
            .ctx
            .read_response(id)
            .unwrap_or_else(|| panic!("{id:?} not painted"))
            .rect
            .center();
        self.frame(vec![egui::Event::PointerMoved(position)]);
        self.frame(vec![Rows::pointer_button(position, true)]);
        self.frame(vec![Rows::pointer_button(position, false)]);
        self.settle();
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        for _ in 0..6 {
            self.time += 0.1;
            self.settle();
        }
        for pressed in [true, false] {
            self.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
        self.settle();
    }

    fn has_focus(&self, id: egui::Id) -> bool {
        self.ctx.memory(|memory| memory.has_focus(id))
    }

    fn has_widget(&self, id: egui::Id) -> bool {
        self.ctx.read_response(id).is_some()
    }

    fn text(&mut self) -> String {
        output_text(&self.settle())
    }
}

/// `the explorer header MUST show an Undo all changes icon button ... absent
/// otherwise`.
#[test]
fn the_undo_all_button_opens_the_dialog_and_shows_busy_while_it_runs() {
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    view.model.set_rows(&mixed_rows());
    view.settle();
    assert!(view.has_widget(view.ids.undo_all()), "a row offers Undo");
    let size = view
        .ctx
        .read_response(view.ids.undo_all())
        .unwrap()
        .rect
        .size();
    assert_eq!(size, egui::vec2(24.0, 24.0), "at least 24 by 24");
    view.click(view.ids.undo_all());
    assert_eq!(view.button_clicks, 1);
    assert!(view.model.dialog().is_some(), "the caller opens the dialog");
}

#[test]
fn the_undo_all_button_is_absent_when_no_row_offers_undo_and_disabled_while_a_write_runs() {
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    view.model.set_rows(&rows(&["UU c.txt", "?? folder/"]));
    view.settle();
    assert!(!view.has_widget(view.ids.undo_all()), "absent");

    view.model.set_rows(&mixed_rows());
    view.busy_elsewhere = true;
    view.settle();
    assert!(view.has_widget(view.ids.undo_all()));
    view.click(view.ids.undo_all());
    assert_eq!(view.button_clicks, 0, "disabled: it starts nothing");
}

#[test]
fn the_undo_all_button_shows_busy_while_its_discard_runs() {
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    let rows = mixed_rows();
    view.model.set_rows(&rows);
    open_dialog(&mut view.model, &rows);
    assert!(view.model.confirm_undo_all());
    view.model.next_step();
    view.settle();
    assert!(view.model.undo_all_running());
    let hover = |view: &mut DialogView| {
        let position = view
            .ctx
            .read_response(view.ids.undo_all())
            .unwrap()
            .rect
            .center();
        view.frame(vec![egui::Event::PointerMoved(position)]);
        for _ in 0..4 {
            view.frame(Vec::new());
        }
        output_text(&view.frame(Vec::new()))
    };
    let tooltip = hover(&mut view);
    assert!(
        tooltip.contains(&format!("{UNDO_ALL_LABEL}: Working…")),
        "{tooltip}"
    );
    view.click(view.ids.undo_all());
    assert_eq!(view.button_clicks, 0);
    view.model.still_running();
    view.frame(vec![egui::Event::PointerGone]);
    view.settle();
    let tooltip = hover(&mut view);
    assert!(
        tooltip.contains(&format!("{UNDO_ALL_LABEL}: Still running…")),
        "{tooltip}"
    );
}

/// `titled Undo all changes?`, the lines, `Undo All` and `Cancel`.
#[test]
fn the_dialog_shows_its_title_counts_wording_and_two_buttons() {
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    let rows = mixed_rows();
    view.model
        .set_unsaved(BTreeSet::from([PathBuf::from("/work/m1.txt")]));
    assert!(view.model.open_undo_all(&rows));
    view.answer();
    let text = view.text();
    assert!(text.contains(UNDO_ALL_TITLE), "{text}");
    assert!(
        text.contains("Changes: 3 files restored to their staged content"),
        "{text}"
    );
    assert!(text.contains("Staged Changes: 2 files unstaged"), "{text}");
    assert!(
        text.contains("Untracked: 3 files moved to the Trash"),
        "{text}"
    );
    assert!(text.contains("1 row left unchanged"), "{text}");
    assert!(text.contains("cannot be recovered"), "{text}");
    assert!(
        text.contains("m1.txt"),
        "the open file with unsaved edits: {text}"
    );
    assert!(text.contains(UNDO_ALL_CONFIRM), "{text}");
    assert!(text.contains(CANCEL_LABEL), "{text}");
    let rect = view.dialog_rect.expect("the dialog painted");
    assert!(
        egui::Rect::from_min_size(egui::Pos2::ZERO, view.size).contains_rect(rect),
        "inside the window: {rect:?}"
    );
}

/// `with Escape choosing Cancel`; keyboard operation.
#[test]
fn the_dialog_is_keyboard_operable_and_escape_chooses_cancel() {
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    let rows = mixed_rows();
    assert!(view.model.open_undo_all(&rows));
    view.answer();
    assert!(
        view.has_focus(view.ids.dialog("cancel")),
        "focus starts on the safe button"
    );
    view.key(Key::Tab, Modifiers::SHIFT);
    assert!(
        view.has_focus(view.ids.dialog("confirm")) || view.has_focus(view.ids.dialog("cancel"))
    );
    view.key(Key::Escape, Modifiers::NONE);
    assert_eq!(view.choice.take(), Some(DialogChoice::Cancel));

    // Enter on Undo All confirms.
    view.ctx
        .memory_mut(|memory| memory.request_focus(view.ids.dialog("confirm")));
    view.settle();
    view.key(Key::Enter, Modifiers::NONE);
    assert_eq!(view.choice.take(), Some(DialogChoice::UndoAll));
}

#[test]
fn clicking_the_dialog_buttons_chooses() {
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    let rows = mixed_rows();
    assert!(view.model.open_undo_all(&rows));
    view.answer();
    view.click(view.ids.dialog("cancel"));
    assert_eq!(view.choice.take(), Some(DialogChoice::Cancel));
    view.click(view.ids.dialog("confirm"));
    assert_eq!(view.choice.take(), Some(DialogChoice::UndoAll));
}

/// `it MUST NOT offer Undo All` while checks are pending.
#[test]
fn undo_all_is_not_offered_while_the_checks_are_pending() {
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    let rows = mixed_rows();
    assert!(view.model.open_undo_all(&rows));
    view.settle();
    assert!(
        !view.has_widget(view.ids.dialog("confirm")) || !view.model.dialog().unwrap().can_confirm
    );
    view.click(view.ids.dialog("cancel"));
    assert_eq!(view.choice.take(), Some(DialogChoice::Cancel));
    assert!(
        view.text().contains("Checking"),
        "the dialog says what it waits for"
    );
    // Enter cannot reach a button that is not offered.
    view.key(Key::Enter, Modifiers::NONE);
    assert_ne!(view.choice, Some(DialogChoice::UndoAll));
}

/// `show the refusal reason and offer only Cancel`.
#[test]
fn a_filter_refusal_is_painted_with_only_cancel() {
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    let rows = rows(&[" M m.txt", "M  s.txt"]);
    assert!(view.model.open_undo_all(&rows));
    for effect in effects(&mut view.model) {
        match effect {
            Effect::Record { ticket, paths } => {
                let states = paths
                    .iter()
                    .map(|path| recorded(&path.to_string_lossy(), "x"))
                    .collect();
                view.model.recorded(ticket, states);
            }
            Effect::Checks { ticket } => view.model.checks_done(
                ticket,
                Checks::RestoreRefused(DISCARD_FILE_FILTERS_MESSAGE.to_owned()),
            ),
            _ => {}
        }
    }
    let text = view.text();
    assert!(text.contains(DISCARD_FILE_FILTERS_MESSAGE), "{text}");
    assert!(!view.has_widget(view.ids.dialog("confirm")), "no Undo All");
    assert!(view.has_widget(view.ids.dialog("cancel")));
    view.key(Key::Escape, Modifiers::NONE);
    assert_eq!(view.choice.take(), Some(DialogChoice::Cancel));
}

/// The dialog fits the smallest supported window with a long list, scrolls
/// instead of running past its card and clips no ring.
#[test]
fn the_dialog_fits_a_small_window_with_many_open_files() {
    let records: Vec<String> = (0..40)
        .map(|n| format!(" M open-file-number-{n:02}.txt"))
        .collect();
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    let rows = rows(&records);
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    view.model.set_unsaved(
        (0..40)
            .map(|n| PathBuf::from(format!("/work/open-file-number-{n:02}.txt")))
            .collect(),
    );
    assert!(view.model.open_undo_all(&rows));
    view.answer();
    let output = view.settle();
    let rect = view.dialog_rect.expect("the dialog painted");
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, view.size);
    assert!(window.contains_rect(rect), "{rect:?}");
    assert!(rect.height() <= window.height() - 16.0, "{rect:?}");
    for id in [view.ids.dialog("confirm"), view.ids.dialog("cancel")] {
        let button = view.ctx.read_response(id).unwrap().rect;
        assert!(
            rect.shrink(4.0).contains_rect(button.expand(3.0)),
            "the buttons and their rings lie inside the card: {button:?} in {rect:?}"
        );
        assert!(button.height() >= 24.0);
    }
    let _ = output;
    // At a narrow width as well.
    let mut narrow = DialogView::new(egui::vec2(360.0, 300.0), Place::Local);
    narrow.model.set_unsaved(BTreeSet::from([PathBuf::from(
        "/work/open-file-number-00.txt",
    )]));
    assert!(narrow.model.open_undo_all(&rows));
    narrow.answer();
    narrow.settle();
    let rect = narrow.dialog_rect.expect("the dialog painted");
    assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, narrow.size).contains_rect(rect));
}

// ── The git view of the explorer (C2.1, C2.2) ───────────────────────────────

use git_pane::GitPane;
use git_repo::{git, repo};
use made_app::worktree::{GROUP_CHANGES, GROUP_MERGE, GROUP_STAGED, GROUP_UNTRACKED};

/// Run git where a failure is an answer, as for a merge that conflicts.
fn git_try(dir: &Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Made Test")
        .env("GIT_AUTHOR_EMAIL", "made@example.invalid")
        .env("GIT_COMMITTER_NAME", "Made Test")
        .env("GIT_COMMITTER_EMAIL", "made@example.invalid")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// A repository with a modified file (`a.txt`), a staged one (`b.txt`), an
/// untracked one (`new.txt`), a conflicted one (`d.txt`) and an untracked
/// folder that is a repository of its own (`inner/`, a directory row).
fn view_repo(temp: &Path) -> PathBuf {
    let root = repo(
        temp,
        &[
            ("a.txt", b"base\n"),
            ("b.txt", b"base\n"),
            ("d.txt", b"base\n"),
        ],
    );
    git(&root, &["checkout", "-q", "-b", "other"]);
    fs::write(root.join("d.txt"), "other\n").unwrap();
    git(&root, &["commit", "-q", "-am", "other"]);
    git(&root, &["checkout", "-q", "main"]);
    fs::write(root.join("d.txt"), "main\n").unwrap();
    git(&root, &["commit", "-q", "-am", "main"]);
    assert!(!git_try(&root, &["merge", "other"]), "the merge conflicts");
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    fs::write(root.join("b.txt"), "staged\n").unwrap();
    git(&root, &["add", "b.txt"]);
    fs::write(root.join("new.txt"), "new\n").unwrap();
    fs::create_dir(root.join("inner")).unwrap();
    git(&root.join("inner"), &["init", "-q"]);
    fs::write(root.join("inner").join("f.txt"), "inner\n").unwrap();
    root
}

impl GitPane {
    fn discard_ids(&self) -> DiscardIds {
        self.h.pane.discard_ids()
    }

    fn has_widget(&self, id: egui::Id) -> bool {
        self.h.ctx.read_response(id).is_some()
    }

    /// The widget id of the git view row of `section` named `name`.
    fn git_row(&self, section: Section, name: &str) -> egui::Id {
        let rows = self.h.pane.discard_rows();
        let at = rows
            .iter()
            .position(|row| row.section == section && row.relative == Path::new(name))
            .unwrap_or_else(|| panic!("no {section:?} row {name}"));
        let index = rows[..at]
            .iter()
            .filter(|row| row.section == section)
            .count();
        self.h.pane.ui_scope().with((section.title(), index))
    }

    fn row_ref(&self, section: Section, name: &str) -> RowRef {
        self.h
            .pane
            .discard_rows()
            .iter()
            .find(|row| row.section == section && row.relative == Path::new(name))
            .unwrap_or_else(|| panic!("no {section:?} row {name}"))
            .row_ref()
    }

    fn undo_of(&self, section: Section, name: &str) -> egui::Id {
        self.discard_ids().undo(&self.row_ref(section, name))
    }

    /// Move the pointer over a row of the git view.
    fn hover_git_row(&mut self, section: Section, name: &str) {
        self.settle();
        let id = self.git_row(section, name);
        let rect = self.h.response(id).rect;
        self.frame(vec![egui::Event::PointerMoved(egui::pos2(
            rect.left() + 60.0,
            rect.center().y,
        ))]);
        self.settle();
    }

    fn leave(&mut self) {
        self.frame(vec![egui::Event::PointerGone]);
        self.settle();
    }

    fn focus(&mut self, id: egui::Id) {
        self.h.ctx.memory_mut(|memory| memory.request_focus(id));
        self.settle();
    }

    fn has_focus(&self, id: egui::Id) -> bool {
        self.h.ctx.memory(|memory| memory.has_focus(id))
    }

    /// Answer what the open question or dialog waits for, as the workbench
    /// does: the states of the files, the trash, the checks.
    fn answer_discard_effects(&mut self, trash_usable: bool) {
        while let Some(effect) = self.h.pane.discards_mut().take_effect() {
            match effect {
                Effect::Record { ticket, paths } => {
                    let states = record_states(&self.root, &paths);
                    self.h.pane.discards_mut().recorded(ticket, states);
                }
                Effect::ProbeTrash { ticket, paths } => {
                    self.h
                        .pane
                        .discards_mut()
                        .trash_known(ticket, vec![trash_usable; paths.len()]);
                }
                Effect::Checks { ticket } => {
                    self.h
                        .pane
                        .discards_mut()
                        .checks_done(ticket, Checks::Passed);
                }
                Effect::Close { .. } => {}
            }
        }
        self.settle();
    }

    fn ask_undo(&mut self, section: Section, name: &str) {
        self.hover_git_row(section, name);
        let id = self.undo_of(section, name);
        self.click(id);
    }

    fn row_rect(&self, section: Section, name: &str) -> egui::Rect {
        self.h.response(self.git_row(section, name)).rect
    }
}

/// Scenario `Undo actions appear on hover and focus`, `Excluded rows`,
/// `Undo button does not open the diff`.
#[test]
fn the_git_view_shows_undo_on_hover_and_focus_only_on_rows_that_offer_it() {
    if app_harness::isolated(
        "the_git_view_shows_undo_on_hover_and_focus_only_on_rows_that_offer_it",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = view_repo(temp.path());
    let mut pane = GitPane::new(&root);
    let rows = [
        (Section::Changes, "a.txt", true),
        (Section::Staged, "b.txt", true),
        (Section::Untracked, "new.txt", true),
        (Section::Merge, "d.txt", false),
        (Section::Untracked, "inner", false),
    ];
    for (section, name, _) in rows {
        assert!(
            !pane.has_widget(pane.undo_of(section, name)),
            "{name} at rest"
        );
    }
    for (section, name, offers) in rows {
        pane.hover_git_row(section, name);
        assert_eq!(
            pane.has_widget(pane.undo_of(section, name)),
            offers,
            "{name} hovered"
        );
        if offers {
            let button = pane.h.response(pane.undo_of(section, name)).rect;
            let row = pane.row_rect(section, name);
            assert_eq!(button.size(), egui::vec2(24.0, 24.0));
            assert!(row.contains_rect(button), "{button:?} in {row:?}");
            assert!(
                button.right() <= row.right() - 20.0 + 0.5,
                "before the status dot: {button:?} in {row:?}"
            );
        }
        pane.leave();
    }
    // Keyboard focus on the row reveals it too.
    pane.focus(pane.git_row(Section::Staged, "b.txt"));
    assert!(pane.has_widget(pane.undo_of(Section::Staged, "b.txt")));
    assert!(!pane.has_widget(pane.undo_of(Section::Changes, "a.txt")));
}

#[test]
fn the_git_view_names_each_undo_and_clicking_it_opens_no_diff() {
    if app_harness::isolated("the_git_view_names_each_undo_and_clicking_it_opens_no_diff") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = view_repo(temp.path());
    let mut pane = GitPane::new(&root);
    for (section, name, label) in [
        (Section::Changes, "a.txt", "Discard changes to a.txt"),
        (Section::Staged, "b.txt", "Unstage b.txt"),
        (Section::Untracked, "new.txt", "Delete new.txt"),
    ] {
        pane.hover_git_row(section, name);
        let id = pane.undo_of(section, name);
        let position = pane.h.response(id).rect.center();
        pane.frame(vec![egui::Event::PointerMoved(position)]);
        for _ in 0..4 {
            pane.frame(Vec::new());
        }
        let text = output_text(&pane.frame(Vec::new()));
        assert!(text.contains(label), "{label}: {text}");
        pane.click(id);
        assert!(pane.h.pane.diff_view().is_none(), "no diff opened");
        assert!(pane.h.pane.preview_path().is_none(), "no file view opened");
        assert!(pane.h.pane.discards().inline().is_some(), "{label}: asks");
        pane.answer_discard_effects(true);
        let cancel = pane.discard_ids().cancel(&pane.row_ref(section, name));
        pane.click(cancel);
        assert!(pane.h.pane.discards().inline().is_none());
        assert!(pane.h.pane.diff_view().is_none());
        pane.leave();
    }
}

/// `Tab reaches it`, shown by its color; `the path truncates before it`.
#[test]
fn tab_from_a_git_row_reaches_undo_shown_by_its_color_and_the_path_stops_before_it() {
    if app_harness::isolated(
        "tab_from_a_git_row_reaches_undo_shown_by_its_color_and_the_path_stops_before_it",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let long =
        "a-folder-with-a-long-name/another-long-folder-name/and-a-file-name-that-is-long.txt";
    let root = repo(temp.path(), &[(long, b"x")]);
    fs::write(root.join(long), "y").unwrap();
    let mut pane = GitPane::new(&root);
    let row_id = pane.git_row(Section::Changes, long);
    pane.focus(row_id);
    pane.key(Key::Tab, Modifiers::NONE);
    let undo = pane.undo_of(Section::Changes, long);
    assert!(pane.has_focus(undo), "Tab from the row reached Undo");
    let button = pane.h.response(undo).rect;
    for _ in 0..12 {
        pane.settle();
    }
    let output = pane.settle();
    assert_toned_without_box(&output, button, theme::TEXT_PRIMARY);
    // The path stops before the button.
    let shown = git_pane::positions(&output)
        .into_iter()
        .find(|(text, _)| text.contains("and-a-file-name"))
        .expect("the path is painted");
    let widths = text_bounds(&output, pane.row_rect(Section::Changes, long));
    assert!(
        widths
            .iter()
            .all(|bounds| bounds.right() <= button.left() + 0.5),
        "the path stays left of the button {button:?}: {widths:?} {shown:?}"
    );
    // Enter on it asks, and opens no diff.
    pane.key(Key::Enter, Modifiers::NONE);
    assert!(pane.h.pane.discards().inline().is_some());
    assert!(pane.h.pane.diff_view().is_none());
}

/// `the inline confirmation painted in the row`, `keeping the row geometry`.
#[test]
fn the_git_view_paints_the_question_in_the_row_with_check_and_cancel() {
    if app_harness::isolated("the_git_view_paints_the_question_in_the_row_with_check_and_cancel") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = view_repo(temp.path());
    let mut pane = GitPane::new(&root);
    let before = pane.row_rect(Section::Changes, "a.txt");
    pane.ask_undo(Section::Changes, "a.txt");
    pane.answer_discard_effects(true);
    let text = pane.text();
    assert!(text.contains("Discard changes to a.txt?"), "{text}");
    let row = pane.row_rect(Section::Changes, "a.txt");
    assert_eq!(row, before, "the row geometry is kept");
    let ids = pane.discard_ids();
    let reference = pane.row_ref(Section::Changes, "a.txt");
    let confirm = pane.h.response(ids.confirm(&reference)).rect;
    let cancel = pane.h.response(ids.cancel(&reference)).rect;
    assert!(row.contains_rect(confirm) && row.contains_rect(cancel));
    assert!(confirm.right() <= cancel.left());
    assert!(cancel.right() <= row.right() - 20.0 + 0.5);
    // Escape restores the row with nothing changed.
    pane.key(Key::Escape, Modifiers::NONE);
    assert!(pane.h.pane.discards().inline().is_none());
    assert!(!pane.text().contains("Discard changes to a.txt?"));
    // A staged row asks too, and so does an untracked one, by what it will do.
    pane.ask_undo(Section::Staged, "b.txt");
    pane.answer_discard_effects(true);
    assert!(pane.text().contains("Unstage b.txt?"));
    pane.key(Key::Escape, Modifiers::NONE);
    pane.ask_undo(Section::Untracked, "new.txt");
    pane.answer_discard_effects(true);
    assert!(pane.text().contains(&format!("Move new.txt to {TRASH}?")));
    pane.key(Key::Escape, Modifiers::NONE);
    pane.ask_undo(Section::Untracked, "new.txt");
    pane.answer_discard_effects(false);
    assert!(pane.text().contains("Delete new.txt permanently?"));
}

/// `Undo all changes shown on the first group's line only while a row offers
/// Undo`, `the header keeping only the view icons`.
#[test]
fn undo_all_shows_on_the_first_group_line_only_while_a_row_offers_undo() {
    if app_harness::isolated("undo_all_shows_on_the_first_group_line_only_while_a_row_offers_undo")
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    // Only a conflicted file and a repository folder: no row offers Undo.
    let root = repo(temp.path(), &[("d.txt", b"base\n")]);
    git(&root, &["checkout", "-q", "-b", "other"]);
    fs::write(root.join("d.txt"), "other\n").unwrap();
    git(&root, &["commit", "-q", "-am", "other"]);
    git(&root, &["checkout", "-q", "main"]);
    fs::write(root.join("d.txt"), "main\n").unwrap();
    git(&root, &["commit", "-q", "-am", "main"]);
    assert!(!git_try(&root, &["merge", "other"]));
    let mut pane = GitPane::new(&root);
    let ids = pane.discard_ids();
    assert!(!pane.has_widget(ids.undo_all()), "no row offers Undo");

    // A new modified file makes it appear.
    fs::write(root.join("e.txt"), "x").unwrap();
    pane.sync_status();
    pane.settle();
    assert!(pane.has_widget(ids.undo_all()));
    let button = pane.h.response(ids.undo_all()).rect;
    assert!(button.width() >= 24.0 && button.height() >= 24.0);
    let scope = pane.h.pane.ui_scope();
    let explorer_icon = pane.h.response(scope.with("explorer-view")).rect;
    let source_icon = pane.h.response(scope.with("source-control")).rect;
    assert!(
        button.top() >= explorer_icon.bottom(),
        "in the list, below the header: {button:?} {explorer_icon:?}"
    );
    assert!(
        (button.right() - (source_icon.right() + 4.0)).abs() < 0.5,
        "flush with the card's content edge, where the fetch control ends: {button:?} {source_icon:?}"
    );
    assert!(explorer_icon.right() <= source_icon.left());
    let names = pane.click_names_of(ids.undo_all());
    assert!(
        names.iter().any(|name| name == UNDO_ALL_LABEL),
        "its accessible name: {names:?}"
    );
    assert!(
        pane.h.pane.discards().dialog().is_some(),
        "it opens the dialog"
    );
    pane.key(Key::Escape, Modifiers::NONE);

    // The head line no longer stops for it and keeps its hover text.
    let head = pane.h.response(pane.h.pane.branch_ids().head()).rect;
    assert!(head.bottom() <= button.top(), "{head:?} above {button:?}");
    let position = head.center();
    pane.frame(vec![egui::Event::PointerMoved(position)]);
    for _ in 0..4 {
        pane.frame(Vec::new());
    }
    assert!(output_text(&pane.frame(Vec::new())).contains("Switch branch"));
}

impl GitPane {
    /// Click `id` and return the accessible names of what was clicked.
    fn click_names_of(&mut self, id: egui::Id) -> Vec<String> {
        self.settle();
        let position = self.h.response(id).rect.center();
        let mut names = Vec::new();
        for events in [
            vec![egui::Event::PointerMoved(position)],
            vec![Rows::pointer_button(position, true)],
            vec![Rows::pointer_button(position, false)],
        ] {
            let output = self.frame(events);
            for event in output.platform_output.events {
                if let egui::output::OutputEvent::Clicked(info) = event {
                    names.extend(info.label);
                }
            }
        }
        self.settle();
        names
    }
}

/// `the dialog's keyboard operation with Escape choosing Cancel`.
#[test]
fn the_git_view_dialog_is_keyboard_operable_and_escape_cancels() {
    if app_harness::isolated("the_git_view_dialog_is_keyboard_operable_and_escape_cancels") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = view_repo(temp.path());
    let mut pane = GitPane::new(&root);
    let ids = pane.discard_ids();
    pane.click(ids.undo_all());
    pane.answer_discard_effects(true);
    let text = pane.text();
    assert!(text.contains(UNDO_ALL_TITLE), "{text}");
    assert!(text.contains("cannot be recovered"), "{text}");
    assert!(
        pane.has_focus(ids.dialog("cancel")),
        "focus starts on the safe button"
    );
    for _ in 0..ARMING_FRAMES {
        pane.frame(Vec::new());
    }
    pane.key(Key::Tab, Modifiers::SHIFT);
    assert!(
        pane.has_focus(ids.dialog("confirm")),
        "Shift+Tab reaches Undo All"
    );
    pane.key(Key::Tab, Modifiers::NONE);
    assert!(
        pane.has_focus(ids.dialog("cancel")),
        "Tab returns to Cancel"
    );
    // Behind the scrim nothing answers: a click on a row opens no diff.
    pane.key(Key::Escape, Modifiers::NONE);
    assert!(pane.h.pane.discards().dialog().is_none(), "Escape cancels");
    assert!(!pane.h.pane.discards().is_busy(), "nothing was started");
    assert_eq!(
        fs::read_to_string(root.join("a.txt")).unwrap(),
        "edited\n",
        "nothing changed"
    );
}

#[test]
fn discard_controls_stay_closed_in_the_diff_and_the_file_tree() {
    if app_harness::isolated("discard_controls_stay_closed_in_the_diff_and_the_file_tree") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = view_repo(temp.path());
    let mut pane = GitPane::new(&root);
    // Open the diff of a modified file: no Undo, discard or unstage there.
    pane.click(pane.git_row(Section::Changes, "a.txt"));
    pane.pump_until(|pane| pane.h.pane.diff_view().is_some());
    let text = pane.text().to_lowercase();
    for word in ["undo", "discard", "unstage", "revert"] {
        assert!(!text.contains(word), "{word} in the diff: {text}");
    }
    // The file tree has none either.
    let scope = pane.h.pane.ui_scope();
    pane.click(scope.with("explorer-view"));
    pane.settle();
    let ids = pane.discard_ids();
    assert!(!pane.has_widget(ids.undo_all()));
    let text = pane.text().to_lowercase();
    for word in ["undo", "unstage", "revert"] {
        assert!(!text.contains(word), "{word} in the tree: {text}");
    }
    let _ = (GROUP_MERGE, GROUP_STAGED, GROUP_CHANGES, GROUP_UNTRACKED);
}

// ── The whole app: Undo through the workbench (C3.2) ────────────────────────

use std::sync::{Arc, Mutex};

use app_harness::AppHarness;
use made_app::WorkspaceId;
use made_platform::trash::{TrashError, TrashUsability};

/// A workspace on a real repository, in the git view, with a trash that moves
/// files to a folder of the test: nothing here ever reaches the real one.
struct Undo {
    app: AppHarness,
    id: WorkspaceId,
    trash: PathBuf,
    /// The paths the trash was asked for, in order.
    asked: Arc<Mutex<Vec<PathBuf>>>,
}

impl Undo {
    /// Open `workspace` (the repository or a folder of it) and show the git
    /// view. `trash` is where the fake trash puts what it takes.
    fn open(workspace: &Path, trash: &Path) -> Self {
        let mut app = AppHarness::empty(1280.0, 800.0);
        let id = app.open_workspace(workspace);
        app.wait_ready(id);
        app.pump_until(|app| app.workbench(id).worktree().is_some_and(|m| m.is_worktree));
        fs::create_dir_all(trash).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        {
            let destination = trash.to_path_buf();
            let record = Arc::clone(&asked);
            let workbench = app.model.workspace_mut(id).expect("workspace");
            let ops = workbench.explorer_mut().expect("explorer").file_ops_mut();
            ops.set_trash(Arc::new(move |path: &Path| {
                record.lock().unwrap().push(path.to_path_buf());
                let name = path.file_name().expect("a name");
                let mut target = destination.join(name);
                let mut count = 0;
                while target.exists() {
                    count += 1;
                    target = destination.join(format!("{}.{count}", name.to_string_lossy()));
                }
                fs::rename(path, &target).map_err(|error| TrashError::Unavailable {
                    path: path.to_path_buf(),
                    reason: error.to_string(),
                })
            }));
            ops.set_trash_usability(Arc::new(|_| TrashUsability::Usable));
        }
        let scope = app.explorer(id).ui_scope();
        app.click(scope.with("source-control"));
        app.pump_until(|app| {
            app.workbench(id)
                .explorer()
                .is_some_and(made_app::ExplorerPane::source_control_open)
        });
        let mut undo = Self {
            app,
            id,
            trash: trash.to_path_buf(),
            asked,
        };
        undo.rows_listed();
        undo
    }

    /// Wait until the git view lists rows Undo can act on.
    fn rows_listed(&mut self) {
        let id = self.id;
        self.app
            .pump_until(|app| !app.explorer(id).discard_rows().is_empty());
        self.app.settle();
    }

    fn explorer(&self) -> &made_app::ExplorerPane {
        self.app.explorer(self.id)
    }

    fn ids(&self) -> DiscardIds {
        self.explorer().discard_ids()
    }

    fn view_row(&self, section: Section, name: impl AsRef<Path>) -> &RowView {
        let name = name.as_ref();
        self.explorer()
            .discard_rows()
            .iter()
            .find(|row| row.section == section && row.relative == name)
            .unwrap_or_else(|| panic!("no {section:?} row {name:?}"))
    }

    fn has_row(&self, section: Section, name: &str) -> bool {
        self.explorer()
            .discard_rows()
            .iter()
            .any(|row| row.section == section && row.relative == Path::new(name))
    }

    /// Wait until a row is gone, which takes another read of the state: slow on
    /// a full machine.
    #[track_caller]
    fn row_gone(&mut self, section: Section, name: &str) {
        let id = self.id;
        self.app.pump_until(|app| {
            !app.explorer(id)
                .discard_rows()
                .iter()
                .any(|row| row.section == section && row.relative == Path::new(name))
        });
    }

    fn row_widget(&self, section: Section, name: impl AsRef<Path>) -> egui::Id {
        let name = name.as_ref();
        let rows = self.explorer().discard_rows();
        let at = rows
            .iter()
            .position(|row| row.section == section && row.relative == name)
            .unwrap_or_else(|| panic!("no {section:?} row {name:?}"));
        let index = rows[..at]
            .iter()
            .filter(|row| row.section == section)
            .count();
        self.explorer().ui_scope().with((section.title(), index))
    }

    fn widget_present(&self, id: egui::Id) -> bool {
        self.app.ctx.read_response(id).is_some()
    }

    /// Move the pointer over a row.
    fn hover(&mut self, section: Section, name: impl AsRef<Path>) {
        self.app.settle();
        let rect = self.app.response(self.row_widget(section, name)).rect;
        self.app
            .render_events(vec![egui::Event::PointerMoved(egui::pos2(
                rect.left() + 60.0,
                rect.center().y,
            ))]);
        self.app.settle();
    }

    /// Activate Undo on a row.
    fn ask(&mut self, section: Section, name: impl AsRef<Path>) {
        let name = name.as_ref();
        self.hover(section, name);
        let id = self.ids().undo(&self.view_row(section, name).row_ref());
        self.app.click(id);
        self.app.settle();
    }

    /// Press the check of the open question once it is enabled.
    fn confirm(&mut self) {
        let id = self.id;
        self.app.pump_until(|app| {
            app.explorer(id)
                .discards()
                .inline()
                .is_some_and(|inline| inline.can_confirm)
        });
        let row = self
            .explorer()
            .discards()
            .inline()
            .expect("an open question")
            .row;
        let confirm = self.ids().confirm(&row);
        self.app.click(confirm);
    }

    /// Wait until no discard runs and the git view has read the state again.
    fn finish(&mut self) {
        let id = self.id;
        self.app
            .pump_until(|app| !app.explorer(id).discards().is_busy());
        // The status is read again after a discard; let it land.
        for _ in 0..30 {
            self.app.render();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        self.app.settle();
    }

    /// Undo one row: ask, confirm and wait.
    fn undo(&mut self, section: Section, name: &str) {
        self.ask(section, name);
        self.confirm();
        self.finish();
    }

    fn open_undo_all(&mut self) {
        let id = self.ids().undo_all();
        self.app.click(id);
        let me = self.id;
        self.app.pump_until(|app| {
            app.explorer(me)
                .discards()
                .dialog()
                .is_some_and(|dialog| dialog.can_confirm || dialog.cancel_only)
        });
        self.app.settle();
    }

    fn click_dialog(&mut self, action: &str) {
        let id = self.ids().dialog(action);
        self.app.click(id);
    }

    fn text(&mut self) -> String {
        output_text(&self.app.settle())
    }

    /// What the trash probe answers for every file from now on.
    fn trash_usability(&mut self, usability: TrashUsability) {
        let id = self.id;
        let workbench = self.app.model.workspace_mut(id).expect("workspace");
        let ops = workbench.explorer_mut().expect("explorer").file_ops_mut();
        ops.set_trash_usability(Arc::new(move |_| usability));
    }

    /// A trash that reports itself unavailable for every move.
    fn trash_fails(&mut self) {
        let id = self.id;
        let workbench = self.app.model.workspace_mut(id).expect("workspace");
        let ops = workbench.explorer_mut().expect("explorer").file_ops_mut();
        ops.set_trash(Arc::new(|path: &Path| {
            Err(TrashError::Unavailable {
                path: path.to_path_buf(),
                reason: "no trash here".to_owned(),
            })
        }));
    }

    fn trashed(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.trash)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

/// A repository whose first commit holds `files` and nothing else.
fn plain(temp: &Path, files: &[(&str, &str)]) -> PathBuf {
    let files: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(name, content)| (*name, content.as_bytes()))
        .collect();
    repo(temp, &files)
}

/// The porcelain status of the repository, one line per entry, untrimmed.
fn status(root: &Path) -> Vec<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain=v1", "--untracked-files=all"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Scenario `Discard a modified file`, `Discard recreates a deleted file`,
/// `Open diff after a discard`.
#[test]
fn undo_restores_a_modified_and_a_deleted_file_and_changes_nothing_else() {
    if app_harness::isolated("undo_restores_a_modified_and_a_deleted_file_and_changes_nothing_else")
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(
        temp.path(),
        &[
            ("a.txt", "base\n"),
            ("b.txt", "base\n"),
            ("c.txt", "base\n"),
        ],
    );
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    fs::remove_file(root.join("b.txt")).unwrap();
    fs::write(root.join("c.txt"), "also edited\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));

    undo.ask(Section::Changes, "a.txt");
    let text = undo.text();
    assert!(text.contains("Discard changes to a.txt?"), "{text}");
    assert!(
        fs::read_to_string(root.join("a.txt")).unwrap() == "edited\n",
        "nothing before Confirm"
    );
    undo.confirm();
    undo.finish();
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "base\n");
    undo.row_gone(Section::Changes, "a.txt");

    undo.undo(Section::Changes, "b.txt");
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "base\n");
    assert_eq!(
        fs::read_to_string(root.join("c.txt")).unwrap(),
        "also edited\n",
        "no other file changed"
    );
    assert_eq!(status(&root), vec![" M c.txt".to_owned()]);
}

/// A repository that asks git for Windows line endings gets them: the restored
/// file is the same text with CRLF, which is neither a failure nor a change.
#[test]
fn undo_restores_crlf_where_the_repository_asks_for_it_and_reports_no_change() {
    if app_harness::isolated(
        "undo_restores_crlf_where_the_repository_asks_for_it_and_reports_no_change",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n")]);
    git(&root, &["config", "core.autocrlf", "true"]);
    fs::write(root.join("a.txt"), "edited\r\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));

    undo.undo(Section::Changes, "a.txt");

    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "base\r\n");
    let discards = undo.explorer().discards();
    assert_eq!(
        discards.result().map(|summary| summary.lines()),
        Some(vec!["Changes: 1 done".to_owned()]),
        "no failure is reported"
    );
    assert!(discards.inline().is_none(), "no refusal is shown");
    undo.row_gone(Section::Changes, "a.txt");
    assert!(status(&root).is_empty(), "{:?}", status(&root));
}

/// Scenario `Unstage keeps the working tree`.
#[test]
fn undo_unstages_additions_deletions_modifications_and_renames_keeping_the_files() {
    if app_harness::isolated(
        "undo_unstages_additions_deletions_modifications_and_renames_keeping_the_files",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(
        temp.path(),
        &[
            ("m.txt", "base\n"),
            ("del.txt", "base\n"),
            (
                "old.txt",
                "renamed content\nwith several lines\nso git sees a rename\n",
            ),
        ],
    );
    fs::write(root.join("m.txt"), "staged edit\n").unwrap();
    fs::write(root.join("add.txt"), "added\n").unwrap();
    git(&root, &["add", "m.txt", "add.txt"]);
    git(&root, &["rm", "-q", "del.txt"]);
    git(&root, &["mv", "old.txt", "new.txt"]);
    let mut undo = Undo::open(&root, &temp.path().join("trash"));

    undo.undo(Section::Staged, "m.txt");
    undo.undo(Section::Staged, "add.txt");
    undo.undo(Section::Staged, "del.txt");
    undo.undo(Section::Staged, "new.txt");

    assert_eq!(
        status(&root),
        vec![
            " D del.txt".to_owned(),
            " M m.txt".to_owned(),
            " D old.txt".to_owned(),
            "?? add.txt".to_owned(),
            "?? new.txt".to_owned(),
        ]
    );
    assert_eq!(
        fs::read_to_string(root.join("m.txt")).unwrap(),
        "staged edit\n"
    );
    assert_eq!(fs::read_to_string(root.join("add.txt")).unwrap(), "added\n");
    assert!(root.join("new.txt").exists() && !root.join("old.txt").exists());
}

/// Scenario `Partially staged file`.
#[test]
fn a_partially_staged_file_is_undone_one_meaning_at_a_time() {
    if app_harness::isolated("a_partially_staged_file_is_undone_one_meaning_at_a_time") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("p.txt", "one\n")]);
    fs::write(root.join("p.txt"), "one\ntwo\n").unwrap();
    git(&root, &["add", "p.txt"]);
    fs::write(root.join("p.txt"), "one\ntwo\nthree\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    assert!(undo.has_row(Section::Changes, "p.txt") && undo.has_row(Section::Staged, "p.txt"));

    // The "Changes" row discards only the unstaged edit.
    undo.undo(Section::Changes, "p.txt");
    assert_eq!(
        fs::read_to_string(root.join("p.txt")).unwrap(),
        "one\ntwo\n"
    );
    assert_eq!(status(&root), vec!["M  p.txt".to_owned()]);
    undo.row_gone(Section::Changes, "p.txt");
    assert!(undo.has_row(Section::Staged, "p.txt"));
}

#[test]
fn unstaging_a_partially_staged_file_leaves_both_changes_in_the_working_tree() {
    if app_harness::isolated(
        "unstaging_a_partially_staged_file_leaves_both_changes_in_the_working_tree",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("p.txt", "one\n")]);
    fs::write(root.join("p.txt"), "one\ntwo\n").unwrap();
    git(&root, &["add", "p.txt"]);
    fs::write(root.join("p.txt"), "one\ntwo\nthree\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));

    undo.undo(Section::Staged, "p.txt");
    assert_eq!(
        fs::read_to_string(root.join("p.txt")).unwrap(),
        "one\ntwo\nthree\n",
        "no working-tree byte changed"
    );
    assert_eq!(status(&root), vec![" M p.txt".to_owned()]);
}

/// Scenario `Delete an untracked file to the trash`, `Untracked folder of
/// files`, `Permanent deletion of an untracked file`.
#[test]
fn undo_moves_untracked_files_to_the_trash_or_deletes_them_and_keeps_folders() {
    if app_harness::isolated(
        "undo_moves_untracked_files_to_the_trash_or_deletes_them_and_keeps_folders",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("keep.txt", "tracked\n")]);
    fs::create_dir_all(root.join("gen/b")).unwrap();
    fs::write(root.join("gen/a.txt"), "a").unwrap();
    fs::write(root.join("gen/b/c.txt"), "c").unwrap();
    fs::write(root.join("scratch.log"), "log").unwrap();
    fs::write(root.join("last.txt"), "last").unwrap();
    fs::create_dir(root.join("inner")).unwrap();
    git(&root.join("inner"), &["init", "-q"]);
    fs::write(root.join("inner/f.txt"), "inner").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    assert!(!undo.view_row(Section::Untracked, "inner").offers_undo());

    undo.ask(Section::Untracked, "scratch.log");
    // The question says `Delete scratch.log?` until the trash probe answers.
    let id = undo.id;
    let asked = format!("Move scratch.log to {TRASH}?");
    undo.app.pump_until(|app| {
        app.explorer(id)
            .discards()
            .inline()
            .is_some_and(|inline| inline.question.text() == asked)
    });
    let text = undo.text();
    assert!(text.contains(&asked), "{text}");
    assert!(root.join("scratch.log").exists(), "nothing before Confirm");
    undo.confirm();
    undo.finish();
    assert!(!root.join("scratch.log").exists());
    assert_eq!(undo.trashed(), vec!["scratch.log".to_owned()]);
    assert_eq!(
        *undo.asked.lock().unwrap(),
        vec![root.join("scratch.log")],
        "the trash was asked for the exact path, and git deleted nothing"
    );
    undo.row_gone(Section::Untracked, "scratch.log");

    undo.undo(Section::Untracked, "gen/a.txt");
    undo.undo(Section::Untracked, "gen/b/c.txt");
    assert!(
        root.join("gen").is_dir() && root.join("gen/b").is_dir(),
        "folders are kept"
    );
    assert_eq!(undo.trashed().len(), 3);
    assert!(
        root.join("inner/f.txt").exists(),
        "the repository folder is not touched"
    );

    // Without a usable trash the question is permanent.
    undo.trash_usability(TrashUsability::Unavailable);
    undo.ask(Section::Untracked, "last.txt");
    undo.app.pump_until(|app| {
        app.explorer(app_id(app))
            .discards()
            .inline()
            .is_some_and(|i| i.can_confirm)
    });
    let text = undo.text();
    assert!(text.contains("Delete last.txt permanently?"), "{text}");
    assert!(root.join("last.txt").exists(), "nothing before Confirm");
    undo.confirm();
    undo.finish();
    assert!(!root.join("last.txt").exists());
    assert_eq!(undo.trashed().len(), 3, "it did not go to the trash");
}

/// The only workspace of a one-workspace harness.
fn app_id(app: &AppHarness) -> WorkspaceId {
    app.model.active_workspace_id().expect("a workspace")
}

/// Scenario `Trash found unavailable after confirming`.
#[test]
fn a_trash_found_unavailable_after_confirming_asks_again_permanently() {
    if app_harness::isolated("a_trash_found_unavailable_after_confirming_asks_again_permanently") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("keep.txt", "x\n")]);
    fs::write(root.join("n.txt"), "new").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    undo.trash_fails();

    undo.ask(Section::Untracked, "n.txt");
    // The question says `Delete n.txt?` until the trash probe answers.
    let id = undo.id;
    let asked = format!("Move n.txt to {TRASH}?");
    undo.app.pump_until(|app| {
        app.explorer(id)
            .discards()
            .inline()
            .is_some_and(|inline| inline.question.text() == asked)
    });
    assert!(undo.text().contains(&asked));
    undo.confirm();
    undo.app.pump_until(|app| {
        app.explorer(id)
            .discards()
            .inline()
            .is_some_and(|inline| inline.question.text() == "Delete n.txt permanently?")
    });
    assert!(root.join("n.txt").exists(), "nothing was removed");
    assert!(undo.trashed().is_empty());
    undo.confirm();
    undo.finish();
    assert!(
        !root.join("n.txt").exists(),
        "deleted after the second confirmation"
    );
}

/// Wait until the dialog or question about the open file has been answered,
/// then rewrite files from outside.
fn conflicted_repo(temp: &Path, extra: &[(&str, &str)]) -> PathBuf {
    let mut files = vec![("conflict.txt", "base\n")];
    files.extend_from_slice(extra);
    let root = plain(temp, &files);
    git(&root, &["checkout", "-q", "-b", "other"]);
    fs::write(root.join("conflict.txt"), "other\n").unwrap();
    git(&root, &["commit", "-q", "-am", "other"]);
    git(&root, &["checkout", "-q", "main"]);
    fs::write(root.join("conflict.txt"), "main\n").unwrap();
    git(&root, &["commit", "-q", "-am", "main"]);
    assert!(!git_try(&root, &["merge", "other"]));
    root
}

/// Scenario `Undo all with mixed sections`.
#[test]
fn undo_all_acts_on_the_listed_rows_in_order_and_leaves_the_rest() {
    if app_harness::isolated("undo_all_acts_on_the_listed_rows_in_order_and_leaves_the_rest") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = conflicted_repo(
        temp.path(),
        &[
            ("m1.txt", "base\n"),
            ("m2.txt", "base\n"),
            ("p.txt", "one\n"),
        ],
    );
    fs::write(root.join("m1.txt"), "edited 1\n").unwrap();
    fs::write(root.join("m2.txt"), "edited 2\n").unwrap();
    fs::write(root.join("p.txt"), "one\nstaged\n").unwrap();
    fs::write(root.join("added.txt"), "added\n").unwrap();
    git(&root, &["add", "p.txt", "added.txt"]);
    fs::write(root.join("p.txt"), "one\nstaged\nunstaged\n").unwrap();
    for name in ["u1.txt", "u2.txt", "u3.txt"] {
        fs::write(root.join(name), name).unwrap();
    }
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    undo.open_undo_all();
    let dialog = undo.explorer().discards().dialog().unwrap().clone();
    assert_eq!(dialog.counts.changes, 3);
    assert_eq!(dialog.counts.staged, 2);
    assert_eq!(dialog.counts.trashed, 3);
    assert_eq!(dialog.counts.unchanged, 1, "the conflicted file");
    let text = undo.text();
    assert!(
        text.contains("Changes: 3 files restored to their staged content"),
        "{text}"
    );
    assert!(text.contains("cannot be recovered"), "{text}");
    assert_eq!(
        fs::read_to_string(root.join("m1.txt")).unwrap(),
        "edited 1\n",
        "nothing before Undo All"
    );

    undo.click_dialog("confirm");
    undo.finish();

    assert_eq!(fs::read_to_string(root.join("m1.txt")).unwrap(), "base\n");
    assert_eq!(fs::read_to_string(root.join("m2.txt")).unwrap(), "base\n");
    assert_eq!(
        fs::read_to_string(root.join("p.txt")).unwrap(),
        "one\nstaged\n",
        "the partially staged file holds its staged change"
    );
    assert!(
        root.join("added.txt").exists(),
        "an unstaged file is not deleted"
    );
    assert_eq!(undo.trashed(), vec!["u1.txt", "u2.txt", "u3.txt"]);
    assert!(
        fs::read_to_string(root.join("conflict.txt"))
            .unwrap()
            .contains("<<<<<<<"),
        "the conflicted file is unchanged"
    );
    let lines = undo
        .explorer()
        .discards()
        .result()
        .unwrap()
        .lines()
        .join("\n");
    assert!(lines.contains("Changes: 3 done"), "{lines}");
    let status = status(&root);
    assert!(status.contains(&"?? added.txt".to_owned()), "{status:?}");
    assert!(status.contains(&" M p.txt".to_owned()), "{status:?}");
}

/// Scenario `Skipped restore keeps its staged change`.
#[test]
fn an_undo_all_keeps_the_staged_change_of_a_path_whose_restore_was_skipped() {
    if app_harness::isolated(
        "an_undo_all_keeps_the_staged_change_of_a_path_whose_restore_was_skipped",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("p.txt", "one\n"), ("q.txt", "one\n")]);
    for name in ["p.txt", "q.txt"] {
        fs::write(root.join(name), "one\nstaged\n").unwrap();
    }
    git(&root, &["add", "p.txt", "q.txt"]);
    for name in ["p.txt", "q.txt"] {
        fs::write(root.join(name), "one\nstaged\nunstaged\n").unwrap();
    }
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    undo.open_undo_all();
    // A program rewrites a file while the dialog is open.
    fs::write(root.join("p.txt"), "rewritten by another program\n").unwrap();
    undo.click_dialog("confirm");
    undo.finish();

    assert_eq!(
        fs::read_to_string(root.join("p.txt")).unwrap(),
        "rewritten by another program\n",
        "the rewritten file is kept"
    );
    assert_eq!(
        fs::read_to_string(root.join("q.txt")).unwrap(),
        "one\nstaged\n"
    );
    let status = status(&root);
    assert!(
        status.contains(&"MM p.txt".to_owned()),
        "p keeps its staged change: {status:?}"
    );
    assert!(
        status.contains(&" M q.txt".to_owned()),
        "q was restored and unstaged: {status:?}"
    );
    let text = undo.text();
    assert!(text.contains("changed since you asked"), "{text}");
    assert!(
        text.contains("unstage was skipped because its restore was skipped"),
        "{text}"
    );
}

/// Scenario `Staged removal of a file kept on disk`.
#[test]
fn a_file_removed_from_the_index_and_kept_on_disk_is_kept_by_undo_all_end_to_end() {
    if app_harness::isolated(
        "a_file_removed_from_the_index_and_kept_on_disk_is_kept_by_undo_all_end_to_end",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("both.txt", "tracked\n"), ("m.txt", "x\n")]);
    git(&root, &["rm", "-q", "--cached", "both.txt"]);
    fs::write(root.join("m.txt"), "y\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    assert!(
        undo.has_row(Section::Staged, "both.txt") && undo.has_row(Section::Untracked, "both.txt")
    );
    undo.open_undo_all();
    undo.click_dialog("confirm");
    undo.finish();
    assert!(
        root.join("both.txt").exists(),
        "the kept file is not deleted"
    );
    assert!(undo.trashed().is_empty());
    let lines = undo
        .explorer()
        .discards()
        .result()
        .unwrap()
        .lines()
        .join("\n");
    assert!(
        lines.contains("tracked again because it was unstaged"),
        "{lines}"
    );
    assert!(status(&root).is_empty(), "{:?}", status(&root));
}

#[cfg(windows)]
fn set_readonly(path: &Path, readonly: bool) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(readonly);
    fs::set_permissions(path, permissions).unwrap();
}

/// Scenario `File changed while the question is open`, `Permission change
/// while the question is open`.
#[test]
fn files_rewritten_while_a_question_is_open_are_kept_and_reported() {
    if app_harness::isolated("files_rewritten_while_a_question_is_open_are_kept_and_reported") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n"), ("b.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    fs::write(root.join("b.txt"), "edited\n").unwrap();
    fs::write(root.join("n.txt"), "new\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));

    // A modified file rewritten with other content.
    undo.ask(Section::Changes, "a.txt");
    let id = undo.id;
    undo.app.pump_until(|app| {
        app.explorer(id)
            .discards()
            .inline()
            .is_some_and(|i| i.can_confirm)
    });
    fs::write(root.join("a.txt"), "edited by someone else\n").unwrap();
    undo.confirm();
    undo.finish();
    assert_eq!(
        fs::read_to_string(root.join("a.txt")).unwrap(),
        "edited by someone else\n"
    );
    let text = undo.text();
    assert!(text.contains("changed since you asked"), "{text}");

    // An untracked file given other permissions: another mode, or on Windows
    // the read-only attribute.
    undo.app.click(
        undo.ids()
            .dismiss(&undo.view_row(Section::Changes, "a.txt").row_ref()),
    );
    undo.ask(Section::Untracked, "n.txt");
    undo.app.pump_until(|app| {
        app.explorer(id)
            .discards()
            .inline()
            .is_some_and(|i| i.can_confirm)
    });
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root.join("n.txt"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(windows)]
    set_readonly(&root.join("n.txt"), true);
    undo.confirm();
    undo.finish();
    // A read-only file would outlive the temporary folder.
    #[cfg(windows)]
    set_readonly(&root.join("n.txt"), false);
    assert!(root.join("n.txt").exists(), "kept");
    assert!(undo.trashed().is_empty());
    let text = undo.text();
    assert!(text.contains("changed since you asked"), "{text}");
}

/// Scenario `State changes between confirmation and write`.
#[test]
fn a_change_staged_while_the_question_is_open_is_not_undone_and_is_reported() {
    if app_harness::isolated(
        "a_change_staged_while_the_question_is_open_is_not_undone_and_is_reported",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    fs::write(root.join("n.txt"), "new\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    let id = undo.id;

    undo.ask(Section::Untracked, "n.txt");
    undo.app.pump_until(|app| {
        app.explorer(id)
            .discards()
            .inline()
            .is_some_and(|i| i.can_confirm)
    });
    git(&root, &["add", "n.txt"]);
    undo.confirm();
    undo.finish();
    assert!(root.join("n.txt").exists(), "the file is not deleted");
    assert!(undo.trashed().is_empty());
    let text = undo.text();
    assert!(
        text.contains("The change is no longer as you confirmed it"),
        "{text}"
    );
    undo.app.click(undo.ids().notice_dismiss());

    undo.ask(Section::Changes, "a.txt");
    undo.app.pump_until(|app| {
        app.explorer(id)
            .discards()
            .inline()
            .is_some_and(|i| i.can_confirm)
    });
    git(&root, &["add", "a.txt"]);
    undo.confirm();
    undo.finish();
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "edited\n");
    assert_eq!(
        status(&root),
        vec!["M  a.txt".to_owned(), "A  n.txt".to_owned()]
    );
    let text = undo.text();
    assert!(
        text.contains("The change is no longer as you confirmed it"),
        "{text}"
    );
}

/// Scenario `Repository-defined filters refuse a restore but not an unstage`.
#[test]
fn a_repository_filter_refuses_a_restore_in_the_dialog_and_in_the_row_but_not_an_unstage() {
    if app_harness::isolated(
        "a_repository_filter_refuses_a_restore_in_the_dialog_and_in_the_row_but_not_an_unstage",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n"), ("s.txt", "base\n")]);
    git(&root, &["config", "filter.shout.clean", "cat"]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    fs::write(root.join("s.txt"), "staged\n").unwrap();
    git(&root, &["add", "s.txt"]);
    let mut undo = Undo::open(&root, &temp.path().join("trash"));

    // The dialog says why and offers only Cancel.
    undo.open_undo_all();
    let text = undo.text();
    assert!(text.contains(DISCARD_FILE_FILTERS_MESSAGE), "{text}");
    assert!(!undo.widget_present(undo.ids().dialog("confirm")));
    undo.click_dialog("cancel");
    undo.app.settle();
    assert!(undo.explorer().discards().dialog().is_none());
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "edited\n");

    // The row's restore is refused with the core's message, nothing changed.
    undo.ask(Section::Changes, "a.txt");
    undo.confirm();
    undo.finish();
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "edited\n");
    let text = undo.text();
    assert!(text.contains(DISCARD_FILE_FILTERS_MESSAGE), "{text}");

    // An unstage does not run a filter and goes ahead.
    undo.undo(Section::Staged, "s.txt");
    assert!(status(&root).contains(&" M s.txt".to_owned()));
}

/// A git whose restore of the working tree starts a long sleep and records
/// its pid, then waits.
#[cfg(unix)]
fn hanging_restore_git(temp: &Path, pid_file: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = temp.join("hanging-restore-git");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\ncase \"$*\" in *' restore --worktree'*) sleep 60 &\necho $! > '{}'\nwait ;; esac\nexec git \"$@\"\n",
            pid_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[cfg(unix)]
fn alive(pid: &str) -> bool {
    let state = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    !(state.is_empty() || state.starts_with('Z'))
}

/// Scenario `One write at a time`, `Slow discard completes`; quitting.
#[cfg(unix)]
#[test]
fn a_running_discard_holds_the_gate_shows_still_running_and_stops_at_quit() {
    if app_harness::isolated(
        "a_running_discard_holds_the_gate_shows_still_running_and_stops_at_quit",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n"), ("b.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    fs::write(root.join("b.txt"), "edited\n").unwrap();
    let pid_file = temp.path().join("sleep.pid");
    let slow = hanging_restore_git(temp.path(), &pid_file);
    std::env::set_var(made_app::GIT_PROGRAM_ENV, &slow);
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    let id = undo.id;

    undo.ask(Section::Changes, "a.txt");
    undo.confirm();
    undo.app
        .pump_until(|app| pid_file.exists() && app.explorer(id).discards().is_busy());
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_owned();
    assert!(alive(&pid), "git is running");
    let text = undo.text();
    assert!(
        text.contains("Working…") || text.contains("Still running…"),
        "{text}"
    );

    // One write at a time: every other Undo and the header action are
    // disabled, a branch switch starts nothing.
    undo.hover(Section::Changes, "b.txt");
    let other = undo
        .ids()
        .undo(&undo.view_row(Section::Changes, "b.txt").row_ref());
    undo.app.click(other);
    assert!(
        undo.explorer().discards().inline().is_none(),
        "no second question"
    );
    let all = undo.ids().undo_all();
    undo.app.click(all);
    assert!(
        !undo.explorer().discards().dialog_open(),
        "no Undo all while a write runs"
    );
    assert!(undo.explorer().discards().is_busy());

    // After a reasonable time it says it is still running; git is never killed.
    undo.app
        .pump_until(|app| app.explorer(id).discards().is_still_running());
    assert!(alive(&pid), "git was not killed at a time limit");

    // Quitting stops git and its children and reports nothing further.
    undo.app.model.shutdown();
    for _ in 0..200 {
        if !alive(&pid) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!alive(&pid), "the child process was stopped at quit");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "edited\n");
}

/// Scenario `Discard of a file open without unsaved edits`, `Discard of a file
/// open with unsaved edits`, `Open diff after a discard`.
#[test]
fn open_documents_keep_their_edits_clean_views_refresh_and_a_diff_shows_no_changes() {
    if app_harness::isolated(
        "open_documents_keep_their_edits_clean_views_refresh_and_a_diff_shows_no_changes",
    ) {
        return;
    }
    use made_app::unsaved::Notice;
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n"), ("b.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    fs::write(root.join("b.txt"), "edited\n").unwrap();
    fs::write(root.join("n.txt"), "new\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    let id = undo.id;

    // A clean view of a modified file shows the restored content.
    undo.app
        .model
        .workspace_mut(id)
        .unwrap()
        .explorer_mut()
        .unwrap()
        .open_preview(root.join("a.txt"));
    undo.app.pump_until(|app| {
        app.explorer(id).preview_document().is_some() && !app.explorer(id).preview_loading()
    });
    undo.ask(Section::Changes, "a.txt");
    let text = undo.text();
    assert!(
        !text.contains(UNSAVED_NOTE),
        "no unsaved edits, no marker: {text}"
    );
    undo.confirm();
    undo.finish();
    undo.app
        .pump_until(|app| app.explorer(id).editor_text() == Some("base\n"));

    // An open diff of a change shows `No changes` once it is undone.
    undo.app.click(undo.row_widget(Section::Changes, "b.txt"));
    undo.app
        .pump_until(|app| app.explorer(id).diff_view().is_some());
    undo.undo(Section::Changes, "b.txt");
    undo.app.pump_until(|app| {
        app.explorer(id).diff_view().is_none_or(|diff| {
            matches!(
                diff.body(),
                made_app::diff_view::DiffBody::Ready(read)
                    if read.content == made_app::worktree::DiffContent::NoChanges
            )
        })
    });

    // Unsaved edits are kept, and say so before and after.
    undo.app
        .model
        .workspace_mut(id)
        .unwrap()
        .explorer_mut()
        .unwrap()
        .open_preview(root.join("n.txt"));
    undo.app.pump_until(|app| {
        app.explorer(id).preview_document().is_some() && !app.explorer(id).preview_loading()
    });
    let editor = undo.explorer().editor_id();
    undo.app
        .ctx
        .memory_mut(|memory| memory.request_focus(editor));
    undo.app.settle();
    undo.app
        .render_events(vec![egui::Event::Text("mine ".to_owned())]);
    undo.app.settle();
    assert!(undo.explorer().editor_text().unwrap().contains("mine"));
    undo.ask(Section::Untracked, "n.txt");
    let text = undo.text();
    assert!(text.contains(UNSAVED_NOTE), "{text}");
    undo.confirm();
    undo.finish();
    assert!(!root.join("n.txt").exists(), "the file went to the trash");
    undo.app
        .pump_until(|app| app.explorer(id).notice() == Some(&Notice::Deleted));
    assert!(
        undo.explorer().editor_text().unwrap().contains("mine"),
        "the document keeps its edits"
    );
    assert!(!root.join("n.txt").exists(), "no document was saved");
}

#[test]
fn a_modified_file_open_with_unsaved_edits_keeps_them_and_shows_the_disk_change() {
    if app_harness::isolated(
        "a_modified_file_open_with_unsaved_edits_keeps_them_and_shows_the_disk_change",
    ) {
        return;
    }
    use made_app::unsaved::Notice;
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    let id = undo.id;
    undo.app
        .model
        .workspace_mut(id)
        .unwrap()
        .explorer_mut()
        .unwrap()
        .open_preview(root.join("a.txt"));
    undo.app.pump_until(|app| {
        app.explorer(id).preview_document().is_some() && !app.explorer(id).preview_loading()
    });
    let editor = undo.explorer().editor_id();
    undo.app
        .ctx
        .memory_mut(|memory| memory.request_focus(editor));
    undo.app.settle();
    undo.app
        .render_events(vec![egui::Event::Text("mine ".to_owned())]);
    undo.app.settle();

    undo.ask(Section::Changes, "a.txt");
    let text = undo.text();
    assert!(text.contains(UNSAVED_NOTE), "{text}");
    let tooltip = undo.explorer().discards().inline().unwrap().confirm_tooltip;
    assert!(
        tooltip.contains(KEEPS_EDITS) && tooltip.contains(CANNOT_UNDO),
        "{tooltip}"
    );
    undo.confirm();
    undo.finish();
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "base\n");
    undo.app
        .pump_until(|app| app.explorer(id).notice() == Some(&Notice::DiskChanged));
    assert!(undo.explorer().editor_text().unwrap().contains("mine"));
    assert_eq!(
        fs::read_to_string(root.join("a.txt")).unwrap(),
        "base\n",
        "nothing was saved"
    );
}

/// `Names that are not valid text`, `two names that display alike`.
#[test]
fn two_names_that_display_alike_act_on_one_file_each() {
    if app_harness::isolated("two_names_that_display_alike_act_on_one_file_each") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let alike = "a\u{200b}b.txt";
    let root = plain(temp.path(), &[(alike, "base\n"), ("ab.txt", "base\n")]);
    fs::write(root.join(alike), "edited\n").unwrap();
    fs::write(root.join("ab.txt"), "edited\n").unwrap();
    fs::write(root.join("x\u{200b}.tmp"), "new\n").unwrap();
    fs::write(root.join("x.tmp"), "new\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));

    undo.undo(Section::Changes, alike);
    assert_eq!(fs::read_to_string(root.join(alike)).unwrap(), "base\n");
    assert_eq!(
        fs::read_to_string(root.join("ab.txt")).unwrap(),
        "edited\n",
        "the other is kept"
    );

    undo.undo(Section::Untracked, "x\u{200b}.tmp");
    assert!(!root.join("x\u{200b}.tmp").exists());
    assert!(
        root.join("x.tmp").exists(),
        "the file that displays alike is kept"
    );
}

/// An explorer root inside the working tree, and a rename across it.
#[test]
fn undo_in_a_folder_of_the_repository_uses_the_root_relative_to_the_top_level() {
    if app_harness::isolated(
        "undo_in_a_folder_of_the_repository_uses_the_root_relative_to_the_top_level",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(
        temp.path(),
        &[
            ("sub/x.txt", "base\n"),
            ("sub/y.txt", "base\n"),
            ("out.txt", "outside content\nsecond line\nthird line\n"),
        ],
    );
    fs::write(root.join("sub/x.txt"), "edited\n").unwrap();
    git(&root, &["mv", "out.txt", "sub/in.txt"]);
    fs::write(root.join("sub/new.txt"), "new\n").unwrap();
    let mut undo = Undo::open(&root.join("sub"), &temp.path().join("trash"));

    undo.undo(Section::Changes, "x.txt");
    assert_eq!(
        fs::read_to_string(root.join("sub/x.txt")).unwrap(),
        "base\n"
    );
    undo.undo(Section::Untracked, "new.txt");
    assert!(!root.join("sub/new.txt").exists());

    // The staged rename has one side outside this folder: skipped, reported,
    // and nothing outside is named.
    let before = status(&root);
    undo.ask(Section::Staged, "in.txt");
    undo.confirm();
    undo.finish();
    assert_eq!(status(&root), before, "the index is unchanged");
    let text = undo.text();
    assert!(text.contains("outside this folder"), "{text}");
    assert!(
        !text.contains("out.txt"),
        "no outside path is named: {text}"
    );
}

/// Scenario `Internal failure releases the write gate`.
#[test]
fn a_failure_inside_the_worker_releases_the_gate_reports_unknown_and_reads_again() {
    if app_harness::isolated(
        "a_failure_inside_the_worker_releases_the_gate_reports_unknown_and_reads_again",
    ) {
        return;
    }
    use made_app::worktree::{DiscardOps, DiscardPoint, GitRunner};
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n"), ("b.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    fs::write(root.join("b.txt"), "edited\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    let id = undo.id;
    let failing = DiscardOps::new(GitRunner::from_env()).with_probe(|point| {
        assert!(
            !matches!(point, DiscardPoint::BeforeWrite),
            "an internal failure before the write"
        );
    });
    undo.app
        .model
        .workspace_mut(id)
        .unwrap()
        .replace_discard_ops(failing);

    undo.undo(Section::Changes, "a.txt");
    assert!(
        !undo.explorer().discards().is_busy(),
        "the gate is released"
    );
    let lines = undo.explorer().discards().result().unwrap().clone();
    assert!(lines.reread());
    let text = undo.text();
    assert!(text.contains("could not establish"), "{text}");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "edited\n");

    // The next discard runs.
    undo.app
        .model
        .workspace_mut(id)
        .unwrap()
        .replace_discard_ops(DiscardOps::new(GitRunner::from_env()));
    undo.undo(Section::Changes, "b.txt");
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "base\n");
}

/// A git whose branch switch starts a long sleep and records its pid.
#[cfg(unix)]
fn hanging_switch_git(temp: &Path, pid_file: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = temp.join("hanging-switch-git");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\ncase \"$*\" in *' switch '*) sleep 60 &\necho $! > '{}'\nwait ;; esac\nexec git \"$@\"\n",
            pid_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

/// `Made MUST NOT start a discard while a branch operation of that tab runs`.
#[cfg(unix)]
#[test]
fn no_discard_starts_while_a_branch_write_runs() {
    if app_harness::isolated("no_discard_starts_while_a_branch_write_runs") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n")]);
    git(&root, &["branch", "other"]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    let pid_file = temp.path().join("switch.pid");
    std::env::set_var(
        made_app::GIT_PROGRAM_ENV,
        hanging_switch_git(temp.path(), &pid_file),
    );
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    let id = undo.id;
    let branches = undo.explorer().branch_ids();
    undo.app.click(branches.head());
    let other = branches.row(&made_app::branch_switcher::RowKey::Local(
        "other".to_owned(),
    ));
    undo.app
        .pump_until(|app| app.ctx.read_response(other).is_some());
    undo.app.click(other);
    undo.app
        .pump_until(|app| pid_file.exists() && app.explorer(id).branch_switcher().is_running());

    undo.app.render_events(vec![egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    undo.hover(Section::Changes, "a.txt");
    let button = undo
        .ids()
        .undo(&undo.view_row(Section::Changes, "a.txt").row_ref());
    undo.app.click(button);
    assert!(
        undo.explorer().discards().inline().is_none(),
        "no question while a branch write runs"
    );
    let all = undo.ids().undo_all();
    undo.app.click(all);
    assert!(!undo.explorer().discards().dialog_open());
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "edited\n");
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_owned();
    undo.app.model.shutdown();
    for _ in 0..200 {
        if !alive(&pid) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Scenario `Untracked deletion acts only on a plain file`, `Untracked deletions
/// in groups`.
#[test]
fn an_untracked_file_replaced_by_a_folder_while_the_question_is_open_is_kept() {
    if app_harness::isolated(
        "an_untracked_file_replaced_by_a_folder_while_the_question_is_open_is_kept",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("keep.txt", "x\n")]);
    fs::write(root.join("n.txt"), "new\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    let id = undo.id;
    undo.ask(Section::Untracked, "n.txt");
    undo.app.pump_until(|app| {
        app.explorer(id)
            .discards()
            .inline()
            .is_some_and(|i| i.can_confirm)
    });
    fs::remove_file(root.join("n.txt")).unwrap();
    fs::create_dir(root.join("n.txt")).unwrap();
    fs::write(root.join("n.txt/inside.txt"), "precious").unwrap();
    undo.confirm();
    undo.finish();
    assert!(
        root.join("n.txt/inside.txt").exists(),
        "the folder and what is in it are kept"
    );
    assert!(undo.trashed().is_empty());
}

#[test]
fn undo_all_removes_many_untracked_files_in_groups_and_reports_them_done() {
    if app_harness::isolated(
        "undo_all_removes_many_untracked_files_in_groups_and_reports_them_done",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("keep.txt", "x\n")]);
    for n in 0..150 {
        fs::write(root.join(format!("u{n:03}.txt")), n.to_string()).unwrap();
    }
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    undo.open_undo_all();
    assert_eq!(
        undo.explorer().discards().dialog().unwrap().counts.trashed,
        150
    );
    undo.click_dialog("confirm");
    undo.finish();
    assert_eq!(undo.trashed().len(), 150);
    assert_eq!(
        undo.explorer().discards().result().unwrap().lines()[0],
        "Untracked: 150 done"
    );
    assert!(status(&root).is_empty());
}

/// `Names that are not valid text`: the exact bytes of the name are acted on.
/// Linux filesystems hold such names; macOS refuses them.
#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_text_is_undone_by_its_exact_bytes() {
    use std::os::unix::ffi::OsStrExt;
    if app_harness::isolated("a_name_that_is_not_text_is_undone_by_its_exact_bytes") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("keep.txt", "x\n")]);
    let odd = std::ffi::OsStr::from_bytes(b"odd-\xff\xfe.txt");
    fs::write(root.join(odd), "base\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "odd"]);
    fs::write(root.join(odd), "edited\n").unwrap();
    fs::write(root.join("odd-\u{fffd}\u{fffd}.txt"), "a different file\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));

    let row = undo
        .explorer()
        .discard_rows()
        .iter()
        .find(|row| row.section == Section::Changes)
        .expect("the modified file")
        .clone();
    undo.ask(Section::Changes, &row.relative);
    undo.confirm();
    undo.finish();
    assert_eq!(fs::read_to_string(root.join(odd)).unwrap(), "base\n");
    assert_eq!(
        fs::read_to_string(root.join("odd-\u{fffd}\u{fffd}.txt")).unwrap(),
        "a different file\n",
        "the file that displays alike was not touched"
    );
}

/// A git that logs every call, to see which verbs ran.
#[cfg(unix)]
fn logging_git(temp: &Path, log: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = temp.join("logging-git");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nexec git \"$@\"\n",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

/// `Writes happen only on explicit user action`, `Untracked deletion runs no
/// git write`.
#[cfg(unix)]
#[test]
fn nothing_is_written_before_confirm_and_an_untracked_deletion_runs_no_git_write() {
    if app_harness::isolated(
        "nothing_is_written_before_confirm_and_an_untracked_deletion_runs_no_git_write",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n"), ("s.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    fs::write(root.join("s.txt"), "staged\n").unwrap();
    git(&root, &["add", "s.txt"]);
    fs::write(root.join("n.txt"), "new\n").unwrap();
    let log = temp.path().join("git.log");
    std::env::set_var(made_app::GIT_PROGRAM_ENV, logging_git(temp.path(), &log));
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    let writes = |log: &Path| {
        fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter(|line| {
                [
                    " restore ",
                    " rm ",
                    " clean ",
                    " add ",
                    " checkout ",
                    " reset ",
                    " stash ",
                ]
                .iter()
                .any(|verb| line.contains(verb))
            })
            .count()
    };

    // Asking, cancelling, opening and cancelling the dialog write nothing.
    undo.ask(Section::Changes, "a.txt");
    let cancel = undo
        .ids()
        .cancel(&undo.view_row(Section::Changes, "a.txt").row_ref());
    undo.app.click(cancel);
    undo.open_undo_all();
    undo.click_dialog("cancel");
    undo.app.settle();
    assert_eq!(writes(&log), 0, "no write before an explicit confirmation");

    // Deleting an untracked file runs no git write at all.
    undo.undo(Section::Untracked, "n.txt");
    assert!(!root.join("n.txt").exists());
    assert_eq!(writes(&log), 0, "an untracked deletion is no git write");
    assert_eq!(undo.trashed(), vec!["n.txt".to_owned()]);

    // Confirming a restore does run one.
    undo.undo(Section::Changes, "a.txt");
    assert!(writes(&log) > 0);
}

/// `the row MUST also show unsaved edits after the question`, in the git view.
#[test]
fn the_git_view_row_of_a_file_open_with_unsaved_edits_says_so_in_its_question() {
    if app_harness::isolated(
        "the_git_view_row_of_a_file_open_with_unsaved_edits_says_so_in_its_question",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = view_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.h.pane.open_preview(root.join("a.txt"));
    pane.pump_until(|pane| {
        pane.h.pane.preview_document().is_some() && !pane.h.pane.preview_loading()
    });
    let editor = pane.h.pane.editor_id();
    pane.focus(editor);
    pane.type_text("mine ");
    pane.settle();
    pane.ask_undo(Section::Changes, "a.txt");
    pane.answer_discard_effects(true);
    let text = pane.text();
    assert!(text.contains("Discard changes to a.txt?"), "{text}");
    assert!(text.contains(UNSAVED_NOTE), "{text}");
    // A staged row leaves the working-tree file alone: no marker.
    pane.key(Key::Escape, Modifiers::NONE);
    pane.ask_undo(Section::Staged, "b.txt");
    pane.answer_discard_effects(true);
    assert!(!pane.text().contains(UNSAVED_NOTE));
}

/// Scenario `Undo all stops at a failed step`.
#[test]
fn a_failed_restore_stops_the_later_steps_and_says_no_section_was_undone() {
    if app_harness::isolated(
        "a_failed_restore_stops_the_later_steps_and_says_no_section_was_undone",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n"), ("s.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    fs::write(root.join("s.txt"), "staged\n").unwrap();
    git(&root, &["add", "s.txt"]);
    fs::write(root.join("n.txt"), "new\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    undo.open_undo_all();
    // A stale lock makes git refuse to write.
    fs::write(root.join(".git/index.lock"), "").unwrap();
    undo.click_dialog("confirm");
    undo.finish();
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "edited\n");
    assert!(root.join("n.txt").exists(), "nothing was deleted");
    assert!(undo.trashed().is_empty());
    let lines = undo
        .explorer()
        .discards()
        .result()
        .unwrap()
        .lines()
        .join("\n");
    assert!(
        lines.contains("index.lock"),
        "git's message is shown: {lines}"
    );
    assert!(lines.contains("Staged Changes: not attempted"), "{lines}");
    assert!(lines.contains("Untracked: not attempted"), "{lines}");
    fs::remove_file(root.join(".git/index.lock")).unwrap();
    assert!(
        status(&root).contains(&"M  s.txt".to_owned()),
        "nothing was unstaged"
    );
}

/// Scenario `Staged content that exists only in the index`.
#[test]
fn unstaging_a_staged_addition_whose_file_was_deleted_says_the_content_is_lost() {
    if app_harness::isolated(
        "unstaging_a_staged_addition_whose_file_was_deleted_says_the_content_is_lost",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("keep.txt", "x\n")]);
    fs::write(root.join("only-staged.txt"), "staged content\n").unwrap();
    git(&root, &["add", "only-staged.txt"]);
    fs::remove_file(root.join("only-staged.txt")).unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    undo.ask(Section::Staged, "only-staged.txt");
    let tooltip = undo.explorer().discards().inline().unwrap().confirm_tooltip;
    assert!(tooltip.contains(STAGED_LOST), "{tooltip}");
    undo.confirm();
    undo.finish();
    assert!(
        !git(&root, &["ls-files", "--cached"]).contains("only-staged.txt"),
        "the path left the index"
    );
}

/// The submodule set comes from the tracked listing with its modes.
#[test]
fn the_submodules_of_a_working_tree_are_read_from_the_tracked_listing() {
    if app_harness::isolated("the_submodules_of_a_working_tree_are_read_from_the_tracked_listing") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "x\n")]);
    let commit = git(&root, &["rev-parse", "HEAD"]);
    git(
        &root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{commit},vendor/sub"),
        ],
    );
    let found = made_app::discard_support::read_submodules(
        &made_app::worktree::GitRunner::with_program("git"),
        &root,
        &[root.join("a.txt"), root.join("vendor/sub")],
    );
    assert_eq!(found, BTreeSet::from([root.join("vendor/sub")]));
}

// ── A click or a key meant for something else ───────────────────────────────

/// Frames that pass in well over the arming delay.
const ARMING_FRAMES: usize = 40;

fn key_event(key: Key, pressed: bool, repeat: bool) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat,
        modifiers: Modifiers::NONE,
    }
}

impl DialogView {
    /// A click at a place, in the frames a hand needs for it and no more.
    fn click_at(&mut self, position: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(position)]);
        self.frame(vec![Rows::pointer_button(position, true)]);
        self.frame(vec![Rows::pointer_button(position, false)]);
    }

    fn rect(&self, action: &str) -> Option<egui::Rect> {
        self.ctx
            .read_response(self.ids.dialog(action))
            .map(|response| response.rect)
    }

    fn pass_time(&mut self) {
        for _ in 0..ARMING_FRAMES {
            self.frame(Vec::new());
        }
    }
}

impl Rows {
    fn click_at(&mut self, position: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(position)]);
        self.frame(vec![Self::pointer_button(position, true)]);
        self.frame(vec![Self::pointer_button(position, false)]);
    }

    fn pass_time(&mut self) {
        for _ in 0..ARMING_FRAMES {
            self.frame(Vec::new());
        }
    }
}

/// `Cancel` has one place from the first frame to the last, and what appears
/// when the checks finish is never under a pointer that was on it.
#[test]
fn cancel_keeps_its_place_and_undo_all_never_appears_under_it() {
    for refused in [false, true] {
        let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
        assert!(view.model.open_undo_all(&mixed_rows()));
        view.settle();
        let place = view.rect("cancel").expect("Cancel is offered at once");
        let aim = place.center();
        view.frame(vec![egui::Event::PointerMoved(aim)]);
        for effect in effects(&mut view.model) {
            match effect {
                Effect::Record { ticket, paths } => {
                    let states = vec![recorded("x", "x"); paths.len()];
                    view.model.recorded(ticket, states);
                }
                Effect::ProbeTrash { ticket, paths } => {
                    view.model.trash_known(ticket, vec![true; paths.len()]);
                }
                Effect::Checks { ticket } => view.model.checks_done(
                    ticket,
                    if refused {
                        Checks::RestoreRefused(DISCARD_FILE_FILTERS_MESSAGE.to_owned())
                    } else {
                        Checks::Passed
                    },
                ),
                Effect::Close { .. } => {}
            }
        }
        // The click that was on its way to Cancel when the checks finished.
        view.click_at(aim);
        assert_eq!(view.choice.take(), Some(DialogChoice::Cancel), "{refused}");
        view.pass_time();
        assert_eq!(view.rect("cancel"), Some(place), "Cancel moved ({refused})");
        view.click_at(aim);
        assert_eq!(view.choice.take(), Some(DialogChoice::Cancel), "{refused}");
    }
}

/// `Undo All` acts only once it has been seen enabled for a while, and only for
/// a press that began after that.
#[test]
fn undo_all_acts_only_after_it_has_been_enabled_for_a_while() {
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    assert!(view.model.open_undo_all(&mixed_rows()));
    view.answer();
    let aim = view
        .rect("confirm")
        .expect("Undo All has its place")
        .center();
    view.click_at(aim);
    view.click_at(aim);
    assert_eq!(view.choice.take(), None, "a double click at once");
    // A press that began before the button acts, held until after.
    view.frame(vec![Rows::pointer_button(aim, true)]);
    view.pass_time();
    view.frame(vec![Rows::pointer_button(aim, false)]);
    assert_eq!(view.choice.take(), None, "a press from before");
    view.pass_time();
    view.click_at(aim);
    assert_eq!(view.choice.take(), Some(DialogChoice::UndoAll));
    // What the dialog says changes: it waits again.
    view.model.still_running();
    view.size = egui::vec2(700.0, 470.0);
    view.settle();
    let aim = view.rect("confirm").unwrap().center();
    view.click_at(aim);
    assert_eq!(view.choice.take(), None, "it moved under the pointer");
}

/// The key that opens the dialog chooses nothing in it, however long it is
/// held.
#[test]
fn the_key_that_opens_the_dialog_chooses_nothing_in_it() {
    for key in [Key::Enter, Key::Space] {
        let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
        view.model.set_rows(&mixed_rows());
        view.settle();
        view.ctx
            .memory_mut(|memory| memory.request_focus(view.ids.undo_all()));
        view.settle();
        view.frame(vec![key_event(key, true, false)]);
        assert!(view.model.dialog_open(), "{key:?} opens it");
        assert_eq!(view.choice.take(), None, "{key:?} in the same frame");
        for _ in 0..ARMING_FRAMES {
            view.frame(vec![key_event(key, true, true)]);
        }
        assert_eq!(view.choice.take(), None, "{key:?} held down");
        view.frame(vec![key_event(key, false, false)]);
        assert!(view.has_focus(view.ids.dialog("cancel")));
        view.frame(vec![key_event(key, true, false)]);
        assert_eq!(
            view.choice.take(),
            Some(DialogChoice::Cancel),
            "a new press of {key:?} chooses"
        );
    }
}

/// A key held down on the check confirms nothing, and a new press does so only
/// once the check has been enabled for a while.
#[test]
fn a_held_key_or_an_early_one_never_confirms_a_row() {
    let mut rows = painted_rows(Place::Local);
    rows.focus(Rows::row_id(0));
    rows.key(Key::Tab, Modifiers::NONE);
    rows.key(Key::Enter, Modifiers::NONE);
    rows.answer(false);
    rows.focus(rows.confirm(0));
    rows.frame(vec![key_event(Key::Enter, true, false)]);
    assert!(!rows.model.is_busy(), "an early Enter");
    for _ in 0..ARMING_FRAMES {
        rows.frame(vec![key_event(Key::Enter, true, true)]);
    }
    assert!(!rows.model.is_busy(), "a held Enter");
    rows.frame(vec![key_event(Key::Enter, false, false)]);
    rows.frame(vec![key_event(Key::Enter, true, false)]);
    assert!(rows.model.is_busy(), "a new Enter confirms");
}

/// While it is not known how a file is removed, the question says neither
/// `Trash` nor `permanently`; what it says then is new, and waits.
#[test]
fn a_probed_question_is_neutral_and_its_answer_waits_before_it_acts() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(2);
    rows.click(rows.undo(2));
    let text = rows.text();
    assert!(text.contains("Delete c.txt?"), "{text}");
    assert!(
        !text.contains("Trash") && !text.contains("permanently"),
        "{text}"
    );
    let aim = rows.response(rows.confirm(2)).rect.center();
    rows.frame(vec![egui::Event::PointerMoved(aim)]);
    for effect in effects(&mut rows.model) {
        match effect {
            Effect::Record { ticket, .. } => {
                rows.model.recorded(ticket, vec![recorded("c.txt", "x")]);
            }
            Effect::ProbeTrash { ticket, .. } => rows.model.trash_known(ticket, vec![false]),
            Effect::Checks { .. } | Effect::Close { .. } => {}
        }
    }
    rows.click_at(aim);
    rows.click_at(aim);
    assert!(
        !rows.model.is_busy(),
        "the question had just turned permanent"
    );
    assert!(rows.model.inline().is_some(), "and it stays open");
    let text = rows.text();
    assert!(text.contains("Delete c.txt permanently?"), "{text}");
    rows.pass_time();
    rows.click_at(aim);
    assert!(rows.model.is_busy(), "a later click confirms");
}

/// The dialog also says nothing of the trash while it is asked about.
#[test]
fn a_probed_dialog_is_neutral_about_untracked_files() {
    let mut model = discards(Place::Local);
    assert!(model.open_undo_all(&rows(&["?? n.txt", "?? o.txt"])));
    let waiting = effects(&mut model);
    let text = model.dialog().unwrap().lines.join("\n");
    assert!(text.contains("Untracked: 2 files"), "{text}");
    assert!(
        !text.contains("Trash") && !text.contains("permanently"),
        "{text}"
    );
    let (ticket, paths) = probe_ticket(&waiting);
    model.trash_known(ticket, vec![false; paths.len()]);
    let text = model.dialog().unwrap().lines.join("\n");
    assert!(text.contains("2 files deleted permanently"), "{text}");
}

/// Scenario `Trash found unavailable after confirming`: the second click of a
/// double click on the check lands on the permanent question and does nothing,
/// and the question records the file anew.
#[test]
fn a_double_click_on_the_check_never_confirms_the_permanent_question() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(2);
    rows.click(rows.undo(2));
    rows.answer(true);
    rows.pass_time();
    let aim = rows.response(rows.confirm(2)).rect.center();
    rows.click_at(aim);
    assert!(
        matches!(rows.model.next_step(), Some(Step::Delete { .. })),
        "the first click confirms the move to the trash"
    );
    rows.model.deleted(vec![UntrackedOutcome::TrashUnavailable]);
    rows.frame(Vec::new());
    let waiting = effects(&mut rows.model);
    let (ticket, paths) = record_ticket(&waiting);
    assert_eq!(paths, vec![PathBuf::from("c.txt")], "recorded anew");
    assert!(
        !rows.model.inline().unwrap().can_confirm,
        "the new state is not known yet"
    );
    let anew = recorded("c.txt", "new");
    rows.model.recorded(ticket, vec![anew.clone()]);
    rows.click_at(aim);
    assert!(!rows.model.is_busy(), "the second click does nothing");
    assert_eq!(
        rows.model.inline().unwrap().question.text(),
        "Delete c.txt permanently?"
    );
    rows.pass_time();
    rows.click_at(aim);
    let Some(Step::Delete { request, .. }) = rows.model.next_step() else {
        panic!("a later click confirms it");
    };
    assert_eq!(request.targets[0].state, anew, "the state recorded anew");
}

/// A question that comes late takes no keyboard focus from what the user went
/// on with, and typing elsewhere neither answers nor closes it.
#[test]
fn a_late_question_takes_no_focus_and_is_not_closed_by_focus_that_was_elsewhere() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(2);
    rows.click(rows.undo(2));
    rows.answer(true);
    rows.pass_time();
    let aim = rows.response(rows.confirm(2)).rect.center();
    rows.click_at(aim);
    assert!(matches!(rows.model.next_step(), Some(Step::Delete { .. })));
    rows.frame(Vec::new());
    // The user went on somewhere else.
    let elsewhere = Rows::row_id(1);
    rows.focus(elsewhere);
    rows.model.deleted(vec![UntrackedOutcome::TrashUnavailable]);
    rows.settle();
    rows.answer(true);
    assert!(rows.has_focus(elsewhere), "the keyboard stays where it was");
    assert!(rows.model.inline().is_some(), "the question stays open");
    rows.frame(vec![key_event(Key::Escape, true, false)]);
    assert!(
        rows.model.inline().is_some(),
        "Escape elsewhere is not for the question"
    );
    // Entering it and leaving it again closes it.
    rows.focus(rows.cancel(2));
    assert!(rows.model.inline().is_some());
    rows.focus(elsewhere);
    assert!(rows.model.inline().is_none(), "focus left the row");
}

impl Undo {
    fn click_at(&mut self, position: egui::Pos2) {
        self.app
            .render_events(vec![egui::Event::PointerMoved(position)]);
        self.app
            .render_events(vec![app_harness::pointer_button(position, true)]);
        self.app
            .render_events(vec![app_harness::pointer_button(position, false)]);
    }

    fn pass_time(&mut self) {
        for _ in 0..ARMING_FRAMES {
            self.app.render();
        }
    }

    #[cfg(unix)]
    /// Type `cd` into the workspace's shell and wait until the explorer is
    /// there, in the git view. The trash of the new root is the test's again.
    fn cd(&mut self, root: &Path) {
        let id = self.id;
        {
            let workbench = self.app.model.workspace_mut(id).unwrap();
            let mut log = made_app::DiagnosticLog::new();
            let terminal = workbench.terminal_mut().unwrap();
            for ch in format!("cd '{}'", root.display()).chars() {
                terminal.send_key(
                    made_terminal::Key::Char(ch),
                    made_terminal::Modifiers::default(),
                    &mut log,
                );
            }
            terminal.send_key(
                made_terminal::Key::Enter,
                made_terminal::Modifiers::default(),
                &mut log,
            );
        }
        self.app
            .pump_until(|app| app.workbench(id).explorer_root() == Some(root));
        self.trash_fails();
        self.app.wait_ready(id);
        self.app
            .pump_until(|app| app.workbench(id).worktree().is_some_and(|m| m.is_worktree));
        let scope = self.explorer().ui_scope();
        self.app.click(scope.with("source-control"));
        self.app
            .pump_until(|app| app.explorer(id).source_control_open());
    }
}

/// A git that waits in the command `pattern` names until `release` exists, and
/// says in `started` that it does.
#[cfg(unix)]
fn gated_git(temp: &Path, pattern: &str, started: &Path, release: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = temp.join("gated-git");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\ncase \"$*\" in *'{pattern}'*) echo $$ > '{}'\nn=0\nwhile [ ! -e '{}' ] && [ $n -lt 1200 ]; do sleep 0.05; n=$((n+1)); done ;; esac\nexec git \"$@\"\n",
            started.display(),
            release.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

/// A second repository beside the first, with a branch `other`.
fn second_repo(temp: &Path, files: &[(&str, &str)]) -> PathBuf {
    let base = temp.join("second");
    fs::create_dir_all(&base).unwrap();
    let root = plain(&base, files);
    git(&root, &["branch", "other"]);
    root
}

#[cfg(unix)]
fn running_discard_then_cd(temp: &Path) -> (Undo, PathBuf, PathBuf, PathBuf) {
    let first = plain(temp, &[("a.txt", "base\n")]);
    fs::write(first.join("a.txt"), "edited\n").unwrap();
    let second = second_repo(temp, &[("f.txt", "base\n")]);
    fs::write(second.join("f.txt"), "edited\n").unwrap();
    let (started, release) = (temp.join("started"), temp.join("release"));
    std::env::set_var(
        made_app::GIT_PROGRAM_ENV,
        gated_git(temp, " restore --worktree", &started, &release),
    );
    let mut undo = Undo::open(&first, &temp.join("trash"));
    undo.ask(Section::Changes, "a.txt");
    undo.confirm();
    undo.app.pump_until(|_| started.exists());
    undo.cd(&second);
    undo.rows_listed();
    (undo, first, second, release)
}

/// `One write at a time`: the gate is what really runs for the tab, so a branch
/// write waits for a discard that a root change left running.
#[cfg(unix)]
#[test]
fn no_branch_write_starts_while_a_discard_of_the_previous_root_still_runs() {
    if app_harness::isolated(
        "no_branch_write_starts_while_a_discard_of_the_previous_root_still_runs",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut undo, first, second, release) = running_discard_then_cd(temp.path());
    let id = undo.id;
    let branches = undo.explorer().branch_ids();
    undo.app.click(branches.head());
    let other = branches.row(&made_app::branch_switcher::RowKey::Local(
        "other".to_owned(),
    ));
    undo.app
        .pump_until(|app| app.ctx.read_response(other).is_some());
    undo.app.click(other);
    undo.pass_time();
    std::thread::sleep(std::time::Duration::from_millis(300));
    undo.app.settle();
    assert_eq!(
        git(&second, &["symbolic-ref", "--short", "HEAD"]),
        "main",
        "no switch while git still restores"
    );
    assert_eq!(fs::read_to_string(first.join("a.txt")).unwrap(), "edited\n");

    fs::write(&release, "").unwrap();
    undo.app
        .pump_until(|_| fs::read_to_string(first.join("a.txt")).is_ok_and(|text| text == "base\n"));
    undo.app
        .pump_until(|app| !app.explorer(id).branch_switcher().is_shared_busy());
    if undo.app.ctx.read_response(other).is_none() {
        undo.app.click(branches.head());
        undo.app
            .pump_until(|app| app.ctx.read_response(other).is_some());
    }
    undo.app.click(other);
    undo.app
        .pump_until(|_| git(&second, &["symbolic-ref", "--short", "HEAD"]) == "other");
}

/// The same for Undo in the new root: nothing is asked while git still runs.
#[cfg(unix)]
#[test]
fn no_undo_is_offered_while_a_discard_of_the_previous_root_still_runs() {
    if app_harness::isolated("no_undo_is_offered_while_a_discard_of_the_previous_root_still_runs") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut undo, first, second, release) = running_discard_then_cd(temp.path());
    undo.ask(Section::Changes, "f.txt");
    assert!(
        undo.explorer().discards().inline().is_none(),
        "no question while another change still runs"
    );
    let all = undo.ids().undo_all();
    undo.app.click(all);
    assert!(!undo.explorer().discards().dialog_open());
    fs::write(&release, "").unwrap();
    undo.app
        .pump_until(|_| fs::read_to_string(first.join("a.txt")).is_ok_and(|text| text == "base\n"));
    undo.pass_time();
    std::thread::sleep(std::time::Duration::from_millis(200));
    undo.pass_time();
    assert!(
        undo.explorer().discards().result().is_none(),
        "the old root's result is not applied here"
    );
    undo.undo(Section::Changes, "f.txt");
    assert_eq!(fs::read_to_string(second.join("f.txt")).unwrap(), "base\n");
}

/// A discard confirmed while a branch write runs is not kept for later: after
/// `cd` it would run in another repository.
#[cfg(unix)]
#[test]
fn a_discard_is_never_confirmed_while_a_branch_write_runs_nor_run_in_another_repository() {
    if app_harness::isolated(
        "a_discard_is_never_confirmed_while_a_branch_write_runs_nor_run_in_another_repository",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let first = plain(temp.path(), &[("s.txt", "base\n")]);
    git(&first, &["branch", "other"]);
    let second = second_repo(temp.path(), &[("s.txt", "base\n")]);
    for root in [&first, &second] {
        fs::write(root.join("s.txt"), "staged\n").unwrap();
        git(root, &["add", "s.txt"]);
    }
    let (started, release) = (temp.path().join("started"), temp.path().join("release"));
    std::env::set_var(
        made_app::GIT_PROGRAM_ENV,
        gated_git(temp.path(), " switch ", &started, &release),
    );
    let mut undo = Undo::open(&first, &temp.path().join("trash"));
    let id = undo.id;
    // The branch list stays open under the keyboard while Undo all opens.
    let branches = undo.explorer().branch_ids();
    undo.app.click(branches.head());
    let other = branches.row(&made_app::branch_switcher::RowKey::Local(
        "other".to_owned(),
    ));
    undo.app
        .pump_until(|app| app.ctx.read_response(other).is_some());
    let all = undo.ids().undo_all();
    undo.app.ctx.memory_mut(|memory| memory.request_focus(all));
    undo.app.render();
    undo.app
        .render_events(vec![key_event(Key::Enter, true, false)]);
    undo.app
        .render_events(vec![key_event(Key::Enter, false, false)]);
    undo.app.settle();
    assert!(undo.explorer().discards().dialog_open());
    undo.app.pump_until(|app| {
        app.explorer(id)
            .discards()
            .dialog()
            .is_some_and(|dialog| !dialog.pending)
    });
    let row = undo.app.response(other).rect.center();
    undo.click_at(row);
    undo.app.pump_until(|_| started.exists());
    undo.pass_time();
    let confirm = undo.ids().dialog("confirm");
    if let Some(response) = undo.app.ctx.read_response(confirm) {
        undo.click_at(response.rect.center());
    }
    undo.app.settle();
    assert!(
        !undo.explorer().discards().is_busy(),
        "nothing is confirmed while the branch write runs"
    );

    undo.cd(&second);
    fs::write(&release, "").unwrap();
    undo.app
        .pump_until(|_| git(&first, &["symbolic-ref", "--short", "HEAD"]) == "other");
    undo.finish();
    assert_eq!(status(&second), vec!["M  s.txt".to_owned()]);
    assert_eq!(status(&first), vec!["M  s.txt".to_owned()]);
}

// ── What git said ───────────────────────────────────────────────────────────

/// `git's sanitized, bounded message for a failure`, also in a row.
#[test]
fn gits_message_is_shown_in_the_row_of_a_failed_restore() {
    if app_harness::isolated("gits_message_is_shown_in_the_row_of_a_failed_restore") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n"), ("s.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    fs::write(root.join("s.txt"), "staged\n").unwrap();
    git(&root, &["add", "s.txt"]);
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    for (section, name) in [(Section::Changes, "a.txt"), (Section::Staged, "s.txt")] {
        undo.ask(section, name);
        fs::write(root.join(".git/index.lock"), "").unwrap();
        undo.confirm();
        undo.finish();
        let text = undo
            .explorer()
            .discards()
            .result()
            .unwrap()
            .row_text()
            .expect("a failure is said");
        assert!(text.contains("index.lock"), "{section:?}: {text}");
        assert!(text.contains("Not done"), "{section:?}: {text}");
        fs::remove_file(root.join(".git/index.lock")).unwrap();
    }
}

/// `its message MUST be shown as a warning beside what actually happened`.
#[cfg(unix)]
#[test]
fn the_warning_of_a_failed_global_filter_is_shown_although_the_file_was_restored() {
    if app_harness::isolated(
        "the_warning_of_a_failed_global_filter_is_shown_although_the_file_was_restored",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n"), ("b.txt", "base\n")]);
    fs::write(root.join(".git/info/attributes"), "*.txt filter=lfsish\n").unwrap();
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    fs::write(root.join("b.txt"), "edited\n").unwrap();
    fs::write(root.join("n.log"), "new\n").unwrap();
    let home = std::env::var_os("HOME").unwrap();
    fs::write(
        Path::new(&home).join(".gitconfig"),
        "[filter \"lfsish\"]\n\tclean = cat\n\tsmudge = /no/such/smudge-program\n",
    )
    .unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    undo.undo(Section::Changes, "a.txt");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "base\n");
    let text = undo.text();
    assert!(text.contains("smudge"), "git's warning is shown: {text}");
    assert!(text.contains("Done."), "with what happened: {text}");
    // In an Undo all the later steps keep it.
    undo.open_undo_all();
    undo.pass_time();
    undo.click_dialog("confirm");
    undo.finish();
    let text = undo.text();
    assert!(text.contains("smudge"), "{text}");
    assert!(text.contains("Untracked: 1 done"), "{text}");
}

/// The messages of every step are kept, each once.
#[test]
fn the_messages_of_all_steps_are_kept() {
    let rows = rows(&[" M m.txt", "M  s.txt"]);
    let mut model = confirmed_run(&rows);
    let said = |path: &str, message: Option<&str>| {
        DiscardOutcome::Finished(DiscardReport {
            paths: vec![PathResult {
                path: path.into(),
                outcome: PathOutcome::Done,
            }],
            message: message.map(str::to_owned),
        })
    };
    model.next_step();
    model.restored(said("m.txt", Some("warning: one")));
    model.next_step();
    model.unstaged(said("s.txt", None));
    let lines = model.result().unwrap().lines().join("\n");
    assert!(lines.contains("warning: one"), "{lines}");
    let notice = model.surface(&|_| true).notice.expect("a notice");
    assert!(notice.contains("warning: one"), "{notice}");

    let mut model = confirmed_run(&rows);
    model.next_step();
    model.restored(said("m.txt", Some("warning: one")));
    model.next_step();
    model.unstaged(said("s.txt", Some("warning: two")));
    let lines = model.result().unwrap().lines().join("\n");
    assert!(
        lines.contains("warning: one") && lines.contains("warning: two"),
        "{lines}"
    );
}

/// 20,000 rows of each section are read back at once, not row against row.
#[test]
fn the_results_of_very_many_paths_are_read_back_quickly() {
    const COUNT: usize = 20_000;
    let mut records: Vec<String> = Vec::new();
    for n in 0..COUNT {
        records.push(format!("MM dir/file-{n:06}.txt"));
    }
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    let rows = rows(&records);
    let mut model = discards(Place::Local);
    assert!(model.open_undo_all(&rows));
    for effect in effects(&mut model) {
        match effect {
            Effect::Record { ticket, paths } => {
                model.recorded(ticket, vec![recorded("x", "x"); paths.len()]);
            }
            Effect::Checks { ticket } => model.checks_done(ticket, Checks::Passed),
            Effect::ProbeTrash { .. } | Effect::Close { .. } => {}
        }
    }
    assert!(model.confirm_undo_all());
    let Some(Step::Restore(request)) = model.next_step() else {
        panic!("a restore");
    };
    let results = request
        .targets
        .iter()
        .enumerate()
        .map(|(at, target)| PathResult {
            path: target.path.clone(),
            outcome: if at % 2 == 0 {
                PathOutcome::Skipped(SkipReason::ChangedSinceAsked)
            } else {
                PathOutcome::Done
            },
        })
        .collect();
    let started = std::time::Instant::now();
    model.restored(DiscardOutcome::Finished(DiscardReport {
        paths: results,
        message: None,
    }));
    let Some(Step::Unstage(request)) = model.next_step() else {
        panic!("an unstage");
    };
    let taken = started.elapsed();
    assert_eq!(request.targets.len(), COUNT / 2);
    assert!(
        taken < std::time::Duration::from_millis(1500),
        "{taken:?} for {COUNT} paths"
    );
}

// ── Smaller things ──────────────────────────────────────────────────────────

/// What an untracked row is told says what happened to it.
#[test]
fn an_untracked_row_is_told_what_kept_its_file() {
    // The unstage of its path was skipped: it is not tracked again.
    let rows = rows(&["D  f.txt", "?? f.txt"]);
    let mut model = confirmed_run(&rows);
    model.next_step();
    model.unstaged(report(vec![(
        "f.txt",
        PathOutcome::Skipped(SkipReason::NoLongerAsConfirmed),
    )]));
    let lines = model.result().unwrap().lines().join("\n");
    assert!(!lines.contains("tracked again"), "{lines}");
    assert!(lines.contains("Untracked: 1 skipped"), "{lines}");

    // Nothing was removed at all: the file is certainly there.
    let rows = [find(&self::rows(&["?? n.txt"]), Section::Untracked, "n.txt").clone()];
    let mut model = discards(Place::Local);
    ask_ready(&mut model, &rows[0], Some(true));
    assert!(model.confirm());
    model.next_step();
    model.deleted(vec![UntrackedOutcome::Failed("permission denied".into())]);
    let lines = model.result().unwrap().lines().join("\n");
    assert!(lines.contains("permission denied"), "{lines}");
}

/// Metadata that goes away while git runs leaves nothing busy for good.
#[cfg(unix)]
#[test]
fn metadata_that_goes_missing_mid_run_still_ends_the_step() {
    if app_harness::isolated("metadata_that_goes_missing_mid_run_still_ends_the_step") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    let (started, release) = (temp.path().join("started"), temp.path().join("release"));
    std::env::set_var(
        made_app::GIT_PROGRAM_ENV,
        gated_git(temp.path(), " restore --worktree", &started, &release),
    );
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    let id = undo.id;
    undo.ask(Section::Changes, "a.txt");
    undo.confirm();
    undo.app.pump_until(|_| started.exists());
    undo.app.model.workspace_mut(id).unwrap().forget_worktree();
    undo.app.settle();
    assert!(undo.explorer().discards().is_busy());
    fs::write(&release, "").unwrap();
    undo.app
        .pump_until(|app| !app.explorer(id).discards().is_busy());
}

/// A write that a closed tab left running is stopped when the app quits.
#[cfg(unix)]
#[test]
fn quitting_stops_a_discard_whose_tab_was_closed() {
    if app_harness::isolated("quitting_stops_a_discard_whose_tab_was_closed") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    let pid_file = temp.path().join("sleep.pid");
    std::env::set_var(
        made_app::GIT_PROGRAM_ENV,
        hanging_restore_git(temp.path(), &pid_file),
    );
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    let id = undo.id;
    undo.ask(Section::Changes, "a.txt");
    undo.confirm();
    undo.app
        .pump_until(|_| fs::read_to_string(&pid_file).is_ok_and(|pid| !pid.trim().is_empty()));
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_owned();
    assert!(undo.app.model.close_workspace(id));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(alive(&pid), "closing a tab lets the write finish");
    undo.app.model.shutdown();
    for _ in 0..100 {
        if !alive(&pid) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let stopped = !alive(&pid);
    let _ = std::process::Command::new("kill").arg(&pid).status();
    assert!(stopped, "quitting stops it");
}

mod isolation {
    /// The isolated helper fails when no test ran in its child, as with a name
    /// that leaves the module out.
    #[test]
    fn the_isolated_helper_checks_that_a_test_ran() {
        let outcome = std::panic::catch_unwind(|| {
            crate::app_harness::isolated("the_isolated_helper_checks_that_a_test_ran")
        });
        assert!(outcome.is_err(), "nothing ran, and that must not pass");
    }
}

/// A submodule is known however large the index is; when git cannot say, no
/// row of "Changes" that was asked about offers Undo.
#[test]
fn a_submodule_is_excluded_with_a_large_index_and_an_unknown_answer_offers_no_undo() {
    if app_harness::isolated(
        "a_submodule_is_excluded_with_a_large_index_and_an_unknown_answer_offers_no_undo",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "x\n")]);
    let commit = git(&root, &["rev-parse", "HEAD"]);
    let blob = git(&root, &["rev-parse", "HEAD:a.txt"]);
    let mut list = format!("160000 {commit}\tsub\n");
    for n in 0..40_000 {
        list.push_str(&format!("100644 {blob}\tmany/file-{n:06}.txt\n"));
    }
    let list_file = temp.path().join("list");
    fs::write(&list_file, list).unwrap();
    assert!(std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["update-index", "--index-info"])
        .stdin(fs::File::open(&list_file).unwrap())
        .status()
        .unwrap()
        .success());
    let changed = [root.join("a.txt"), root.join("sub")];
    let read = |program: &str| {
        made_app::discard_support::read_submodules(
            &made_app::worktree::GitRunner::with_program(program),
            &root,
            &changed,
        )
    };
    assert_eq!(read("git"), BTreeSet::from([root.join("sub")]));
    assert_eq!(
        read("/no/such/git"),
        BTreeSet::from(changed.clone()),
        "unknown: none of them offers Undo"
    );
}

/// A question that was out of sight is seen anew before it acts.
#[test]
fn a_dialog_that_was_hidden_waits_again_before_it_acts() {
    if app_harness::isolated("a_dialog_that_was_hidden_waits_again_before_it_acts") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    undo.open_undo_all();
    undo.pass_time();
    assert!(undo.explorer().discards().is_armed());
    let aim = undo
        .app
        .response(undo.ids().dialog("confirm"))
        .rect
        .center();
    let other = undo.app.open_workspace(temp.path());
    undo.app.settle();
    let first = undo.id;
    undo.app.model.switch_workspace(first);
    undo.app.render();
    undo.click_at(aim);
    assert!(!undo.explorer().discards().is_busy(), "it just reappeared");
    assert!(undo.explorer().discards().dialog_open());
    undo.pass_time();
    undo.click_at(aim);
    assert!(undo.explorer().discards().is_busy());
    undo.finish();
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "base\n");
    let _ = other;
}

/// A write that cannot start because another one runs is reported as not
/// started, not as unknown, and touches nothing.
#[cfg(unix)]
#[test]
fn a_step_refused_as_busy_is_reported_as_not_attempted() {
    if app_harness::isolated("a_step_refused_as_busy_is_reported_as_not_attempted") {
        return;
    }
    use made_app::worktree::{DiscardOps, DiscardRequest, DiscardTarget, GitGate, GitRunner};
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("a.txt", "base\n")]);
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    let second = second_repo(temp.path(), &[("f.txt", "base\n")]);
    fs::write(second.join("f.txt"), "edited\n").unwrap();
    let (started, release) = (temp.path().join("started"), temp.path().join("release"));
    let gated = gated_git(temp.path(), " restore --worktree", &started, &release);
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    let id = undo.id;
    undo.ask(Section::Changes, "a.txt");
    undo.app.pump_until(|app| {
        app.explorer(id)
            .discards()
            .inline()
            .is_some_and(|inline| inline.can_confirm)
    });
    let mut busy = DiscardOps::new(GitRunner::with_program(&gated));
    let state = record_states(&second, &[PathBuf::from("f.txt")]).remove(0);
    busy.write(
        GitGate {
            generation: made_explorer::root_switch::RootGeneration::INITIAL,
            epoch: 9,
        },
        second.clone(),
        DiscardRequest {
            kind: DiscardKind::Restore,
            root: PathBuf::new(),
            targets: vec![DiscardTarget {
                path: "f.txt".into(),
                original: None,
                letter: 'M',
                state: Some(state),
            }],
        },
    )
    .unwrap();
    undo.app.pump_until(|_| started.exists());
    let workbench = undo.app.model.workspace_mut(id).unwrap();
    assert!(workbench.explorer_mut().unwrap().discards_mut().confirm());
    workbench.replace_discard_ops(busy);
    undo.app.render();
    let lines = undo
        .explorer()
        .discards()
        .result()
        .expect("it ended at once")
        .lines()
        .join("\n");
    assert!(lines.contains("Changes: not attempted"), "{lines}");
    assert!(
        lines.contains("Another change is still running."),
        "{lines}"
    );
    assert!(!lines.contains("unknown"), "{lines}");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "edited\n");
    fs::write(&release, "").unwrap();
    undo.app.pump_until(|_| {
        fs::read_to_string(second.join("f.txt")).is_ok_and(|text| text == "base\n")
    });
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "edited\n");
}

/// A question about one working tree does not become one about another, and a
/// confirmed discard runs where it was confirmed or not at all.
#[test]
fn a_discard_confirmed_for_another_working_tree_is_dropped() {
    if app_harness::isolated("a_discard_confirmed_for_another_working_tree_is_dropped") {
        return;
    }
    let rows = rows(&["M  s.txt"]);
    let mut model = discards(Place::Local);
    model.set_toplevel(Path::new("/work"));
    ask_ready(&mut model, &rows[0], None);
    model.set_toplevel(Path::new("/other"));
    assert!(model.inline().is_none(), "the question closed");
    open_dialog(&mut model, &rows);
    model.set_toplevel(Path::new("/work"));
    assert!(!model.dialog_open(), "the dialog closed");

    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path(), &[("s.txt", "base\n")]);
    let second = second_repo(temp.path(), &[("s.txt", "base\n")]);
    for root in [&root, &second] {
        fs::write(root.join("s.txt"), "staged\n").unwrap();
        git(root, &["add", "s.txt"]);
    }
    let mut undo = Undo::open(&root, &temp.path().join("trash"));
    let row = undo.view_row(Section::Staged, "s.txt").clone();
    let id = undo.id;
    {
        let pane = undo
            .app
            .model
            .workspace_mut(id)
            .unwrap()
            .explorer_mut()
            .unwrap();
        pane.discards_mut().set_toplevel(&second);
        assert!(pane.discards_mut().ask(&row));
        assert!(pane.discards_mut().confirm());
    }
    undo.app.render();
    assert!(!undo.explorer().discards().is_busy(), "nothing is kept");
    let lines = undo.explorer().discards().result().unwrap().lines();
    assert_eq!(lines[0], "Staged Changes: not attempted");
    for root in [&root, &second] {
        assert_eq!(status(root), vec!["M  s.txt".to_owned()]);
    }
}

/// A row that moves, as when a row above it goes, takes its check to another
/// place: it waits there before it acts.
#[test]
fn a_check_that_moves_waits_again() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(2);
    rows.click(rows.undo(2));
    rows.answer(true);
    rows.pass_time();
    assert!(rows.model.is_armed());
    // The pointer rests where the check of this row is about to be.
    let moved = rows.response(rows.confirm(2)).rect.center() - egui::vec2(0.0, ROW_HEIGHT + 2.0);
    rows.frame(vec![egui::Event::PointerMoved(moved)]);
    rows.rows.remove(0);
    rows.click_at(moved);
    assert!(!rows.model.is_busy(), "it just came under the pointer");
    assert!(rows.model.inline().is_some());
    rows.pass_time();
    rows.click_at(moved);
    assert!(rows.model.is_busy());
}

/// Waiting, hovering, focusing and pressing do not restart the delay: it runs
/// from the last change of what is asked.
#[test]
fn the_delay_is_not_restarted_by_hover_focus_or_a_press() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(0);
    rows.click(rows.undo(0));
    rows.answer(false);
    let confirm = rows.confirm(0);
    let aim = rows.response(confirm).rect.center();
    // 24 frames, 0.4 seconds, of everything a hand does meanwhile.
    for _ in 0..4 {
        rows.click_at(aim);
        rows.frame(vec![egui::Event::PointerMoved(aim - egui::vec2(60.0, 0.0))]);
        rows.ctx.memory_mut(|memory| memory.request_focus(confirm));
        rows.frame(Vec::new());
        rows.frame(Vec::new());
    }
    assert!(!rows.model.is_busy() && rows.model.inline().is_some());
    for _ in 0..8 {
        rows.frame(Vec::new());
    }
    assert!(rows.model.is_armed(), "half a second after the last change");
    rows.click_at(aim);
    assert!(rows.model.is_busy());

    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    assert!(view.model.open_undo_all(&mixed_rows()));
    view.answer();
    let aim = view.rect("confirm").unwrap().center();
    for _ in 0..7 {
        view.click_at(aim);
        view.frame(vec![egui::Event::PointerMoved(
            aim - egui::vec2(0.0, 120.0),
        )]);
    }
    assert_eq!(view.choice.take(), None);
    for _ in 0..6 {
        view.frame(Vec::new());
    }
    assert!(view.model.is_armed());
    view.click_at(aim);
    assert_eq!(view.choice.take(), Some(DialogChoice::UndoAll));
}

/// The press that a release ends decides whether it confirms, also when the
/// release of an early press and a new press come in one frame.
#[test]
fn a_release_and_a_new_press_in_one_frame_do_not_confirm_an_early_press() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(0);
    rows.click(rows.undo(0));
    rows.answer(false);
    let aim = rows.response(rows.confirm(0)).rect.center();
    rows.frame(vec![egui::Event::PointerMoved(aim)]);
    rows.frame(vec![Rows::pointer_button(aim, true)]);
    rows.pass_time();
    assert!(rows.model.is_armed());
    rows.frame(vec![
        Rows::pointer_button(aim, false),
        Rows::pointer_button(aim, true),
    ]);
    assert!(!rows.model.is_busy(), "the early press ended there");
    rows.frame(vec![Rows::pointer_button(aim, false)]);
    assert!(rows.model.is_busy(), "the new press counts");

    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    assert!(view.model.open_undo_all(&mixed_rows()));
    view.answer();
    let aim = view.rect("confirm").unwrap().center();
    view.frame(vec![egui::Event::PointerMoved(aim)]);
    view.frame(vec![Rows::pointer_button(aim, true)]);
    view.pass_time();
    view.frame(vec![
        Rows::pointer_button(aim, false),
        Rows::pointer_button(aim, true),
    ]);
    assert_eq!(view.choice.take(), None, "the early press ended there");
    // Early release, then a whole click, in one frame: in doubt, nothing.
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    assert!(view.model.open_undo_all(&mixed_rows()));
    view.answer();
    view.frame(vec![egui::Event::PointerMoved(aim)]);
    view.frame(vec![Rows::pointer_button(aim, true)]);
    view.pass_time();
    view.frame(vec![
        Rows::pointer_button(aim, false),
        Rows::pointer_button(aim, true),
        Rows::pointer_button(aim, false),
    ]);
    assert_eq!(view.choice.take(), None);
    view.click_at(aim);
    assert_eq!(view.choice.take(), Some(DialogChoice::UndoAll));
}

/// A stall is not time in which the question was seen: a frame adds at most a
/// tenth of a second to the delay.
#[test]
fn a_stalled_frame_does_not_use_up_the_delay() {
    let mut rows = painted_rows(Place::Local);
    rows.hover_row(0);
    rows.click(rows.undo(0));
    rows.answer(false);
    let aim = rows.response(rows.confirm(0)).rect.center();
    rows.frame(vec![egui::Event::PointerMoved(aim)]);
    rows.time += 5.0;
    rows.frame(Vec::new());
    rows.frame(Vec::new());
    assert!(!rows.model.is_armed(), "nobody saw it for that long");
    rows.click_at(aim);
    assert!(!rows.model.is_busy());
    rows.pass_time();
    rows.click_at(aim);
    assert!(rows.model.is_busy());
}

/// Time under another dialog is not time in which the question was seen.
#[test]
fn a_dialog_that_another_one_covered_waits_again_before_it_acts() {
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Local);
    assert!(view.model.open_undo_all(&mixed_rows()));
    view.answer();
    view.pass_time();
    assert!(view.model.is_armed());
    view.covered = true;
    view.pass_time();
    view.covered = false;
    view.frame(Vec::new());
    let aim = view.rect("confirm").unwrap().center();
    view.click_at(aim);
    assert_eq!(view.choice.take(), None, "it was just uncovered");
    view.pass_time();
    view.click_at(aim);
    assert_eq!(view.choice.take(), Some(DialogChoice::UndoAll));
}

/// Scenario `A double click does not confirm`: Undo, double-clicked or clicked
/// many times, asks and undoes nothing.
#[test]
fn a_double_click_on_undo_confirms_nothing() {
    for index in [0, 1, 2] {
        let mut rows = painted_rows(Place::Local);
        rows.hover_row(index);
        let aim = rows.response(rows.undo(index)).rect.center();
        for clicks in 1..=5 {
            rows.click_at(aim);
            rows.answer(true);
            assert!(!rows.model.is_busy(), "{clicks} clicks on Undo of {index}");
            assert_eq!(
                rows.model.inline().is_some(),
                clicks % 2 == 1,
                "Undo asks, and Cancel takes its place"
            );
        }
        let check = aim - egui::vec2(26.0, 0.0);
        rows.click_at(check);
        assert!(!rows.model.is_busy(), "an early click on the check");
        rows.pass_time();
        rows.click_at(check);
        assert!(rows.model.is_busy(), "a later one confirms");
    }
}

// ── Rows of a server: identity by exact bytes (D2.6) ────────────────────────

use made_app::git_discard_view::{RemoteEffect, RemoteStep, Ticket, TOO_MANY_FOR_SERVER};
use made_app::remote_discard::DiscardPlace;
use made_app::remote_workspace::{RemoteGitGroup, RemoteGitRow, NEEDS_UPDATED_HELPER};
use made_remote::git::ChangeKind as RemoteKind;
use made_remote::protocol::{
    DiscardItem, DiscardItems, DiscardRecord, DiscardVerb, GitPath, RemotePath, MAX_DISCARD_PATHS,
};

fn server_path(bytes: &[u8]) -> RemotePath {
    RemotePath::new([b"/work/", bytes].concat()).unwrap()
}

fn server_place() -> DiscardPlace {
    DiscardPlace {
        root: RemotePath::new("/work").unwrap(),
        toplevel: RemotePath::new("/work").unwrap(),
    }
}

/// Section, letter, name in bytes and previous name.
type ServerRow<'a> = (&'static str, char, &'a [u8], Option<&'a [u8]>);

/// Rows of a server as its git view lists them.
fn server_rows_with(rows: &[ServerRow<'_>], submodule: &dyn Fn(&GitPath) -> bool) -> Vec<RowView> {
    let mut groups: Vec<RemoteGitGroup> = Vec::new();
    for (title, letter, name, original) in rows {
        if groups.last().is_none_or(|group| group.title != *title) {
            groups.push(RemoteGitGroup {
                title,
                rows: Vec::new(),
            });
        }
        groups.last_mut().unwrap().rows.push(RemoteGitRow {
            path: server_path(name),
            original: original.map(server_path),
            letter: *letter,
            kind: RemoteKind::Modified,
            directory: false,
        });
    }
    RowView::rows_of_server(&groups, &server_place(), submodule)
}

fn server_rows(rows: &[ServerRow<'_>]) -> Vec<RowView> {
    server_rows_with(rows, &|_| false)
}

fn server_model() -> Discards {
    let mut model = Discards::for_server();
    model.set_server_place(Some(server_place()));
    model
}

fn exact(path: &[u8]) -> GitPath {
    GitPath::new(path).unwrap()
}

/// A record as a server sends one, which says which path it is of.
fn server_record(path: &GitPath) -> DiscardRecord {
    let hash = path.as_bytes().iter().fold(7_u64, |hash, byte| {
        hash.wrapping_mul(1_099_511_628_211)
            .wrapping_add(u64::from(*byte))
    });
    let seal = exact(format!("{hash:016x}").as_bytes());
    serde_json::from_value(serde_json::json!({
        "s": RecordedState::unreadable(),
        "k": String::from(seal),
    }))
    .unwrap()
}

fn remote_effects(model: &mut Discards) -> Vec<RemoteEffect> {
    std::iter::from_fn(|| model.take_remote_effect()).collect()
}

/// What the open question asks to be recorded, answered like a server.
fn answer_records(model: &mut Discards) -> Option<(Ticket, Vec<GitPath>)> {
    let asked = remote_effects(model)
        .into_iter()
        .find_map(|effect| match effect {
            RemoteEffect::Record { ticket, paths } => Some((ticket, paths)),
            _ => None,
        })?;
    let records: Vec<_> = asked
        .1
        .iter()
        .map(|path| (path.clone(), server_record(path)))
        .collect();
    model.remote_recorded(asked.0, records);
    Some(asked)
}

/// Open the Undo all dialog, answer it and confirm it.
fn confirmed_on_server(rows: &[RowView]) -> Discards {
    let mut model = server_model();
    assert!(model.open_undo_all(rows));
    let effects = remote_effects(&mut model);
    for effect in effects {
        match effect {
            RemoteEffect::Record { ticket, paths } => {
                let records: Vec<_> = paths
                    .iter()
                    .map(|path| (path.clone(), server_record(path)))
                    .collect();
                model.remote_recorded(ticket, records);
            }
            RemoteEffect::Checks { ticket } => model.checks_done(ticket, Checks::Passed),
            RemoteEffect::Close { .. } => {}
        }
    }
    assert!(model.confirm_undo_all());
    model
}

fn step_of(model: &mut Discards, verb: DiscardVerb) -> DiscardItems {
    let RemoteStep {
        verb: got,
        items,
        place,
    } = model.next_remote_step().expect("a step");
    assert_eq!(got, verb);
    assert_eq!(place, server_place());
    assert!(
        items.encode(verb).is_ok(),
        "a request the protocol refuses: {items:?}"
    );
    items
}

/// `a\b` is one file of a server and `a/b` another, on every client: they are
/// two rows, with their own widgets, questions, records, targets and results.
#[test]
fn a_backslash_in_a_name_of_a_server_is_no_separator_on_any_client() {
    let rows = server_rows(&[
        (GROUP_CHANGES, 'M', b"a/b", None),
        (GROUP_CHANGES, 'M', b"a\\b", None),
    ]);
    assert_ne!(rows[0].row_ref(), rows[1].row_ref());
    let ids = DiscardIds::new(egui::Id::unique("git-view"));
    assert_ne!(ids.undo(&rows[0].row_ref()), ids.undo(&rows[1].row_ref()));
    assert!(rows[1].is_server_row(GROUP_CHANGES, &server_path(b"a\\b")));
    assert!(!rows[1].is_server_row(GROUP_CHANGES, &server_path(b"a/b")));
    assert!(!rows[1].is_server_row(GROUP_STAGED, &server_path(b"a\\b")));

    for (row, name) in [(&rows[0], &b"a/b"[..]), (&rows[1], &b"a\\b"[..])] {
        let mut model = server_model();
        model.set_rows(&rows);
        assert!(model.ask(row));
        assert!(model.take_effect().is_none(), "nothing local is asked");
        let (_, paths) = answer_records(&mut model).expect("a recording");
        assert_eq!(paths, [exact(name)]);
        assert_eq!(model.inline().unwrap().row, row.row_ref());
        assert!(model.confirm());
        assert!(model.next_step().is_none(), "nothing local is run");
        let items = step_of(&mut model, DiscardVerb::Restore);
        assert_eq!(items.0.len(), 1);
        assert_eq!(items.0[0].path, exact(name));
        assert_eq!(items.0[0].letter, Some('M'));
        assert_eq!(items.0[0].record, Some(server_record(&exact(name))));
        model.remote_written(
            DiscardVerb::Restore,
            &[PathOutcome::Skipped(SkipReason::ChangedSinceAsked)],
            None,
        );
        let shown = model.surface(&|_| true);
        assert_eq!(shown.rows.len(), 1);
        assert_eq!(shown.rows[0].0, row.row_ref(), "the result of that row");
    }

    // The staged change of `a\b` keeps its place when only its own restore was
    // skipped, and the untracked `a/b` is not held by a staged `a\b`.
    let rows = server_rows(&[
        (GROUP_STAGED, 'M', b"a/b", None),
        (GROUP_STAGED, 'M', b"a\\b", None),
        (GROUP_CHANGES, 'M', b"a/b", None),
        (GROUP_CHANGES, 'M', b"a\\b", None),
    ]);
    let mut model = confirmed_on_server(&rows);
    let restore = step_of(&mut model, DiscardVerb::Restore);
    assert_eq!(restore.0[0].path, exact(b"a/b"));
    assert_eq!(restore.0[1].path, exact(b"a\\b"));
    model.remote_written(
        DiscardVerb::Restore,
        &[
            PathOutcome::Done,
            PathOutcome::Skipped(SkipReason::MissingContent),
        ],
        None,
    );
    let unstage = step_of(&mut model, DiscardVerb::Unstage);
    let named: Vec<_> = unstage.0.iter().map(|item| item.path.clone()).collect();
    assert_eq!(named, [exact(b"a/b")], "only the restored one is unstaged");
    model.remote_written(DiscardVerb::Unstage, &[PathOutcome::Done], None);
    let lines = model.result().unwrap().lines().join("\n");
    assert!(
        lines.contains("Staged Changes: 1 done, 1 skipped"),
        "{lines}"
    );

    let rows = server_rows(&[
        (GROUP_STAGED, 'D', b"a\\b", None),
        (GROUP_UNTRACKED, 'U', b"a/b", None),
        (GROUP_UNTRACKED, 'U', b"a\\b", None),
    ]);
    let mut model = confirmed_on_server(&rows);
    step_of(&mut model, DiscardVerb::Unstage);
    model.remote_written(DiscardVerb::Unstage, &[PathOutcome::Done], None);
    let delete = step_of(&mut model, DiscardVerb::Delete);
    let named: Vec<_> = delete.0.iter().map(|item| item.path.clone()).collect();
    assert_eq!(
        named,
        [exact(b"a/b")],
        "only the name that is tracked again is kept"
    );
}

#[test]
fn the_missing_mark_the_submodules_and_the_unsaved_file_are_told_by_exact_bytes() {
    let rows = server_rows_with(
        &[
            (GROUP_STAGED, 'A', b"a/b", None),
            (GROUP_STAGED, 'A', b"a\\b", None),
            (GROUP_STAGED, 'A', b"n\xff", None),
            (GROUP_STAGED, 'A', b"n\xfe", None),
            (GROUP_CHANGES, 'D', b"a\\b", None),
            (GROUP_CHANGES, 'D', b"n\xfe", None),
            (GROUP_CHANGES, 'M', b"sub/x", None),
            (GROUP_CHANGES, 'M', b"sub\\x", None),
        ],
        &|path| path.as_bytes() == b"sub\\x",
    );
    let missing: Vec<bool> = rows[..4].iter().map(|row| row.working_missing).collect();
    assert_eq!(missing, [false, true, false, true]);
    assert!(rows[6].offers_undo());
    assert!(!rows[7].offers_undo(), "only the submodule");

    for (open, marked) in [(&b"sub/x"[..], true), (&b"sub\\x"[..], false)] {
        let mut model = server_model();
        model.set_unsaved_on_server(Some(&server_path(open)));
        assert!(model.ask(&rows[6]));
        assert_eq!(model.inline().unwrap().unsaved, marked, "{open:?}");
    }
}

#[test]
fn names_that_are_not_text_or_differ_only_by_case_are_rows_of_their_own() {
    let rows = server_rows(&[
        (GROUP_UNTRACKED, 'U', b"Case", None),
        (GROUP_UNTRACKED, 'U', b"case", None),
        (GROUP_UNTRACKED, 'U', b"n\xfe", None),
        (GROUP_UNTRACKED, 'U', b"n\xff", None),
        (GROUP_UNTRACKED, 'U', "n\u{fffd}".as_bytes(), None),
    ]);
    let refs: BTreeSet<_> = rows.iter().map(RowView::row_ref).collect();
    assert_eq!(refs.len(), rows.len());
    assert!(
        rows.iter().all(RowView::offers_undo),
        "the bytes travel as they are, whatever this machine can name"
    );
    assert_ne!(
        rows[2].display_path(),
        rows[3].display_path(),
        "names that are not text are told apart where they are shown"
    );
    let mut model = confirmed_on_server(&rows);
    let delete = step_of(&mut model, DiscardVerb::Delete);
    let named: Vec<&[u8]> = delete.0.iter().map(|item| item.path.as_bytes()).collect();
    assert_eq!(
        named,
        [
            &b"Case"[..],
            b"case",
            b"n\xfe",
            b"n\xff",
            "n\u{fffd}".as_bytes()
        ]
    );
    for item in &delete.0 {
        assert_eq!(item.record, Some(server_record(&item.path)));
        assert_eq!((item.letter, &item.original), (None, &None));
    }
}

/// A copy carries its previous path, exactly, and the unstage names both.
#[test]
fn a_copy_or_rename_of_a_server_carries_its_previous_path_and_is_held_with_it() {
    let rows = server_rows(&[
        (GROUP_STAGED, COPY_LETTER, b"c\\copy", Some(b"c/from")),
        (GROUP_STAGED, 'R', b"new", Some(b"old\xff")),
        (GROUP_STAGED, 'R', b"lost", None),
        (GROUP_CHANGES, 'M', b"new", None),
        (GROUP_CHANGES, 'M', b"old/ff", None),
    ]);
    assert!(rows[0].offers_undo());
    assert!(!rows[2].offers_undo(), "its previous path is outside");
    let mut model = confirmed_on_server(&rows);
    let restore = step_of(&mut model, DiscardVerb::Restore);
    assert!(restore.0.iter().all(|item| item.original.is_none()));
    model.remote_written(
        DiscardVerb::Restore,
        &[
            PathOutcome::Done,
            PathOutcome::Skipped(SkipReason::MissingContent),
        ],
        None,
    );
    let unstage = step_of(&mut model, DiscardVerb::Unstage);
    assert_eq!(unstage.0.len(), 2);
    assert_eq!(unstage.0[0].letter, Some(COPY_LETTER));
    assert_eq!(unstage.0[0].original, Some(exact(b"c/from")));
    assert_eq!(unstage.0[1].path, exact(b"new"));
    assert_eq!(unstage.0[1].original, Some(exact(b"old\xff")));
    assert!(unstage.0.iter().all(|item| item.record.is_none()));

    // With a skipped restore of its new path the rename is left out whole.
    let mut model = confirmed_on_server(&rows);
    step_of(&mut model, DiscardVerb::Restore);
    model.remote_written(
        DiscardVerb::Restore,
        &[PathOutcome::StillChanged, PathOutcome::Done],
        None,
    );
    let unstage = step_of(&mut model, DiscardVerb::Unstage);
    assert_eq!(unstage.0.len(), 1, "{unstage:?}");
    assert_eq!(unstage.0[0].path, exact(b"c\\copy"));
}

/// A file with a restore row and an untracked row is recorded once, and both
/// its requests carry that record.
#[test]
fn a_path_with_two_rows_is_recorded_once() {
    let rows = server_rows(&[
        (GROUP_CHANGES, 'M', b"both", None),
        (GROUP_UNTRACKED, 'U', b"both", None),
        (GROUP_UNTRACKED, 'U', b"other", None),
    ]);
    let mut model = server_model();
    assert!(model.open_undo_all(&rows));
    let asked = remote_effects(&mut model);
    let RemoteEffect::Record { ticket, paths } = &asked[0] else {
        panic!("{asked:?}")
    };
    assert_eq!(*paths, [exact(b"both"), exact(b"other")]);
    assert!(
        DiscardItems(paths.iter().cloned().map(DiscardItem::path).collect())
            .encode(DiscardVerb::Record)
            .is_ok()
    );
    let records: Vec<_> = paths
        .iter()
        .map(|path| (path.clone(), server_record(path)))
        .collect();
    model.remote_recorded(*ticket, records);
    model.checks_done(*ticket, Checks::Passed);
    assert!(model.confirm_undo_all());
    let restore = step_of(&mut model, DiscardVerb::Restore);
    assert_eq!(restore.0[0].record, Some(server_record(&exact(b"both"))));
    model.remote_written(DiscardVerb::Restore, &[PathOutcome::Done], None);
    let delete = step_of(&mut model, DiscardVerb::Delete);
    assert_eq!(delete.0.len(), 2);
}

/// A local row is never asked about as a server's, nor the other way round.
#[test]
fn a_row_of_the_other_side_is_never_asked_about() {
    let local = rows(&[" M a.txt"]);
    let remote = server_rows(&[(GROUP_CHANGES, 'M', b"a.txt", None)]);
    let mut model = server_model();
    assert!(!model.ask(&local[0]));
    assert!(!model.open_undo_all(&local));
    let mut model = discards(Place::Local);
    assert!(!model.ask(&remote[0]));
    assert!(!model.open_undo_all(&remote));
    let mut nowhere = Discards::for_server();
    assert!(!nowhere.ask(&remote[0]), "no place to act in is known");
}

/// Local names keep their identity: equal exactly when the paths are.
#[test]
fn local_rows_are_told_apart_exactly_as_their_paths_are() {
    use made_app::git_discard_view::ExactPath;
    for (one, other, same) in [
        ("/work/a/b", "/work/a/b", true),
        ("/work/a//b", "/work/a/b", true),
        ("/work/a", "/work/a/b", false),
        ("/work/ab", "/work/a/b", false),
        ("/work/A", "/work/a", false),
        ("work/a", "/work/a", false),
    ] {
        let (one, other) = (Path::new(one), Path::new(other));
        assert_eq!(one == other, same, "control");
        assert_eq!(ExactPath::local(one) == ExactPath::local(other), same);
    }
    let backslash = ExactPath::local(Path::new("/work/a\\b"));
    let slash = ExactPath::local(Path::new("/work/a/b"));
    assert_eq!(backslash == slash, cfg!(windows));
    let rows = rows(&[" M both.txt", "M  both.txt"]);
    assert_ne!(rows[0].row_ref(), rows[1].row_ref());
    assert_eq!(rows[0].row_ref().path, rows[1].row_ref().path);
}

// ── Rows of a server: questions, the dialog and its bounds (D2.1) ────────────

/// Scenario `Permanent deletion of an untracked file`, `Undo all on an SSH
/// workspace states permanence`.
#[test]
fn an_untracked_file_of_a_server_is_always_asked_about_as_a_permanent_deletion() {
    let rows = server_rows(&[
        (GROUP_CHANGES, 'M', b"a.txt", None),
        (GROUP_UNTRACKED, 'U', b"n.txt", None),
        (GROUP_UNTRACKED, 'U', b"o.txt", None),
    ]);
    let mut model = server_model();
    assert!(model.ask(&rows[1]));
    assert_eq!(
        model.inline().unwrap().question.text(),
        "Delete n.txt permanently?"
    );
    assert!(model
        .inline()
        .unwrap()
        .confirm_tooltip
        .contains(CANNOT_UNDO));
    assert!(!model.confirm(), "nothing is recorded yet");
    assert!(answer_records(&mut model).is_some());
    assert!(model.inline().unwrap().can_confirm);
    model.cancel();
    assert!(model.next_remote_step().is_none());

    assert!(model.open_undo_all(&rows));
    let dialog = model.dialog().unwrap().clone();
    assert!(dialog
        .lines
        .contains(&"Untracked: 2 files deleted permanently on the server".to_owned()));
    assert!(dialog
        .warnings
        .contains(&"Discarded changes cannot be recovered.".to_owned()));
    assert!(dialog.pending && !dialog.can_confirm);
    assert!(!model.confirm_undo_all());
    assert!(model.take_effect().is_none(), "no trash of this machine");
    model.cancel_undo_all();
    assert!(model.next_remote_step().is_none());
}

/// Scenario `Remote transfer limits` (the first case).
#[test]
fn an_undo_all_beyond_the_transfer_bound_offers_only_cancel_and_asks_nothing() {
    let name = |at: u32| format!("f{at:06}").into_bytes();
    let rows = |count: u32, title: &'static str, letter: char| {
        let group = RemoteGitGroup {
            title,
            rows: (0..count)
                .map(|at| RemoteGitRow {
                    path: server_path(&name(at)),
                    original: None,
                    letter,
                    kind: RemoteKind::Modified,
                    directory: false,
                })
                .collect(),
        };
        RowView::rows_of_server(&[group], &server_place(), &|_| false)
    };
    for (title, letter) in [
        (GROUP_CHANGES, 'M'),
        (GROUP_STAGED, 'M'),
        (GROUP_UNTRACKED, 'U'),
    ] {
        let mut model = server_model();
        assert!(model.open_undo_all(&rows(MAX_DISCARD_PATHS + 1, title, letter)));
        let dialog = model.dialog().unwrap();
        assert_eq!(dialog.refusal.as_deref(), Some(TOO_MANY_FOR_SERVER));
        assert!(dialog.cancel_only && !dialog.can_confirm);
        assert!(remote_effects(&mut model).is_empty(), "nothing is asked");
        assert!(!model.confirm_undo_all());
        assert!(model.next_remote_step().is_none());
    }
    let mut model = server_model();
    assert!(model.open_undo_all(&rows(MAX_DISCARD_PATHS, GROUP_STAGED, 'M')));
    assert!(
        model.dialog().unwrap().refusal.is_none(),
        "the bound itself"
    );
}

/// The paths fit, the writes with their records do not: refused once that is
/// known, before anything is written.
#[test]
fn an_undo_all_whose_write_would_not_fit_is_refused_once_it_is_recorded() {
    let long = "x".repeat(240);
    let group = RemoteGitGroup {
        title: GROUP_CHANGES,
        rows: (0..20_500_u32)
            .map(|at| {
                let name = std::iter::repeat_n(long.as_str(), 10)
                    .chain([format!("{at:06}").as_str()])
                    .collect::<Vec<_>>()
                    .join("/");
                RemoteGitRow {
                    path: server_path(name.as_bytes()),
                    original: None,
                    letter: 'M',
                    kind: RemoteKind::Modified,
                    directory: false,
                }
            })
            .collect(),
    };
    let rows = RowView::rows_of_server(&[group], &server_place(), &|_| false);
    let mut model = server_model();
    assert!(model.open_undo_all(&rows));
    assert!(model.dialog().unwrap().refusal.is_none(), "control");
    let (ticket, _) = answer_records(&mut model).expect("a recording");
    model.checks_done(ticket, Checks::Passed);
    let dialog = model.dialog().unwrap();
    assert_eq!(dialog.refusal.as_deref(), Some(TOO_MANY_FOR_SERVER));
    assert!(dialog.cancel_only);
    assert!(!model.confirm_undo_all());
}

/// An answer for another question changes nothing, as locally.
#[test]
fn a_recording_of_another_question_is_not_this_ones() {
    let rows = server_rows(&[
        (GROUP_CHANGES, 'M', b"a.txt", None),
        (GROUP_CHANGES, 'M', b"b.txt", None),
    ]);
    let mut model = server_model();
    let ticket = |model: &mut Discards| {
        remote_effects(model)
            .into_iter()
            .find_map(|effect| match effect {
                RemoteEffect::Record { ticket, .. } => Some(ticket),
                _ => None,
            })
            .expect("a recording")
    };
    let records = || {
        [b"a.txt", b"b.txt"].map(|name| {
            let path = exact(name);
            let record = server_record(&path);
            (path, record)
        })
    };
    assert!(model.ask(&rows[0]));
    let first = ticket(&mut model);
    assert!(model.ask(&rows[0]), "asked anew");
    let second = ticket(&mut model);
    assert_ne!(first, second);
    model.remote_recorded(first, records());
    assert!(!model.inline().unwrap().can_confirm, "recorded earlier");
    model.remote_refused(first, "late");
    assert!(model.inline().is_some());
    model.remote_recorded(second, records());
    assert!(model.inline().unwrap().can_confirm);
    model.cancel();

    assert!(model.open_undo_all(&rows));
    let third = ticket(&mut model);
    model.remote_recorded(second, records());
    model.checks_done(third, Checks::Passed);
    assert!(!model.dialog().unwrap().can_confirm);
    model.remote_refused(second, "late");
    assert!(model.dialog().unwrap().refusal.is_none());
    model.remote_recorded(third, records());
    assert!(model.dialog().unwrap().can_confirm);
}

/// A recording that failed offers no write.
#[test]
fn a_recording_the_server_did_not_answer_offers_no_write() {
    let rows = server_rows(&[(GROUP_CHANGES, 'M', b"a.txt", None)]);
    let mut model = server_model();
    assert!(model.ask(&rows[0]));
    let Some(RemoteEffect::Record { ticket, .. }) = model.take_remote_effect() else {
        panic!("a recording")
    };
    model.remote_refused(ticket, "The server went away.");
    assert!(model.inline().is_none());
    assert!(!model.confirm());
    let shown = model.surface(&|_| true);
    assert!(shown.rows[0].1.contains("Not attempted"), "{shown:?}");
    assert!(shown.rows[0].1.contains("The server went away."));

    assert!(model.open_undo_all(&rows));
    let Some(RemoteEffect::Record { ticket, .. }) = remote_effects(&mut model)
        .into_iter()
        .find(|effect| matches!(effect, RemoteEffect::Record { .. }))
    else {
        panic!("a recording")
    };
    model.checks_done(ticket, Checks::Passed);
    model.remote_refused(ticket, "The server went away.");
    let dialog = model.dialog().unwrap();
    assert!(dialog.cancel_only && !dialog.can_confirm);
    assert!(!model.confirm_undo_all());
}

/// A connection lost mid-Undo all: every step not reported yet is unknown, and
/// what was reported stays.
#[test]
fn a_lost_connection_makes_every_step_not_reported_yet_unknown() {
    let rows = server_rows(&[
        (GROUP_STAGED, 'M', b"s.txt", None),
        (GROUP_CHANGES, 'M', b"a.txt", None),
        (GROUP_UNTRACKED, 'U', b"n.txt", None),
    ]);
    let mut model = confirmed_on_server(&rows);
    step_of(&mut model, DiscardVerb::Restore);
    model.remote_written(DiscardVerb::Restore, &[PathOutcome::Done], None);
    step_of(&mut model, DiscardVerb::Unstage);
    model.remote_lost("The connection was lost.");
    assert!(!model.is_busy());
    assert!(model.next_remote_step().is_none(), "nothing is tried again");
    let result = model.result().unwrap();
    assert!(result.reread());
    let lines = result.lines().join("\n");
    for expected in [
        "Changes: 1 done",
        "Staged Changes: 1 unknown",
        "Untracked: 1 unknown",
        "The connection was lost.",
    ] {
        assert!(lines.contains(expected), "{expected}: {lines}");
    }
}

/// Fewer outcomes than targets is an answer that says nothing of the rest.
#[test]
fn an_answer_for_a_step_that_is_not_out_changes_nothing() {
    let rows = server_rows(&[
        (GROUP_STAGED, 'M', b"s.txt", None),
        (GROUP_CHANGES, 'M', b"a.txt", None),
    ]);
    let mut model = confirmed_on_server(&rows);
    step_of(&mut model, DiscardVerb::Restore);
    model.remote_written(DiscardVerb::Unstage, &[PathOutcome::Done], None);
    model.remote_written(DiscardVerb::Delete, &[PathOutcome::Done], None);
    model.deleted(vec![UntrackedOutcome::Deleted]);
    assert!(model.is_busy(), "the restore is still out");
    assert!(model.next_remote_step().is_none());
    model.remote_written(DiscardVerb::Restore, &[], None);
    assert!(model.next_remote_step().is_none(), "unknown stops the rest");
    let lines = model.result().unwrap().lines().join("\n");
    assert!(lines.contains("Changes: 1 unknown"), "{lines}");
    assert!(lines.contains("Staged Changes: not attempted"), "{lines}");
}

/// Scenario `Confirming controls` over SSH: the check acts only once its
/// question was seen with everything answered, also when the answer is late.
#[test]
fn the_check_of_a_row_on_a_server_waits_out_the_delay_after_a_late_answer() {
    let mut rows = Rows::new(
        server_rows(&[(GROUP_UNTRACKED, 'U', b"n.txt", None)]),
        Place::Ssh,
        320.0,
    );
    rows.model = server_model();
    rows.hover_row(0);
    let undo = rows.undo(0);
    rows.click(undo);
    let Some(RemoteEffect::Record { ticket, paths }) = rows.model.take_remote_effect() else {
        panic!("a recording")
    };
    let check = rows.confirm(0);
    // Long before the answer: nothing to confirm, however long it was seen.
    rows.click(check);
    assert!(!rows.model.is_busy());
    let records: Vec<_> = paths
        .iter()
        .map(|path| (path.clone(), server_record(path)))
        .collect();
    rows.model.remote_recorded(ticket, records);
    // A press right after it arrived was meant for what was there before.
    let at = rows.response(check).rect.center();
    rows.frame(vec![egui::Event::PointerMoved(at)]);
    rows.frame(vec![Rows::pointer_button(at, true)]);
    rows.frame(vec![Rows::pointer_button(at, false)]);
    assert!(!rows.model.is_busy(), "the check acted at once");
    assert!(!rows.model.is_armed());
    rows.click(check);
    assert!(rows.model.is_busy());
    step_of(&mut rows.model, DiscardVerb::Delete);
}

#[test]
fn undo_all_on_a_server_waits_out_the_delay_after_a_late_answer() {
    let mut view = DialogView::new(egui::vec2(720.0, 480.0), Place::Ssh);
    view.model = server_model();
    let listed = server_rows(&[(GROUP_UNTRACKED, 'U', b"n.txt", None)]);
    view.model.set_rows(&listed);
    assert!(view.model.open_undo_all(&listed));
    let confirm = view.ids.dialog("confirm");
    view.click(confirm);
    assert_eq!(view.choice, None, "nothing is known yet");
    let (ticket, _) = answer_records(&mut view.model).expect("a recording");
    view.model.checks_done(ticket, Checks::Passed);
    let at = view.ctx.read_response(confirm).unwrap().rect.center();
    view.frame(vec![egui::Event::PointerMoved(at)]);
    view.frame(vec![Rows::pointer_button(at, true)]);
    view.frame(vec![Rows::pointer_button(at, false)]);
    assert_eq!(view.choice, None, "Undo All acted at once");
    view.click(confirm);
    assert_eq!(view.choice, Some(DialogChoice::UndoAll));
}

/// Scenario `Older companion without branch support`: Undo is there, cannot be
/// used and says why, in words that name no program.
#[test]
fn undo_of_an_older_helper_is_shown_disabled_with_the_reason() {
    let mut rows = Rows::new(
        server_rows(&[(GROUP_CHANGES, 'M', b"a.txt", None)]),
        Place::Ssh,
        320.0,
    );
    rows.model = server_model();
    rows.model.set_unavailable(Some(NEEDS_UPDATED_HELPER));
    rows.hover_row(0);
    let undo = rows.undo(0);
    assert!(rows.has_widget(undo));
    rows.click(undo);
    assert!(rows.model.inline().is_none());
    assert!(rows.activated.is_empty(), "nor does the row take the click");
    assert!(remote_effects(&mut rows.model).is_empty());
    let at = rows.response(undo).rect.center();
    rows.leave();
    rows.move_pointer(at);
    let text = rows.text();
    assert!(
        text.contains(&format!("Discard changes to a.txt. {NEEDS_UPDATED_HELPER}")),
        "{text}"
    );
    let listed = rows.rows.clone();
    assert!(!rows.model.open_undo_all(&listed));
    assert!(!rows.model.ask(&listed[0]));
}

/// The glyph in `button` is all `tone`, and nothing boxes it: no ring, no fill.
fn assert_toned_without_box(output: &egui::FullOutput, button: egui::Rect, tone: egui::Color32) {
    fn visit(
        shape: &egui::Shape,
        button: egui::Rect,
        colors: &mut Vec<egui::Color32>,
        boxes: &mut usize,
    ) {
        match shape {
            egui::Shape::Path(path)
                if button.contains_rect(egui::Rect::from_points(&path.points)) =>
            {
                // A stroke of no color paints nothing.
                if let egui::epaint::ColorMode::Solid(color) = path.stroke.color {
                    if color.a() > 0 {
                        colors.push(color);
                    }
                }
            }
            egui::Shape::Rect(rect)
                if button.expand(4.0).contains_rect(rect.rect)
                    && (rect.fill.a() > 0 || rect.stroke.width > 0.0) =>
            {
                *boxes += 1;
            }
            egui::Shape::Vec(shapes) => shapes
                .iter()
                .for_each(|shape| visit(shape, button, colors, boxes)),
            _ => {}
        }
    }
    let (mut colors, mut boxes) = (Vec::new(), 0);
    for clipped in &output.shapes {
        visit(&clipped.shape, button, &mut colors, &mut boxes);
    }
    assert_eq!(boxes, 0, "no ring and no fill on the button");
    assert!(
        !colors.is_empty() && colors.iter().all(|color| *color == tone),
        "{colors:?} is not {tone:?}"
    );
}
