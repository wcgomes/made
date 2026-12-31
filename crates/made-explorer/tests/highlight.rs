use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use made_explorer::highlight::{
    HighlightedFile, Highlighter, HIGHLIGHT_LINE_LIMIT, HIGHLIGHT_SIZE_LIMIT, HIGHLIGHT_TIME_LIMIT,
};
use made_explorer::preview::PREVIEW_SIZE_LIMIT;

#[test]
fn supported_extension_returns_styled_spans_per_line() {
    let highlighter = Highlighter::new();
    let source = "fn main() {\n    let x = 42;\n}\n";
    let result = highlighter.colored(Path::new("src/main.rs"), source);

    assert!(!result.plain_text);
    assert!(result.is_highlighted());
    assert_eq!(result.syntax.as_deref(), Some("Rust"));
    assert_eq!(result.lines.len(), 3);
    assert_eq!(result.text(), source.trim_end_matches('\n'));
    assert!(
        result.lines[0].spans.len() > 1,
        "Rust tokens should produce multiple styled spans"
    );
    assert!(result
        .lines
        .iter()
        .all(|line| line.spans.iter().all(|span| !span.text.contains('\n'))));
}

#[test]
fn unknown_extension_falls_back_to_plain_text() {
    let highlighter = Highlighter::new();
    let source = "plain text\nsecond line\n";
    let result = highlighter.colored(Path::new("notes.made-unknown"), source);

    assert!(result.plain_text);
    assert!(!result.is_highlighted());
    assert!(result.syntax.is_none());
    assert_eq!(result.text(), "plain text\nsecond line");
    assert!(result.lines.iter().all(|line| line
        .spans
        .iter()
        .all(|span| span.style == highlighter.default_style())));
}

#[test]
fn binary_looking_text_falls_back_to_plain_text() {
    let highlighter = Highlighter::new();
    let source = "fn main() {\0}";
    let result = highlighter.colored(Path::new("main.rs"), source);

    assert!(result.plain_text);
    assert!(result.syntax.is_none());
    assert_eq!(result.text(), source);
}

#[test]
fn oversized_text_falls_back_to_plain_text() {
    let highlighter = Highlighter::new();
    let source = "a".repeat(PREVIEW_SIZE_LIMIT as usize + 1);
    let result = highlighter.colored(Path::new("main.rs"), &source);

    assert!(result.plain_text);
    assert!(result.syntax.is_none());
    assert_eq!(result.lines.len(), 1);
    assert_eq!(result.lines[0].text(), source);
}

#[test]
fn text_just_under_the_preview_limit_is_not_highlighted() {
    let highlighter = Highlighter::new();
    let source = "a".repeat(PREVIEW_SIZE_LIMIT as usize - 1);

    let result = highlighter.colored(Path::new("main.rs"), &source);

    assert!(
        result.plain_text,
        "highlighting must stop below the preview limit to avoid a UI stall"
    );
    assert!(result.syntax.is_none());
    assert_eq!(result.lines.len(), 1);
    assert_eq!(result.lines[0].text(), source);
}

#[test]
fn highlight_threshold_is_lower_than_the_preview_limit() {
    const {
        assert!(HIGHLIGHT_SIZE_LIMIT < PREVIEW_SIZE_LIMIT);
        assert!(HIGHLIGHT_SIZE_LIMIT == 256 * 1024);
    }
}

#[test]
fn extension_matching_is_case_insensitive() {
    let highlighter = Highlighter::new();
    let result = highlighter.colored(Path::new("MAIN.RS"), "fn main() {}\n");
    assert!(!result.plain_text);
    assert_eq!(result.syntax.as_deref(), Some("Rust"));
}

#[test]
fn empty_text_has_no_lines_in_either_path() {
    let highlighter = Highlighter::new();
    let highlighted = highlighter.colored(Path::new("empty.rs"), "");
    assert!(!highlighted.plain_text);
    assert!(highlighted.lines.is_empty());
    assert_eq!(highlighted.text(), "");

    let plain = highlighter.colored(Path::new("empty.unknown"), "");
    assert!(plain.plain_text);
    assert!(plain.lines.is_empty());
}

