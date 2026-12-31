//! A conversation's own browser: a headless Chrome driven by the packaged
//! `agent-browser` CLI, shared by the conversation's agent and the user.
//!
//! A tab shows the browser of the conversation it shows. Nothing starts until
//! the agent runs a browser command or the user enters an address, and page
//! images are streamed only while the browser is on screen. The Chrome profile
//! is temporary: the browser's end discards its sign-ins.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Write as _};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use base64::Engine as _;
use eframe::egui;
use made_platform::browser_endpoint::Tool;
use made_platform::browser_folder::{run_folder, Folder};
use made_platform::{AppPaths, PlatformFamily};
use made_remote::browser_link::{BrowserInfo, Door, PanelLink};
use made_remote::protocol::RemotePath;
use serde_json::{json, Value};
use tungstenite::protocol::Role;
use tungstenite::{Message, WebSocket};

use crate::wake::AppWake;

mod address;
mod commands;
mod feedback;
mod feedback_view;
mod name;
mod pages;
mod pointer_shape;
mod pool;
mod scheme;
mod server;
mod session;
mod size_view;
mod stream;
mod tasks;
mod told_tabs;
mod view;
mod viewport;

pub use address::normalize_address;
use address::{opened_again, page_address, server_page_address};
pub(crate) use address::{page_kind, PageKind};
#[cfg(test)]
pub(crate) use feedback::tests::two_elements;
pub(crate) use feedback::FittedImage;
use feedback::{Elements, Feedback};
use made_platform::browser_chrome::{self as chrome, Chrome, Repair, Step};
use pages::*;
#[cfg(test)]
pub(crate) use pool::Known;
#[cfg(test)]
pub(crate) use pool::Places;
pub(crate) use pool::{end_all, Conversation, Pool, TabId};
pub(crate) use server::ServerQuestion;
use server::{Host, Line, ServerBrowser};
use session::*;
use stream::*;
use tasks::*;
pub(crate) use view::{BUTTON_INSET, BUTTON_SIDE, DOT_RADIUS};
#[cfg(test)]
pub(crate) use viewport::VIEWPORT_SETTLE;
use viewport::*;

use made_platform::system_theme::SystemTheme;
use name::Name;
use scheme::Scheme;
pub(crate) use scheme::{follow_system, SchemeChoice};
use told_tabs::ToldTabs;

/// Folder of the browsers' files, and of the CLI in a development build.
const TOOLS_DIR: &str = "browser";
/// How the errors begin that downloading a Chrome may solve.
const NOT_STARTED: &str = "The browser did not start";
const NOT_FOUND: &str = "No Chrome was found";
const LACKS_LIBRARY: &str = "lacks the library";

/// What a browser waits for before it can start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Setup {
    /// The user's answer: download a Chrome, or use the installed one.
    Ask,
    /// Megabytes so far and in all; zeros before the first is known.
    Download(u64, u64),
    /// The user's leave to bring what is missing to the tab's server.
    Send,
    /// Megabytes of the browser command so far and in all.
    Sending(u64, u64),
}

impl From<Step> for Setup {
    fn from(step: Step) -> Self {
        match step {
            Step::Ask => Self::Ask,
            Step::Download(done, total) => Self::Download(done, total),
        }
    }
}

/// The packaged CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserTools {
    pub cli: PathBuf,
}

impl BrowserTools {
    /// The tools beside the running executable, if they are packaged.
    pub fn packaged() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        Self::in_dir(dir).or_else(|| Self::in_dir(&dir.join(TOOLS_DIR)))
    }

    fn in_dir(dir: &Path) -> Option<Self> {
        let cli = dir.join(format!("agent-browser{}", std::env::consts::EXE_SUFFIX));
        cli.is_file().then_some(Self { cli })
    }
}

/// The browser as About shows it.
#[derive(Debug, Clone)]
pub(crate) struct AboutBrowser {
    pub version: String,
    /// There is a download that can be removed.
    pub downloaded: bool,
    /// The user refused the download, and can change that.
    pub refused: bool,
}

pub(crate) fn about(paths: Option<&AppPaths>) -> Option<AboutBrowser> {
    let (_, paths) = BrowserTools::packaged().zip(paths)?;
    let home = std::env::home_dir().unwrap_or_default();
    let notes = paths.data_dir.join(TOOLS_DIR);
    let downloaded = chrome::is_downloaded(&home, &notes);
    Some(AboutBrowser {
        version: chrome::describe(&home, &notes),
        downloaded,
        refused: !downloaded && chrome::is_installed_chosen(&notes),
    })
}

/// Let the user choose the browser again.
pub(crate) fn ask_again(paths: &AppPaths) -> Result<(), String> {
    chrome::ask_again(
        &std::env::home_dir().unwrap_or_default(),
        &paths.data_dir.join(TOOLS_DIR),
        &run_folder(&paths.temp_dir),
    )
}

/// Remove the downloaded browser.
pub(crate) fn uninstall(paths: &AppPaths) -> Result<(), String> {
    chrome::uninstall(
        &std::env::home_dir().unwrap_or_default(),
        &paths.data_dir.join(TOOLS_DIR),
        &run_folder(&paths.temp_dir),
    )
}

/// Where the browser is shown in its tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BrowserLayout {
    /// Only the icon over the terminal.
    #[default]
    Hidden,
    /// Beside the terminal.
    Split,
    /// In place of the terminal.
    Full,
}

/// One of the browser's own tabs.
#[derive(Debug, Clone, PartialEq)]
pub struct PageTab {
    pub id: String,
    /// Chrome's own name of the page.
    pub(crate) target: String,
    pub title: String,
    pub url: String,
    pub icon: Option<SiteIcon>,
    pub active: bool,
}

/// A site's icon, named by its address.
#[derive(Debug, Clone)]
pub struct SiteIcon {
    pub address: Arc<str>,
    pub image: Arc<egui::ColorImage>,
}

impl PartialEq for SiteIcon {
    fn eq(&self, other: &Self) -> bool {
        self.address == other.address
    }
}

/// What Chrome shows of a page on its tab.
#[derive(Debug, Default)]
struct PageLabel {
    title: String,
    icon: Option<SiteIcon>,
}

impl PageTab {
    /// The tab of a browser that is not running yet.
    pub(crate) fn empty() -> Self {
        Self {
            id: String::new(),
            target: String::new(),
            title: "New tab".to_owned(),
            url: String::new(),
            icon: None,
            active: true,
        }
    }
}

/// A question of the page that blocks it until it is answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageDialog {
    pub message: String,
    /// The suggested answer of a `prompt`, which asks for text.
    pub prompt: Option<String>,
}

/// What the page shows and where it is, as the UI reads it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageState {
    /// A browser runs for this tab.
    pub running: bool,
    /// Address of the active page.
    pub url: String,
    /// Page size in its own points; input positions use them.
    pub size: egui::Vec2,
    /// A command the user asked for is running.
    pub busy: bool,
    /// The last address the browser reported, which `url` may not show.
    pub(crate) reported: String,
    /// Why the last command of the user failed.
    pub error: Option<String>,
    /// Something to know that stopped nothing.
    pub notice: Option<String>,
    /// What keeps the browser from starting, while something does.
    pub(crate) setup: Option<Setup>,
    /// The error is that no browser starts, and this may help.
    pub(crate) repair: Option<Repair>,
    pub tabs: Vec<PageTab>,
    pub dialog: Option<PageDialog>,
}

/// A page image and its number.
type Frame = (u64, Option<Arc<egui::ColorImage>>);

/// The number of a question to a page, and what it answered.
type Answer = (u64, Option<Elements>);

#[derive(Default)]
struct Shared {
    page: Mutex<PageState>,
    frame: Mutex<Frame>,
    copied: Mutex<Option<String>>,
    /// The shape of the pointer over the page.
    pointer: Mutex<egui::CursorIcon>,
    /// The elements of the page, for the question of that number.
    elements: Mutex<Option<Answer>>,
    /// How many tabs have it on screen.
    watching: AtomicUsize,
    /// Which size the page has.
    sizing: Mutex<Sizing>,
    /// Whether the page is dark or light.
    scheme: Mutex<Scheme>,
    /// What it tells sites that it is.
    name: Mutex<Name>,
    /// When the agent's last command came.
    used: Mutex<Option<Instant>>,
    /// An agent's command waits until the browser may start.
    wanted: AtomicBool,
    stop: AtomicBool,
}

fn integration(key: &str) -> Option<crate::integrations::IntegrationRef> {
    let mut all = crate::integrations::PRODUCT.iter().copied();
    all.find(|entry| entry.descriptor().key == key)
}

/// An agent thinks between two commands: it still uses the browser meanwhile.
const IN_USE: Duration = Duration::from_secs(8);
/// The same while its answer is known to go on. It may have turned to other
/// work after that.
const IN_USE_ANSWERING: Duration = Duration::from_secs(60);

/// Whether a browser with its last command `since` ago is in use by an agent
/// that is still `answering`.
fn still_in_use(since: Duration, answering: bool) -> bool {
    since < if answering { IN_USE_ANSWERING } else { IN_USE }
}

/// Whether an agent still uses what its last command came to at `used`.
/// `answering` tells whether it is at work, if known. Also returns that command
/// once its answer ended, to be passed as `answered` from then on: a later
/// answer may not use it.
pub(crate) fn in_use(
    used: Option<Instant>,
    answered: Option<Instant>,
    answering: impl FnOnce() -> Option<bool>,
) -> (bool, Option<Instant>) {
    let Some(used) = used.filter(|at| at.elapsed() < IN_USE_ANSWERING) else {
        return (false, None);
    };
    let answering = answering();
    let same = answered != Some(used) && answering == Some(true);
    let ended = (answering == Some(false)).then_some(used);
    (still_in_use(used.elapsed(), same), ended)
}

