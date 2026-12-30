//! Link and image source classification, GitHub heading slugs, and relative
//! path resolution through the path guard.
//!
//! [`classify`] is pure: it looks only at the written target, never at the
//! filesystem, so it also serves SSH workspaces, where the owning root lives on
//! the server. [`resolve_file`] is the local half: it joins a relative target
//! to its base and runs the result through the owning root's [`PathGuard`], so
//! a `..` climb, a symlink escape or a missing file is refused there and not
//! trusted from the document.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::paths::{PathError, PathGuard};

/// A link or image source as written, with its classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkTarget {
    /// The target exactly as written in the document, for the tooltip. Callers
    /// must sanitize it before showing it.
    pub raw: String,
    /// What kind of target it is.
    pub kind: TargetKind,
}

/// The kind of a link or image source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetKind {
    /// An absolute `http` or `https` URL, with tabs and newlines removed.
    /// Opened only through the URL confirmation card.
    Web {
        /// The cleaned URL.
        url: String,
    },
    /// A path relative to the document, or to the root when written with a
    /// leading slash. Resolution is left to [`resolve_file`] or, for SSH, the
    /// server.
    File(FileRef),
    /// A fragment in the same document (`#install`), percent-decoded.
    Fragment(String),
    /// A `data:` URI.
    Data {
        /// `true` when its media type is `image/*`.
        image: bool,
    },
    /// Any other scheme (`file:`, `javascript:`, `mailto:`, a drive letter) or
    /// a scheme-relative `//host` target. A scheme-relative target has an empty
    /// `scheme`.
    Other {
        /// Lowercase scheme, empty for `//host`.
        scheme: String,
    },
    /// An empty target.
    Empty,
    /// A target that cannot be a path: invalid percent-encoding, or a NUL or
    /// other control character.
    Invalid,
}

/// Where a relative path starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathBase {
    /// The folder of the document (`guide.md`, `../README.md`).
    Document,
    /// The owning root (`/docs/guide.md`).
    Root,
}

/// A normalized relative file target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRef {
    /// Where `up` and `path` start.
    pub base: PathBase,
    /// How many folders to climb from the base before `path`. A root-relative
    /// target with `up > 0` is outside the root by construction; for a
    /// document-relative one it depends on the document's depth, see
    /// [`FileRef::escapes_root`].
    pub up: usize,
    /// Percent-decoded, `/`-separated path below the climbed base, without
    /// `.` and `..` segments. Empty for the base itself.
    pub path: String,
    /// `true` when the target was written as a folder (trailing slash, `.` or
    /// `..`).
    pub directory_hint: bool,
    /// Percent-decoded fragment, if any.
    pub fragment: Option<String>,
}

impl FileRef {
    /// Returns `true` when the target leaves the owning root by its written
    /// form alone, for a document `document_depth` folders below the root.
    ///
    /// This is a lexical pre-check; [`resolve_file`] still checks symlinks.
    #[must_use]
    pub fn escapes_root(&self, document_depth: usize) -> bool {
        match self.base {
            PathBase::Root => self.up > 0,
            PathBase::Document => self.up > document_depth,
        }
    }
}

/// Classifies a link target or image source.
///
/// The target is cleaned like a browser would: ASCII tabs and newlines are
/// removed and surrounding spaces and control characters are trimmed, so
/// `java\tscript:` is still seen as `javascript:`.
#[must_use]
pub fn classify(raw: &str) -> LinkTarget {
    LinkTarget {
        raw: raw.to_owned(),
        kind: classify_kind(raw),
    }
}

/// `raw` without the tabs, newlines and surrounding space that a browser drops.
fn cleaned(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    cleaned.trim_matches(|c: char| c <= ' ').to_owned()
}

/// A relative target as bytes, for a machine whose names are bytes: a
/// backslash is an ordinary one, and nothing has to be UTF-8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ByteTarget {
    /// The percent-decoded path as written, without query and fragment.
    pub path: Vec<u8>,
    /// Percent-decoded fragment, if any.
    pub fragment: Option<String>,
}

/// The relative target of a link, or `None` for any that [`classify`] does not
/// take for a path, and for one with control characters.
#[must_use]
pub fn byte_target(raw: &str) -> Option<ByteTarget> {
    if !matches!(
        classify_kind(raw),
        TargetKind::File(_) | TargetKind::Invalid
    ) {
        return None;
    }
    let cleaned = cleaned(raw);
    let (before_fragment, fragment) = match cleaned.split_once('#') {
        Some((before, fragment)) => (before, Some(percent_decode_lossy(fragment))),
        None => (cleaned.as_str(), None),
    };
    let path = before_fragment
        .split_once('?')
        .map_or(before_fragment, |(path, _query)| path);
    let path = percent_decode_bytes(path);
    let control = match std::str::from_utf8(&path) {
        Ok(text) => text.chars().any(char::is_control),
        Err(_) => path.iter().any(u8::is_ascii_control),
    };
    (!control).then_some(ByteTarget {
        path,
        fragment: fragment.filter(|f| !f.is_empty()),
    })
}

