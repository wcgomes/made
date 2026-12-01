//! Markup model tests (Rendered Markdown and HTML view, model level).
//!
//! The file is compiled only with the `markup` feature: the parsers are not
//! linked by default.
#![cfg(feature = "markup")]

use std::time::{Duration, Instant};

use made_explorer::markup::links::{
    byte_target, classify, resolve_file, slug, FileRef, PathBase, Resolution, Slugger, TargetKind,
};
use made_explorer::markup::model::{
    Align, Block, Dimension, Document, Image, Inline, ParseKey, MAX_DEPTH,
};
use made_explorer::markup::{parse_html, parse_markdown};
use made_explorer::{PathGuard, RootGeneration};

const README: &str = include_str!("fixtures/markup/README.md");
const GFM: &str = include_str!("fixtures/markup/gfm.md");
const NESTED: &str = include_str!("fixtures/markup/nested.md");
const CODE: &str = include_str!("fixtures/markup/code.md");
const HTML_SUBSET: &str = include_str!("fixtures/markup/html-subset.md");
const PAGE: &str = include_str!("fixtures/markup/page.html");
const MALFORMED: &str = include_str!("fixtures/markup/malformed.html");

fn key() -> ParseKey {
    ParseKey::new(RootGeneration::INITIAL, 1)
}

fn md(source: &str) -> Document {
    parse_markdown(source, key())
}

fn html(source: &str) -> Document {
    parse_html(source, key())
}

// ---- helpers -------------------------------------------------------------

fn inline_text(inlines: &[Inline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        match inline {
            Inline::Text(text) | Inline::Code(text) => out.push_str(text),
            Inline::SoftBreak | Inline::LineBreak => out.push(' '),
            Inline::Emphasis(c)
            | Inline::Strong(c)
            | Inline::Strikethrough(c)
            | Inline::Inserted(c)
            | Inline::Subscript(c)
            | Inline::Superscript(c)
            | Inline::Keyboard(c)
            | Inline::Link { content: c, .. } => out.push_str(&inline_text(c)),
            Inline::Image(_) | Inline::FootnoteRef { .. } => {}
        }
    }
    out
}

fn block_text(block: &Block) -> String {
    match block {
        Block::Paragraph { content, .. } | Block::Heading { content, .. } => inline_text(content),
        Block::CodeBlock { text, .. } => text.clone(),
        Block::BlockQuote(blocks) => blocks_text(blocks),
        Block::List(list) => list
            .items
            .iter()
            .map(|item| blocks_text(&item.blocks))
            .collect::<Vec<_>>()
            .join(" "),
        Block::ThematicBreak => String::new(),
        Block::Table(table) => table
            .rows
            .iter()
            .flat_map(|row| row.cells.iter())
            .map(|cell| blocks_text(&cell.blocks))
            .collect::<Vec<_>>()
            .join(" "),
        Block::Details(details) => {
            format!(
                "{} {}",
                inline_text(&details.summary),
                blocks_text(&details.blocks)
            )
        }
    }
}

fn blocks_text(blocks: &[Block]) -> String {
    blocks.iter().map(block_text).collect::<Vec<_>>().join(" ")
}

fn doc_text(document: &Document) -> String {
    blocks_text(&document.blocks)
}

/// Every inline of every block, depth first, for property checks.
fn all_inlines(blocks: &[Block], out: &mut Vec<Inline>) {
    fn walk(inlines: &[Inline], out: &mut Vec<Inline>) {
        for inline in inlines {
            out.push(inline.clone());
            match inline {
                Inline::Emphasis(c)
                | Inline::Strong(c)
                | Inline::Strikethrough(c)
                | Inline::Inserted(c)
                | Inline::Subscript(c)
                | Inline::Superscript(c)
                | Inline::Keyboard(c)
                | Inline::Link { content: c, .. } => walk(c, out),
                _ => {}
            }
        }
    }
    for block in blocks {
        match block {
            Block::Paragraph { content, .. } | Block::Heading { content, .. } => walk(content, out),
            Block::BlockQuote(children) => all_inlines(children, out),
            Block::List(list) => {
                for item in &list.items {
                    all_inlines(&item.blocks, out);
                }
            }
            Block::Table(table) => {
                for cell in table.rows.iter().flat_map(|row| row.cells.iter()) {
                    all_inlines(&cell.blocks, out);
                }
            }
            Block::Details(details) => {
                walk(&details.summary, out);
                all_inlines(&details.blocks, out);
            }
            Block::CodeBlock { .. } | Block::ThematicBreak => {}
        }
    }
}

fn inlines_of(document: &Document) -> Vec<Inline> {
    let mut out = Vec::new();
    all_inlines(&document.blocks, &mut out);
    out
}

fn images_of(document: &Document) -> Vec<Image> {
    inlines_of(document)
        .into_iter()
        .filter_map(|inline| match inline {
            Inline::Image(image) => Some(image),
            _ => None,
        })
        .collect()
}

fn link_targets(document: &Document) -> Vec<(String, String)> {
    inlines_of(document)
        .into_iter()
        .filter_map(|inline| match inline {
            Inline::Link {
                target, content, ..
            } => Some((target.raw, inline_text(&content))),
            _ => None,
        })
        .collect()
}

fn depth(blocks: &[Block]) -> usize {
    1 + blocks
        .iter()
        .map(|block| match block {
            Block::BlockQuote(children) => depth(children),
            Block::List(list) => list
                .items
                .iter()
                .map(|item| depth(&item.blocks))
                .max()
                .unwrap_or(0),
            Block::Table(table) => table
                .rows
                .iter()
                .flat_map(|row| row.cells.iter())
                .map(|cell| depth(&cell.blocks))
                .max()
                .unwrap_or(0),
            Block::Details(details) => depth(&details.blocks),
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

fn heading<'a>(document: &'a Document, text: &str) -> &'a Block {
    document
        .blocks
        .iter()
        .find(|block| matches!(block, Block::Heading { .. }) && block_text(block) == text)
        .unwrap_or_else(|| panic!("heading {text:?} not found"))
}

// ---- GFM elements --------------------------------------------------------

#[test]
fn gfm_table_keeps_alignment_header_and_inline_content() {
    let document = md(GFM);
    let Some(Block::Table(table)) = document
        .blocks
        .iter()
        .find(|block| matches!(block, Block::Table(_)))
    else {
        panic!("no table");
    };
    assert_eq!(table.rows.len(), 3);
    assert!(table.rows[0].header);
    assert!(!table.rows[1].header);
    let header = &table.rows[0].cells;
    assert_eq!(
        header.iter().map(|c| c.align).collect::<Vec<_>>(),
        vec![Some(Align::Left), Some(Align::Center), Some(Align::Right)]
    );
    assert!(header.iter().all(|c| c.header));
    let body = &table.rows[1].cells;
    assert_eq!(body[1].align, Some(Align::Center));
    assert!(matches!(
        &body[1].blocks[0],
        Block::Paragraph { content, .. } if matches!(content[0], Inline::Strong(_))
    ));
    assert!(matches!(
        &body[2].blocks[0],
        Block::Paragraph { content, .. } if matches!(content[0], Inline::Code(_))
    ));
}

#[test]
fn gfm_task_list_marks_checked_and_unchecked() {
    let document = md(GFM);
    let list = document
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::List(list) => Some(list),
            _ => None,
        })
        .expect("task list");
    let checked: Vec<_> = list.items.iter().map(|item| item.checked).collect();
    assert_eq!(checked, vec![Some(true), Some(false)]);
    assert_eq!(block_text(&list.items[0].blocks[0]), "done item");
}