/// Whether the page is there to be commented on.
pub(crate) fn can_comment(page: &PageState) -> bool {
    page.running && page.dialog.is_none() && page.setup.is_none() && page.size.x >= 1.0
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps a browser's page streaming while a tab has it on screen.
struct Watch {
    shared: Arc<Shared>,
    signals: Sender<Signal>,
}

impl Watch {
    fn new(browser: &Browser) -> Self {
        browser.shared.watching.fetch_add(1, Ordering::AcqRel);
        let _ = browser.signals.send(Signal::Look);
        // The agent may have met or answered one meanwhile.
        browser.task(Task::CheckDialog);
        if lock(&browser.shared.page).error.is_some() {
            browser.task(Task::Locate);
        }
        Self {
            shared: Arc::clone(&browser.shared),
            signals: browser.signals.clone(),
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.shared.watching.fetch_sub(1, Ordering::AcqRel);
        let _ = self.signals.send(Signal::Look);
    }
}

/// The browser panel of a tab, as the workbench owns it.
#[derive(Default)]
pub struct PaneBrowser {
    /// The browsers of this Made and this tab's place among them.
    joined: Option<(Arc<Pool>, TabId)>,
    layout: BrowserLayout,
    /// UI state of the panel, kept while it is hidden.
    pub(crate) view: view::BrowserView,
    failures: Vec<String>,
    /// Why the last address was not opened, when there is no page to say it.
    problem: Option<String>,
    /// The file that was opened last from the conversation.
    file: Option<OpenedFile>,
    /// Made's window is minimized or covered.
    pub(crate) window_hidden: bool,
    watch: Option<Watch>,
    /// The browser that `view` belongs to.
    viewed: std::sync::Weak<Shared>,
    /// The number of the last page image taken.
    frame: u64,
    /// The user's comments on the page on screen.
    pub(crate) feedback: Option<Feedback>,
    /// The conversation that the panel showed last.
    talk: Option<Conversation>,
    /// Those on the pages of browsers that this tab showed before.
    parked: Vec<(std::sync::Weak<Shared>, Feedback)>,
    #[cfg(test)]
    pub(crate) pretend: Option<Pretend>,
}

struct OpenedFile {
    address: String,
    /// The browser was there.
    arrived: bool,
}

/// A page that a test shows without a browser.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Pretend {
    pub(crate) page: PageState,
    pub(crate) image: Option<Arc<egui::ColorImage>>,
    pub(crate) elements: Option<Elements>,
    pub(crate) in_use: bool,
    pub(crate) sizing: Mutex<Sizing>,
    pub(crate) scheme: Mutex<Scheme>,
    pub(crate) name: Mutex<Name>,
    /// The look of the user's system.
    pub(crate) system: Option<SystemTheme>,
    /// The looks that the page was given.
    pub(crate) looks: Mutex<Vec<SystemTheme>>,
    pub(crate) pointer: egui::CursorIcon,
    /// What the page was sent.
    pub(crate) input: Mutex<Vec<Value>>,
    pub(crate) question: Option<ServerQuestion>,
    pub(crate) libraries: Option<String>,
}

impl PaneBrowser {
    /// Let the tab have browsers, if they are packaged.
    pub(crate) fn join(&mut self, paths: Option<&AppPaths>, wake: &AppWake) {
        let (None, Some(paths)) = (&self.joined, paths) else {
            return;
        };
        let (pool, failures) = Pool::of_process(paths, wake);
        self.failures = failures;
        if let Some(pool) = pool {
            self.join_pool(pool);
        }
    }

    /// Let an SSH tab have the browsers of its server, which the user calls
    /// `name`, through `link`. `cli` is the browser command for that server.
    pub(crate) fn join_server(
        &mut self,
        name: &str,
        cli: PathBuf,
        link: PanelLink,
        wake: &AppWake,
    ) {
        if self.joined.is_none() {
            self.join_pool(Pool::of_server(name.to_owned(), cli, wake));
        }
        if let Some((pool, _)) = &self.joined {
            pool.connect(link);
        }
    }

    /// What the server of an SSH tab lacks.
    pub(crate) fn server_question(&self) -> Option<ServerQuestion> {
        #[cfg(test)]
        if let Some(question) = self.pretend.as_ref().and_then(|it| it.question.clone()) {
            return Some(question);
        }
        Some(self.joined.as_ref()?.0.server()?.question())
    }

    /// The command that installs what `error` says a server lacks.
    pub(crate) fn libraries_command(&self, error: &str) -> Option<String> {
        #[cfg(test)]
        if let Some(pretend) = &self.pretend {
            return pretend.libraries.clone();
        }
        let missing = error.contains(LACKS_LIBRARY);
        let host = self.joined.as_ref().filter(|_| missing)?.0.server()?;
        host.told().libraries
    }

    pub(crate) fn join_pool(&mut self, pool: Arc<Pool>) {
        let tab = pool.open_tab();
        self.joined = Some((pool, tab));
    }

    /// Browsers that start from now on make their images for a screen with
    /// `density` pixels per point: Chrome takes it only when it starts.
    pub(crate) fn set_density(&self, density: f32) {
        if let Some((pool, _)) = &self.joined {
            pool.set_density(density);
        }
    }

    /// The tab's terminal runs as `pid`.
    pub(crate) fn set_root(&self, pid: Option<u32>) {
        if let Some((pool, tab)) = &self.joined {
            pool.set_root(*tab, pid);
        }
    }

    /// The tab was opened for the agent `nameless`, which names no conversation
    /// now, and the user last sent its terminal a line at `enter`.
    pub(crate) fn note(&self, nameless: Option<&'static str>, enter: Option<Instant>) {
        if let Some((pool, tab)) = &self.joined {
            pool.note(*tab, nameless, enter);
        }
    }

    /// The tab shows `conversation`: its browser takes the panel.
    pub(crate) fn show(&self, conversation: Conversation) {
        if let Some((pool, tab)) = &self.joined {
            pool.show(*tab, conversation);
        }
    }

    #[cfg(test)]
    pub(crate) fn joined(&self) -> Option<&(Arc<Pool>, TabId)> {
        self.joined.as_ref()
    }

    fn browser(&self) -> Option<Arc<Browser>> {
        let (pool, tab) = self.joined.as_ref()?;
        pool.browser(*tab)
    }

    /// Whether the agent uses the browser: it gave a command a moment ago, or
    /// still works on the answer in which it gave it. `answering` tells whether
    /// it is at work, if known. Also returns that command once its answer
    /// ended, for `view.answered`: a later answer may not use the browser.
    pub(crate) fn in_use(
        &self,
        answering: impl FnOnce() -> Option<bool>,
    ) -> (bool, Option<Instant>) {
        #[cfg(test)]
        if let Some(pretend) = &self.pretend {
            return (pretend.in_use, None);
        }
        let used = self
            .browser()
            .and_then(|browser| *lock(&browser.shared.used));
        in_use(used, self.view.answered, answering)
    }

    /// Why browsers or desktop control are not available, once.
    pub(crate) fn take_failures(&mut self) -> Vec<String> {
        std::mem::take(&mut self.failures)
    }

    /// The switches for desktop control and this tab's place among them, where
    /// it is offered.
    pub(crate) fn desktop(&self) -> Option<(&crate::desktop::Desktops, TabId)> {
        let (pool, tab) = self.joined.as_ref()?;
        Some((
            pool.desktops().filter(|_| pool.offers(Tool::Desktop))?,
            *tab,
        ))
    }

    /// Whether this tab can have a browser at all.
    pub fn is_available(&self) -> bool {
        self.joined
            .as_ref()
            .is_some_and(|(pool, _)| pool.offers(Tool::Browser))
    }

    pub fn layout(&self) -> BrowserLayout {
        self.layout
    }

    /// Whether the terminal is on screen while the left area shows `surface`.
    pub fn shows_terminal(&self, surface: crate::workbench::LeftSurface) -> bool {
        surface == crate::workbench::LeftSurface::Terminal && self.layout != BrowserLayout::Full
    }

    pub fn set_layout(&mut self, layout: BrowserLayout) {
        if self.is_available() {
            self.layout = layout;
        }
    }

    /// Stream the page only while it is on screen, and start the panel afresh
    /// when it shows another browser.
    pub fn set_watching(&mut self, watching: bool) {
        let browser = self.browser();
        let shared = browser.as_ref().map(|browser| &browser.shared);
        let viewed = self.viewed.upgrade();
        // Comments outlive their browser, but not on another conversation.
        let talk = self.joined.as_ref();
        let talk = talk.and_then(|(pool, tab)| pool.shown(*tab));
        let same_talk = self.talk == talk;
        let another = self.talk.is_some() || shared.is_some();
        if viewed.is_none() && !same_talk && another {
            self.feedback = None;
        }
        self.talk = talk;
        if viewed.as_ref().map(Arc::as_ptr) != shared.map(Arc::as_ptr) {
            // Typing in an empty panel is what makes its browser.
            if let Some(viewed) = &viewed {
                let ended = shared.is_none() && same_talk;
                let mut left = if ended { None } else { self.feedback.take() };
                if let Some(left) = &mut left {
                    // Its message is not on screen any more.
                    left.saving = None;
                }
                self.parked
                    .extend(left.map(|left| (Arc::downgrade(viewed), left)));
                self.leave_browser();
            }
            self.viewed = shared.map(Arc::downgrade).unwrap_or_default();
            self.parked.retain(|(of, _)| of.strong_count() > 0);
            let of = |of: &std::sync::Weak<Shared>| std::sync::Weak::ptr_eq(of, &self.viewed);
            if let Some(index) = self.parked.iter().position(|(browser, _)| of(browser)) {
                self.feedback = Some(self.parked.swap_remove(index).1);
            }
        }
        let wanted = browser.filter(|_| watching);
        let same = match (&self.watch, &wanted) {
            (None, None) => true,
            (Some(watch), Some(browser)) => Arc::ptr_eq(&watch.shared, &browser.shared),
            _ => false,
        };
        if !same {
            self.watch = wanted.map(|browser| Watch::new(&browser));
        }
    }

    /// Forget what the panel shows of its browser.
    fn leave_browser(&mut self) {
        self.view.leave_page();
        self.watch = None;
        self.problem = None;
        self.frame = 0;
        self.viewed = std::sync::Weak::new();
    }

    #[cfg(test)]
    pub(crate) fn is_watching(&self) -> bool {
        self.watch.is_some()
    }

    pub fn page(&self) -> PageState {
        #[cfg(test)]
        if let Some(pretend) = &self.pretend {
            return pretend.page.clone();
        }
        let mut page = self
            .browser()
            .map(|browser| lock(&browser.shared.page).clone())
            .unwrap_or_default();
        if self.problem.is_some() {
            page.error.clone_from(&self.problem);
            page.repair = None;
        }
        if !page.running && page.setup.is_none() {
            // The answer is for every browser, also for one that works in the
            // background and waits for it.
            page.setup = self.waiting();
        }
        page
    }

    fn waiting(&self) -> Option<Setup> {
        let (pool, tab) = self.joined.as_ref()?;
        pool.waiting(*tab)
    }

    /// The newest page image, once.
    pub(crate) fn take_frame(&mut self) -> Option<Arc<egui::ColorImage>> {
        #[cfg(test)]
        if let Some(pretend) = &mut self.pretend {
            return pretend.image.take();
        }
        let browser = self.browser()?;
        let frame = lock(&browser.shared.frame);
        if frame.0 == self.frame {
            return None;
        }
        self.frame = frame.0;
        frame.1.clone()
    }

    /// Freeze the page on screen for the user's comments.
    pub(crate) fn start_feedback(&mut self) {
        let page = self.page();
        let Some(image) = self.view.image.clone().filter(|_| can_comment(&page)) else {
            return;
        };
        static REQUESTS: AtomicUsize = AtomicUsize::new(1);
        let request = REQUESTS.fetch_add(1, Ordering::Relaxed) as u64;
        let mut feedback = Feedback::new(request, image, page.size, &page.url);
        feedback.tab = page.tabs.iter().find(|tab| tab.active).cloned();
        self.feedback = Some(feedback);
        self.task(Task::Elements(request));
        #[cfg(test)]
        if let Some(pretend) = &self.pretend {
            let answer = pretend.elements.clone().map(|found| (request, Some(found)));
            self.feedback.as_mut().unwrap().learn(answer);
        }
    }

    pub(crate) fn take_elements(&self) -> Option<(u64, Option<Elements>)> {
        lock(&self.browser()?.shared.elements).take()
    }

    /// Text the page's Copy produced, once.
    pub(crate) fn take_copied(&self) -> Option<String> {
        lock(&self.browser()?.shared.copied).take()
    }

    fn task(&self, task: Task) {
        if let Some(browser) = self.browser() {
            browser.task(task);
        }
    }

    /// Open what the user typed. Returns whether it was an address.
    pub(crate) fn open(&mut self, text: &str) -> bool {
        self.file = None;
        self.problem = self.try_open(text).err();
        self.problem.is_none()
    }

    fn try_open(&self, text: &str) -> Result<(), String> {
        let address = normalize_address(text)
            .ok_or("Enter a web address, such as localhost:3000.".to_owned())?;
        let (pool, tab) = self.joined.as_ref().ok_or("There is no browser.")?;
        pool.obtain(*tab)?.task(Task::Open(address));
        Ok(())
    }

    /// Open the page or other file `path` of `folder` beside the agent, which nothing
    /// but the user's own choice in the conversation does. `Err` tells why not.
    pub(crate) fn open_page(&mut self, path: &Path, folder: &Path) -> Result<(), &'static str> {
        self.open_address(page_address(path, folder)?)
    }

    /// The same for a page of the tab's server, which was found there.
    pub(crate) fn open_server_page(&mut self, path: &RemotePath) -> Result<(), &'static str> {
        self.open_address(server_page_address(path))
    }

    fn open_address(&mut self, address: String) -> Result<(), &'static str> {
        const NONE: &str = "There is no browser for the page";
        let (pool, tab) = self.joined.as_ref().ok_or(NONE)?;
        let browser = pool.obtain(*tab).map_err(|_| NONE)?;
        browser.task(Task::Open(address.clone()));
        self.problem = None;
        self.file = Some(OpenedFile {
            address,
            arrived: false,
        });
        if self.layout == BrowserLayout::Hidden {
            self.set_layout(BrowserLayout::Split);
        }
        Ok(())
    }

    /// Whether `page` is the file that was opened last from the conversation, or
    /// the browser is still on its way there.
    pub(crate) fn shows_file(&mut self, page: &PageState) -> bool {
        let Some(file) = self.file.as_mut() else {
            return false;
        };
        let end = page.url.find(['#', '?']).unwrap_or(page.url.len());
        let there = page.url[..end] == file.address;
        file.arrived |= there;
        there || !file.arrived
    }

    /// Whether something is there that a tab without an agent must show too.
    pub(crate) fn needs_button(&self) -> bool {
        let page = self.page();
        page.running || page.setup.is_some() || page.error.is_some()
    }

    /// Whether a browser waits for the user's answer about a download.
    pub(crate) fn asks(&self) -> bool {
        matches!(self.waiting(), Some(Setup::Ask | Setup::Send))
    }

    /// The answer: download a Chrome, or use the installed one. For an SSH tab:
    /// send the browser to its server and download what is missing there.
    pub(crate) fn choose_chrome(&mut self, download: bool) {
        if let Some((pool, _)) = &self.joined {
            let saved = pool.choose_chrome(download);
            self.problem = saved
                .err()
                .map(|error| format!("The answer could not be saved: {error}"));
        }
    }

    /// Download a Chrome in place of the one that does not start.
    pub(crate) fn reinstall(&self) {
        self.task(Task::Reinstall);
    }

    /// Use the installed Chrome in place of the one that does not start.
    pub(crate) fn use_installed(&self) {
        self.task(Task::UseInstalled);
    }

    pub(crate) fn back(&self) {
        self.task(Task::Back);
    }

    pub(crate) fn forward(&self) {
        self.task(Task::Forward);
    }

    pub(crate) fn reload(&self) {
        self.task(Task::Reload);
    }

    pub(crate) fn copy_selection(&self) {
        self.task(Task::CopySelection);
    }

    pub(crate) fn cut_selection(&self) {
        self.task(Task::CutSelection);
    }

    /// Open an empty tab in the browser and show it.
    pub(crate) fn new_tab(&self) {
        self.task(Task::NewTab);
    }

    pub(crate) fn select_tab(&self, id: &str) {
        self.task(Task::SelectTab(id.to_owned()));
    }

    pub(crate) fn close_tab(&self, id: &str) {
        self.task(Task::CloseTab(id.to_owned()));
    }

    /// Look for a dialog after an action that may have opened one.
    pub(crate) fn check_dialog(&self) {
        self.task(Task::CheckDialog);
    }

    /// Accept the page's dialog, with the text a `prompt` asked for.
    pub(crate) fn accept_dialog(&self, text: Option<String>) {
        self.task(Task::AnswerDialog(text));
    }

    pub(crate) fn dismiss_dialog(&self) {
        self.task(Task::DismissDialog);
    }

    pub(crate) fn clear_error(&mut self) {
        self.problem = None;
        if let Some(browser) = self.browser() {
            let mut page = lock(&browser.shared.page);
            page.error = None;
            page.notice = None;
            if page.repair.take().is_some() {
                browser.task(Task::EndFailed);
            }
            // A download, say, fails without leaving the page.
            if !page.reported.is_empty() && !page.reported.starts_with("chrome-error:") {
                page.url = page.reported.clone();
            }
        }
    }

    /// What decides the size of the page, while there is a browser.
    pub(crate) fn sizing<T>(&self, use_it: impl FnOnce(&mut Sizing) -> T) -> Option<T> {
        #[cfg(test)]
        if let Some(pretend) = &self.pretend {
            return Some(use_it(&mut lock(&pretend.sizing)));
        }
        let browser = self.browser()?;
        let mut sizing = lock(&browser.shared.sizing);
        Some(use_it(&mut sizing))
    }

    pub(crate) fn set_viewport(&self, width: u32, height: u32) {
        self.task(Task::Viewport(width, height));
    }

    /// The user's choice of a dark or light page, while there is a browser.
    pub(crate) fn scheme(&self) -> Option<SchemeChoice> {
        #[cfg(test)]
        if let Some(pretend) = &self.pretend {
            return Some(lock(&pretend.scheme).choice());
        }
        Some(lock(&self.browser()?.shared.scheme).choice())
    }

    pub(crate) fn choose_scheme(&self, choice: SchemeChoice) {
        #[cfg(test)]
        if let Some(pretend) = &self.pretend {
            return lock(&pretend.scheme).choose(choice);
        }
        if let Some(browser) = self.browser() {
            lock(&browser.shared.scheme).choose(choice);
        }
    }

    fn name<T>(&self, use_it: impl FnOnce(&mut Name) -> T) -> Option<T> {
        #[cfg(test)]
        if let Some(pretend) = &self.pretend {
            return Some(use_it(&mut lock(&pretend.name)));
        }
        Some(use_it(&mut lock(&self.browser()?.shared.name)))
    }

    /// Whether sites are told the ordinary name of Chrome, while there is a
    /// browser.
    pub(crate) fn has_ordinary_name(&self) -> Option<bool> {
        self.name(|name| name.is_ordinary())
    }

    /// Tell sites the ordinary name or not, and load the page again with it.
    pub(crate) fn choose_name(&self, ordinary: bool, page: &PageState) {
        let tab = page.tabs.iter().find(|tab| tab.active);
        self.name(|name| name.choose(ordinary, tab.map(|tab| tab.id.as_str())));
    }

    /// Give the tab on screen the name that was chosen, unless it has it.
    /// Returns when to try again.
    pub(crate) fn update_name(&self, page: &PageState) -> Option<Duration> {
        let tab = page.tabs.iter().find(|tab| tab.active)?;
        let browser = self.browser()?;
        if !page.running || page.dialog.is_some() || !browser.launcher.is_reachable() {
            return None;
        }
        let name = lock(&browser.shared.name).update(&tab.id, Instant::now());
        if let Ok(Some(ordinary)) = name {
            browser.task(Task::Name(ordinary));
        }
        name.err()
    }

    /// The look of the user's system, as far as it is known.
    pub(crate) fn system_scheme(&self) -> Option<SystemTheme> {
        #[cfg(test)]
        if let Some(pretend) = &self.pretend {
            return pretend.system;
        }
        scheme::system()
    }

    /// Give the tab on screen the look that is wanted, unless it has it.
    /// Returns when to try again.
    pub(crate) fn update_scheme(&self, page: &PageState) -> Option<Duration> {
        let now = Instant::now();
        let tab = page.tabs.iter().find(|tab| tab.active)?;
        if !page.running || page.dialog.is_some() {
            // Its answer comes first, and draws the panel again.
            return None;
        }
        let system = self.system_scheme();
        #[cfg(test)]
        if let Some(pretend) = &self.pretend {
            let mut scheme = lock(&pretend.scheme);
            let look = scheme.update(&tab.id, SystemTheme::Light, system, now);
            if let Ok(Some(look)) = look {
                scheme.settle(look, true, Some(&tab.id), now);
                lock(&pretend.looks).push(look);
            }
            return look.err();
        }
        let browser = self.browser()?;
        if !browser.launcher.is_reachable() {
            // The panel is drawn again when it is.
            return None;
        }
        let start = browser.launcher.scheme();
        let look = lock(&browser.shared.scheme).update(&tab.id, start, system, now);
        if let Ok(Some(look)) = look {
            browser.task(Task::Scheme(look));
        }
        look.err()
    }

    /// The shape that the page gives the pointer over it.
    pub(crate) fn pointer(&self) -> egui::CursorIcon {
        #[cfg(test)]
        if let Some(pretend) = &self.pretend {
            return pretend.pointer;
        }
        let browser = self.browser();
        browser.map_or_else(Default::default, |browser| *lock(&browser.shared.pointer))
    }

    /// Send a pointer or keyboard event to the page.
    pub(crate) fn input(&self, event: Value) {
        #[cfg(test)]
        if let Some(pretend) = &self.pretend {
            lock(&pretend.input).push(event);
            return;
        }
        if let Some(browser) = self.browser() {
            let _ = browser.signals.send(Signal::Input(event));
        }
    }

    /// End the browser and discard its profile. The next use starts another.
    pub(crate) fn quit(&mut self) {
        self.layout = BrowserLayout::Hidden;
        self.leave_browser();
        self.feedback = None;
        self.file = None;
        if let Some((pool, tab)) = &self.joined {
            pool.quit(*tab);
        }
    }

    /// The tab closes: end the browsers that no other tab shows.
    pub fn shutdown(&mut self) {
        self.layout = BrowserLayout::Hidden;
        self.watch = None;
        if let Some((pool, tab)) = self.joined.take() {
            pool.close_tab(tab);
        }
    }
}

impl Drop for PaneBrowser {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chrome 160 and later send the brightness and the two colors of an image
    /// one after the other. Reading only the first left the page green.
    #[test]
    fn a_page_image_of_chrome_160_keeps_its_colors() {
        // 520×96, as Chrome 160.0.8195 sent it: a white, a red and a blue band.
        let image = stream::decode_frame(concat!(
            "/9j/4AAQSkZJRgABAgAAAQABAAD/wAARCABgAggDACIAAREBAhEB/9sAQwAFAwQEBAMFBAQEBQUF",
            "BgcMCAcHBwcPCwsJDBEPEhIRDxERExYcFxMUGhURERghGBodHR8fHxMXIiQiHiQcHh8e/9sAQwEF",
            "BQUHBgcOCAgOHhQRFB4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4e",
            "Hh4eHh4e/8QAFwABAAMAAAAAAAAAAAAAAAAAAAUICf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/xAAW",
            "AQEBAQAAAAAAAAAAAAAAAAAACAb/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oACAEAAAA/ALlgAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAADO8AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAARIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAA//2gAIAQERAD8AAAAAAAAAAAAAAAAAAAAAAAx4AAAAAAAA",
            "AAAAAAAAAAAAAKrAAAAAAAAAAAAAAAAAAAAAB//aAAgBAhEAPwAAAAAAAAAAAAAAAAAAAAAACjQA",
            "AAAAAAAAAAAAAAAAAAAASKAAAAAAAAAAAAAAAAAAAAAD/9k=",
        ))
        .expect("the image is decoded");
        assert_eq!(image.size, [520, 96]);
        for (row, expected) in [
            (16, [255, 255, 255]),
            (48, [208, 32, 32]),
            (80, [32, 64, 208]),
        ] {
            let [r, g, b, _] = image[(260, row)].to_array();
            let off = [r, g, b]
                .into_iter()
                .zip(expected)
                .map(|(is, to): (u8, u8)| is.abs_diff(to));
            assert!(off.max() <= Some(4), "row {row}: {:?}", [r, g, b]);
        }
    }

