//! What the user asks of the browser, run in order off the UI thread.

use super::*;

/// How often a page on screen, which may only be read, counts as use.
pub(super) const KEEP_OPEN_EVERY: Duration = Duration::from_secs(4 * 60);
/// How long a click or Enter may take to open a page dialog.
pub(super) const DIALOG_DELAY: Duration = Duration::from_millis(300);
/// How often an open dialog is checked for an answer of the agent.
pub(super) const DIALOG_POLL: Duration = Duration::from_secs(1);

/// A command for the CLI, run in order off the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Task {
    Open(String),
    Back,
    Forward,
    Reload,
    Viewport(u32, u32),
    Scheme(SystemTheme),
    /// Give the page on screen the browser's ordinary name, or take it back.
    Name(bool),
    /// Send these with each request of the page.
    Headers(String),
    CopySelection,
    /// Copy, then delete what was copied.
    CutSelection,
    NewTab,
    SelectTab(String),
    CloseTab(String),
    /// Name the elements on screen, for the question of this number.
    Elements(u64),
    /// Ask where the page is, to see whether an error still holds.
    Locate,
    /// See whether the CLI, which runs now, has a Chrome: when none starts for
    /// an agent's command, only that command hears why.
    CheckStart,
    /// End the CLI's process, which has no Chrome.
    EndFailed,
    /// Look for a dialog the user's last action may have opened.
    CheckDialog,
    AnswerDialog(Option<String>),
    DismissDialog,
    /// Download the Chrome again, then open the address that failed.
    Reinstall,
    /// Use the installed Chrome from now on, and open the address with it.
    UseInstalled,
}

