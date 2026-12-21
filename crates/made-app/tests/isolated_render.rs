//! The drawing process of the app, with the real executable: what it is given,
//! when it is refused, how many there are, and that none is left.
//!
//! The program is set once per process, so every test that sets one, or sets
//! none, runs in a process of its own.

mod drawing_processes;
mod in_child;
mod isolated_home;

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use in_child::in_child;
use isolated_home::bounded_child;
use made_app::isolated_render::{set_program, CHILD_ARGUMENT};
use made_app::media_view::render_svg;

#[cfg(unix)]
use {
    drawing_processes::{children, wait_for_children},
    eframe::egui,
    made_app::media_view::MediaView,
    made_app::rendered_images::{root_reader, DocumentImages, ImageService},
    made_app::rendered_view::{MarkupKind, RenderedParams, RenderedView},
    made_explorer::media::MediaLoader,
    made_explorer::paths::PathGuard,
    made_explorer::root_switch::RootGeneration,
    made_platform::Platform,
    std::path::PathBuf,
    std::sync::Arc,
};

const PROGRAM: &str = env!("CARGO_BIN_EXE_made-app");
const GOOD: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"20\"><rect width=\"40\" height=\"20\" fill=\"#cc2222\"/></svg>";

/// An SVG that is drawn until its time is over.
fn stuck() -> String {
    let patterns: String = (0..12)
        .map(|at| {
            let next = at + 1;
            let uses = format!("<rect width=\"9\" height=\"9\" fill=\"url(#p{next})\"/>").repeat(10);
            format!("<pattern id=\"p{at}\" width=\"10\" height=\"10\" patternUnits=\"userSpaceOnUse\">{uses}</pattern>")
        })
        .collect();
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"100\">{patterns}<pattern id=\"p12\" width=\"9\" height=\"9\" patternUnits=\"userSpaceOnUse\"><rect width=\"9\" height=\"9\"/></pattern><rect width=\"90\" height=\"90\" fill=\"url(#p0)\"/></svg>")
}

#[test]
fn a_good_svg_gives_the_picture_that_was_asked_for() {
    if in_child("a_good_svg_gives_the_picture_that_was_asked_for") {
        return;
    }
    set_program(PROGRAM.into());
    let image = render_svg(GOOD).unwrap();
    assert_eq!((image.width, image.height), (40, 20));
    assert_eq!(image.rgba()[..4], [0xcc, 0x22, 0x22, 0xff]);
    // Again and again, each by a process of its own.
    for _ in 0..5 {
        assert!(render_svg(GOOD).is_ok());
    }
    #[cfg(unix)]
    wait_for_children(Duration::from_secs(1), |count| count == 0);
}

#[test]
fn another_argument_beside_it_is_refused_and_no_input_is_no_request() {
    if isolated_home::isolated("another_argument_beside_it_is_refused_and_no_input_is_no_request") {
        return;
    }
    for arguments in [
        &[CHILD_ARGUMENT, "more"][..],
        &["more", CHILD_ARGUMENT][..],
        &["--render-child=1"][..],
    ] {
        let output = Command::new(PROGRAM)
            .args(arguments)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        assert!(!output.stdout.starts_with(b"MDRW"), "{arguments:?}");
    }
    // However soon its input ends, it says hello first.
    for _ in 0..20 {
        let output = Command::new(PROGRAM)
            .arg(CHILD_ARGUMENT)
            .env_clear()
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.stdout.starts_with(b"MDRW"), "it says hello");
        assert_eq!(output.stdout.len(), 40, "and nothing more");
        assert_eq!(output.status.code(), Some(72));
    }
    let usage = Command::new(PROGRAM).arg("--help").output().unwrap();
    let usage = String::from_utf8_lossy(&usage.stdout).into_owned();
    assert!(
        usage.contains("--update") && !usage.contains("render"),
        "{usage}"
    );
}

/// What `render_svg` says with `program` as the drawing program.
fn reason_with(program: &Path) -> String {
    set_program(program.to_path_buf());
    let begun = Instant::now();
    let reason = render_svg(GOOD).expect_err("nothing is drawn");
    assert!(begun.elapsed() < Duration::from_secs(12));
    reason
}

