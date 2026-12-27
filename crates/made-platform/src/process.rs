//! Parent-process lookup, and ending processes that Made did not start itself.
//!
//! These are the only supported queries. Other crates must not read `/proc`,
//! call `proc_pidinfo`, or walk the Toolhelp snapshot themselves.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

/// How long [`end_browser_processes`] waits for processes it ended to be gone.
const END_WAIT: Duration = Duration::from_millis(500);

/// Parent process id of `pid`, when the operating system can report one.
///
/// Returns `None` when the process does not exist or the query fails. The
/// value is the raw parent id, including `0` and `1`; callers decide how to
/// treat those sentinels.
pub fn process_parent(pid: u32) -> Option<u32> {
    parent_pid(pid)
}

/// Parent process id of every running process, from one enumeration.
///
/// A caller that walks several ancestries in one pass (liveness, ownership)
/// builds this once instead of asking [`process_parent`] per hop, which on
/// Windows takes a full process snapshot each time. A pid that is absent has
/// exited or could not be read. The map is a point-in-time view.
pub fn process_parent_map() -> HashMap<u32, u32> {
    parent_map()
}

/// The parent of `pid`, its parent and so on, nearest first and at most
/// `limit`. The system process that ends every ancestry is left out.
pub(crate) fn process_ancestors(pid: u32, limit: usize) -> Vec<u32> {
    let parents = process_parent_map();
    let mut ancestors = Vec::new();
    let mut child = pid;
    while let Some(&parent) = parents.get(&child) {
        if parent <= 1
            || ancestors.len() == limit
            || ancestors.contains(&parent)
            || !is_parent(parent, child)
        {
            break;
        }
        ancestors.push(parent);
        child = parent;
    }
    ancestors
}