impl Task {
    pub(super) fn args(&self, density: f32) -> Vec<String> {
        let words: &[&str] = match self {
            Self::Open(url) => return vec!["open".into(), url.clone()],
            Self::Viewport(width, height) => {
                return vec![
                    "set".into(),
                    "viewport".into(),
                    width.to_string(),
                    height.to_string(),
                    density.to_string(),
                ]
            }
            Self::Scheme(scheme) => &["set", "media", scheme::word(*scheme)],
            Self::Name(_) => &[],
            Self::Headers(headers) => return vec!["set".into(), "headers".into(), headers.clone()],
            Self::Elements(_) => &["eval", feedback::ELEMENTS_SCRIPT, "--json"],
            Self::NewTab => &["tab", "new"],
            Self::Locate | Self::CheckStart => &["get", "url"],
            Self::SelectTab(id) => return vec!["tab".into(), id.clone()],
            Self::CloseTab(id) => return vec!["tab".into(), "close".into(), id.clone()],
            Self::AnswerDialog(text) => {
                // The page suggests the text: it must never be read as an option.
                return ["dialog", "accept", "--"]
                    .map(str::to_owned)
                    .into_iter()
                    .chain(text.clone())
                    .collect();
            }
            Self::DismissDialog => &["dialog", "dismiss"],
            Self::Reinstall | Self::UseInstalled | Self::EndFailed => &["close"],
            Self::CheckDialog => &["dialog", "status", "--json"],
            Self::Back => &["back"],
            Self::Forward => &["forward"],
            Self::Reload => &["reload"],
            Self::CopySelection | Self::CutSelection => {
                &["eval", "getSelection().toString()", "--json"]
            }
        };
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    /// Whether the user waits for it and reads its failure.
    pub(super) fn is_navigation(&self) -> bool {
        matches!(
            self,
            Self::Open(_)
                | Self::Back
                | Self::Forward
                | Self::Reload
                | Self::Reinstall
                | Self::UseInstalled
        )
    }
}

pub(super) struct TaskRunner {
    pub(super) launcher: Launcher,
    pub(super) shared: Arc<Shared>,
    pub(super) wake: AppWake,
    pub(super) signals: Sender<Signal>,
}

impl TaskRunner {
    pub(super) fn run(&self, tasks: &Receiver<Task>) {
        loop {
            // The agent may answer an open dialog too, which nothing reports.
            // A hidden one waits, so that an idle browser can still close.
            // Any command also keeps a browser on screen from closing.
            let watched = self.shared.watching.load(Ordering::Acquire) > 0;
            let first = if watched {
                let wait = if lock(&self.shared.page).dialog.is_some() {
                    DIALOG_POLL
                } else {
                    KEEP_OPEN_EVERY
                };
                #[cfg(test)]
                let wait = self.launcher.test_idle().map_or(wait, |idle| idle / 4);
                match tasks.recv_timeout(wait) {
                    Err(RecvTimeoutError::Timeout) => Task::CheckDialog,
                    Err(RecvTimeoutError::Disconnected) => break,
                    Ok(task) => task,
                }
            } else {
                match tasks.recv() {
                    Ok(task) => task,
                    Err(_) => break,
                }
            };
            let mut batch = vec![first];
            batch.extend(tasks.try_iter());
            for task in without_superseded(batch) {
                if self.shared.stop.load(Ordering::Acquire) {
                    return;
                }
                if task == Task::CheckDialog {
                    std::thread::sleep(DIALOG_DELAY);
                }
                if !task.is_navigation() && !self.launcher.is_alive() {
                    // Any command would start a browser that just closed.
                    lock(&self.shared.page).dialog = None;
                    if let Task::Scheme(look) = task {
                        self.settle_scheme(look, false);
                    }
                    if let Task::Name(ordinary) = task {
                        self.settle_name(ordinary, false);
                    }
                    continue;
                }
                if task == Task::EndFailed {
                    self.end_failed();
                    continue;
                }
                let task = match self.repaired(&task) {
                    None => task,
                    Some(Ok(open)) => open,
                    Some(Err(error)) => {
                        self.finish(&task, Err(error));
                        continue;
                    }
                };
                if !prepare(&self.launcher, &self.shared, &self.wake) {
                    return;
                }
                if let Task::Viewport(width, height) = task {
                    if !lock(&self.shared.sizing).still_wants((width, height)) {
                        continue;
                    }
                }
                if let Task::Name(ordinary) = task {
                    let headers = name::headers(ordinary, self.launcher.connect(Door::Chrome));
                    let given = headers.and_then(|it| self.run_task(&Task::Headers(it)));
                    if given.as_ref().is_err_and(|error| hangs(error)) {
                        lock(&self.shared.name).tabs().hang();
                    }
                    let settled = self.settle_name(ordinary, given.is_ok());
                    if let (name::Settled::Refused, Err(error)) = (&settled, &given) {
                        let error = format!("The browser's name was not changed. {error}");
                        lock(&self.shared.page).error = Some(error);
                    }
                    self.finish(&task, given);
                    if settled == name::Settled::Reload {
                        lock(&self.shared.page).busy = true;
                        self.wake.wake();
                        self.finish(&Task::Reload, self.run_task(&Task::Reload));
                    }
                    continue;
                }
                let result = self.run_task(&task);
                if let (Task::Viewport(width, height), Ok(_)) = (&task, &result) {
                    lock(&self.shared.sizing).settle((*width, *height));
                }
                if let Task::Scheme(look) = task {
                    if result.as_ref().is_err_and(|error| hangs(error)) {
                        lock(&self.shared.scheme).tabs().hang();
                    }
                    self.settle_scheme(look, result.is_ok());
                }
                self.finish(&task, result);
            }
        }
    }

    /// The tab on screen.
    fn shown(&self) -> Option<String> {
        let page = lock(&self.shared.page);
        let shown = page.tabs.iter().find(|tab| tab.active);
        shown.map(|tab| tab.id.clone())
    }

    fn settle_name(&self, ordinary: bool, done: bool) -> name::Settled {
        let shown = self.shown();
        let mut name = lock(&self.shared.name);
        name.settle(ordinary, done, shown.as_deref(), Instant::now())
    }

    fn settle_scheme(&self, look: SystemTheme, done: bool) {
        let shown = self.shown();
        let mut scheme = lock(&self.shared.scheme);
        scheme.settle(look, done, shown.as_deref(), Instant::now());
    }