/// Highlighting on a clock that has spent no time. The first parse with a
/// grammar compiles its patterns, which in a debug build under load can take
/// longer than the time limit, so a test of colors never reads the real clock.
trait Colored {
    fn colored(&self, path: &Path, text: &str) -> HighlightedFile;
}

impl Colored for Highlighter {
    fn colored(&self, path: &Path, text: &str) -> HighlightedFile {
        self.highlight_with_clock(path, text, || Duration::ZERO)
    }
}

fn syntax_of(path: &str) -> Option<String> {
    Highlighter::new()
        .colored(Path::new(path), "a = 1\n")
        .syntax
}

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/highlight")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn colors(result: &HighlightedFile) -> BTreeSet<(u8, u8, u8)> {
    result
        .lines
        .iter()
        .flat_map(|line| &line.spans)
        .map(|span| {
            let c = span.style.foreground;
            (c.r, c.g, c.b)
        })
        .collect()
}

fn color_of(result: &HighlightedFile, needle: &str) -> (u8, u8, u8) {
    let span = result
        .lines
        .iter()
        .flat_map(|line| &line.spans)
        .find(|span| span.text.trim() == needle)
        .unwrap_or_else(|| panic!("no span {needle:?}"));
    let c = span.style.foreground;
    (c.r, c.g, c.b)
}

fn assert_distinct(kinds: &[(u8, u8, u8)], label: &str) {
    let unique: BTreeSet<_> = kinds.iter().collect();
    assert_eq!(unique.len(), kinds.len(), "{label} share colors: {kinds:?}");
}

#[test]
fn css_and_scss_use_distinct_colors_for_each_token_kind() {
    let highlighter = Highlighter::new();

    let css = highlighter.colored(
        Path::new("site.css"),
        "/* note */\n.card {\n  color: red;\n}\n",
    );
    assert_eq!(css.syntax.as_deref(), Some("CSS"));
    let kinds = [
        color_of(&css, "note"),
        color_of(&css, "card"),
        color_of(&css, "color"),
        color_of(&css, "red"),
    ];
    assert_distinct(&kinds, "CSS comment, selector, property, value");

    let scss = highlighter.colored(
        Path::new("site.scss"),
        "// note\n$gap: 4px;\n.card {\n  margin: $gap;\n  &:hover { color: red; }\n}\n",
    );
    assert_eq!(scss.syntax.as_deref(), Some("SCSS"));
    let kinds = [
        color_of(&scss, "note"),
        color_of(&scss, "card"),
        color_of(&scss, "color"),
        color_of(&scss, "red"),
    ];
    assert_distinct(&kinds, "SCSS comment, selector, property, value");
}

#[test]
fn real_world_stylesheets_are_colored_by_the_highlighter() {
    let highlighter = Highlighter::new();
    for (name, syntax) in [
        ("framework.css", "CSS"),
        ("minified.css", "CSS"),
        ("at-rules.css", "CSS"),
        ("bom-crlf.css", "CSS"),
        ("mixins.scss", "SCSS"),
    ] {
        let source = fixture(name);
        assert!((source.len() as u64) < HIGHLIGHT_SIZE_LIMIT);
        let result = highlighter.colored(Path::new(name), &source);
        assert!(!result.plain_text, "{name} fell back to plain text");
        assert_eq!(result.syntax.as_deref(), Some(syntax), "{name}");
        assert!(colors(&result).len() >= 3, "{name}: {:?}", colors(&result));
    }
}

