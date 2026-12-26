//! Collects processes that lost their parent, on servers whose process 1 does
//! not: in many containers it is a program such as `sleep`, and every orphan
//! that ends there stays in the process table until the container stops.
//!
//! On Linux a process can take the place of process 1 for what runs below it.
//! Elsewhere process 1 always collects them, and nothing here does anything.

/// Become the parent of every process below this one that loses its own, and
/// collect those that end, for as long as this process runs.
///
/// A dead child is taken for an orphan only when nobody waited for it for a
/// few seconds: the code that started a child still gets its result.
pub fn collect_orphans() {
    #[cfg(target_os = "linux")]
    linux::start();
}

/// Collect every dead child now. Only for a process that is about to end and
/// waits for no child any more. Does nothing in one that takes no orphans.
///
/// A dead one can be collected only when its last thread has ended, which takes
/// a large program a moment, and only then its own dead children come here.
pub fn collect_dead_children() {
    #[cfg(target_os = "linux")]
    if linux::ADOPTS.load(std::sync::atomic::Ordering::Relaxed) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let dead = linux::dead_children();
            linux::collect(&dead);
            if dead.is_empty() || std::time::Instant::now() > deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        collections::HashSet,
        io,
        sync::atomic::{AtomicBool, Ordering},
        thread,
        time::Duration,
    };

    /// How long a dead child may wait for the code that started it.
    const GRACE: Duration = Duration::from_secs(5);

    /// This process is the parent of orphans.
    pub(super) static ADOPTS: AtomicBool = AtomicBool::new(false);

    /// A process and when it started: its number can be used again.
    pub(super) type Child = (i32, u64);

    pub(super) fn start() {
        // SAFETY: the call takes plain numbers and changes only this process.
        let adopted = unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) == 0 };
        if adopted {
            ADOPTS.store(true, Ordering::Relaxed);
            let _ = thread::Builder::new()
                .name("made-orphans".to_owned())
                .spawn(|| loop {
                    if wait_for_dead_child() {
                        let before = dead_children();
                        thread::sleep(GRACE);
                        let mut left = dead_children();
                        left.retain(|child| before.contains(child));
                        collect(&left);
                    } else {
                        // There is no child at all.
                        thread::sleep(GRACE);
                    }
                });
        }
    }

    /// Wait until a child is dead, and leave it so. False when there is none.
    fn wait_for_dead_child() -> bool {
        loop {
            // SAFETY: an all-zero value is a valid `siginfo_t`, which the call
            // only writes to.
            let result = unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                libc::waitid(libc::P_ALL, 0, &mut info, libc::WEXITED | libc::WNOWAIT)
            };
            if result == 0 {
                return true;
            }
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return false;
            }
        }
    }

    pub(super) fn dead_children() -> HashSet<Child> {
        let own = std::process::id().to_string();
        std::fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let pid = entry.file_name().to_str()?.parse().ok()?;
                let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
                // The name before it may hold spaces and parentheses.
                let mut fields = stat[stat.rfind(')')? + 1..].split_whitespace();
                let dead = fields.next()? == "Z" && fields.next()? == own;
                let started = fields.nth(17)?.parse().ok()?;
                dead.then_some((pid, started))
            })
            .collect()
    }

    pub(super) fn collect(children: &HashSet<Child>) {
        for (pid, _) in children {
            // SAFETY: no status is asked for, and the call does not wait.
            unsafe { libc::waitpid(*pid, std::ptr::null_mut(), libc::WNOHANG) };
        }
    }
}