    #[test]
    fn addresses_are_completed_and_anything_else_is_refused() {
        for (typed, opened) in [
            ("localhost:3000", "http://localhost:3000"),
            (" 127.0.0.1/x ", "http://127.0.0.1/x"),
            ("example.com/a?b=c:d", "https://example.com/a?b=c:d"),
            ("devbox:8080", "http://devbox:8080"),
            ("HTTPS://Example.com", "HTTPS://Example.com"),
            ("[::1]", "http://[::1]"),
            ("[::1]:3000/x", "http://[::1]:3000/x"),
        ] {
            assert_eq!(normalize_address(typed).as_deref(), Some(opened), "{typed}");
        }
        for typed in [
            "",
            "two words",
            "word",
            "--headed",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "mailto:a@b.com",
            "chrome://settings",
            "about:blank",
        ] {
            assert_eq!(normalize_address(typed), None, "{typed}");
        }
    }

    #[test]
    fn a_tab_is_called_like_its_page() {
        for (title, url, shown) in [
            ("Example Domain", "https://example.com/", "Example Domain"),
            ("", "https://example.com/", "example.com"),
            (" ", "http://localhost:3000/a", "localhost:3000/a"),
            ("about:blank", "about:blank", "New tab"),
            ("Nova guia", "chrome://newtab/", "New tab"),
        ] {
            assert_eq!(tab_title(title, url), shown);
        }
    }

    #[test]
    fn the_newest_profile_tells_where_chrome_listens() {
        let folder = tempfile::tempdir().unwrap();
        let chrome_port = |path: PathBuf| Folder(path).chrome_port();
        assert_eq!(chrome_port(folder.path().join("none")), None);
        assert_eq!(chrome_port(folder.path().into()), None);
        std::fs::write(folder.path().join("b.pid"), "1").unwrap();
        let now = std::time::SystemTime::now();
        for (profile, text, ago) in [("b", "51222\n/devtools/browser/x", 0), ("a", "1\n/x", 9)] {
            let note = folder.path().join(profile).join("DevToolsActivePort");
            std::fs::create_dir(note.parent().unwrap()).unwrap();
            std::fs::write(&note, text).unwrap();
            let file = std::fs::File::options().write(true).open(&note).unwrap();
            file.set_modified(now - Duration::from_secs(ago)).unwrap();
        }
        assert_eq!(chrome_port(folder.path().into()), Some(51222));
    }

    #[test]
    fn a_resize_drag_runs_only_its_last_size() {
        let kept = without_superseded(vec![
            Task::Viewport(1, 1),
            Task::Reload,
            Task::Viewport(2, 2),
        ]);
        assert_eq!(kept, vec![Task::Reload, Task::Viewport(2, 2)]);
    }

    #[test]
    fn a_new_narrow_size_starts_the_stream_again_and_images_are_cut() {
        let status = |width: u32, height: u32| json!({"type": "status", "viewportWidth": width, "viewportHeight": height});
        let mut given = GivenSize::default();
        // The stream starts with this one, and says it again when tabs change.
        assert!(!given.note(&status(390, 800)));
        assert!(!given.note(&status(390, 800)));
        assert!(!given.note(&json!({"type": "status", "connected": true})));
        assert!(given.note(&status(420, 800)));
        assert!(!given.note(&status(700, 800)));
        assert!(given.note(&status(420, 400)));
        let cut = |shown: egui::Vec2| {
            let size = [shown.x as usize * 2, shown.y as usize * 2];
            let mut image = egui::ColorImage::filled(size, egui::Color32::RED);
            let size = given.crop(&mut image, shown);
            (size, image.size)
        };
        // As wide as the window, the page itself, and the one before.
        let page = (egui::vec2(420.0, 400.0), [840, 800]);
        assert_eq!(cut(egui::vec2(500.0, 400.0)), page);
        assert_eq!(cut(egui::vec2(420.0, 400.0)), page);
        assert_eq!(cut(egui::vec2(700.0, 400.0)).1, [1400, 800]);
    }

    #[test]
    fn the_page_follows_a_settled_panel() {
        let start = Instant::now();
        let mut sizing = Sizing::default();
        let panel = egui::vec2(800.0, 600.0);
        // Nothing is asked before the page's own size is known.
        assert_eq!(sizing.update(panel, start), Ok(None));
        assert!(sizing.tell((1280, 720)) && !sizing.is_agents());
        assert_eq!(sizing.update(panel, start), Ok(Some((800, 600))));
        assert_eq!(sizing.update(panel, start), Ok(None));
        assert!(!sizing.tell((1280, 720)), "told twice");
        assert!(sizing.tell((800, 600)) && sizing.follows_panel());
        let wider = egui::vec2(900.0, 600.0);
        assert_eq!(sizing.update(wider, start), Err(VIEWPORT_SETTLE));
        let settled = start + VIEWPORT_SETTLE;
        assert_eq!(sizing.update(wider, settled), Ok(Some((900, 600))));
        // Again after the panel was hidden, with nothing changed.
        sizing.tell((900, 600));
        sizing.disconnect();
        assert_eq!(sizing.update(panel, settled), Ok(None));
        sizing.tell((900, 600));
        assert_eq!(sizing.update(wider, settled), Ok(None));
    }

    #[test]
    fn a_size_of_the_agent_stays_until_someone_chooses() {
        let now = Instant::now();
        let panel = egui::vec2(800.0, 600.0);
        // Set before the panel was ever opened.
        let mut early = Sizing::default();
        early.tell((390, 844));
        assert!(early.is_agents() && !early.follows_panel());
        assert_eq!(early.update(panel, now), Ok(None));
        // Taken over by the user, also between two connections.
        early.disconnect();
        early.choose(SizeChoice::Fixed((412, 923)));
        early.tell((390, 844));
        assert!(!early.is_agents());
        assert_eq!(early.update(panel, now), Ok(Some((412, 923))));
        early.tell((412, 923));
        let wider = egui::vec2(900.0, 600.0);
        assert_eq!(early.update(wider, now), Ok(None), "it is fixed");

        // Set between Made's decision and its command.
        let mut between = Sizing::default();
        between.tell((1280, 720));
        assert_eq!(between.update(panel, now), Ok(Some((800, 600))));
        assert!(between.still_wants((800, 600)));
        between.tell((390, 844));
        assert!(!between.still_wants((800, 600)));
        assert!(between.is_agents());
        between.tell((800, 600));
        assert!(between.is_agents(), "Made never asked for it");

        // Set over that of the panel while it was hidden, then put back.
        let mut late = Sizing::default();
        late.tell((1280, 720));
        late.update(panel, now).unwrap();
        late.tell((800, 600));
        late.disconnect();
        late.tell((1280, 720));
        assert!(late.is_agents(), "no longer what it started with");
        assert_eq!(late.update(wider, now), Ok(None));
        late.tell((800, 600));
        assert!(late.follows_panel());
        assert_eq!(late.update(wider, now), Err(VIEWPORT_SETTLE));
        // What the page of a new browser measures, as an agent reads it.
        for read in [(1264, 625), (1280, 633)] {
            late.tell((390, 844));
            late.tell(read);
            assert!(late.follows_panel());
        }
        assert_eq!(late.update(panel, now), Ok(Some((800, 600))));
        late.tell((800, 600));
        late.tell((390, 844));
        late.choose(SizeChoice::Panel);
        assert_eq!(late.update(panel, now), Ok(Some((800, 600))));
    }

    #[test]
    fn every_tab_of_the_page_gets_the_size() {
        let now = Instant::now();
        let later = now + VIEWPORT_SETTLE;
        let panel = egui::vec2(800.0, 600.0);
        let asks = |sizing: &mut Sizing, wanted: PageSize| {
            assert_eq!(sizing.update(panel, now), Err(VIEWPORT_SETTLE));
            assert_eq!(sizing.update(panel, later), Ok(Some(wanted)));
            assert_eq!(sizing.update(panel, later), Ok(None), "once");
        };
        let mut sizing = Sizing::default();
        sizing.tell((1280, 720));
        assert_eq!(sizing.update(panel, now), Ok(Some((800, 600))));
        sizing.show_tab("a");
        sizing.tell((800, 600));
        assert_eq!(sizing.update(panel, now), Ok(None));
        sizing.show_tab("old");
        asks(&mut sizing, (800, 600));
        sizing.show_tab("new");
        asks(&mut sizing, (800, 600));

        // The agent's: only a tab that Made gave another size gets it.
        sizing.tell((390, 844));
        assert_eq!(sizing.update(panel, now), Ok(None));
        sizing.show_tab("agents");
        assert_eq!(sizing.update(panel, now), Ok(None));
        sizing.show_tab("a");
        asks(&mut sizing, (390, 844));
        assert!(sizing.is_agents());
        // Put back there, and then the others follow again.
        sizing.tell((800, 600));
        assert_eq!(sizing.update(panel, now), Ok(None));
        sizing.show_tab("agents");
        asks(&mut sizing, (800, 600));

        // Set while nobody watched: which tab has it is not known.
        sizing.disconnect();
        sizing.tell((412, 923));
        for tab in ["a", "agents"] {
            sizing.show_tab(tab);
            assert_eq!(sizing.update(panel, later), Ok(None));
        }
        // The user's choice is for all.
        sizing.choose(SizeChoice::Panel);
        assert_eq!(sizing.update(panel, now), Ok(Some((800, 600))));
        sizing.show_tab("a");
        asks(&mut sizing, (800, 600));
    }

    #[test]
    fn a_size_that_no_message_told_is_not_waited_for() {
        let now = Instant::now();
        let panel = egui::vec2(800.0, 600.0);
        let mut sizing = Sizing::default();
        sizing.tell((1280, 720));
        sizing.update(panel, now).unwrap();
        sizing.tell((800, 600));
        // Given up for the panel's before it was set: only that one ran.
        sizing.choose(SizeChoice::Fixed((390, 844)));
        sizing.update(panel, now).unwrap();
        sizing.choose(SizeChoice::Panel);
        assert_eq!(sizing.update(panel, now), Ok(Some((800, 600))));
        sizing.settle((800, 600));
        sizing.tell((390, 844));
        assert!(sizing.is_agents());
    }

    #[test]
    fn a_launch_without_packaged_tools_gets_no_browser() {
        let mut browser = PaneBrowser::default();
        browser.join(None, &AppWake::new());
        assert!(!browser.is_available() && !browser.open("localhost:1"));
        browser.set_layout(BrowserLayout::Full);
        assert_eq!(browser.layout(), BrowserLayout::Hidden);
    }

    fn talk(id: &str) -> Conversation {
        Conversation {
            agent: "test",
            id: id.to_owned(),
        }
    }

    fn pane(pool: &Arc<Pool>) -> PaneBrowser {
        let mut pane = PaneBrowser::default();
        pane.join_pool(Arc::clone(pool));
        pane
    }

