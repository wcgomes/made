//! A text given in pieces is parsed as it is when given at once, and what is
//! finished is not parsed again.

use std::path::Path;

use super::model::{Document, ParseKey};
use super::parse_markdown;
use super::stream::MarkdownStream;
use crate::root_switch::RootGeneration;

const KEY: ParseKey = ParseKey::new(RootGeneration::INITIAL, 1);

/// Texts whose blocks and definitions reach over a cut in every way.
const SAMPLES: &[&str] = &[
    "- a\n\n  b\n\n- c\n\nd\n\n```rs\n\nlet x;\n\n```\ne\n\n1. x\n\n   ```\n\n   y\n   ```\n\nz\n",
    "See [a], [b][A] and ![c].\n\nText\n\n[a]: /one 'title'\n[c]: <two three>\n\nAfter [a].\n\n[a]: /other\n",
    "[a]: /first\n\nOne [a]\n\n[a]: /second\n\nTwo [a] ![x][a]\n",
    "One[^1] and[^two].\n\nTwo[^two][^1]\n\n[^1]: Note *one*[^two]\n\n    more\n\n[^two]: Note [a]\n\nEnd[^1].\n\n[a]: /x\n",
    "[^n]: first\n\nUse[^n]\n\n[^n]: second\n\nAgain[^N] [^none]\n\n> [^q]: in a quote\n\nq[^q]\n",
    "| a | b |\n|---|:-:|\n| 1 |\n| 2 | 3 | 4 |\n\nafter\n| x |\n|---|\n| y |\n> q\n",
    "para\n| a |\n|---|\n| b |\n\n    | c |\n",
    "<details>\n<summary>S</summary>\n\n# In\n\ntext\n\n</details>\n\n# In\n\n<b>a</b>\n\n<i>b</i>\n\nx\n",
    "<!-- a\n\nb -->\ntext\n\n<div>\n\nopen\n\n# never closed\n",
    "# A\n# A\ntext\n# A\n---\nSet\next\n===\n\n***\ntext\n---\n",
    "~~~\nopen\n\n```\n\nstill\n",
    "> quote\nlazy\n\n> more\n>\n> - x\n>\n>   y\n\n- [ ] task\n- [x] done\n",
    "a &amp; b &#x1F600; \u{1f468}\u{200d}\u{1f469} **b\u{e9}ld** _i_ `c``d` ~~s~~ http://x.org/a_b a@b.co\\\nend  \nbr\n",
    "\u{feff}# Mark\n\n\u{feff}not one\n\n[a]\n\n[a]: /u\n",
    "    code\n\n    more\n\n\tand\n\ntext\n    lazy\n",
    "1. a\n2. b\n\n10) c\n\n12 d\n\n12. e\n\n-\n\n- \n\n-x\n\n*\n*y*\n",
    "[foo\nbar]: /multi\n\n[foo bar] [Foo  BAR]\n\n> [in\n> quote]: /q\n\n[in quote]\n",
    "[\u{df}]: /sharp\n\n[SS] [\u{1e9e}]\n\n[a\\]b]: /esc\n\n[a\\]b]\n",
    "[t]: /u \"a &quot;b&quot; \\\\ (c)\"\n\nx\n\n[t]: /v\n\n[t]\n",
    "- [a]: /in-list\n\n[a]\n\n- x\n\n      [b]: /code\n\n[b]\n",
    "text\n\n[a]: /u\nmore text [a]\n\n[b]:\n/next\n'title'\n\n[b]\n",
];

fn fixtures() -> Vec<String> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/markup");
    let mut all = Vec::new();
    for entry in std::fs::read_dir(folder).expect("fixtures") {
        let path = entry.expect("entry").path();
        all.push(std::fs::read_to_string(path).expect("fixture"));
    }
    assert!(all.len() >= 7);
    all
}

fn whole(text: &str) -> Document {
    parse_markdown(text, KEY)
}

fn next(state: &mut u64) -> usize {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state >> 11) as usize
}

