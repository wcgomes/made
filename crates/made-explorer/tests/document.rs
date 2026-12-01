//! Document model: exact text and line-ending facts (B1.1).
//!
//! The model keeps the bytes the user did not touch: a byte-order mark, line
//! endings, tabs, trailing whitespace and the final newline survive an open and
//! a save, and a typed line break uses the file's predominant ending.

use made_explorer::document::{Document, LineEnding, LineEndingStyle};

const BOM: char = '\u{feff}';

fn parse(content: &str) -> Document {
    Document::parse(content)
}

#[test]
fn a_byte_order_mark_is_kept_out_of_the_text_and_written_back() {
    let content = format!("{BOM}fn main() {{}}\n");
    let document = parse(&content);

    assert!(document.has_bom());
    assert_eq!(document.text(), "fn main() {}\n");
    assert_eq!(document.encode(), content);
    assert_eq!(document.to_bytes(), content.as_bytes());
    assert!(!document.is_modified());
}

#[test]
fn a_file_without_a_byte_order_mark_never_gains_one() {
    let document = parse("plain\n");
    assert!(!document.has_bom());
    assert_eq!(document.encode(), "plain\n");
}

#[test]
fn line_ending_style_is_detected_for_lf_crlf_mixed_and_none() {
    assert_eq!(parse("a\nb\n").line_ending_style(), LineEndingStyle::Lf);
    assert_eq!(
        parse("a\r\nb\r\n").line_ending_style(),
        LineEndingStyle::CrLf
    );
    assert_eq!(
        parse("a\r\nb\nc\r\n").line_ending_style(),
        LineEndingStyle::Mixed
    );
    assert_eq!(
        parse("no breaks").line_ending_style(),
        LineEndingStyle::None
    );
    assert_eq!(parse("").line_ending_style(), LineEndingStyle::None);
}

#[test]
fn crlf_is_normalized_in_the_edit_text_but_written_back_as_crlf() {
    let content = "one\r\ntwo\r\nthree\r\n";
    let document = parse(content);

    assert_eq!(
        document.text(),
        "one\ntwo\nthree\n",
        "the edit text carries no carriage return, so a cursor never lands inside a CRLF"
    );
    assert_eq!(document.encode(), content);
}

#[test]
fn a_lone_carriage_return_is_content_not_a_line_break() {
    let content = "a\rb\r\nc\n";
    let document = parse(content);

    assert_eq!(document.text(), "a\rb\nc\n");
    assert_eq!(document.line_ending_style(), LineEndingStyle::Mixed);
    assert_eq!(document.encode(), content);
}

#[test]
fn typed_line_breaks_use_the_predominant_ending_and_lf_when_none() {
    assert_eq!(parse("a\r\nb\r\nc\n").typed_line_ending(), LineEnding::CrLf);
    assert_eq!(parse("a\nb\nc\r\n").typed_line_ending(), LineEnding::Lf);
    assert_eq!(
        parse("a\r\nb\n").typed_line_ending(),
        LineEnding::Lf,
        "a tie is LF"
    );
    assert_eq!(parse("single line").typed_line_ending(), LineEnding::Lf);
    assert_eq!(parse("").typed_line_ending(), LineEnding::Lf);

    let mut crlf = parse("alpha\r\nbeta\r\n");
    crlf.text_mut().insert_str("alpha".len(), "\nnew");
    assert_eq!(
        crlf.encode(),
        "alpha\r\nnew\r\nbeta\r\n",
        "a line break typed in a CRLF file is written as CRLF"
    );

    let mut lf = parse("alpha\nbeta\n");
    lf.text_mut().insert_str("alpha".len(), "\nnew");
    assert_eq!(lf.encode(), "alpha\nnew\nbeta\n");

    let mut none = parse("alpha");
    none.text_mut().push_str("\nbeta");
    assert_eq!(none.encode(), "alpha\nbeta", "no ending in the file: LF");
}

#[test]
fn the_final_newline_is_kept_present_or_absent() {
    let with = parse("a\nb\n");
    let without = parse("a\nb");
    assert!(with.has_final_newline());
    assert!(!without.has_final_newline());
    assert_eq!(with.encode(), "a\nb\n");
    assert_eq!(without.encode(), "a\nb");

    let mut crlf_without = parse("a\r\nb");
    crlf_without.text_mut().push('c');
    assert_eq!(crlf_without.encode(), "a\r\nbc");
}

