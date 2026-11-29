//! Lossless bytes of operating-system strings, for names handed to programs
//! that read them as bytes (git's pathspec list on standard input).

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};

/// Whether names on this host are arbitrary bytes; otherwise they are text.
pub const NAMES_ARE_BYTES: bool = cfg!(unix);

/// The bytes of `value`: the exact bytes of a name on a POSIX host, UTF-8 on
/// a host whose names are not bytes. `None` when the name has no such form.
pub fn os_str_to_bytes(value: &OsStr) -> Option<Cow<'_, [u8]>> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(Cow::Borrowed(value.as_bytes()))
    }
    #[cfg(not(unix))]
    {
        value.to_str().map(|text| Cow::Borrowed(text.as_bytes()))
    }
}

/// Inverse of [`os_str_to_bytes`]. `None` when `bytes` is not a name on this
/// host.
pub fn os_string_from_bytes(bytes: &[u8]) -> Option<OsString> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(OsStr::from_bytes(bytes).to_owned())
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(bytes.to_vec()).ok().map(OsString::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_names_round_trip() {
        let name = OsString::from("a b/é.txt");
        let bytes = os_str_to_bytes(&name).unwrap();
        assert_eq!(&*bytes, "a b/é.txt".as_bytes());
        assert_eq!(os_string_from_bytes(&bytes), Some(name));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_names_round_trip_on_posix_hosts() {
        let bytes = b"bad-\xff\xfe-name";
        let name = os_string_from_bytes(bytes).unwrap();
        assert_eq!(&*os_str_to_bytes(&name).unwrap(), bytes);
    }
}
