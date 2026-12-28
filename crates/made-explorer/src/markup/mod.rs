//! UI-neutral markup model: GitHub Flavored Markdown and a safe HTML subset
//! parsed into one renderer-independent [`model::Document`].
//!
//! Nothing here knows egui, the network or the workspace. A painter in
//! `made-app` lays [`model::Document::blocks`] out, and resolves links with
//! [`links::classify`] and [`links::resolve_file`].
//!
//! Parsing is a pure function of the text, so it runs on any thread. Each
//! result carries the [`model::ParseKey`] it was started with, and the caller
//! drops a result for which [`model::Document::is_current`] is `false`, so a
//! slow parse of an older revision or a previous root is never applied.
//!
//! Text that is still being written, such as an answer of an agent, goes through
//! [`stream::MarkdownStream`], which gives the same result and parses again only
//! what can still change.
//!
//! The parsers are optional dependencies behind the `markup` feature; the
//! companion binary `made-remote` never enables it.

mod html;
pub mod links;
mod markdown;
pub mod model;
pub mod stream;
#[cfg(test)]
mod stream_tests;

use model::{Document, ParseKey};

/// Parses `source` as CommonMark with the GitHub Flavored Markdown extensions
/// (tables, task lists, strikethrough, extended autolinks, footnotes). Raw HTML
/// is rendered through the same safe subset as [`parse_html`].
#[must_use]
pub fn parse_markdown(source: &str, key: ParseKey) -> Document {
    markdown::parse(source, key)
}

/// Whether a page leaves out all that is in an element with this name, given
/// in lower case.
#[must_use]
pub fn leaves_out(element: &str) -> bool {
    html::DROPPED.contains(&element)
}

/// Parses `source` as an HTML document or fragment, keeping only the allowed
/// element subset and degrading everything else to text.
#[must_use]
pub fn parse_html(source: &str, key: ParseKey) -> Document {
    html::parse(source, key)
}
