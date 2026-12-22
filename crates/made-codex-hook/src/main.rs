//! Write one Codex lifecycle record to the Made tab's private spool.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use made_codex_hook::{read_record_with, MAX_PIDS, MAX_RECORD, MAX_SPOOL, SPOOL_ENV};
use made_hook_common::{run_silently, spawn_stdin_reader, Chunk, READ_DEADLINE};

fn main() {
    run_silently(run);
}

fn run() {
    let Some(path) = std::env::var_os(SPOOL_ENV).map(PathBuf::from) else {
        return;
    };
    let Some(mut spool) = open_spool(&path) else {
        return;
    };
    let receiver = spawn_stdin_reader();
    let Some(record) = read_record_with(
        |wait| match receiver.recv_timeout(wait) {
            Ok(chunk) => chunk,
            Err(mpsc::RecvTimeoutError::Timeout) => Chunk::Idle,
            Err(mpsc::RecvTimeoutError::Disconnected) => Chunk::Eof,
        },
        READ_DEADLINE,
        pid_chain(),
    ) else {
        return;
    };
    let Ok(mut line) = serde_json::to_vec(&record) else {
        return;
    };
    line.push(b'\n');
    if line.len() > MAX_RECORD {
        return;
    }

    let wait_started = Instant::now();
    loop {
        match spool.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock)
                if wait_started.elapsed() < Duration::from_millis(300) =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return,
        }
    }
    if spool
        .metadata()
        .is_ok_and(|metadata| metadata.len().saturating_add(line.len() as u64) <= MAX_SPOOL)
    {
        let _ = spool.write_all(&line);
    }
}

fn open_spool(path: &Path) -> Option<File> {
    let directory = path.parent()?;
    if !path.is_absolute()
        || path.file_name()? != "status.jsonl"
        || directory
            .file_name()?
            .to_str()?
            .strip_prefix("codex-")?
            .is_empty()
        || !private_directory(directory)
        || !std::fs::symlink_metadata(directory.join("owner.lock")).is_ok_and(|meta| meta.is_file())
    {
        return None;
    }
    open_private_file(path)
}

#[cfg(unix)]
fn private_directory(directory: &Path) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    std::fs::symlink_metadata(directory).is_ok_and(|metadata| {
        metadata.is_dir()
            && metadata.uid() == effective_uid()
            && metadata.permissions().mode() & 0o777 == 0o700
    })
}

#[cfg(unix)]
fn open_private_file(path: &Path) -> Option<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    let file = OpenOptions::new()
        .append(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    (metadata.is_file()
        && metadata.nlink() == 1
        && metadata.uid() == effective_uid()
        && metadata.permissions().mode() & 0o777 == 0o600)
        .then_some(file)
}

#[cfg(unix)]
fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no parameters and has no error return.
    unsafe { libc::geteuid() }
}

#[cfg(windows)]
fn private_directory(directory: &Path) -> bool {
    std::fs::symlink_metadata(directory).is_ok_and(|meta| meta.is_dir() && !is_reparse_point(&meta))
}

#[cfg(windows)]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(windows)]
fn open_private_file(path: &Path) -> Option<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    // The read handle lets Windows take a byte-range lock on append-only files.
    let file = OpenOptions::new()
        .read(true)
        .append(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    (metadata.is_file() && !is_reparse_point(&metadata)).then_some(file)
}

/// The ancestor pids, nearest first: this process's parent, then its parent,
/// and so on, at most [`MAX_PIDS`] and never repeating a pid.
#[cfg(unix)]
fn pid_chain() -> Vec<u32> {
    let mut chain = Vec::new();
    let mut pid = std::os::unix::process::parent_id();
    while pid > 0 && chain.len() < MAX_PIDS && !chain.contains(&pid) {
        chain.push(pid);
        match parent_of(pid) {
            Some(parent) => pid = parent,
            None => break,
        }
    }
    chain
}

#[cfg(target_os = "linux")]
fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is parenthesised and may hold spaces and parentheses,
    // so the fields start after the last `)`: state, then the parent pid.
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(target_os = "macos")]
fn parent_of(pid: u32) -> Option<u32> {
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is a zeroed POD struct of exactly `size` bytes and
    // `proc_pidinfo` writes at most `size` bytes into it.
    let (written, info) = unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let written = libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            std::ptr::addr_of_mut!(info).cast::<libc::c_void>(),
            size,
        );
        (written, info)
    };
    (written == size).then_some(info.pbi_ppid)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn parent_of(_pid: u32) -> Option<u32> {
    None
}

/// The ancestor pids from one process snapshot, nearest first.
#[cfg(windows)]
fn pid_chain() -> Vec<u32> {
    let Some((own, parents)) = made_hook_common::process_parents() else {
        return Vec::new();
    };
    let mut chain = Vec::new();
    let mut pid = parents.get(&own).copied().unwrap_or(0);
    while pid > 0 && chain.len() < MAX_PIDS && !chain.contains(&pid) {
        chain.push(pid);
        match parents.get(&pid) {
            Some(parent) => pid = *parent,
            None => break,
        }
    }
    chain
}