#[test]
fn sass_is_highlighted_as_sass_not_haml() {
    let highlighter = Highlighter::new();
    let source = "$gap: 4px\n.card\n  margin: $gap\n  &:hover\n    color: red\n";
    let result = highlighter.colored(Path::new("theme.sass"), source);
    assert_eq!(result.syntax.as_deref(), Some("Sass"));
    assert!(!result.plain_text);
    assert!(colors(&result).len() >= 3);
    assert_eq!(syntax_of("THEME.SASS").as_deref(), Some("Sass"));
}

#[test]
fn names_without_an_extension_pick_their_language() {
    for (name, syntax) in [
        ("Dockerfile", "Dockerfile"),
        ("Dockerfile.dev", "Dockerfile"),
        ("Dockerfile.prod.local", "Dockerfile"),
        ("Containerfile", "Dockerfile"),
        ("app.dockerfile", "Dockerfile"),
        ("Makefile", "Makefile"),
        ("makefile", "Makefile"),
        ("GNUmakefile", "Makefile"),
        (".zshrc", SHELL),
        (".bashrc", SHELL),
        (".bash_profile", SHELL),
        (".zprofile", SHELL),
        (".profile", SHELL),
        ("Cargo.lock", "TOML"),
    ] {
        assert_eq!(syntax_of(name).as_deref(), Some(syntax), "{name}");
    }
}

const SHELL: &str = "Bourne Again Shell (bash)";

#[test]
fn exact_name_matching_ignores_case_and_directories() {
    assert_eq!(syntax_of("DOCKERFILE").as_deref(), Some("Dockerfile"));
    assert_eq!(
        syntax_of("docker/containerfile").as_deref(),
        Some("Dockerfile")
    );
    assert_eq!(syntax_of("build/MAKEFILE").as_deref(), Some("Makefile"));
    assert_eq!(syntax_of("cargo.LOCK").as_deref(), Some("TOML"));
}

#[test]
fn the_longest_matching_extension_wins() {
    // `html.erb` is a longer registered extension than `erb`.
    assert_eq!(syntax_of("page.html.erb").as_deref(), Some("HTML (Rails)"));
    assert_eq!(syntax_of("types.d.ts").as_deref(), Some("TypeScript"));
    assert_eq!(syntax_of("archive.tar.rs").as_deref(), Some("Rust"));
}

#[test]
fn required_languages_are_highlighted_with_their_own_grammar() {
    for (name, syntax) in [
        ("a.css", "CSS"),
        ("a.scss", "SCSS"),
        ("a.sass", "Sass"),
        ("a.less", "LESS"),
        ("a.toml", "TOML"),
        ("a.ts", "TypeScript"),
        ("a.mts", "TypeScript"),
        ("a.cts", "TypeScript"),
        ("a.tsx", "TSX"),
        ("a.jsx", "JSX"),
        ("a.mjs", "JavaScript"),
        ("a.cjs", "JavaScript"),
        ("a.js", "JavaScript"),
        ("a.ini", "INI"),
        ("a.cfg", "INI"),
        (".editorconfig", "INI"),
        (".gitconfig", "INI"),
    ] {
        let result = Highlighter::new().colored(Path::new(name), "a = 1\n");
        assert!(!result.plain_text, "{name} fell back to plain text");
        assert_eq!(result.syntax.as_deref(), Some(syntax), "{name}");
    }
}

#[test]
fn recommended_languages_are_highlighted() {
    for (name, syntax) in [
        ("a.kt", "Kotlin"),
        ("a.swift", "Swift"),
        ("a.dart", "Dart"),
        ("a.vue", "Vue Component"),
        ("a.svelte", "Svelte"),
        ("a.tf", "Terraform"),
        ("a.hcl", "Terraform"),
        ("a.nix", "Nix"),
        ("a.zig", "Zig"),
        ("a.graphql", "GraphQL"),
        ("a.proto", "Protocol Buffer"),
        ("CMakeLists.txt", "CMake"),
        ("a.ex", "Elixir"),
    ] {
        assert_eq!(syntax_of(name).as_deref(), Some(syntax), "{name}");
    }
}

