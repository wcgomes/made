//! Talks to the real drawing process byte by byte, to see how it ends and what
//! it uses. What the app makes of it is tested through the app's own side.

use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The hello: magic, protocol number and version.
pub const HELLO_BYTES: usize = 40;
/// The time a drawing gets.
pub const DRAW_TIME: Duration = Duration::from_secs(5);

/// A drawing process, started as the app starts it.
fn start() -> Child {
    Command::new(env!("CARGO_BIN_EXE_made-app"))
        .arg("--render-child")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// How a drawing went.
#[derive(Debug)]
pub struct Outcome {
    /// The first byte of its answer: 0 for a picture.
    pub status: Option<u8>,
    /// `None` when its time was over and it was killed.
    pub exit: Option<ExitStatus>,
    pub took: Duration,
    /// The most memory it was seen to hold.
    pub peak: u64,
}

impl Outcome {
    /// It ended on its own without a picture, or its time was over, and no
    /// signal ended it.
    pub fn is_quiet_failure(&self) -> bool {
        self.status != Some(0) && self.exit.is_none_or(|exit| exit.code().is_some())
    }
}

/// Sends `request` to a drawing process and sees how it ends.
pub fn draw(request: Vec<u8>) -> Outcome {
    let mut child = start();
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let mut hello = [0; HELLO_BYTES];
    output.read_exact(&mut hello).unwrap();
    let begun = Instant::now();
    let (sender, answer) = mpsc::channel();
    std::thread::spawn(move || {
        // A process that ends meanwhile closes both.
        let _ = input.write_all(&request).and_then(|()| input.flush());
        let mut status = [0];
        let status = output.read_exact(&mut status).ok().map(|()| status[0]);
        let _ = sender.send(status);
        let _ = std::io::copy(&mut output, &mut std::io::sink());
        drop(input);
    });
    let mut peak = 0;
    let (mut status, mut exit) = (None, None);
    while begun.elapsed() < DRAW_TIME {
        peak = peak.max(held(child.id()));
        if let Ok(answered) = answer.try_recv() {
            status = answered;
        }
        exit = child.try_wait().unwrap();
        if exit.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let took = begun.elapsed();
    child.kill().ok();
    child.wait().unwrap();
    if let Ok(answered) = answer.recv_timeout(Duration::from_secs(1)) {
        status = answered;
    }
    Outcome {
        status,
        exit,
        took,
        peak,
    }
}

/// Memory a process holds, in bytes; 0 where it is not known.
#[cfg(not(target_os = "macos"))]
pub fn held(id: u32) -> u64 {
    if cfg!(windows) {
        return 0;
    }
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &id.to_string()])
        .output()
        .unwrap();
    let kib = String::from_utf8_lossy(&output.stdout);
    kib.trim().parse::<u64>().unwrap_or(0) * 1024
}

/// Memory a process holds, in bytes; 0 where it is not known.
///
/// This is what the process itself bounds. The resident size that `ps` tells
/// has memory in it that was freed, that the allocator of the system marked as
/// reusable and that the system takes back when it wants it.
#[cfg(target_os = "macos")]
pub fn held(id: u32) -> u64 {
    extern "C" {
        fn proc_pid_rusage(id: i32, flavor: i32, info: *mut u64) -> i32;
    }
    /// `RUSAGE_INFO_V2`, which is smaller than the room for it, and the place
    /// of `ri_phys_footprint` in it, after 16 bytes and 7 numbers.
    const FLAVOR: i32 = 2;
    const FOOTPRINT: usize = 9;
    let mut info = [0_u64; 64];
    // SAFETY: the call fills a buffer of that flavor, which is 160 bytes.
    let filled = unsafe { proc_pid_rusage(id.cast_signed(), FLAVOR, info.as_mut_ptr()) };
    if filled == 0 {
        info[FOOTPRINT]
    } else {
        0
    }
}
