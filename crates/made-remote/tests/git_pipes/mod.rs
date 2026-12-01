//! The unit tests of `src/git.rs` that need what it keeps to itself: about
//! git's output pipes, and about the repository git would find.
//!
//! What no fake git can bring about from outside: the give-up on pipes that
//! stay open, where the end of file is awaited as it is on Windows, and
//! pipes that are never found dry, because they fill faster than they are
//! read.
#[path = "../../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;

use super::*;
#[cfg(unix)]
use crate::{
    git_branch::{BranchOutcome, BranchWrite, WriteControl},
    git_discard::{
        record_states, DiscardKind, DiscardOutcome, DiscardRequest, DiscardTarget, PathOutcome,
    },
};
use isolated_home::isolated;
use std::cell::Cell;
#[cfg(unix)]
use std::sync::{atomic::Ordering, Arc};
#[cfg(unix)]
use std::{
    cell::RefCell,
    io::Write,
    os::unix::net::{UnixListener, UnixStream},
};

thread_local! {
    static AWAITS_THE_END: Cell<bool> = const { Cell::new(false) };
    static READS_SLOWLY: Cell<bool> = const { Cell::new(false) };
    #[cfg(unix)]
    static FLOOD: RefCell<Option<Flood>> = const { RefCell::new(None) };
}

/// Whether the runs of this thread await the end of file, as on Windows.
pub(super) fn awaits_the_end() -> bool {
    AWAITS_THE_END.get()
}

/// Give whoever floods a pipe the time to fill it again.
pub(super) fn after_chunk() {
    if READS_SLOWLY.get() {
        thread::sleep(Duration::from_millis(2));
    }
    #[cfg(unix)]
    FLOOD.with_borrow_mut(|flood| {
        if let Some(flood) = flood {
            flood.refill();
        }
    });
}

/// What keeps pipes from ever being found dry, however busy the host is: the
/// reader goes on only after the writer has filled them again.
#[cfg(unix)]
struct Flood {
    listener: UnixListener,
    writer: Option<UnixStream>,
}

#[cfg(unix)]
impl Flood {
    /// The writer; as an outsider it is a session of its own that the sweep of
    /// git's group misses. It names its process only once the pipes are full.
    /// The alarm does not outlive a fork; with it a bound that is missing fails
    /// instead of hanging.
    const WRITER: &str = r#"
use strict;
use Fcntl;
use POSIX ();
use IO::Socket::UNIX;
my ($pid, $socket, $streams, $outsider) = @ARGV;
exit 0 if fork;
POSIX::setsid() if $outsider;
alarm 25;
my $reader = IO::Socket::UNIX->new(Peer => $socket) or die;
my @out = $streams == 1 ? (\*STDOUT) : (\*STDOUT, \*STDERR);
fcntl($_, F_SETFL, fcntl($_, F_GETFL, 0) | O_NONBLOCK) for @out;
my $bytes = chr(0) x 16384;
sub fill { for my $out (@out) { 1 while syswrite($out, $bytes) } }
fill();
open(my $file, '>', "$pid.new") or die;
print $file $$;
close $file;
rename "$pid.new", $pid;
while (sysread($reader, my $credit, 1)) { fill(); syswrite($reader, 'f') }
"#;

    /// Start listening for writers; the shell that starts one which floods
    /// `streams` of git's output streams.
    fn shell(base: &Path, streams: u8, outsider: bool) -> String {
        let (writer, socket, pid) = (
            base.join("flood.pl"),
            base.join("flood.sock"),
            base.join("flood.pid"),
        );
        fs::write(&writer, Self::WRITER).unwrap();
        let _ = fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        FLOOD.set(Some(Self {
            listener,
            writer: None,
        }));
        format!(
            "rm -f '{0}'; perl '{1}' '{0}' '{2}' {streams} {3}; while [ ! -s '{0}' ]; do sleep 0.02; done",
            pid.display(),
            writer.display(),
            socket.display(),
            u8::from(outsider)
        )
    }

    fn refill(&mut self) {
        // The latest run's writer.
        while let Ok((writer, _)) = self.listener.accept() {
            let limited = writer
                .set_nonblocking(false)
                .and_then(|()| writer.set_read_timeout(Some(Duration::from_secs(25))));
            self.writer = limited.is_ok().then_some(writer);
        }
        let filled = self.writer.as_mut().is_some_and(|writer| {
            writer
                .write_all(b"c")
                .and_then(|()| writer.read_exact(&mut [0]))
                .is_ok()
        });
        if !filled {
            self.writer = None;
        }
    }
}

