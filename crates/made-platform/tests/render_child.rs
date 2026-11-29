//! The drawing child of `render_child`: what it is given, what ends it, and
//! that it is gone with its parent.
//!
//! The child is this test binary, started again at an ignored test that serves
//! one request: the request is a word, and it names what the child does. The
//! memory limit counts through `BoundedAlloc`, the allocator of this binary.

#![cfg(feature = "desktop")]

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use made_platform::render_child::{
    own_program, serve, BoundedAlloc, Limits, RenderChild, EXIT_FAILED, EXIT_FATAL, EXIT_INPUT,
    EXIT_MEMORY, EXIT_TIME,
};

#[global_allocator]
static ALLOCATOR: BoundedAlloc = BoundedAlloc;

const HELLO: &[u8] = b"<child says hello>";
const MIB: usize = 1024 * 1024;
const WAIT: Duration = Duration::from_secs(30);

// ── The child ───────────────────────────────────────────────────────────────

/// What the child test runs with: its word is its request.
const CHILD: [&str; 4] = ["--exact", "child_entry", "--nocapture", "--ignored"];

fn busy() -> ! {
    loop {
        std::hint::black_box(());
    }
}

fn overflow(depth: usize) -> usize {
    let room = std::hint::black_box([depth; 512]);
    if depth == usize::MAX {
        return 0;
    }
    overflow(std::hint::black_box(depth + 1)) + room[depth % 512]
}

#[test]
#[ignore = "the child of the other tests"]
fn child_entry() {
    let before = std::hint::black_box(vec![1_u8; 16 * MIB]);
    let limits = Limits {
        memory: 256 * MIB,
        request: Duration::from_secs(2),
        draw: Duration::from_secs(3),
        stack: 4 * MIB,
    };
    let read = |input: &mut dyn Read| -> Option<String> {
        let mut length = [0; 1];
        input.read_exact(&mut length).ok()?;
        let mut word = vec![0; usize::from(length[0])];
        input.read_exact(&mut word).ok()?;
        String::from_utf8(word).ok()
    };
    serve(HELLO, limits, read, move |word, output| {
        match word.as_str() {
            "ok" => {}
            "alloc" => {
                std::hint::black_box(Vec::<u8>::with_capacity(257 * MIB));
            }
            "alloc many" => {
                let mut all = Vec::new();
                for _ in 0..300 {
                    all.push(vec![1_u8; MIB]);
                }
                std::hint::black_box(all);
            }
            "zeroed" => {
                std::hint::black_box(vec![0_u8; 257 * MIB]);
            }
            "realloc" => {
                let mut grown = vec![1_u8; MIB];
                grown.reserve_exact(256 * MIB);
                std::hint::black_box(grown);
            }
            #[cfg(unix)]
            "not counted" => {
                // Memory the allocator of this program knows nothing of.
                let size = 400 * MIB;
                // SAFETY: the memory is asked for and written here only.
                let memory = unsafe { libc::malloc(size) };
                assert!(!memory.is_null());
                // SAFETY: as above, and it is as large as that.
                unsafe { libc::memset(memory, 1, size) };
                std::hint::black_box(memory);
                busy();
            }
            "absurd" => {
                let mut grown = Vec::<u8>::new();
                let _ = std::hint::black_box(grown.try_reserve_exact(isize::MAX as usize));
            }
            "freed counts back" => {
                for _ in 0..16 {
                    std::hint::black_box(vec![1_u8; 100 * MIB]);
                }
                let mut grown = vec![1_u8; 100 * MIB];
                grown.truncate(1);
                grown.shrink_to_fit();
                std::hint::black_box(vec![1_u8; 100 * MIB]);
            }
            "before and after" => {
                drop(before);
                std::hint::black_box(vec![1_u8; 100 * MIB]);
            }
            "below the limit" => {
                std::hint::black_box(vec![1_u8; 240 * MIB]);
            }
            "stack" => {
                std::hint::black_box(overflow(0));
            }
            "abort" => std::process::abort(),
            "failed allocation" => {
                std::alloc::handle_alloc_error(std::alloc::Layout::from_size_align(64, 8).unwrap())
            }
            "panic" => panic!("on purpose"),
            "busy" => busy(),
            "environment" => {
                for (name, value) in std::env::vars_os() {
                    writeln!(output, "{name:?}={value:?}")?;
                }
            }
            "folder" => write!(output, "{}", std::env::current_dir()?.display())?,
            "descriptors" => write!(output, "{:?}", descriptors())?,
            other => panic!("{other}"),
        }
        output.write_all(b"<done>")
    });
}

/// The descriptors this process has open, sorted.
#[cfg(unix)]
fn descriptors() -> Vec<i32> {
    // SAFETY: F_GETFD only asks whether a descriptor number is open.
    (0..4096)
        .filter(|fd| unsafe { libc::fcntl(*fd, libc::F_GETFD) } >= 0)
        .collect()
}