#[test]
fn gfm_strikethrough_wraps_the_struck_text() {
    let document = md(GFM);
    let struck: Vec<_> = inlines_of(&document)
        .into_iter()
        .filter_map(|inline| match inline {
            Inline::Strikethrough(children) => Some(inline_text(&children)),
            _ => None,
        })
        .collect();
    assert_eq!(struck, vec!["struck"]);
}

#[test]
fn gfm_autolinks_cover_bare_www_angle_and_email() {
    let document = md(GFM);
    let links = link_targets(&document);
    let raw = |text: &str| {
        links
            .iter()
            .find(|(_, content)| content == text)
            .unwrap_or_else(|| panic!("no link with text {text:?} in {links:?}"))
            .0
            .clone()
    };
    assert_eq!(raw("https://example.com"), "https://example.com");
    assert_eq!(raw("www.example.com"), "http://www.example.com");
    assert_eq!(
        raw("https://angle.example/path"),
        "https://angle.example/path"
    );
    assert_eq!(raw("me@example.org"), "mailto:me@example.org");
    let classified = |text: &str| {
        inlines_of(&document)
            .into_iter()
            .find_map(|inline| match inline {
                Inline::Link {
                    target, content, ..
                } if inline_text(&content) == text => Some(target.kind),
                _ => None,
            })
            .unwrap()
    };
    assert!(matches!(
        classified("www.example.com"),
        TargetKind::Web { .. }
    ));
    assert!(matches!(
        classified("me@example.org"),
        TargetKind::Other { ref scheme } if scheme == "mailto"
    ));
}

#[test]
fn gfm_footnotes_number_by_first_reference_with_back_references() {
    let document = md(GFM);
    let refs: Vec<_> = inlines_of(&document)
        .into_iter()
        .filter_map(|inline| match inline {
            Inline::FootnoteRef { number, occurrence } => Some((number, occurrence)),
            _ => None,
        })
        .collect();
    assert_eq!(refs, vec![(1, 1), (1, 2), (2, 1)]);
    assert_eq!(document.footnotes.len(), 2);
    assert_eq!(document.footnotes[0].number, 1);
    assert_eq!(document.footnotes[0].label, "note");
    assert_eq!(document.footnotes[0].references, 2);
    assert_eq!(
        blocks_text(&document.footnotes[0].blocks),
        "The first note."
    );
    assert_eq!(document.footnotes[1].number, 2);
    assert_eq!(document.footnotes[1].references, 1);
    assert_eq!(blocks_text(&document.footnotes[1].blocks), "Other note.");
}

#[test]
fn gfm_setext_headings_entities_references_and_hard_breaks() {
    let document = md(GFM);
    assert!(matches!(
        heading(&document, "Setext Heading"),
        Block::Heading { level: 1, .. }
    ));
    assert!(matches!(
        heading(&document, "Second Level"),
        Block::Heading { level: 2, .. }
    ));
    let text = doc_text(&document);
    assert!(text.contains("\u{a9} and \u{2014} references"), "{text}");
    assert!(inlines_of(&document)
        .iter()
        .any(|inline| matches!(inline, Inline::LineBreak)));
    let links = link_targets(&document);
    assert!(links
        .iter()
        .any(|(raw, text)| raw == "https://example.com/ref" && text == "reference link"));
    assert!(links
        .iter()
        .any(|(raw, text)| raw == "docs/guide.md#install" && text == "collapsed"));
}

#[test]
fn gfm_headings_get_github_slugs_with_duplicate_suffixes() {
    let document = md(GFM);
    let anchors: Vec<_> = document
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Heading { anchor, .. } => Some(anchor.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        anchors,
        vec![
            "setext-heading",
            "second-level",
            "duplicate",
            "duplicate-1",
            "duplicate-2"
        ]
    );
    let first = document.anchor_block("duplicate").unwrap();
    let second = document.anchor_block("duplicate-1").unwrap();
    assert!(second > first);
    assert!(matches!(document.blocks[second], Block::Heading { .. }));
    assert_eq!(document.anchor_block("missing"), None);
}

// ---- nested lists and quotes --------------------------------------------

#[test]
fn nested_list_starts_at_three_and_nests_three_levels_with_tasks() {
    let document = md(NESTED);
    let Block::List(outer) = &document.blocks[0] else {
        panic!("expected a list, got {:?}", document.blocks[0]);
    };
    assert_eq!(outer.start, Some(3));
    assert_eq!(outer.items.len(), 2);
    let Block::List(level_one) = &outer.items[0].blocks[1] else {
        panic!("level one list");
    };
    assert_eq!(level_one.start, None);
    let Block::List(level_two) = &level_one.items[0].blocks[1] else {
        panic!("level two list");
    };
    let Block::List(level_three) = &level_two.items[0].blocks[1] else {
        panic!("level three list");
    };
    assert_eq!(block_text(&level_three.items[0].blocks[0]), "level three");

    let Block::List(tasks) = &outer.items[1].blocks[1] else {
        panic!("task list inside the item");
    };
    let checked: Vec<_> = tasks.items.iter().map(|item| item.checked).collect();
    assert_eq!(checked, vec![Some(true), Some(false)]);
}

