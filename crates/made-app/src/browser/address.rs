//! What the user types in the address field, and the pages that the tab opens
//! for them.

use std::fmt::Write as _;
use std::net::Ipv4Addr;
use std::path::Path;

use made_platform::PlatformFamily;
use made_remote::protocol::RemotePath;

/// The address to open for what the user typed, or `None` when it is not a web
/// address. Nothing is ever sent to a search engine.
pub fn normalize_address(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.starts_with('-') || text.contains(char::is_whitespace) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(text.to_owned());
    }
    if text.contains("://") {
        return None;
    }
    let authority = lower.split(['/', '?', '#']).next()?;
    let (host, port) = match authority.rsplit_once(':') {
        // The colons inside `[::1]` are not a port's.
        Some(_) if authority.ends_with(']') => (authority, None),
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    // `mailto:x`, `javascript:x`: a scheme, not a host and its port.
    if host.is_empty() || port.is_some_and(|port| port.parse::<u16>().is_err()) {
        return None;
    }
    let local = host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<Ipv4Addr>().is_ok()
        || host.starts_with('[');
    if local || port.is_some() {
        Some(format!("http://{text}"))
    } else {
        host.contains('.').then(|| format!("https://{text}"))
    }
}

/// The address of `path`, a file that the browser shows, which must be a regular file inside
/// `folder` once links are followed. The user opens one from the conversation;
/// the address field takes none.
pub(super) fn page_address(path: &Path, folder: &Path) -> Result<String, &'static str> {
    const UNREADABLE: &str = "The page is missing or cannot be read";
    let path = path.canonicalize().map_err(|_| UNREADABLE)?;
    let folder = folder.canonicalize().map_err(|_| UNREADABLE)?;
    if !path.starts_with(&folder) {
        return Err("The page is outside the agent's folder");
    }
    if page_kind(&path).is_none() {
        return Err("The browser does not show files of this kind");
    }
    // Opening it tells more than its metadata, and never waits for a pipe.
    made_platform::open_regular_nonblocking(&path).map_err(|_| UNREADABLE)?;
    file_address(&path).ok_or("The page has no address for a browser")
}

/// What the browser shows of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageKind {
    Page,
    Video,
    Sound,
    Pdf,
}

/// The kind of a file that the browser shows, by its name.
pub(crate) fn page_kind(path: &Path) -> Option<PageKind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "html" | "htm" => PageKind::Page,
        "mp4" | "m4v" | "webm" | "mov" | "ogv" => PageKind::Video,
        "mp3" | "wav" | "m4a" | "aac" | "ogg" | "oga" | "opus" | "flac" => PageKind::Sound,
        "pdf" => PageKind::Pdf,
        _ => return None,
    })
}

/// `path`, which is absolute, as a `file` address.
fn file_address(path: &Path) -> Option<String> {
    let bytes = path.as_os_str().as_encoded_bytes();
    let windows = PlatformFamily::current() == PlatformFamily::Windows;
    let (address, rest) = if windows {
        let bytes = bytes.strip_prefix(br"\\?\").unwrap_or(bytes);
        let [drive, b':', rest @ ..] = bytes else {
            return None;
        };
        let drive = char::from(*drive);
        if !drive.is_ascii_alphabetic() {
            return None;
        }
        (format!("file:///{drive}:"), rest)
    } else {
        ("file://".to_owned(), bytes)
    };
    Some(with_path(address, rest, windows))
}

/// The address of `path`, a file of a server that was found there in the folder of its
/// agent.
pub(super) fn server_page_address(path: &RemotePath) -> String {
    with_path("file://".to_owned(), path.as_bytes(), false)
}

fn with_path(mut address: String, path: &[u8], windows: bool) -> String {
    for byte in path {
        match byte {
            b'\\' if windows => address.push('/'),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                address.push(char::from(*byte));
            }
            _ => {
                let _ = write!(address, "%{byte:02X}");
            }
        }
    }
    address
}

/// What to open again for a page at `address`, with another Chrome.
pub(super) fn opened_again(address: &str) -> Option<String> {
    if address.starts_with("file:///") {
        return Some(address.to_owned());
    }
    normalize_address(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_of_a_server_has_an_address() {
        let path = RemotePath::new("/home/me/a page\\é.html").unwrap();
        let address = server_page_address(&path);
        assert_eq!(address, "file:///home/me/a%20page%5C%C3%A9.html");
    }

    #[test]
    fn only_a_page_inside_the_folder_has_an_address() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("work");
        std::fs::create_dir(&folder).unwrap();
        for file in ["work/a report#1?.html", "work/notes.txt", "secret.html"] {
            // Windows has no such name.
            let file = if cfg!(windows) {
                file.replace('?', "")
            } else {
                file.to_owned()
            };
            std::fs::write(temp.path().join(file), "x").unwrap();
        }
        let name = if cfg!(windows) {
            "a report#1.html"
        } else {
            "a report#1?.html"
        };
        let address = page_address(&folder.join(name), &folder).unwrap();
        assert!(address.starts_with("file:///"), "{address}");
        assert!(address.contains("/work/a%20report%231"), "{address}");
        assert!(!address.contains(['?', '#', '\\', ' ']), "{address}");
        // Neither the field nor a page of the web leads there.
        assert_eq!(normalize_address(&address), None);
        assert_eq!(opened_again(&address), Some(address));
        for (path, why) in [
            ("gone.html", "missing"),
            ("notes.txt", "files of this kind"),
            ("../secret.html", "outside"),
        ] {
            let refused = page_address(&folder.join(path), &folder).unwrap_err();
            assert!(refused.contains(why), "{path}: {refused}");
        }
        std::fs::create_dir(folder.join("folder.html")).unwrap();
        assert!(page_address(&folder.join("folder.html"), &folder).is_err());
        #[cfg(unix)]
        {
            let link = folder.join("link.html");
            std::os::unix::fs::symlink(temp.path().join("secret.html"), &link).unwrap();
            let refused = page_address(&link, &folder).unwrap_err();
            assert!(refused.contains("outside"), "{refused}");
        }
    }
}