#[cfg(not(unix))]
fn descriptors() -> Vec<i32> {
    vec![0, 1, 2]
}

// ── The parent ──────────────────────────────────────────────────────────────

struct Started {
    child: RenderChild,
    input: Option<ChildStdin>,
    output: ChildStdout,
}

fn started() -> Started {
    let program = std::env::current_exe().unwrap();
    let mut child = RenderChild::start(&program, &CHILD).expect("the child starts");
    let (input, output) = child.take_pipes().expect("its pipes");
    assert!(child.take_pipes().is_none(), "only once");
    Started {
        child,
        input: Some(input),
        output,
    }
}

impl Started {
    /// Reads until `marker`, which the harness's own lines precede.
    fn until(&mut self, marker: &[u8]) -> Vec<u8> {
        let mut read = Vec::new();
        let mut byte = [0];
        while !read.ends_with(marker) {
            match self.output.read(&mut byte) {
                Ok(1) => read.push(byte[0]),
                other => panic!("{other:?}: {}", String::from_utf8_lossy(&read)),
            }
        }
        read.truncate(read.len() - marker.len());
        read
    }

    fn ask(&mut self, word: &str) {
        self.until(HELLO);
        let input = self.input.as_mut().unwrap();
        input.write_all(&[word.len() as u8]).unwrap();
        input.write_all(word.as_bytes()).unwrap();
        input.flush().unwrap();
    }

    fn ended(&mut self) -> ExitStatus {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_ended() {
                return status;
            }
            assert!(started.elapsed() < WAIT, "the child does not end");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Its exit status, which on macOS and Linux is never a signal.
    fn code(&mut self) -> i32 {
        let status = self.ended();
        status.code().unwrap_or_else(|| panic!("{status:?}"))
    }
}

fn code_of(word: &str) -> i32 {
    let mut started = started();
    started.ask(word);
    started.code()
}

fn answer_of(word: &str) -> String {
    let mut started = started();
    started.ask(word);
    let answer = String::from_utf8(started.until(b"<done>")).unwrap();
    assert_eq!(started.code(), 0);
    answer
}

#[test]
fn a_drawing_that_ends_well_ends_with_success() {
    assert_eq!(answer_of("ok"), "");
}

#[test]
fn more_memory_than_the_limit_ends_the_child_however_it_is_asked_for() {
    for word in ["alloc", "alloc many", "zeroed", "realloc", "absurd"] {
        assert_eq!(code_of(word), EXIT_MEMORY, "{word}");
    }
}

#[test]
#[cfg(unix)]
fn memory_the_count_does_not_see_ends_the_child_too() {
    let begun = Instant::now();
    assert_eq!(code_of("not counted"), EXIT_MEMORY);
    assert!(
        begun.elapsed() < Duration::from_millis(2500),
        "by its watchdog"
    );
}

#[test]
fn memory_within_the_limit_ends_nothing_and_what_is_freed_counts_back() {
    for word in ["below the limit", "freed counts back", "before and after"] {
        assert_eq!(answer_of(word), "", "{word}");
    }
}

#[test]
fn without_the_limit_armed_nothing_ends() {
    std::hint::black_box(vec![1_u8; 200 * MIB]);
}

#[test]
fn a_crash_is_an_exit_with_a_status_and_no_signal() {
    for word in ["stack", "abort", "failed allocation"] {
        let code = code_of(word);
        if cfg!(unix) {
            assert_eq!(code, EXIT_FATAL, "{word}");
        }
        assert_ne!(code, 0, "{word}");
    }
    // A panic ends its thread, and the child says that it failed.
    assert_eq!(code_of("panic"), EXIT_FAILED);
}

#[test]
fn the_end_of_its_input_ends_a_busy_child() {
    let mut started = started();
    started.ask("busy");
    std::thread::sleep(Duration::from_millis(100));
    let begun = Instant::now();
    drop(started.input.take());
    assert_eq!(started.code(), EXIT_INPUT);
    assert!(begun.elapsed() < Duration::from_secs(2));
    // And one that was asked nothing.
    let mut started = self::started();
    started.until(HELLO);
    drop(started.input.take());
    assert_eq!(started.code(), EXIT_INPUT);
}

#[test]
fn more_input_than_one_request_ends_the_child() {
    let mut started = started();
    started.ask("busy");
    started.input.as_mut().unwrap().write_all(b"more").unwrap();
    assert_eq!(started.code(), EXIT_INPUT);
}

#[test]
fn the_watchdog_ends_a_child_without_a_request_and_one_that_draws_for_too_long() {
    let begun = Instant::now();
    let mut silent = started();
    let mut busy = started();
    busy.ask("busy");
    assert_eq!(silent.code(), EXIT_TIME);
    let waited = begun.elapsed();
    assert!(waited > Duration::from_secs(1), "{waited:?}");
    assert_eq!(busy.code(), EXIT_TIME);
}

/// A descriptor that a child would inherit, and one above what a fixed loop
/// would close.
#[cfg(unix)]
fn leak_descriptors() -> [i32; 2] {
    use std::os::fd::IntoRawFd;
    let file = std::fs::File::open("/dev/null").unwrap().into_raw_fd();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .into_raw_fd();
    // SAFETY: the limit is read and raised for this process only, and the
    // descriptors are this function's own.
    unsafe {
        let mut limit = std::mem::zeroed::<libc::rlimit>();
        assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0);
        limit.rlim_cur = limit.rlim_cur.max(4096.min(limit.rlim_max));
        assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0);
        let high = libc::dup2(file, 1500);
        assert_eq!(high, 1500, "{}", std::io::Error::last_os_error());
        for descriptor in [high, socket] {
            assert_eq!(libc::fcntl(descriptor, libc::F_SETFD, 0), 0);
        }
        [high, socket]
    }
}

