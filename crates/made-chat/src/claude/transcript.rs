//! The stored conversation: a resumed one is not told again by the program.
//!
//! Claude Code keeps each conversation in a file of its data directory, one
//! JSON object per line, with a folder of the same name beside it for its
//! subagents and for output that was too large. Only these are read, never
//! written, and never through a link that leads out of the data directory.
//!
//! A file can be very large, so it is read from its end, one page of items at
//! a time. Its lines form a tree: after the user went back to an earlier
//! message, the branch that was left stays in the file. Reading follows
//! `parentUuid` from the last line.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use made_platform::Platform as _;
use serde::Deserialize;
use serde_json::Value;

use super::todos::{is_of_list, Stored};
use super::tools::{asked_effort, called, finish, flag, image, list, string, Ending};
use crate::look::{Finds, Found, MOST_READ};
use crate::process::start;
use crate::text::moment;
use crate::wire::MAX_MESSAGE;
use crate::{
    AnswerText, CommandId, Item, ItemKind, ItemState, Made, Notice, NoticeKind, Outlet, Output,
    Task, TaskId, TaskKind, TaskState, Text, Thinking, Tool, ToolUse, Unknown, UserMessage,
    MAX_OUTPUT,
};

/// A page ends at a message of the user when it has this many items,
const PAGE: usize = 40;
/// and anywhere when it has this many or when so much was read for it.
const LONG_PAGE: usize = 200;
const PAGE_BYTES: u64 = 4 * 1024 * 1024;

/// How much is read from the file at once.
const CHUNK: u64 = 256 * 1024;

/// How much of each end of a line that is too long is looked at.
const EDGE: u64 = 4 * 1024;

/// Where the program with this environment keeps its data.
pub(super) fn data_directory(environment: &[(OsString, OsString)]) -> Option<PathBuf> {
    const NAME: &str = "CLAUDE_CONFIG_DIR";
    environment
        .iter()
        .rev()
        .find(|(name, _)| name == NAME)
        .map(|(_, value)| value.clone())
        .or_else(|| std::env::var_os(NAME))
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let home = made_platform::host_platform().home_dir().ok()?;
            Some(home.join(".claude"))
        })
        .filter(|path| path.is_absolute())
}

/// The files of one conversation.
#[derive(Clone)]
pub(super) struct Files {
    /// The data directory, without links.
    root: PathBuf,
    transcript: PathBuf,
    /// The folder beside the transcript.
    beside: PathBuf,
}

impl Files {
    /// Looks for the conversation, first in the project of `folder`. `id` must
    /// be safe as a part of a file name.
    pub(super) fn find(data: &Path, folder: &Path, id: &str) -> Option<Self> {
        let root = data.canonicalize().ok()?;
        let projects = root.join("projects");
        let file = format!("{id}.jsonl");
        let files = |project: PathBuf| Self {
            root: root.clone(),
            transcript: project.join(&file),
            beside: project.join(id),
        };
        let folder = folder
            .canonicalize()
            .unwrap_or_else(|_| folder.to_path_buf());
        let name: String = folder
            .to_string_lossy()
            .chars()
            .map(|letter| {
                if letter.is_ascii_alphanumeric() {
                    letter
                } else {
                    '-'
                }
            })
            .collect();
        let own = files(projects.join(name));
        if own.transcript.is_file() {
            return Some(own);
        }
        std::fs::read_dir(projects)
            .ok()?
            .filter_map(|project| {
                let files = files(project.ok()?.path());
                let metadata = files.transcript.metadata().ok()?;
                metadata
                    .is_file()
                    .then(|| (metadata.modified().ok(), files))
            })
            .max_by_key(|(modified, _)| *modified)
            .map(|(_, files)| files)
    }

    /// Whether no project has a file of the conversation `id`. A folder that
    /// cannot be read may have one.
    pub(super) fn are_missing(data: &Path, id: &str) -> bool {
        let is_absent = |error: &std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
        let projects = match std::fs::read_dir(data.join("projects")) {
            Ok(projects) => projects,
            Err(error) => return is_absent(&error),
        };
        let file = format!("{id}.jsonl");
        projects.into_iter().all(|project| {
            let Ok(project) = project else { return false };
            match project.path().join(&file).symlink_metadata() {
                Ok(_) => false,
                // A file among the folders has none.
                Err(error) => {
                    is_absent(&error) || error.kind() == std::io::ErrorKind::NotADirectory
                }
            }
        })
    }

    fn open(&self, path: &Path) -> Option<File> {
        let path = path.canonicalize().ok()?;
        if !path.starts_with(&self.root) {
            return None;
        }
        made_platform::open_regular_nonblocking(&path).ok()
    }

    /// How long the file of a subagent is.
    pub(super) fn subagent_length(&self, agent: &str) -> Option<u64> {
        let pages = self.subagent(agent)?;
        Some(pages.lines.end)
    }

    /// How long the conversation's file is.
    pub(super) fn length(&self) -> Option<u64> {
        Some(self.open(&self.transcript)?.metadata().ok()?.len())
    }