#[test]
fn typescript_tsx_and_jsx_produce_several_colors() {
    let highlighter = Highlighter::new();
    let ts = "export interface User { id: number }\nconst f = async (u: User): Promise<void> => {\n  // done\n};\n";
    let tsx = "const A = () => <div className=\"x\">{count}</div>;\n";
    for (name, source) in [("a.ts", ts), ("a.tsx", tsx), ("a.jsx", tsx)] {
        let result = highlighter.colored(Path::new(name), source);
        assert!(!result.plain_text, "{name}");
        assert!(colors(&result).len() >= 3, "{name}: {:?}", colors(&result));
    }
}

#[test]
fn new_grammars_keep_the_source_text_intact() {
    let highlighter = Highlighter::new();
    for name in ["a.less", "a.toml", "a.ts", "a.tsx", "Dockerfile", "a.ini"] {
        let source = "key = value\nother: [1, 2]\n";
        let result = highlighter.colored(Path::new(name), source);
        assert_eq!(result.text(), source.trim_end_matches('\n'), "{name}");
    }
}

#[test]
fn unknown_names_and_extensions_stay_plain() {
    for name in [
        "notes.made-unknown",
        "LICENSE-NOT-A-LANGUAGE",
        "README",
        "x.",
        "Dockerfileish",
    ] {
        let result = Highlighter::new().colored(Path::new(name), "some text\n");
        assert!(result.plain_text, "{name} should be plain");
        assert!(result.syntax.is_none(), "{name}");
    }
}

#[test]
fn documents_over_the_highlight_limit_are_plain_even_for_new_grammars() {
    let highlighter = Highlighter::new();
    let line = ".a { color: red; }\n";
    let source = line.repeat(HIGHLIGHT_SIZE_LIMIT as usize / line.len() + 2);
    assert!(source.len() as u64 > HIGHLIGHT_SIZE_LIMIT);
    for name in ["big.css", "big.scss", "big.ts"] {
        let result = highlighter.colored(Path::new(name), &source);
        assert!(result.plain_text, "{name}");
        assert!(result.syntax.is_none(), "{name}");
    }
}

#[test]
fn code_uses_a_distinct_color_for_each_token_kind() {
    let highlighter = Highlighter::new();
    let rust = highlighter.colored(
        Path::new("main.rs"),
        "// note\nstruct Cart;\nfn total() { let n = 42; let s = \"text\"; }\n",
    );
    assert_distinct(
        &["note", "struct", "Cart", "total", "42", "text"].map(|token| color_of(&rust, token)),
        "Rust",
    );

    let ts = highlighter.colored(
        Path::new("cart.ts"),
        "// note\ninterface Cart { id: number }\nfunction total() { return `text ${name}` + 42; }\n",
    );
    assert_distinct(
        &["note", "function", "Cart", "total", "42", "text"].map(|token| color_of(&ts, token)),
        "TypeScript",
    );
    // Code inside a template string is not painted as the string.
    assert_ne!(color_of(&ts, "name"), color_of(&ts, "text"));
}

#[test]
fn code_inside_a_string_or_a_markdown_fence_is_not_painted_as_a_string() {
    let highlighter = Highlighter::new();
    for (name, source, string, code) in [
        ("a.sh", "x=\"text $name\"\n", "text", "name"),
        ("a.sh", "x=\"text ${name}\"\n", "text", "name"),
        ("a.sh", "x=\"text $(echo name)\"\n", "text", "name"),
        ("a.php", "<?php $x = \"text $name\";\n", "text", "name"),
        ("a.dart", "var x = 'text $name';\n", "'text $", "name"),
        ("a.kt", "val x = \"text $name\"\n", "text", "$name"),
        (
            "a.md",
            "```js\nconst name = \"text\";\n```\n",
            "text",
            "name",
        ),
        (
            "a.md",
            "```xml\n<a b=\"text\">name</a>\n```\n",
            "text",
            "name",
        ),
    ] {
        let result = highlighter.colored(Path::new(name), source);
        assert_ne!(
            color_of(&result, code),
            color_of(&result, string),
            "{name}: {source}"
        );
    }
}