#[test]
fn an_unset_program_draws_nothing() {
    if in_child("an_unset_program_draws_nothing") {
        return;
    }
    let reason = render_svg(GOOD).expect_err("nothing is drawn");
    assert!(reason.contains("cannot be started"), "{reason}");
}

#[test]
fn a_missing_program_is_unavailable() {
    if in_child("a_missing_program_is_unavailable") {
        return;
    }
    let reason = reason_with(Path::new("/no/such/made"));
    assert!(reason.contains("cannot be started"), "{reason}");
}

/// A program that does what `script` says.
#[cfg(unix)]
fn script(dir: &Path, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("program");
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[test]
#[cfg(unix)]
fn a_program_that_ends_at_once_is_unavailable() {
    if in_child("a_program_that_ends_at_once_is_unavailable") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let reason = reason_with(&script(dir.path(), "exit 2"));
    assert!(reason.contains("cannot be started"), "{reason}");
}

/// A program that says the hello `magic`, `protocol`, `version` and keeps what
/// it is sent.
#[cfg(unix)]
fn other_hello(dir: &Path, protocol: &str, version: &str) -> (PathBuf, PathBuf) {
    let sent = dir.join("sent");
    let zeros = "\\000".repeat(32 - version.len());
    let body = format!(
        "printf 'MDRW{protocol}{version}{zeros}'\n/bin/cat > '{}'",
        sent.display()
    );
    (script(dir, &body), sent)
}

#[cfg(unix)]
fn assert_replaced(protocol: &str, version: &str) {
    let dir = tempfile::tempdir().unwrap();
    let (program, sent) = other_hello(dir.path(), protocol, version);
    let reason = reason_with(&program);
    assert!(reason.contains("has to be restarted"), "{reason}");
    std::thread::sleep(Duration::from_millis(100));
    let sent = std::fs::read(sent).unwrap_or_default();
    assert!(
        sent.is_empty(),
        "{} bytes of the file were sent",
        sent.len()
    );
}

#[test]
#[cfg(unix)]
fn another_version_is_a_replaced_program_and_is_sent_nothing() {
    if in_child("another_version_is_a_replaced_program_and_is_sent_nothing") {
        return;
    }
    assert_replaced("\\003\\000\\000\\000", "9.9.9");
}

#[test]
#[cfg(unix)]
fn another_protocol_is_a_replaced_program_and_is_sent_nothing() {
    if in_child("another_protocol_is_a_replaced_program_and_is_sent_nothing") {
        return;
    }
    assert_replaced("\\376\\000\\000\\000", env!("CARGO_PKG_VERSION"));
}

/// Opens and paints file views and documents, as the app does.
#[cfg(unix)]
struct Desk {
    ctx: egui::Context,
    dir: tempfile::TempDir,
}

#[cfg(unix)]
impl Desk {
    fn new() -> Self {
        Self {
            ctx: egui::Context::default(),
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.dir.path().join(name), text).unwrap();
    }

    fn view(&self, name: &str) -> MediaView {
        let loader = MediaLoader::new(self.dir.path()).unwrap();
        let mut view = MediaView::open(loader, self.dir.path().join(name));
        while view.is_loading() {
            view.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
        view
    }

    fn document(&self, service: &Arc<ImageService>, source: &str) -> RenderedView {
        let guard = PathGuard::new(self.dir.path()).unwrap();
        let path = guard.root().join("a.md");
        let mut view = RenderedView::new(MarkupKind::Markdown);
        view.set_images(DocumentImages::new(
            Arc::clone(service),
            root_reader(guard, path),
        ));
        view.set_source(source, RootGeneration::INITIAL);
        view
    }

    fn frame(&self, mut paint: impl FnMut(&mut egui::Ui)) {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 4000.0),
            )),
            ..Default::default()
        };
        self.ctx.run_ui(raw, |ui| paint(ui)).textures_delta.clear();
    }
}