#[test]
fn opening_then_saving_without_edits_is_byte_identical() {
    let samples = [
        format!("{BOM}bom\n"),
        "crlf\r\nfile\r\n".to_owned(),
        "mixed\r\nline\nendings\r\nhere\n".to_owned(),
        "\tindented\n  trailing spaces   \n\t\t\n".to_owned(),
        "no final newline".to_owned(),
        "no final newline\r\nafter crlf".to_owned(),
        "\n\n\n".to_owned(),
        "\r\n\r\n".to_owned(),
        String::new(),
        "lone\rcarriage\rreturns\r".to_owned(),
        format!("{BOM}mixed\r\n\tbom\nand tab\r\nwith   trailing   \r\nno final"),
    ];
    for sample in samples {
        let document = parse(&sample);
        assert_eq!(document.encode(), sample, "{sample:?}");
        assert_eq!(document.to_bytes(), sample.as_bytes(), "{sample:?}");
        assert!(!document.is_modified(), "{sample:?}");
    }
}

#[test]
fn an_edit_in_the_middle_changes_only_that_line_in_mixed_endings() {
    let content = "first\r\nsecond\nthird\r\nfourth\nfifth";
    let mut document = parse(content);
    let text = document.text_mut();
    *text = text.replace("third", "THIRD EDITED");

    assert!(document.is_modified());
    assert_eq!(
        document.encode(),
        "first\r\nsecond\nTHIRD EDITED\r\nfourth\nfifth",
        "every untouched line keeps its own ending"
    );
}

#[test]
fn edits_in_several_places_keep_every_untouched_mixed_ending() {
    let content = "a\r\nb\nc\r\nd\ne\r\nf\ng\r\nh";
    let mut document = parse(content);
    let text = document.text_mut();
    *text = text.replace("b\n", "B\n").replace("g\n", "G\n");

    assert_eq!(document.encode(), "a\r\nB\nc\r\nd\ne\r\nf\nG\r\nh");

    let mut deleted = parse(content);
    let text = deleted.text_mut();
    *text = text.replace("d\n", "");
    assert_eq!(
        deleted.encode(),
        "a\r\nb\nc\r\ne\r\nf\ng\r\nh",
        "deleting a line removes its ending and leaves the others"
    );
}

#[test]
fn a_changed_crlf_file_differs_only_in_the_changed_line() {
    let content = format!("{BOM}fn a() {{}}\r\n\tlet x = 1;  \r\nfn b() {{}}");
    let mut document = parse(&content);
    let text = document.text_mut();
    *text = text.replace("let x = 1;", "let x = 2;\nlet y = 3;");

    assert_eq!(
        document.encode(),
        format!("{BOM}fn a() {{}}\r\n\tlet x = 2;\r\nlet y = 3;  \r\nfn b() {{}}"),
        "BOM, tab and trailing spaces survive and the new break is CRLF"
    );
}

#[test]
fn saving_marks_the_document_clean_and_keeps_its_facts() {
    let mut document = parse("a\r\nb\r\n");
    document.text_mut().push_str("c\nd");
    assert!(document.is_modified());

    let written = document.encode();
    assert_eq!(written, "a\r\nb\r\nc\r\nd");
    document.mark_saved();

    assert!(!document.is_modified());
    assert_eq!(document.encode(), written, "the saved state round-trips");
    assert_eq!(document.line_ending_style(), LineEndingStyle::CrLf);
}

#[test]
fn undoing_back_to_the_saved_text_is_not_modified() {
    let mut document = parse("alpha\n");
    let before = document.text().to_owned();
    document.text_mut().push('!');
    assert!(document.is_modified());
    document.text_mut().clear();
    document.text_mut().push_str(&before);
    assert!(!document.is_modified());
}

#[test]
fn discarding_edits_restores_the_saved_text() {
    let mut document = parse("keep\r\nme\r\n");
    document.text_mut().push_str("extra");
    document.discard_edits();
    assert!(!document.is_modified());
    assert_eq!(document.encode(), "keep\r\nme\r\n");
}

#[test]
fn the_edit_text_carries_the_exact_content_below_the_marker_and_endings() {
    let document = parse(&format!("{BOM}x\r\ny"));
    assert_eq!(document.text(), "x\ny");
    assert!(document.has_bom());
}

#[test]
fn a_rewrite_too_large_to_align_pairs_lines_by_position_and_gives_the_rest_the_predominant_ending()
{
    // Too large to align line by line within the work budget, and longer than
    // before: the last lines pair with the old last lines, and the 500 lines
    // that have no old counterpart are written with the predominant ending.
    let content = mixed_file(12_001);
    let mut document = parse(&content);
    let rewritten: String = (0..12_501)
        .map(|index| format!("other {index}\n"))
        .collect();
    document.set_text(rewritten);

    let encoded = document.encode();
    assert_eq!(encoded.lines().count(), 12_501);
    let endings: Vec<&str> = encoded.split_inclusive('\n').collect();
    assert!(
        endings[..500].iter().all(|line| line.ends_with("\r\n")),
        "lines without a counterpart take the predominant ending, CRLF"
    );
    assert!(
        endings[500..]
            .iter()
            .zip(content.split_inclusive('\n'))
            .all(|(new, old)| new.ends_with("\r\n") == old.ends_with("\r\n")),
        "the others keep the ending of the line at their position"
    );
}