#[test]
fn markup_attributes_and_json_keys_have_one_color() {
    let highlighter = Highlighter::new();
    let html = highlighter.colored(
        Path::new("a.html"),
        "<p class=\"x\" id=\"y\" title=\"z\"></p>\n",
    );
    let title = color_of(&html, "title");
    assert_eq!(color_of(&html, "class"), title);
    assert_eq!(color_of(&html, "id"), title);

    let json = highlighter.colored(Path::new("a.json"), "{\"key\": 1}\n");
    assert_eq!(color_of(&json, "\""), color_of(&json, "key"));
}

#[test]
fn a_pseudo_class_is_painted_as_a_selector() {
    let highlighter = Highlighter::new();
    for name in ["a.css", "a.scss"] {
        let source = ".card { color: red; }\n:root { color: red; }\n";
        let result = highlighter.colored(Path::new(name), source);
        assert_eq!(
            color_of(&result, "root"),
            color_of(&result, "card"),
            "{name}"
        );
        assert_ne!(
            color_of(&result, "root"),
            color_of(&result, "red"),
            "{name}"
        );
    }
}

// --- bounded work -----------------------------------------------------------
//
// `syntect` is quadratic in the length of one line, and its cost per line
// grows with the parser stack. These tests assert what the parser is given
// and what the clock cuts off, which is deterministic, instead of how long
// anything takes: the time limit is driven by a fake clock.

/// A file name in each bundled grammar, so every grammar is exercised.
fn grammar_files() -> Vec<String> {
    two_face::syntax::extra_newlines()
        .syntaxes()
        .iter()
        .filter_map(|syntax| syntax.file_extensions.first().cloned())
        .collect()
}

fn is_plain(highlighter: &Highlighter, line: &made_explorer::highlight::HighlightedLine) -> bool {
    line.spans.len() <= 1
        && line
            .spans
            .iter()
            .all(|span| span.style == highlighter.default_style())
}

/// A clock that has spent no time, so only the line limit can cut work.
fn no_time() -> Duration {
    Duration::ZERO
}

#[test]
fn limits_leave_room_for_real_source() {
    const {
        assert!(HIGHLIGHT_LINE_LIMIT >= 1024);
        assert!(HIGHLIGHT_LINE_LIMIT as u64 <= HIGHLIGHT_SIZE_LIMIT / 256);
    }
    assert!(HIGHLIGHT_TIME_LIMIT >= Duration::from_secs(1));
}

#[test]
fn a_line_over_the_limit_is_shown_whole_and_plain() {
    let highlighter = Highlighter::new();
    let long = format!("let s = \"{}\";", "x".repeat(HIGHLIGHT_LINE_LIMIT));
    let source = format!("fn a() {{}}\n{long}\nfn b() {{}}\n");

    let result = highlighter.colored(Path::new("main.rs"), &source);

    assert!(!result.plain_text);
    assert_eq!(result.lines.len(), 3);
    assert_eq!(result.text(), source.trim_end_matches('\n'));
    assert_eq!(result.lines[1].text(), long);
    assert!(is_plain(&highlighter, &result.lines[1]));
    assert!(
        result.lines[0].spans.len() > 1,
        "the line before keeps its colors"
    );
    assert!(
        result.lines[2].spans.len() > 1,
        "the line after keeps its colors"
    );
    assert_eq!(result.parsed_bytes, "fn a() {}".len() + "fn b() {}".len());
}

/// A Rust line of `len` bytes with a string literal, so it is colored.
fn rust_line(len: usize) -> String {
    let head = "let s = \"";
    format!("{head}{}\";", "x".repeat(len - head.len() - 2))
}