#[test]
#[cfg(unix)]
fn a_drawing_process_reaches_nothing() {
    if isolated_home::isolated("a_drawing_process_reaches_nothing") {
        return;
    }
    set_program(PROGRAM.into());
    std::env::set_var("MADE_SECRET", "do-not-share");
    let home = made_platform::host_platform().home_dir().unwrap();
    let before = listing(&home);
    let desk = Desk::new();
    std::env::set_current_dir(desk.dir.path()).unwrap();
    desk.write("a.svg", &stuck());
    // A file of the workspace and a socket that Made has open.
    let _file = std::fs::File::open(desk.dir.path().join("a.svg")).unwrap();
    let _socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut view = desk.view("a.svg");
    desk.frame(|ui| {
        view.ui(ui);
    });
    wait_for_children(Duration::from_secs(5), |count| count == 1);
    let id = children()[0].to_string();
    // What it has open, as the system tells.
    let output = Command::new("lsof")
        .args(["-a", "-p", &id, "-F", "ftn"])
        .output()
        .unwrap();
    let listed = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut open = Vec::new();
    let mut folder = None;
    let mut descriptor = String::new();
    for line in listed.lines() {
        match line.split_at(1) {
            ("f", name) => descriptor = name.to_owned(),
            ("n", name) if descriptor == "cwd" => folder = Some(name.to_owned()),
            // Programs and libraries that are mapped.
            ("n", _) if matches!(descriptor.as_str(), "txt" | "mem" | "rtd" | "DEL") => {}
            ("n", name) => open.push((descriptor.clone(), name.to_owned())),
            _ => {}
        }
    }
    assert_eq!(folder.as_deref(), Some("/"), "{listed}");
    let mut descriptors: Vec<&str> = open.iter().map(|(fd, _)| fd.as_str()).collect();
    descriptors.sort_unstable();
    assert_eq!(descriptors, ["0", "1", "2"], "{listed}");
    assert!(
        !listed.contains("a.svg") && !listed.contains("TCP"),
        "{listed}"
    );
    // Its environment.
    let environment = if cfg!(target_os = "linux") {
        std::fs::read_to_string(format!("/proc/{id}/environ")).unwrap()
    } else {
        let output = Command::new("ps")
            .args(["eww", "-o", "command=", "-p", &id])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    assert!(!environment.contains("do-not-share"), "{environment}");
    for name in ["HOME=", "PATH=", "USER=", "SSH_", "XDG_"] {
        assert!(!environment.contains(name), "{environment}");
    }
    // It registered nowhere, and wrote nothing.
    assert_eq!(listing(&home), before);
    drop(view);
    wait_for_children(Duration::from_secs(1), |count| count == 0);
    assert_eq!(listing(&home), before);
}

#[cfg(unix)]
fn listing(folder: &Path) -> Vec<PathBuf> {
    let mut all = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            // The test's own temporary files.
            if path.file_name().is_some_and(|name| name == "tmp") {
                continue;
            }
            if path.is_dir() {
                folders.push(path.clone());
            }
            all.push(path);
        }
    }
    all.sort();
    all
}

#[test]
#[cfg(unix)]
fn there_are_never_more_than_three_and_none_is_left() {
    if in_child("there_are_never_more_than_three_and_none_is_left") {
        return;
    }
    set_program(PROGRAM.into());
    let desk = Desk::new();
    let mut source = String::new();
    for at in 0..8 {
        desk.write(&format!("{at}.svg"), &stuck());
        source += &format!("![a]({at}.svg)\n\n");
    }
    desk.write("view.svg", &stuck());
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../made-explorer/tests/fixtures/media/sample.ttf"),
        desk.dir.path().join("font.ttf"),
    )
    .unwrap();
    let service = ImageService::shared();
    let mut documents = [
        desk.document(&service, &source),
        desk.document(&service, &source),
    ];
    let mut views = [desk.view("view.svg"), desk.view("font.ttf")];
    let mut most = 0;
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_secs(8) {
        for document in &mut documents {
            desk.frame(|ui| {
                document.ui(ui, &RenderedParams::default());
            });
        }
        for view in &mut views {
            desk.frame(|ui| {
                view.ui(ui);
            });
        }
        most = most.max(children().len());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!((2..=3).contains(&most), "{most} at once");
    let closing = Instant::now();
    drop(documents);
    drop(views);
    wait_for_children(Duration::from_secs(1), |count| count == 0);
    eprintln!(
        "at most {most}; none left {:?} after closing",
        closing.elapsed()
    );
    // And later ones are drawn.
    let image = render_svg(GOOD).expect("a later one is drawn");
    assert_eq!(image.width, 40);
}

