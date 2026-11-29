//! A child process that draws one untrusted file and ends.
//!
//! Parsers and renderers of untrusted drawings and fonts recurse, allocate and
//! run without bound, and neither a stack overflow nor a failed allocation nor
//! a busy thread can be ended inside a process that has to go on. They run in
//! a child of Made's own program instead (`Isolated SVG and font drawing`,
//! git-discard-and-rich-preview). This module is the part the operating system
//! has in it; what is sent and drawn is the caller's.
//!
//! The parent's side is [`RenderChild`]: no environment, no working folder of
//! the app, no window, only an input and an output, and killed and reaped when
//! it is dropped. On Windows it is put in a kill-on-close job before anything
//! is sent to it.
//!
//! The child's side is [`serve`]. Before it says hello it closes every
//! descriptor but the standard three, makes fatal signals a plain exit so a
//! crash leaves no report, and arms the memory limit of [`BoundedAlloc`]. Then
//! one thread reads the request and afterwards ends the process when the input
//! ends, which is how it learns that its parent is gone; a watchdog ends it
//! when no request comes or a drawing takes too long; and one thread with a
//! large stack draws. Nothing unwinds out of it: every way out is an immediate
//! exit with a status.
//!
//! The child is not a sandbox: it bounds time, memory and stack, and what it is
//! given, not what code in it could ask the system for.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Exit status of a child that asked for more memory than its limit.
pub const EXIT_MEMORY: i32 = 70;
/// Exit status of a child that a fatal signal would have ended.
pub const EXIT_FATAL: i32 = 71;
/// Exit status of a child whose input ended or was no request.
pub const EXIT_INPUT: i32 = 72;
/// Exit status of a child that its own watchdog ended.
pub const EXIT_TIME: i32 = 73;
/// Exit status of a child that could not start a thread or draw.
pub const EXIT_FAILED: i32 = 74;

/// How often the memory a child holds is looked at.
const HELD_POLL: Duration = Duration::from_millis(4);

// ── The parent's side ───────────────────────────────────────────────────────

/// The program of this process, to be started again as a drawing child.
///
/// On Linux it is the running image, also after its file was replaced.
///
/// # Errors
///
/// Fails when the system does not tell.
pub fn own_program() -> io::Result<PathBuf> {
    if cfg!(target_os = "linux") {
        return Ok(PathBuf::from("/proc/self/exe"));
    }
    std::env::current_exe()
}

/// A drawing child. Dropping it kills and reaps it.
pub struct RenderChild {
    child: Child,
    ended: Option<ExitStatus>,
    #[cfg(windows)]
    job: Option<crate::windows::ProcessJob>,
}

impl RenderChild {
    /// Starts `program` with `arguments` and nothing else of this process.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be started, or on Windows put in its job.
    pub fn start(program: &Path, arguments: &[&str]) -> io::Result<Self> {
        let mut command = Command::new(program);
        command
            .args(arguments)
            .env_clear()
            .current_dir(root_folder())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
            if let Some(root) = std::env::var_os("SystemRoot") {
                command.env("SystemRoot", root);
            }
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let started = Self {
            child: command.spawn()?,
            ended: None,
            #[cfg(windows)]
            job: None,
        };
        #[cfg(windows)]
        let started = started.in_a_job()?;
        Ok(started)
    }

    /// Ends with this process, whatever ends it. Without a job it is not used.
    #[cfg(windows)]
    fn in_a_job(mut self) -> io::Result<Self> {
        self.job = crate::windows::ProcessJob::assign(self.child.id());
        if self.job.is_none() {
            return Err(io::Error::other("the drawing process has no job"));
        }
        Ok(self)
    }

    /// Its process id.
    #[must_use]
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Its input and output, once.
    pub fn take_pipes(&mut self) -> Option<(ChildStdin, ChildStdout)> {
        Some((self.child.stdin.take()?, self.child.stdout.take()?))
    }

    /// How it ended, when it has.
    pub fn try_ended(&mut self) -> Option<ExitStatus> {
        if self.ended.is_none() {
            self.ended = self.child.try_wait().ok().flatten();
        }
        self.ended
    }