/// End by force every process of a browser: those with `folder`, or a path
/// inside it, in their arguments, the one that `pid_file` names, and all their
/// descendants. The pid in the file counts only while that process runs the
/// executable `cli`, because the number may belong to another program by now.
/// Works on processes that are stopped or do not answer.
///
/// Returns as soon as they are gone.
///
/// # Errors
///
/// Fails with `InvalidInput` when `folder` is not an absolute path below the
/// root, and with `TimedOut` when a process is still ending after half a
/// second.
pub fn end_browser_processes(folder: &Path, pid_file: &Path, cli: &Path) -> io::Result<()> {
    if !folder.is_absolute() || folder.file_name().is_none() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut names = vec![folder.to_path_buf()];
    // A program may have resolved the links of the path it was given.
    names.extend(folder.canonicalize().ok().filter(|real| real != folder));
    let deadline = Instant::now() + END_WAIT;
    let mut ended = std::fs::read_to_string(pid_file)
        .ok()
        .and_then(|pid| pid.trim().parse().ok())
        .filter(|&pid| runs(pid, cli))
        .map(|pid| end_trees(&[pid]))
        .unwrap_or_default();
    loop {
        let named = processes_naming(&names);
        ended.retain(|&pid| is_running(pid));
        if named.is_empty() && ended.is_empty() {
            return Ok(());
        }
        ended.extend(end_trees(&named));
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Whether `pid` runs the executable at `path`.
fn runs(pid: u32, path: &Path) -> bool {
    let Some(running) = executable(pid) else {
        return false;
    };
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let path = real(path);
    if real(&running) == path {
        return true;
    }
    // Linux marks the executable of a running process that was replaced.
    let mut replaced = path.into_os_string();
    replaced.push(" (deleted)");
    cfg!(target_os = "linux") && running == Path::new(&replaced)
}

/// The other processes with one of `folders`, or a path inside it, in their
/// arguments.
fn processes_naming(folders: &[std::path::PathBuf]) -> Vec<u32> {
    let folders: Vec<_> = folders
        .iter()
        .map(|folder| folder.as_os_str().as_encoded_bytes())
        .collect();
    let own = std::process::id();
    let mut command_lines = CommandLines::new();
    process_parent_map()
        .into_keys()
        .filter(|&pid| pid > 1 && pid != own)
        .filter(|&pid| {
            command_lines
                .of(pid)
                .is_some_and(|line| folders.iter().any(|folder| names_folder(&line, folder)))
        })
        .collect()
}

/// Whether a process other than this one runs a program inside `folder`, or
/// names the folder or a path inside it in its arguments or its environment.
/// Also when the processes cannot be listed, since one may.
///
/// `folder` must have no links in its path. What the system does not tell is
/// not seen: much about the processes of other users, and on macOS the
/// environment of its own programs.
#[cfg(unix)]
pub(crate) fn is_folder_in_use(folder: &Path) -> bool {
    let own = std::process::id();
    let name = folder.as_os_str().as_encoded_bytes();
    let mut command_lines = CommandLines::new();
    let processes = process_parent_map();
    processes.is_empty()
        || processes.into_keys().filter(|&pid| pid != own).any(|pid| {
            executable(pid).is_some_and(|program| program.starts_with(folder))
                || command_lines
                    .with_environment(pid)
                    .is_some_and(|text| names_folder(&text, name))
        })
}

/// Whether a command line has the path `folder` itself or one inside it. The
/// arguments are separated by NUL on Unix and are one quoted text on Windows.
fn names_folder(command_line: &[u8], folder: &[u8]) -> bool {
    let starts = |before: Option<&u8>| {
        before.is_none_or(|byte| {
            byte.is_ascii() && !byte.is_ascii_alphanumeric() && !b"/\\._-".contains(byte)
        })
    };
    let ends = |after: Option<&u8>| {
        after.is_none_or(|byte| matches!(byte, 0 | b'/') || cfg!(windows) && b"\\\"".contains(byte))
    };
    command_line
        .windows(folder.len())
        .enumerate()
        .any(|(at, part)| {
            part == folder
                && starts(
                    at.checked_sub(1)
                        .and_then(|before| command_line.get(before)),
                )
                && ends(command_line.get(at + folder.len()))
        })
}

/// End by force the trees of `roots`, whatever group or session their processes
/// are in and also when they are stopped, and return every process in them.
/// The caller must know that the pids still name the processes it means.
///
/// Each process is stopped before its children are looked up, so none can
/// start another one unseen.
#[cfg(unix)]
pub(crate) fn end_trees(roots: &[u32]) -> Vec<u32> {
    let signal = |pid: u32, signal| {
        if let Ok(pid) = libc::pid_t::try_from(pid) {
            // SAFETY: a positive pid names one process. ESRCH means it is gone.
            unsafe {
                libc::kill(pid, signal);
            }
        }
    };
    let own = std::process::id();
    let mut tree: Vec<u32> = roots
        .iter()
        .copied()
        .filter(|&pid| pid > 1 && pid != own)
        .collect();
    let mut stopped = 0;
    while stopped < tree.len() {
        for &pid in &tree[stopped..] {
            signal(pid, libc::SIGSTOP);
        }
        stopped = tree.len();
        let parents = process_parent_map();
        let mut next = 0;
        while let Some(&parent) = tree.get(next) {
            next += 1;
            for (&child, &of) in &parents {
                if of == parent && child != own && !tree.contains(&child) {
                    tree.push(child);
                }
            }
        }
    }
    for &pid in &tree {
        signal(pid, libc::SIGKILL);
    }
    tree
}

/// End by force the trees of `roots`, whatever group or session their processes
/// are in and also when they are stopped, and return every process in them.
/// The caller must know that the pids still name the processes it means.
///
/// A process keeps its number while a handle to it is open, and its children
/// keep naming it as their parent after it ended. So each one is ended at
/// once, and its children are looked up until there is no new one.
#[cfg(windows)]
pub(crate) fn end_trees(roots: &[u32]) -> Vec<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Threading::{
        TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };
    let own = std::process::id();
    let mut tree = HashMap::new();
    let end = |pid: u32, tree: &mut HashMap<u32, _>, after: u64| {
        if pid == 0 || pid == own || tree.contains_key(&pid) {
            return false;
        }
        let access = PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION;
        let Some(process) = open_process(pid, access) else {
            return false;
        };
        // A parent's number can be older than the process that has it now.
        let Some(started) = started(&process).filter(|&started| started >= after) else {
            return false;
        };
        // SAFETY: the handle is open and allows ending the process. It fails
        // when the process has ended already.
        unsafe {
            TerminateProcess(process.as_raw_handle().cast(), 1);
        }
        tree.insert(pid, (process, started));
        true
    };
    let mut grew = false;
    for &pid in roots {
        grew |= end(pid, &mut tree, 0);
    }
    while grew {
        grew = false;
        for (child, parent) in process_parent_map() {
            if let Some(started) = tree.get(&parent).map(|(_, started)| *started) {
                grew |= end(child, &mut tree, started);
            }
        }
    }
    tree.into_keys().collect()
}

/// Whether `parent` can have started `child`.
#[cfg(unix)]
fn is_parent(_parent: u32, _child: u32) -> bool {
    true
}

/// Whether `parent` can have started `child`: the number of a parent that
/// ended may belong to a younger process.
#[cfg(windows)]
fn is_parent(parent: u32, child: u32) -> bool {
    use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
    let start = |pid| {
        open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION).and_then(|process| started(&process))
    };
    matches!((start(parent), start(child)), (Some(parent), Some(child)) if parent <= child)
}