#[test]
fn block_quote_holds_a_list_and_a_nested_quote() {
    let document = md(NESTED);
    let Some(Block::BlockQuote(quote)) = document
        .blocks
        .iter()
        .find(|block| matches!(block, Block::BlockQuote(_)))
    else {
        panic!("no block quote");
    };
    assert!(matches!(quote[0], Block::Paragraph { .. }));
    let Block::List(list) = &quote[1] else {
        panic!("list in quote");
    };
    assert_eq!(list.items.len(), 2);
    let Block::BlockQuote(inner) = &quote[2] else {
        panic!("nested quote");
    };
    assert_eq!(blocks_text(inner), "nested quote more");
}

// ---- code ---------------------------------------------------------------

#[test]
fn fenced_code_blocks_carry_their_language_tag() {
    let document = md(CODE);
    let blocks: Vec<_> = document
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::CodeBlock { language, text } => Some((language.clone(), text.clone())),
            _ => None,
        })
        .collect();
    let languages: Vec<_> = blocks
        .iter()
        .map(|(language, _)| language.as_deref())
        .collect();
    assert_eq!(
        languages,
        vec![
            Some("rust"),
            Some("ts"),
            Some("css"),
            Some("sh"),
            Some("unknownlang"),
            None,
            None, // indented
            Some("rust"),
        ]
    );
    assert_eq!(blocks[0].1, "fn main() {}");
    assert_eq!(blocks[5].1, "untagged");
    assert_eq!(blocks[6].1, "indented code");
    assert!(
        blocks[7].1.lines().next().unwrap().len() > 100 && !blocks[7].1.contains('\n'),
        "a wide line stays one unwrapped line"
    );
}

// ---- repository README ---------------------------------------------------

#[test]
fn readme_renders_the_centered_header_lists_table_and_code() {
    let document = md(README);

    // Centered 128x128 icon inside a centered paragraph.
    let Block::Paragraph { align, content } = &document.blocks[0] else {
        panic!("first block: {:?}", document.blocks[0]);
    };
    assert_eq!(*align, Some(Align::Center));
    let Some(Inline::Image(icon)) = content
        .iter()
        .find(|inline| matches!(inline, Inline::Image(_)))
    else {
        panic!("icon image");
    };
    assert_eq!(icon.alt, "Made app icon");
    assert_eq!(icon.width, Some(Dimension::Pixels(128)));
    assert_eq!(icon.height, Some(Dimension::Pixels(128)));
    assert!(matches!(
        &icon.source.kind,
        TargetKind::File(FileRef { base: PathBase::Document, up: 0, path, .. })
            if path == "crates/made-app/assets/app-icon/made-icon-512.png"
    ));

    // Centered level 1 heading.
    assert!(matches!(
        &document.blocks[1],
        Block::Heading { level: 1, align: Some(Align::Center), anchor, .. } if anchor == "made"
    ));
    // Centered bold subtitle.
    let Block::Paragraph { align, content } = &document.blocks[2] else {
        panic!("subtitle");
    };
    assert_eq!(*align, Some(Align::Center));
    assert!(matches!(content[0], Inline::Strong(_)));
    assert_eq!(
        inline_text(content),
        "Minimal Agentic Development Environment"
    );

    // Section headings, with GitHub anchors.
    assert!(matches!(
        heading(&document, "Why Made"),
        Block::Heading { level: 2, anchor, .. } if anchor == "why-made"
    ));
    assert!(document.anchor_block("install").is_some());

    // Bulleted list with a bold lead-in and inline code further down.
    let list = document
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::List(list) => Some(list),
            _ => None,
        })
        .expect("a list");
    let Block::Paragraph { content, .. } = &list.items[0].blocks[0] else {
        panic!("list item paragraph");
    };
    assert!(matches!(content[0], Inline::Strong(_)));
    assert!(inlines_of(&document)
        .iter()
        .any(|inline| matches!(inline, Inline::Code(_))));

    // Install table: header row plus rows.
    let table = document
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .expect("install table");
    assert!(table.rows[0].header);
    assert!(block_text(&Block::Table(table.clone())).contains("System"));
    assert!(table.rows.len() >= 4);

    // Block order matches the source: heading level 1 precedes "Why Made".
    let order: Vec<_> = document
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Heading { anchor, .. } => Some(anchor.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(order[0], "made");
    assert!(
        order.iter().position(|a| *a == "why-made") < order.iter().position(|a| *a == "install")
    );
}

// ---- README HTML subset --------------------------------------------------

#[test]
fn html_subset_aligns_blocks_and_sizes_images() {
    let document = md(HTML_SUBSET);
    // <p align=center><img width=50%></p>
    let Block::Paragraph { align, content } = &document.blocks[0] else {
        panic!("{:?}", document.blocks[0]);
    };
    assert_eq!(*align, Some(Align::Center));
    let Inline::Image(logo) = &content[0] else {
        panic!("{content:?}");
    };
    assert_eq!(logo.alt, "Logo");
    assert_eq!(logo.width, Some(Dimension::Percent(50)));
    assert_eq!(logo.height, None);

    // <div align=right> contains a Markdown paragraph that inherits it.
    assert!(matches!(
        &document.blocks[1],
        Block::Paragraph { align: Some(Align::Right), content } if inline_text(content) == "Right text"
    ));
    // <h2 align=center>
    assert!(matches!(
        &document.blocks[2],
        Block::Heading { level: 2, align: Some(Align::Center), anchor, .. } if anchor == "centered-heading"
    ));
    // The div's alignment does not leak past its end tag.
    assert!(matches!(
        &document.blocks[3],
        Block::Paragraph { align: None, .. }
    ));
    let icon = images_of(&document)
        .into_iter()
        .find(|image| image.alt == "Icon")
        .unwrap();
    assert_eq!(icon.width, Some(Dimension::Pixels(128)));
    assert_eq!(icon.height, Some(Dimension::Pixels(128)));
    assert_eq!(icon.align, Some(Align::Left));
}

#[test]
fn html_subset_inline_elements() {
    let document = md(HTML_SUBSET);
    let inlines = inlines_of(&document);
    assert!(inlines.iter().any(|i| matches!(i, Inline::LineBreak)));
    assert!(inlines
        .iter()
        .any(|i| matches!(i, Inline::Keyboard(c) if inline_text(c) == "Ctrl")));
    assert!(inlines
        .iter()
        .any(|i| matches!(i, Inline::Subscript(c) if inline_text(c) == "2")));
    assert!(inlines
        .iter()
        .any(|i| matches!(i, Inline::Superscript(c) if inline_text(c) == "2")));
    // H<sub>2</sub>O reads as H2O in the flow.
    assert!(doc_text(&document).contains("H2O"));
}