    /// Kills it, if it still runs, and reaps it.
    pub fn end(&mut self) -> Option<ExitStatus> {
        if self.try_ended().is_none() {
            // It may have ended meanwhile.
            let _ = self.child.kill();
            self.ended = self.child.wait().ok();
        }
        self.ended
    }
}

impl Drop for RenderChild {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(not(windows))]
fn root_folder() -> PathBuf {
    PathBuf::from("/")
}

/// The root of the drive the system is on.
#[cfg(windows)]
fn root_folder() -> PathBuf {
    let system = std::env::var_os("SystemRoot").map(PathBuf::from);
    let root = system
        .as_deref()
        .and_then(|system| system.ancestors().last());
    root.map_or_else(|| PathBuf::from("\\"), Path::to_path_buf)
}

// ── The child's side ────────────────────────────────────────────────────────

/// What a drawing child may use.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Bytes live at once, as [`BoundedAlloc`] counts them.
    pub memory: usize,
    /// Time from its start to its request.
    pub request: Duration,
    /// Time from its request to its end.
    pub draw: Duration,
    /// Stack of the thread that draws.
    pub stack: usize,
}

/// Seals this process, says `hello`, reads one request with `read`, draws it
/// with `draw`, which writes its answer, and ends the process.
///
/// Nothing but the main thread may run yet.
pub fn serve<R: Send + 'static>(
    hello: &[u8],
    limits: Limits,
    read: impl FnOnce(&mut dyn Read) -> Option<R> + Send + 'static,
    draw: impl FnOnce(R, &mut dyn Write) -> io::Result<()> + Send + 'static,
) -> ! {
    // A limit that cannot be set, or looked at, is no limit.
    if !seal(limits.memory) || backend::held().is_none() {
        exit_now(EXIT_FAILED);
    }
    let (sender, request) = mpsc::channel();
    let (began, waiting) = mpsc::channel::<()>();
    let watchdog = std::thread::Builder::new()
        .name("made-render-watchdog".to_owned())
        .spawn(move || {
            if waiting.recv_timeout(limits.request) == Err(RecvTimeoutError::Timeout) {
                exit_now(EXIT_TIME);
            }
            let began = Instant::now();
            while began.elapsed() < limits.draw {
                // The count of live memory says nothing of what the allocator
                // of the system keeps of freed memory, which can be as much
                // again many times over.
                match backend::held() {
                    Some(held) if held > limits.memory + limits.memory / 4 => {
                        exit_now(EXIT_MEMORY);
                    }
                    Some(_) => std::thread::sleep(HELD_POLL),
                    None => exit_now(EXIT_FAILED),
                }
            }
            exit_now(EXIT_TIME);
        });
    let said = {
        let mut output = io::stdout().lock();
        output.write_all(hello).and_then(|()| output.flush())
    };
    // Only now: an input that has ended already ends the process.
    let input = std::thread::Builder::new()
        .name("made-render-input".to_owned())
        .spawn(move || {
            let mut input = io::stdin().lock();
            let Some(request) = read(&mut input) else {
                exit_now(EXIT_INPUT);
            };
            // Both receivers live as long as the process.
            let _ = began.send(());
            let _ = sender.send(request);
            // Its end is the end of the parent, and nothing else may come.
            let _ = input.read(&mut [0; 1]);
            exit_now(EXIT_INPUT);
        });
    if said.is_err() || watchdog.is_err() || input.is_err() {
        exit_now(EXIT_FAILED);
    }
    let Ok(request) = request.recv() else {
        exit_now(EXIT_INPUT);
    };
    let drawn = std::thread::Builder::new()
        .name("made-render-draw".to_owned())
        .stack_size(limits.stack)
        .spawn(move || {
            let mut output = io::stdout().lock();
            draw(request, &mut output).and_then(|()| output.flush())
        })
        .map(std::thread::JoinHandle::join);
    exit_now(match drawn {
        Ok(Ok(Ok(()))) => 0,
        _ => EXIT_FAILED,
    })
}