#[cfg(windows)]
fn open_process(pid: u32, access: u32) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    // SAFETY: no pointer is passed; a null result means there is no handle.
    let handle = unsafe { windows_sys::Win32::System::Threading::OpenProcess(access, 0, pid) };
    // SAFETY: a handle that is not null is live and owned by nothing else.
    (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle.cast()) })
}

/// When the process started, in the system's own unit.
#[cfg(windows)]
fn started(process: &std::os::windows::io::OwnedHandle) -> Option<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::FILETIME;
    let empty = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut start, mut exit, mut kernel, mut user) = (empty, empty, empty, empty);
    // SAFETY: the handle is open and the four structures are writable.
    let ok = unsafe {
        windows_sys::Win32::System::Threading::GetProcessTimes(
            process.as_raw_handle().cast(),
            &mut start,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    (ok != 0).then(|| u64::from(start.dwHighDateTime) << 32 | u64::from(start.dwLowDateTime))
}

/// Whether `pid` has not ended. One that only waits to be reaped has.
#[cfg(target_os = "linux")]
pub(crate) fn is_running(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| Some(stat[stat.rfind(')')? + 1..].trim_start().to_owned()))
        .is_some_and(|rest| !rest.starts_with(['Z', 'X']))
}

/// Whether `pid` has not ended. One that only waits to be reaped has.
#[cfg(target_os = "macos")]
pub(crate) fn is_running(pid: u32) -> bool {
    executable(pid).is_some()
}

#[cfg(windows)]
pub(crate) fn is_running(pid: u32) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
    use windows_sys::Win32::System::Threading::{WaitForSingleObject, PROCESS_SYNCHRONIZE};
    open_process(pid, PROCESS_SYNCHRONIZE).is_some_and(|process| {
        // SAFETY: the handle is open and allows waiting; zero does not wait.
        unsafe { WaitForSingleObject(process.as_raw_handle().cast(), 0) == WAIT_TIMEOUT }
    })
}

/// When `pid` started, in the system's own unit: with the number it names one
/// process, also after the number was given to another.
#[cfg(target_os = "linux")]
pub(crate) fn start_of(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field 22; the name before the third one may hold anything.
    stat[stat.rfind(')')? + 1..]
        .split_ascii_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

/// When `pid` started, in the system's own unit: with the number it names one
/// process, also after the number was given to another.
#[cfg(target_os = "macos")]
pub(crate) fn start_of(pid: u32) -> Option<u64> {
    // SAFETY: the structure holds numbers and characters only.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = i32::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
    // SAFETY: `info` is writable for the size given.
    let written = unsafe {
        libc::proc_pidinfo(
            i32::try_from(pid).ok()?,
            libc::PROC_PIDTBSDINFO,
            0,
            std::ptr::from_mut(&mut info).cast(),
            size,
        )
    };
    (written == size).then(|| info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
}

/// The file that `pid` runs.
#[cfg(target_os = "linux")]
fn executable(pid: u32) -> Option<std::path::PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

/// The file that `pid` runs.
#[cfg(target_os = "macos")]
fn executable(pid: u32) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `path` is writable for the length given.
    let length = unsafe {
        libc::proc_pidpath(
            i32::try_from(pid).ok()?,
            path.as_mut_ptr().cast(),
            path.len() as u32,
        )
    };
    let length = usize::try_from(length).ok().filter(|&length| length > 0)?;
    path.truncate(length);
    Some(std::ffi::OsString::from_vec(path).into())
}

/// The file that `pid` runs.
#[cfg(windows)]
fn executable(pid: u32) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Threading::{
        QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut path = vec![0u16; 32_768];
    let mut length = path.len() as u32;
    // SAFETY: the handle is open and `path` is writable for `length` units.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle().cast(),
            0,
            path.as_mut_ptr(),
            &mut length,
        )
    };
    (ok != 0).then(|| std::ffi::OsString::from_wide(&path[..length as usize]).into())
}

