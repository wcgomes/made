//! `made-antigravity-status`: the antigravity-made plugin's session-event hook.
//!
//! Reads one JSON object from standard input within ~2 seconds, extracts only
//! bounded metadata (never prompt/transcript/tool content), appends one JSONL
//! line under advisory lock with 1 MiB rotation to `<data_dir>/antigravity/status.jsonl`,
//! prints nothing to stdout/stderr, and always exits 0.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use made_antigravity_hook::{
    build_record, log_path_from, read_event_with, status_of, Chunk, HookInput, MAX_LOG_BYTES,
    MAX_PIDS, READ_DEADLINE,
};
use made_hook_common::{run_silently, spawn_stdin_reader};

/// Advisory lock wait budget matching `made_platform::append_private_log_rotated`.
const LOCK_WAIT: Duration = Duration::from_secs(1);

fn main() {
    run_silently(run);
}

fn run() {
    let Some(path) = default_log_path() else {
        return;
    };
    let receiver = spawn_stdin_reader();
    let event = read_event_with(
        |wait| match receiver.recv_timeout(wait) {
            Ok(chunk) => chunk,
            Err(mpsc::RecvTimeoutError::Timeout) => Chunk::Idle,
            Err(mpsc::RecvTimeoutError::Disconnected) => Chunk::Eof,
        },
        READ_DEADLINE,
    );
    let Some(event) = event else { return };
    let input = HookInput::from_event(&event);
    drop(event);
    let Some(status) = status_of(&input.event) else {
        return;
    };
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    let Some(line) = build_record(&input, status, &pid_chain(), seconds) else {
        return;
    };
    append_rotated(&path, line.as_bytes(), MAX_LOG_BYTES);
}

fn default_log_path() -> Option<PathBuf> {
    let home = std::env::home_dir();
    let xdg = std::env::var_os("XDG_DATA_HOME");
    let appdata = std::env::var_os("APPDATA");
    log_path_from(home.as_deref(), xdg.as_deref(), appdata.as_deref())
}

/// Append one record under `<log>.lock`, rotating the active log over `<log>.1`
/// when appending would exceed `max_bytes`.
pub(crate) fn append_rotated(path: &Path, line: &[u8], max_bytes: u64) {
    let Some(parent) = path.parent() else { return };
    if !ensure_private_dir(parent) {
        return;
    }
    let lock_path = path.with_extension("jsonl.lock");
    let Some(lock_file) = open_lock_file(&lock_path) else {
        return;
    };
    let started = Instant::now();
    loop {
        match lock_file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return,
        }
    }
    let existing_len = match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_file() {
                return;
            }
            meta.len()
        }
        Err(_) => 0,
    };
    if existing_len > 0 && existing_len.saturating_add(line.len() as u64) > max_bytes {
        let rotated = path.with_extension("jsonl.1");
        if std::fs::symlink_metadata(&rotated).is_ok_and(|m| !m.is_file()) {
            return;
        }
        if std::fs::rename(path, &rotated).is_err() {
            return;
        }
    }
    let Some(mut file) = open_append_private(path) else {
        return;
    };
    let _ = file.write_all(line);
}

#[cfg(unix)]
fn ensure_private_dir(directory: &Path) -> bool {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    if let Ok(meta) = std::fs::symlink_metadata(directory) {
        return meta.is_dir()
            && meta.uid() == effective_uid()
            && meta.permissions().mode() & 0o777 == 0o700;
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
        .is_ok()
        && std::fs::symlink_metadata(directory).is_ok_and(|meta| {
            meta.is_dir()
                && meta.uid() == effective_uid()
                && meta.permissions().mode() & 0o777 == 0o700
        })
}

#[cfg(unix)]
fn open_lock_file(path: &Path) -> Option<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    (meta.is_file() && meta.uid() == effective_uid() && meta.permissions().mode() & 0o777 == 0o600)
        .then_some(file)
}

#[cfg(unix)]
fn open_append_private(path: &Path) -> Option<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    (meta.is_file() && meta.uid() == effective_uid() && meta.permissions().mode() & 0o777 == 0o600)
        .then_some(file)
}

#[cfg(unix)]
fn effective_uid() -> u32 {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn ensure_private_dir(directory: &Path) -> bool {
    if let Ok(meta) = std::fs::symlink_metadata(directory) {
        return meta.is_dir();
    }
    std::fs::create_dir_all(directory).is_ok()
        && std::fs::symlink_metadata(directory).is_ok_and(|m| m.is_dir())
}

#[cfg(not(unix))]
fn open_lock_file(path: &Path) -> Option<File> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_file()) {
        return None;
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .ok()
}

#[cfg(not(unix))]
fn open_append_private(path: &Path) -> Option<File> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_file()) {
        return None;
    }
    OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(path)
        .ok()
}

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
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(target_os = "macos")]
fn parent_of(pid: u32) -> Option<u32> {
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is zeroed POD and `proc_pidinfo` writes at most `size` bytes.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_moves_active_log_to_dot_1_at_threshold() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("antigravity").join("status.jsonl");
        append_rotated(&log, b"{\"n\":1}\n", 16);
        append_rotated(&log, b"{\"n\":2}\n", 16);
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "{\"n\":1}\n{\"n\":2}\n"
        );
        append_rotated(&log, b"{\"n\":3}\n", 16);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "{\"n\":3}\n");
        let rotated = dir.path().join("antigravity").join("status.jsonl.1");
        assert_eq!(
            std::fs::read_to_string(&rotated).unwrap(),
            "{\"n\":1}\n{\"n\":2}\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_target_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let agy_dir = dir.path().join("antigravity");
        std::fs::create_dir(&agy_dir).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&agy_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let victim = dir.path().join("victim.jsonl");
        std::fs::write(&victim, b"keep").unwrap();
        let log = agy_dir.join("status.jsonl");
        std::os::unix::fs::symlink(&victim, &log).unwrap();
        append_rotated(&log, b"{\"n\":1}\n", 1024);
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
    }
}