#[test]
fn html_subset_details_start_collapsed_unless_open() {
    let document = md(HTML_SUBSET);
    let details: Vec<_> = document
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Details(details) => Some(details),
            _ => None,
        })
        .collect();
    assert_eq!(details.len(), 2);
    assert!(!details[0].open);
    assert_eq!(inline_text(&details[0].summary), "More");
    assert_eq!(blocks_text(&details[0].blocks), "hidden text");
    assert!(details[1].open);
    assert_eq!(inline_text(&details[1].summary), "Open");
    assert_eq!(blocks_text(&details[1].blocks), "shown text");
}

#[test]
fn picture_chooses_the_dark_scheme_source_and_keeps_img_sizing() {
    let document = md(HTML_SUBSET);
    let themed = images_of(&document)
        .into_iter()
        .find(|image| image.alt == "Themed")
        .unwrap();
    assert_eq!(themed.source.raw, "dark.png");

    let light_only = md(
        "<picture><source media=\"(prefers-color-scheme: light)\" srcset=\"light.png\">\
         <img alt=\"x\" src=\"fallback.png\" width=\"10\"></picture>",
    );
    let image = images_of(&light_only).remove(0);
    assert_eq!(image.source.raw, "fallback.png");
    assert_eq!(image.width, Some(Dimension::Pixels(10)));

    let other_media = html(
        "<picture><source media=\"(min-width: 600px)\" srcset=\"wide.png\">\
         <img alt=\"x\" src=\"fallback.png\"></picture>",
    );
    assert_eq!(images_of(&other_media)[0].source.raw, "fallback.png");
}

#[test]
fn script_style_class_and_event_attributes_leave_no_trace() {
    let document = md(HTML_SUBSET);
    let text = doc_text(&document);
    assert!(
        !text.contains("alert"),
        "script content must not show: {text}"
    );
    assert!(text.contains("styled"));
    assert!(!format!("{document:?}").contains("onclick"));
    assert!(!format!("{document:?}").contains("color:red"));
}

#[test]
fn raw_html_and_markdown_nest_across_blocks() {
    let document = md("<details>\n<summary>S</summary>\n\n- one\n- two\n\n</details>\n\nafter");
    let Block::Details(details) = &document.blocks[0] else {
        panic!("{:?}", document.blocks);
    };
    assert!(matches!(details.blocks[0], Block::List(_)));
    assert_eq!(block_text(&document.blocks[1]), "after");
}

// ---- HTML file ------------------------------------------------------------

#[test]
fn html_file_renders_the_safe_subset_only() {
    let document = html(PAGE);
    let text = doc_text(&document);

    assert!(matches!(
        &document.blocks[0],
        Block::Heading { level: 1, anchor, .. } if anchor == "heading-one"
    ));
    assert_eq!(document.anchor_block("top"), Some(0), "id is an anchor");

    // Dropped: head content, script, style, iframe, form controls, video.
    for hidden in [
        "Page Title",
        "document.write",
        "color: red",
        "iframe fallback",
        "secret",
        "Send",
        "typed",
        "opt",
        "video fallback",
        "evil",
    ] {
        assert!(!text.contains(hidden), "{hidden:?} leaked: {text}");
    }
    // Degraded to text.
    assert!(text.contains("Label"));
    assert!(text.contains("Field"));
    assert!(text.contains("Paragraph with a link."));

    // Lists nest, with the nested list in the second item.
    let list = document
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::List(list) => Some(list),
            _ => None,
        })
        .unwrap();
    assert_eq!(list.items.len(), 2);
    assert!(list.items[1]
        .blocks
        .iter()
        .any(|block| matches!(block, Block::List(_))));

    // Table: header row from thead, cell alignment from align.
    let table = document
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .unwrap();
    assert!(table.rows[0].header);
    assert_eq!(table.rows[0].cells[0].align, Some(Align::Right));
    assert_eq!(table.rows[1].cells[0].align, Some(Align::Center));
    assert!(!table.rows[1].header);

    // The only attribute that survives on a link is href.
    assert_eq!(
        link_targets(&document),
        vec![("docs/guide.md#install".to_owned(), "a link".to_owned())]
    );
    let dump = format!("{document:?}");
    assert!(!dump.contains("onclick") && !dump.contains("display:none"));
}

#[test]
fn malformed_html_degrades_instead_of_failing() {
    let document = html(MALFORMED);
    let text = doc_text(&document);
    assert!(!document.blocks.is_empty());
    // Unclosed p and li recover as separate paragraphs and items.
    assert!(text.contains("First unclosed paragraph"));
    assert!(text.contains("Second paragraph"));
    let list = document
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::List(list) => Some(list),
            _ => None,
        })
        .unwrap();
    assert_eq!(list.items.len(), 2);
    // Misnested <b><i>x</b></i> keeps x, bold and italic, and the tail.
    let nested = inlines_of(&document);
    assert!(nested.iter().any(|i| matches!(
        i,
        Inline::Strong(c) if matches!(c.as_slice(), [Inline::Emphasis(e)] if inline_text(e) == "x")
    )));
    assert!(text.contains("tail"));
    // Stray < and & stay text; entities decode; unknown entity stays literal.
    assert!(text.contains("a < b & c & d &unknown; e"), "{text}");
    // The unterminated comment swallows the rest, as browsers do.
    assert!(!text.contains("swallowed"));
}

#[test]
fn deep_html_nesting_is_flattened_to_text_at_the_depth_cap() {
    let divs = format!("{}deep text{}", "<div>".repeat(200), "</div>".repeat(200));
    let document = html(&divs);
    assert_eq!(doc_text(&document), "deep text");

    let quotes = format!(
        "{}deep quote{}",
        "<blockquote>".repeat(200),
        "</blockquote>".repeat(200)
    );
    let document = html(&quotes);
    assert!(depth(&document.blocks) <= MAX_DEPTH + 1);
    assert!(doc_text(&document).contains("deep quote"));

    let lists = format!(
        "{}deep item{}",
        "<ul><li>".repeat(200),
        "</li></ul>".repeat(200)
    );
    let document = html(&lists);
    assert!(depth(&document.blocks) <= MAX_DEPTH + 1);
    assert!(doc_text(&document).contains("deep item"));

    let inline = format!("{}deep em{}", "<em>".repeat(500), "</em>".repeat(500));
    let document = html(&inline);
    assert!(doc_text(&document).contains("deep em"));
}