#[test]
fn text_typed_while_a_save_is_in_flight_stays_an_unsaved_edit() {
    let mut document = parse("a\r\nb\r\n");
    document.text_mut().push('c');
    let prepared = document.prepare_save();
    assert_eq!(prepared.bytes, b"a\r\nb\r\nc");

    // The user keeps typing while the bytes are written.
    document.text_mut().push('d');
    document.apply_saved(prepared);

    assert!(document.is_modified(), "the later keystroke is not saved");
    assert_eq!(document.text(), "a\nb\ncd");
    assert_eq!(document.encode(), "a\r\nb\r\ncd");
}

/// A file whose line `index` ends with LF for every third line and CRLF for
/// the rest.
fn mixed_file(lines: usize) -> String {
    let mut content = String::new();
    for index in 0..lines {
        content.push_str(&format!("line {index}"));
        content.push_str(if index % 3 == 0 { "\n" } else { "\r\n" });
    }
    content
}

#[test]
fn editing_the_first_and_last_lines_of_a_large_mixed_file_keeps_every_other_ending() {
    let content = mixed_file(10_000);
    let mut document = parse(&content);
    let edited =
        document
            .text()
            .replacen("line 0\n", "first\n", 1)
            .replacen("line 9999\n", "last\n", 1);
    document.set_text(edited);

    let expected = content
        .replacen("line 0\n", "first\n", 1)
        .replacen("line 9999\n", "last\n", 1);
    assert_eq!(document.encode(), expected);
}

#[test]
fn a_scattered_edit_of_a_large_mixed_file_changes_only_the_edited_lines() {
    let content = mixed_file(30_000);
    let mut document = parse(&content);
    let edited: Vec<String> = document
        .text()
        .split('\n')
        .enumerate()
        .map(|(index, line)| {
            if index % 1000 == 7 {
                format!("{line} edited")
            } else {
                line.to_owned()
            }
        })
        .collect();
    document.set_text(edited.join("\n"));

    let expected: String = content
        .split_inclusive('\n')
        .enumerate()
        .map(|(index, line)| {
            if index % 1000 == 7 {
                let (body, ending) = line.split_at(line.trim_end_matches(['\r', '\n']).len());
                format!("{body} edited{ending}")
            } else {
                line.to_owned()
            }
        })
        .collect();
    assert_eq!(document.encode(), expected);
}

#[test]
fn a_two_mib_mixed_file_edited_throughout_changes_only_the_edited_lines() {
    // Too many edits for the line alignment to finish within its work budget:
    // the lines it cannot align are still paired by position, so an untouched
    // line keeps its ending.
    let lines = 60_000;
    let mut content = String::new();
    for index in 0..lines {
        content.push_str(&format!("line {index:06} {}", "x".repeat(20)));
        content.push_str(if index % 3 == 0 { "\n" } else { "\r\n" });
    }
    assert!(content.len() > 1_900_000 && content.len() < 2 * 1024 * 1024);
    let mut document = parse(&content);
    let edited: Vec<String> = document
        .text()
        .split('\n')
        .enumerate()
        .map(|(index, line)| {
            if index % 10 == 0 && !line.is_empty() {
                format!("{line} edited")
            } else {
                line.to_owned()
            }
        })
        .collect();
    document.set_text(edited.join("\n"));

    let expected: String = content
        .split_inclusive('\n')
        .enumerate()
        .map(|(index, line)| {
            if index % 10 == 0 {
                let (body, ending) = line.split_at(line.trim_end_matches(['\r', '\n']).len());
                format!("{body} edited{ending}")
            } else {
                line.to_owned()
            }
        })
        .collect();
    assert!(document.encode() == expected, "an untouched ending changed");
}

#[test]
fn rewriting_every_line_of_a_small_file_keeps_each_lines_own_ending() {
    let mut document = parse(&mixed_file(300));
    let rewritten: String = (0..300).map(|index| format!("other {index}\n")).collect();
    document.set_text(rewritten);

    assert_eq!(
        document.encode(),
        mixed_file(300).replace("line ", "other "),
        "an edited line keeps the ending it had"
    );
}