#[test]
fn a_line_of_exactly_the_limit_is_still_highlighted() {
    let highlighter = Highlighter::new();
    let line = rust_line(HIGHLIGHT_LINE_LIMIT);
    assert_eq!(line.len(), HIGHLIGHT_LINE_LIMIT);

    let result = highlighter.colored(Path::new("main.rs"), &line);

    assert_eq!(result.parsed_bytes, HIGHLIGHT_LINE_LIMIT);
    assert!(result.lines[0].spans.len() > 1);
    assert_eq!(result.lines[0].text(), line);
}

#[test]
fn a_plain_line_leaves_the_parser_state_as_it_was() {
    let highlighter = Highlighter::new();
    let short = "a comment line";
    // Parsed, this line would end the comment.
    let long = format!("{} */", "a".repeat(HIGHLIGHT_LINE_LIMIT));
    let after = "end */ let x = 1;";
    let with = |middle: &str| {
        highlighter.colored(
            Path::new("main.rs"),
            &format!("/* start\n{middle}\n{after}\n"),
        )
    };

    let (long, short) = (with(&long), with(short));

    assert_eq!(long.lines[2], short.lines[2], "still inside the comment");
    assert!(long.lines[2].spans.len() > 1);
}

#[test]
fn many_long_lines_cost_nothing_and_stay_whole() {
    let highlighter = Highlighter::new();
    let line = format!("{{\"a\":[{}]}}", "1,".repeat(HIGHLIGHT_LINE_LIMIT));
    let lines = HIGHLIGHT_SIZE_LIMIT as usize / (line.len() + 1);
    let source = vec![line.as_str(); lines].join("\n");

    let result = highlighter.colored(Path::new("data.json"), &source);

    assert_eq!(result.parsed_bytes, 0);
    assert_eq!(result.lines.len(), lines);
    assert_eq!(result.text(), source);
    assert!(result.lines.iter().all(|l| is_plain(&highlighter, l)));
}

#[test]
fn no_line_over_the_limit_is_parsed_by_any_bundled_grammar() {
    let highlighter = Highlighter::new();
    let files = grammar_files();
    let hostile = [
        "a",
        " ",
        "\"",
        "'",
        "(",
        "[",
        "{",
        "<",
        "<a ",
        "/*",
        "//",
        "#",
        "\\",
        "`",
        "$(",
        "${",
        "{{",
        "<!--",
        "<<EOF",
        "(((((",
        "[[[[[",
        "{{{{{",
        "a{b:c;}",
        "[a](b) **c** ",
    ];
    for file in &files {
        for pattern in hostile {
            let mut line = pattern.repeat(HIGHLIGHT_LINE_LIMIT / pattern.len() + 2);
            line.truncate(HIGHLIGHT_LINE_LIMIT + 1);
            let source = format!("{line}\n{line}\n{line}");

            let result = highlighter.colored(Path::new(file), &source);

            assert_eq!(result.parsed_bytes, 0, "{file} parsed {pattern:?}");
            assert_eq!(result.text(), source, "{file} {pattern:?}");
        }
    }
    assert!(files.len() > 100, "every bundled grammar is covered");
}

/// A clock that has spent `step` more at every reading, recording how often
/// it was read.
fn ticking(step: Duration, reads: &std::cell::Cell<u32>) -> impl FnMut() -> Duration + '_ {
    move || {
        let now = step * reads.get();
        reads.set(reads.get() + 1);
        now
    }
}