/// Gives `text` in pieces of up to `most` characters and compares after each.
fn check(text: &str, most: usize, seed: u64, every: usize) -> MarkdownStream {
    let mut state = seed | 1;
    let mut stream = MarkdownStream::new();
    let mut chars = text.chars().peekable();
    let mut count = 0;
    while chars.peek().is_some() {
        let piece: String = chars.by_ref().take(1 + next(&mut state) % most).collect();
        stream.push(&piece);
        assert!(stream.update().is_some());
        count += 1;
        if count % every == 0 || chars.peek().is_none() {
            let (found, expected) = (stream.document(KEY), whole(stream.text()));
            assert!(
                found == expected,
                "in pieces of {most}, seed {seed}, after {:?}\nfound    {:?}\nexpected {:?}",
                stream.text(),
                (&found.blocks, &found.footnotes, &found.anchors),
                (&expected.blocks, &expected.footnotes, &expected.anchors),
            );
        }
    }
    assert_eq!(stream.text(), text);
    stream
}

#[test]
fn every_prefix_of_a_text_is_parsed_as_the_whole() {
    for sample in SAMPLES {
        for text in [
            (*sample).to_owned(),
            sample.replace('\n', "\r\n"),
            sample.replace('\n', "\r"),
        ] {
            check(&text, 1, 1, 1);
            check(&text, 7, 2, 1);
        }
    }
}

#[test]
fn the_markup_samples_are_parsed_as_the_whole_in_any_pieces() {
    for text in fixtures() {
        for text in [text.clone(), text.replace('\n', "\r\n")] {
            check(&text, 1, 3, 97);
            check(&text, 40, 4, 3);
            check(&text, usize::MAX >> 1, 5, 1);
        }
    }
}

#[test]
fn random_texts_are_parsed_as_the_whole_in_any_pieces() {
    const PIECES: &[&str] = &[
        "\n",
        "\n",
        "\n\n",
        "\n\n",
        "\n\n",
        "\r\n",
        "\r",
        " ",
        "  ",
        "    ",
        "\t",
        "- ",
        "* ",
        "1. ",
        "2) ",
        "> ",
        "# ",
        "## ",
        "---",
        "===",
        "```",
        "```rs\n",
        "~~~",
        "| a | b |",
        "|---|---|",
        "|",
        "a",
        "word",
        "[a]",
        "[b]",
        "[a]: /u",
        "[a]: /v 't'",
        "[b]: <x y>",
        "[^1]",
        "[^1]: n",
        "[^2]",
        "[^2]: m[^1]",
        "![a]",
        "[x][b]",
        "<div>",
        "</div>",
        "<details>",
        "</details>",
        "<summary>",
        "</summary>",
        "<b>",
        "</b>",
        "<!-- ",
        " -->",
        "<pre>",
        "</pre>",
        "*",
        "**",
        "_",
        "`",
        "~~",
        "\\",
        "&amp;",
        "&",
        "http://x.y",
        "\u{e9}",
        "\u{1f600}",
        "[ ] ",
        "[x] ",
        "<script>",
        "</script>",
        "<table>",
        "<tr>",
        "<td>",
        "</table>",
        "<li>",
        "<h1>",
        "</h1>",
        "id=\"q\"",
        "<a name=\"n\">",
        "</a>",
    ];
    let rounds = std::env::var("MADE_STREAM_ROUNDS").map_or(400, |n| n.parse().unwrap());
    let mut state = 0x9e37_79b9_7f4a_7c15;
    for round in 0..rounds {
        let mut text = String::new();
        for _ in 0..5 + next(&mut state) % 40 {
            text.push_str(PIECES[next(&mut state) % PIECES.len()]);
        }
        check(&text, 1 + round % 9, round as u64 + 1, 1);
    }
}

/// What the parser is given while `added` comes in small pieces after `before`.
fn parsed_for(before: &str, added: &str) -> usize {
    let mut stream = MarkdownStream::new();
    stream.push(before);
    stream.update();
    let start = stream.work();
    let mut rest = added;
    while !rest.is_empty() {
        let (piece, left) = rest.split_at(rest.len().min(5));
        stream.push(piece);
        let change = stream.update().expect("a change");
        assert!(
            change.from + 3 >= stream.parts().len(),
            "only the end is new"
        );
        rest = left;
    }
    assert_eq!(stream.work().again, start.again);
    assert_eq!(stream.document(KEY), whole(stream.text()));
    stream.work().parsed - start.parsed
}

