//! Repository paths and URLs as git takes them on every platform.

use std::path::Path;

/// `path` as git takes it for a repository: a canonical Windows path has a
/// `\\?\` prefix that git reads as a host name.
pub fn git_path(path: &Path) -> String {
    let path = path.to_str().unwrap();
    path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
}

/// A `file://` URL for the repository at `path`, valid on Windows too.
pub fn file_url(path: &Path) -> String {
    let path = git_path(path).replace('\\', "/");
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}