    pub(super) fn run_task(&self, task: &Task) -> Result<String, String> {
        let args = task.args(self.launcher.density);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        // It may start the browser: look for it.
        let _ = self.signals.send(Signal::Look);
        if task.is_navigation() {
            return self.launcher.run(&args);
        }
        let before = self.launcher.process();
        let output = self.launcher.output(&args)?;
        // When a browser ends during a question, the CLI starts another one to
        // ask it again. Nobody wants that one. One that an agent's command
        // started stays; a command that came just after this one fails.
        // Without a pid none came back: an agent's command closed the browser,
        // and the next one may be starting another.
        let now = self.launcher.process();
        if now.is_some() && now != before && started_browser(&output) {
            self.launcher.end_processes();
            return Err("The browser was closed.".to_owned());
        }
        self.launcher.answer(&output)
    }

    /// Change the Chrome that does not start, if `task` asks for it. Returns
    /// what to open with the other one.
    fn repaired(&self, task: &Task) -> Option<Result<Task, String>> {
        let Local { chrome, folder, .. } = self.launcher.local()?;
        let done = match task {
            Task::Reinstall => chrome.reinstall(&folder.pid_file()),
            Task::UseInstalled => chrome.choose(false),
            _ => return None,
        };
        self.end_failed();
        Some(done.map(|()| {
            let address = opened_again(&lock(&self.shared.page).url);
            Task::Open(address.unwrap_or_else(|| "about:blank".to_owned()))
        }))
    }

    fn end_failed(&self) {
        self.launcher.end_processes();
        self.launcher.failed.store(false, Ordering::Release);
        let _ = self.signals.send(Signal::Look);
    }

    /// Asking starts a browser when none is left, so not while one ends.
    pub(super) fn look_for_dialog(&self) {
        if !self.shared.stop.load(Ordering::Acquire) && self.launcher.is_alive() {
            self.read_dialog(self.run_task(&Task::CheckDialog));
        }
    }

    pub(super) fn read_dialog(&self, reply: Result<String, String>) {
        let dialog = reply.ok().and_then(|reply| page_dialog(&reply));
        let mut page = lock(&self.shared.page);
        if dialog.is_some() {
            page.error = None;
        }
        page.dialog = dialog;
    }

