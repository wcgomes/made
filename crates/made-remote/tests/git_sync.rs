//! The hardened sync operations against loopback servers: `git daemon` for
//! `git://`, a test sshd for `ssh` and `git http-backend` behind a local HTTPS
//! server with a test CA. Each test runs in a child with a home of its own, so
//! the global git configuration it writes is the only one.
#![cfg(unix)]

#[path = "../../made-app/tests/isolated_home/mod.rs"]
mod isolated_home;

use isolated_home::isolated;
use made_remote::git::{GitLimits, GitRunner};
use made_remote::git_branch::{BranchOutcome, BranchWrite, WriteControl};
use made_remote::git_sync::{
    SyncControl, SyncFailureKind, SyncOp, SyncOutcome, SyncRefusal, AUTOMATIC_FETCH_BOUND,
    DIVERGED_MESSAGE,
};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

// ---------------------------------------------------------------- helpers

/// Plain git for the fixtures, never through the runner.
fn git(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args([
            "-c",
            "user.name=Made Test",
            "-c",
            "user.email=made-test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn git_ok(directory: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn rev(directory: &Path, name: &str) -> String {
    git(directory, &["rev-parse", "--verify", "-q", name])
}

fn has_ref(directory: &Path, name: &str) -> bool {
    git_ok(directory, &["rev-parse", "--verify", "-q", name])
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap())
}

fn global(args: &[&str]) {
    let mut all = vec!["config", "--global"];
    all.extend_from_slice(args);
    git(&home(), &all);
}

/// A program that leaves `<base>/markers/<name>` behind and fails.
fn marker(base: &Path, name: &str) -> PathBuf {
    let markers = base.join("markers");
    fs::create_dir_all(&markers).unwrap();
    let bin = base.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let program = bin.join(name);
    fs::write(
        &program,
        format!(
            "#!/bin/sh\ntouch '{}'\nexit 1\n",
            markers.join(name).display()
        ),
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    program
}

fn markers(base: &Path) -> Vec<String> {
    fs::read_dir(base.join("markers"))
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn commit(directory: &Path, file: &str, content: &str) -> String {
    fs::write(directory.join(file), content).unwrap();
    git(directory, &["add", file]);
    git(
        directory,
        &["commit", "-q", "-m", &format!("{file}: {content}")],
    );
    rev(directory, "HEAD")
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn wait_for_port(port: u16) {
    let start = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "server never listened"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn runner() -> GitRunner {
    GitRunner::new()
}

fn manual(directory: &Path, op: &SyncOp) -> SyncOutcome {
    runner().sync(directory, op, &SyncControl::default())
}

fn automatic(directory: &Path, op: &SyncOp) -> SyncOutcome {
    runner().sync(
        directory,
        op,
        &SyncControl {
            kill_after: Some(AUTOMATIC_FETCH_BOUND),
            ..SyncControl::default()
        },
    )
}

fn failed_kind(outcome: &SyncOutcome) -> Option<SyncFailureKind> {
    match outcome {
        SyncOutcome::Failed { kind, .. } => Some(*kind),
        _ => None,
    }
}

fn message(outcome: &SyncOutcome) -> &str {
    match outcome {
        SyncOutcome::Failed { message, .. } => message,
        _ => "",
    }
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `git daemon` serving every repository under `base` at
/// `git://127.0.0.1:<port>/<name>`, pushes included.
struct Daemon {
    port: u16,
    _server: Server,
}

impl Daemon {
    fn start(base: &Path) -> Self {
        fs::create_dir_all(base).unwrap();
        let port = free_port();
        // The daemon itself, not the `git` that would start it as a child of
        // its own, so that dropping the fixture stops it.
        let exec_path = String::from_utf8(
            Command::new("git")
                .arg("--exec-path")
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        let child = Command::new(Path::new(exec_path.trim()).join("git-daemon"))
            .args([
                "--reuseaddr",
                "--export-all",
                "--enable=receive-pack",
                "--informative-errors",
                "--listen=127.0.0.1",
            ])
            .arg(format!("--port={port}"))
            .arg(format!("--base-path={}", base.display()))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let server = Server(child);
        wait_for_port(port);
        Self {
            port,
            _server: server,
        }
    }

    fn url(&self, name: &str) -> String {
        format!("git://127.0.0.1:{}/{name}", self.port)
    }
}

/// `git http-backend` behind HTTPS on loopback with a certificate of a test CA,
/// which the global configuration trusts through `http.sslCAInfo`.
struct Https {
    port: u16,
    ca: PathBuf,
    _server: Server,
}

/// The configuration `openssl req` uses for the test CA, instead of the
/// system's: OpenSSL 1.1 and LibreSSL add the `-addext` extensions next to the
/// `v3_ca` ones of a system configuration such as Debian's, and GnuTLS refuses
/// a certificate with a repeated extension while OpenSSL never takes it as an
/// issuer.
const OPENSSL_CONFIG: &str = "\
[req]
distinguished_name = name
x509_extensions = ca
[name]
[ca]
basicConstraints = critical,CA:TRUE
keyUsage = critical,keyCertSign,cRLSign
subjectKeyIdentifier = hash
";

impl Https {
    fn start(base: &Path, root: &Path) -> Self {
        let tls = base.join("tls");
        fs::create_dir_all(&tls).unwrap();
        fs::write(tls.join("openssl.cnf"), OPENSSL_CONFIG).unwrap();
        let openssl = |args: &[&str]| {
            let output = Command::new("openssl")
                .args(args)
                .current_dir(&tls)
                .env("HOME", &tls)
                .env_remove("OPENSSL_CONF")
                .stdin(Stdio::null())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        openssl(&[
            "req",
            "-config",
            "openssl.cnf",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            "ca.key",
            "-out",
            "ca.pem",
            "-days",
            "2",
            "-subj",
            "/CN=Made Test CA",
        ]);
        openssl(&[
            "req",
            "-config",
            "openssl.cnf",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            "server.key",
            "-out",
            "server.csr",
            "-subj",
            "/CN=127.0.0.1",
        ]);
        fs::write(
            tls.join("ext"),
            "subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n",
        )
        .unwrap();
        openssl(&[
            "x509",
            "-req",
            "-in",
            "server.csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-out",
            "server.pem",
            "-days",
            "2",
            "-extfile",
            "ext",
        ]);
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/git_sync/https_server.py"
        );
        let mut child = Command::new("python3")
            .arg("-I")
            .arg(script)
            .arg(root)
            .arg(tls.join("server.pem"))
            .arg(tls.join("server.key"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line.trim().parse().unwrap();
        Self {
            port,
            ca: tls.join("ca.pem"),
            _server: Server(child),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("https://127.0.0.1:{}/{path}", self.port)
    }

    fn trust_globally(&self) {
        global(&["http.sslCAInfo", self.ca.to_str().unwrap()]);
    }
}

/// An sshd on loopback that lets the current user in with the client key,
/// with its host key in `known_hosts`. Clients use `config`.
struct Sshd {
    root: PathBuf,
    port: u16,
    _server: Server,
}

impl Sshd {
    fn start(base: &Path) -> Self {
        // Never the user's own agent: a test that wants one starts its own.
        std::env::remove_var("SSH_AUTH_SOCK");
        let root = base.join("ssh");
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        for (name, passphrase) in [("host", ""), ("client", ""), ("locked", "sesame")] {
            let status = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", passphrase, "-f"])
                .arg(root.join(name))
                .stdin(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
        }
        let mut authorized = fs::read_to_string(root.join("client.pub")).unwrap();
        authorized.push_str(&fs::read_to_string(root.join("locked.pub")).unwrap());
        fs::write(root.join("authorized_keys"), authorized).unwrap();
        let port = free_port();
        let host = fs::read_to_string(root.join("host.pub")).unwrap();
        let host: Vec<&str> = host.split_whitespace().collect();
        fs::write(
            root.join("known_hosts"),
            format!("[127.0.0.1]:{port} {} {}\n", host[0], host[1]),
        )
        .unwrap();
        fs::write(root.join("empty_known_hosts"), "").unwrap();
        let config = root.join("sshd_config");
        fs::write(
            &config,
            [
                format!("Port {port}"),
                "ListenAddress 127.0.0.1".to_owned(),
                format!("HostKey {}", root.join("host").display()),
                format!("PidFile {}", root.join("sshd.pid").display()),
                format!(
                    "AuthorizedKeysFile {}",
                    root.join("authorized_keys").display()
                ),
                "StrictModes no".to_owned(),
                "PasswordAuthentication no".to_owned(),
                "KbdInteractiveAuthentication no".to_owned(),
                "PubkeyAuthentication yes".to_owned(),
                "UsePAM no".to_owned(),
                format!(
                    "SetEnv HOME={0} ZDOTDIR={0} BASH_ENV=/dev/null ENV=/dev/null",
                    root.display()
                ),
                "LogLevel ERROR".to_owned(),
            ]
            .join("\n")
                + "\n",
        )
        .unwrap();
        // Failed logins must not lock the tests out (OpenSSH 9.8 and later
        // refuse a source after a few); an older sshd does not know the option.
        let previous = fs::read_to_string(&config).unwrap();
        fs::write(&config, format!("{previous}PerSourcePenalties no\n")).unwrap();
        if !Command::new(SSHD)
            .args(["-t", "-f"])
            .arg(&config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
        {
            fs::write(&config, previous).unwrap();
        }
        let child = Command::new(SSHD)
            .args(["-D", "-e", "-f"])
            .arg(&config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let server = Server(child);
        wait_for_port(port);
        Self {
            root,
            port,
            _server: server,
        }
    }

    /// A client configuration for `127.0.0.1` with `identity`, the known
    /// hosts file `known_hosts` and `extra` lines.
    fn client_config(&self, name: &str, identity: &str, known_hosts: &str, extra: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::write(
            &path,
            format!(
                "Host 127.0.0.1\n  Port {}\n  IdentityFile {}\n  IdentitiesOnly yes\n  UserKnownHostsFile {}\n  GlobalKnownHostsFile /dev/null\n{extra}",
                self.port,
                self.root.join(identity).display(),
                self.root.join(known_hosts).display(),
            ),
        )
        .unwrap();
        path
    }

    fn url(&self, repository: &Path) -> String {
        let user =
            String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout).unwrap();
        format!("ssh://{}@127.0.0.1{}", user.trim(), repository.display())
    }
}

/// `<base>/served/upstream.git` with `main` at one commit, and a clone of it at
/// `<base>/work` on `main` tracking `origin/main`, whose `origin` is `url`.
fn served_pair(base: &Path, url: impl Fn(&str) -> String) -> (PathBuf, PathBuf) {
    let served = base.join("served");
    fs::create_dir_all(&served).unwrap();
    let seed = base.join("seed");
    fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    git(&seed, &["config", "core.autocrlf", "false"]);
    commit(&seed, "a.txt", "one\n");
    let upstream = served.join("upstream.git");
    git(
        base,
        &[
            "clone",
            "-q",
            "--bare",
            seed.to_str().unwrap(),
            upstream.to_str().unwrap(),
        ],
    );
    git(&upstream, &["config", "http.receivepack", "true"]);
    let work = base.join("work");
    git(
        base,
        &[
            "clone",
            "-q",
            upstream.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    git(&work, &["config", "core.autocrlf", "false"]);
    git(
        &work,
        &["remote", "set-url", "origin", &url("upstream.git")],
    );
    (upstream, work)
}

/// Someone else adds a commit to `main` of `upstream`.
fn push_from_elsewhere(base: &Path, upstream: &Path, file: &str, content: &str) -> String {
    let other = base.join(format!("other-{file}"));
    if !other.exists() {
        git(
            base,
            &[
                "clone",
                "-q",
                upstream.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
    } else {
        git(&other, &["pull", "-q", "--ff-only"]);
    }
    let id = commit(&other, file, content);
    git(&other, &["push", "-q", "origin", "main"]);
    id
}

/// The test bodies in this file run once in the isolated child.
///
/// The isolated home's global configuration starts by resetting the list of
/// credential helpers, so that no helper of the system's or git's bundled
/// configuration (Apple git's `osxkeychain`, which would ask the developer
/// about a keychain the temporary home lacks) ever runs: the runner removes
/// `GIT_CONFIG_NOSYSTEM`, and Made must keep reading the system configuration.
/// Helpers a test adds come after the reset (`global_add`).
fn tempdir() -> tempfile::TempDir {
    let config = home().join(".gitconfig");
    if !config.exists() {
        fs::write(&config, "[credential]\n\thelper =\n").unwrap();
    }
    tempfile::tempdir_in(home()).unwrap()
}

/// Add a value to the global configuration, after the helper reset.
fn global_add(key: &str, value: &str) {
    git(&home(), &["config", "--global", "--add", key, value]);
}

/// The credential helpers git uses in the isolated home, without
/// `GIT_CONFIG_NOSYSTEM`, as the runner's git sees them: none from the system
/// or bundled configuration.
#[test]
fn the_isolated_home_runs_no_system_credential_helper() {
    if isolated("the_isolated_home_runs_no_system_credential_helper") {
        return;
    }
    let _base = tempdir();
    let output = Command::new("git")
        .args(["config", "--show-origin", "--get-all", "credential.helper"])
        .current_dir(home())
        .env_remove("GIT_CONFIG_NOSYSTEM")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let listing = String::from_utf8_lossy(&output.stdout).into_owned();
    let lines: Vec<&str> = listing.lines().collect();
    let reset = lines
        .iter()
        .rposition(|line| line.ends_with('\t'))
        .unwrap_or_else(|| panic!("no reset: {listing}"));
    assert!(lines[reset].contains(".gitconfig"), "{listing}");
    assert!(
        lines[reset + 1..]
            .iter()
            .all(|line| !line.contains("osxkeychain")
                && !line.contains("/Library/")
                && !line.contains("manager")),
        "{listing}"
    );
}

// ------------------------------------------------- git's own behavior

/// Why `remote.<name>.tagOpt=--tags` can be overridden on the command line:
/// git takes its last value.
#[test]
fn git_takes_the_last_tag_option() {
    if isolated("git_takes_the_last_tag_option") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    git(&upstream, &["tag", "v1", "main"]);
    git(&work, &["config", "remote.origin.tagOpt", "--tags"]);
    let output = Command::new("git")
        .arg("-C")
        .arg(&work)
        .args(["-c", "remote.origin.tagOpt=--no-tags", "fetch", "origin"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(!has_ref(&work, "refs/tags/v1"), "--no-tags won");
}

// ------------------------------------------------- Git sync operations

#[test]
fn fetch_updates_the_remote_tracking_branch_only() {
    if isolated("fetch_updates_the_remote_tracking_branch_only") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    let before = rev(&work, "HEAD");
    let pushed = push_from_elsewhere(base, &upstream, "b.txt", "two\n");

    assert_eq!(manual(&work, &SyncOp::Fetch), SyncOutcome::Done);

    assert_eq!(rev(&work, "refs/remotes/origin/main"), pushed);
    assert_eq!(rev(&work, "HEAD"), before);
    assert!(!work.join("b.txt").exists());
    assert_eq!(git(&work, &["status", "--porcelain"]), "");
}

#[test]
fn fast_forward_pull_updates_branch_and_files() {
    if isolated("fast_forward_pull_updates_branch_and_files") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    push_from_elsewhere(base, &upstream, "b.txt", "two\n");
    let last = push_from_elsewhere(base, &upstream, "c.txt", "three\n");

    assert_eq!(manual(&work, &SyncOp::Pull), SyncOutcome::Done);

    assert_eq!(rev(&work, "HEAD"), last);
    assert_eq!(fs::read_to_string(work.join("c.txt")).unwrap(), "three\n");
    assert_eq!(git(&work, &["status", "--porcelain"]), "");
}

#[test]
fn diverged_pull_is_refused() {
    if isolated("diverged_pull_is_refused") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    git(&work, &["config", "merge.autoStash", "true"]);
    git(&work, &["config", "pull.rebase", "true"]);
    let local = commit(&work, "mine.txt", "mine\n");
    fs::write(work.join("a.txt"), "dirty\n").unwrap();
    push_from_elsewhere(base, &upstream, "b.txt", "two\n");
    let theirs = push_from_elsewhere(base, &upstream, "c.txt", "three\n");

    let outcome = manual(&work, &SyncOp::Pull);

    assert_eq!(
        outcome,
        SyncOutcome::Failed {
            kind: SyncFailureKind::Diverged,
            message: DIVERGED_MESSAGE.to_owned(),
        }
    );
    assert_eq!(
        rev(&work, "HEAD"),
        local,
        "nothing merged, rebased or reset"
    );
    assert_eq!(
        rev(&work, "refs/remotes/origin/main"),
        theirs,
        "the fetch part stays done"
    );
    assert!(!has_ref(&work, "refs/stash"), "nothing stashed");
    assert_eq!(fs::read_to_string(work.join("a.txt")).unwrap(), "dirty\n");
    assert_eq!(
        git(
            &work,
            &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"]
        ),
        "1\t2"
    );
}

#[test]
fn pull_blocked_by_local_changes_changes_nothing() {
    if isolated("pull_blocked_by_local_changes_changes_nothing") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    let before = rev(&work, "HEAD");
    push_from_elsewhere(base, &upstream, "a.txt", "theirs\n");
    fs::write(work.join("a.txt"), "mine\n").unwrap();

    let outcome = manual(&work, &SyncOp::Pull);

    assert_eq!(
        failed_kind(&outcome),
        Some(SyncFailureKind::LocalChanges),
        "{outcome:?}"
    );
    assert!(
        message(&outcome).contains("would be overwritten"),
        "{outcome:?}"
    );
    assert_eq!(rev(&work, "HEAD"), before);
    assert_eq!(fs::read_to_string(work.join("a.txt")).unwrap(), "mine\n");
    assert_eq!(git(&work, &["diff", "--cached", "--name-only"]), "");
}

#[test]
fn fetch_pull_and_push_write_only_what_they_may() {
    if isolated("fetch_pull_and_push_write_only_what_they_may") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    let first = rev(&work, "HEAD");
    git(&upstream, &["branch", "gone", "main"]);
    git(&upstream, &["tag", "v1", "main"]);
    git(
        &work,
        &[
            "fetch",
            "-q",
            &upstream.to_string_lossy(),
            "+refs/heads/*:refs/remotes/origin/*",
            "+refs/tags/*:refs/tags/*",
        ],
    );
    git(&work, &["branch", "other", "main"]);
    // The remote deletes a branch, moves a tag and gets a new one.
    git(&upstream, &["branch", "-D", "gone"]);
    let moved = push_from_elsewhere(base, &upstream, "b.txt", "two\n");
    git(&upstream, &["tag", "-f", "v1", "main"]);
    git(&upstream, &["tag", "v2", "main"]);
    for (key, value) in [
        ("fetch.prune", "true"),
        ("remote.origin.prune", "true"),
        ("fetch.pruneTags", "true"),
        ("remote.origin.tagOpt", "--tags"),
        ("merge.autoStash", "true"),
        ("gc.auto", "1"),
        ("gc.autoDetach", "true"),
        ("maintenance.auto", "true"),
    ] {
        git(&work, &["config", key, value]);
    }
    git(
        &work,
        &[
            "config",
            "--add",
            "remote.origin.fetch",
            "+refs/heads/*:refs/heads/*",
        ],
    );
    global(&["push.followTags", "true"]);
    // Loose objects in the directory git samples to decide on automatic gc.
    let sampled = work.join(".git/objects/17");
    let mut n = 0;
    while fs::read_dir(&sampled).map_or(true, |mut e| e.next().is_none()) {
        fs::write(work.join("loose"), format!("{n}\n")).unwrap();
        git(&work, &["hash-object", "-w", "loose"]);
        n += 1;
    }
    // Not written when an object of the setup above is already there.
    let _ = fs::remove_file(work.join("loose"));
    // The setup above fetched with plain git.
    let _ = fs::remove_file(work.join(".git/FETCH_HEAD"));

    assert_eq!(manual(&work, &SyncOp::Fetch), SyncOutcome::Done);
    assert!(has_ref(&work, "refs/remotes/origin/gone"), "nothing pruned");
    assert!(
        !work.join(".git/FETCH_HEAD").exists(),
        "no FETCH_HEAD, so an idle explorer watching the root does not wake"
    );
    assert_eq!(rev(&work, "refs/remotes/origin/main"), moved);
    assert_eq!(rev(&work, "other"), first, "no local branch written");
    assert_eq!(
        rev(&work, "refs/tags/v1"),
        first,
        "the existing tag did not move"
    );
    assert!(
        !has_ref(&work, "refs/tags/v2"),
        "no tag from a remote that fetches all tags"
    );

    fs::write(work.join("notes.txt"), "untracked\n").unwrap();
    assert_eq!(manual(&work, &SyncOp::Pull), SyncOutcome::Done);
    assert_eq!(rev(&work, "HEAD"), moved);
    assert!(!has_ref(&work, "refs/stash"), "no stash");

    commit(&work, "c.txt", "three\n");
    git(&work, &["tag", "-a", "-m", "local", "local-tag"]);
    assert_eq!(manual(&work, &SyncOp::Push), SyncOutcome::Done);
    assert_eq!(rev(&upstream, "main"), rev(&work, "HEAD"));
    assert!(!has_ref(&upstream, "refs/tags/local-tag"), "no tag pushed");
    assert!(
        fs::read_dir(&sampled).unwrap().next().is_some(),
        "no maintenance or garbage collection ran"
    );
    assert!(!work.join(".git/gc.pid").exists() && !work.join(".git/gc.log").exists());
}

#[test]
fn fetch_follows_new_tags_without_moving_existing_ones() {
    if isolated("fetch_follows_new_tags_without_moving_existing_ones") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    let first = rev(&work, "HEAD");
    git(&upstream, &["tag", "v1", "main"]);
    git(&work, &["tag", "v1", "main"]);
    push_from_elsewhere(base, &upstream, "b.txt", "two\n");
    git(&upstream, &["tag", "-f", "v1", "main"]);
    git(&upstream, &["tag", "v2", "main"]);

    assert_eq!(manual(&work, &SyncOp::Fetch), SyncOutcome::Done);
    assert_eq!(rev(&work, "refs/tags/v1"), first);
    assert_eq!(rev(&work, "refs/tags/v2"), rev(&upstream, "v2"));
}

#[test]
fn push_sends_only_the_current_branch_and_a_rejected_push_changes_nothing() {
    if isolated("push_sends_only_the_current_branch_and_a_rejected_push_changes_nothing") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    git(&work, &["branch", "side", "main"]);
    commit(&work, "b.txt", "two\n");
    let head = commit(&work, "c.txt", "three\n");
    git(&work, &["tag", "-a", "-m", "t", "t1"]);
    git(&work, &["switch", "-q", "side"]);
    commit(&work, "side.txt", "side\n");
    git(&work, &["switch", "-q", "main"]);

    assert_eq!(manual(&work, &SyncOp::Push), SyncOutcome::Done);
    assert_eq!(rev(&upstream, "main"), head);
    assert_eq!(rev(&work, "refs/remotes/origin/main"), head);
    assert!(!has_ref(&upstream, "refs/heads/side"));
    assert!(!has_ref(&upstream, "refs/tags/t1"));

    let theirs = push_from_elsewhere(base, &upstream, "d.txt", "theirs\n");
    let mine = commit(&work, "e.txt", "mine\n");
    let outcome = manual(&work, &SyncOp::Push);
    assert_eq!(
        failed_kind(&outcome),
        Some(SyncFailureKind::Rejected),
        "{outcome:?}"
    );
    assert!(message(&outcome).contains("rejected"), "{outcome:?}");
    assert_eq!(rev(&upstream, "main"), theirs, "nothing forced");
    assert_eq!(rev(&work, "HEAD"), mine);

    assert_eq!(manual(&work, &SyncOp::Fetch), SyncOutcome::Done);
    assert_eq!(
        git(
            &work,
            &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"]
        ),
        "1\t1"
    );
}

#[test]
fn push_to_a_mirror_remote_is_refused() {
    if isolated("push_to_a_mirror_remote_is_refused") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    git(&work, &["config", "remote.origin.mirror", "true"]);
    let before = rev(&upstream, "main");
    commit(&work, "b.txt", "two\n");

    assert_eq!(
        manual(&work, &SyncOp::Push),
        SyncOutcome::Refused(SyncRefusal::Mirror)
    );
    assert_eq!(rev(&upstream, "main"), before);
}

#[test]
fn publish_sets_the_upstream_on_the_sync_remote() {
    if isolated("publish_sets_the_upstream_on_the_sync_remote") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    git(
        &base.join("served"),
        &[
            "clone",
            "-q",
            "--bare",
            upstream.to_str().unwrap(),
            "fork.git",
        ],
    );
    let fork = base.join("served/fork.git");
    git(&work, &["remote", "add", "fork", &daemon.url("fork.git")]);
    git(&work, &["switch", "-q", "-c", "feature"]);
    let head = commit(&work, "f.txt", "feature\n");

    assert_eq!(
        manual(
            &work,
            &SyncOp::Publish {
                remote: "origin".to_owned()
            }
        ),
        SyncOutcome::Done
    );
    assert_eq!(rev(&upstream, "refs/heads/feature"), head);
    assert!(!has_ref(&fork, "refs/heads/feature"));
    assert_eq!(git(&work, &["config", "branch.feature.remote"]), "origin");
    assert_eq!(
        git(&work, &["config", "branch.feature.merge"]),
        "refs/heads/feature"
    );
    assert_eq!(rev(&work, "refs/remotes/origin/feature"), head);

    // Publishing to another remote than the sync remote is refused.
    git(&work, &["switch", "-q", "-c", "second"]);
    assert_eq!(
        manual(
            &work,
            &SyncOp::Publish {
                remote: "fork".to_owned()
            }
        ),
        SyncOutcome::Refused(SyncRefusal::NotSyncRemote)
    );
    assert!(!has_ref(&fork, "refs/heads/second"));

    // The only remote is the sync remote, whatever its name.
    git(&work, &["remote", "remove", "fork"]);
    git(&work, &["remote", "rename", "origin", "upstream"]);
    git(&work, &["switch", "-q", "-c", "third"]);
    assert_eq!(
        manual(
            &work,
            &SyncOp::Publish {
                remote: "upstream".to_owned()
            }
        ),
        SyncOutcome::Done
    );
    assert_eq!(git(&work, &["config", "branch.third.remote"]), "upstream");

    // Several remotes and none is origin.
    git(&work, &["remote", "rename", "upstream", "a"]);
    git(&work, &["remote", "add", "b", &daemon.url("fork.git")]);
    git(&work, &["switch", "-q", "-c", "fourth"]);
    for op in [
        SyncOp::Publish {
            remote: "a".to_owned(),
        },
        SyncOp::Fetch,
    ] {
        assert_eq!(
            manual(&work, &op),
            SyncOutcome::Refused(SyncRefusal::AmbiguousRemote),
            "{op:?}"
        );
    }
    assert!(!has_ref(&upstream, "refs/heads/fourth"));
}

#[test]
fn a_detached_head_or_a_branch_without_upstream_has_nothing_to_pull_or_push() {
    if isolated("a_detached_head_or_a_branch_without_upstream_has_nothing_to_pull_or_push") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (_upstream, work) = served_pair(base, |name| daemon.url(name));
    git(&work, &["switch", "-q", "-c", "lonely"]);
    for op in [SyncOp::Pull, SyncOp::Push] {
        assert_eq!(
            manual(&work, &op),
            SyncOutcome::Refused(SyncRefusal::NoUpstream),
            "{op:?}"
        );
    }
    // Fetch still has a sync remote: origin.
    assert_eq!(manual(&work, &SyncOp::Fetch), SyncOutcome::Done);
    // An upstream that is not a named remote.
    git(
        &work,
        &["config", "branch.lonely.remote", "https://h.example/x.git"],
    );
    git(&work, &["config", "branch.lonely.merge", "refs/heads/main"]);
    for op in [SyncOp::Fetch, SyncOp::Pull, SyncOp::Push] {
        assert_eq!(
            manual(&work, &op),
            SyncOutcome::Refused(SyncRefusal::ForeignUpstream),
            "{op:?}"
        );
    }
    git(&work, &["switch", "-q", "--detach", "HEAD"]);
    for op in [SyncOp::Fetch, SyncOp::Pull, SyncOp::Push] {
        assert_eq!(
            manual(&work, &op),
            SyncOutcome::Refused(SyncRefusal::NoUpstream),
            "{op:?}"
        );
    }
}

// ------------------------------------------- Hardened git network operations

/// A program that leaves `<base>/markers/<name>` behind and then runs
/// `then` with its arguments.
fn spy(base: &Path, name: &str, then: &str) -> PathBuf {
    let program = marker(base, name);
    fs::write(
        &program,
        format!(
            "#!/bin/sh\ntouch '{}'\nexec {then} \"$@\"\n",
            base.join("markers").join(name).display()
        ),
    )
    .unwrap();
    program
}

#[test]
fn hooks_never_run() {
    if isolated("hooks_never_run") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    for hook in [
        "pre-push",
        "post-merge",
        "reference-transaction",
        "post-checkout",
    ] {
        fs::copy(marker(base, hook), work.join(".git/hooks").join(hook)).unwrap();
    }
    let program = |name: &str| marker(base, name).to_str().unwrap().to_owned();
    for (key, value) in [
        ("hook.spy.event", "reference-transaction".to_owned()),
        ("hook.spy.command", program("config-hook")),
        ("core.fsmonitor", program("fsmonitor")),
    ] {
        git(&work, &["config", "--add", key, &value]);
    }
    // A repository the inherited `GIT_DIR` would redirect git to, and a remote
    // the inherited `GIT_CONFIG_PARAMETERS` would send it to.
    let decoy = base.join("decoy.git");
    git(base, &["init", "-q", "--bare", decoy.to_str().unwrap()]);
    let inherited = |op: SyncOp| {
        std::env::set_var("GIT_DIR", &decoy);
        std::env::set_var(
            "GIT_CONFIG_PARAMETERS",
            "'remote.origin.url'='git://127.0.0.1:9/nowhere.git'",
        );
        let outcome = manual(&work, &op);
        std::env::remove_var("GIT_DIR");
        std::env::remove_var("GIT_CONFIG_PARAMETERS");
        outcome
    };
    let theirs = push_from_elsewhere(base, &upstream, "b.txt", "two\n");

    assert_eq!(inherited(SyncOp::Fetch), SyncOutcome::Done);
    assert_eq!(rev(&work, "refs/remotes/origin/main"), theirs);
    assert_eq!(inherited(SyncOp::Pull), SyncOutcome::Done);
    assert_eq!(rev(&work, "HEAD"), theirs);
    // The fixture's own commit runs without the repository's hooks.
    fs::write(work.join("c.txt"), "three\n").unwrap();
    git(
        &work,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "hook.spy.enabled=false",
            "-c",
            "core.fsmonitor=false",
            "add",
            "c.txt",
        ],
    );
    git(
        &work,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "hook.spy.enabled=false",
            "-c",
            "core.fsmonitor=false",
            "commit",
            "-q",
            "-m",
            "three",
        ],
    );
    assert_eq!(inherited(SyncOp::Push), SyncOutcome::Done);
    assert_eq!(rev(&upstream, "main"), rev(&work, "HEAD"));
    // The deletion of a branch on the remote is a push like it, waited for
    // after its soft deadline and never killed.
    git(&upstream, &["branch", "old", "main"]);
    let pending = std::cell::Cell::new(0);
    let deleted = runner().write_branch_with(
        &work,
        &BranchWrite::DeleteRemote {
            remote: "origin".into(),
            name: "old".into(),
        },
        &WriteControl {
            soft_deadline: Some(Duration::ZERO),
            on_pending: Some(&|| pending.set(pending.get() + 1)),
            abort: None,
        },
    );
    assert_eq!(deleted, BranchOutcome::Done);
    assert_eq!(pending.get(), 1);
    assert!(!has_ref(&upstream, "refs/heads/old"));
    assert!(has_ref(&upstream, "refs/heads/main"));
    assert!(!has_ref(&decoy, "refs/remotes/origin/main"));
    assert!(markers(base).is_empty(), "{:?}", markers(base));
}

#[test]
fn option_like_names_are_refused() {
    if isolated("option_like_names_are_refused") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (_upstream, work) = served_pair(base, |name| daemon.url(name));
    let program = marker(base, "receive");
    git(
        &work,
        &[
            "config",
            "branch.main.remote",
            &format!("--receive-pack={}", program.display()),
        ],
    );
    // Not a configured remote: a foreign upstream, never an operand.
    for op in [SyncOp::Fetch, SyncOp::Pull, SyncOp::Push] {
        assert_eq!(
            manual(&work, &op),
            SyncOutcome::Refused(SyncRefusal::ForeignUpstream),
            "{op:?}"
        );
    }
    git(&work, &["config", "branch.main.remote", "origin"]);
    git(
        &work,
        &[
            "config",
            "branch.main.merge",
            &format!("--receive-pack={}", program.display()),
        ],
    );
    for op in [SyncOp::Pull, SyncOp::Push] {
        assert_eq!(
            manual(&work, &op),
            SyncOutcome::Refused(SyncRefusal::InvalidName),
            "{op:?}"
        );
    }
    git(&work, &["config", "branch.main.merge", "refs/heads/main"]);
    // A remote named like an option.
    let url = git(&work, &["config", "remote.origin.url"]);
    git(&work, &["remote", "remove", "origin"]);
    git(&work, &["config", "remote.-x.url", &url]);
    git(
        &work,
        &[
            "config",
            "remote.-x.fetch",
            "+refs/heads/*:refs/remotes/-x/*",
        ],
    );
    git(&work, &["config", "branch.main.remote", "-x"]);
    git(&work, &["config", "branch.main.merge", "refs/heads/main"]);
    for op in [
        SyncOp::Fetch,
        SyncOp::Pull,
        SyncOp::Push,
        SyncOp::Publish {
            remote: "-x".to_owned(),
        },
    ] {
        assert_eq!(
            manual(&work, &op),
            SyncOutcome::Refused(SyncRefusal::InvalidName),
            "{op:?}"
        );
    }
    assert!(markers(base).is_empty(), "{:?}", markers(base));
}

/// `ssh-agent` on a socket of `sshd`'s folder holding the `locked` key, set as
/// `SSH_AUTH_SOCK` of this process.
fn agent_with_the_locked_key(sshd: &Sshd) -> Server {
    let socket = sshd.root.join("agent.sock");
    let agent = Server(
        Command::new("ssh-agent")
            .arg("-D")
            .arg("-a")
            .arg(&socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    while !socket.exists() {
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(20));
    }
    let askpass = sshd.root.join("askpass");
    fs::write(&askpass, "#!/bin/sh\necho sesame\n").unwrap();
    fs::set_permissions(&askpass, fs::Permissions::from_mode(0o755)).unwrap();
    let added = Command::new("ssh-add")
        .arg(sshd.root.join("locked"))
        .env("SSH_AUTH_SOCK", &socket)
        .env("SSH_ASKPASS", &askpass)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("DISPLAY", ":0")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    std::env::set_var("SSH_AUTH_SOCK", &socket);
    agent
}

#[test]
fn repository_and_user_settings_apply_over_ssh() {
    if skipped(
        "repository_and_user_settings_apply_over_ssh",
        &[sshd_missing],
    ) || isolated("repository_and_user_settings_apply_over_ssh")
    {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let sshd = Sshd::start(base);
    let served = base.join("served");
    let (upstream, work) = served_pair(base, |name| sshd.url(&served.join(name)));
    // The key needs a passphrase; only the agent holds it unlocked.
    let _agent = agent_with_the_locked_key(&sshd);
    let config = sshd.client_config("client_config", "locked", "known_hosts", "");
    // The repository's own SSH command is the one git runs.
    global(&[
        "core.sshCommand",
        marker(base, "global-ssh").to_str().unwrap(),
    ]);
    let command = spy(base, "repository-ssh", "ssh");
    git(
        &work,
        &[
            "config",
            "core.sshCommand",
            &format!("{} -F {}", command.display(), config.display()),
        ],
    );
    let theirs = push_from_elsewhere(base, &upstream, "b.txt", "two\n");

    assert_eq!(manual(&work, &SyncOp::Fetch), SyncOutcome::Done);
    assert_eq!(rev(&work, "refs/remotes/origin/main"), theirs);
    assert_eq!(manual(&work, &SyncOp::Pull), SyncOutcome::Done);
    let mine = commit(&work, "c.txt", "three\n");
    assert_eq!(manual(&work, &SyncOp::Push), SyncOutcome::Done);
    assert_eq!(rev(&upstream, "main"), mine);
    assert_eq!(markers(base), ["repository-ssh"]);
}

#[test]
fn repository_and_user_settings_apply_over_https() {
    if skipped(
        "repository_and_user_settings_apply_over_https",
        &[https_missing],
    ) || isolated("repository_and_user_settings_apply_over_https")
    {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let served = base.join("served");
    fs::create_dir_all(&served).unwrap();
    let https = Https::start(base, &served);
    https.trust_globally();
    let (upstream, work) = served_pair(base, |name| https.url(&format!("auth/{name}")));
    // The user's own credential helper knows the password.
    fs::write(
        home().join("credentials"),
        format!("https://made:sesame@127.0.0.1:{}\n", https.port),
    )
    .unwrap();
    global_add(
        "credential.helper",
        &format!("store --file={}", home().join("credentials").display()),
    );
    let theirs = push_from_elsewhere(base, &upstream, "b.txt", "two\n");

    assert_eq!(manual(&work, &SyncOp::Fetch), SyncOutcome::Done);
    assert_eq!(rev(&work, "refs/remotes/origin/main"), theirs);
    assert_eq!(manual(&work, &SyncOp::Pull), SyncOutcome::Done);
    let mine = commit(&work, "c.txt", "three\n");
    assert_eq!(manual(&work, &SyncOp::Push), SyncOutcome::Done);
    assert_eq!(rev(&upstream, "main"), mine);

    // Without the user's helper, the repository's own helper answers.
    fs::remove_file(home().join("credentials")).unwrap();
    git(
        &home(),
        &[
            "config",
            "--global",
            "--unset-all",
            "credential.helper",
            "^store ",
        ],
    );
    let helper = marker(base, "repository-helper");
    fs::write(
        &helper,
        format!(
            "#!/bin/sh\ntouch '{}'\n[ \"$1\" = get ] && printf 'username=made\\npassword=sesame\\n'\nexit 0\n",
            base.join("markers/repository-helper").display()
        ),
    )
    .unwrap();
    git(
        &work,
        &["config", "credential.helper", helper.to_str().unwrap()],
    );
    let theirs = push_from_elsewhere(base, &upstream, "d.txt", "four\n");
    assert_eq!(manual(&work, &SyncOp::Pull), SyncOutcome::Done);
    assert_eq!(rev(&work, "HEAD"), theirs);
    let mine = commit(&work, "e.txt", "five\n");
    assert_eq!(manual(&work, &SyncOp::Push), SyncOutcome::Done);
    assert_eq!(rev(&upstream, "main"), mine);
    assert_eq!(markers(base), ["repository-helper"]);
}

#[test]
fn a_file_remote_fetches_and_pushes() {
    if isolated("a_file_remote_fetches_and_pushes") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let served = base.join("served");
    let (upstream, work) = served_pair(base, |name| {
        format!("file://{}", served.join(name).display())
    });
    let theirs = push_from_elsewhere(base, &upstream, "b.txt", "two\n");

    assert_eq!(manual(&work, &SyncOp::Fetch), SyncOutcome::Done);
    assert_eq!(rev(&work, "refs/remotes/origin/main"), theirs);
    assert_eq!(manual(&work, &SyncOp::Pull), SyncOutcome::Done);
    let mine = commit(&work, "c.txt", "three\n");
    assert_eq!(manual(&work, &SyncOp::Push), SyncOutcome::Done);
    assert_eq!(rev(&upstream, "main"), mine);
}

/// Set in the copy of a test that [`on_a_terminal`] runs on a terminal.
const TERMINAL_ENV: &str = "MADE_SYNC_TEST_ON_A_TERMINAL";

/// Run the test called `name` again, in this isolated child, under `script`,
/// which gives it a pseudo-terminal as its controlling terminal, as Made has
/// when started from a terminal; nothing is ever typed into it. Returns `true`
/// here, after that copy passed without any prompt reaching the terminal;
/// `false` in that copy, which runs the test.
fn on_a_terminal(name: &str) -> bool {
    if std::env::var_os(TERMINAL_ENV).is_some() {
        assert!(
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty")
                .is_ok(),
            "the test runs with a controlling terminal"
        );
        return false;
    }
    let (output, ended) = terminal_output(
        under_script(
            std::env::current_exe().unwrap().to_str().unwrap(),
            &["--exact", name, "--nocapture", "--test-threads=1"],
        )
        .env(TERMINAL_ENV, "1"),
        Duration::from_secs(120),
    )
    .unwrap();
    let shown = String::from_utf8_lossy(&output);
    assert!(ended, "the test waited on its terminal: {shown}");
    assert!(shown.contains("1 passed"), "{shown}");
    for prompt in [
        "passphrase",
        "Password",
        "Username",
        "yes/no",
        "fingerprint",
        "authenticity",
    ] {
        assert!(
            !shown.contains(prompt),
            "{prompt} reached the terminal: {shown}"
        );
    }
    true
}

/// `program` with `args` under `script`, which gives it a pseudo-terminal as
/// its controlling terminal and copies what it writes there to its output.
/// BSD `script` takes the command after the transcript file, util-linux
/// `script` takes it as one shell command after `-c`.
fn under_script(program: &str, args: &[&str]) -> Command {
    let util_linux = Command::new("script")
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("util-linux"));
    let mut command = Command::new("script");
    command.arg("-q");
    if util_linux {
        let line = std::iter::once(program)
            .chain(args.iter().copied())
            .map(|word| format!("'{}'", word.replace('\'', r"'\''")))
            .collect::<Vec<_>>()
            .join(" ");
        command.args(["-c", &line, "/dev/null"]);
    } else {
        command.arg("/dev/null").arg(program).args(args);
    }
    command
}

/// What `command` (from [`under_script`]) wrote to its terminal, and whether
/// it ended within `limit`; it is killed after that, as a prompt waiting for
/// an answer would never end.
fn terminal_output(command: &mut Command, limit: Duration) -> std::io::Result<(Vec<u8>, bool)> {
    let mut child = command
        // Kept open and never written: a prompt would wait for ever.
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child.stdout.take().unwrap();
    let reader = thread::spawn(move || {
        let mut output = Vec::new();
        let _ = stdout.read_to_end(&mut output);
        output
    });
    let start = Instant::now();
    let mut ended = true;
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            ended = false;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    drop(child.stdin.take());
    Ok((reader.join().unwrap(), ended))
}

// ------------------------------------------------------ what a test needs

/// Where the tests find the sshd they start.
const SSHD: &str = "/usr/sbin/sshd";

/// Whether the test called `name` cannot run on this machine. Each probe says
/// what is missing, if anything; the first answer is printed and the test
/// returns early. Probes run once, in the parent process of the test, before
/// [`isolated`]: never in its isolated child, whose output nobody sees.
fn skipped(name: &str, probes: &[fn() -> Option<String>]) -> bool {
    if std::env::var_os(isolated_home::CHILD_ENV).is_some() {
        return false;
    }
    for probe in probes {
        if let Some(missing) = probe() {
            eprintln!("skipping {name}: {missing}");
            return true;
        }
    }
    false
}

fn sshd_missing() -> Option<String> {
    (!Path::new(SSHD).exists()).then(|| format!("no sshd at {SSHD}"))
}

/// Whether `script` gives its command a controlling terminal here.
fn terminal_missing() -> Option<String> {
    let mut command = under_script("/bin/sh", &["-c", ": 3<>/dev/tty && echo made-terminal-ok"]);
    command.env_remove("ENV").env_remove("BASH_ENV");
    match terminal_output(&mut command, Duration::from_secs(20)) {
        Err(error) => Some(format!("`script` does not run: {error}")),
        Ok((output, _)) if String::from_utf8_lossy(&output).contains("made-terminal-ok") => None,
        Ok((output, _)) => Some(format!(
            "`script` gives no controlling terminal: {}",
            String::from_utf8_lossy(&output).trim()
        )),
    }
}

/// Whether git trusts the test CA as the tests trust it: a one-off
/// `git ls-remote` of an empty repository on the test server, in a home of its
/// own, never the developer's.
fn https_missing() -> Option<String> {
    let base = tempfile::tempdir_in("/tmp").unwrap();
    let base = base.path();
    let served = base.join("served");
    fs::create_dir_all(&served).unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .env("HOME", base)
            .env("XDG_CONFIG_HOME", base.join("config"))
            .env_remove("GIT_CONFIG_GLOBAL")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let init = git(&[
        "init",
        "-q",
        "--bare",
        served.join("probe.git").to_str().unwrap(),
    ]);
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let https = Https::start(base, &served);
    let probe = git(&[
        "-c",
        &format!("http.sslCAInfo={}", https.ca.display()),
        "-c",
        "credential.helper=",
        "ls-remote",
        &https.url("probe.git"),
    ]);
    (!probe.status.success()).then(|| {
        format!(
            "git does not trust the test CA over HTTPS: {}",
            String::from_utf8_lossy(&probe.stderr).trim()
        )
    })
}

#[test]
fn nothing_prompts_over_https() {
    if skipped(
        "nothing_prompts_over_https",
        &[https_missing, terminal_missing],
    ) || isolated("nothing_prompts_over_https")
        || on_a_terminal("nothing_prompts_over_https")
    {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let served = base.join("served");
    fs::create_dir_all(&served).unwrap();
    let https = Https::start(base, &served);
    https.trust_globally();
    let (_upstream, work) = served_pair(base, |name| https.url(&format!("auth/{name}")));
    global(&[
        "core.askPass",
        marker(base, "global-askpass").to_str().unwrap(),
    ]);
    std::env::set_var("GIT_ASKPASS", marker(base, "env-git-askpass"));
    std::env::set_var("SSH_ASKPASS", marker(base, "env-ssh-askpass"));
    std::env::set_var("SSH_ASKPASS_REQUIRE", "force");
    std::env::set_var("DISPLAY", ":0");
    commit(&work, "b.txt", "two\n");

    for outcome in [
        manual(&work, &SyncOp::Fetch),
        automatic(&work, &SyncOp::Fetch),
        manual(&work, &SyncOp::Push),
    ] {
        assert_eq!(
            failed_kind(&outcome),
            Some(SyncFailureKind::Credential),
            "{outcome:?}"
        );
    }
    assert!(markers(base).is_empty(), "{:?}", markers(base));
}

#[test]
fn nothing_prompts_over_ssh() {
    if skipped(
        "nothing_prompts_over_ssh",
        &[sshd_missing, terminal_missing],
    ) || isolated("nothing_prompts_over_ssh")
        || on_a_terminal("nothing_prompts_over_ssh")
    {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let sshd = Sshd::start(base);
    let served = base.join("served");
    let (_upstream, work) = served_pair(base, |name| sshd.url(&served.join(name)));
    std::env::remove_var("SSH_AUTH_SOCK");
    std::env::set_var("SSH_ASKPASS", marker(base, "env-ssh-askpass"));
    std::env::set_var("SSH_ASKPASS_REQUIRE", "force");
    std::env::set_var("DISPLAY", ":0");
    commit(&work, "b.txt", "two\n");

    // A key that needs a passphrase, and no agent.
    let locked = sshd.client_config("locked_config", "locked", "known_hosts", "");
    global(&["core.sshCommand", &format!("ssh -F {}", locked.display())]);
    for outcome in [
        manual(&work, &SyncOp::Fetch),
        automatic(&work, &SyncOp::Fetch),
        manual(&work, &SyncOp::Push),
    ] {
        assert_eq!(
            failed_kind(&outcome),
            Some(SyncFailureKind::Credential),
            "{outcome:?}"
        );
    }

    // An unknown host key, and a configuration that asks before accepting it.
    let unknown = sshd.client_config(
        "unknown_config",
        "client",
        "empty_known_hosts",
        "  StrictHostKeyChecking ask\n",
    );
    global(&["core.sshCommand", &format!("ssh -F {}", unknown.display())]);
    for outcome in [
        manual(&work, &SyncOp::Fetch),
        automatic(&work, &SyncOp::Fetch),
        manual(&work, &SyncOp::Push),
    ] {
        assert_eq!(
            failed_kind(&outcome),
            Some(SyncFailureKind::Credential),
            "{outcome:?}"
        );
    }
    assert_eq!(
        fs::read_to_string(sshd.root.join("empty_known_hosts")).unwrap(),
        ""
    );
    assert!(!home().join(".ssh/known_hosts").exists());
    assert!(markers(base).is_empty(), "{:?}", markers(base));
}

/// OpenSSH before 8.4 ignores `SSH_ASKPASS_REQUIRE=never` and runs
/// `SSH_ASKPASS` when it has a display and no terminal. A stand-in for such an
/// ssh records what it would run, and runs it.
#[test]
fn an_old_ssh_finds_only_an_askpass_that_fails() {
    if isolated("an_old_ssh_finds_only_an_askpass_that_fails") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let served = base.join("served");
    let (_upstream, work) = served_pair(base, |name| {
        format!("ssh://127.0.0.1{}", served.join(name).display())
    });
    let record = base.join("askpass");
    let old_ssh = base.join("old-ssh");
    fs::write(
        &old_ssh,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"${{SSH_ASKPASS-unset}}\" > '{record}'\n\"$SSH_ASKPASS\" 'Enter passphrase' && echo answered >> '{record}'\nexit 255\n",
            record = record.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&old_ssh, fs::Permissions::from_mode(0o755)).unwrap();
    git(
        &work,
        &["config", "core.sshCommand", old_ssh.to_str().unwrap()],
    );
    std::env::set_var("SSH_ASKPASS", marker(base, "env-ssh-askpass"));
    std::env::set_var("DISPLAY", ":0");

    let outcome = manual(&work, &SyncOp::Fetch);

    assert!(failed_kind(&outcome).is_some(), "{outcome:?}");
    let recorded = fs::read_to_string(&record).unwrap();
    let askpass = recorded.lines().next().unwrap();
    assert!(Path::new(askpass).is_absolute(), "{recorded}");
    assert!(!recorded.contains("answered"), "{recorded}");
    assert!(markers(base).is_empty(), "{:?}", markers(base));
}

/// Made has no console on Windows: every process the runner starts, not only
/// those of a sync operation, is kept from opening a console window. Checked
/// in the source, as the flag has no effect elsewhere.
#[test]
fn every_runner_process_hides_its_console() {
    let source = include_str!("../src/git.rs");
    let body = source
        .split_once("pub(crate) fn spawn_with_env(")
        .unwrap()
        .1
        .split_once("\n    }\n")
        .unwrap()
        .0;
    assert!(
        body.contains("\n        made_platform::hide_console_window(&mut process);\n"),
        "unconditional in the runner"
    );
}

#[test]
fn credentials_stay_out_of_messages() {
    if skipped("credentials_stay_out_of_messages", &[https_missing])
        || isolated("credentials_stay_out_of_messages")
    {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let served = base.join("served");
    fs::create_dir_all(&served).unwrap();
    let https = Https::start(base, &served);
    https.trust_globally();
    let (_upstream, work) = served_pair(base, |_| {
        format!(
            "https://made:sesame@127.0.0.1:{}/echo/upstream.git",
            https.port
        )
    });

    let outcome = manual(&work, &SyncOp::Fetch);

    let text = format!("{outcome:?}");
    assert!(failed_kind(&outcome).is_some(), "{text}");
    assert!(
        message(&outcome).contains("https://127.0.0.1/echo"),
        "{text}"
    );
    assert!(
        !text.contains("sesame") && !text.contains("made:"),
        "{text}"
    );
}

#[test]
fn the_child_environment_drops_askpass_and_tracing_only() {
    if skipped(
        "the_child_environment_drops_askpass_and_tracing_only",
        &[https_missing],
    ) || isolated("the_child_environment_drops_askpass_and_tracing_only")
    {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let served = base.join("served");
    fs::create_dir_all(&served).unwrap();
    let https = Https::start(base, &served);
    let (_upstream, work) = served_pair(base, |name| https.url(&format!("auth/{name}")));
    fs::write(
        home().join("credentials"),
        format!("https://made:sesame@127.0.0.1:{}\n", https.port),
    )
    .unwrap();
    global_add(
        "credential.helper",
        &format!("store --file={}", home().join("credentials").display()),
    );
    commit(&work, "b.txt", "two\n");
    // The user's TLS variables apply as in a terminal: the test CA is trusted
    // only through the environment.
    std::env::set_var("GIT_SSL_CAINFO", &https.ca);
    std::env::set_var("GIT_TRACE", base.join("trace"));
    std::env::set_var("GIT_TRACE_CURL", base.join("trace-curl"));
    std::env::set_var("GIT_TRACE2_EVENT", base.join("trace2"));
    std::env::set_var("GIT_CURL_VERBOSE", "1");
    std::env::set_var("GIT_ASKPASS", marker(base, "env-git-askpass"));
    std::env::set_var("SSH_ASKPASS", marker(base, "env-ssh-askpass"));

    assert_eq!(manual(&work, &SyncOp::Fetch), SyncOutcome::Done);
    assert_eq!(manual(&work, &SyncOp::Push), SyncOutcome::Done);
    for trace in ["trace", "trace-curl", "trace2"] {
        assert!(!base.join(trace).exists(), "{trace}");
    }

    // Without the stored password nothing asks, through the environment's
    // askpass programs either.
    fs::remove_file(home().join("credentials")).unwrap();
    let outcome = manual(&work, &SyncOp::Fetch);
    assert_eq!(
        failed_kind(&outcome),
        Some(SyncFailureKind::Credential),
        "{outcome:?}"
    );
    assert!(!message(&outcome).contains("Authorization"), "{outcome:?}");
    assert!(markers(base).is_empty(), "{:?}", markers(base));
}

// ------------------------------------------------------------- lifetime

/// A server that accepts and then says nothing for `silence`.
fn silent_server(silence: Duration) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut stream = stream;
                thread::sleep(silence);
                let mut sink = [0_u8; 1];
                let _ = stream.set_nonblocking(true);
                let _ = stream.read(&mut sink);
            });
        }
    });
    port
}

#[test]
fn an_automatic_fetch_is_stopped_at_its_bound_and_a_manual_one_is_not() {
    if isolated("an_automatic_fetch_is_stopped_at_its_bound_and_a_manual_one_is_not") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (_upstream, work) = served_pair(base, |name| daemon.url(name));
    assert_eq!(AUTOMATIC_FETCH_BOUND, Duration::from_secs(120));

    let port = silent_server(Duration::from_secs(600));
    git(
        &work,
        &[
            "remote",
            "set-url",
            "origin",
            &format!("git://127.0.0.1:{port}/x.git"),
        ],
    );
    let start = Instant::now();
    let outcome = runner().sync(
        &work,
        &SyncOp::Fetch,
        &SyncControl {
            kill_after: Some(Duration::from_secs(2)),
            ..SyncControl::default()
        },
    );
    assert_eq!(
        failed_kind(&outcome),
        Some(SyncFailureKind::Network),
        "{outcome:?}"
    );
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );

    // A manual fetch outlives the runner's own deadline.
    let port = silent_server(Duration::from_secs(4));
    git(
        &work,
        &[
            "remote",
            "set-url",
            "origin",
            &format!("git://127.0.0.1:{port}/x.git"),
        ],
    );
    let short = GitRunner::with_limits(
        "git",
        GitLimits {
            deadline: Some(Duration::from_secs(1)),
            max_output_bytes: None,
        },
    );
    let start = Instant::now();
    let outcome = short.sync(&work, &SyncOp::Fetch, &SyncControl::default());
    assert!(failed_kind(&outcome).is_some(), "{outcome:?}");
    assert!(
        start.elapsed() >= Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn a_push_goes_to_the_first_merge_branch() {
    if isolated("a_push_goes_to_the_first_merge_branch") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    git(&upstream, &["branch", "second", "main"]);
    let before = rev(&upstream, "second");
    git(
        &work,
        &["config", "--add", "branch.main.merge", "refs/heads/second"],
    );
    let mine = commit(&work, "b.txt", "two\n");

    assert_eq!(manual(&work, &SyncOp::Push), SyncOutcome::Done);
    assert_eq!(rev(&upstream, "main"), mine);
    assert_eq!(rev(&upstream, "second"), before);
}

/// `=` would end the key of `-c remote.<name>.tagopt=--no-tags` and let the
/// remote fetch every tag; `:` in the upstream branch would name another
/// destination for the push.
#[test]
fn names_with_equals_or_colon_are_refused() {
    if isolated("names_with_equals_or_colon_are_refused") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    git(&upstream, &["tag", "v1", "main"]);
    assert!(!has_ref(&work, "refs/tags/v1"));
    git(&work, &["remote", "rename", "origin", "a=b"]);
    git(&work, &["config", "remote.a=b.tagOpt", "--tags"]);
    for op in [SyncOp::Fetch, SyncOp::Pull, SyncOp::Push] {
        assert_eq!(
            manual(&work, &op),
            SyncOutcome::Refused(SyncRefusal::InvalidName),
            "{op:?}"
        );
    }
    assert!(!has_ref(&work, "refs/tags/v1"));

    git(&work, &["remote", "rename", "a=b", "origin"]);
    git(
        &work,
        &[
            "config",
            "branch.main.merge",
            "refs/heads/main:refs/heads/evil",
        ],
    );
    commit(&work, "b.txt", "two\n");
    assert_eq!(
        manual(&work, &SyncOp::Push),
        SyncOutcome::Refused(SyncRefusal::InvalidName)
    );
    assert!(!has_ref(&upstream, "refs/heads/evil"));
}

/// Git allows `=` in branch names; only a remote name goes into a `-c` key.
#[test]
fn a_branch_named_with_equals_syncs_normally() {
    if isolated("a_branch_named_with_equals_syncs_normally") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    git(&work, &["switch", "-q", "-c", "release=1"]);
    let mine = commit(&work, "r.txt", "release\n");
    assert_eq!(
        manual(
            &work,
            &SyncOp::Publish {
                remote: "origin".to_owned()
            }
        ),
        SyncOutcome::Done
    );
    assert_eq!(rev(&upstream, "refs/heads/release=1"), mine);
    let other = base.join("other-release");
    git(
        base,
        &[
            "clone",
            "-q",
            "-b",
            "release=1",
            upstream.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    let theirs = commit(&other, "s.txt", "theirs\n");
    git(&other, &["push", "-q", "origin", "release=1"]);
    assert_eq!(manual(&work, &SyncOp::Fetch), SyncOutcome::Done);
    assert_eq!(manual(&work, &SyncOp::Pull), SyncOutcome::Done);
    assert_eq!(rev(&work, "HEAD"), theirs);
    let again = commit(&work, "t.txt", "again\n");
    assert_eq!(manual(&work, &SyncOp::Push), SyncOutcome::Done);
    assert_eq!(rev(&upstream, "refs/heads/release=1"), again);
}

#[test]
fn a_tag_named_like_the_branch_does_not_hide_its_upstream() {
    if isolated("a_tag_named_like_the_branch_does_not_hide_its_upstream") {
        return;
    }
    let base = tempdir();
    let base = base.path();
    let daemon = Daemon::start(&base.join("served"));
    let (upstream, work) = served_pair(base, |name| daemon.url(name));
    git(&work, &["tag", "main"]);
    let theirs = push_from_elsewhere(base, &upstream, "b.txt", "two\n");

    assert_eq!(manual(&work, &SyncOp::Pull), SyncOutcome::Done);
    assert_eq!(rev(&work, "HEAD"), theirs);
    let mine = commit(&work, "c.txt", "three\n");
    assert_eq!(manual(&work, &SyncOp::Push), SyncOutcome::Done);
    assert_eq!(rev(&upstream, "refs/heads/main"), mine);
}