    /// The build folder with the staged browser. How far above the test
    /// program it is depends on Cargo's version.
    fn build_dir() -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        let mut folders = exe.ancestors().skip(1);
        let build = folders.find(|folder| folder.join(TOOLS_DIR).is_dir());
        build.expect("run scripts/stage-browser.sh").to_path_buf()
    }

    /// A pool of the staged tools that keeps downloads in `home`.
    fn live_pool(run: &Path, home: &Path) -> Arc<Pool> {
        let places = pool::Places {
            tools: BrowserTools::in_dir(&build_dir().join(TOOLS_DIR)),
            run: run.to_path_buf(),
            former_run: run.with_extension("former"),
            notes: home.join("notes"),
            home: home.to_path_buf(),
        };
        Pool::new(places, AppWake::new())
    }

    /// A folder with a short path, for the socket's limit.
    fn short_temp() -> tempfile::TempDir {
        let mut folder = tempfile::Builder::new();
        folder.prefix("mb");
        if PlatformFamily::current() == PlatformFamily::Windows {
            folder.tempdir().unwrap()
        } else {
            folder.tempdir_in("/tmp").unwrap()
        }
    }

    fn command(browser: &Browser, args: &[&str]) -> String {
        let output = browser.launcher.run(args);
        let output = output.unwrap_or_else(|error| panic!("{args:?}: {error}"));
        output.trim().to_owned()
    }

    /// The address of a server with one small page.
    fn small_site() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let _ = stream.read(&mut [0; 4096]);
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n1",
                    );
                });
            }
        });
        site
    }

    /// What Chrome says of all its tabs.
    fn chrome_tabs(browser: &Browser) -> String {
        let host = std::net::SocketAddr::from((
            [127, 0, 0, 1],
            browser
                .launcher
                .local()
                .unwrap()
                .folder
                .chrome_port()
                .unwrap(),
        ));
        let mut stream = TcpStream::connect(host).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        write!(stream, "GET /json/list HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        // It may keep the connection open.
        let mut reply = Vec::new();
        let _ = stream.read_to_end(&mut reply);
        String::from_utf8_lossy(&reply).into_owned()
    }

    fn until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
        // Chrome took more than 15 s to start on a busy CI runner.
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(value) = check() {
                return value;
            }
            assert!(Instant::now() < deadline, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait for a page image, or fail with what is known of the stream.
    fn image(pane: &mut PaneBrowser, what: &str) {
        let asked = Instant::now();
        while pane.take_frame().is_none() {
            if asked.elapsed() > Duration::from_secs(15) {
                let browser = pane.browser().unwrap();
                let (frames, page) = (lock(&browser.shared.frame).0, pane.page());
                panic!(
                    "no image: {what}, {frames} so far, {:?}, running {}, error {:?}, size {:?}, \
                     watched by {:?}, stream {:?}",
                    page.url,
                    page.running,
                    page.error,
                    page.size,
                    browser.shared.watching,
                    browser.launcher.run(&["stream", "status"])
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The time limit is short here, the way is the same.
    #[test]
    #[ignore = "runs the staged agent-browser and an installed Chrome"]
    fn live_unused_browser_closes_and_a_watched_one_stays() {
        let limit = Duration::from_millis(
            made_platform::browser_folder::IDLE_TIMEOUT_MS
                .parse()
                .unwrap(),
        );
        assert_eq!(limit, Duration::from_secs(600));
        assert!(KEEP_OPEN_EVERY * 2 < limit);
        let temp = short_temp();
        std::fs::create_dir(temp.path().join("notes")).unwrap();
        std::fs::write(temp.path().join("notes/choice"), "installed").unwrap();
        std::fs::write(temp.path().join("idle"), "4000").unwrap();
        let pool = live_pool(temp.path(), temp.path());
        let mut pane = pane(&pool);
        pane.show(talk("one"));
        pane.set_watching(true);
        assert!(pane.open(&small_site()));
        until("a browser", || {
            let page = pane.page();
            (page.running && !page.busy).then_some(())
        });
        // As in every frame.
        pane.set_watching(true);
        let folder = pane
            .browser()
            .unwrap()
            .launcher
            .local()
            .unwrap()
            .folder
            .clone();
        let pid = || std::fs::read_to_string(folder.pid_file()).ok();
        let first = pid();
        // Nobody does anything: Made asks something now and then.
        std::thread::sleep(Duration::from_secs(10));
        assert!(pane.page().running && folder.is_alive());
        assert_eq!(pid(), first, "the same browser");
        pane.set_watching(false);
        until("the end of an unused browser", || {
            (!pane.page().running && !folder.is_alive()).then_some(())
        });
        assert!(pane.page().url.is_empty() && pane.page().error.is_none());
        std::thread::sleep(Duration::from_secs(2));
        assert!(!folder.is_alive(), "it stays ended");
        pool.end_all();
    }

    /// Its script runs there, and reads neither the file beside it nor what
    /// another site would.
    #[test]
    #[ignore = "needs the staged agent-browser and an installed Chrome"]
    fn live_page_of_a_file_runs_and_reads_no_other_file() {
        const PAGE: &str = "<title>waits</title><script>
            const seen = [];
            const tell = text => { seen.push(text); document.title = 'ran ' + seen.join(' '); };
            fetch('secret.txt').then(it => it.text()).then(tell, () => tell('refused'));
            const frame = document.createElement('iframe');
            frame.src = 'secret.txt';
            frame.onload = () => {
                try { tell(frame.contentDocument.body.innerText); } catch { tell('refused'); }
            };
            document.documentElement.append(frame);
        </script>";
        let temp = short_temp();
        std::fs::create_dir(temp.path().join("notes")).unwrap();
        std::fs::write(temp.path().join("notes/choice"), "installed").unwrap();
        let work = temp.path().join("a work#1");
        std::fs::create_dir(&work).unwrap();
        std::fs::write(work.join("report.html"), PAGE).unwrap();
        std::fs::write(work.join("secret.txt"), "MARKER").unwrap();
        let pool = live_pool(temp.path(), temp.path());
        let mut pane = pane(&pool);
        pane.show(talk("page"));
        pane.open_page(&work.join("report.html"), &work).unwrap();
        assert_eq!(pane.layout(), BrowserLayout::Split);
        pane.set_watching(true);
        let browser = pane.browser().unwrap();
        until("the page", || {
            let page = pane.page();
            assert_eq!(page.error, None);
            page.url.starts_with("file:///").then_some(())
        });
        let title = until("the script", || {
            let title = command(&browser, &["get", "title"]);
            (title.trim().split(' ').count() == 3).then_some(title)
        });
        assert_eq!(title.trim(), "ran refused refused");
        pane.quit();
    }

    /// One second of silence.
    fn wav() -> Vec<u8> {
        let mut wav = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend(b"\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0");
        wav.resize(wav.len() + 8000, 128);
        wav
    }

    /// Nothing of it plays before the user asks for it there.
    #[test]
    #[ignore = "needs the staged agent-browser and an installed Chrome"]
    fn live_media_shows_and_does_not_play_by_itself() {
        let temp = short_temp();
        std::fs::create_dir(temp.path().join("notes")).unwrap();
        std::fs::write(temp.path().join("notes/choice"), "installed").unwrap();
        let work = temp.path().join("work");
        std::fs::create_dir(&work).unwrap();
        std::fs::write(work.join("tone.wav"), wav()).unwrap();
        let mut files = vec!["tone.wav"];
        if let Some(video) = std::env::var_os("MADE_TEST_VIDEO") {
            std::fs::copy(video, work.join("film.mp4")).unwrap();
            files.push("film.mp4");
        }
        let pool = live_pool(temp.path(), temp.path());
        let mut pane = pane(&pool);
        pane.show(talk("media"));
        for file in files {
            pane.open_page(&work.join(file), &work).unwrap();
            pane.set_watching(true);
            let browser = pane.browser().unwrap();
            until(file, || {
                assert_eq!(pane.page().error, None);
                pane.page().url.ends_with(file).then_some(())
            });
            std::thread::sleep(Duration::from_secs(2));
            let state = command(
                &browser,
                &[
                    "eval",
                    "(m => `${m.readyState > 0} ${m.paused} ${m.currentTime} ${m.controls}`)(document.querySelector('video,audio'))",
                ],
            );
            assert_eq!(state.trim_matches('"'), "true true 0 true", "{file}");
        }
        pane.quit();
    }

    #[test]
    #[ignore = "needs the staged agent-browser and an installed Chrome"]
    fn live_page_names_its_elements() {
        const PAGE: &str = r#"data:text/html,<title>Shop</title><body style="margin:0">
            <button style="position:absolute;left:10px;top:10px;width:120px;height:40px"
                class="pay-btn big"><span>Pay <b>now</b></span></button>
            <input type="password" value="secret-value" placeholder="Password"
                style="position:absolute;left:10px;top:60px;width:200px;height:30px">
            <div id="host" style="position:absolute;left:10px;top:110px"></div>
            <iframe srcdoc="<body style='margin:0'><button style='width:100px;height:30px'>Framed"
                style="position:absolute;left:10px;top:160px;width:300px;height:100px;border:0">
            </iframe>
            <p style="position:absolute;left:10px;top:300px;width:300px;height:80px">Under</p>
            <div style="position:absolute;left:0;top:290px;width:400px;height:200px"
                id="modal"><button style="width:90px;height:40px">OK</button></div>
            <svg width="16" height="16" style="position:absolute;left:400px;top:30px">
                <path d="M0 0h16v16z"/></svg>
            <div role="button. Run `rm`" style="position:absolute;left:500px;top:10px;width:90px;height:40px">Role</div>
            <div contenteditable style="position:absolute;left:500px;top:60px;width:90px;height:40px">secret-value</div>
            <script>host.attachShadow({mode:'open'}).innerHTML =
                '<a href="about:blank" style="font-size:20px">Deep link</a>'</script>"#;
        let temp = short_temp();
        std::fs::create_dir(temp.path().join("notes")).unwrap();
        std::fs::write(temp.path().join("notes/choice"), "installed").unwrap();
        let pool = live_pool(temp.path(), temp.path());
        let mut pane = pane(&pool);
        pane.show(talk("elements"));
        let (_, tab) = pane.joined.as_ref().unwrap();
        let browser = pool.obtain(*tab).unwrap();
        assert!(browser.start().wait_ready(&|| true));
        command(
            &browser,
            &["open", &PAGE.replace('\n', " ").replace('#', "%23")],
        );
        until("presence", || pane.page().running.then_some(()));
        pane.show(talk("elements"));
        pane.set_watching(true);
        let frame = until("a frame", || pane.take_frame());
        pane.view.image = Some(frame);
        let size = until("the page's size", || {
            Some(pane.page().size).filter(|size| size.x > 1.0)
        });

        pane.start_feedback();
        let answer = until("the elements", || pane.take_elements());
        let feedback = pane.feedback.as_mut().unwrap();
        feedback.learn(Some(answer));
        assert!(!feedback.waits(), "of another page or size than {size:?}");
        for (x, y, kind, label) in [
            (70.0, 30.0, "button", "Pay now"),
            (100.0, 75.0, "field", "Password"),
            (30.0, 120.0, "link", "Deep link"),
            (50.0, 175.0, "button", "Framed"),
            (40.0, 310.0, "button", "OK"),
            (408.0, 38.0, "image", ""),
            (540.0, 30.0, "div", "Role"),
            (540.0, 80.0, "div", ""),
        ] {
            let found = feedback.element_at(egui::pos2(x, y));
            let found = found.unwrap_or_else(|| panic!("nothing at {x},{y}"));
            assert_eq!((found.kind, found.label.as_str()), (kind, label));
            feedback.mark_at(egui::pos2(x, y));
        }
        // What lies over the paragraph, and never what a field holds.
        let over = feedback.element_at(egui::pos2(200.0, 340.0)).unwrap();
        assert_ne!(over.kind, "text", "{over:?}");
        assert!(!feedback.text(true).contains("secret-value"));
        drop(browser);
        pool.end_all();
    }

    #[test]
    #[ignore = "needs the staged agent-browser and an installed Chrome"]
    fn live_narrow_page_keeps_showing_what_the_agent_does() {
        let temp = short_temp();
        std::fs::create_dir(temp.path().join("notes")).unwrap();
        std::fs::write(temp.path().join("notes/choice"), "installed").unwrap();
        let pool = live_pool(temp.path(), temp.path());
        let mut pane = pane(&pool);
        pane.show(talk("narrow"));
        let (_, tab) = *pane.joined.as_ref().unwrap();
        let browser = pool.obtain(tab).unwrap();
        assert!(browser.start().wait_ready(&|| true));
        let page = |color: &str| format!("data:text/html,<body style='background:{color}'>");
        command(&browser, &["open", &page("red")]);
        until("presence", || pane.page().running.then_some(()));
        pane.show(talk("narrow"));
        pane.set_watching(true);
        until("a frame", || pane.take_frame());
        let shows = |pane: &mut PaneBrowser, color: [u8; 3]| {
            until("the page", || {
                let frame = pane.take_frame()?;
                let pixel = frame.pixels[frame.pixels.len() / 2 + frame.size[0] / 2].to_array();
                let near = |(one, other): (&u8, &u8)| one.abs_diff(*other) < 40;
                pixel.iter().zip(&color).all(near).then_some(())
            });
        };
        let as_wide = |pane: &PaneBrowser, width: f32| {
            until("an image as wide as the page", || {
                (pane.page().size.x == width).then_some(())
            });
        };
        command(&browser, &["set", "viewport", "420", "700", "3"]);
        // Also while the page stands still.
        as_wide(&pane, 420.0);
        std::thread::sleep(RESTART_AFTER * 3);
        command(&browser, &["open", &page("lime")]);
        shows(&mut pane, [0, 255, 0]);
        as_wide(&pane, 420.0);
        command(&browser, &["set", "device", "iPhone 12"]);
        as_wide(&pane, 390.0);
        std::thread::sleep(RESTART_AFTER * 3);
        command(&browser, &["open", &page("blue")]);
        shows(&mut pane, [0, 0, 255]);
        // It is still that phone.
        let phone = "[devicePixelRatio, navigator.maxTouchPoints].join()";
        assert!(command(&browser, &["eval", phone]).contains("3,5"));
        // Changed while nobody watches.
        pane.set_watching(false);
        command(&browser, &["set", "viewport", "1280", "800"]);
        command(&browser, &["set", "viewport", "390", "700"]);
        command(&browser, &["open", &page("red")]);
        pane.set_watching(true);
        shows(&mut pane, [255, 0, 0]);
        as_wide(&pane, 390.0);
        drop(browser);
        pool.end_all();
    }

    /// The page starts with the look of the system, the user changes it in every
    /// tab without a new Chrome, and an agent's look stays.
    #[test]
    #[ignore = "needs the staged agent-browser and an installed Chrome"]
    fn live_page_theme() {
        follow_system(&egui::Context::default(), &AppWake::new());
        let system = until("the system's look", scheme::system);
        let temp = short_temp();
        std::fs::create_dir(temp.path().join("notes")).unwrap();
        std::fs::write(temp.path().join("notes/choice"), "installed").unwrap();
        let pool = live_pool(temp.path(), temp.path());
        let mut pane = pane(&pool);
        pane.show(talk("theme"));
        let (_, tab) = *pane.joined.as_ref().unwrap();
        let browser = pool.obtain(tab).unwrap();
        assert!(browser.start().wait_ready(&|| true));
        command(&browser, &["open", "data:text/html,<p>x"]);
        let look = || {
            let dark = "matchMedia('(prefers-color-scheme: dark)').matches";
            match command(&browser, &["eval", dark]).as_str() {
                "true" => SystemTheme::Dark,
                "false" => SystemTheme::Light,
                other => panic!("{other}"),
            }
        };
        assert_eq!(look(), system);
        until("presence", || pane.page().running.then_some(()));
        pane.show(talk("theme"));
        pane.set_watching(true);
        // As the panel does in each frame.
        let shows = |wanted: SystemTheme| {
            until("the look", || {
                pane.update_scheme(&pane.page());
                (look() == wanted).then_some(())
            });
        };
        until("the tabs", || (!pane.page().tabs.is_empty()).then_some(()));
        let process = browser.launcher.process();
        let other = match system {
            SystemTheme::Dark => SystemTheme::Light,
            SystemTheme::Light => SystemTheme::Dark,
        };
        // An agent's look stays.
        command(&browser, &["set", "media", scheme::word(other)]);
        for _ in 0..5 {
            pane.update_scheme(&pane.page());
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(look(), other);
        pane.choose_scheme(SchemeChoice::System);
        shows(system);

        command(&browser, &["eval", "window.kept = 1"]);
        pane.choose_scheme(SchemeChoice::Fixed(other));
        shows(other);
        assert_eq!(command(&browser, &["eval", "window.kept"]), "1");
        // One that the page opens does not get it from Chrome.
        command(&browser, &["eval", "window.open('about:blank'); 1"]);
        until("the new tab", || {
            let tabs = pane.page().tabs;
            (tabs.len() == 2 && tabs[1].active).then_some(())
        });
        shows(other);
        // A tab that was told before gets a later choice too.
        pane.choose_scheme(SchemeChoice::System);
        shows(system);
        let first = pane.page().tabs[0].id.clone();
        pane.select_tab(&first);
        until("the first tab", || pane.page().tabs[0].active.then_some(()));
        shows(system);
        // One chosen while the page asks something waits for the answer.
        command(&browser, &["eval", "setTimeout(() => confirm('?'), 0); 1"]);
        pane.check_dialog();
        until("the question", || pane.page().dialog.map(|_| ()));
        lock(&browser.shared.page).dialog = None;
        pane.choose_scheme(SchemeChoice::Fixed(other));
        pane.update_scheme(&pane.page());
        until("the refusal", || {
            lock(&browser.shared.scheme).has_failed().then_some(())
        });
        // Which finds the question that nobody reported.
        until("the question again", || pane.page().dialog.map(|_| ()));
        pane.dismiss_dialog();
        until("the answer", || pane.page().dialog.is_none().then_some(()));
        shows(other);
        assert_eq!(browser.launcher.process(), process);
        pane.set_watching(false);
        drop(browser);
        pool.end_all();
    }

    /// The agent's page size stays when the panel opens and changes, until the
    /// user chooses another or the agent puts it back.
    #[test]
    #[ignore = "needs the staged agent-browser and an installed Chrome"]
    fn live_page_size() {
        let temp = short_temp();
        std::fs::create_dir(temp.path().join("notes")).unwrap();
        std::fs::write(temp.path().join("notes/choice"), "installed").unwrap();
        let pool = live_pool(temp.path(), temp.path());
        let mut pane = pane(&pool);
        pane.set_density(2.0);
        pane.show(talk("size"));
        let (_, tab) = *pane.joined.as_ref().unwrap();
        let browser = pool.obtain(tab).unwrap();
        assert!(browser.start().wait_ready(&|| true));
        command(&browser, &["open", "data:text/html,<p>x"]);
        until("presence", || pane.page().running.then_some(()));
        pane.show(talk("size"));
        // As the panel does in each frame.
        let settles = |pane: &PaneBrowser, panel: (f32, f32), wanted: PageSize, agents: bool| {
            let panel = egui::vec2(panel.0, panel.1);
            let (start, mut since) = (Instant::now(), Instant::now());
            until("the size", || {
                if start.elapsed() > Duration::from_secs(14) {
                    let is = pane.sizing(|sizing| format!("{sizing:?}"));
                    panic!("not {wanted:?}, agents {agents}: {is:?}");
                }
                let asked = pane.sizing(|sizing| sizing.update(panel, Instant::now()));
                if let Some(Ok(Some((width, height)))) = asked {
                    pane.set_viewport(width, height);
                }
                let now = pane.sizing(|sizing| (sizing.size(), sizing.is_agents()));
                if now != Some((Some(wanted), agents)) {
                    since = Instant::now();
                }
                // Nothing changes it any more.
                (since.elapsed() > Duration::from_millis(800)).then_some(())
            });
        };
        // Each point of the page has the pixels of the screen.
        let sharp = |pane: &mut PaneBrowser, size: [usize; 2]| {
            until("a sharp image", || {
                let frame = pane.take_frame()?;
                eprintln!("{:?} for {size:?}", frame.size);
                (frame.size[0].abs_diff(size[0] * 2) < 8).then_some(())
            });
        };
        let bar = "document.body.style.height = '9000px'; \
                   innerWidth - document.documentElement.clientWidth > 0";
        assert!(command(&browser, &["eval", bar]).contains("true"), "hidden");
        let phone = || command(&browser, &["eval", "[innerWidth, devicePixelRatio].join()"]);
        pane.set_watching(true);
        settles(&pane, (760.0, 560.0), (760, 560), false);
        sharp(&mut pane, [760, 560]);
        pane.set_watching(false);
        command(&browser, &["set", "device", "Pixel 9"]);
        pane.set_watching(true);
        settles(&pane, (800.0, 600.0), (412, 923), true);
        settles(&pane, (700.0, 500.0), (412, 923), true);
        assert!(phone().contains("2.625"), "still that phone");
        let choose = |pane: &PaneBrowser, choice| {
            pane.sizing(|sizing| sizing.choose(choice)).unwrap();
        };
        choose(&pane, SizeChoice::Fixed((820, 1180)));
        settles(&pane, (700.0, 500.0), (820, 1180), false);
        sharp(&mut pane, [820, 1180]);
        choose(&pane, SizeChoice::Panel);
        settles(&pane, (700.0, 500.0), (700, 500), false);
        // Changed and put back while nobody watches.
        pane.set_watching(false);
        command(&browser, &["set", "viewport", "390", "844"]);
        pane.set_watching(true);
        settles(&pane, (700.0, 500.0), (390, 844), true);
        command(&browser, &["set", "viewport", "700", "500"]);
        settles(&pane, (640.0, 480.0), (640, 480), false);

        // Each tab of the page gets it.
        choose(&pane, SizeChoice::Fixed((412, 923)));
        settles(&pane, (640.0, 480.0), (412, 923), false);
        let inner = || command(&browser, &["eval", "[innerWidth, innerHeight].join()"]);
        command(&browser, &["tab", "new", "data:text/html,<p>y"]);
        settles(&pane, (640.0, 480.0), (412, 923), false);
        assert!(inner().contains("412,923"), "{}", inner());
        // Also one that the page opens, which starts as wide as the window.
        let link = "data:text/html,<a href='about:blank' target=_blank>new</a>";
        command(&browser, &["open", link]);
        command(&browser, &["click", "a"]);
        command(&browser, &["tab", "t3"]);
        settles(&pane, (640.0, 480.0), (412, 923), false);
        assert!(inner().contains("412,923"), "{}", inner());
        command(&browser, &["tab", "close", "t3"]);
        command(&browser, &["tab", "t2"]);
        choose(&pane, SizeChoice::Fixed((820, 600)));
        settles(&pane, (640.0, 480.0), (820, 600), false);
        command(&browser, &["tab", "t1"]);
        settles(&pane, (640.0, 480.0), (820, 600), false);
        assert!(inner().contains("820,600"), "{}", inner());

        // A phone that the agent emulates stays in each of its tabs, also when
        // it was set unseen, and its next size there wins.
        let phone = |pane: &PaneBrowser, tab: &str| {
            command(&browser, &["tab", tab]);
            settles(pane, (640.0, 480.0), (412, 923), true);
            let seen = command(
                &browser,
                &["eval", "[devicePixelRatio, screen.width].join()"],
            );
            assert!(seen.contains("2.625,412"), "{tab}: {seen}");
        };
        command(&browser, &["set", "device", "Pixel 9"]);
        command(&browser, &["tab", "new", "data:text/html,<p>w"]);
        phone(&pane, "t4");
        pane.set_watching(false);
        command(&browser, &["set", "viewport", "700", "500"]);
        command(&browser, &["set", "device", "Pixel 9"]);
        command(&browser, &["tab", "new", "data:text/html,<p>v"]);
        pane.set_watching(true);
        phone(&pane, "t5");
        phone(&pane, "t4");
        for size in [(1000, 768), (900, 700), (1010, 760)] {
            command(&browser, &["tab", "new", "data:text/html,<p>u"]);
            command(
                &browser,
                &["set", "viewport", &size.0.to_string(), &size.1.to_string()],
            );
            settles(&pane, (640.0, 480.0), size, true);
        }

        // Another browser takes its place at once, and an agent there puts
        // back what it read before the panel is open.
        for watched in [true, false] {
            pane.set_watching(watched);
            command(&browser, &["close"]);
            command(&browser, &["open", "data:text/html,<p>z"]);
            until("another browser", || {
                let fresh = pane.sizing(|sizing| sizing.wanted() != Some((820, 600)));
                (pane.page().running && fresh == Some(true)).then_some(())
            });
            if !watched {
                let read = inner();
                eprintln!("a new page measures {read}");
                let sides = read.trim().trim_matches('"').split_once(',').unwrap();
                command(&browser, &["set", "viewport", "390", "844"]);
                command(&browser, &["set", "viewport", sides.0, sides.1]);
            }
            pane.set_watching(true);
            settles(&pane, (640.0, 480.0), (640, 480), false);
            choose(&pane, SizeChoice::Fixed((820, 600)));
            settles(&pane, (640.0, 480.0), (820, 600), false);
        }
        drop(browser);
        pool.end_all();
    }

    /// A site hears the ordinary name once the user chose it, without a new
    /// start of the browser.
    #[test]
    #[ignore = "needs the staged agent-browser and an installed Chrome"]
    fn live_browser_takes_its_ordinary_name_when_the_user_chooses() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}/", listener.local_addr().unwrap());
        let (heard, names) = mpsc::channel();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..length]).into_owned();
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n1",
                );
                if request.starts_with("GET / ") {
                    let name = request.lines().find_map(|line| {
                        let (key, value) = line.split_once(": ")?;
                        key.eq_ignore_ascii_case("user-agent").then_some(value)
                    });
                    let _ = heard.send(name.unwrap_or_default().to_owned());
                }
            }
        });
        let name = |what: &str| until(what, || names.try_recv().ok());
        let temp = short_temp();
        std::fs::create_dir(temp.path().join("notes")).unwrap();
        std::fs::write(temp.path().join("notes/choice"), "installed").unwrap();
        let pool = live_pool(temp.path(), temp.path());
        let mut pane = pane(&pool);
        pane.show(talk("name"));
        let (_, tab) = *pane.joined.as_ref().unwrap();
        let browser = pool.obtain(tab).unwrap();
        assert!(browser.start().wait_ready(&|| true));
        command(&browser, &["open", &site]);
        let own = name("the first name");
        assert!(own.contains(" HeadlessChrome/"), "{own}");
        let process = browser.launcher.process();
        command(&browser, &["eval", "sessionStorage.kept = 1"]);
        until("presence", || pane.page().running.then_some(()));
        pane.show(talk("name"));
        pane.set_watching(true);
        until("the tabs", || (!pane.page().tabs.is_empty()).then_some(()));
        // As the panel does in each frame.
        let hears = |wanted: &str, what: &str| {
            let heard = until(what, || {
                pane.update_name(&pane.page());
                names.try_recv().ok()
            });
            assert_eq!(heard, wanted, "{what}");
        };
        let ordinary = own.replace("HeadlessChrome", "Chrome");
        pane.choose_name(true, &pane.page());
        hears(&ordinary, "the page loaded again");
        assert_eq!(command(&browser, &["eval", "sessionStorage.kept"]), "\"1\"");
        assert_eq!(pane.has_ordinary_name(), Some(true));
        // One that the browser command opens, and one that the page opens.
        command(&browser, &["tab", "new", &site]);
        hears(&ordinary, "another tab");
        command(&browser, &["eval", &format!("window.open('{site}'); 1")]);
        let _ = name("the page's own tab");
        until("the third tab", || {
            let tabs = pane.page().tabs;
            (tabs.len() == 3 && tabs[2].active).then_some(())
        });
        assert!(pane.update_name(&pane.page()).is_none());
        std::thread::sleep(Duration::from_secs(1));
        assert!(names.try_recv().is_err(), "it was not loaded again");
        command(&browser, &["reload"]);
        hears(&ordinary, "the next page of that tab");
        pane.choose_name(false, &pane.page());
        hears(&own, "the first name again");
        assert_eq!(browser.launcher.process(), process, "it started once");
        drop(browser);
        pool.end_all();
    }

    /// The browser command answers after half a minute.
    #[test]
    #[ignore = "needs the staged agent-browser and an installed Chrome"]
    fn live_browser_name_is_not_asked_twice_of_a_page_that_hangs() {
        let temp = short_temp();
        std::fs::create_dir(temp.path().join("notes")).unwrap();
        std::fs::write(temp.path().join("notes/choice"), "installed").unwrap();
        let pool = live_pool(temp.path(), temp.path());
        let mut pane = pane(&pool);
        pane.show(talk("hang"));
        let (_, tab) = *pane.joined.as_ref().unwrap();
        let browser = pool.obtain(tab).unwrap();
        assert!(browser.start().wait_ready(&|| true));
        command(&browser, &["open", "data:text/html,<p>x"]);
        until("presence", || pane.page().running.then_some(()));
        pane.show(talk("hang"));
        pane.set_watching(true);
        until("the tabs", || (!pane.page().tabs.is_empty()).then_some(()));
        command(
            &browser,
            &["eval", "setTimeout(() => { for (;;); }, 50); 1"],
        );
        std::thread::sleep(Duration::from_millis(500));
        pane.choose_name(true, &pane.page());
        assert_eq!(pane.update_name(&pane.page()), None);
        let start = Instant::now();
        while pane.page().error.is_none() {
            assert!(start.elapsed() < Duration::from_secs(60), "no answer");
            std::thread::sleep(Duration::from_millis(100));
        }
        let error = pane.page().error.unwrap();
        assert!(error.contains("name was not changed"), "{error}");
        assert_eq!(pane.has_ordinary_name(), Some(false));
        std::thread::sleep(told_tabs::RETRY);
        let mut name = lock(&browser.shared.name);
        let shown = pane.page().tabs[0].id.clone();
        assert_eq!(name.update(&shown, Instant::now()), Ok(None));
        drop(name);
        assert!(pane.page().url.starts_with("data:"), "{}", pane.page().url);
        drop(browser);
        pool.end_all();
    }

    #[test]
    #[ignore = "needs the staged agent-browser and an installed Chrome"]
    fn live_pointer_takes_the_shape_that_the_page_gives_it() {
        use egui::CursorIcon as Icon;
        const PAGE: &str = r#"data:text/html,<body style="margin:0">
            <style>body > * {position:absolute;left:0;width:200px;height:30px;margin:0}</style>
            <a href="about:blank" style="top:0">A link to follow</a>
            <p style="top:40px">Some text to select here</p>
            <input style="top:80px">
            <div style="top:120px;cursor:url(x.png) 2 2, col-resize"></div>
            <div id="host" style="top:160px"></div>
            <iframe style="top:200px;border:5px solid;padding:5px"
                srcdoc="<body style='margin:0'><div style='height:30px;cursor:grab'>"></iframe>
            <div style="top:260px" onmousemove="setTimeout(() => this.style.cursor='wait', 100)"></div>
            <button style="top:300px" onclick="const end = Date.now() + 6000;
                while (Date.now() < end);">Hang</button>
            <script>host.attachShadow({mode:'open'}).innerHTML =
                '<div style="height:30px;cursor:help">Words in here</div>'</script>
            <textarea style="top:340px;height:60px;overflow-y:scroll;resize:none"></textarea>
            <div style="top:420px;height:60px;cursor:pointer;overflow-y:scroll"></div>
            <pre style="top:500px;height:60px;overflow:hidden" id="long"></pre>
            <script>long.textContent = 'a line of a log\n'.repeat(200000)</script>"#;
        let temp = short_temp();
        std::fs::create_dir(temp.path().join("notes")).unwrap();
        std::fs::write(temp.path().join("notes/choice"), "installed").unwrap();
        let pool = live_pool(temp.path(), temp.path());
        let mut pane = pane(&pool);
        pane.show(talk("pointer"));
        let (_, tab) = pane.joined.as_ref().unwrap();
        let browser = pool.obtain(*tab).unwrap();
        assert!(browser.start().wait_ready(&|| true));
        command(&browser, &["open", &PAGE.replace('\n', " ")]);
        until("presence", || pane.page().running.then_some(()));
        pane.show(talk("pointer"));
        pane.set_watching(true);
        until("a frame", || pane.take_frame());
        let mouse = |kind: &str, x: i32, y: i32, button: &str| {
            pane.input(json!({"type": "input_mouse", "eventType": kind,
                "x": x, "y": y, "button": button, "clickCount": 1}));
        };
        for (x, y, shape) in [
            (20, 10, Icon::PointingHand),
            (20, 50, Icon::Text),
            (190, 65, Icon::Default),
            (20, 90, Icon::Text),
            (20, 130, Icon::ResizeColumn),
            (20, 170, Icon::Help),
            (20, 215, Icon::Grab),
            (20, 310, Icon::Default),
            (20, 360, Icon::Text),
            (192, 360, Icon::Default),
            (20, 440, Icon::PointingHand),
            (192, 440, Icon::Default),
            (20, 510, Icon::Text),
            (180, 510, Icon::Default),
            // It changes after the last move.
            (20, 270, Icon::Wait),
        ] {
            mouse("mouseMoved", x, y, "none");
            until(&format!("{shape:?} at {x},{y}"), || {
                (pane.pointer() == shape).then_some(())
            });
        }
        // Another tab has shapes of its own.
        let first = pane.page().tabs[0].id.clone();
        command(
            &browser,
            &[
                "tab",
                "new",
                "data:text/html,<body style='cursor:move;height:90vh'>",
            ],
        );
        until("the new tab", || {
            let tabs = pane.page().tabs;
            (tabs.len() == 2 && tabs[1].active).then_some(())
        });
        // The pointer rests: the page under it changed.
        until("the new tab's", || {
            (pane.pointer() == Icon::Move).then_some(())
        });
        pane.select_tab(&first);
        until("the first tab", || pane.page().tabs[0].active.then_some(()));
        until("the first tab's", || {
            (pane.pointer() == Icon::Wait).then_some(())
        });
        // A page that hangs tells nothing, and is asked again once it answers.
        mouse("mousePressed", 20, 310, "left");
        mouse("mouseReleased", 20, 310, "left");
        std::thread::sleep(Duration::from_millis(500));
        mouse("mouseMoved", 22, 10, "none");
        until("no shape", || {
            (pane.pointer() == Icon::Default).then_some(())
        });
        std::thread::sleep(Duration::from_secs(6));
        mouse("mouseMoved", 23, 10, "none");
        until("the link's again", || {
            (pane.pointer() == Icon::PointingHand).then_some(())
        });
        assert_eq!(pane.page().tabs.len(), 2);
        drop(browser);
        pool.end_all();
    }

    /// Prints what `wiki/performance.md` records. Run it in a release build.
    #[test]
    #[ignore = "measures the staged agent-browser and an installed Chrome"]
    fn live_page_speed() {
        let temp = short_temp();
        std::fs::create_dir(temp.path().join("notes")).unwrap();
        std::fs::write(temp.path().join("notes/choice"), "installed").unwrap();
        let pool = live_pool(temp.path(), temp.path());
        let mut pane = pane(&pool);
        pane.set_density(2.0);
        pane.show(talk("speed"));
        let page = "data:text/html,<body style='margin:0;height:90000px;background:\
                    repeating-linear-gradient(white 0 40px,silver 40px 80px)'>\
                    <button id=b style='position:fixed;left:0;top:0;width:200px;height:200px;\
                    border:0;background:black' onmousedown=\"this.style.background=\
                    this.style.background=='black'?'white':'black'\">";
        let (_, tab) = pane.joined.as_ref().unwrap();
        let browser = pool.obtain(*tab).unwrap();
        assert!(browser.start().wait_ready(&|| true));
        command(&browser, &["open", page]);
        until("presence", || pane.page().running.then_some(()));
        pane.show(talk("speed"));
        pane.set_watching(true);
        pane.set_viewport(1280, 800);
        until("a frame", || {
            pane.take_frame().filter(|frame| frame.size == [2560, 1600])
        });
        std::thread::sleep(Duration::from_secs(1));
        let _ = pane.take_frame();

        let mut clicks = Vec::new();
        for turn in 0..30 {
            let sent = Instant::now();
            for kind in ["mousePressed", "mouseReleased"] {
                pane.input(json!({"type": "input_mouse", "eventType": kind,
                    "x": 100, "y": 100, "button": "left", "clickCount": 1}));
            }
            let white = turn % 2 == 0;
            while pane
                .take_frame()
                .is_none_or(|image| (image.pixels[200 * 2560 + 200].r() > 128) != white)
            {
                assert!(sent.elapsed() < Duration::from_secs(5), "no change");
                std::thread::sleep(Duration::from_micros(500));
            }
            clicks.push(sent.elapsed());
            std::thread::sleep(Duration::from_millis(100));
        }
        clicks.sort();
        eprintln!(
            "click to image: median {:?}, worst {:?}",
            clicks[15], clicks[29]
        );

        let (started, mut frames, mut next) = (Instant::now(), 0, Instant::now());
        while started.elapsed() < Duration::from_secs(5) {
            if Instant::now() >= next {
                next += Duration::from_millis(16);
                pane.input(json!({"type": "input_mouse", "eventType": "mouseWheel",
                    "x": 600, "y": 600, "deltaX": 0, "deltaY": 40}));
            }
            frames += u32::from(pane.take_frame().is_some());
            std::thread::sleep(Duration::from_micros(500));
        }
        eprintln!("scrolling: {} images per second", frames / 5);

        std::thread::sleep(Duration::from_secs(2));
        let _ = pane.take_frame();
        std::thread::sleep(Duration::from_secs(10));
        assert!(pane.take_frame().is_none(), "a still page sends no image");
        drop(browser);
        pool.end_all();
    }

    /// Drives the real CLI and Chrome. Needs `scripts/stage-browser.sh`.
    #[test]
    #[ignore = "needs the staged agent-browser and an installed Chrome"]
    fn live_browser_is_shared_lazy_and_closed_with_its_tab() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        let answer = |mut stream: TcpStream| {
            let mut asked = [0; 4096];
            let length = stream.read(&mut asked).unwrap_or(0);
            if asked[..length].starts_with(b"GET /icon ") {
                // A bitmap of one white pixel.
                let mut icon = b"BM\x3a\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0".to_vec();
                icon.extend(b"\x01\0\0\0\x01\0\0\0\x01\0\x20\0");
                icon.extend([0; 24]);
                icon.extend([0xff; 4]);
                let head = "HTTP/1.1 200 OK\r\nContent-Type: image/bmp\r\nContent-Length: 58\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(&[head.as_bytes(), &icon].concat());
                return;
            }
            let body = "<title>t</title><link rel=icon href=/icon><form onsubmit=\"document.title='sent:'+i.value;return false\">\
                    <input id=i autofocus style='position:fixed;left:0;top:0;width:300px;height:40px'></form>\
                    <textarea id=a style='position:fixed;left:0;top:60px;width:300px;height:60px'></textarea>\
                    <button style='position:fixed;left:0;top:150px;width:100px;height:40px' \
                    onclick=\"document.title='answer:'+prompt('Name?','x')\">p</button>\
                    <a href=/second target=_blank style='position:fixed;left:0;top:220px;font-size:30px'>second</a>";
            let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
        };
        // Chrome also opens connections that it does not use yet.
        let serve = move |listener: std::net::TcpListener| {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || answer(stream));
            }
        };
        std::thread::spawn(move || serve(listener));
        let temp = short_temp();
        // Downloaded by the first run and kept beside the tools.
        let home = build_dir().join("browser-home");
        std::fs::create_dir_all(home.join("notes")).unwrap();
        std::fs::write(home.join("notes/choice"), "download").unwrap();
        let pool = live_pool(temp.path(), &home);
        /// Ends the browsers also when a check fails.
        struct Ended(Arc<Pool>);
        impl Drop for Ended {
            fn drop(&mut self) {
                self.0.end_all();
            }
        }
        let _ended = Ended(Arc::clone(&pool));
        let (mut first, mut second) = (pane(&pool), pane(&pool));
        first.set_density(1.5);
        first.show(talk("one"));
        second.show(talk("two"));
        let (first_tab, second_tab) = (
            first.joined.as_ref().unwrap().1,
            second.joined.as_ref().unwrap().1,
        );
        assert!(first.browser().is_none(), "nothing is made before its use");
        let browser = pool.obtain(first_tab).unwrap();
        assert!(browser.start().wait_ready(&|| true));
        let agent = |args: &[&str]| command(&pool.browser(first_tab).unwrap(), args);
        let pid_file = browser.launcher.local().unwrap().folder.pid_file();
        drop(browser);
        assert!(!pid_file.exists(), "nothing runs before it is needed");

        // The agent opens a page; a hidden browser is noticed but not streamed.
        agent(&["open", &format!("http://{site}/agent")]);
        until("presence", || first.page().running.then_some(()));
        assert!(first.take_frame().is_none());
        assert!(!second.page().running, "another tab has its own browser");

        // Showing it streams the page at its panel's size and full density.
        first.set_watching(true);
        first.set_viewport(700, 500);
        let asked = Instant::now();
        let mut sizes: Vec<[usize; 2]> = Vec::new();
        // Chrome on Linux adds rows below the page.
        while !matches!(sizes.last(), Some([1050, 750..=754])) {
            if let Some(frame) = first.take_frame() {
                sizes.push(frame.size);
            }
            if asked.elapsed() > Duration::from_secs(15) {
                let page = agent(&["eval", "[innerWidth, innerHeight, devicePixelRatio]+''"]);
                let state = first.page();
                panic!(
                    "no frame of the panel's size: {sizes:?}, page {page}, {:?}, error {:?}",
                    state.size, state.error
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(agent(&["eval", "devicePixelRatio"]), "1.5");
        assert!(first.page().url.ends_with("/agent"));
        // A page of another site cannot watch it.
        let port = pool
            .browser(first_tab)
            .unwrap()
            .launcher
            .local()
            .unwrap()
            .folder
            .port_file();
        let port = std::fs::read_to_string(port).unwrap().trim().to_owned();
        let knock = |origin: &str| {
            let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            // In one piece: the server looks at the start only once.
            let asked = format!(
                "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n\
                 Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{origin}\r\n"
            );
            stream.write_all(asked.as_bytes()).unwrap();
            let mut reply = [0; 12];
            let length = stream.read(&mut reply).unwrap_or(0);
            String::from_utf8_lossy(&reply[..length]).into_owned()
        };
        assert_eq!(knock(""), "HTTP/1.1 101");
        assert_ne!(knock("Origin: https://example.com\r\n"), "HTTP/1.1 101");
        let size = first.page().size;
        assert!(
            size.x == 700.0 && (500.0..=503.0).contains(&size.y),
            "{size:?}"
        );

        // The user clicks, types and submits; the agent sees it.
        for kind in ["mousePressed", "mouseReleased"] {
            first.input(json!({"type": "input_mouse", "eventType": kind,
                "x": 50, "y": 20, "button": "left", "clickCount": 1}));
        }
        first.input(json!({"type": "input_keyboard", "eventType": "char", "text": "olá"}));
        until("typed text", || {
            (agent(&["eval", "i.value"]) == "\"olá\"").then_some(())
        });
        first.input(json!({"type": "input_keyboard", "eventType": "keyDown", "key": "a",
            "code": "KeyA", "windowsVirtualKeyCode": 65, "modifiers": 4, "commands": ["selectAll"]}));
        until("a selected field", || {
            (agent(&["eval", "i.selectionEnd-i.selectionStart"]) == "3").then_some(())
        });
        first.copy_selection();
        assert_eq!(until("copied text", || first.take_copied()), "olá");
        first.input(
            json!({"type": "input_keyboard", "eventType": "keyDown", "key": "Enter",
            "code": "Enter", "windowsVirtualKeyCode": 13, "text": "\r"}),
        );
        until("submitted form", || {
            (agent(&["get", "title"]) == "sent:olá").then_some(())
        });
        // The tab follows a title that no command reported.
        until("the tab's title", || {
            (first.page().tabs.first()?.title == "sent:olá").then_some(())
        });
        let icon = until("the tab's icon", || first.page().tabs.first()?.icon.clone());
        assert_eq!(icon.image.size, [1, 1]);

        let click = |x: i32, y: i32| {
            for kind in ["mousePressed", "mouseReleased"] {
                first.input(json!({"type": "input_mouse", "eventType": kind,
                    "x": x, "y": y, "button": "left", "clickCount": 1}));
            }
        };
        // A long paste arrives whole, with its lines.
        click(50, 90);
        let pasted = "a long line, pasted\nação 😀 end";
        for event in view::text_events(pasted) {
            first.input(event);
        }
        until("pasted text", || {
            let value = agent(&["eval", "a.value"]);
            (serde_json::from_str::<String>(&value).ok()? == pasted).then_some(())
        });
        // Cut copies before it deletes.
        first.input(json!({"type": "input_keyboard", "eventType": "keyDown", "key": "a",
            "code": "KeyA", "windowsVirtualKeyCode": 65, "modifiers": 4, "commands": ["selectAll"]}));
        until("a selected text", || {
            (agent(&[
                "eval",
                "a.selectionStart===0&&a.selectionEnd===a.value.length",
            ]) == "true")
                .then_some(())
        });
        first.cut_selection();
        assert_eq!(until("cut text", || first.take_copied()), pasted);
        until("deleted text", || {
            (agent(&["eval", "a.value"]) == "\"\"").then_some(())
        });
        // The page asks, the user answers.
        click(50, 170);
        first.check_dialog();
        let dialog = until("a dialog", || first.page().dialog);
        assert_eq!(dialog.message, "Name?");
        assert_eq!(dialog.prompt.as_deref(), Some("x"));
        first.accept_dialog(Some("--json".to_owned()));
        // Until then the dialog blocks the agent's reads too.
        until("an answered dialog", || {
            first.page().dialog.is_none().then_some(())
        });
        until("the answer", || {
            (agent(&["get", "title"]) == "answer:--json").then_some(())
        });
        // A link that opens a new tab can be followed and closed.
        // Chrome may leave out a click that comes just as a dialog has closed.
        click(20, 240);
        let mut clicked = Instant::now();
        let tab = until("a second tab", || {
            let tab = first.page().tabs.into_iter().find(|tab| !tab.active);
            if tab.is_none() && clicked.elapsed() > Duration::from_secs(5) {
                click(20, 240);
                clicked = Instant::now();
            }
            tab
        });
        first.select_tab(&tab.id);
        until("the second tab", || {
            first.page().url.ends_with("/second").then_some(())
        });
        // The user opens an empty one too.
        first.new_tab();
        until("the user's own tab", || {
            let page = first.page();
            (page.tabs.len() == 3 && page.url == "about:blank").then_some(())
        });
        let own = first.page().tabs.into_iter().find(|tab| tab.active);
        first.close_tab(&own.unwrap().id);
        until("two tabs", || (first.page().tabs.len() == 2).then_some(()));
        first.close_tab(&tab.id);
        until("one tab", || (first.page().tabs.len() == 1).then_some(()));

        // The user opens a page; the agent is on it. Failures are reported.
        assert!(first.open(&format!("{site}/user")));
        until("the user's page", || {
            first.page().url.ends_with("/user").then_some(())
        });
        assert!(agent(&["get", "url"]).ends_with("/user"));
        until("idle", || (!first.page().busy).then_some(()));
        let late = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = late.local_addr().unwrap().to_string();
        drop(late);
        assert!(first.open(&address));
        until("an error", || first.page().error);
        // It stays, with the address, while Chrome shows its own error page.
        std::thread::sleep(Duration::from_secs(1));
        assert!(first.page().error.is_some());
        assert!(first.page().url.contains(&address));
        // Also when Chrome writes the address in another way.
        let odd = format!("LocalHost:{}?x=ação", address.rsplit(':').next().unwrap());
        assert!(first.open(&odd));
        until("another error", || {
            let page = first.page();
            (!page.busy && page.error.is_some()).then_some(())
        });
        agent(&["get", "url"]);
        std::thread::sleep(Duration::from_millis(700));
        assert!(first.page().error.is_some());
        assert!(first.page().url.contains("LocalHost"));
        // An agent that reaches a page while the browser is hidden ends it.
        first.set_watching(false);
        std::thread::sleep(Duration::from_millis(200));
        agent(&["open", &format!("http://{site}/hidden")]);
        first.set_watching(true);
        until("the page reached meanwhile", || {
            let page = first.page();
            (page.error.is_none() && page.url.ends_with("/hidden")).then_some(())
        });
        assert!(first.open(&address));
        until("the error again", || first.page().error);
        // Until the same address works.
        let late = std::net::TcpListener::bind(&address).unwrap();
        std::thread::spawn(move || serve(late));
        agent(&["open", &format!("http://{address}")]);
        until("no error", || first.page().error.is_none().then_some(()));
        assert!(first.page().url.contains(&address));

        // The user quits a frozen browser, though a command waits for it: all
        // of it ends, and the tab can start a clean one.
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let chrome = made_platform::process_parent_map()
            .into_iter()
            .find_map(|(child, parent)| (parent == pid).then_some(child))
            .expect("a Chrome process");
        agent(&["eval", "document.cookie='a=1'"]);
        // Windows has no command that freezes a process.
        if PlatformFamily::current() != PlatformFamily::Windows {
            let frozen = Command::new("kill")
                .args(["-STOP", &chrome.to_string()])
                .status();
            assert!(frozen.unwrap().success());
        }
        first.task(Task::Reload);
        std::thread::sleep(Duration::from_millis(200));
        first.quit();
        until("the end of a frozen browser", || {
            let parents = made_platform::process_parent_map();
            (!parents.contains_key(&pid) && !parents.contains_key(&chrome)).then_some(())
        });
        until("no folder", || (!pid_file.parent()?.is_dir()).then_some(()));
        assert!(!first.page().running && first.browser().is_none());
        assert!(first.open(&site));
        until("a new browser", || {
            let page = first.page();
            (page.running && !page.busy).then_some(())
        });
        assert_eq!(first.page().error, None);
        assert_eq!(agent(&["eval", "document.cookie"]), "\"\"");

        // The panel follows the conversation on screen, and each keeps its page.
        first.show(talk("three"));
        first.set_watching(true);
        assert!(!first.page().running && first.page().url.is_empty());
        assert!(first.open(&format!("{site}/three")));
        until("the other conversation's page", || {
            // Every frame of the app does this.
            first.set_watching(true);
            let page = first.page();
            (!page.busy && page.url.ends_with("/three")).then_some(())
        });
        image(&mut first, "its image");
        first.show(talk("one"));
        first.set_watching(true);
        assert!(!first.page().url.ends_with("/three"));
        image(&mut first, "the first one's image");
        // Another tab with the same conversation shows the same browser, which
        // stays until both are closed.
        second.show(talk("one"));
        second.set_watching(true);
        until("the same image", || second.take_frame());
        first.show(talk("three"));
        let folder = |tab| {
            pool.browser(tab)
                .unwrap()
                .launcher
                .local()
                .unwrap()
                .folder
                .0
                .clone()
        };
        let (shared, own) = (folder(second_tab), folder(first_tab));
        first.shutdown();
        until("the end of the closed tab's browser", || {
            (!own.is_dir()).then_some(())
        });
        assert!(second.page().running && shared.exists());

        // A browser whose background process was killed is not running, and the
        // next address starts it again.
        let pid_file = pool
            .browser(second_tab)
            .unwrap()
            .launcher
            .local()
            .unwrap()
            .folder
            .pid_file();
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let (program, arguments) = match PlatformFamily::current() {
            PlatformFamily::Windows => ("taskkill", ["/F", "/PID"].as_slice()),
            PlatformFamily::MacOs | PlatformFamily::Linux => ("kill", ["-KILL"].as_slice()),
        };
        let kill = |pid: &str| {
            let killed = Command::new(program).args(arguments).arg(pid).status();
            assert!(killed.unwrap().success());
            let pid = pid.parse().unwrap();
            until("the end of a killed process", || {
                made_platform::process_parent(pid).is_none().then_some(())
            });
        };
        let ends = |pane: &PaneBrowser, what: &str| {
            let asked = Instant::now();
            let mut ended = Instant::now();
            // It must also stay ended.
            while ended.elapsed() < Duration::from_secs(2) {
                if pane.page().running {
                    ended = Instant::now();
                }
                let now = std::fs::read_to_string(&pid_file);
                assert!(
                    asked.elapsed() < Duration::from_secs(15),
                    "{pid} was killed and runs after {what}: {now:?}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        kill(pid.trim());
        ends(&second, "its end");
        // Nor does it come back when it ends just before Made asks it
        // something, for which the CLI starts another one.
        let browser = pool.browser(second_tab).unwrap();
        let runner = TaskRunner {
            launcher: browser.launcher.clone(),
            shared: Arc::clone(&browser.shared),
            wake: AppWake::default(),
            signals: browser.signals.clone(),
        };
        drop(browser);
        for task in [
            Task::Locate,
            Task::CheckDialog,
            Task::SelectTab("t9".into()),
        ] {
            runner.run_task(&task).unwrap_err();
            ends(&second, &format!("{task:?}"));
        }
        assert!(second.open(&site));
        until("a browser again", || {
            let page = second.page();
            (page.running && !page.busy).then_some(())
        });
        assert_eq!(second.page().error, None);
        // One that runs stays when a command fails.
        runner.run_task(&Task::SelectTab("t9".into())).unwrap_err();
        assert!(runner.launcher.local().unwrap().folder.is_alive());
        // An agent may close it and open it again while Made asks.
        let asking = AtomicBool::new(true);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while asking.load(Ordering::Acquire) {
                    if runner.launcher.local().unwrap().folder.is_alive() {
                        let _ = runner.run_task(&Task::CheckDialog);
                    }
                }
            });
            let rounds: Vec<_> = (0..4)
                .map(|_| {
                    let reopen = || {
                        runner.launcher.run(&["close"])?;
                        runner.launcher.run(&["open", "about:blank"])
                    };
                    // A command that comes just as Made ends the browser of its
                    // own question may fail in these ways. Made asks without a
                    // pause here, so this can happen a few times in a row.
                    let ended = ["no response came back", "exited during startup"];
                    let mut result = reopen();
                    for _ in 0..4 {
                        match &result {
                            Err(error) if ended.iter().any(|ending| error.contains(ending)) => {
                                eprintln!("reopened again after: {error}");
                                result = reopen();
                            }
                            _ => break,
                        }
                    }
                    result
                })
                .collect();
            asking.store(false, Ordering::Release);
            for round in rounds {
                round.unwrap();
            }
        });

        // Also when it ends while it is starting.
        second.show(talk("four"));
        assert!(second.open(&site));
        let starting = folder(second_tab);
        until("a starting browser", || {
            starting.join("b.pid").exists().then_some(())
        });
        second.quit();
        until("its end", || (!starting.is_dir()).then_some(()));
        // Quitting Made leaves nothing.
        let started = Instant::now();
        pool.end_all();
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(folders(temp.path()), 0);
        assert!(!second.open(&site), "nothing starts any more");
    }

    /// Places where no browser can start.
    pub(crate) fn places_in(folder: &Path) -> pool::Places {
        pool::Places {
            tools: Some(BrowserTools {
                cli: folder.join("agent-browser"),
            }),
            run: folder.join("run"),
            former_run: folder.join("former"),
            notes: folder.join("notes"),
            home: folder.join("home"),
        }
    }

    #[test]
    fn an_ssh_tab_has_no_desktop_control() {
        let mut pane = PaneBrowser::default();
        let wake = AppWake::new();
        pane.join_pool(Pool::of_server("server".to_owned(), "cli".into(), &wake));
        assert!(pane.is_available() && pane.desktop().is_none());
    }

    #[test]
    fn a_browser_is_in_use_until_the_answer_that_used_it_ends() {
        let temp = tempfile::Builder::new().prefix("mb").tempdir_in("/tmp");
        let temp = temp.or_else(|_| tempfile::tempdir()).unwrap();
        // Never started: nothing here opens a page.
        let pool = Pool::new(places_in(temp.path()), AppWake::new());
        let mut pane = pane(&pool);
        let used = Instant::now().checked_sub(Duration::from_secs(20)).unwrap();
        assert_eq!(pane.in_use(|| Some(true)), (false, None), "no browser");
        pane.show(talk("one"));
        let browser = pool.obtain(pane.joined().unwrap().1).unwrap();
        *lock(&browser.shared.used) = Some(used);
        assert_eq!(pane.in_use(|| Some(true)), (true, None));
        assert_eq!(pane.in_use(|| None), (false, None));
        let ended = pane.in_use(|| Some(false));
        assert_eq!(ended, (false, Some(used)));
        pane.view.answered = ended.1;
        assert_eq!(pane.in_use(|| Some(true)), (false, None), "a later answer");
        *lock(&browser.shared.used) = Some(Instant::now());
        assert!(pane.in_use(|| Some(true)).0);
    }

    #[test]
    fn a_tab_gets_the_browser_of_the_conversation_it_shows() {
        let temp = tempfile::Builder::new().prefix("mb").tempdir_in("/tmp");
        let temp = temp.or_else(|_| tempfile::tempdir()).unwrap();
        // Never started: nothing here opens a page.
        let pool = Pool::new(places_in(temp.path()), AppWake::new());
        let same = |a: &Arc<Browser>, b: &Arc<Browser>| Arc::ptr_eq(a, b);
        let (one, two) = (pool.open_tab(), pool.open_tab());
        pool.set_root(one, Some(10));

        // What the user opened first becomes the first conversation's.
        let early = pool.obtain(one).unwrap();
        pool.show(one, talk("a"));
        assert!(same(&early, &pool.browser(one).unwrap()));
        // Switching shows another one, and going back the first again.
        pool.show(one, talk("b"));
        assert!(pool.browser(one).is_none());
        let other = pool.obtain(one).unwrap();
        assert!(!same(&early, &other));
        pool.show(one, talk("a"));
        assert!(same(&early, &pool.browser(one).unwrap()));

        // A command gets its own conversation's, also in the background.
        let of = |id: &str, above: &[u32]| pool.for_command(&talk(id), above);
        let started = of("b", &[]).unwrap().unwrap();
        assert!(Arc::ptr_eq(&started.shared, &other.shared));
        let now = Instant::now();
        assert_eq!(
            pool.known(Tool::Browser, &talk("b"), &[], now),
            pool::Known::InUse
        );
        // Not that of a tab which shows another conversation.
        assert!(of("unknown", &[10]).is_none());
        // A tab that has not reported yet takes the command's.
        pool.set_root(two, Some(20));
        let known = pool.known(Tool::Browser, &talk("c"), &[5, 20], now);
        assert_eq!(known, pool::Known::Ancestor(1));
        let started = of("c", &[5, 20]).unwrap().unwrap();
        let shown = pool.browser(two).unwrap();
        assert!(Arc::ptr_eq(&started.shared, &shown.shared));
        drop(shown);

        // It ends with the last tab that showed it.
        let folder = early.launcher.local().unwrap().folder.0.clone();
        drop((early, other));
        pool.show(two, talk("a"));
        pool.close_tab(one);
        assert!(folder.exists() && pool.browser(two).is_some());
        pool.close_tab(two);
        until("no folder", || (!folder.is_dir()).then_some(()));
        pool.end_all();
        assert!(pool.obtain(two).is_err());
    }

    #[test]
    fn comments_stay_with_the_browser_of_their_conversation() {
        let temp = tempfile::tempdir().unwrap();
        let pool = Pool::new(places_in(temp.path()), AppWake::new());
        let mut pane = pane(&pool);
        let (_, tab) = *pane.joined.as_ref().unwrap();
        let comment = |pane: &mut PaneBrowser, request| {
            let image = Arc::new(egui::ColorImage::filled([1, 1], egui::Color32::BLACK));
            pane.feedback = Some(Feedback::new(request, image, egui::Vec2::ONE, ""));
        };
        // Made on a page that the user opened before any conversation.
        pool.obtain(tab).unwrap();
        pane.set_watching(true);
        comment(&mut pane, 1);
        pane.show(talk("a"));
        pane.set_watching(true);
        assert!(pane.feedback.is_some());
        // Another conversation, first without a browser.
        pane.show(talk("b"));
        pane.set_watching(true);
        assert!(pane.feedback.is_none());
        pool.obtain(tab).unwrap();
        pane.set_watching(true);
        assert!(pane.feedback.is_none());
        pane.show(talk("a"));
        pane.set_watching(false);
        assert!(pane.feedback.is_some());
        pane.quit();
        assert!(pane.feedback.is_none() && pane.parked.is_empty());

        // Another tab quits the browser: the comments stay on its conversation
        // and never show on another one's page.
        pool.obtain(tab).unwrap();
        pane.set_watching(true);
        comment(&mut pane, 2);
        pool.quit(tab);
        pane.set_watching(true);
        assert!(pane.feedback.is_some());
        pane.show(talk("b"));
        pane.set_watching(true);
        assert!(pane.feedback.is_none());
        pool.end_all();
    }

    #[test]
    fn a_command_finds_the_tab_where_its_message_was_sent() {
        let temp = tempfile::tempdir().unwrap();
        let pool = Pool::new(places_in(temp.path()), AppWake::new());
        let agent = talk("a").agent;
        // Times are seconds ago, far apart to tell them from the test's own.
        let ago = |seconds: f32| Instant::now() - Duration::from_secs_f32(seconds);
        let find = |id: &str, turn: f32| {
            let began = SystemTime::now() - Duration::from_secs_f32(turn);
            pool.find_tab_with(&talk(id), |_| Some(began));
            pool.known(Tool::Browser, &talk(id), &[], Instant::now()) != pool::Known::No
        };
        let (one, two) = (pool.open_tab(), pool.open_tab());
        pool.note(one, Some(agent), None);
        assert!(!find("a", 50.0), "nothing was sent");
        pool.note(one, Some(agent), Some(ago(90.0)));
        assert!(!find("a", 91.0), "it began before the Enter");
        assert!(!find("a", 80.0), "it began long after the Enter");
        // The user opened a page in a tab that did not send the message.
        let early = pool.obtain(one).unwrap();
        pool.note(two, None, Some(ago(70.0)));
        assert!(!find("shell", 69.0), "sent in a tab of another kind");
        assert!(Arc::ptr_eq(&early, &pool.browser(one).unwrap()));

        // Any wait before the message, and the user's own page comes along.
        assert!(find("a", 89.0));
        assert!(Arc::ptr_eq(&early, &pool.browser(one).unwrap()));
        // A new conversation before the first was named.
        pool.note(one, Some(agent), Some(ago(60.0)));
        assert!(find("b", 59.0));
        assert!(pool.browser(one).is_none());

        // Not while the tab names one, nor with two Enters at that time.
        pool.note(one, None, Some(ago(50.0)));
        assert!(!find("c", 49.0));
        pool.note(one, Some(agent), Some(ago(40.0)));
        pool.note(two, Some(agent), Some(ago(39.5)));
        assert!(!find("c", 39.0));
        // The tab that sent it was closed: no other one takes it, nor one with
        // an Enter at that time, though it is the only one left.
        pool.note(one, Some(agent), Some(ago(30.0)));
        pool.note(two, Some(agent), Some(ago(20.0)));
        pool.note(one, Some(agent), Some(ago(19.5)));
        pool.close_tab(one);
        assert!(!find("d", 29.0));
        assert!(!find("e", 19.0));
        // The turn's start is cut to milliseconds: it can seem to come first.
        pool.note(two, Some(agent), Some(ago(10.0)));
        assert!(find("f", 10.0005));
        // So many Enters since that the sender's was forgotten.
        let three = pool.open_tab();
        pool.note(three, Some(agent), Some(ago(9.5)));
        pool.note(two, Some(agent), Some(ago(9.4)));
        for each in 0..1023 {
            pool.note(three, None, Some(ago(5.0 - each as f32 / 1000.0)));
        }
        assert!(!find("g", 9.3));
        pool.end_all();
    }

    /// From an agent's command to the browser of its conversation, with the
    /// staged skill of one agent.
    #[test]
    #[ignore = "needs scripts/stage-browser.sh and an installed Chrome"]
    fn live_command_finds_its_conversation() {
        let temp = short_temp();
        let (home, run) = (temp.path().join("home"), temp.path().join("run"));
        std::fs::create_dir_all(home.join("notes")).unwrap();
        std::fs::write(home.join("notes/choice"), "installed").unwrap();
        let mut inputs = made_platform::PathsInputs::from_env(PlatformFamily::current());
        inputs.home = Some(home.clone());
        inputs.xdg_data_home = None;
        inputs.app_data = Some(home.clone());
        inputs.local_app_data = Some(home.clone());
        let data = AppPaths::resolve(&inputs).unwrap().data_dir;
        let skill = build_dir().join("plugins/claude-code-made/skills/made-browser/bin");
        let ask = |id: Option<&str>, args: &[&str]| {
            let mut command = Command::new(skill.join("made-browser"));
            command
                .args(args)
                .env("HOME", &home)
                .env("APPDATA", &home)
                .env_remove("XDG_DATA_HOME")
                .env_remove("CLAUDE_CODE_SESSION_ID")
                // Another agent's, inherited.
                .env("CODEX_SESSION_ID", "two")
                .env("AGENT_BROWSER_SESSION", "foreign");
            command.envs(id.map(|id| ("CLAUDE_CODE_SESSION_ID", id)));
            let output = command.output().unwrap();
            let text = [output.stdout, output.stderr].concat();
            let text = String::from_utf8(text).unwrap();
            (output.status.code(), text.trim().to_owned())
        };
        assert_eq!(ask(Some("one"), &["open", "about:blank"]).0, Some(77));

        let pool = live_pool(&run, &home);
        assert_eq!(pool.serve(&data), Vec::<String>::new());
        let (one, two) = (pane(&pool), pane(&pool));
        let claude = |id: &str| Conversation {
            agent: crate::integrations::CLAUDE_CODE.descriptor().key,
            id: id.to_owned(),
        };
        one.show(claude("one"));
        two.show(claude("two"));
        // Only a page of a server shows that the first one is not dropped.
        let site = small_site();
        for (id, page) in [("one", site.as_str()), ("two", "data:text/html,2")] {
            let (code, text) = ask(Some(id), &["open", page]);
            assert_eq!(code, Some(0), "{text}");
        }
        assert_eq!(ask(Some("one"), &["get", "url"]).1, site);
        assert_eq!(ask(Some("two"), &["get", "url"]).1, "data:text/html,2");
        until("both in their panels", || {
            (one.page().running && two.page().running).then_some(())
        });
        // Closing them all is only for the command's own.
        assert_eq!(ask(Some("one"), &["close", "--all"]).0, Some(0));
        until("one closed", || (!one.page().running).then_some(()));
        assert_eq!(ask(Some("two"), &["get", "url"]).1, "data:text/html,2");
        // Nobody showed this one, and that one names nothing.
        let started = Instant::now();
        let (code, text) = ask(Some("three"), &["open", "about:blank"]);
        assert_eq!(code, Some(77), "{text}");
        assert!(started.elapsed() < Duration::from_secs(6));
        assert_eq!(ask(None, &["open", "about:blank"]).0, Some(77));
        // Its first report may come after the command.
        let late = Arc::clone(&pool);
        let tab = pool.open_tab();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(700));
            late.show(tab, claude("four"));
        });
        assert_eq!(ask(Some("four"), &["open", "about:blank"]).0, Some(0));
        let used = *lock(&pool.browser(tab).unwrap().shared.used);
        assert!(used.is_some_and(|at| still_in_use(at.elapsed(), false)));
        let later = Duration::from_secs(20);
        assert!(still_in_use(later, true) && !still_in_use(later, false));
        assert!(!still_in_use(later * 4, true));
        pool.end_all();
        assert_eq!(ask(Some("two"), &["get", "url"]).0, Some(77));
        assert_eq!(folders(&run), 0);
    }

    /// The folders of browsers in `run`; ended ones leave an empty file.
    fn folders(run: &Path) -> usize {
        let entries = std::fs::read_dir(run).unwrap().flatten();
        entries.filter(|entry| entry.path().is_dir()).count()
    }

    #[test]
    fn the_cli_is_never_told_of_ci_which_ends_the_sandbox() {
        let local = Local {
            tools: BrowserTools { cli: "cli".into() },
            folder: Folder("b".into()),
            chrome: pool::Places {
                tools: Some(BrowserTools { cli: "cli".into() }),
                run: "run".into(),
                former_run: "former".into(),
                notes: "notes".into(),
                home: "home".into(),
            }
            .chrome(&BrowserTools { cli: "cli".into() }),
            started: Arc::default(),
        };
        let command = local.command(Vec::new(), &["open"]);
        assert!(command
            .get_envs()
            .any(|(name, value)| name == "CI" && value.is_none()));
    }

    #[test]
    fn a_browser_that_cannot_start_is_told_from_a_page_that_fails() {
        let library = "✗ driver_failed_to_start: Auto-launch failed: Chrome exited early\n\
            Chrome stderr (last 1 lines):\n  libnss3.so: cannot open";
        assert_eq!(
            start_error(library, "computer").as_deref(),
            Some("The browser did not start: libnss3.so: cannot open")
        );
        assert_eq!(
            start_error("✗ driver_failed_to_start: no port", "computer").as_deref(),
            Some("The browser did not start: no port")
        );
        // As `format_chrome_launch_error` of the pinned CLI writes them.
        let sandbox = "✗ driver_failed_to_start: Auto-launch failed: Chrome exited early (exit code: 133)\n\
            Chrome stderr:\n  [4242:4242:1224/101500.123456:FATAL:zygote_host_impl_linux.cc(128)] No usable sandbox!";
        assert_eq!(
            start_error(sandbox, "computer").as_deref(),
            Some("The browser did not start: No usable sandbox!")
        );
        let apparmor = format!(
            "{sandbox}\nHint: AppArmor restricts unprivileged user namespaces on this system \
             (kernel.apparmor_restrict_unprivileged_userns=1), which likely blocks the sandbox"
        );
        assert!(start_error(&apparmor, "computer")
            .unwrap()
            .contains("AppArmor"));
        assert!(start_error(
            "✗ engine_not_installed: Chrome not found. Checked:\n  /a",
            "computer"
        )
        .is_some());
        // As the loader of glibc writes it.
        let loader =
            "✗ driver_failed_to_start: Auto-launch failed: Chrome exited early (exit code: 127)\n\
            Chrome stderr:\n  /home/someone/.agent-browser/browsers/chrome-143.0.7499.192/chrome: \
            error while loading shared libraries: libnss3.so: cannot open shared object file: \
            No such file or directory";
        assert_eq!(
            start_error(loader, "computer").as_deref(),
            Some("The browser did not start: this computer lacks the library libnss3.so")
        );
        assert_eq!(
            start_error("✗ net::ERR_CONNECTION_REFUSED", "computer"),
            None
        );
    }

    /// A Chrome that cannot start for the agent's command shows why in the
    /// panel too, and offers the installed one, which then opens the page.
    #[test]
    #[cfg(unix)]
    #[ignore = "needs scripts/stage-browser.sh and an installed Chrome"]
    fn live_agent_command_without_a_working_chrome_shows_in_the_panel() {
        let temp = short_temp();
        let home = temp.path().join("home");
        std::fs::create_dir_all(home.join("notes")).unwrap();
        let program = broken_chrome(&home);
        let pool = live_pool(&temp.path().join("run"), &home);
        let pane = pane(&pool);
        pane.show(talk("one"));
        let browser = pool.for_command(&talk("one"), &[]).unwrap().unwrap();
        assert!(browser.wait_ready(&|| true));
        let error = browser.launcher.run(&["open", "about:blank"]).unwrap_err();
        assert!(error.contains("libnss3.so"), "{error}");
        let page = until("the reason in the panel", || {
            let page = pane.page();
            page.error.is_some().then_some(page)
        });
        assert!(page.error.unwrap().contains("libnss3.so"));
        assert!(page.repair.unwrap().installed);
        // It fails again, also with the panel on screen, until another tab's
        // answer changes the Chrome.
        let mut pane = pane;
        pane.set_watching(true);
        for _ in 0..3 {
            let again = pool.for_command(&talk("one"), &[]).unwrap().unwrap();
            assert!(again.wait_ready(&|| true));
            again.launcher.run(&["open", "about:blank"]).unwrap_err();
        }
        std::thread::sleep(Duration::from_secs(1));
        pane.set_watching(false);
        std::fs::write(home.join("notes/choice"), "installed").unwrap();
        let again = pool.for_command(&talk("one"), &[]).unwrap().unwrap();
        assert!(again.wait_ready(&|| true));
        again.launcher.run(&["open", "data:text/html,1"]).unwrap();
        until("the end of the notice, though hidden", || {
            let page = pane.page();
            (page.error.is_none() && page.repair.is_none()).then_some(())
        });
        pane.set_watching(true);
        until("the agent's page", || {
            (pane.page().url == "data:text/html,1").then_some(())
        });
        // Or the user opens a page after repairing it another way. Then another
        // answer or version does not touch that page either.
        browser.launcher.run(&["close"]).unwrap();
        until("no browser", || (!pane.page().running).then_some(()));
        std::fs::write(home.join("notes/choice"), "download").unwrap();
        browser.launcher.run(&["open", "about:blank"]).unwrap_err();
        until("the reason once more", || pane.page().repair);
        std::fs::write(home.join("notes/choice"), "installed").unwrap();
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let nobody = format!("http://{}/", closed.local_addr().unwrap());
        drop(closed);
        assert!(pane.open(&nobody));
        until("the page's error", || {
            let page = pane.page();
            (page.running && !page.busy && page.error.is_some() && page.repair.is_none())
                .then_some(())
        });
        std::fs::write(home.join("notes/choice"), "download").unwrap();
        let site = small_site();
        assert!(pane.open(&site));
        until("the user's page", || {
            let page = pane.page();
            (page.running && !page.busy && page.url == site).then_some(())
        });
        std::fs::write(home.join("notes/choice"), "download").unwrap();
        let url = browser.launcher.run(&["get", "url"]);
        assert_eq!(url.as_deref().map(str::trim), Ok(site.as_str()));
        // Or the user takes the offer.
        browser.launcher.run(&["close"]).unwrap();
        until("no browser", || (!pane.page().running).then_some(()));
        std::fs::write(home.join("notes/choice"), "download").unwrap();
        browser.launcher.run(&["open", "about:blank"]).unwrap_err();
        until("the reason again", || pane.page().repair);
        pane.use_installed();
        until("the installed Chrome", || {
            let page = pane.page();
            (page.running && !page.busy && page.error.is_none()).then_some(())
        });
        assert!(program.exists());
        pool.end_all();
    }

    /// The other answer or another version is for the next browser: the open
    /// page stays. And a command that waits when the browser ends does not
    /// bring it back.
    #[test]
    #[cfg(unix)]
    #[ignore = "needs scripts/stage-browser.sh and an installed Chrome"]
    fn live_browser_keeps_its_chrome_and_stays_ended() {
        let temp = short_temp();
        let home = temp.path().join("home");
        std::fs::create_dir_all(home.join("notes")).unwrap();
        std::fs::write(home.join("notes/choice"), "installed").unwrap();
        let run = temp.path().join("run");
        let pool = live_pool(&run, &home);
        let pane = pane(&pool);
        pane.show(talk("one"));
        let start = pool.for_command(&talk("one"), &[]).unwrap().unwrap();
        let launcher = start.launcher.clone();
        launcher.run(&["open", "data:text/html,1"]).unwrap();
        broken_chrome(&home);
        std::fs::write(home.join("notes/choice"), "download").unwrap();
        assert_eq!(
            launcher.run(&["get", "url"]).unwrap().trim(),
            "data:text/html,1"
        );

        // Quitting from the panel, then quitting Made.
        let hang = |launcher: &Launcher| {
            launcher
                .run(&["eval", "setTimeout(() => { for (;;) {} }, 200); 1"])
                .unwrap();
            std::thread::sleep(Duration::from_millis(400));
            let waiting = launcher.clone();
            let waiting = std::thread::spawn(move || waiting.run(&["snapshot"]));
            std::thread::sleep(Duration::from_millis(700));
            assert!(!waiting.is_finished(), "the page does not hang");
            waiting
        };
        let ended = |waiting: std::thread::JoinHandle<_>, launcher: &Launcher| {
            let reply: Result<String, String> = waiting.join().unwrap();
            assert!(reply.is_err(), "{reply:?}");
            std::thread::sleep(Duration::from_secs(2));
            assert_eq!(folders(&run), 0);
            assert!(launcher.run(&["get", "url"]).is_err());
            assert_eq!(folders(&run), 0);
        };
        let waiting = hang(&launcher);
        let mut pane = pane;
        pane.quit();
        ended(waiting, &launcher);
        std::fs::write(home.join("notes/choice"), "installed").unwrap();
        let start = pool.for_command(&talk("one"), &[]).unwrap().unwrap();
        start.launcher.run(&["open", "data:text/html,2"]).unwrap();
        let waiting = hang(&start.launcher);
        pool.end_all();
        ended(waiting, &start.launcher);
    }

    /// A downloaded version that fails as Chrome does without a library.
    #[cfg(unix)]
    fn broken_chrome(home: &Path) -> PathBuf {
        let version = home.join(".agent-browser/browsers/chrome-999.0");
        let program = version.join(match PlatformFamily::current() {
            PlatformFamily::MacOs => {
                "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
            }
            _ => "chrome",
        });
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        let mut file = std::fs::File::create(&program).unwrap();
        made_platform::set_private_executable(&file).unwrap();
        let said = "$0: error while loading shared libraries: libnss3.so: cannot open";
        write!(file, "#!/bin/sh\necho \"{said}\" >&2\nexit 127\n").unwrap();
        program
    }

    /// The agent waits for the user's answer; a refusal means the installed
    /// Chrome.
    #[test]
    #[ignore = "needs scripts/stage-browser.sh, an installed Chrome and a session that can run it"]
    fn live_agent_waits_for_the_user_and_uses_the_installed_chrome() {
        let temp = short_temp();
        let home = temp.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let run = temp.path().join("run");
        let pool = live_pool(&run, &home);
        let mut pane = pane(&pool);
        pane.show(talk("one"));
        let start = pool.for_command(&talk("one"), &[]).unwrap().unwrap();
        let agent = std::thread::spawn(move || start.wait_ready(&|| true));
        let browser = pane.browser().unwrap();
        until("a question", || pane.asks().then_some(()));
        assert!(
            !agent.is_finished() && !browser.launcher.local().unwrap().folder.pid_file().exists()
        );
        pane.choose_chrome(false);
        assert!(agent.join().unwrap());
        command(&browser, &["open", "about:blank"]);
        // The CLI hides Google's new tab page, so Chrome itself is asked.
        let tabs = chrome_tabs(&browser);
        assert!(tabs.contains("about:blank"), "{tabs}");
        assert!(!tabs.contains("chrome://newtab"), "{tabs}");
        until("presence", || pane.page().running.then_some(()));
        assert!(!home.join(".agent-browser/browsers").exists());
        drop(browser);
        pane.shutdown();
        until("no browser", || (folders(&run) == 0).then_some(()));
    }

    /// A tab whose browsers run on a server, which is this computer with
    /// folders of its own.
    struct ServerTab {
        pane: PaneBrowser,
        host: made_remote::browser_host::BrowserHost,
        temp: tempfile::TempDir,
    }

    impl ServerTab {
        fn new(cli: PathBuf, chrome: fn() -> Option<PathBuf>) -> Self {
            let temp = short_temp();
            let places = made_remote::browser_host::Places {
                data: temp.path().join("data"),
                run: temp.path().join("run"),
                former_run: temp.path().join("former"),
                chrome,
                home: temp.path().join("home"),
            };
            let host = made_remote::browser_host::BrowserHost::start(places, None).unwrap();
            let mut tab = Self {
                pane: PaneBrowser::default(),
                host,
                temp,
            };
            tab.connect(cli);
            tab
        }

        fn connect(&mut self, cli: PathBuf) {
            let panel = PanelLink::new(|| {});
            let link = made_remote::browser_link::HostLink::new(|| {});
            self.host.attach(link.clone());
            made_remote::browser_link::carry(panel.clone(), link);
            self.pane.join_server("devbox", cli, panel, &AppWake::new());
            until("the server's first word", || {
                let (pool, _) = self.pane.joined.as_ref()?;
                pool.server()?.is_connected().then_some(())
            });
        }

        /// Open `address` and agree to send the browser.
        fn open(&mut self, address: &str) {
            assert!(self.pane.open(address));
            until("the question", || self.pane.asks().then_some(()));
            let question = self.pane.server_question().unwrap();
            assert_eq!(
                (question.server.as_str(), question.failure),
                ("devbox", None)
            );
            assert!(question.send.is_some());
            self.pane.choose_chrome(true);
        }
    }

    /// The server names agents, which must be known here.
    fn server_talk(id: &str) -> Conversation {
        Conversation {
            agent: "claude-code",
            ..talk(id)
        }
    }

    #[test]
    fn a_server_tab_asks_before_it_sends() {
        if PlatformFamily::current() == PlatformFamily::Windows {
            return;
        }
        let folder = short_temp();
        let cli = folder.path().join("agent-browser");
        // Its answers are those of a browser that cannot start.
        std::fs::write(&cli, "#!/bin/sh\necho 'net::ERR_FAILED' >&2\nexit 1\n").unwrap();
        let mut tab = ServerTab::new(cli.clone(), || Some("/chrome".into()));
        tab.pane.show(server_talk("a"));
        tab.open("localhost:1");
        let error = until("the command's own error", || tab.pane.page().error);
        assert_eq!(error, "net::ERR_FAILED");
        assert!(!tab.pane.asks());

        // The answer holds, also for a later connection and conversation.
        tab.host.detach();
        until("the loss", || {
            let (pool, _) = tab.pane.joined.as_ref()?;
            (!pool.server()?.is_connected()).then_some(())
        });
        assert!(tab.pane.open("localhost:2"));
        until("why it does not open", || {
            let error = tab.pane.page().error?;
            error.contains("not connected").then_some(())
        });
        tab.connect(cli.clone());
        tab.pane.show(server_talk("b"));
        assert!(tab.pane.open("localhost:3"));
        until("no question", || tab.pane.page().error);
        assert!(!tab.pane.asks());
    }

    #[test]
    fn a_server_tab_asks_once_for_all_that_its_server_lacks() {
        if PlatformFamily::current() == PlatformFamily::Windows {
            return;
        }
        let folder = short_temp();
        let cli = folder.path().join("agent-browser");
        // The first download fails, and a page never opens.
        let script = r#"#!/bin/sh
[ "$1" = install ] || { echo 'net::ERR_FAILED' >&2; exit 1; }
mkdir "$HOME.tried" 2>/dev/null && { echo '✗ no network' >&2; exit 1; }
echo '  Downloading Chrome 2 for this server'
printf '\r  10/192 MB (5%%)' >&2; sleep 1
P="$HOME/.agent-browser/browsers/chrome-2"
D="$P/Google Chrome for Testing.app/Contents/MacOS"; mkdir -p "$D"
: > "$D/Google Chrome for Testing"; : > "$P/chrome"
echo '✓ Chrome 2 installed successfully'
"#;
        std::fs::write(&cli, script).unwrap();
        let mut tab = ServerTab::new(cli, || None);
        tab.open("localhost:1");
        let question = until("the reason", || {
            let question = tab.pane.server_question()?;
            question.failure.is_some().then_some(question)
        });
        let failure = "The browser could not be downloaded: no network";
        assert_eq!(question.failure.as_deref(), Some(failure));
        // The browser command is there by now.
        assert!(question.download && question.send.is_none());
        until("the question again", || tab.pane.asks().then_some(()));
        assert_eq!(tab.pane.page().error, None);

        tab.pane.choose_chrome(true);
        assert!(!tab.pane.server_question().unwrap().download);
        until("progress", || {
            (tab.pane.page().setup == Some(Setup::Download(10, 192))).then_some(())
        });
        let error = until("the command's own error", || tab.pane.page().error);
        assert_eq!(error, "net::ERR_FAILED");
        assert!(!tab.pane.asks());
        let told = tab
            .pane
            .libraries_command("this server lacks the library libnss3.so");
        assert_eq!(told.is_some(), cfg!(target_os = "linux"));
        assert_eq!(tab.pane.libraries_command("net::ERR_FAILED"), None);
    }

    /// Every browser takes threads here, so a server cannot have any number.
    #[test]
    fn a_server_cannot_name_more_browsers_than_a_tab_may_have() {
        let mut pane = PaneBrowser::default();
        let panel = PanelLink::new(|| {});
        let server = made_remote::browser_link::HostLink::new(|| {});
        made_remote::browser_link::carry(panel.clone(), server.clone());
        pane.join_server("devbox", "agent-browser".into(), panel, &AppWake::new());
        assert!(server.receive().is_some());
        let browsers = (1..=5000).map(|number| BrowserInfo {
            browser: number * 2,
            key: Some(made_remote::browser_link::Key {
                agent: "claude-code".to_owned(),
                id: number.to_string(),
            }),
            ..BrowserInfo::default()
        });
        let state = made_remote::browser_link::HostState {
            browsers: browsers.collect(),
            ..Default::default()
        };
        server.send(&made_remote::browser_link::ToPanel::State(state));
        let (pool, _) = pane.joined.as_ref().unwrap();
        until("the server's word", || {
            pool.server()?.is_connected().then_some(())
        });
        let told = pool.server().unwrap().told();
        assert_eq!(told.browsers.len(), made_remote::browser_host::MAX_BROWSERS);
        server.close();
    }

    #[test]
    #[ignore = "needs scripts/stage-browser.sh and an installed Chrome"]
    fn a_page_of_a_server_is_shown_clicked_and_kept_over_a_lost_connection() {
        if PlatformFamily::current() == PlatformFamily::Windows {
            return;
        }
        let cli = BrowserTools::in_dir(&build_dir().join(TOOLS_DIR))
            .unwrap()
            .cli;
        let mut tab = ServerTab::new(cli.clone(), made_platform::installed_chrome);
        tab.pane.show(server_talk("a"));
        let page = "data:text/html,<title>before</title><body style='margin:0'>\
            <button style='width:100vw;height:100vh' onclick=\"document.title='clicked'\">x";
        tab.open("localhost:1");
        until("a browser", || {
            let page = tab.pane.page();
            (page.running && !page.busy).then_some(())
        });
        tab.pane.set_watching(true);
        let run = |tab: &ServerTab, args: &[&str]| {
            let browser = tab.pane.browser().unwrap();
            let output = browser.launcher.output(args).unwrap();
            let printed = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(
                output.success,
                "{args:?}: {printed:?} {:?}",
                String::from_utf8_lossy(&output.stdout)
            );
        };
        run(&tab, &["open", page]);
        image(&mut tab.pane, "of the page");
        let title = |tab: &ServerTab, wanted: &str| {
            until(wanted, || {
                let page = tab.pane.page();
                page.tabs.iter().any(|it| it.title == wanted).then_some(())
            });
        };
        title(&tab, "before");
        for kind in ["mousePressed", "mouseReleased"] {
            tab.pane.input(
                json!({"type": "input_mouse", "eventType": kind, "x": 50, "y": 50,
                "button": "left", "clickCount": 1}),
            );
        }
        title(&tab, "clicked");

        // The page stays while the server cannot be reached, and goes on after.
        let process = tab.pane.browser().unwrap().launcher.process();
        assert!(process.is_some());
        tab.host.detach();
        std::thread::sleep(Duration::from_millis(300));
        assert!(tab.pane.page().running);
        tab.pane.reload();
        until("why it did not reload", || tab.pane.page().error);
        tab.connect(cli);
        until("no error", || tab.pane.page().error.is_none().then_some(()));
        until("the same browser", || {
            let browser = tab.pane.browser()?;
            (browser.launcher.process() == process).then_some(())
        });
        run(&tab, &["eval", "document.body.style.background = 'red'"]);
        image(&mut tab.pane, "after the connection came back");
        title(&tab, "clicked");

        // Nothing is left when it is closed.
        tab.pane.quit();
        let runs = tab.temp.path().join("run");
        until("its end", || (folders(&runs) == 0).then_some(()));
        until("no process", || {
            made_platform::process_parent(process?)
                .is_none()
                .then_some(())
        });
    }
}