    /// The last permission mode that was written after the first `from` bytes.
    pub(super) fn permission_since(&self, from: u64) -> Option<String> {
        let mut file = self.open(&self.transcript)?;
        let length = file.metadata().ok()?.len();
        let start = from.max(length.saturating_sub(CHUNK));
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut written = Vec::new();
        file.take(CHUNK).read_to_end(&mut written).ok()?;
        written
            .split(|byte| *byte == b'\n')
            .rev()
            .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
            .filter(|line| string(line, "type") == Some("permission-mode"))
            .find_map(|line| string(&line, "permissionMode").map(str::to_owned))
            .filter(|mode| {
                !mode.is_empty() && mode.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
    }

    /// The model and the effort of the last answer, if that is not too long.
    pub(super) fn in_use(&self) -> Option<(String, Option<String>)> {
        let file = self.open(&self.transcript)?;
        answered_with(&Lines::new(file).ok()?.last_chunk().ok()?)
    }

    /// Up to the entry `until`, or whole.
    pub(super) fn conversation(&self, until: Option<&str>) -> Option<Pages> {
        let mut pages = Pages::new(self.open(&self.transcript)?, false)?;
        if let Some(until) = until {
            pages.wanted = Wanted::Uuid(until.to_owned());
        }
        Some(pages)
    }

    /// Since when the interface runs that shows the conversation `id` now, as
    /// Claude Code notes it for each of its processes.
    pub(super) fn interface_since(&self, id: &str) -> Option<SystemTime> {
        const LARGEST: u64 = 64 * 1024;
        let entries = std::fs::read_dir(self.root.join("sessions")).ok()?;
        let begun = |entry: std::fs::DirEntry| {
            let path = entry.path();
            path.extension().filter(|kind| *kind == "json")?;
            let mut text = Vec::new();
            let file = self.open(&path)?;
            file.take(LARGEST).read_to_end(&mut text).ok()?;
            let process: Value = serde_json::from_slice(&text).ok()?;
            if string(&process, "sessionId") != Some(id) {
                return None;
            }
            let begun = Duration::from_millis(process.get("startedAt")?.as_u64()?);
            SystemTime::UNIX_EPOCH.checked_add(begun)
        };
        entries.flatten().filter_map(begun).max()
    }

    /// What was started in the background since then and has no end.
    pub(super) fn background(&self, since: SystemTime) -> Vec<Task> {
        let mut running = Vec::new();
        let Some(mut pages) = self.conversation(None) else {
            return running;
        };
        let end = pages.lines.end;
        loop {
            let page = pages.next(self, None);
            let mut times = page.items.iter().filter_map(|item| item.at);
            let earlier = times.any(|at| at < since);
            let runs = page
                .tasks
                .into_iter()
                .filter(|task| runs_since(task, since));
            running.extend(runs);
            if !page.more || earlier || end - pages.lines.end > MOST_READ {
                return running;
            }
        }
    }

    /// The files and images in the conversation up to the entry `until`.
    pub(super) fn found(&self, until: Option<&str>) -> Option<Found> {
        let mut finds = Finds::default();
        let mut pages = self.conversation(until)?;
        let end = pages.lines.end;
        loop {
            let page = pages.next(self, None);
            let within = finds.take(page.items);
            if !page.more || !within || end - pages.lines.end > MOST_READ {
                return Some(finds.found(within && !page.more));
            }
        }
    }

    /// Looks for files and images in the conversation up to the entry `until`,
    /// on a thread of its own: it may be very long.
    pub(super) fn look_back(&self, until: Option<String>, outlet: Outlet) {
        let files = self.clone();
        let started = start("made-chat", {
            let outlet = outlet.clone();
            move || {
                let found = files.found(until.as_deref());
                let found = found.unwrap_or_else(|| Finds::default().found(false));
                outlet.send(found.event());
            }
        });
        if started.is_err() {
            outlet.send(Finds::default().event(false));
        }
    }

    /// The last messages of the user up to the entry `until`.
    pub(super) fn prompts(&self, until: Option<&str>, most: usize) -> Option<Prompts> {
        let mut pages = self.conversation(until)?;
        let mut found = Vec::new();
        let mut more = true;
        // One more says that there is something before the others.
        while more && found.len() <= most {
            let page = pages.next(self, None);
            found.extend(page.prompts);
            more = page.more;
        }
        if found.len() > most {
            found.truncate(most);
            more = true;
        } else if let Some(first) = found.last_mut() {
            // Nothing that could be kept comes before it.
            first.until = None;
        }
        for prompt in &mut found {
            if prompt.until == pages.missing {
                prompt.until = None;
            }
        }
        found.reverse();
        let prompts = found;
        Some(Prompts { prompts, more })
    }

    pub(super) fn subagent(&self, agent: &str) -> Option<Pages> {
        if !is_plain(agent) {
            return None;
        }
        let file = self
            .beside
            .join("subagents")
            .join(format!("agent-{agent}.jsonl"));
        Pages::new(self.open(&file)?, true)
    }

    /// Output that was too large for the conversation, by the path that the
    /// conversation gives. Only the name in it counts.
    pub(super) fn output(&self, path: &str) -> Option<Output> {
        let name = Path::new(path).file_name()?;
        let mut file = self.open(&self.beside.join("tool-results").join(name))?;
        let mut output = Output::default();
        let mut chunk = vec![0; MAX_OUTPUT];
        // A character may be cut by the end of a chunk.
        let mut kept = 0;
        loop {
            let read = file.read(&mut chunk[kept..]).ok()?;
            let filled = kept + read;
            if filled == 0 {
                return Some(output);
            }
            let valid = match std::str::from_utf8(&chunk[..filled]) {
                Err(error) if error.error_len().is_none() && read > 0 => error.valid_up_to(),
                _ => filled,
            };
            output.push(&String::from_utf8_lossy(&chunk[..valid]));
            chunk.copy_within(valid..filled, 0);
            kept = filled - valid;
        }
    }

    /// What the files of a subagent say about it.
    fn about(&self, agent: &str) -> About {
        let mut about = About::default();
        if !is_plain(agent) {
            return about;
        }
        let folder = self.beside.join("subagents");
        let mut text = String::new();
        let read = self
            .open(&folder.join(format!("agent-{agent}.meta.json")))
            .and_then(|file| file.take(64 * 1024).read_to_string(&mut text).ok());
        if read.is_some() {
            let meta: Value = serde_json::from_str(&text).unwrap_or_default();
            about.name = string(&meta, "agentType").map(Text::from);
            about.begun = string(&meta, "model").map(Text::from);
        }
        // Each part of an answer has the model and the effort in force. The
        // last one counts, if it is not too long.
        let last = self
            .open(&folder.join(format!("agent-{agent}.jsonl")))
            .and_then(|file| Lines::new(file).ok()?.last_chunk().ok());
        if let Some((model, effort)) = last.as_deref().and_then(answered_with) {
            about.model = Some(model.into());
            about.effort = effort.map(Text::from);
        }
        about
    }

    /// Which subagent each call started, for calls without a result.
    fn subagents(&self) -> HashMap<String, String> {
        let Some(folder) = self.beside.join("subagents").read_dir().ok() else {
            return HashMap::new();
        };
        folder
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().into_string().ok()?;
                let agent = name.strip_prefix("agent-")?.strip_suffix(".meta.json")?;
                let mut text = String::new();
                self.open(&self.beside.join("subagents").join(&name))?
                    .take(64 * 1024)
                    .read_to_string(&mut text)
                    .ok()?;
                let about: Value = serde_json::from_str(&text).ok()?;
                Some((string(&about, "toolUseId")?.to_owned(), agent.to_owned()))
            })
            .collect()
    }
}

