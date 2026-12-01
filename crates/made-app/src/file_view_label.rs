//! The mode label of the file view header: `EDITOR`, `PREVIEW` or `DIFF`.
//!
//! The label names what the view is for, not what it holds: `EDITOR` while
//! text can be typed into, `PREVIEW` for anything that is only looked at, and
//! `DIFF` for a change diff. It is a pure function of the state, so every
//! state has one answer.

/// What the body of the file view is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileViewState {
    /// A text document. `editing` is `true` while an editor is attached, which
    /// stays true for an unsaved document whose file was deleted or changed on
    /// disk, a conflicted file and a retained document.
    Text { editing: bool },
    /// The rendered face of an SVG, Markdown or HTML file.
    Rendered,
    /// The source face of an SVG, Markdown or HTML file.
    Source { editing: bool },
    /// A raster image or a font.
    Media,
    /// A safe message: binary, too large, unreadable or unavailable.
    Message,
    /// The file is still loading.
    Loading,
    /// A change diff.
    Diff,
}

/// The header label of `state`.
#[must_use]
pub const fn mode_label(state: FileViewState) -> &'static str {
    match state {
        FileViewState::Diff => "DIFF",
        FileViewState::Text { editing: true } | FileViewState::Source { editing: true } => "EDITOR",
        FileViewState::Text { editing: false }
        | FileViewState::Source { editing: false }
        | FileViewState::Rendered
        | FileViewState::Media
        | FileViewState::Message
        | FileViewState::Loading => "PREVIEW",
    }
}