/// Run `call` where pipes are read more slowly than they can be filled.
#[cfg(unix)]
fn reading_slowly<T>(call: impl FnOnce() -> T) -> T {
    READS_SLOWLY.set(true);
    let result = call();
    READS_SLOWLY.set(false);
    result
}

/// Run `call` where the end of file is awaited.
fn awaiting_the_end<T>(call: impl FnOnce() -> T) -> T {
    AWAITS_THE_END.set(true);
    let result = call();
    AWAITS_THE_END.set(false);
    result
}

/// Awaiting the end changes nothing of a run whose pipes end.
#[test]
fn output_whose_end_comes_is_complete_where_it_is_awaited() {
    if isolated("git::tests::output_whose_end_comes_is_complete_where_it_is_awaited") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let runner = GitRunner::new();
    let read = || match runner.execute(GitCommand::ShowToplevel, temp.path(), false) {
        Err(GitRunError::Failed { code, stderr }) => (code, stderr),
        _ => panic!("no repository is here"),
    };
    let started = Instant::now();
    assert_eq!(awaiting_the_end(read), read());
    assert!(started.elapsed() < PIPE_ABANDON);
}

/// A fake git: `body` runs with git's arguments in `$*`; the reads of the
/// configuration that come before a write find nothing.
#[cfg(unix)]
fn fake(base: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = base.join("fake-git.sh");
    fs::write(
        &script,
        format!("#!/bin/sh\ncase \"$*\" in *--get-regexp*) exit 1 ;; esac\n{body}\n"),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    script
}

/// Shell that leaves a process in a session of its own, which the sweep of
/// git's process group misses, holding both pipes; it runs `work` there.
#[cfg(unix)]
fn outsider(pid: &Path, work: &str) -> String {
    format!(
        "rm -f '{0}'; perl -MPOSIX -e 'exit 0 if fork; POSIX::setsid(); $SIG{{ALRM}}=\"DEFAULT\"; alarm 25; open(F, \">{0}\"); print F $$; close F; {work}'; while [ ! -s '{0}' ]; do sleep 0.05; done",
        pid.display()
    )
}

#[cfg(unix)]
fn has_perl(test: &str) -> bool {
    let found = Command::new("perl")
        .arg("-v")
        .output()
        .is_ok_and(|output| output.status.success());
    if !found {
        eprintln!("SKIPPED {test}: perl is not installed");
    }
    found
}

#[cfg(unix)]
fn end(pid: &Path) {
    if let Ok(pid) = fs::read_to_string(pid) {
        let _ = Command::new("kill").args(["-9", pid.trim()]).output();
    }
}

#[cfg(unix)]
const GIVEN_UP: std::ops::Range<Duration> = Duration::from_millis(1_900)..Duration::from_secs(8);

#[cfg(unix)]
fn within_the_give_up<T>(call: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let result = awaiting_the_end(call);
    let took = started.elapsed();
    assert!(GIVEN_UP.contains(&took), "returned after {took:?}");
    result
}

#[cfg(unix)]
fn delete() -> BranchWrite {
    BranchWrite::Delete {
        name: "fix-b".to_owned(),
    }
}

/// A pipe that stays open where its end is awaited: a read fails rather
/// than look like an empty success, and nobody waits for the holder.
#[cfg(unix)]
#[test]
fn a_read_whose_output_does_not_close_fails_after_the_give_up() {
    let name = "a_read_whose_output_does_not_close_fails_after_the_give_up";
    if isolated("git::tests::a_read_whose_output_does_not_close_fails_after_the_give_up")
        || !has_perl(name)
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let pid = temp.path().join("holder.pid");
    let program = fake(
        temp.path(),
        &format!("echo /somewhere; {}", outsider(&pid, "sleep 25")),
    );
    let runner = GitRunner::with_limits(&program, GitLimits::BOUNDED);
    let read = within_the_give_up(|| runner.read_bytes(GitCommand::ShowToplevel, temp.path()));
    end(&pid);
    let error = read.unwrap_err().to_string();
    assert!(error.contains("did not close"), "{error}");
    // The same holder where no end is awaited: the output is complete.
    let read = runner.read_bytes(GitCommand::ShowToplevel, temp.path());
    end(&pid);
    assert_eq!(read.unwrap(), b"/somewhere\n");
}

/// The same of a write: git's exit status stands, with a note that its
/// output is incomplete.
#[cfg(unix)]
#[test]
fn a_write_whose_output_does_not_close_keeps_its_exit_status_with_a_note() {
    let name = "a_write_whose_output_does_not_close_keeps_its_exit_status_with_a_note";
    if isolated("git::tests::a_write_whose_output_does_not_close_keeps_its_exit_status_with_a_note")
        || !has_perl(name)
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let pid = temp.path().join("holder.pid");
    let write = |before: &str, code: u32| {
        let program = fake(
            temp.path(),
            &format!("{before}; {}; exit {code}", outsider(&pid, "sleep 25")),
        );
        let runner = GitRunner::with_limits(&program, GitLimits::BOUNDED);
        let outcome = within_the_give_up(|| runner.write_branch(temp.path(), &delete()));
        end(&pid);
        outcome
    };
    let BranchOutcome::DoneWithWarning { message } = write(":", 0) else {
        panic!("git's success was lost");
    };
    assert!(message.contains("incomplete"), "{message}");
    // What git said is kept, and the note with it.
    for code in [0, 1] {
        let BranchOutcome::Refused { message } = write("echo 'error: not merged' >&2", code) else {
            panic!("git's message was lost: {code}");
        };
        assert_eq!(message, "error: not merged (output incomplete)");
    }
}

/// And of a discard.
#[cfg(unix)]
#[test]
fn a_discard_whose_output_does_not_close_says_that_it_is_incomplete() {
    let name = "a_discard_whose_output_does_not_close_says_that_it_is_incomplete";
    if isolated("git::tests::a_discard_whose_output_does_not_close_says_that_it_is_incomplete")
        || !has_perl(name)
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let repository = base.join("repo");
    fs::create_dir(&repository).unwrap();
    let made = Command::new("sh")
        .current_dir(&repository)
        .args(["-c", "git init -q && echo one > a && git add a && git -c user.name=T -c user.email=t@example.invalid commit -q -m c && echo two > a"])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let pid = base.join("holder.pid");
    let program = base.join("holding-git.sh");
    fs::copy(
        fake(
            &base,
            &format!(
                "case \"$*\" in *' --worktree '*) {} ;; esac\nexec git \"$@\"",
                outsider(&pid, "sleep 25")
            )
            .replace("exit 1", "exec git \"$@\""),
        ),
        &program,
    )
    .unwrap();
    let path = PathBuf::from("a");
    let request = DiscardRequest {
        kind: DiscardKind::Restore,
        root: PathBuf::new(),
        targets: vec![DiscardTarget {
            path: path.clone(),
            original: None,
            letter: 'M',
            state: record_states(&repository, &[path]).pop(),
        }],
    };
    let runner = GitRunner::with_limits(&program, GitLimits::BOUNDED);
    let outcome = within_the_give_up(|| runner.write_discard(&repository, &request));
    end(&pid);
    let DiscardOutcome::Finished(report) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(report.paths[0].outcome, PathOutcome::Done);
    assert_eq!(
        report.message.as_deref(),
        Some("Git finished, but its output was incomplete.")
    );
    assert_eq!(fs::read_to_string(repository.join("a")).unwrap(), "one\n");
}

/// Set after `limit`, so that a run that would never end does.
#[cfg(unix)]
fn abort_after(limit: Duration) -> Arc<AtomicBool> {
    let abort = Arc::new(AtomicBool::new(false));
    let set = Arc::clone(&abort);
    thread::spawn(move || {
        thread::sleep(limit);
        set.store(true, Ordering::SeqCst);
    });
    abort
}

/// Shell that ends git's whole group after a while, whatever becomes of it.
#[cfg(unix)]
const ENDS: &str = "(exec >/dev/null 2>&1; sleep 15; kill -9 0) &";

#[cfg(unix)]
fn is_alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid.trim()])
        .output()
        .unwrap()
        .status
        .success()
}