/// Closes what this process was not meant to have, makes a crash a plain exit
/// and arms the memory limit. Returns `false` when any of it cannot be done.
#[must_use]
pub fn seal(memory: usize) -> bool {
    if !backend::close_descriptors() || !backend::quiet_crashes() {
        return false;
    }
    LIMIT.store(
        isize::try_from(memory).unwrap_or(isize::MAX),
        Ordering::Relaxed,
    );
    true
}

/// Ends this process at once: nothing is flushed, dropped or reported.
pub fn exit_now(status: i32) -> ! {
    backend::exit_now(status)
}

/// 0 while the limit is not armed.
static LIMIT: AtomicIsize = AtomicIsize::new(0);
/// Bytes live since the limit was armed. Signed: what was allocated before can
/// be freed after.
static LIVE: AtomicIsize = AtomicIsize::new(0);

/// The system's allocator, with a limit that [`serve`] arms: a process that
/// asks for more ends. Until then it costs one relaxed load per call.
#[derive(Debug, Clone, Copy, Default)]
pub struct BoundedAlloc;

impl BoundedAlloc {
    #[inline]
    fn grow(size: usize) {
        let limit = LIMIT.load(Ordering::Relaxed);
        if limit != 0 {
            Self::count(size, limit);
        }
    }

    #[cold]
    fn count(size: usize, limit: isize) {
        let size = isize::try_from(size).unwrap_or(isize::MAX);
        // Not added first: a sum beyond the type would pass for a small one.
        if size > limit || LIVE.fetch_add(size, Ordering::Relaxed) > limit - size {
            exit_now(EXIT_MEMORY);
        }
    }

    #[inline]
    fn shrink(size: usize) {
        if LIMIT.load(Ordering::Relaxed) != 0 {
            // No allocation is larger than the type allows.
            LIVE.fetch_sub(size as isize, Ordering::Relaxed);
        }
    }
}

// SAFETY: every call goes to the system's allocator with the caller's own
// arguments; the counting around it allocates nothing and does not unwind.
unsafe impl GlobalAlloc for BoundedAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Self::grow(layout.size());
        // SAFETY: the caller's contract is passed on.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        Self::grow(layout.size());
        // SAFETY: the caller's contract is passed on.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        Self::shrink(layout.size());
        // SAFETY: the caller's contract is passed on.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if size >= layout.size() {
            Self::grow(size - layout.size());
        } else {
            Self::shrink(layout.size() - size);
        }
        // SAFETY: the caller's contract is passed on.
        unsafe { System.realloc(pointer, layout, size) }
    }
}

#[cfg(unix)]
mod backend {
    /// The fatal signals: what ends a process with a crash report or a core.
    const FATAL: [libc::c_int; 7] = [
        libc::SIGSEGV,
        libc::SIGBUS,
        libc::SIGILL,
        libc::SIGFPE,
        libc::SIGABRT,
        libc::SIGTRAP,
        libc::SIGSYS,
    ];

    extern "C" fn end_quietly(_signal: libc::c_int) {
        exit_now(super::EXIT_FATAL);
    }

    pub fn exit_now(status: i32) -> ! {
        // SAFETY: `_exit` takes a status and does not return; it is
        // async-signal-safe.
        unsafe { libc::_exit(status) }
    }

