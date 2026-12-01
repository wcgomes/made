//! Opening a file that may have been swapped for a pipe or device never waits
//! for a writer: the open itself refuses what is not a regular file.

use std::fs;
#[cfg(unix)]
use std::time::{Duration, Instant};

use made_platform::open_regular_nonblocking;

#[test]
fn a_regular_file_opens_and_reads_normally() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("plain.txt");
    fs::write(&path, b"hello").unwrap();
    let mut file = open_regular_nonblocking(&path).unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut file, &mut text).unwrap();
    assert_eq!(text, "hello");
}

#[test]
fn a_directory_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    assert!(open_regular_nonblocking(temp.path()).is_err());
}

#[cfg(unix)]
#[test]
fn a_pipe_with_no_writer_is_refused_at_once_instead_of_blocking_the_open() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("swapped-in.fifo");
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: `name` is a valid NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);

    let began = Instant::now();
    let opened = open_regular_nonblocking(&path);
    assert!(opened.is_err(), "a pipe is not a regular file");
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "the open waited {:?} for a writer",
        began.elapsed()
    );
}

#[test]
fn a_regular_file_opens_for_writing_without_being_truncated() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("keep.txt");
    fs::write(&path, b"keep me").unwrap();
    let file = made_platform::open_writable_regular_nonblocking(&path).unwrap();
    drop(file);
    assert_eq!(fs::read(&path).unwrap(), b"keep me");
}

#[test]
fn a_missing_file_is_not_created_by_a_writability_open() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("absent.txt");
    assert!(made_platform::open_writable_regular_nonblocking(&path).is_err());
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn a_pipe_is_refused_for_writing_at_once_with_or_without_a_reader() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("swapped-in.fifo");
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: `name` is a valid NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);

    let began = Instant::now();
    assert!(made_platform::open_writable_regular_nonblocking(&path).is_err());
    // A reader that holds the other end must not make the pipe look writable.
    let reader = open_regular_nonblocking_pipe_reader(&path);
    assert!(made_platform::open_writable_regular_nonblocking(&path).is_err());
    drop(reader);
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "the open waited {:?}",
        began.elapsed()
    );
}

#[cfg(unix)]
fn open_regular_nonblocking_pipe_reader(path: &std::path::Path) -> fs::File {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .unwrap()
}