#[test]
fn deep_markdown_nesting_does_not_overflow_or_stall() {
    let quotes = format!("{} deep\n", ">".repeat(5_000));
    let document = md(&quotes);
    assert!(depth(&document.blocks) <= MAX_DEPTH + 1);
    assert!(doc_text(&document).contains("deep"));

    let mut lists = String::new();
    for level in 0..400 {
        lists.push_str(&" ".repeat(level * 2));
        lists.push_str("- item\n");
    }
    let document = md(&lists);
    assert!(depth(&document.blocks) <= MAX_DEPTH + 1);
}

/// `levels` nested containers, each holding its own marker text. `kind` names
/// the container of a level: `>` for a block quote, `-` for a list.
fn nested_levels(levels: usize, kind: impl Fn(usize) -> char) -> String {
    let mut source = String::new();
    let mut inherited = String::new();
    for level in 0..levels {
        let (open, inside) = match kind(level) {
            '>' => ("> ", "> "),
            _ => ("- ", "  "),
        };
        source.push_str(&format!("{inherited}{open}mark{level:03}x\n"));
        inherited.push_str(inside);
        source.push_str(inherited.trim_end());
        source.push('\n');
    }
    source
}

/// The text held directly by each container on the way down.
fn marks_by_level(blocks: &[Block]) -> Vec<String> {
    let mut found = Vec::new();
    let mut current = blocks;
    loop {
        let next = current.iter().find_map(|block| match block {
            Block::BlockQuote(children) => Some(children.as_slice()),
            Block::List(list) => Some(list.items[0].blocks.as_slice()),
            _ => None,
        });
        let Some(next) = next else { return found };
        found.push(next.first().map(block_text).unwrap_or_default());
        current = next;
    }
}

#[test]
fn mixed_quotes_and_lists_keep_32_levels_and_lose_no_text_at_200() {
    type Kind = fn(usize) -> char;
    let kinds: [(&str, Kind); 5] = [
        ("quotes", |_| '>'),
        ("lists", |_| '-'),
        (
            "quote then list",
            |level| if level % 2 == 0 { '>' } else { '-' },
        ),
        (
            "list then quote",
            |level| if level % 2 == 0 { '-' } else { '>' },
        ),
        ("two lists then a quote", |level| {
            if level % 3 == 2 {
                '>'
            } else {
                '-'
            }
        }),
    ];
    for (name, kind) in kinds {
        let document = md(&nested_levels(32, kind));
        let marks = marks_by_level(&document.blocks);
        assert_eq!(marks.len(), 32, "{name} keeps 32 levels");
        for (level, mark) in marks.iter().enumerate() {
            assert_eq!(mark, &format!("mark{level:03}x"), "{name}");
        }
        let document = md(&nested_levels(200, kind));
        assert!(depth(&document.blocks) <= MAX_DEPTH + 1, "{name}");
        let text = doc_text(&document);
        for level in 0..200 {
            let mark = format!("mark{level:03}x");
            assert_eq!(
                text.matches(&mark).count(),
                1,
                "{name} keeps {mark}: {text}"
            );
        }
    }
    // Every container on one line, with the text at the end.
    for opener in ["- > ", "> - ", "- ", "> ", "1. > - ", "* "] {
        for levels in 1..=130 {
            let document = md(&format!("{}word\n", opener.repeat(levels)));
            assert!(
                doc_text(&document).contains("word"),
                "{opener:?} repeated {levels} times loses its word"
            );
        }
    }
}

#[test]
fn the_text_of_a_deep_list_item_keeps_its_formatting_at_32_levels() {
    let source = format!("{}**bold** and [link](a.md)\n", "- ".repeat(32));
    let document = md(&source);
    assert!(inlines_of(&document)
        .iter()
        .any(|inline| matches!(inline, Inline::Strong(_))));
    assert_eq!(link_targets(&document).len(), 1);
}

#[test]
fn deep_html_containers_lose_no_text_at_the_depth_cap() {
    for (open, close) in [
        ("<ul><li>", "</li></ul>"),
        ("<ol><li><blockquote>", "</blockquote></li></ol>"),
        ("<blockquote><ul><li>", "</li></ul></blockquote>"),
        ("<table><tr><td>", "</td></tr></table>"),
        (
            "<div><table><tr><td><ul><li>",
            "</li></ul></td></tr></table></div>",
        ),
        ("<ul>", "</ul>"),
        ("<details><summary>s</summary>", "</details>"),
    ] {
        for padding in 0..4 {
            let mut source = "<blockquote>".repeat(padding);
            for level in 0..100 {
                source.push_str(open);
                source.push_str(&format!("mark{level:03}x "));
            }
            source.push_str("word");
            source.push_str(&close.repeat(100));
            let text = doc_text(&html(&source));
            for level in 0..100 {
                let mark = format!("mark{level:03}x");
                assert!(text.contains(&mark), "{open} loses {mark}: {text}");
            }
            assert!(text.contains("word"), "{open} loses its text");
        }
    }
}

#[test]
fn a_flattened_markdown_node_keeps_the_text_of_its_raw_html_and_references() {
    let source = format!(
        "{}text <kbd>key</kbd> note[^n]\n\n[^n]: The note.\n",
        "> ".repeat(80)
    );
    let text = doc_text(&md(&source));
    assert!(text.contains("key"), "{text}");
    let block = format!("{0}<p>inside</p><script>evil()</script>\n", "> ".repeat(80));
    let text = doc_text(&md(&block));
    assert!(text.contains("inside"), "{text}");
    assert!(!text.contains("evil"), "{text}");
}

#[test]
fn footnotes_that_reference_footnotes_keep_every_definition() {
    let document = md(
        "Start[^a] and[^c].\n\n[^a]: See[^b] and itself[^a].\n\n[^b]: Back to[^a] and on to[^d].\n\n[^c]: Third.\n\n[^d]: Only from b[^d].\n",
    );
    let labels: Vec<&str> = document
        .footnotes
        .iter()
        .map(|footnote| footnote.label.as_str())
        .collect();
    assert_eq!(labels, ["a", "c", "b", "d"]);
    let text: Vec<String> = document
        .footnotes
        .iter()
        .map(|footnote| blocks_text(&footnote.blocks))
        .collect();
    assert!(
        text[0].contains("See") && text[0].contains("itself"),
        "{text:?}"
    );
    assert!(text[2].contains("Back to"), "{text:?}");
    assert!(text[3].contains("Only from b"), "{text:?}");
    // The references are all counted: a three times, d twice.
    let counts: Vec<usize> = document.footnotes.iter().map(|f| f.references).collect();
    assert_eq!(counts, [3, 1, 1, 2]);
    // Every reference of the document has its own occurrence.
    let mut seen = std::collections::BTreeSet::new();
    let mut inlines = inlines_of(&document);
    for footnote in &document.footnotes {
        all_inlines(&footnote.blocks, &mut inlines);
    }
    for inline in inlines {
        if let Inline::FootnoteRef { number, occurrence } = inline {
            assert!(seen.insert((number, occurrence)), "{number} {occurrence}");
        }
    }
    assert_eq!(seen.len(), 7);
    // A definition that only references itself does not exist without a use.
    assert!(md("No use.\n\n[^x]: self[^x].\n").footnotes.len() <= 1);
}