fn classify_kind(raw: &str) -> TargetKind {
    let cleaned = cleaned(raw);
    let cleaned = cleaned.as_str();
    if cleaned.is_empty() {
        return TargetKind::Empty;
    }
    if cleaned.starts_with("//") || cleaned.starts_with("\\\\") {
        return TargetKind::Other {
            scheme: String::new(),
        };
    }
    if let Some(fragment) = cleaned.strip_prefix('#') {
        return TargetKind::Fragment(percent_decode_lossy(fragment));
    }
    if let Some(scheme) = scheme_of(cleaned) {
        return match scheme.as_str() {
            "http" | "https" => TargetKind::Web {
                url: cleaned.to_owned(),
            },
            "data" => TargetKind::Data {
                image: data_is_image(&cleaned[5..]),
            },
            _ => TargetKind::Other { scheme },
        };
    }
    classify_path(cleaned)
}

/// A path that begins with a drive letter, such as `C:/work/a.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrivePath {
    /// Percent-decoded, without query and fragment.
    pub path: String,
    /// Percent-decoded fragment, if any.
    pub fragment: Option<String>,
}

/// The absolute path that `raw` names on a machine with drive letters. For
/// [`classify`] it is a scheme, as no document may lead out of its root: this
/// is for an owner whose texts may.
#[must_use]
pub fn drive_path(raw: &str) -> Option<DrivePath> {
    let cleaned = cleaned(raw);
    let bytes = cleaned.as_bytes();
    if !bytes.first()?.is_ascii_alphabetic()
        || bytes.get(1) != Some(&b':')
        || !matches!(bytes.get(2), Some(b'/' | b'\\'))
    {
        return None;
    }
    let (path, fragment) = match cleaned.split_once('#') {
        Some((path, fragment)) => (path, Some(percent_decode_lossy(fragment))),
        None => (cleaned.as_str(), None),
    };
    let path = path.split_once('?').map_or(path, |(path, _query)| path);
    let path = percent_decode(path).filter(|path| !path.chars().any(char::is_control))?;
    Some(DrivePath {
        path,
        fragment: fragment.filter(|fragment| !fragment.is_empty()),
    })
}

/// Returns the lowercase scheme when `target` starts with one. A single
/// letter is a drive letter and counts as a scheme, so `C:\x` is refused.
fn scheme_of(target: &str) -> Option<String> {
    let end = target.find([':', '/', '\\', '?', '#'])?;
    if target.as_bytes()[end] != b':' {
        return None;
    }
    let scheme = &target[..end];
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic()
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

fn data_is_image(after_scheme: &str) -> bool {
    let media_type = after_scheme
        .split([';', ','])
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    media_type.starts_with("image/")
}

fn classify_path(target: &str) -> TargetKind {
    let (before_fragment, fragment) = match target.split_once('#') {
        Some((before, fragment)) => (before, Some(percent_decode_lossy(fragment))),
        None => (target, None),
    };
    let path_part = before_fragment
        .split_once('?')
        .map_or(before_fragment, |(path, _query)| path);
    let base = if path_part.starts_with(['/', '\\']) {
        PathBase::Root
    } else {
        PathBase::Document
    };
    let Some(decoded) = percent_decode(path_part) else {
        return TargetKind::Invalid;
    };
    if decoded.chars().any(char::is_control) {
        return TargetKind::Invalid;
    }
    let mut segments: Vec<&str> = Vec::new();
    let mut up = 0usize;
    let mut last = "";
    for segment in decoded.split(['/', '\\']) {
        last = segment;
        match segment {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    up += 1;
                }
            }
            name => segments.push(name),
        }
    }
    TargetKind::File(FileRef {
        base,
        up,
        path: segments.join("/"),
        directory_hint: matches!(last, "" | "." | "..") && !decoded.is_empty(),
        fragment: fragment.filter(|f| !f.is_empty()),
    })
}

/// Decodes `%XX` escapes. `None` when the result is not UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    String::from_utf8(percent_decode_bytes(text)).ok()
}

fn percent_decode_lossy(text: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(text)).into_owned()
}

fn percent_decode_bytes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                out.push((high << 4) | low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    out
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Outcome of resolving a [`FileRef`] under a path guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// A regular file inside the root; open it, then scroll to the fragment.
    File(PathBuf),
    /// A folder inside the root; select and reveal it in the explorer.
    Folder(PathBuf),
    /// The target resolves outside the owning root, including by a `..` climb
    /// or a symlink. Refuse with a notice.
    OutsideRoot,
    /// Nothing is there. Refuse with a notice.
    Missing,
    /// The target or a parent could not be read. Refuse with a notice.
    Unreadable,
}