    pub(super) fn finish(&self, task: &Task, result: Result<String, String>) {
        let not_started =
            |error: &String| error.starts_with(NOT_STARTED) || error.starts_with(NOT_FOUND);
        match task {
            Task::CheckStart => {
                let failed = result.as_ref().is_err_and(not_started);
                self.launcher.failed.store(failed, Ordering::Release);
                let mut page = lock(&self.shared.page);
                let error = match result {
                    Err(error) if failed => error,
                    Ok(url) if page.repair.take().is_some() => {
                        url.trim().clone_into(&mut page.url);
                        page.error = None;
                        drop(page);
                        self.wake.wake();
                        return;
                    }
                    _ => return,
                };
                page.error = Some(error);
                page.repair = Some(self.launcher.repair());
                // The CLI's own process stays: the agent may try again now.
            }
            Task::CopySelection | Task::CutSelection => {
                let text = result.ok().and_then(|text| copied_text(&text));
                if *task == Task::CutSelection && text.is_some() {
                    for event in DELETE_KEY {
                        let event = serde_json::from_str(event).unwrap_or_default();
                        let _ = self.signals.send(Signal::Input(event));
                    }
                }
                *lock(&self.shared.copied) = text;
            }
            Task::Elements(request) => {
                let found = result.ok().and_then(|reply| Elements::parse(&reply));
                *lock(&self.shared.elements) = Some((*request, found));
            }
            Task::CheckDialog => {
                let before = lock(&self.shared.page).dialog.clone();
                self.read_dialog(result);
                if lock(&self.shared.page).dialog == before {
                    return;
                }
            }
            Task::Locate => {
                // The tab list of a new stream cannot tell a page that the
                // agent reached meanwhile from the address that failed.
                let url = result.unwrap_or_default();
                let url = url.trim();
                if !url.is_empty() && !url.starts_with("chrome-error:") {
                    let mut page = lock(&self.shared.page);
                    url.clone_into(&mut page.url);
                    page.error = None;
                    page.repair = None;
                    self.launcher.failed.store(false, Ordering::Release);
                }
            }
            // A question that nobody reported may be what kept it.
            Task::Scheme(_) | Task::Name(_) if result.as_ref().is_err_and(|it| !hangs(it)) => {
                self.look_for_dialog()
            }
            Task::AnswerDialog(_) | Task::DismissDialog => {
                lock(&self.shared.page).dialog = None;
                // One dialog may follow another.
                std::thread::sleep(DIALOG_DELAY);
                self.look_for_dialog();
            }
            _ if task.is_navigation() => {
                let failed = result.is_err();
                let cannot_start = result.as_ref().is_err_and(not_started)
                    || (failed && matches!(task, Task::Reinstall | Task::UseInstalled));
                if !cannot_start {
                    // Chrome runs, also when the page has an error, and this
                    // browser keeps it from now on.
                    self.launcher.failed.store(false, Ordering::Release);
                }
                let mut page = lock(&self.shared.page);
                let before = page.url.clone();
                if let (true, Task::Open(address)) = (failed, task) {
                    // Keep what was typed, to correct it.
                    address.clone_into(&mut page.url);
                }
                page.busy = false;
                page.error = result.err();
                page.repair = cannot_start.then(|| self.launcher.repair());
                drop(page);
                if cannot_start {
                    // The CLI's own process stays without a browser.
                    self.launcher.end_processes();
                }
                if failed {
                    // A dialog blocks navigation.
                    self.look_for_dialog();
                }
                if failed {
                    let mut page = lock(&self.shared.page);
                    if page.dialog.is_some() {
                        // It kept the page from being left.
                        page.url = before;
                    }
                }
            }
            _ => {}
        }
        let _ = self.signals.send(Signal::Look);
        self.wake.wake();
    }
}

/// Whether a command failed because the page does not answer. The next one
/// that gets no answer puts a blank tab in its place.
fn hangs(error: &str) -> bool {
    error.contains("page_wedged")
}

/// Whether a command that a new process of the CLI answered started the
/// browser. One that fails does not tell: a tab or a dialog it names is not
/// there, because the browser is new. But one that the process before it had
/// taken is not asked again, and starts none.
pub(super) fn started_browser(output: &Output) -> bool {
    let says = |text: &str| {
        [&output.stdout, &output.stderr]
            .iter()
            .any(|printed| String::from_utf8_lossy(printed).contains(text))
    };
    if !output.success {
        return !says("it was not retried");
    }
    String::from_utf8_lossy(&output.stderr).contains("launched browser")
        || serde_json::from_slice::<Value>(&output.stdout)
            .is_ok_and(|reply| reply["data"]["lifecycle"]["launched"] == true)
}

/// Only the last size of a resize drag and the last dialog check matter.
pub(super) fn without_superseded(batch: Vec<Task>) -> Vec<Task> {
    let last = |same: fn(&Task) -> bool| batch.iter().rposition(same);
    let viewport = last(|task| matches!(task, Task::Viewport(..)));
    let check = last(|task| *task == Task::CheckDialog);
    batch
        .iter()
        .enumerate()
        .filter(|(index, task)| match task {
            Task::Viewport(..) => Some(*index) == viewport,
            Task::CheckDialog => Some(*index) == check,
            _ => true,
        })
        .map(|(_, task)| task.clone())
        .collect()
}

/// The Delete key, as the stream takes it.
pub(super) const DELETE_KEY: [&str; 2] = [
    r#"{"type":"input_keyboard","eventType":"keyDown","key":"Delete","code":"Delete","windowsVirtualKeyCode":46}"#,
    r#"{"type":"input_keyboard","eventType":"keyUp","key":"Delete","code":"Delete","windowsVirtualKeyCode":46}"#,
];

pub(super) fn page_dialog(reply: &str) -> Option<PageDialog> {
    let reply: Value = serde_json::from_str(reply).ok()?;
    let data = &reply["data"];
    (data["hasDialog"] == true).then(|| PageDialog {
        message: data["message"].as_str().unwrap_or_default().to_owned(),
        prompt: (data["type"] == "prompt").then(|| {
            data["defaultPrompt"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        }),
    })
}

pub(super) fn copied_text(reply: &str) -> Option<String> {
    let reply: Value = serde_json::from_str(reply).ok()?;
    let text = reply.pointer("/data/result")?.as_str()?;
    (!text.is_empty()).then(|| text.to_owned())
}
