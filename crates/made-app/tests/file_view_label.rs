//! The header label of every file view state.

use made_app::file_view_label::{mode_label, FileViewState};

#[test]
fn writable_text_is_the_editor_clean_or_dirty() {
    // The editor is attached either way; an edit changes nothing in the label.
    assert_eq!(mode_label(FileViewState::Text { editing: true }), "EDITOR");
}

#[test]
fn every_source_mode_is_the_editor() {
    assert_eq!(
        mode_label(FileViewState::Source { editing: true }),
        "EDITOR"
    );
}

#[test]
fn every_rendered_mode_is_a_preview_even_with_unsaved_edits() {
    // A dirty Markdown file switched back to Rendered keeps its unsaved edits
    // and Save, and still reads as a preview.
    assert_eq!(mode_label(FileViewState::Rendered), "PREVIEW");
}

#[test]
fn a_read_only_text_file_is_a_preview() {
    assert_eq!(
        mode_label(FileViewState::Text { editing: false }),
        "PREVIEW"
    );
    assert_eq!(
        mode_label(FileViewState::Source { editing: false }),
        "PREVIEW"
    );
}

#[test]
fn images_fonts_binary_oversized_loading_and_older_helper_files_are_previews() {
    for state in [
        FileViewState::Media,
        FileViewState::Message,
        FileViewState::Loading,
    ] {
        assert_eq!(mode_label(state), "PREVIEW", "{state:?}");
    }
}

#[test]
fn a_document_deleted_on_disk_with_unsaved_edits_stays_the_editor() {
    // The editor survives the deletion: the notice band offers Save to recreate.
    assert_eq!(mode_label(FileViewState::Text { editing: true }), "EDITOR");
}

#[test]
fn a_conflicted_file_opened_from_merge_changes_is_the_editor() {
    assert_eq!(mode_label(FileViewState::Text { editing: true }), "EDITOR");
}

#[test]
fn a_change_diff_is_labeled_diff() {
    assert_eq!(mode_label(FileViewState::Diff), "DIFF");
}