/// Resolves a relative target of `document` under the owning root's `guard`.
///
/// `document` is the open document's absolute path. A target is relative to the
/// document's own folder, and the folder is canonicalized first, so a document
/// reached through a symlinked folder still resolves its neighbors. The joined
/// path must be lexically inside the root *before* it is looked up, so a target
/// outside the root is refused as such whether or not it exists, and
/// [`PathGuard::resolve_existing`] then rejects symlink escapes.
#[must_use]
pub fn resolve_file(guard: &PathGuard, document: &Path, target: &FileRef) -> Resolution {
    let candidate = match named_path(guard, document, target) {
        Ok(candidate) => candidate,
        Err(resolution) => return resolution,
    };
    if !guard.contains_read(&candidate) {
        return Resolution::OutsideRoot;
    }
    match guard.resolve_read_existing(&candidate) {
        Ok(target) => match fs::metadata(&target.path) {
            Ok(metadata) if metadata.is_dir() => Resolution::Folder(target.path),
            Ok(_) => Resolution::File(target.path),
            Err(_) => Resolution::Unreadable,
        },
        Err(error) => map_error(&error),
    }
}

/// The canonical path of the regular file that a target answered with
/// [`Resolution::OutsideRoot`] names, for the question whether to open it.
/// Nothing of the file is read.
#[must_use]
pub fn outside_file(guard: &PathGuard, document: &Path, target: &FileRef) -> Option<PathBuf> {
    let candidate = named_path(guard, document, target).ok()?;
    let canonical = fs::canonicalize(candidate).ok()?;
    fs::metadata(&canonical)
        .ok()?
        .is_file()
        .then_some(canonical)
}

/// Where a relative target of `document` points, before it is looked up.
fn named_path(guard: &PathGuard, document: &Path, target: &FileRef) -> Result<PathBuf, Resolution> {
    let mut candidate = match target.base {
        PathBase::Root => guard.root().to_path_buf(),
        PathBase::Document => {
            let document = if document.is_absolute() {
                document.to_path_buf()
            } else {
                guard.root().join(document)
            };
            let Some(folder) = document.parent() else {
                return Err(Resolution::OutsideRoot);
            };
            match guard.resolve_read_existing(folder) {
                Ok(folder) => folder.path,
                Err(error) => return Err(map_error(&error)),
            }
        }
    };
    for _ in 0..target.up {
        if !candidate.pop() {
            return Err(Resolution::OutsideRoot);
        }
    }
    for segment in target.path.split('/').filter(|s| !s.is_empty()) {
        candidate.push(segment);
    }
    Ok(candidate)
}

fn map_error(error: &PathError) -> Resolution {
    match error {
        PathError::OutsideRoot { .. } => Resolution::OutsideRoot,
        PathError::NotFound { .. } => Resolution::Missing,
        PathError::Unreadable { .. } | PathError::InvalidRoot { .. } => Resolution::Unreadable,
    }
}

/// Produces GitHub heading anchors: lowercase, punctuation dropped, spaces to
/// hyphens, and `-1`, `-2` appended to repeats, in document order.
#[derive(Debug, Default)]
pub struct Slugger {
    next_suffix: HashMap<String, usize>,
    used: HashSet<String>,
}

impl Slugger {
    /// Creates a slugger with no headings seen.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the unique anchor for the next heading with text `text`.
    pub fn slug(&mut self, text: &str) -> String {
        self.unique(slug(text))
    }

    /// Returns the unique anchor for the next heading, whose slug is `base`.
    pub(super) fn unique(&mut self, base: String) -> String {
        let mut candidate = base.clone();
        if self.used.contains(&candidate) {
            let counter = self.next_suffix.entry(base.clone()).or_insert(0);
            loop {
                *counter += 1;
                candidate = format!("{base}-{counter}");
                if !self.used.contains(&candidate) {
                    break;
                }
            }
        }
        self.used.insert(candidate.clone());
        candidate
    }
}

/// Returns the GitHub slug of one heading, without duplicate handling.
#[must_use]
pub fn slug(text: &str) -> String {
    text.chars()
        .filter(|c| keeps_in_slug(*c))
        .flat_map(char::to_lowercase)
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// Whether GitHub keeps `c` in a slug: letters, marks and digits of any
/// script, `_`, `-` and the space (turned into `-`); punctuation, symbols,
/// emoji and format characters are dropped.
fn keeps_in_slug(c: char) -> bool {
    if matches!(c, ' ' | '-' | '_') {
        return true;
    }
    if c.is_ascii() {
        return c.is_ascii_alphanumeric();
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    !matches!(
        u32::from(c),
        0x00A1..=0x00A9
            | 0x00AB..=0x00B4
            | 0x00B6..=0x00B9
            | 0x00BB..=0x00BF
            | 0x00D7
            | 0x00F7
            | 0x2000..=0x206F
            | 0x20A0..=0x20CF
            | 0x2100..=0x214F
            | 0x2190..=0x2BFF
            | 0x2E00..=0x2E7F
            | 0x3000..=0x3004
            | 0x3008..=0x3020
            | 0x3030
            | 0xFE00..=0xFE0F
            | 0xFE10..=0xFE6F
            | 0xFEFF
            | 0xFF01..=0xFF0F
            | 0xFF1A..=0xFF20
            | 0xFF3B..=0xFF3E
            | 0xFF40
            | 0xFF5B..=0xFF65
            | 0x1F000..=0x1FAFF
            | 0xE0000..=0xE007F
    )
}