fn rust_lines(count: usize) -> String {
    (0..count)
        .map(|n| format!("let n{n} = \"s\";"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn lines_after_the_time_limit_are_plain_and_whole() {
    let highlighter = Highlighter::new();
    let source = rust_lines(40);
    // The reading before line `n` is `n` quarters of the limit: line 4 is
    // read at exactly the limit, which has not passed, line 5 is the first
    // one cut.
    let reads = std::cell::Cell::new(0);
    let clock = ticking(HIGHLIGHT_TIME_LIMIT / 4, &reads);

    let result = highlighter.highlight_with_clock(Path::new("main.rs"), &source, clock);

    assert!(!result.plain_text);
    assert_eq!(result.lines.len(), 40);
    assert_eq!(result.text(), source, "every line stays shown");
    assert!(result.lines[..5].iter().all(|l| l.spans.len() > 1));
    assert!(result.lines[5..].iter().all(|l| is_plain(&highlighter, l)));
    let parsed: usize = source.lines().take(5).map(str::len).sum();
    assert_eq!(result.parsed_bytes, parsed);
    assert_eq!(reads.get(), 6, "no reading after the cutoff");
}

#[test]
fn the_cutoff_lands_before_the_first_line_read_past_the_limit() {
    let highlighter = Highlighter::new();
    let source = rust_lines(10);
    // Readings before lines 0, 1, 2 and 3: under the limit three times, then
    // the limit plus a millisecond.
    let mut readings = [
        Duration::ZERO,
        HIGHLIGHT_TIME_LIMIT / 4,
        HIGHLIGHT_TIME_LIMIT,
        HIGHLIGHT_TIME_LIMIT + Duration::from_millis(1),
    ]
    .into_iter();

    let result = highlighter.highlight_with_clock(Path::new("main.rs"), &source, || {
        readings.next().expect("no reading after the cutoff")
    });

    let colored = result.lines.iter().filter(|l| l.spans.len() > 1).count();
    assert_eq!(colored, 3, "lines 0 to 2 are whole colored lines");
    assert!(result.lines[3..].iter().all(|l| is_plain(&highlighter, l)));
    assert_eq!(result.text(), source);
}

#[test]
fn a_clock_that_never_reaches_the_limit_changes_nothing() {
    let highlighter = Highlighter::new();
    let source = rust_lines(300);

    let slow = highlighter.highlight_with_clock(Path::new("main.rs"), &source, no_time);

    assert_eq!(slow, highlighter.colored(Path::new("main.rs"), &source));
    assert_eq!(slow.parsed_bytes, source.len() - 299);
}

#[test]
fn a_clock_that_starts_past_the_limit_leaves_everything_plain_and_intact() {
    let highlighter = Highlighter::new();
    let source = rust_lines(50);

    let result = highlighter.highlight_with_clock(Path::new("main.rs"), &source, || {
        HIGHLIGHT_TIME_LIMIT + Duration::from_nanos(1)
    });

    assert!(!result.plain_text, "the file is still known as Rust");
    assert_eq!(result.syntax.as_deref(), Some("Rust"));
    assert_eq!(result.parsed_bytes, 0);
    assert_eq!(result.text(), source);
    assert!(result.lines.iter().all(|l| is_plain(&highlighter, l)));
}

#[test]
fn lines_after_the_cutoff_keep_their_empty_lines_and_crlf_ends() {
    let highlighter = Highlighter::new();
    let source = "let a = 1;\r\n\r\nlet b = 2;\r\nlet c = 3;\r\n";

    let result = highlighter.highlight_with_clock(Path::new("main.rs"), source, {
        let mut reads = 0;
        move || {
            reads += 1;
            if reads > 1 {
                HIGHLIGHT_TIME_LIMIT * 2
            } else {
                Duration::ZERO
            }
        }
    });

    assert_eq!(result.lines.len(), 4);
    assert_eq!(result.lines[0].text(), "let a = 1;");
    assert!(result.lines[1].spans.is_empty());
    assert_eq!(result.lines[2].text(), "let b = 2;");
    assert_eq!(result.lines[3].text(), "let c = 3;");
    assert!(result.lines[0].spans.len() > 1);
    assert!(is_plain(&highlighter, &result.lines[3]));
}

// --- normal files are highlighted whole --------------------------------------

#[test]
fn a_markdown_file_of_500_long_lines_is_fully_highlighted() {
    let highlighter = Highlighter::new();
    // Prose paragraphs of 200 to 800 characters on one line each, 250 KB.
    let lines: Vec<String> = (0..500)
        .map(|n| {
            let unit = format!(
                "Some *emphasis {n}* and **strong** with `code` and [a link](http://x/{n}) text. "
            );
            let mut line = unit.repeat(12);
            line.truncate(200 + (n % 7) * 100);
            line
        })
        .collect();
    let source = lines.join("\n");
    assert!(
        (source.len() as u64) < HIGHLIGHT_SIZE_LIMIT,
        "{}",
        source.len()
    );
    assert!(lines.iter().all(|l| (200..=800).contains(&l.len())));

    let result = highlighter.highlight_with_clock(Path::new("README.md"), &source, no_time);

    assert_eq!(result.syntax.as_deref(), Some("Markdown"));
    assert_eq!(result.lines.len(), 500);
    assert_eq!(
        result.parsed_bytes,
        lines.iter().map(String::len).sum::<usize>()
    );
    assert!(result.lines.iter().all(|l| l.spans.len() > 1));
    assert_eq!(result.text(), source);
}

#[test]
fn a_json_file_of_long_lines_is_fully_highlighted() {
    let highlighter = Highlighter::new();
    // 300-character records, 800 of them: 240 KB, the most the highlight
    // limit lets through.
    let lines: Vec<String> = (0..800)
        .map(|n| {
            let mut line = format!(
                "{{\"id\":{n},\"name\":\"item {n}\",\"tags\":[\"a\",\"b\"],\"v\":{{\"x\":1.5,\"y\":null,\"z\":true}}}}"
            );
            while line.len() < 300 {
                line.insert_str(line.len() - 1, ",\"k\":\"v\"");
            }
            line.truncate(300);
            line
        })
        .collect();
    let source = lines.join("\n");
    assert!(
        (source.len() as u64) < HIGHLIGHT_SIZE_LIMIT,
        "{}",
        source.len()
    );

    let result = highlighter.highlight_with_clock(Path::new("data.json"), &source, no_time);

    assert_eq!(result.lines.len(), 800);
    assert_eq!(result.parsed_bytes, 800 * 300);
    assert!(result.lines.iter().all(|l| l.spans.len() > 1));
    assert_eq!(result.text(), source);
}

/// Every test above drives the time by hand. This one does not: `highlight`
/// itself reads a real clock, so slow work is cut off in real time.
#[test]
fn highlighting_reads_a_real_clock() {
    // Shorter than Made's own limit, which a fast computer does not reach.
    let limit = Duration::from_millis(300);
    let highlighter = Highlighter::new().with_time_limit(limit);
    // Lines within the line limit that backtrack over their whole length.
    let line = "a".repeat(HIGHLIGHT_LINE_LIMIT);
    let text = format!("{line}\n").repeat(250);
    let started = std::time::Instant::now();
    let result = highlighter.highlight(Path::new("a.ex"), &text);
    let took = started.elapsed();
    let parsed_all = result.parsed_bytes >= line.len() * 250;
    assert!(
        !parsed_all || took <= limit + Duration::from_secs(1),
        "all of it after {took:?}"
    );
    assert!(took < limit + Duration::from_secs(10), "{took:?}");
    if cfg!(debug_assertions) {
        assert!(!parsed_all, "slow work is cut off, after {took:?}");
        assert!(took >= limit, "and not before, {took:?}");
    }
    assert_eq!(result.lines.len(), 250, "nothing is lost");
}

#[test]
fn the_time_limit_can_be_replaced_per_highlighter() {
    let source = rust_lines(20);
    let late = || Duration::from_secs(3600);

    let unlimited = Highlighter::new().with_time_limit(Duration::MAX);
    let all = unlimited.highlight_with_clock(Path::new("main.rs"), &source, late);
    assert_eq!(all.parsed_bytes, source.len() - 19);

    let none = Highlighter::new().with_time_limit(Duration::from_secs(1));
    let cut = none.highlight_with_clock(Path::new("main.rs"), &source, late);
    assert_eq!(cut.parsed_bytes, 0);
    assert_eq!(cut.text(), source);
}