/// What is known of a subagent.
#[derive(Default)]
struct About {
    name: Option<Text>,
    /// The complete name of the model it began with.
    begun: Option<Text>,
    /// The one that gave its last answer, and the effort of that.
    model: Option<Text>,
    effort: Option<Text>,
}

/// Whether an identifier can be a part of a file name.
pub(super) fn is_plain(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Whether it went on in the background, with an interface that runs since
/// then, and no end of it was written.
pub(super) fn runs_since(task: &Task, since: SystemTime) -> bool {
    task.state == TaskState::Lost && task.background && task.started >= Some(since)
}

/// The items before those already taken, oldest first.
pub(super) struct Page {
    pub items: Vec<Item>,
    /// The tasks that the calls among them started.
    pub tasks: Vec<Task>,
    /// The messages of the user among them, the newest first.
    pub prompts: Vec<Prompt>,
    pub more: bool,
}

/// The messages of the user, oldest first.
#[derive(Default)]
pub(super) struct Prompts {
    pub prompts: Vec<Prompt>,
    pub more: bool,
}

pub(super) struct Prompt {
    pub item: Item,
    /// The entry before it, when the program can go back to it.
    pub until: Option<String>,
    pub sent: Option<SystemTime>,
    /// It began an answer, so the program noted the files.
    pub begins: bool,
}

/// The page being made.
struct Taken<'a> {
    files: &'a Files,
    parent: Option<&'a TaskId>,
    items: VecDeque<Item>,
    tasks: Vec<Task>,
    prompts: Vec<Prompt>,
    asked: Option<Asked>,
}

/// The request whose answer is being taken, from its end.
struct Asked {
    message: String,
    made: Made,
    tokens: Option<u64>,
    /// When its last part came.
    end: Option<SystemTime>,
    /// When what came before it was there.
    start: Option<SystemTime>,
    /// The items that were taken before it.
    after: usize,
    /// Those with its own.
    until: usize,
}

impl Taken<'_> {
    fn add_prompt(&mut self, item: Item, head: &Head, begins: bool, is_chained: bool) {
        let item = item.at(head.at());
        self.prompts.push(Prompt {
            item: item.clone(),
            until: head.parent_uuid.clone().filter(|_| is_chained),
            sent: head.at(),
            begins,
        });
        self.add(item);
    }

    /// The answer to a request was taken whole.
    fn asked(&mut self) {
        let Some(asked) = self.asked.take().filter(|asked| asked.until > asked.after) else {
            return;
        };
        let took = asked.end.zip(asked.start);
        let took = took.and_then(|(end, start)| end.duration_since(start).ok());
        let mut made = asked.made;
        made.written = asked.tokens.zip(took.filter(|took| !took.is_zero()));
        let last = self.items.len() - 1 - asked.after;
        self.items[last].made = Some(made);
    }

    fn add(&mut self, item: Item) {
        self.items.push_front(match self.parent {
            Some(task) => item.of(task.clone()),
            None => item,
        });
    }
}

/// Which line is taken next, going back.
enum Wanted {
    /// The last one of the conversation.
    Last,
    Uuid(String),
    /// Every one: the chain broke where the file does not have a parent.
    Any,
    /// Nothing is before the last one that was taken.
    None,
}

/// The result of a call, met before the call itself.
struct Finished {
    block: Value,
    result: Value,
    refused: bool,
    stopped: bool,
    /// When it arrived.
    at: Option<SystemTime>,
}

/// Goes through one file from its end.
pub(super) struct Pages {
    lines: Lines,
    /// All lines of a subagent's file are marked as beside the conversation.
    subagent: bool,
    wanted: Wanted,
    /// The parent that the file does not have.
    missing: Option<String>,
    /// A compaction came after what is taken now.
    compacted: bool,
    /// Where the line before the wanted one was.
    from: u64,
    results: HashMap<String, Finished>,
    /// Parts of an answer that are beside the chain, by the answer: calls
    /// made at the same time.
    aside: HashMap<String, Vec<(Head, Value)>>,
    /// How tasks ended.
    ended: HashMap<String, (TaskState, Option<Text>)>,
    /// Output of a command the user ran, met before the command.
    typed: Option<Output>,
    subagents: Option<HashMap<String, String>>,
    /// The name the user gave, and the one the program made.
    named: Option<Text>,
    titled: Option<Text>,
    /// The request that the last page ended in.
    counted: Option<String>,
    /// Read once a call of the task list was met.
    todos: Option<Stored>,
    /// What was read of them before the file grew.
    todos_before: Option<Stored>,
}

impl Pages {
    fn new(file: File, subagent: bool) -> Option<Self> {
        let lines = Lines::new(file).ok()?;
        Some(Self {
            from: lines.end,
            lines,
            subagent,
            wanted: Wanted::Last,
            missing: None,
            compacted: false,
            results: HashMap::new(),
            aside: HashMap::new(),
            ended: HashMap::new(),
            typed: None,
            subagents: None,
            named: None,
            titled: None,
            counted: None,
            todos: None,
            todos_before: None,
        })
    }