/// What keeps the pipes full does not hide that git exited: it is swept
/// like any other leftover of git's group. Whether the host is fast enough
/// for what it wrote to be told from git's output is another matter: otherwise
/// the output is incomplete, and said to be.
#[cfg(unix)]
#[test]
fn a_leftover_that_keeps_the_pipes_full_does_not_hide_the_exit() {
    let name = "a_leftover_that_keeps_the_pipes_full_does_not_hide_the_exit";
    if isolated("git::tests::a_leftover_that_keeps_the_pipes_full_does_not_hide_the_exit")
        || !has_perl(name)
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let program = fake(temp.path(), &Flood::shell(temp.path(), 2, false));
    let pid = temp.path().join("flood.pid");
    let swept = || {
        let pid = fs::read_to_string(&pid).unwrap();
        let limit = Instant::now() + Duration::from_secs(8);
        while is_alive(&pid) && Instant::now() < limit {
            thread::sleep(Duration::from_millis(20));
        }
        !is_alive(&pid)
    };
    let abort = abort_after(Duration::from_secs(15));
    let control = WriteControl {
        abort: Some(&abort),
        ..WriteControl::default()
    };
    let runner = GitRunner::with_limits(&program, GitLimits::BOUNDED);
    let outcome = reading_slowly(|| runner.write_branch_with(temp.path(), &delete(), &control));
    assert!(
        match &outcome {
            BranchOutcome::Done => true,
            BranchOutcome::DoneWithWarning { message } => message.contains("incomplete"),
            _ => false,
        },
        "{outcome:?}"
    );
    assert!(!abort.load(Ordering::SeqCst), "the exit was hidden");
    assert!(swept(), "the leftover of a write survived");
    // Without a cap nor a time limit, a read ends as well.
    let runner = GitRunner::with_limits(&program, GitLimits::UNBOUNDED);
    let started = Instant::now();
    let read = reading_slowly(|| runner.read_bytes(GitCommand::ShowToplevel, temp.path()));
    assert!(started.elapsed() < Duration::from_secs(15));
    match read {
        Ok(bytes) => assert!(bytes.len() < 64 * 1024 * 1024, "{}", bytes.len()),
        Err(error) => assert!(error.to_string().contains("did not close"), "{error}"),
    }
    assert!(swept(), "the leftover of a read survived");
    FLOOD.set(None);
}

