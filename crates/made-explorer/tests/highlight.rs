use std::collections::BTreeSet;
use std::path::Path;

use made_explorer::highlight::{HighlightedFile, Highlighter, HIGHLIGHT_SIZE_LIMIT};
use made_explorer::preview::PREVIEW_SIZE_LIMIT;

#[test]
fn supported_extension_returns_styled_spans_per_line() {
    let highlighter = Highlighter::new();
    let source = "fn main() {\n    let x = 42;\n}\n";
    let result = highlighter.highlight(Path::new("src/main.rs"), source);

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
    let result = highlighter.highlight(Path::new("notes.made-unknown"), source);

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
    let result = highlighter.highlight(Path::new("main.rs"), source);

    assert!(result.plain_text);
    assert!(result.syntax.is_none());
    assert_eq!(result.text(), source);
}

#[test]
fn oversized_text_falls_back_to_plain_text() {
    let highlighter = Highlighter::new();
    let source = "a".repeat(PREVIEW_SIZE_LIMIT as usize + 1);
    let result = highlighter.highlight(Path::new("main.rs"), &source);

    assert!(result.plain_text);
    assert!(result.syntax.is_none());
    assert_eq!(result.lines.len(), 1);
    assert_eq!(result.lines[0].text(), source);
}

#[test]
fn text_just_under_the_preview_limit_is_not_highlighted() {
    let highlighter = Highlighter::new();
    let source = "a".repeat(PREVIEW_SIZE_LIMIT as usize - 1);

    let result = highlighter.highlight(Path::new("main.rs"), &source);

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
    let result = highlighter.highlight(Path::new("MAIN.RS"), "fn main() {}\n");
    assert!(!result.plain_text);
    assert_eq!(result.syntax.as_deref(), Some("Rust"));
}

#[test]
fn empty_text_has_no_lines_in_either_path() {
    let highlighter = Highlighter::new();
    let highlighted = highlighter.highlight(Path::new("empty.rs"), "");
    assert!(!highlighted.plain_text);
    assert!(highlighted.lines.is_empty());
    assert_eq!(highlighted.text(), "");

    let plain = highlighter.highlight(Path::new("empty.unknown"), "");
    assert!(plain.plain_text);
    assert!(plain.lines.is_empty());
}

fn syntax_of(path: &str) -> Option<String> {
    Highlighter::new()
        .highlight(Path::new(path), "a = 1\n")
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

    let css = highlighter.highlight(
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

    let scss = highlighter.highlight(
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
        let result = highlighter.highlight(Path::new(name), &source);
        assert!(!result.plain_text, "{name} fell back to plain text");
        assert_eq!(result.syntax.as_deref(), Some(syntax), "{name}");
        assert!(colors(&result).len() >= 3, "{name}: {:?}", colors(&result));
    }
}

#[test]
fn sass_is_highlighted_as_sass_not_haml() {
    let highlighter = Highlighter::new();
    let source = "$gap: 4px\n.card\n  margin: $gap\n  &:hover\n    color: red\n";
    let result = highlighter.highlight(Path::new("theme.sass"), source);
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
        let result = Highlighter::new().highlight(Path::new(name), "a = 1\n");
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
        let result = highlighter.highlight(Path::new(name), source);
        assert!(!result.plain_text, "{name}");
        assert!(colors(&result).len() >= 3, "{name}: {:?}", colors(&result));
    }
}

#[test]
fn new_grammars_keep_the_source_text_intact() {
    let highlighter = Highlighter::new();
    for name in ["a.less", "a.toml", "a.ts", "a.tsx", "Dockerfile", "a.ini"] {
        let source = "key = value\nother: [1, 2]\n";
        let result = highlighter.highlight(Path::new(name), source);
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
        let result = Highlighter::new().highlight(Path::new(name), "some text\n");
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
        let result = highlighter.highlight(Path::new(name), &source);
        assert!(result.plain_text, "{name}");
        assert!(result.syntax.is_none(), "{name}");
    }
}

#[test]
fn non_stylesheet_languages_keep_pure_nord_colors() {
    use syntect::easy::HighlightLines;
    use two_face::theme::EmbeddedThemeName;

    let source = "const N: u32 = 1;\nfn main() { let _ = (N, 2.5, \"s\"); }\n";
    let syntaxes = two_face::syntax::extra_newlines();
    let nord = two_face::theme::extra()
        .get(EmbeddedThemeName::Nord)
        .clone();
    let syntax = syntaxes.find_syntax_by_extension("rs").unwrap();
    let mut expected = Vec::new();
    let mut lines = HighlightLines::new(syntax, &nord);
    for line in syntect::util::LinesWithEndings::from(source) {
        for (style, text) in lines.highlight_line(line, &syntaxes).unwrap() {
            let c = style.foreground;
            expected.push((text.to_owned(), (c.r, c.g, c.b)));
        }
    }

    let actual = Highlighter::new().highlight(Path::new("main.rs"), source);
    let actual: Vec<_> = actual
        .lines
        .iter()
        .flat_map(|line| &line.spans)
        .map(|span| {
            let c = span.style.foreground;
            (span.text.clone(), (c.r, c.g, c.b))
        })
        .collect();
    let strip = |spans: Vec<(String, (u8, u8, u8))>| {
        spans
            .into_iter()
            .map(|(text, color)| (text.trim_end_matches('\n').to_owned(), color))
            .filter(|(text, _)| !text.is_empty())
            .collect::<Vec<_>>()
    };
    assert_eq!(strip(actual), strip(expected));
}
