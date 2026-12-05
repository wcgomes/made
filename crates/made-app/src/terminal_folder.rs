//! The `cd` line the Explorer's `Set as terminal folder` types at a shell
//! prompt, quoted for the shell that reads it.

use std::ffi::OsStr;
use std::path::Path;

/// How a shell reads a quoted path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellSyntax {
    /// `sh`, `bash`, `zsh` and other POSIX shells; also the guess for a
    /// server's shell, which Made does not know.
    Posix,
    /// `fish`: a backslash escapes inside single quotes.
    Fish,
    /// `pwsh` and Windows PowerShell.
    PowerShell,
    /// Windows `cmd`.
    Cmd,
}

impl ShellSyntax {
    /// The syntax of the shell `program` (a path or a bare name).
    #[must_use]
    pub fn of_program(program: &OsStr) -> Self {
        // Either separator, so a Windows path reads the same on every host.
        let file = program
            .to_str()
            .unwrap_or("")
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("");
        let name = Path::new(file)
            .file_stem()
            .and_then(OsStr::to_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        match name.as_str() {
            "fish" => Self::Fish,
            "pwsh" | "powershell" => Self::PowerShell,
            "cmd" => Self::Cmd,
            _ => Self::Posix,
        }
    }

    /// Whether Ctrl+U clears the line being typed, so a half-typed command is
    /// not run with the `cd`.
    #[must_use]
    pub const fn clears_line_with_ctrl_u(self) -> bool {
        matches!(self, Self::Posix | Self::Fish)
    }
}

/// The line that makes the shell's current directory `path`, or `None` when
/// the path cannot be typed safely: a control character would end or change
/// the line, and `cmd` cannot quote `"` or `%`.
#[must_use]
pub fn cd_line(syntax: ShellSyntax, path: &str) -> Option<String> {
    if path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    Some(match syntax {
        ShellSyntax::Posix => format!("cd '{}'", path.replace('\'', r"'\''")),
        ShellSyntax::Fish => format!("cd '{}'", path.replace('\\', r"\\").replace('\'', r"\'")),
        ShellSyntax::PowerShell => {
            // PowerShell also takes the typographic single quotes as quotes.
            let mut quoted = String::with_capacity(path.len());
            for character in path.chars() {
                if matches!(
                    character,
                    '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}'
                ) {
                    quoted.push(character);
                }
                quoted.push(character);
            }
            format!("Set-Location -LiteralPath '{quoted}'")
        }
        ShellSyntax::Cmd => {
            if path.contains(['"', '%']) {
                return None;
            }
            format!("cd /d \"{path}\"")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_is_known_by_its_program_name() {
        for (program, syntax) in [
            ("/bin/zsh", ShellSyntax::Posix),
            ("/usr/local/bin/bash", ShellSyntax::Posix),
            ("/bin/sh", ShellSyntax::Posix),
            ("/opt/homebrew/bin/fish", ShellSyntax::Fish),
            ("pwsh", ShellSyntax::PowerShell),
            (
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                ShellSyntax::PowerShell,
            ),
            (r"C:\Windows\system32\CMD.EXE", ShellSyntax::Cmd),
            ("", ShellSyntax::Posix),
        ] {
            assert_eq!(
                ShellSyntax::of_program(OsStr::new(program)),
                syntax,
                "{program}"
            );
        }
    }

    #[test]
    fn paths_are_quoted_for_each_shell() {
        let path = r"/w/it's a $dir\x";
        assert_eq!(
            cd_line(ShellSyntax::Posix, path).unwrap(),
            r"cd '/w/it'\''s a $dir\x'"
        );
        assert_eq!(
            cd_line(ShellSyntax::Fish, path).unwrap(),
            r"cd '/w/it\'s a $dir\\x'"
        );
        assert_eq!(
            cd_line(ShellSyntax::PowerShell, r"C:\it's ’q’ $x").unwrap(),
            r"Set-Location -LiteralPath 'C:\it''s ’’q’’ $x'"
        );
        assert_eq!(
            cd_line(ShellSyntax::Cmd, r"C:\a b").unwrap(),
            r#"cd /d "C:\a b""#
        );
    }

    #[test]
    fn a_path_that_cannot_be_typed_safely_gives_no_line() {
        for syntax in [
            ShellSyntax::Posix,
            ShellSyntax::Fish,
            ShellSyntax::PowerShell,
            ShellSyntax::Cmd,
        ] {
            assert_eq!(cd_line(syntax, "/w/a\nrm -rf ~"), None);
            assert_eq!(cd_line(syntax, "/w/a\u{1b}[A"), None);
            assert_eq!(cd_line(syntax, ""), None);
        }
        assert_eq!(cd_line(ShellSyntax::Cmd, r"C:\100%"), None);
    }

    #[test]
    fn only_line_editors_that_take_ctrl_u_are_sent_it() {
        assert!(ShellSyntax::Posix.clears_line_with_ctrl_u());
        assert!(ShellSyntax::Fish.clears_line_with_ctrl_u());
        assert!(!ShellSyntax::PowerShell.clears_line_with_ctrl_u());
        assert!(!ShellSyntax::Cmd.clears_line_with_ctrl_u());
    }
}