/// Reads the arguments of processes, one after the other. Those of another
/// user or of a process that ended have none.
pub(crate) struct CommandLines {
    #[cfg(target_os = "macos")]
    buffer: Vec<u8>,
    /// Of `u64`, because the system writes a structure at its start.
    #[cfg(windows)]
    buffer: Vec<u64>,
}

#[cfg(target_os = "linux")]
impl CommandLines {
    pub(crate) fn new() -> Self {
        Self {}
    }

    fn of(&mut self, pid: u32) -> Option<Vec<u8>> {
        std::fs::read(format!("/proc/{pid}/cmdline")).ok()
    }

    /// The arguments and the environment, each part ended by NUL.
    pub(crate) fn with_environment(&mut self, pid: u32) -> Option<Vec<u8>> {
        let mut text = self.of(pid)?;
        text.extend(std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default());
        Some(text)
    }
}

#[cfg(target_os = "macos")]
impl CommandLines {
    pub(crate) fn new() -> Self {
        // SAFETY: sysconf reads one constant, the most that arguments and
        // environment can take together.
        let most = unsafe { libc::sysconf(libc::_SC_ARG_MAX) };
        Self {
            buffer: vec![0; usize::try_from(most).unwrap_or(1 << 20)],
        }
    }

    fn of(&mut self, pid: u32) -> Option<Vec<u8>> {
        arguments(self.read(pid)?).map(<[u8]>::to_vec)
    }

    /// The arguments and the environment, each part ended by NUL.
    pub(crate) fn with_environment(&mut self, pid: u32) -> Option<Vec<u8>> {
        self.read(pid).map(<[u8]>::to_vec)
    }