    /// The handler runs on the alternate stack the standard library gives each
    /// of its threads, so it also runs when the stack is what overflowed.
    pub fn quiet_crashes() -> bool {
        // SAFETY: the action is fully initialized, its handler only calls
        // `_exit`, and the limit is a plain value.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = end_quietly as *const () as libc::sighandler_t;
            action.sa_flags = libc::SA_ONSTACK;
            libc::sigemptyset(&mut action.sa_mask);
            let quiet = FATAL
                .iter()
                .all(|signal| libc::sigaction(*signal, &action, std::ptr::null_mut()) == 0);
            let none = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            quiet && libc::setrlimit(libc::RLIMIT_CORE, &none) == 0
        }
    }

    /// Closes every open descriptor above the standard three.
    pub fn close_descriptors() -> bool {
        #[cfg(target_os = "linux")]
        {
            // SAFETY: the call takes three numbers and closes descriptors of
            // this process, which has no other thread yet.
            let closed = unsafe { libc::syscall(libc::SYS_close_range, 3_u32, u32::MAX, 0_u32) };
            if closed == 0 {
                return true;
            }
        }
        let Some(open) = open_descriptors() else {
            return false;
        };
        for descriptor in open {
            if descriptor > 2 {
                // SAFETY: as above; the one that listed the others is closed
                // already.
                unsafe {
                    libc::close(descriptor);
                }
            }
        }
        true
    }

    /// Memory the system holds for this process, in bytes.
    #[cfg(target_os = "macos")]
    pub fn held() -> Option<usize> {
        // SAFETY: the buffer is a plain value of the kind that is asked for,
        // and is read only when it was filled.
        unsafe {
            let mut info = std::mem::zeroed::<libc::rusage_info_v2>();
            let filled =
                libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, (&raw mut info).cast());
            (filled == 0).then(|| usize::try_from(info.ri_phys_footprint).unwrap_or(usize::MAX))
        }
    }

    /// Memory the system holds for this process, in bytes.
    #[cfg(not(target_os = "macos"))]
    pub fn held() -> Option<usize> {
        let text = std::fs::read_to_string("/proc/self/statm").ok()?;
        let pages: usize = text.split_whitespace().nth(1)?.parse().ok()?;
        // SAFETY: the call takes a name and answers a number.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        Some(pages.saturating_mul(usize::try_from(page).ok()?))
    }

    /// The descriptors this process has open.
    #[cfg(target_os = "macos")]
    fn open_descriptors() -> Option<Vec<libc::c_int>> {
        const ENTRY: usize = std::mem::size_of::<libc::proc_fdinfo>();
        // SAFETY: a null buffer asks for the size; the second call gets the
        // size of the buffer it fills, and only what it filled is read.
        unsafe {
            let own = libc::getpid();
            let needed = libc::proc_pidinfo(own, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0);
            let needed = usize::try_from(needed).ok().filter(|needed| *needed > 0)?;
            let room = needed / ENTRY + 32;
            let empty = libc::proc_fdinfo {
                proc_fd: -1,
                proc_fdtype: 0,
            };
            let mut entries = vec![empty; room];
            let filled = libc::proc_pidinfo(
                own,
                libc::PROC_PIDLISTFDS,
                0,
                entries.as_mut_ptr().cast(),
                libc::c_int::try_from(room * ENTRY).ok()?,
            );
            let filled = usize::try_from(filled).ok().filter(|filled| *filled > 0)?;
            // A full buffer may have left some out.
            let count = filled / ENTRY;
            entries.truncate(count);
            (count < room).then(|| entries.iter().map(|entry| entry.proc_fd).collect())
        }
    }

    /// The descriptors this process has open.
    #[cfg(not(target_os = "macos"))]
    fn open_descriptors() -> Option<Vec<libc::c_int>> {
        std::fs::read_dir("/proc/self/fd")
            .ok()?
            .map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
            .collect()
    }
}

#[cfg(windows)]
mod backend {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

    pub fn exit_now(status: i32) -> ! {
        // SAFETY: the handle is this process's own pseudo handle, which is
        // valid; the call ends the process.
        unsafe {
            TerminateProcess(GetCurrentProcess(), status as u32);
        }
        std::process::abort()
    }

    /// No error dialog: a crash only ends the process.
    pub fn quiet_crashes() -> bool {
        // SAFETY: the call takes flags and affects this process only.
        unsafe {
            SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
        }
        true
    }

    /// Not asked for here: the count of live memory is the limit.
    pub const fn held() -> Option<usize> {
        Some(0)
    }

    /// The standard library passes no handle on but the standard three; a
    /// handle that the app itself marked inheritable is a stated residual.
    pub const fn close_descriptors() -> bool {
        true
    }
}