    /// How a task ended, as far as the lines taken so far tell.
    pub(super) fn end_of(&self, task: &TaskId) -> Option<&(TaskState, Option<Text>)> {
        self.ended.get(task.as_str())
    }

    /// Whether the file turned out not to have this entry.
    pub(super) fn lacks(&self, entry: &str) -> bool {
        self.missing.as_deref() == Some(entry)
    }

    /// The title, as far as the lines taken so far or the beginning of the
    /// file have one.
    pub(super) fn title(&mut self) -> Option<Text> {
        if self.named.is_none() {
            if let Ok(start) = self.lines.start() {
                for line in start.split(|byte| *byte == b'\n') {
                    if line.windows(7).any(|part| part == b"-title\"") {
                        if let Ok(line) = serde_json::from_slice(line) {
                            self.take_title(&line);
                        }
                    }
                }
            }
        }
        self.named.clone().or_else(|| self.titled.clone())
    }

    fn take_title(&mut self, line: &Value) {
        let title = |key| {
            string(line, key)
                .filter(|title| !title.trim().is_empty())
                .map(Text::from)
        };
        // The last one in the file counts, which comes first here.
        self.named = self.named.take().or_else(|| title("customTitle"));
        self.titled = self.titled.take().or_else(|| title("aiTitle"));
    }

    /// The next older page, for the conversation or the task `parent`.
    pub(super) fn next(&mut self, files: &Files, parent: Option<&TaskId>) -> Page {
        let first = self.lines.end;
        let mut taken = Taken {
            files,
            parent,
            items: VecDeque::new(),
            tasks: Vec::new(),
            prompts: Vec::new(),
            asked: None,
        };
        loop {
            if matches!(self.wanted, Wanted::None) {
                break;
            }
            let Ok(Some(line)) = self.lines.previous() else {
                if let Wanted::Uuid(uuid) = &self.wanted {
                    // The parent is not in this file.
                    self.missing = Some(uuid.clone());
                    self.wanted = Wanted::Any;
                    self.lines.end = self.from;
                    continue;
                }
                self.wanted = Wanted::None;
                break;
            };
            let before = taken.items.len();
            let is_prompt = self.take(line, &mut taken);
            let count = taken.items.len();
            let enough = count >= LONG_PAGE
                || first - self.lines.end >= PAGE_BYTES
                || count >= PAGE && is_prompt;
            if enough && count > before {
                break;
            }
        }
        if let Some(asked) = &taken.asked {
            // The rest of it is on the next page, which does not count it.
            self.counted = Some(asked.message.clone());
        }
        taken.asked();
        taken.tasks.reverse();
        Page {
            items: taken.items.into(),
            tasks: taken.tasks,
            prompts: taken.prompts,
            more: !matches!(self.wanted, Wanted::None),
        }
    }

    /// Takes one line, and says whether it is a message of the user.
    fn take(&mut self, line: Line, taken: &mut Taken<'_>) -> bool {
        let text = match line {
            Line::Whole(text) => text,
            Line::TooLong { start, end } => {
                let field = |name| last_field(&end, name).or_else(|| first_field(&start, name));
                let head = Head {
                    uuid: field("uuid"),
                    parent_uuid: first_field(&start, "parentUuid")
                        .or_else(|| last_field(&end, "parentUuid")),
                    timestamp: field("timestamp"),
                    ..Head::default()
                };
                if !self.is_wanted(&head) {
                    return false;
                }
                let id = head.uuid.clone().unwrap_or_default();
                self.advance(&head);
                match first_field(&start, "tool_use_id").or_else(|| last_field(&end, "tool_use_id"))
                {
                    Some(call) => {
                        self.results.insert(call, Finished::too_large(head.at()));
                    }
                    None => taken.add(too_large(id).at(head.at())),
                }
                return false;
            }
        };
        let Ok(head) = serde_json::from_slice::<Head>(&text) else {
            return false;
        };
        let value = |text: &[u8]| serde_json::from_slice::<Value>(text).unwrap_or_default();
        match head.kind.as_str() {
            "custom-title" | "ai-title" => {
                self.take_title(&value(&text));
                return false;
            }
            "queue-operation" => {
                let line = value(&text);
                if let Some(text) = string(&line, "content") {
                    self.take_notification(text);
                }
                return false;
            }
            _ => {}
        }
        if head.is_sidechain && !self.subagent || head.uuid.is_none() {
            return false;
        }
        let is_wanted = self.is_wanted(&head);
        let mut line = match head.kind.as_str() {
            // Results that arrived at the same time are beside the chain.
            "user" | "assistant" => value(&text),
            _ if is_wanted => value(&text),
            _ => return false,
        };
        if !is_wanted {
            if head.kind == "user" {
                self.take_results(&head, &mut line);
            } else if let Some(message) = head.message.as_ref().and_then(|m| m.id.clone()) {
                self.aside.entry(message).or_default().push((head, line));
            }
            return false;
        }
        // Without a chain nobody knows what the program would go back to, and
        // it does not go back to what it summarized.
        let is_chained = !matches!(self.wanted, Wanted::Any) && !self.compacted;
        self.advance(&head);
        if let Some(asked) = taken.asked.as_mut().filter(|_| head.kind != "assistant") {
            asked.start = asked.start.or(head.at());
        }
        match head.kind.as_str() {
            "assistant" => {
                let message = head.message.as_ref().and_then(|message| message.id.clone());
                self.take_asked(message.as_deref(), &head, &line, taken);
                let beside = message.and_then(|message| self.aside.remove(&message));
                for (head, line) in beside.unwrap_or_default() {
                    self.take_answer(&head, &line, taken);
                }
                self.take_answer(&head, &line, taken);
                if let Some(asked) = &mut taken.asked {
                    asked.until = taken.items.len();
                }
                false
            }
            "user" => {
                self.take_results(&head, &mut line);
                let Some(item) = self.message(&head, &line) else {
                    return false;
                };
                let is_prompt = matches!(item.kind, ItemKind::User(_));
                // The summary comes before the command that asked for it, and
                // stays.
                let compacts = matches!(&item.kind, ItemKind::User(message)
                    if message.command.as_ref().is_some_and(|it| it.as_str() == "compact"));
                if is_prompt {
                    taken.add_prompt(item, &head, !compacts, is_chained && !compacts);
                } else {
                    taken.add(item.at(head.at()));
                }
                is_prompt
            }
            "attachment" => {
                // A message that was given during an answer.
                let attachment = line.get("attachment").unwrap_or(&Value::Null);
                if string(attachment, "type") != Some("queued_command") {
                    return false;
                }
                let content = attachment.get("prompt").unwrap_or(&Value::Null);
                if content
                    .as_str()
                    .is_some_and(|text| self.take_notification(text))
                {
                    return false;
                }
                let is_other = string(attachment, "commandMode")
                    .is_some_and(|mode| mode != "prompt")
                    || flag(attachment, "isMeta");
                let message = self.written(content).filter(|_| !is_other);
                let Some(message) = message else {
                    return false;
                };
                let id = string(attachment, "source_uuid")
                    .map(str::to_owned)
                    .or_else(|| head.uuid.clone())
                    .unwrap_or_default();
                let item = Item::new(id, message, ItemState::Done);
                taken.add_prompt(item, &head, false, is_chained);
                true
            }
            "system" => {
                let content = string(&line, "content").unwrap_or_default();
                self.compacted |= string(&line, "subtype") == Some("compact_boundary");
                let notice = match string(&line, "subtype") {
                    Some("compact_boundary") => (NoticeKind::Compaction, Some(content)),
                    Some("local_command") => (
                        NoticeKind::Information,
                        between(content, "local-command-stdout")
                            .or_else(|| between(content, "local-command-stderr"))
                            .filter(|text| !text.trim().is_empty()),
                    ),
                    Some("informational") => (level(&line), Some(content)),
                    _ => return false,
                };
                if let (kind, Some(text)) = notice {
                    let text = text.into();
                    let notice = ItemKind::Notice(Notice { kind, text });
                    let at = head.at();
                    let id = head.uuid.unwrap_or_default();
                    taken.add(Item::new(id, notice, ItemState::Done).at(at));
                }
                false
            }
            _ => false,
        }
    }