/// Where the sweep misses it, what it wrote is not told from git's own
/// output, so that output is not complete.
#[cfg(unix)]
#[test]
fn pipes_that_are_never_dry_after_the_exit_are_given_up_on() {
    let name = "pipes_that_are_never_dry_after_the_exit_are_given_up_on";
    if isolated("git::tests::pipes_that_are_never_dry_after_the_exit_are_given_up_on")
        || !has_perl(name)
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let flooding = |streams| {
        fake(
            temp.path(),
            &format!(
                "echo /somewhere; {}",
                Flood::shell(temp.path(), streams, true)
            ),
        )
    };
    let given_up = |call: &dyn Fn() -> bool| {
        for _ in 0..2 {
            let started = Instant::now();
            let given_up = reading_slowly(call);
            let took = started.elapsed();
            assert!(
                given_up || took < GIVEN_UP.start,
                "incomplete output passed as whole after {took:?}"
            );
            assert!(given_up && GIVEN_UP.contains(&took), "{given_up} {took:?}");
        }
    };
    let read = |program: &Path| {
        GitRunner::with_limits(program, GitLimits::UNBOUNDED)
            .read_bytes(GitCommand::ShowToplevel, temp.path())
            .is_err_and(|error| error.to_string().contains("did not close"))
    };
    let program = flooding(2);
    given_up(&|| read(&program));
    given_up(&|| {
        matches!(
            GitRunner::with_limits(&program, GitLimits::BOUNDED)
                .write_branch(temp.path(), &delete()),
            BranchOutcome::DoneWithWarning { message } if message.contains("incomplete")
        )
    });
    // One pipe that is never dry is enough.
    let program = flooding(1);
    given_up(&|| read(&program));
    FLOOD.set(None);
}

/// A caller that panics while git runs leaves a write that is waited for, until
/// an abort: that stops git and its group, however much it writes.
#[cfg(unix)]
#[test]
fn an_abort_stops_a_write_whose_caller_panicked() {
    if isolated("git::tests::an_abort_stops_a_write_whose_caller_panicked") {
        return;
    }
    for floods in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let pid = temp.path().join("git.pid");
        let work = if floods {
            "cat /dev/zero >&2 & exec cat /dev/zero"
        } else {
            "exec sleep 20"
        };
        let program = fake(
            temp.path(),
            &format!("echo $$ > '{}'; {ENDS} {work}", pid.display()),
        );
        let abort = abort_after(Duration::from_millis(900));
        let panicked = Cell::new(false);
        let on_pending = || {
            panicked.set(true);
            panic!("the caller fails");
        };
        let control = WriteControl {
            soft_deadline: Some(Duration::from_millis(200)),
            on_pending: Some(&on_pending),
            abort: Some(&abort),
        };
        let runner = GitRunner::with_limits(&program, GitLimits::BOUNDED);
        let started = Instant::now();
        let written = reading_slowly(|| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                runner.write_branch_with(temp.path(), &delete(), &control)
            }))
        });
        let took = started.elapsed();
        assert!(panicked.get() && written.is_err(), "{written:?}");
        assert!(abort.load(Ordering::SeqCst), "git was not waited for");
        assert!(took < Duration::from_secs(8), "ended after {took:?}");
        let git = fs::read_to_string(&pid).unwrap();
        assert!(!is_alive(&git), "git outlived the abort");
    }
}