    /// What `KERN_PROCARGS2` gives.
    fn read(&mut self, pid: u32) -> Option<&[u8]> {
        let mut name = [
            libc::CTL_KERN,
            libc::KERN_PROCARGS2,
            i32::try_from(pid).ok()?,
        ];
        let mut size = self.buffer.len();
        // SAFETY: `name` has the length given and the buffer is writable for
        // `size` bytes. The call stores how many it wrote.
        let result = unsafe {
            libc::sysctl(
                name.as_mut_ptr(),
                name.len() as libc::c_uint,
                self.buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if result != 0 {
            return None;
        }
        Some(&self.buffer[..size])
    }
}

/// The arguments in what `KERN_PROCARGS2` gives: their number, the path of the
/// executable, padding, the arguments, and then the environment.
#[cfg(target_os = "macos")]
fn arguments(process: &[u8]) -> Option<&[u8]> {
    let (count, rest) = process.split_first_chunk::<4>()?;
    let path = rest.iter().position(|&byte| byte == 0)?;
    let rest = &rest[path..];
    let rest = &rest[rest.iter().position(|&byte| byte != 0)?..];
    let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
    let end = rest
        .iter()
        .enumerate()
        .filter(|(_, &byte)| byte == 0)
        .map(|(at, _)| at)
        .take(count)
        .last()?;
    Some(&rest[..end])
}

#[cfg(windows)]
impl CommandLines {
    fn new() -> Self {
        // The longest text the structure can name, and the structure.
        Self {
            buffer: vec![0; (usize::from(u16::MAX) + 64) / 8],
        }
    }

    fn of(&mut self, pid: u32) -> Option<Vec<u8>> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Wdk::System::Threading::{
            NtQueryInformationProcess, ProcessCommandLineInformation,
        };
        use windows_sys::Win32::Foundation::UNICODE_STRING;
        use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
        let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let mut written = 0;
        // SAFETY: the handle is open and the buffer is writable for the size
        // given.
        let status = unsafe {
            NtQueryInformationProcess(
                process.as_raw_handle().cast(),
                ProcessCommandLineInformation,
                self.buffer.as_mut_ptr().cast(),
                (self.buffer.len() * 8) as u32,
                &mut written,
            )
        };
        if status < 0 {
            return None;
        }
        // SAFETY: on success the buffer starts with this structure, whose text
        // is in the same buffer or, when it is empty, may be null.
        let text = unsafe {
            let text = &*self.buffer.as_ptr().cast::<UNICODE_STRING>();
            if text.Buffer.is_null() {
                return None;
            }
            std::slice::from_raw_parts(text.Buffer, usize::from(text.Length) / 2)
        };
        Some(String::from_utf16_lossy(text).into_bytes())
    }
}

#[cfg(target_os = "macos")]
fn parent_pid(pid: u32) -> Option<u32> {
    #[repr(C)]
    struct ProcBsdShortInfo {
        pid: u32,
        ppid: u32,
        pgid: u32,
        status: u32,
        comm: [u8; 16],
        flags: u32,
        uid: u32,
        gid: u32,
        ruid: u32,
        rgid: u32,
        svuid: u32,
        svgid: u32,
        rfu: u32,
    }

    #[link(name = "proc", kind = "dylib")]
    extern "C" {
        fn proc_pidinfo(
            pid: i32,
            flavor: i32,
            arg: u64,
            buffer: *mut std::ffi::c_void,
            buffersize: i32,
        ) -> i32;
    }

    const PROC_PIDT_SHORTBSDINFO: i32 = 13;
    let mut info = std::mem::MaybeUninit::<ProcBsdShortInfo>::zeroed();
    // SAFETY: `info` is a writable `ProcBsdShortInfo` of the size passed in.
    // `proc_pidinfo` only writes that buffer. `assume_init` runs only after the
    // kernel reports that at least the pid and ppid bytes were written.
    let wrote = unsafe {
        proc_pidinfo(
            pid as i32,
            PROC_PIDT_SHORTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            std::mem::size_of::<ProcBsdShortInfo>() as i32,
        )
    };
    if wrote < 8 {
        return None;
    }
    // SAFETY: `wrote >= 8` covers the leading `pid` and `ppid` fields, and
    // `proc_pidinfo` wrote them into this `MaybeUninit`.
    Some(unsafe { info.assume_init() }.ppid)
}

#[cfg(target_os = "linux")]
fn parent_pid(pid: u32) -> Option<u32> {
    // `comm` is wrapped in parentheses and may itself contain spaces or
    // parentheses. The state and ppid are the first two fields after it.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let end = stat.rfind(')')?;
    let mut fields = stat[end + 1..].split_whitespace();
    let _state = fields.next()?;
    fields.next()?.parse().ok()
}

#[cfg(target_os = "linux")]
fn parent_map() -> HashMap<u32, u32> {
    let mut map = HashMap::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return map;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if let Some(parent) = parent_pid(pid) {
            map.insert(pid, parent);
        }
    }
    map
}

#[cfg(target_os = "macos")]
fn parent_map() -> HashMap<u32, u32> {
    #[link(name = "proc", kind = "dylib")]
    extern "C" {
        fn proc_listallpids(buffer: *mut std::ffi::c_void, buffersize: i32) -> i32;
    }

    let mut map = HashMap::new();
    // SAFETY: a null buffer with size 0 only asks for the process count.
    let count = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    let Ok(count) = usize::try_from(count) else {
        return map;
    };
    let mut pids = vec![0_i32; count + 64];
    let bytes = i32::try_from(pids.len() * std::mem::size_of::<i32>()).unwrap_or(i32::MAX);
    // SAFETY: `pids` is writable for `bytes` bytes; the call writes at most
    // that many and returns the number of pids it stored.
    let stored = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    let stored = usize::try_from(stored).unwrap_or(0).min(pids.len());
    for pid in pids[..stored]
        .iter()
        .filter_map(|pid| u32::try_from(*pid).ok())
    {
        if pid == 0 {
            continue;
        }
        if let Some(parent) = parent_pid(pid) {
            map.insert(pid, parent);
        }
    }
    map
}

#[cfg(target_os = "windows")]
fn parent_pid(pid: u32) -> Option<u32> {
    let mut found = None;
    each_process(|id, parent| {
        if id == pid {
            found = Some(parent);
            return false;
        }
        true
    });
    found
}