#[test]
fn a_heading_inside_a_summary_stays_in_the_summary() {
    for source in [
        "<details><summary><h2>Title <b>bold</b></h2></summary>hidden</details>",
        "<details>\n<summary>\n\n## Title **bold**\n\n</summary>\n\nhidden\n\n</details>\n",
    ] {
        let document = md(source);
        let Some(Block::Details(details)) = document.blocks.first() else {
            panic!("{source}: {:?}", document.blocks);
        };
        assert_eq!(
            inline_text(&details.summary).trim(),
            "Title bold",
            "{source}"
        );
        let heading = details.heading.as_ref().expect("the heading is kept");
        assert_eq!((heading.level, heading.anchor.as_str()), (2, "title-bold"));
        assert_eq!(blocks_text(&details.blocks).trim(), "hidden", "{source}");
        assert_eq!(document.anchor_block("title-bold"), Some(0));
        assert!(details
            .summary
            .iter()
            .any(|inline| matches!(inline, Inline::Strong(_))));
    }
    // A paragraph in a summary is its label, and the content stays outside.
    let document = html("<details><summary><p>Label</p></summary><p>body</p></details>");
    let Some(Block::Details(details)) = document.blocks.first() else {
        panic!("{:?}", document.blocks);
    };
    assert_eq!(inline_text(&details.summary), "Label");
    assert_eq!(details.heading, None);
    assert_eq!(blocks_text(&details.blocks), "body");
}

/// The text of every leaf, in document order, as `Anchor::leaf` counts them.
fn leaves(blocks: &[Block], out: &mut Vec<String>) {
    for block in blocks {
        match block {
            Block::Paragraph { .. } | Block::Heading { .. } | Block::CodeBlock { .. } => {
                out.push(block_text(block));
            }
            Block::ThematicBreak => out.push("---".to_owned()),
            Block::BlockQuote(children) => leaves(children, out),
            Block::List(list) => {
                for item in &list.items {
                    leaves(&item.blocks, out);
                }
            }
            Block::Table(table) => {
                for cell in table.rows.iter().flat_map(|row| &row.cells) {
                    leaves(&cell.blocks, out);
                }
            }
            Block::Details(details) => {
                if !details.summary.is_empty() {
                    out.push(inline_text(&details.summary));
                }
                leaves(&details.blocks, out);
            }
        }
    }
}

#[test]
fn an_anchor_names_the_leaf_it_is_in() {
    let source = "# One\n\n- a\n- <a id=\"item\"></a>b item\n  - c\n    <b id=\"deep\">d deep</b>\n\n> quote\n>\n> <p id=\"quoted\">e quoted</p>\n\n---\n\n| x |\n|---|\n| <a name=\"cell\"></a>f cell |\n\n<details id=\"box\"><summary>g box</summary>\n\ntext <i id=\"inner\">h inner</i>\n\n## Two\n\n</details>\n\n```\ncode\n```\n\n<div id=\"div\">\n\n<ul><li>i div</li><li id=\"li\">j li</li></ul>\n\n</div>\n\nNote[^n] end\n\n[^n]: note <a id=\"note\"></a>\n\n<a id=\"last\"></a>k last\n";
    let document = md(source);
    let mut texts = Vec::new();
    leaves(&document.blocks, &mut texts);
    for (name, expected) in [
        ("one", "One"),
        ("item", "b item"),
        ("deep", "d deep"),
        ("quoted", "e quoted"),
        ("cell", "f cell"),
        ("box", "g box"),
        ("inner", "h inner"),
        ("two", "Two"),
        ("div", "i div"),
        ("li", "j li"),
        ("last", "k last"),
    ] {
        let anchor = document.anchor(name).unwrap_or_else(|| panic!("{name}"));
        let leaf = texts.get(anchor.leaf).map(String::as_str).unwrap_or("none");
        assert!(
            leaf.contains(expected),
            "{name} is in {leaf:?} of {texts:?}"
        );
        assert_eq!(document.anchor_block(name), Some(anchor.block));
    }
    assert!(
        document.anchor("note").is_none(),
        "a footnote has no targets"
    );
}

#[test]
fn an_ordered_list_start_out_of_range_counts_as_none() {
    for (start, expected) in [
        ("5", 5),
        ("2147483647", 2_147_483_647),
        ("2147483648", 1),
        ("18446744073709551615", 1),
        ("99999999999999999999999", 1),
        ("x", 1),
    ] {
        let document = html(&format!("<ol start=\"{start}\"><li>a<li>b</ol>"));
        let Block::List(list) = &document.blocks[0] else {
            panic!("{:?}", document.blocks);
        };
        assert_eq!(list.start, Some(expected), "start={start}");
    }
}

#[test]
fn unterminated_raw_text_and_odd_tokens_never_blank_the_view() {
    for source in [
        "<script>never closed",
        "<style>",
        "<",
        "&",
        "<a href=\"x",
        "<!--",
        "<![CDATA[x]]>",
        "<?php echo 1 ?>",
        "text <iframe> more",
        "\u{0}\u{1}",
    ] {
        let _ = html(source);
        let _ = md(source);
    }
    assert_eq!(doc_text(&html("only text")), "only text");
    assert_eq!(doc_text(&md("only text")), "only text");
    assert_eq!(doc_text(&html("")), "");
}

// ---- sources and links in the model --------------------------------------

