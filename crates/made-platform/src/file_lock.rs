//! Whether another process has a file locked, asked without taking the lock.
//!
//! Trying a lock to see whether it is free takes it for that moment, and its
//! owner's own attempt can fail meanwhile. The queries here change nothing.

use std::fs::File;
use std::io;

/// Whether another process holds a lock, of `flock` or `fcntl`, on `file`.
/// Locks this process holds itself may or may not count.
///
/// # Errors
///
/// Fails with `Unsupported` where the system has no such query (Windows), and
/// with the system's error when the question cannot be answered.
pub fn locked_by_another(file: &File) -> io::Result<bool> {
    backend::locked(file)
}

#[cfg(target_os = "macos")]
mod backend {
    use std::fs::File;
    use std::io;

    /// `F_GETLK` reports both kinds of locks here.
    pub fn locked(file: &File) -> io::Result<bool> {
        super::blocked(file)
    }
}

#[cfg(target_os = "linux")]
mod backend {
    use std::fs::{self, File};
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;

    /// `F_GETLK` knows only the `fcntl` locks; the kernel's list has all.
    pub fn locked(file: &File) -> io::Result<bool> {
        if super::blocked(file)? {
            return Ok(true);
        }
        let unknown = || io::Error::other("the mount of the file is not listed");
        let opened = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
        let mounts = fs::read_to_string("/proc/self/mountinfo")?;
        let device = super::mounted_device(&opened, &mounts).ok_or_else(unknown)?;
        let locks = fs::read_to_string("/proc/locks")?;
        Ok(super::lists_lock(&locks, device, file.metadata()?.ino()))
    }
}

#[cfg(not(unix))]
mod backend {
    use std::fs::File;
    use std::io;

    pub fn locked(_file: &File) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Whether a write lock on the whole of `file` would have to wait. `F_GETLK`
/// only asks.
#[cfg(unix)]
fn blocked(file: &File) -> io::Result<bool> {
    use std::os::fd::AsRawFd;

    // SAFETY: `flock` is a plain C structure for which zeros are valid: from
    // the start of the file to its end.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as libc::c_short;
    lock.l_whence = libc::SEEK_SET as libc::c_short;
    // SAFETY: the descriptor is open and owned by `file`, and `lock` is a
    // writable `flock` that outlives the call.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut lock) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(lock.l_type != libc::F_UNLCK as libc::c_short)
}

/// The device, as major and minor number, of the mount an open file is on.
/// `opened` is its `/proc/self/fdinfo` entry and `mounts` is
/// `/proc/self/mountinfo`. The device `stat` gives differs from the one in
/// `/proc/locks` on file systems with subvolumes, such as Btrfs.
#[cfg(any(target_os = "linux", test))]
fn mounted_device(opened: &str, mounts: &str) -> Option<(u32, u32)> {
    let mount = opened
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))?
        .trim();
    let device = mounts.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        (fields.next() == Some(mount))
            .then(|| fields.nth(1))
            .flatten()
    })?;
    let (major, minor) = device.split_once(':')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// Whether `locks`, the content of `/proc/locks`, has a held lock on `inode`
/// of `device`. A line whose second word is `->` is one that waits.
#[cfg(any(target_os = "linux", test))]
fn lists_lock(locks: &str, device: (u32, u32), inode: u64) -> bool {
    let file = format!("{:02x}:{:02x}:{inode}", device.0, device.1);
    locks.lines().any(|line| {
        let fields: Vec<_> = line.split_whitespace().collect();
        matches!(fields.get(1), Some(&("FLOCK" | "POSIX" | "OFDLCK")))
            && fields.get(5) == Some(&file.as_str())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCKS: &str = "\
1: POSIX  ADVISORY  READ  5433 08:01:7864448 128 128
2: FLOCK  ADVISORY  WRITE 2001 00:1f:257 0 EOF
2: -> FLOCK  ADVISORY  WRITE 2002 00:1f:300 0 EOF
3: LEASE  ACTIVE    READ  2003 00:1f:301 0 EOF
";
    const MOUNTS: &str = "\
22 1 0:21 / /proc rw,nosuid shared:12 - proc proc rw
36 1 0:31 /root / rw,relatime shared:1 - btrfs /dev/nvme0n1p3 rw,subvol=/root
99 1 0:31 /home /home rw,relatime shared:1 - btrfs /dev/nvme0n1p3 rw,subvol=/home
";

    #[test]
    fn the_kernel_list_names_the_file_by_device_and_inode() {
        assert!(lists_lock(LOCKS, (8, 1), 7_864_448));
        assert!(lists_lock(LOCKS, (0, 31), 257));
        assert!(!lists_lock(LOCKS, (8, 1), 257), "another device");
        assert!(!lists_lock(LOCKS, (0, 31), 25), "another file");
        assert!(!lists_lock(LOCKS, (0, 31), 300), "it only waits");
        assert!(!lists_lock(LOCKS, (0, 31), 301), "a lease");
        assert!(!lists_lock("", (0, 31), 257));
    }

    #[test]
    fn the_device_is_the_one_of_the_mount() {
        let opened =
            |mount: u32| format!("pos:\t0\nflags:\t0100000\nmnt_id:\t{mount}\nino:\t257\n");
        assert_eq!(mounted_device(&opened(99), MOUNTS), Some((0, 31)));
        assert_eq!(mounted_device(&opened(22), MOUNTS), Some((0, 21)));
        assert_eq!(mounted_device(&opened(9), MOUNTS), None);
        assert_eq!(mounted_device("pos:\t0\n", MOUNTS), None);
    }

    /// The holder is a child: a process may not see its own `fcntl` locks.
    #[cfg(unix)]
    #[test]
    fn a_lock_of_another_process_shows_until_it_ends() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::fd::AsRawFd;
        use std::process::{Command, Stdio};

        const HOLDER: &str = "MADE_TEST_FILE_LOCK";
        if let Some(given) = std::env::var_os(HOLDER) {
            let given = given.into_string().unwrap();
            let (kind, path) = given.split_once(':').unwrap();
            let file = File::options().write(true).open(path).unwrap();
            if kind == "flock" {
                file.lock().unwrap();
            } else {
                // SAFETY: zeros are a valid `flock`.
                let mut lock: libc::flock = unsafe { std::mem::zeroed() };
                lock.l_type = libc::F_WRLCK as libc::c_short;
                // SAFETY: the descriptor is open and `lock` outlives the call.
                let taken = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &lock) };
                assert_eq!(taken, 0);
            }
            println!("\nlocked");
            std::io::stdout().flush().unwrap();
            let _ = std::io::stdin().read_line(&mut String::new());
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        for kind in ["flock", "fcntl"] {
            let path = folder.path().join(kind);
            std::fs::write(&path, "").unwrap();
            let file = File::open(&path).unwrap();
            assert!(!locked_by_another(&file).unwrap());
            let mut holder = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture"])
                .arg("file_lock::tests::a_lock_of_another_process_shows_until_it_ends")
                .env(HOLDER, format!("{kind}:{}", path.display()))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let said = BufReader::new(holder.stdout.take().unwrap()).lines();
            assert!(said.map_while(Result::ok).any(|line| line == "locked"));
            for _ in 0..3 {
                assert!(locked_by_another(&file).unwrap(), "{kind}");
            }
            holder.kill().unwrap();
            holder.wait().unwrap();
            assert!(!locked_by_another(&file).unwrap(), "{kind} is left behind");
        }
    }
}