    fn is_wanted(&self, head: &Head) -> bool {
        match &self.wanted {
            // The last line may belong to no message, such as a hook's note.
            Wanted::Last | Wanted::Any => head.uuid.is_some(),
            Wanted::Uuid(uuid) => head.uuid.as_ref() == Some(uuid),
            Wanted::None => false,
        }
    }

    fn advance(&mut self, head: &Head) {
        if matches!(self.wanted, Wanted::Any) {
            return;
        }
        self.from = self.lines.end;
        self.wanted = match head
            .parent_uuid
            .as_ref()
            .or(head.logical_parent_uuid.as_ref())
        {
            Some(uuid) => Wanted::Uuid(uuid.clone()),
            None => Wanted::None,
        };
    }

    fn take_results(&mut self, head: &Head, line: &mut Value) {
        let decision = line.get("permissionDecision").unwrap_or(&Value::Null);
        let denied = string(line, "toolDenialKind");
        let stopped = string(line, "toolCallEnded").is_some_and(|how| how.starts_with("stopped"));
        let refused =
            !stopped && (denied.is_some() || string(decision, "decision") == Some("reject"));
        let result = line
            .get_mut("toolUseResult")
            .map(Value::take)
            .unwrap_or_default();
        let message = line.get("message").unwrap_or(&Value::Null);
        for block in list(message, "content") {
            if let Some(call) = string(block, "tool_use_id") {
                self.results.insert(
                    call.to_owned(),
                    Finished {
                        block: block.clone(),
                        result: result.clone(),
                        refused,
                        stopped,
                        at: head.at(),
                    },
                );
            }
        }
    }

    fn take_notification(&mut self, text: &str) -> bool {
        let Some(notice) = text.trim_start().strip_prefix("<task-notification>") else {
            return false;
        };
        let (Some(task), Some(status)) = (between(notice, "task-id"), between(notice, "status"))
        else {
            return true;
        };
        let state = task_state(status);
        if state != TaskState::Running {
            let report = between(notice, "result").or_else(|| between(notice, "summary"));
            // The last one counts, which comes first here.
            self.ended
                .entry(task.to_owned())
                .or_insert((state, report.map(Text::from)));
        }
        true
    }

    /// A line of the user as an item, unless the program wrote it.
    fn message(&mut self, head: &Head, line: &Value) -> Option<Item> {
        let content = line.get("message")?.get("content")?;
        let origin = line.get("origin").and_then(|from| string(from, "kind"));
        if origin == Some("task-notification")
            || content.as_str().is_some_and(|t| t.starts_with("<task-n"))
        {
            self.take_notification(content.as_str().or_else(|| {
                let first = content.get(0)?;
                string(first, "text")
            })?);
            return None;
        }
        // The first message of a subagent is the prompt, which its task has.
        let is_prompt = self.subagent && head.parent_uuid.is_none();
        if is_prompt || head.is_meta || flag(line, "isCompactSummary") {
            return None;
        }
        let kind = self.written(content)?;
        Some(Item::new(head.uuid.clone()?, kind, ItemState::Done))
    }

