//! Names that mean something else on Windows than their text says.
//!
//! Win32 path resolution drops trailing dots and spaces, opens a stream of a
//! file for a name with a colon, treats a backslash as a separator and opens a
//! device for a reserved name, so a program that resolves such a name reaches
//! another file than the one listed under it. A lookup with a verbatim path
//! does not see that.

/// Whether names are resolved that way on this host.
pub const NAMES_RESOLVE_AS_ON_WINDOWS: bool = cfg!(windows);

/// Whether the single name `name` would mean something else on Windows.
pub fn means_something_else_on_windows(name: &[u8]) -> bool {
    if matches!(name.last(), Some(b'.' | b' ')) || name.iter().any(|b| matches!(b, b':' | b'\\')) {
        return true;
    }
    let stem = name.split(|byte| *byte == b'.').next().unwrap_or(name);
    let end = stem
        .iter()
        .rposition(|byte| *byte != b' ')
        .map_or(0, |last| last + 1);
    let stem = stem[..end].to_ascii_uppercase();
    if [&b"CON"[..], b"PRN", b"AUX", b"NUL", b"CONIN$", b"CONOUT$"].contains(&stem.as_slice()) {
        return true;
    }
    // `COM1` to `COM9` and `LPT1` to `LPT9`, also with a superscript digit.
    [&b"COM"[..], b"LPT"].iter().any(|device| {
        stem.strip_prefix(*device).is_some_and(|number| {
            matches!(number, [b'0'..=b'9'])
                || ["\u{b9}", "\u{b2}", "\u{b3}"]
                    .iter()
                    .any(|digit| number == digit.as_bytes())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_resolve_to_another_file_or_a_device_are_told_from_ordinary_ones() {
        for name in [
            "a.",
            "a ",
            "a. .",
            "..",
            ".",
            " ",
            "a:b",
            "a::$DATA",
            "a\\b",
            "\\",
            "NUL",
            "nul",
            "con.txt",
            "Con .txt",
            "aux.tar.gz",
            "PRN",
            "COM1",
            "com9.log",
            "LPT0",
            "lpt1",
            "COM\u{b9}",
            "lpt\u{b3}.x",
            "CONIN$",
            "conout$.txt",
        ] {
            assert!(means_something_else_on_windows(name.as_bytes()), "{name:?}");
        }
        for name in [
            "a",
            "a.b",
            ".a",
            " a",
            "a b",
            ".gitignore",
            "console",
            "nullable.rs",
            "COM",
            "COM10",
            "LPT",
            "com1a",
            "aCON",
            "con_txt",
            "caf\u{e9}",
            "*",
            "a[1]",
            "-rf",
        ] {
            assert!(
                !means_something_else_on_windows(name.as_bytes()),
                "{name:?}"
            );
        }
        assert!(!means_something_else_on_windows(b"\xff\xfe"));
    }
}