/// A git that never stops writing is still stopped by an abort, and a read
/// at its deadline; a write is reported at its own, once.
#[cfg(unix)]
#[test]
fn a_git_that_never_stops_writing_is_looked_at_between_passes() {
    if isolated("git::tests::a_git_that_never_stops_writing_is_looked_at_between_passes") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let program = fake(
        temp.path(),
        &format!("{ENDS} cat /dev/zero >&2 & exec cat /dev/zero"),
    );
    let limits = GitLimits {
        deadline: Some(Duration::from_millis(500)),
        max_output_bytes: None,
    };
    let started = Instant::now();
    let read = reading_slowly(|| {
        GitRunner::with_limits(&program, limits).execute(
            GitCommand::ShowToplevel,
            temp.path(),
            false,
        )
    });
    assert!(matches!(read, Err(GitRunError::Deadline)));
    assert!(started.elapsed() < Duration::from_secs(8));

    let abort = abort_after(Duration::from_millis(900));
    let reported = Cell::new(0);
    let on_pending = || reported.set(reported.get() + 1);
    let control = WriteControl {
        soft_deadline: Some(Duration::from_millis(200)),
        on_pending: Some(&on_pending),
        abort: Some(&abort),
    };
    let runner = GitRunner::with_limits(&program, GitLimits::BOUNDED);
    let started = Instant::now();
    let outcome = reading_slowly(|| runner.write_branch_with(temp.path(), &delete(), &control));
    assert!(
        matches!(outcome, BranchOutcome::Unavailable { .. }),
        "{outcome:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(reported.get(), 1, "reported once, while git floods");
}

/// One pass takes a fixed amount, and the rest keeps its place.
#[cfg(unix)]
#[test]
fn a_pass_over_a_full_pipe_ends_after_a_fixed_amount_and_loses_nothing() {
    let mut expected = String::new();
    for line in 0..400_000 {
        expected.push_str(&format!("{line}\n"));
    }
    let drain = |capture: &mut Capture| {
        let before = capture.bytes.len();
        let read = reading_slowly(|| capture.read_available(None, false)).unwrap();
        let taken = capture.bytes.len() - before;
        assert!(taken <= PASS_BYTES + 16 * 1024, "{taken}");
        assert_eq!(read.dry, taken < PASS_BYTES, "{taken}");
        read.dry
    };
    let mut writer = Command::new("seq")
        .args(["0", "399999"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let pipe = ChildPipe::stdout(writer.stdout.take().unwrap()).unwrap();
    let mut capture = Capture::new(Some(pipe));
    while !capture.ended() {
        drain(&mut capture);
        thread::sleep(Duration::from_millis(1));
    }
    writer.wait().unwrap();
    assert!(capture.bytes == expected.as_bytes());

    // A pipe that is never dry.
    if !has_perl("a_pass_over_a_full_pipe_ends_after_a_fixed_amount_and_loses_nothing") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut writer = Command::new("sh")
        .args(["-c", &Flood::shell(temp.path(), 1, true)])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pipe = ChildPipe::stdout(writer.stdout.take().unwrap()).unwrap();
    writer.wait().unwrap();
    let mut capture = Capture::new(Some(pipe));
    for _ in 0..3 {
        assert!(!drain(&mut capture), "the pass went on to a dry pipe");
    }
    FLOOD.set(None);
}

/// A bare repository inside a folder is refused as git refuses a command, and
/// by name; what cannot be looked at is left to git.
#[test]
fn a_bare_repository_is_refused_with_git_s_own_status() {
    if isolated("git::tests::a_bare_repository_is_refused_with_git_s_own_status") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let bare = temp.path().join("bare");
    git_directory(&bare);
    let runner = GitRunner::new();
    let failed = |directory: &Path| match runner.execute(GitCommand::ShowToplevel, directory, false)
    {
        Err(GitRunError::Failed { code, stderr }) => (code, stderr),
        _ => panic!("no repository is here"),
    };
    let (code, said) = failed(&bare.join("refs"));
    assert_eq!(code, Some(128));
    assert!(
        said.starts_with("Made does not use bare repositories: ")
            && said.contains("bare")
            && !said.contains(r"\\?\"),
        "{said}"
    );
    let (code, said) = failed(&temp.path().join("absent"));
    assert_eq!(code, Some(128));
    assert!(!said.contains("Made does not use"), "{said}");
}

/// Git looks no further than the filesystem it starts on.
#[test]
fn a_bare_repository_on_another_filesystem_is_not_found() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let bare = base.join("bare");
    git_directory(&bare);
    fs::create_dir_all(bare.join("mounted/below")).unwrap();
    let below = bare.join("mounted/below");
    let one = |_: &Path| Some(1);
    assert_eq!(bare_repository_above(&below, &one), Some(bare.clone()));
    let mounted = |folder: &Path| Some(u64::from(folder.starts_with(bare.join("mounted"))));
    assert_eq!(bare_repository_above(&below, &mounted), None);
    assert_eq!(bare_repository_above(&bare, &mounted), Some(bare.clone()));
}

/// A folder with the parts of a git directory.
fn git_directory(folder: &Path) {
    for part in ["objects", "refs"] {
        fs::create_dir_all(folder.join(part)).unwrap();
    }
    fs::write(folder.join("HEAD"), "ref: refs/heads/main\n").unwrap();
}

/// A repository of its own inside a bare one is found first, and only what git
/// takes for one is.
#[test]
fn what_git_finds_before_a_bare_repository_is_left_to_git() {
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let bare = base.join("bare");
    git_directory(&bare);
    let found = |folder: &Path| bare_repository_above(folder, &|_| None);
    let working = bare.join("working");
    git_directory(&working.join(".git"));
    assert_eq!(found(&working), None);
    // Its objects in the common directory it names, from itself.
    let shared = bare.join("shared");
    fs::create_dir_all(shared.join(".git")).unwrap();
    fs::write(shared.join(".git/HEAD"), "ref: \t refs/heads/main\n").unwrap();
    fs::write(shared.join(".git/commondir"), "../../working/.git\r\n").unwrap();
    assert_eq!(found(&shared), None);
    fs::write(shared.join(".git/commondir"), "../nowhere\n").unwrap();
    assert_eq!(found(&shared), Some(bare.clone()));
    let pointer = bare.join("pointer");
    fs::create_dir(&pointer).unwrap();
    fs::write(pointer.join(".git"), "gitdir: ../working/.git\n").unwrap();
    assert_eq!(found(&pointer), None);
    // On a commit instead of a branch.
    fs::write(shared.join(".git/commondir"), "../../working/.git\n").unwrap();
    fs::write(shared.join(".git/HEAD"), format!("{}\n", "0a".repeat(20))).unwrap();
    assert_eq!(found(&shared), None);
    // What git keeps for a submodule, unless git finds nothing in it and goes on.
    let submodule = bare.join(".git/modules/sub");
    git_directory(&submodule);
    assert_eq!(found(&submodule), None);
    assert_eq!(found(&submodule.join("refs")), None);
    fs::write(submodule.join("HEAD"), "ref: nowhere\n").unwrap();
    assert_eq!(found(&submodule), Some(bare.clone()));
    // What git reads as no space is no space here.
    fs::write(working.join(".git/HEAD"), "ref:\u{b}refs/heads/main\n").unwrap();
    assert_eq!(found(&working), Some(bare.clone()));
    #[cfg(unix)]
    {
        let linked = bare.join("linked");
        git_directory(&linked.join(".git"));
        fs::remove_file(linked.join(".git/HEAD")).unwrap();
        std::os::unix::fs::symlink("refs/heads/main", linked.join(".git/HEAD")).unwrap();
        assert_eq!(found(&linked), None);
        let pipe = bare.join("pipe");
        fs::create_dir(&pipe).unwrap();
        let made = Command::new("mkfifo").arg(pipe.join(".git")).status();
        assert!(made.unwrap().success());
        assert_eq!(found(&pipe), Some(bare));
    }
}