    /// What the user wrote in `content`.
    fn written(&mut self, content: &Value) -> Option<ItemKind> {
        let whole;
        let blocks = match content {
            Value::String(text) => {
                whole = [serde_json::json!({ "type": "text", "text": text })];
                &whole[..]
            }
            Value::Array(blocks) => blocks,
            _ => return None,
        };
        let mut message = UserMessage::default();
        let mut text = String::new();
        for block in blocks {
            message.images.extend(image(block));
            let Some(part) = string(block, "text") else {
                continue;
            };
            let start = part.trim_start();
            if let Some(name) =
                between(start, "command-name").filter(|_| start.starts_with("<command-"))
            {
                message.command = Some(CommandId::from(name.trim_start_matches('/')));
                text.push_str(between(start, "command-args").unwrap_or_default());
                continue;
            }
            if let Some(command) =
                between(start, "bash-input").filter(|_| start.starts_with("<bash-input>"))
            {
                let mut tool = Tool::new(ToolUse::Command {
                    command: command.into(),
                    directory: None,
                });
                tool.output = self.typed.take().unwrap_or_default();
                return Some(ItemKind::Tool(Box::new(tool)));
            }
            if start.starts_with("<bash-stdout>") || start.starts_with("<bash-stderr>") {
                let mut output = Output::default();
                output.push(between(start, "bash-stdout").unwrap_or_default());
                output.push(between(start, "bash-stderr").unwrap_or_default());
                self.typed = Some(output);
                return None;
            }
            if WRITTEN_BY_PROGRAM.iter().any(|tag| start.starts_with(tag)) {
                continue;
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(part);
        }
        message.text = text.into();
        (message.command.is_some() || !message.text.trim().is_empty() || !message.images.is_empty())
            .then_some(ItemKind::User(message))
    }

    /// Notes what a part of an answer says of the request it belongs to.
    fn take_asked(
        &mut self,
        message: Option<&str>,
        head: &Head,
        line: &Value,
        taken: &mut Taken<'_>,
    ) {
        if let Some(asked) = &mut taken.asked {
            if Some(asked.message.as_str()) == message {
                // What came between its parts did not begin it.
                asked.start = None;
                return;
            }
            taken.asked();
        }
        if self.subagent || self.counted.as_deref() == message {
            return;
        }
        let (Some(message), Some(model)) = (message, model_of(line)) else {
            return;
        };
        let usage = line.get("message").and_then(|message| message.get("usage"));
        taken.asked = Some(Asked {
            message: message.to_owned(),
            made: Made {
                model: Some(model.into()),
                effort: string(line, "effort").map(Text::from),
                written: None,
            },
            tokens: usage
                .and_then(|usage| usage.get("output_tokens")?.as_u64())
                .filter(|count| *count > 0),
            end: head.at(),
            start: None,
            after: taken.items.len(),
            until: taken.items.len(),
        });
    }

    fn take_answer(&mut self, head: &Head, line: &Value, taken: &mut Taken<'_>) {
        let message = line.get("message").unwrap_or(&Value::Null);
        let uuid = head.uuid.as_deref().unwrap_or_default();
        for (index, block) in list(message, "content").iter().enumerate().rev() {
            if string(block, "type") == Some("tool_use") {
                let id = string(block, "id").unwrap_or_default();
                let name = string(block, "name").unwrap_or_default();
                let input = block.get("input").unwrap_or(&Value::Null);
                if matches!(name, "TaskStop" | "KillShell") {
                    self.take_stop(id, input);
                }
                if is_of_list(name) && !self.has_failed(id) {
                    if let Some(item) = self.list_after(id) {
                        taken.add(item);
                    }
                    continue;
                }
                let (item, task) = self.call(id, name, input, &head.timestamp, taken);
                taken.add(item);
                taken.tasks.extend(task);
            } else if let Some(kind) = said(line, block) {
                // Nothing to read, and it is over.
                if !matches!(&kind, ItemKind::Thinking(thinking) if thinking.text.is_empty()) {
                    let item = Item::new(format!("{uuid}:{index}"), kind, ItemState::Done);
                    taken.add(item.at(head.at()));
                }
            }
        }
    }

    fn has_failed(&self, call: &str) -> bool {
        let done = self.results.get(call);
        done.is_some_and(|it| it.refused || flag(&it.block, "is_error"))
    }

    /// The task list as a call left it, when it changed something.
    fn list_after(&mut self, call: &str) -> Option<Item> {
        let at = self.results.remove(call).and_then(|done| done.at);
        let kind = self.todos().after.get(call)?.clone();
        Some(Item::new(call, kind, ItemState::Done).at(at))
    }

    /// The task lists of the whole file: only from its beginning is it known
    /// what each change left.
    pub(super) fn todos(&mut self) -> &Stored {
        if self.todos.is_none() {
            let mut stored = self.todos_before.take().unwrap_or_default();
            // What cannot be read has no list.
            if let Ok(read) = self.lines.each(stored.read, |line| stored.take(line)) {
                stored.read = read;
            }
            self.todos = Some(stored);
        }
        self.todos.get_or_insert_default()
    }

    /// Hands the task lists from one reading of a file that grows to the next.
    pub(super) fn take_todos(&mut self) -> Option<Stored> {
        self.todos.take().or_else(|| self.todos_before.take())
    }

    pub(super) fn know_todos(&mut self, before: Option<Stored>) {
        self.todos_before = before.filter(|before| before.read <= self.from);
    }

    /// The agent ended a task itself, of which there may be no other word.
    fn take_stop(&mut self, call: &str, input: &Value) {
        let done = self.results.get(call);
        let done =
            done.is_some_and(|it| !it.refused && !it.stopped && !flag(&it.block, "is_error"));
        let task = string(input, "task_id").or_else(|| string(input, "shell_id"));
        if let Some(task) = task.filter(|_| done) {
            let ended = self.ended.entry(task.to_owned());
            ended.or_insert((TaskState::Stopped, None));
        }
    }

    /// A call with its result, and the task it started.
    fn call(
        &mut self,
        id: &str,
        name: &str,
        input: &Value,
        when: &Option<String>,
        taken: &Taken<'_>,
    ) -> (Item, Option<Task>) {
        let Taken { files, parent, .. } = *taken;
        let mut kind = called(name, input);
        let Some(finished) = self.results.remove(id) else {
            let mut task = None;
            if let ItemKind::Tool(tool) = &mut kind {
                if matches!(tool.what, ToolUse::Delegate(_)) {
                    let known = self.subagents.get_or_insert_with(|| files.subagents());
                    let agent = known.get(id).cloned();
                    task = agent.map(|agent| {
                        tool.task = Some(agent.as_str().into());
                        let about = files.about(&agent);
                        let mut task =
                            self.task(&agent, input, about, TaskState::Lost, when, parent);
                        task.background = flag(input, "run_in_background");
                        task
                    });
                }
            }
            return (Item::new(id, kind, ItemState::Interrupted), task);
        };
        let ending = Ending {
            block: Some(&finished.block),
            result: Some(&finished.result),
            refused: finished.refused,
            stopped: finished.stopped,
            output: None,
        };
        let output = ending.stored_output().and_then(|path| files.output(path));
        let started = ending.task().map(|task| {
            let mut about = About::default();
            if matches!(&kind, ItemKind::Tool(tool) if matches!(tool.what, ToolUse::Delegate(_))) {
                about = files.about(task);
                about.name = ending.agent().map(Text::from).or(about.name);
                about.model = about.model.or_else(|| ending.model().map(Text::from));
            }
            (task.to_owned(), about)
        });
        let goes_on = ending.goes_on();
        let mut state = finish(&mut kind, Ending { output, ..ending });
        let task = started.map(|(task, about)| {
            let end = match state {
                _ if goes_on => TaskState::Lost,
                ItemState::Done => TaskState::Done,
                ItemState::Failed => TaskState::Failed,
                _ => TaskState::Stopped,
            };
            let mut task = self.task(&task, input, about, end, when, parent);
            task.background = goes_on;
            if !goes_on {
                task.result = match &kind {
                    ItemKind::Tool(tool) => Some(tool.output.head().into()),
                    _ => None,
                };
            }
            if goes_on {
                state = match task.state {
                    TaskState::Done => ItemState::Done,
                    TaskState::Failed => ItemState::Failed,
                    _ => ItemState::Interrupted,
                };
            }
            task
        });
        // When the work in the background ended is not told.
        let at = finished.at.filter(|_| !goes_on);
        (Item::new(id, kind, state).at(at), task)
    }

    fn task(
        &self,
        id: &str,
        input: &Value,
        about: About,
        state: TaskState,
        when: &Option<String>,
        parent: Option<&TaskId>,
    ) -> Task {
        let kind = match string(input, "command") {
            Some(command) => TaskKind::Command(command.into()),
            None => TaskKind::Subagent,
        };
        let mut task = Task::new(id, kind, string(input, "description").unwrap_or_default());
        task.parent = parent.cloned();
        if task.kind == TaskKind::Subagent {
            let asked = |text: Option<&str>| text.map(Text::from);
            task.name = about.name.or_else(|| asked(string(input, "subagent_type")));
            task.model = about.model.or(about.begun);
            task.effort = about.effort.or_else(|| asked(asked_effort(input)));
        }
        task.prompt = string(input, "prompt").map(Text::from);
        task.started = when.as_deref().and_then(moment);
        task.state = state;
        if let (TaskState::Lost, Some((state, report))) = (state, self.ended.get(id)) {
            task.state = *state;
            if task.kind == TaskKind::Subagent {
                task.result = report.clone();
            }
        }
        task
    }
}

/// How texts begin that the program puts into messages of the user.
const WRITTEN_BY_PROGRAM: [&str; 6] = [
    "<system-reminder>",
    "<local-command-",
    "<task-notification>",
    "<ide_opened_file>",
    "<ide_selection>",
    "[Request interrupted by user",
];

/// The model and the effort of the last answer in a part of a file.
fn answered_with(part: &[u8]) -> Option<(String, Option<String>)> {
    part.split(|byte| *byte == b'\n')
        .rev()
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .filter(|line| string(line, "type") == Some("assistant"))
        .find_map(|line| {
            let effort = string(&line, "effort").map(str::to_owned);
            Some((model_of(&line)?.to_owned(), effort))
        })
}

/// The complete name of the model that wrote an answer. The program names
/// itself where it wrote one.
pub(super) fn model_of(line: &Value) -> Option<&str> {
    string(line.get("message")?, "model").filter(|model| *model != "<synthetic>")
}

/// Text, thinking or something unknown in an answer. `line` is the message
/// with what the program says about it.
pub(super) fn said(line: &Value, block: &Value) -> Option<ItemKind> {
    let text = || Text::from(string(block, "text").unwrap_or_default());
    Some(match string(block, "type").unwrap_or_default() {
        "text" => {
            if let Some(error) = string(line, "error") {
                let kind = match error {
                    "rate_limit" | "billing_error" => NoticeKind::Limit,
                    _ => NoticeKind::Error,
                };
                return Some(ItemKind::Notice(Notice { kind, text: text() }));
            }
            let model = line
                .get("message")
                .and_then(|message| string(message, "model"));
            if text().trim().is_empty()
                || model == Some("<synthetic>") && text().as_str() == "No response requested."
            {
                return None;
            }
            ItemKind::Answer(AnswerText {
                text: text(),
                images: Vec::new(),
            })
        }
        "thinking" => ItemKind::Thinking(Thinking {
            text: string(block, "thinking").unwrap_or_default().into(),
        }),
        "redacted_thinking" => ItemKind::Thinking(Thinking::default()),
        "image" => ItemKind::Answer(AnswerText {
            text: Text::default(),
            images: image(block).into_iter().collect(),
        }),
        name => ItemKind::Unknown(Unknown { name: name.into() }),
    })
}

pub(super) fn level(message: &Value) -> NoticeKind {
    match string(message, "level") {
        Some("warning") => NoticeKind::Warning,
        Some("error") => NoticeKind::Error,
        _ => NoticeKind::Information,
    }
}

pub(super) fn task_state(status: &str) -> TaskState {
    match status {
        "completed" => TaskState::Done,
        "failed" => TaskState::Failed,
        "stopped" | "killed" => TaskState::Stopped,
        _ => TaskState::Running,
    }
}

/// A line that is too long, as far as an item can stand for it.
fn too_large(id: String) -> Item {
    let name = "Message over 8 MB".into();
    Item::new(id, ItemKind::Unknown(Unknown { name }), ItemState::Done)
}

impl Finished {
    fn too_large(at: Option<SystemTime>) -> Self {
        Self {
            block: serde_json::json!({ "content": "The result is too large to show." }),
            result: Value::Null,
            refused: false,
            stopped: false,
            at,
        }
    }
}

/// What is between `<tag>` and `</tag>`.
fn between<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(&format!("<{tag}>"))?;
    let end = rest.find(&format!("</{tag}>")).unwrap_or(rest.len());
    Some(&rest[..end])
}

