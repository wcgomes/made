//! Highlighting coverage end to end through the app's document build
//! (`PreviewDocument`: highlighting plus the contrast lift), from the local
//! loader and from remote bytes.
//!
//! Root cause of the reported uncolored CSS/SCSS (pinned by the tests below
//! and by `crates/made-explorer/tests/highlight.rs`). It sits in the
//! Explorer's highlighter, not in this app's document build or contrast lift:
//!
//! 1. `.scss`, `.sass`, `.less`, `.toml`, `.ts`, `.tsx`, `.jsx` and friends
//!    were not in syntect's bundled default syntax set, so
//!    `find_syntax_by_extension` returned `None` and the whole document fell
//!    back to one plain span per line. SCSS is the stylesheet flavour real
//!    projects ship most. `.sass` also resolved to Haml.
//! 2. Plain `.css` was parsed, but with the `base16-ocean.dark` theme only the
//!    selectors, at-rules and comments got a color: property names, values
//!    and punctuation kept the default text color (about half of all spans in
//!    a framework stylesheet), so the file looked uncolored. The highlighter
//!    now uses a theme that colors those scopes.
//!
//! The contrast lift (`ensure_preview_contrast`) only blends colors that fall
//! under AA against the card and keeps every other color unchanged. After the
//! lift each stylesheet here still has at least three distinct span colors,
//! locally and from remote bytes. Stylesheets above the (unchanged) 256 KiB
//! highlight limit stay plain by design.

use std::fs;
use std::path::{Path, PathBuf};

use made_app::{document_text, PreviewDocument};
use made_explorer::highlight::{Highlighter, HIGHLIGHT_SIZE_LIMIT};
use made_explorer::preview::PreviewLoader;
use made_remote::protocol::{PreviewKind, RemotePath};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../made-explorer/tests/fixtures/highlight")
        .join(name)
}

fn distinct_colors(document: &PreviewDocument) -> usize {
    let mut colors: Vec<[u8; 3]> = document
        .lines
        .iter()
        .flat_map(|line| line.spans.iter().map(|span| span.color))
        .collect();
    colors.sort_unstable();
    colors.dedup();
    colors.len()
}

fn local_document(name: &str) -> PreviewDocument {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join(name);
    fs::copy(fixture(name), &file).unwrap();
    let loader = PreviewLoader::new(temp.path()).unwrap();
    PreviewDocument::from_preview(loader.load(&file), &no_time_limit())
}

fn remote_document(name: &str) -> PreviewDocument {
    let bytes = fs::read(fixture(name)).unwrap();
    let path = RemotePath::new(format!("/srv/site/{name}")).unwrap();
    PreviewDocument::from_remote(&path, PreviewKind::Text, &bytes, &no_time_limit())
}

fn assert_colored(document: &PreviewDocument, label: &str) {
    assert!(
        !document.plain_text,
        "{label} fell back to plain text (syntax {:?})",
        document.syntax
    );
    assert!(document.syntax.is_some(), "{label} has no syntax");
    assert!(
        distinct_colors(document) >= 3,
        "{label} has only {} distinct colors",
        distinct_colors(document)
    );
}

const STYLESHEETS: &[(&str, &str)] = &[
    ("framework.css", "CSS"),
    ("minified.css", "CSS"),
    ("at-rules.css", "CSS"),
    ("bom-crlf.css", "CSS"),
    ("mixins.scss", "SCSS"),
];

#[test]
fn real_world_stylesheets_are_colored_locally() {
    for (name, syntax) in STYLESHEETS {
        let document = local_document(name);
        assert_colored(&document, name);
        assert_eq!(document.syntax.as_deref(), Some(*syntax), "{name}");
    }
}

#[test]
fn real_world_stylesheets_are_colored_from_remote_bytes() {
    for (name, syntax) in STYLESHEETS {
        let document = remote_document(name);
        assert_colored(&document, name);
        assert_eq!(document.syntax.as_deref(), Some(*syntax), "{name}");
    }
}

#[test]
fn bom_and_crlf_stylesheet_keeps_its_text_and_colors() {
    let document = local_document("bom-crlf.css");
    assert_colored(&document, "bom-crlf.css");
    let text = document_text(&document);
    assert!(!text.contains('\r'), "CR leaked into display text");
    assert!(text.contains(".title:hover { color: red; }"));
}

#[test]
fn framework_sized_stylesheet_below_the_limit_is_colored() {
    // A Bootstrap-sized file assembled from the framework fixture; stays below
    // the unchanged 256 KiB highlight limit.
    let unit = fs::read_to_string(fixture("framework.css")).unwrap();
    let mut source = String::new();
    while (source.len() + unit.len()) as u64 <= HIGHLIGHT_SIZE_LIMIT - 1024 {
        source.push_str(&unit);
    }
    assert!(source.len() as u64 > HIGHLIGHT_SIZE_LIMIT / 2);
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("bootstrap.css");
    fs::write(&file, &source).unwrap();
    let loader = PreviewLoader::new(temp.path()).unwrap();
    let document = PreviewDocument::from_preview(loader.load(&file), &no_time_limit());
    assert_colored(&document, "bootstrap.css");
}

#[test]
fn highlight_limit_is_unchanged() {
    assert_eq!(HIGHLIGHT_SIZE_LIMIT, 256 * 1024);
}

/// A highlighter that never gives up on the clock: the first parse with a
/// grammar compiles its patterns, which in a debug build under load can take
/// longer than the time limit, and these tests assert colors.
fn no_time_limit() -> Highlighter {
    Highlighter::new().with_time_limit(std::time::Duration::MAX)
}