#[cfg(target_os = "windows")]
fn parent_map() -> HashMap<u32, u32> {
    let mut map = HashMap::new();
    each_process(|id, parent| {
        map.insert(id, parent);
        true
    });
    map
}

/// Visit `(pid, parent pid)` of each process in one Toolhelp snapshot until
/// `visit` returns false.
#[cfg(target_os = "windows")]
fn each_process(mut visit: impl FnMut(u32, u32) -> bool) {
    #[repr(C)]
    struct ProcessEntry32W {
        size: u32,
        cnt_usage: u32,
        process_id: u32,
        default_heap_id: usize,
        module_id: u32,
        threads: u32,
        parent_process_id: u32,
        pri_class_base: i32,
        flags: u32,
        exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut std::ffi::c_void;
        fn Process32FirstW(snapshot: *mut std::ffi::c_void, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: *mut std::ffi::c_void, entry: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }

    struct Snapshot(*mut std::ffi::c_void);

    impl Drop for Snapshot {
        fn drop(&mut self) {
            // SAFETY: the pointer was returned by CreateToolhelp32Snapshot and
            // is not null or invalid. This drop is the only close.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    // SAFETY: snapshot of the process list; a null or invalid handle means the
    // call failed and there is nothing to close.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot == usize::MAX as *mut std::ffi::c_void {
        return;
    }
    let _snapshot = Snapshot(snapshot);
    let mut entry = ProcessEntry32W {
        size: std::mem::size_of::<ProcessEntry32W>() as u32,
        cnt_usage: 0,
        process_id: 0,
        default_heap_id: 0,
        module_id: 0,
        threads: 0,
        parent_process_id: 0,
        pri_class_base: 0,
        flags: 0,
        exe_file: [0; 260],
    };
    // SAFETY: `entry.size` is the struct size Toolhelp requires, and `snapshot`
    // is a live process snapshot. The loop stops when Toolhelp returns false.
    let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) };
    while ok != 0 {
        if !visit(entry.process_id, entry.parent_process_id) {
            break;
        }
        // SAFETY: same snapshot and entry as Process32FirstW.
        ok = unsafe { Process32NextW(snapshot, &mut entry) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};

    #[test]
    fn the_map_agrees_with_single_lookups() {
        let own = std::process::id();
        let map = process_parent_map();
        assert_eq!(map.get(&own).copied(), process_parent(own));
        let parent = process_parent(own).expect("a parent");
        assert!(
            map.contains_key(&parent) || process_parent(parent).is_none(),
            "a live parent is listed"
        );
        assert!(!map.contains_key(&u32::MAX));
    }

    #[cfg(unix)]
    #[test]
    fn a_tree_ends_with_children_that_lead_their_own_group() {
        // Job control gives the background child a group of its own.
        let mut root = Command::new("sh")
            .args(["-mc", "sleep 60 & echo $!; wait"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(root.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let child: u32 = line.trim().parse().unwrap();
        assert_eq!(process_parent(child), Some(root.id()));
        end_trees(&[root.id()]);
        root.wait().unwrap();
        gone(&[child]);
    }

    /// What the next test starts.
    #[test]
    #[ignore = "waits"]
    fn waits_for_its_input() {
        let _ = std::io::stdin().read_line(&mut String::new());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_is_in_use_by_program_argument_or_environment() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap().join("1.2.3");
        std::fs::create_dir(&folder).unwrap();
        let own = std::env::current_exe().unwrap();
        let program = folder.join("program");
        std::fs::copy(&own, &program).unwrap();
        // Of the system's own programs macOS does not tell the environment.
        let waiting = |program: &Path| {
            let mut command = Command::new(program);
            command.args(["--ignored", "waits_for_its_input"]);
            command
        };
        let mut by_program = waiting(&program);
        // Its own name for itself says nothing about where it is.
        std::os::unix::process::CommandExt::arg0(&mut by_program, "program");
        let mut by_argument = waiting(&own);
        by_argument.arg(&program);
        let mut by_environment = waiting(&own);
        by_environment.env("MADE_TEST_PLUGIN", &program);
        let mut by_longer_name = waiting(&own);
        by_longer_name.arg(folder.with_file_name("1.2.34"));
        for (what, command, used) in [
            ("program", &mut by_program, true),
            ("argument", &mut by_argument, true),
            ("environment", &mut by_environment, true),
            ("longer name", &mut by_longer_name, false),
        ] {
            assert!(!is_folder_in_use(&folder), "before the {what}");
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while used && !is_folder_in_use(&folder) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            let found = is_folder_in_use(&folder);
            child.kill().unwrap();
            child.wait().unwrap();
            assert_eq!(found, used, "{what}");
        }
    }

    #[test]
    fn current_process_has_a_parent() {
        let parent = process_parent(std::process::id());
        assert!(parent.is_some());
        assert_ne!(parent, Some(std::process::id()));
    }

    /// How many further generations a copy of this program starts, and which
    /// arguments the last one gets.
    const GENERATIONS: &str = "MADE_TEST_PROCESS_TREE";
    const LAST_ARGUMENT: &str = "MADE_TEST_PROCESS_ARGUMENT";

    /// A program with this name runs only as a part of the trees below.
    #[test]
    fn member_of_a_tree() {
        let Ok(generations) = std::env::var(GENERATIONS) else {
            return;
        };
        let generations: u32 = generations.parse().unwrap();
        println!("\npid {}", std::process::id());
        let mut next = (generations > 0).then(|| {
            let mut next = member(&std::env::current_exe().unwrap(), generations - 1);
            if generations == 1 {
                next.args(std::env::var_os(LAST_ARGUMENT));
            }
            next.stdout(Stdio::inherit()).spawn().unwrap()
        });
        // Ends by itself when the test that started it does.
        let _ = std::io::stdin().read_line(&mut String::new());
        if let Some(next) = &mut next {
            let _ = next.wait();
        }
    }

    fn member(program: &Path, generations: u32) -> Command {
        let mut command = Command::new(program);
        command
            .args(["--exact", "--nocapture", "process::tests::member_of_a_tree"])
            .env(GENERATIONS, generations.to_string())
            .stderr(Stdio::null());
        command
    }

    /// A process with two generations below it, and the pids of all three.
    /// `argument` goes to the last one.
    struct Tree {
        root: Child,
        pids: Vec<u32>,
    }

    impl Tree {
        fn start(program: &Path, argument: Option<&std::ffi::OsStr>) -> Self {
            let mut command = member(program, 2);
            if let Some(argument) = argument {
                command.env(LAST_ARGUMENT, argument);
            } else {
                command.env_remove(LAST_ARGUMENT);
            }
            // As the CLI's process is. A stopped member that loses its parent
            // can make macOS hang up the whole group, which was the test's.
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            let mut root = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let pids: Vec<u32> = BufReader::new(root.stdout.take().unwrap())
                .lines()
                .map_while(Result::ok)
                .filter_map(|line| line.strip_prefix("pid ")?.parse().ok())
                .take(3)
                .collect();
            assert_eq!(pids.len(), 3);
            Self { root, pids }
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            // A pid that was waited for may belong to another process.
            if matches!(self.root.try_wait(), Ok(None)) {
                end_trees(&[self.root.id()]);
                let _ = self.root.wait();
            }
        }
    }

    fn gone(pids: &[u32]) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while pids.iter().any(|&pid| is_running(pid)) {
            assert!(Instant::now() < deadline, "still running");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    fn stop(pid: u32) {
        // SAFETY: the pid is one of a process this test started.
        assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGSTOP) }, 0);
    }

    #[test]
    fn a_tree_ends_with_all_generations_and_leaves_others() {
        let own = std::env::current_exe().unwrap();
        let other = Tree::start(&own, None);
        let mut tree = Tree::start(&own, None);
        assert_eq!(
            process_ancestors(tree.pids[2], 3),
            [tree.pids[1], tree.pids[0], std::process::id()]
        );
        assert!(tree.pids.iter().all(|&pid| is_running(pid)));
        end_trees(&[tree.root.id()]);
        // The root is not reaped yet, which does not count as running.
        gone(&tree.pids);
        assert!(!tree.root.wait().unwrap().success());
        assert!(other.pids.iter().all(|&pid| is_running(pid)));
    }

    #[cfg(unix)]
    #[test]
    fn a_stopped_tree_ends() {
        let tree = Tree::start(&std::env::current_exe().unwrap(), None);
        for &pid in &tree.pids {
            stop(pid);
        }
        end_trees(&[tree.root.id()]);
        gone(&tree.pids);
    }

    /// The CLI's process names nothing, only its descendant has the folder in
    /// its arguments.
    struct Browser {
        _temp: tempfile::TempDir,
        folder: PathBuf,
        cli: PathBuf,
    }

    impl Browser {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let folder = temp.path().join("browser").join("1");
            std::fs::create_dir_all(&folder).unwrap();
            let cli = temp
                .path()
                .join(if cfg!(windows) { "cli.exe" } else { "cli" });
            std::fs::copy(std::env::current_exe().unwrap(), &cli).unwrap();
            Self {
                _temp: temp,
                folder,
                cli,
            }
        }

        /// A tree whose last process has `path` in its arguments.
        fn tree(&self, program: &Path, path: &Path) -> Tree {
            // Without the dashes the test program takes it for a filter.
            let mut argument = std::ffi::OsString::from("user-data-dir=");
            argument.push(path);
            Tree::start(program, Some(&argument))
        }

        fn pid_file(&self, pid: u32) -> PathBuf {
            let path = self.folder.join("b.pid");
            let mut file = std::fs::File::create(&path).unwrap();
            writeln!(file, "{pid}").unwrap();
            path
        }
    }

    #[test]
    fn a_browser_ends_by_its_pid_file_and_by_its_folder() {
        let browser = Browser::new();
        let own = std::env::current_exe().unwrap();
        let folder = &browser.folder;
        // The CLI's process ended by itself and left its child behind.
        let orphan = browser.tree(&own, &folder.join("profile"));
        let neighbour = browser.tree(&own, &folder.with_file_name("10").join("profile"));
        let mut cli = Tree::start(&browser.cli, None);
        #[cfg(unix)]
        for &pid in cli.pids.iter().chain(&orphan.pids) {
            stop(pid);
        }
        let started = Instant::now();
        let pid_file = browser.pid_file(cli.root.id());
        end_browser_processes(folder, &pid_file, &browser.cli).unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(cli.pids.iter().all(|&pid| !is_running(pid)));
        assert!(!is_running(orphan.pids[2]));
        assert!(is_running(orphan.pids[0]), "it does not name the folder");
        assert!(neighbour.pids.iter().all(|&pid| is_running(pid)));
        assert!(!cli.root.wait().unwrap().success());
        // Again, with nothing left to end.
        end_browser_processes(folder, &pid_file, &browser.cli).unwrap();
        end_browser_processes(folder, &folder.join("absent"), &browser.cli).unwrap();
    }

    #[test]
    fn a_pid_of_another_program_is_left_alone() {
        let browser = Browser::new();
        let other = Tree::start(&std::env::current_exe().unwrap(), None);
        let pid_file = browser.pid_file(other.root.id());
        end_browser_processes(&browser.folder, &pid_file, &browser.cli).unwrap();
        for content in ["", "0", "1", "-1", "x", "99999999999"] {
            std::fs::write(&pid_file, content).unwrap();
            end_browser_processes(&browser.folder, &pid_file, &browser.cli).unwrap();
        }
        assert!(other.pids.iter().all(|&pid| is_running(pid)));
        for folder in ["", "browser/1", "/"] {
            let refused = end_browser_processes(Path::new(folder), &pid_file, &browser.cli);
            assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn only_the_whole_folder_counts() {
        let folder = b"/t/b/1";
        for line in [
            &b"/t/b/1"[..],
            b"chrome\0--user-data-dir=/t/b/1/profile\0--x",
            b"chrome\0/t/b/1\0--x",
            b"chrome\0/t/b/10\0--dir=/t/b/1",
            b"chrome --user-data-dir=/t/b/1/profile --x",
        ] {
            assert!(names_folder(line, folder), "{}", line.escape_ascii());
        }
        for line in [
            &b""[..],
            b"/t/b",
            b"--user-data-dir=/t/b/10/profile",
            b"--user-data-dir=/t/b/1.old",
            b"--user-data-dir=/private/t/b/1/profile",
            b"--user-data-dir=../t/b/1",
        ] {
            assert!(!names_folder(line, folder), "{}", line.escape_ascii());
        }
        assert_eq!(
            names_folder(br#""C:\t\1\profile""#, br"C:\t\1"),
            cfg!(windows)
        );
    }
}
