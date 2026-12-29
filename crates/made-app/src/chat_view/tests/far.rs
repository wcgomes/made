//! The chat of an agent on a server: what is shown of its files, and what can
//! be done while nothing reaches it.

use std::path::Path;
use std::sync::Mutex;

use super::pictures::allow_command;
use super::*;
use crate::chat_view::{FarFiles, FileLook};

const AWAY: &str = "Connecting to workshop again. The agent goes on there.";

/// A server with one picture and one page.
#[derive(Default)]
struct Server {
    /// The images that were read.
    read: Mutex<Vec<String>>,
}

/// A path of the server, which this computer may have joined in its own way.
fn there(path: &Path) -> String {
    path.to_str()
        .unwrap()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

impl FarFiles for Server {
    fn look(&self, paths: &[PathBuf]) -> Option<Vec<FileLook>> {
        let look = |path: &PathBuf| match there(path).as_str() {
            "/work/project/plot.png" | "/work/project/report.html" => Some(FileLook::Here(7, None)),
            "/etc/page.html" => Some(FileLook::Refused),
            _ => Some(FileLook::Gone),
        };
        paths.iter().map(look).collect()
    }

    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        self.read.lock().unwrap().push(there(path));
        match super::picture(60, 40).source {
            ImageSource::Data { bytes, .. } => Some(bytes.to_vec()),
            _ => None,
        }
    }
}

/// CV-20: files and images are the server's, and refused ones stay named.
#[test]
fn files_and_images_are_looked_for_on_the_server() {
    let mut bench = Bench::with(Vec::new());
    let server = Arc::new(Server::default());
    bench.view.read_from(server.clone());
    for path in ["report.html", "/etc/page.html", "old.html"] {
        let path = Path::new(FOLDER).join(path);
        let change = edit(path.to_str().unwrap(), "", "<p>1</p>");
        let id = path.to_str().unwrap();
        bench.say(Event::Item(call(id, change, ItemState::Done)));
    }
    bench.settle();
    assert!(bench.control("Open beside chat").is_some());
    let count = |text: &str| bench.texts.iter().filter(|it| it.text == text).count();
    assert_eq!(count("Cannot be shown"), 1);
    assert_eq!(count("Not there any more"), 1);
    assert!(bench.has("page.html") && bench.has("old.html"));

    let mut bench = Bench::with(Vec::new());
    bench.view.read_from(server.clone());
    let text = "Here it is: ![plot](plot.png)";
    bench.say(Event::Item(answer("a", text, ItemState::Done)));
    bench.settle();
    assert_eq!(*server.read.lock().unwrap(), ["/work/project/plot.png"]);
    assert!(bench.control("Open image").is_some() && !bench.has("cannot be shown"));
}

/// CV-20: the conversation can be read, what the user writes is kept, and
/// nothing is sent.
#[test]
fn nothing_is_sent_while_the_server_is_away() {
    let mut bench = Bench::with(vec![user("u", "Hello")]);
    bench.enter();
    bench.view.set_away(Some(AWAY.to_owned()));
    bench.write("And then");
    bench.key(Key::Enter);
    assert!(bench.has(AWAY) && bench.has("Hello"));
    bench.click(bench.control(AWAY).unwrap().rect.center());
    assert!(bench.intents.is_empty());
    assert_eq!(bench.view.composer.text(), "And then");

    bench.view.set_away(None);
    bench.frames(2);
    assert!(!bench.has(AWAY));
    bench.press("Send");
    assert!(matches!(bench.taken()[..], [Action::Prompt { .. }]));
}

#[test]
fn local_chat_files_are_read_only_when_the_folder_is_allowed() {
    let base: PathBuf = if cfg!(unix) {
        PathBuf::from("/tmp")
    } else {
        std::env::temp_dir()
    };
    let temp = tempfile::tempdir_in(&base).unwrap();
    let root = temp.path().join("root");
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let inside = root.join("in.png");
    let outside_png = outside.join("out.png");
    let outside_html = outside.join("page.html");
    std::fs::write(&inside, b"in").unwrap();
    std::fs::write(&outside_png, b"out").unwrap();
    std::fs::write(&outside_html, b"page").unwrap();
    let shared = crate::tab_mode::TabModes::default();
    let files = crate::chat_view::LocalFiles::new(root.clone(), shared.clone());
    let looks = files
        .look(&[inside.clone(), outside_png.clone(), outside_html.clone()])
        .unwrap();
    assert!(matches!(looks[0], FileLook::Here(2, _)));
    assert_eq!(looks[1], FileLook::Refused, "outside images wait for Allow");
    assert!(
        matches!(looks[2], FileLook::Here(4, _)),
        "a named page stays a page; opening it asks"
    );
    assert_eq!(files.read(&inside), Some(b"in".to_vec()));
    assert_eq!(files.read(&outside_png), None);
    assert_eq!(files.read(&outside_html), None);

    let folder = outside.canonicalize().unwrap();
    shared.remember_outside_local(&folder, true);
    let allowed = crate::chat_view::LocalFiles::new(root, shared);
    assert!(matches!(
        allowed.look(std::slice::from_ref(&outside_png)).unwrap()[0],
        FileLook::Here(3, _)
    ));
    assert_eq!(allowed.read(&outside_png), Some(b"out".to_vec()));
}

/// CV-20, `Permission asked while disconnected`.
#[test]
fn a_request_is_answered_only_while_the_server_is_there() {
    let mut bench = Bench::with(vec![user("u", "Hello")]);
    bench.say(Event::Activity(Activity::Working));
    bench.say(Event::Request(allow_command("r", "cargo test")));
    bench.view.set_away(Some(AWAY.to_owned()));
    bench.wait(1.0);
    bench.press("Allow once");
    assert!(bench.taken().is_empty());
    assert!(bench.has("cargo test") && bench.has(AWAY));

    bench.view.set_away(None);
    bench.frames(2);
    bench.press("Allow once");
    assert!(bench.taken().is_empty(), "it was only just back");
    bench.wait(0.6);
    bench.press("Allow once");
    assert!(matches!(bench.taken()[..], [Action::Answer { .. }]));
}