/// A process that draws and is killed while it does.
#[test]
#[ignore = "the process that another test kills"]
fn drawing_entry() {
    set_program(PROGRAM.into());
    // The system checks a new program at its first start, which the app had.
    render_svg(GOOD).unwrap();
    println!("<drawing>");
    let _ = render_svg(&stuck());
}

#[test]
#[cfg(unix)]
fn a_drawing_process_is_gone_after_its_app_was_killed() {
    let mut app = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "drawing_entry", "--nocapture", "--ignored"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut said = Vec::new();
    while !said.ends_with(b"<drawing>") {
        let mut byte = [0];
        app.stdout.as_mut().unwrap().read_exact(&mut byte).unwrap();
        said.extend(byte);
    }
    // Every drawing process there is, with its parent.
    let all = || -> Vec<(u32, u32)> {
        let output = Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,command="])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| line.contains(CHILD_ARGUMENT))
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
            })
            .collect()
    };
    let begun = Instant::now();
    let child = loop {
        if let Some((id, _)) = all().into_iter().find(|(_, parent)| *parent == app.id()) {
            break id;
        }
        assert!(begun.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(20));
    };
    // It is drawing by now.
    std::thread::sleep(Duration::from_millis(500));
    app.kill().unwrap();
    app.wait().unwrap();
    let killed = Instant::now();
    let lives = || {
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", &child.to_string()])
            .output()
            .unwrap();
        // One that ended may not be reaped yet by whom it was left to.
        !output.stdout.is_empty() && !output.stdout.starts_with(b"Z")
    };
    while lives() {
        assert!(killed.elapsed() < Duration::from_secs(2), "it lives on");
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!("gone {:?} after the app was killed", killed.elapsed());
}

/// A process that ends while it draws.
#[test]
#[cfg(unix)]
#[ignore = "the process that another test starts"]
fn ending_entry() {
    set_program(PROGRAM.into());
    render_svg(GOOD).unwrap();
    std::thread::spawn(|| render_svg(&stuck()));
    wait_for_children(Duration::from_secs(5), |count| count == 1);
    println!("<child {}>", children()[0]);
    std::process::exit(0);
}

#[test]
#[cfg(unix)]
fn a_drawing_process_is_gone_after_its_app_ended() {
    use bounded_child::BoundedOutput as _;

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "ending_entry", "--nocapture", "--ignored"])
        .bounded_output(None);
    let ended = Instant::now();
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    let (_, id) = said.split_once("<child ").expect(&said);
    let id = id.split('>').next().unwrap();
    let lives = || {
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", id])
            .output()
            .unwrap();
        !output.stdout.is_empty() && !output.stdout.starts_with(b"Z")
    };
    while lives() {
        assert!(ended.elapsed() < Duration::from_secs(2), "it lives on");
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!("gone {:?} after the app ended", ended.elapsed());
}

/// Nothing but the drawing process parses or draws an SVG or a font a file
/// brought.
#[test]
fn only_the_drawing_process_names_the_renderers() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![source.clone()];
    let mut found = Vec::new();
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(
                std::fs::read_dir(path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
            continue;
        }
        let mut text = String::new();
        std::fs::File::open(&path)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        let code: String = text
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for name in [
            "usvg",
            "resvg",
            "tiny_skia",
            "ttf_parser",
            "wuff",
            "roxmltree",
            "Decoded::Font(",
        ] {
            if code.contains(name) {
                let file = path.strip_prefix(&source).unwrap().display().to_string();
                found.push((file.replace('\\', "/"), name));
            }
        }
    }
    found.sort();
    found.retain(|(file, _)| file != "isolated_render/child.rs");
    // A task hands fonts over undecoded, and the view says so for any other.
    // `roxmltree` is used solely inside the drawing process's declarative SVG animator.
    assert_eq!(
        found,
        [
            ("isolated_render/svg_anim.rs".to_owned(), "roxmltree"),
            ("media_view.rs".to_owned(), "Decoded::Font("),
        ]
    );
}
