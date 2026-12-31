//! macOS PTY children have a controlling terminal, so they get `SIGWINCH` on a
//! resize and `SIGINT` on Ctrl+C.
//!
//! The children here are not shells: a shell opens the terminal again itself
//! and so gets a controlling terminal however it was started.
//!
//! Without the test harness, because this program is also what
//! `pty_exec_startup` starts again to exec the child.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    made_platform::pty_exec_startup();
    if std::env::args().nth(1).as_deref() == Some(macos::MOVED) {
        return macos::a_child_still_starts_when_the_own_program_is_gone_or_another();
    }
    // cargo-nextest asks for the tests first, and once more for ignored ones.
    if std::env::args().any(|argument| argument == "--list") {
        if !std::env::args().any(|argument| argument == "--ignored") {
            println!("pty_exec: test");
        }
        return;
    }
    macos::a_direct_child_has_the_terminal_its_signals_and_the_exact_setup();
    macos::hanging_up_ends_the_program_in_the_shell_and_leaves_the_shell();
    macos::a_failed_exec_is_a_spawn_error();
    macos::a_script_without_an_interpreter_line_runs_with_sh();
    macos::run_from_a_copy_that_is_removed_and_replaced();
    println!("pty_exec: ok");
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::OsString;
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::mpsc::{self, Receiver};
    use std::time::{Duration, Instant};

    use made_platform::{host_platform, Platform, PtyRequest, PtySession, PtySize};

    pub const MOVED: &str = "moved";

    const REPORT: &str = r#"
        $| = 1;
        $SIG{WINCH} = sub { print "WINCH\n" };
        $SIG{INT} = sub { print "INT\n" };
        print "pipe=", $SIG{PIPE} || "DEFAULT", "\n";
        print "tty=", (open(my $tty, "<", "/dev/tty") ? "yes" : "no: $!"), "\n";
        close($tty) if $tty;
        opendir(my $dir, "/dev/fd");
        print "fds=", join(",", sort grep { /^\d+$/ } readdir($dir)), "\n";
        print "env=", join(",", map { "$_=$ENV{$_}" } sort keys %ENV), "\n";
        print "args=", join("|", @ARGV), "\n";
        print "pid=$$\n";
        print "END\n";
        sleep 1 while 1;
    "#;

    fn request(program: &Path, args: &[&str]) -> PtyRequest {
        PtyRequest {
            program: program.into(),
            args: args.iter().map(OsString::from).collect(),
            cwd: "/".into(),
            env: vec![
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("SHELL".into(), "/bin/sh".into()),
            ],
            env_remove: Vec::new(),
            size: PtySize::default(),
        }
    }

    struct Output {
        chunks: Receiver<Vec<u8>>,
        text: String,
    }

    impl Output {
        fn of(session: &dyn PtySession) -> Self {
            let mut reader = session.take_reader().unwrap();
            let (sender, chunks) = mpsc::channel();
            std::thread::spawn(move || {
                let mut buffer = [0u8; 4096];
                while let Ok(read) = reader.read(&mut buffer) {
                    if read == 0 || sender.send(buffer[..read].to_vec()).is_err() {
                        break;
                    }
                }
            });
            Self {
                chunks,
                text: String::new(),
            }
        }

        fn until(&mut self, wanted: &str) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !self.text.contains(wanted) {
                let left = deadline.saturating_duration_since(Instant::now());
                match self.chunks.recv_timeout(left) {
                    Ok(chunk) => self.text.push_str(&String::from_utf8_lossy(&chunk)),
                    Err(_) => panic!("no {wanted:?} in {:?}", self.text),
                }
            }
        }

        fn field(&self, name: &str) -> &str {
            self.text
                .lines()
                .find_map(|line| line.trim_end().strip_prefix(name)?.strip_prefix('='))
                .unwrap_or_else(|| panic!("no {name} in {:?}", self.text))
        }
    }

    pub fn a_direct_child_has_the_terminal_its_signals_and_the_exact_setup() {
        let request = request(Path::new("/usr/bin/perl"), &["-e", REPORT, "a b", "", "ç"]);
        let session = host_platform().spawn_pty(&request).unwrap();
        let mut output = Output::of(&*session);
        output.until("END");
        assert_eq!(output.field("tty"), "yes");
        assert_eq!(output.field("pid"), session.pid().unwrap().to_string());
        assert_eq!(output.field("args"), "a b||ç");
        assert_eq!(output.field("pipe"), "DEFAULT");
        assert_eq!(
            output.field("fds"),
            "0,1,2,3",
            "stdio, and the directory being read"
        );
        assert_eq!(output.field("env"), "PATH=/usr/bin:/bin,SHELL=/bin/sh");

        session
            .resize(PtySize {
                rows: 31,
                cols: 101,
            })
            .unwrap();
        output.until("WINCH");
        session.take_writer().unwrap().write_all(b"\x03").unwrap();
        output.until("INT\r\n");
        session.terminate().unwrap();
    }

    fn script(directory: &Path, text: &str) -> std::path::PathBuf {
        let path = directory.join("script");
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    pub fn hanging_up_ends_the_program_in_the_shell_and_leaves_the_shell() {
        let request = request(Path::new("/bin/sh"), &["-i"]);
        let session = host_platform().spawn_pty(&request).unwrap();
        let mut output = Output::of(&*session);
        let mut input = session.take_writer().unwrap();
        // The quotes keep the words out of the echo of the command.
        let mut run = |trap: &str, ready: &str| {
            let program = format!("trap \"{trap}\" HUP; echo {ready}; while :; do sleep 0.1; done");
            input
                .write_all(format!("/bin/sh -c '{program}'\n").as_bytes())
                .unwrap();
        };
        run("sleep 0.3; echo LA\"\"ST; exit", "REA\"\"DY");
        output.until("READY");
        assert!(session.hang_up(Duration::from_secs(10)));
        output.until("LAST");
        assert_eq!(session.try_wait().unwrap(), None, "the shell stays");
        run("", "DE\"\"AF");
        output.until("DEAF");
        assert!(!session.hang_up(Duration::from_millis(300)));
        session.kill().unwrap();
    }

    pub fn a_failed_exec_is_a_spawn_error() {
        let temp = tempfile::tempdir().unwrap();
        let path = script(temp.path(), "#!/made/no/such/interpreter\n");
        let error = host_platform()
            .spawn_pty(&request(&path, &[]))
            .err()
            .expect("the exec fails");
        assert!(error.to_string().contains("No such file"), "{error}");
    }

    pub fn a_script_without_an_interpreter_line_runs_with_sh() {
        let temp = tempfile::tempdir().unwrap();
        // It stays until it was read: what a child that ended wrote was once
        // gone on a runner.
        let path = script(temp.path(), "echo \"ran $1\"\nexec sleep 60\n");
        let session = host_platform().spawn_pty(&request(&path, &["it"])).unwrap();
        Output::of(&*session).until("ran it");
        session.terminate().unwrap();
    }

    pub fn run_from_a_copy_that_is_removed_and_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let copy = temp.path().join("copy");
        std::fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
        let status = std::process::Command::new(&copy).arg(MOVED).status();
        assert!(status.unwrap().success());
    }

    pub fn a_child_still_starts_when_the_own_program_is_gone_or_another() {
        let own = std::env::current_exe().unwrap();
        let starts = || {
            // It stays, as the script above.
            let program = "$| = 1; print \"started\"; sleep 60";
            let session = host_platform()
                .spawn_pty(&request(Path::new("/usr/bin/perl"), &["-e", program]))
                .unwrap();
            Output::of(&*session).until("started");
            session.terminate().unwrap();
        };
        std::fs::remove_file(&own).unwrap();
        starts();
        // Replaced by a program that does not know the step.
        let other = script(own.parent().unwrap(), "#!/bin/sh\nexit 2\n");
        std::fs::rename(other, &own).unwrap();
        starts();
    }
}