#[test]
#[cfg(unix)]
fn the_child_has_only_its_input_and_output_open() {
    let leaked = leak_descriptors();
    let open = answer_of("descriptors");
    // SAFETY: the descriptors are this test's own.
    for descriptor in leaked {
        assert_eq!(unsafe { libc::fcntl(descriptor, libc::F_GETFD) }, 0);
        unsafe {
            libc::close(descriptor);
        }
    }
    assert_eq!(open, "[0, 1, 2]");
}

#[test]
fn the_child_has_no_variable_and_no_folder_of_its_parent() {
    let environment = answer_of("environment");
    let names: Vec<&str> = environment
        .lines()
        .map(|line| line.split('=').next().unwrap().trim_matches('"'))
        // macOS itself gives every process this one.
        .filter(|name| *name != "__CF_USER_TEXT_ENCODING")
        .collect();
    let allowed: &[&str] = if cfg!(windows) { &["SystemRoot"] } else { &[] };
    assert_eq!(names, allowed, "{environment}");
    let folder = PathBuf::from(answer_of("folder"));
    assert_eq!(folder.parent(), None, "{}", folder.display());
}

#[test]
fn dropping_the_handle_ends_a_child_that_is_busy_or_does_not_read() {
    for word in ["busy", "nothing"] {
        let mut started = started();
        if word == "busy" {
            started.ask(word);
        } else {
            started.until(HELLO);
            // More than a pipe holds, to a child that reads one byte of it.
            let mut input = started.input.take().unwrap();
            std::thread::spawn(move || input.write_all(&vec![255; 8 * MIB]));
        }
        std::thread::sleep(Duration::from_millis(50));
        let id = started.child.id();
        let begun = Instant::now();
        drop(started);
        assert!(begun.elapsed() < Duration::from_secs(2), "{word}");
        assert!(!alive(id), "{word}: killed and reaped");
    }
}

#[cfg(unix)]
fn alive(id: u32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(id as libc::pid_t, 0) == 0 }
}

#[cfg(not(unix))]
fn alive(id: u32) -> bool {
    let output = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {id}"), "/NH"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).contains(&id.to_string())
}

/// A parent that is killed: it starts a busy child, says its id and waits.
#[test]
#[ignore = "the parent that another test kills"]
fn parent_entry() {
    let mut started = started();
    started.ask("busy");
    println!("<child {}>", started.child.id());
    std::thread::sleep(WAIT);
}

#[test]
fn the_child_is_gone_after_its_parent_was_killed() {
    let mut parent = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "parent_entry", "--nocapture", "--ignored"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    let mut byte = [0];
    let output = parent.stdout.as_mut().unwrap();
    while !said.ends_with('>') {
        assert_eq!(output.read(&mut byte).unwrap(), 1, "{said}");
        said.push(char::from(byte[0]));
    }
    let id = said.rsplit(' ').next().unwrap().trim_end_matches('>');
    let id: u32 = id.parse().unwrap();
    assert!(alive(id));
    parent.kill().unwrap();
    parent.wait().unwrap();
    let begun = Instant::now();
    while alive(id) {
        assert!(
            begun.elapsed() < Duration::from_secs(2),
            "the child lives on"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_program_of_this_process_is_the_running_one() {
    let program = own_program().unwrap();
    let mut child = RenderChild::start(&program, &["--list"]).unwrap();
    let (_, mut output) = child.take_pipes().unwrap();
    let mut listed = String::new();
    output.read_to_string(&mut listed).unwrap();
    assert!(listed.contains("the_program_of_this_process_is_the_running_one"));
    let missing = RenderChild::start(&PathBuf::from("/no/such/program"), &[]);
    assert!(missing.is_err());
}