/// A string field in a part of a JSON text. Inside a string its quotes would
/// be escaped.
pub(super) fn first_field(part: &[u8], name: &str) -> Option<String> {
    let name = format!("\"{name}\":\"");
    let at = part
        .windows(name.len())
        .position(|bytes| bytes == name.as_bytes())?;
    value_at(&part[at + name.len()..])
}

pub(super) fn last_field(part: &[u8], name: &str) -> Option<String> {
    let name = format!("\"{name}\":\"");
    let at = part
        .windows(name.len())
        .rposition(|bytes| bytes == name.as_bytes())?;
    value_at(&part[at + name.len()..])
}

fn value_at(rest: &[u8]) -> Option<String> {
    let end = rest.iter().position(|byte| *byte == b'"')?;
    String::from_utf8(rest[..end].to_vec()).ok()
}

/// What decides whether a line is taken. The rest of it is skipped quickly.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Head {
    #[serde(rename = "type")]
    kind: String,
    uuid: Option<String>,
    parent_uuid: Option<String>,
    logical_parent_uuid: Option<String>,
    is_sidechain: bool,
    is_meta: bool,
    timestamp: Option<String>,
    message: Option<HeadMessage>,
}

impl Head {
    fn at(&self) -> Option<SystemTime> {
        self.timestamp.as_deref().and_then(moment)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct HeadMessage {
    id: Option<String>,
}

enum Line {
    Whole(Vec<u8>),
    TooLong { start: Vec<u8>, end: Vec<u8> },
}

/// The lines of a file from its end.
struct Lines {
    file: File,
    /// What is before this has not been taken.
    end: u64,
    window: Vec<u8>,
    /// Where the window begins in the file.
    base: u64,
}

impl Lines {
    fn new(file: File) -> io::Result<Self> {
        Ok(Self {
            end: file.metadata()?.len(),
            file,
            window: Vec::new(),
            base: 0,
        })
    }

    /// Reads every line after `read`, of a very long file from later on, and
    /// says where the last whole one ends.
    fn each(&mut self, read: u64, mut take: impl FnMut(&[u8])) -> io::Result<u64> {
        let length = self.file.metadata()?.len();
        let mut from = length.saturating_sub(MOST_READ).max(read);
        self.file.seek(SeekFrom::Start(from))?;
        let mut reader = BufReader::with_capacity(CHUNK as usize, &self.file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let mut part = (&mut reader).take(MAX_MESSAGE as u64);
            if part.read_until(b'\n', &mut line)? == 0 {
                return Ok(from);
            }
            take(&line);
            if !line.ends_with(b"\n") && line.len() < MAX_MESSAGE {
                // It is being written. The next reading has all of it.
                return Ok(from);
            }
            from += line.len() as u64;
        }
    }

    /// The first chunk of the file.
    fn start(&mut self) -> io::Result<Vec<u8>> {
        let length = self.file.metadata()?.len().min(CHUNK);
        self.read(0, length)
    }

    fn last_chunk(&mut self) -> io::Result<Vec<u8>> {
        let start = self.end.saturating_sub(CHUNK);
        self.read(start, self.end - start)
    }

    fn previous(&mut self) -> io::Result<Option<Line>> {
        while self.end > 0 {
            let mut end = self.end;
            if self.byte(end - 1)? == b'\n' {
                end -= 1;
            }
            let mut start = end;
            while start > 0 {
                self.byte(start - 1)?;
                let part = &self.window[..(start - self.base) as usize];
                if let Some(at) = part.iter().rposition(|byte| *byte == b'\n') {
                    start = self.base + at as u64 + 1;
                    break;
                }
                start = self.base;
            }
            self.end = start;
            let length = end - start;
            if length > MAX_MESSAGE as u64 {
                return Ok(Some(Line::TooLong {
                    start: self.read(start, EDGE)?,
                    end: self.read(end - EDGE, EDGE)?,
                }));
            }
            if length > 0 {
                return self.read(start, length).map(|text| Some(Line::Whole(text)));
            }
        }
        Ok(None)
    }

    /// The byte at `at`, which is in the window afterwards.
    fn byte(&mut self, at: u64) -> io::Result<u8> {
        if at < self.base || at >= self.base + self.window.len() as u64 {
            let base = (at + 1).saturating_sub(CHUNK);
            self.window = self.read(base, at + 1 - base)?;
            self.base = base;
        }
        Ok(self.window[(at - self.base) as usize])
    }

    fn read(&mut self, start: u64, length: u64) -> io::Result<Vec<u8>> {
        let end = start + length;
        if start >= self.base && end <= self.base + self.window.len() as u64 {
            let from = (start - self.base) as usize;
            return Ok(self.window[from..from + length as usize].to_vec());
        }
        let mut text = vec![0; length as usize];
        self.file.seek(SeekFrom::Start(start))?;
        self.file.read_exact(&mut text)?;
        Ok(text)
    }
}