#[test]
fn links_and_image_sources_are_classified_in_the_model() {
    let document = md(
        "[web](https://example.com/a) [rel](docs/a.md) [root](/docs/a.md) [frag](#install) \
         [up](../../x.md) [file](file:///etc/passwd) [js](javascript:alert(1)) \
         ![d](data:image/png;base64,AAAA) ![t](data:text/html,hi) ![i](images/a.png)",
    );
    let kinds: Vec<TargetKind> = inlines_of(&document)
        .into_iter()
        .filter_map(|inline| match inline {
            Inline::Link { target, .. } => Some(target.kind),
            Inline::Image(image) => Some(image.source.kind),
            _ => None,
        })
        .collect();
    assert!(matches!(kinds[0], TargetKind::Web { .. }));
    assert!(matches!(
        &kinds[1],
        TargetKind::File(FileRef { base: PathBase::Document, path, .. }) if path == "docs/a.md"
    ));
    assert!(matches!(
        &kinds[2],
        TargetKind::File(FileRef { base: PathBase::Root, path, .. }) if path == "docs/a.md"
    ));
    assert!(matches!(&kinds[3], TargetKind::Fragment(f) if f == "install"));
    assert!(matches!(&kinds[4], TargetKind::File(FileRef { up: 2, .. })));
    assert!(matches!(&kinds[5], TargetKind::Other { scheme } if scheme == "file"));
    assert!(matches!(&kinds[6], TargetKind::Other { scheme } if scheme == "javascript"));
    assert!(matches!(kinds[7], TargetKind::Data { image: true }));
    assert!(matches!(kinds[8], TargetKind::Data { image: false }));
    assert!(matches!(&kinds[9], TargetKind::File(_)));
}

#[test]
fn classify_handles_percent_encoding_query_fragment_and_obfuscation() {
    let TargetKind::File(file) = classify("my%20docs/a%2Bb.md?raw=1#Sec%20Two").kind else {
        panic!("file target");
    };
    assert_eq!(file.path, "my docs/a+b.md");
    assert_eq!(file.fragment.as_deref(), Some("Sec Two"));
    assert!(!file.directory_hint);

    let TargetKind::File(folder) = classify("images/").kind else {
        panic!("folder target");
    };
    assert!(folder.directory_hint);
    assert_eq!(folder.path, "images");

    // Scheme obfuscation and case.
    for sneaky in ["java\tscript:alert(1)", " JavaScript:x", "\njavascript:x"] {
        assert!(
            matches!(classify(sneaky).kind, TargetKind::Other { ref scheme } if scheme == "javascript"),
            "{sneaky:?}"
        );
    }
    assert!(matches!(
        classify("HTTPS://Example.com").kind,
        TargetKind::Web { .. }
    ));
    // Scheme-relative, drive letters and mailto are not web or files.
    assert!(matches!(
        classify("//evil.example/x").kind,
        TargetKind::Other { ref scheme } if scheme.is_empty()
    ));
    assert!(matches!(
        classify("C:\\Windows\\x").kind,
        TargetKind::Other { .. }
    ));
    assert!(matches!(
        classify("mailto:a@example.com").kind,
        TargetKind::Other { .. }
    ));
    // Malformed and empty.
    assert_eq!(classify("").kind, TargetKind::Empty);
    assert_eq!(classify("a%00b").kind, TargetKind::Invalid);
    assert_eq!(classify("a%FF.md").kind, TargetKind::Invalid);
    // Encoded and backslash climbs count as climbs.
    for climbing in ["%2e%2e/x.md", "..\\x.md", "a/../../x.md"] {
        let TargetKind::File(file) = classify(climbing).kind else {
            panic!("{climbing}");
        };
        assert_eq!(file.up, 1, "{climbing}");
        assert!(file.escapes_root(0));
        assert!(!file.escapes_root(1));
    }
    let TargetKind::File(root_relative) = classify("/../x.md").kind else {
        panic!("root relative");
    };
    assert!(
        root_relative.escapes_root(5),
        "a root-relative climb always escapes"
    );
}

#[test]
fn github_slugs_follow_the_documented_rules() {
    assert_eq!(slug("Why Made"), "why-made");
    assert_eq!(slug("SSH remote workspaces"), "ssh-remote-workspaces");
    assert_eq!(slug("What's new? (v1.2)"), "whats-new-v12");
    assert_eq!(slug("Under_score and-dash"), "under_score-and-dash");
    assert_eq!(slug("Emoji \u{1F680} launch"), "emoji--launch");
    assert_eq!(slug("Caf\u{e9} \u{c9}t\u{e9}"), "caf\u{e9}-\u{e9}t\u{e9}");
    assert_eq!(slug("  padded  "), "--padded--");
    assert_eq!(
        slug("\u{4e2d}\u{6587} \u{6807}\u{9898}"),
        "\u{4e2d}\u{6587}-\u{6807}\u{9898}"
    );

    let mut slugger = Slugger::new();
    assert_eq!(slugger.slug("Intro"), "intro");
    assert_eq!(slugger.slug("Intro"), "intro-1");
    assert_eq!(slugger.slug("Intro"), "intro-2");
    // A heading literally named like a generated suffix is still unique.
    assert_eq!(slugger.slug("Intro 1"), "intro-1-1");
    assert_eq!(slugger.slug("intro-3"), "intro-3");
    assert_eq!(slugger.slug("Intro"), "intro-4");
}

// ---- relative links through the path guard ------------------------------

fn workspace() -> (tempfile::TempDir, tempfile::TempDir, PathGuard) {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("docs/images")).unwrap();
    std::fs::write(root.path().join("README.md"), "# readme\n").unwrap();
    std::fs::write(root.path().join("docs/guide.md"), "# guide\n").unwrap();
    std::fs::write(root.path().join("docs/api.md"), "# api\n").unwrap();
    std::fs::write(outside.path().join("secret.md"), "secret\n").unwrap();
    let guard = PathGuard::new(root.path()).unwrap();
    (root, outside, guard)
}

fn resolve(guard: &PathGuard, document: &str, target: &str) -> Resolution {
    let TargetKind::File(file) = classify(target).kind else {
        panic!("{target} is not a file target");
    };
    resolve_file(guard, &guard.root().join(document), &file)
}