#[test]
fn what_is_parsed_for_new_text_does_not_grow_with_the_text_before_it() {
    let section = "## Part\n\nSome *text* with a [link] and `code`[^n].\n\n- one\n- two\n\n\
                   ```rust\nlet x = 1;\n\nlet y = 2;\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n\
                   > quote\n\n1. a\n\n   b\n\n<!-- c -->\ntext\n# Tight\nmore\n\n";
    let added = format!("{section}{section}");
    let once = parsed_for(section, &added);
    for times in [10, 100, 1000] {
        assert_eq!(parsed_for(&section.repeat(times), &added), once, "{times}");
    }
    // Text that has no blank line in it ends all the same.
    let tight = "# A\ntext\n---\n```\nx\n```\n- a\n> b\n";
    let once = parsed_for(tight, tight);
    assert_eq!(parsed_for(&tight.repeat(500), tight), once);
    // And so do definitions, of which no block is left.
    let definitions = |from: usize, count: usize| -> String {
        let one = |n| format!("[label{n:05}]: https://example.org/{n:05}\n\n");
        (from..from + count).map(one).collect()
    };
    let once = parsed_for(&definitions(0, 1), &definitions(9000, 5));
    assert_eq!(
        parsed_for(&definitions(0, 2000), &definitions(9000, 5)),
        once
    );
}

#[test]
fn a_late_definition_parses_only_the_blocks_that_mention_it_again() {
    let mut text = String::new();
    for index in 0..300 {
        let mention = match index % 100 {
            7 => "[late]",
            9 => "[^late]",
            _ => "[other] and [^other]",
        };
        text.push_str(&format!("Paragraph {index} {mention}\n\n"));
    }
    let mut stream = MarkdownStream::new();
    for line in text.split_inclusive('\n') {
        stream.push(line);
        stream.update();
    }
    assert_eq!(stream.work().again, 0);
    stream.push("[late]: /url\n\n");
    assert_eq!(stream.update().expect("a change").from, 7);
    assert_eq!(stream.work().again, 3);
    stream.push("[^late]: Note\n\n");
    assert_eq!(stream.update().expect("a change").from, 9);
    assert_eq!(stream.work().again, 6);
    stream.push("The end [late][^late]\n\n[late]: /not\n\n");
    stream.update();
    assert_eq!(stream.work().again, 6, "the first definition counts");
    assert_eq!(stream.document(KEY), whole(stream.text()));
}

#[test]
fn what_little_text_expands_to_is_bounded_over_all_parts() {
    let size = |document: &Document| format!("{:?}", document.blocks).len();
    // A definition per part, each used often: the parser allows that per text.
    let mut stream = MarkdownStream::new();
    for index in 0..100 {
        let url = "u".repeat(1000);
        stream.push(&format!(
            "[l{index}]: /{url}\n\n{}\n\n",
            format!("[l{index}]").repeat(95)
        ));
        stream.update();
    }
    let len = stream.text().len();
    assert!(size(&stream.document(KEY)) < 12 * len, "of {len}");
    // One definition, used in every part.
    let mut stream = MarkdownStream::new();
    stream.push(&format!("[l]: /{}\n\n", "u".repeat(50_000)));
    for _ in 0..200 {
        stream.push("[l]\n\n");
        stream.update();
    }
    assert!(size(&stream.document(KEY)) < 600_000);
    // Rows that lack nearly all of their cells, in many tables.
    let mut stream = MarkdownStream::new();
    let columns = 300;
    let table = format!(
        "{}|\n{}|\n{}\n",
        "|a".repeat(columns),
        "|-".repeat(columns),
        "|\n".repeat(600)
    );
    for _ in 0..6 {
        stream.push(&table);
        stream.update();
    }
    let cells: usize = stream
        .parts()
        .iter()
        .flat_map(|part| &part.blocks)
        .map(cells)
        .sum();
    assert!(cells < 520_000, "{cells}");
}

fn cells(block: &super::model::Block) -> usize {
    match block {
        super::model::Block::Table(table) => table.rows.iter().map(|row| row.cells.len()).sum(),
        _ => 0,
    }
}