#[test]
fn a_target_for_a_machine_whose_names_are_bytes_keeps_them() {
    let bytes = |raw: &str| byte_target(raw).map(|target| (target.path, target.fragment));
    for (raw, path, fragment) in [
        ("api.md", &b"api.md"[..], None),
        ("../README.md#top", b"../README.md", Some("top")),
        ("/docs/a%20b.md?raw=1#x%20y", b"/docs/a b.md", Some("x y")),
        ("a\\b.md", b"a\\b.md", None),
        ("..\\x", b"..\\x", None),
        ("caf%E9.md", b"caf\xe9.md", None),
        ("caf%C3%A9.md#", b"caf\xc3\xa9.md", None),
        ("./", b"./", None),
        ("?page=2", b"", None),
        (" a\tb.md ", b"ab.md", None),
    ] {
        assert_eq!(
            bytes(raw),
            Some((path.to_vec(), fragment.map(str::to_owned))),
            "{raw}"
        );
    }
    for raw in [
        "",
        "#top",
        "https://example.com/a",
        "//host/a",
        "\\\\host\\a",
        "C:\\x",
        "file:///etc/passwd",
        "java\nscript:alert(1)",
        "mailto:a@example.com",
        "data:text/html,x",
        "a%00b",
        "a%0Ab",
        "caf%E9%07.md",
    ] {
        assert_eq!(bytes(raw), None, "{raw:?}");
    }
}

#[test]
fn relative_links_resolve_to_files_and_folders_inside_the_root() {
    let (_root, _outside, guard) = workspace();
    let canonical = guard.root().to_path_buf();
    assert_eq!(
        resolve(&guard, "docs/guide.md", "../README.md"),
        Resolution::File(canonical.join("README.md"))
    );
    assert_eq!(
        resolve(&guard, "docs/guide.md", "api.md#errors"),
        Resolution::File(canonical.join("docs/api.md"))
    );
    assert_eq!(
        resolve(&guard, "docs/guide.md", "images/"),
        Resolution::Folder(canonical.join("docs/images"))
    );
    assert_eq!(
        resolve(&guard, "docs/guide.md", "/README.md"),
        Resolution::File(canonical.join("README.md"))
    );
    assert_eq!(
        resolve(&guard, "docs/guide.md", "%61pi.md"),
        Resolution::File(canonical.join("docs/api.md"))
    );
}

#[test]
fn relative_links_outside_the_root_missing_or_escaping_are_refused() {
    let (_root, outside, guard) = workspace();
    // Climb above the root, whether or not the target exists.
    assert_eq!(
        resolve(&guard, "docs/guide.md", "../../outside.md"),
        Resolution::OutsideRoot
    );
    assert_eq!(
        resolve(&guard, "README.md", "../README.md"),
        Resolution::OutsideRoot
    );
    assert_eq!(
        resolve(&guard, "docs/guide.md", "/../etc/passwd"),
        Resolution::OutsideRoot
    );
    // An existing file outside, reached by an exact relative climb.
    let relative_to_outside = pathdiff(guard.root(), &outside.path().join("secret.md"));
    assert_eq!(
        resolve(&guard, "README.md", &relative_to_outside),
        Resolution::OutsideRoot
    );
    assert_eq!(
        resolve(&guard, "docs/guide.md", "missing.md"),
        Resolution::Missing
    );
    assert_eq!(
        resolve(&guard, "docs/guide.md", "missing/deeper/x.md"),
        Resolution::Missing
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_that_leaves_the_root_is_refused() {
    let (_root, outside, guard) = workspace();
    std::os::unix::fs::symlink(
        outside.path().join("secret.md"),
        guard.root().join("docs/link.md"),
    )
    .unwrap();
    std::os::unix::fs::symlink(outside.path(), guard.root().join("docs/escape")).unwrap();
    assert_eq!(
        resolve(&guard, "docs/guide.md", "link.md"),
        Resolution::OutsideRoot
    );
    assert_eq!(
        resolve(&guard, "docs/guide.md", "escape/secret.md"),
        Resolution::OutsideRoot
    );
}

/// Relative path from `from` (a directory) to `to`, with `..` climbs.
fn pathdiff(from: &std::path::Path, to: &std::path::Path) -> String {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> = from[common..].iter().map(|_| "..".to_owned()).collect();
    parts.extend(
        to[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

// ---- keys and bounds -----------------------------------------------------

#[test]
fn a_parse_result_is_current_only_for_its_revision_and_generation() {
    let generation = RootGeneration::INITIAL.next();
    let document = parse_markdown("# a", ParseKey::new(generation, 7));
    assert!(document.is_current(ParseKey::new(generation, 7)));
    assert!(!document.is_current(ParseKey::new(generation, 8)));
    assert!(!document.is_current(ParseKey::new(generation.next(), 7)));
    let document = parse_html("<p>a</p>", ParseKey::new(generation, 7));
    assert!(document.is_current(ParseKey::new(generation, 7)));
    assert!(!document.is_current(ParseKey::new(RootGeneration::INITIAL, 7)));
}

/// A 1.9 MiB document that mixes every construct the parsers handle.
fn stress_document() -> String {
    let unit = "# Heading\n\n\
        Paragraph with *emphasis*, **strong**, `code`, a [link](docs/a.md#x), ~~strike~~ \
        https://example.com www.example.com and <kbd>k</kbd> <b><i>x</b></i> &amp; < &.\n\n\
        - item\n  - nested [ ] not a task\n- [x] task\n\n\
        > quote\n> > deeper\n\n\
        | a | b |\n|---|--:|\n| 1 | 2 |\n\n\
        ```rust\nfn main() {}\n```\n\n\
        <div align=\"center\"><p>html <img src=\"a.png\" width=\"10\"> <details><summary>s</summary>d</details></p></div>\n\n\
        <ul><li>one<li>two</ul>\n\n";
    let mut out = String::new();
    while out.len() < 1_900_000 {
        out.push_str(unit);
    }
    out
}

#[test]
fn a_stress_document_parses_within_a_bounded_time() {
    let source = stress_document();
    assert!(source.len() >= 1_900_000);
    let budget = Duration::from_secs(20);

    let started = Instant::now();
    let document = md(&source);
    let markdown = started.elapsed();
    assert!(document.blocks.len() > 1_000);
    assert!(markdown < budget, "markdown took {markdown:?}");

    let started = Instant::now();
    let document = html(&source);
    let html_time = started.elapsed();
    assert!(!document.blocks.is_empty());
    assert!(html_time < budget, "html took {html_time:?}");
}

#[test]
fn many_equal_headings_and_deep_inline_runs_stay_linear() {
    let headings = "# Same\n".repeat(20_000);
    let started = Instant::now();
    let document = md(&headings);
    assert_eq!(document.blocks.len(), 20_000);
    assert!(started.elapsed() < Duration::from_secs(10));

    let runs = "<b>x".repeat(100_000);
    let started = Instant::now();
    let document = html(&runs);
    assert!(!document.blocks.is_empty());
    assert!(started.elapsed() < Duration::from_secs(10));
}
