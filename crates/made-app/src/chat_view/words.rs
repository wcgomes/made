//! What the chat says, in plain words.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, SystemTime};

use jiff::tz::TimeZone;
use made_chat::{
    Access, ChatError, Choice, Conversation, Cover, Effect, FileChangeKind, Incomplete, Item,
    ItemKind, ItemState, Lasts, Made, NoticeKind, OptionKind, Permission, Reason, StepState,
    Subject, Task, TaskKind, TaskState, Tool, ToolUse,
};

use super::escape::{one_line, path, readable, reveal};
use crate::browser::PageKind;
use crate::recent_sessions::full_time;
use crate::theme::{self, LineIcon};

/// The line of a tool call: what is done, and to what.
#[derive(Clone)]
pub(super) struct Phrase {
    pub(super) icon: LineIcon,
    pub(super) verb: &'static str,
    pub(super) object: String,
    /// The object is a command or a path.
    pub(super) code: bool,
    /// The file or the folder that the object names.
    pub(super) file: Option<String>,
    /// How it ended, when that is not the usual way.
    pub(super) end: String,
}

pub(super) fn tool(tool: &Tool, state: ItemState, folder: &Path) -> Phrase {
    let running = state == ItemState::Running;
    let refused = state == ItemState::Refused;
    // What was refused did not happen.
    let say = |now: &'static str, done: &'static str, not: &'static str| {
        if running {
            now
        } else if refused {
            not
        } else {
            done
        }
    };
    let files = |paths: &[made_chat::FilePath]| match paths {
        [] => "files".to_owned(),
        [one] => path(one, folder),
        many => format!("{} files", many.len()),
    };
    let (verb, object, code) = match &tool.what {
        ToolUse::Command { command, .. } => {
            // As much of it as one line may hold.
            let end = command
                .char_indices()
                .nth(900)
                .map_or(command.len(), |(at, _)| at);
            let shown = reveal(&command[..end]).text;
            (say("Running", "Ran", "Run"), one_line(&shown, 300), true)
        }
        ToolUse::Read(file) => (say("Reading", "Read", "Read"), path(file, folder), true),
        ToolUse::Edit(paths) => {
            let kind = match tool.changes.as_slice() {
                [only] => Some(&only.kind),
                _ => None,
            };
            let verb = match kind {
                Some(FileChangeKind::Added) => say("Creating", "Created", "Create"),
                Some(FileChangeKind::Deleted) => say("Deleting", "Deleted", "Delete"),
                Some(FileChangeKind::Moved { .. }) => say("Moving", "Moved", "Move"),
                _ => say("Editing", "Edited", "Edit"),
            };
            let object = if let (Some(FileChangeKind::Moved { from }), [only]) =
                (kind, tool.changes.as_slice())
            {
                format!("{} to {}", path(from, folder), path(&only.path, folder))
            } else if paths.is_empty() {
                let changed: Vec<_> = tool.changes.iter().map(|c| c.path.clone()).collect();
                files(&changed)
            } else {
                files(paths)
            };
            (verb, object, true)
        }
        ToolUse::List(place) => (say("Listing", "Listed", "List"), path(place, folder), true),
        ToolUse::Search { pattern, place } => {
            let mut object = one_line(pattern, 200);
            if let Some(place) = place.as_ref().filter(|place| ***place != *folder) {
                object.push_str(" in ");
                object.push_str(&path(place, folder));
            }
            (
                say("Searching for", "Searched for", "Search for"),
                object,
                true,
            )
        }
        ToolUse::WebSearch(query) => (
            say(
                "Searching the web for",
                "Searched the web for",
                "Search the web for",
            ),
            one_line(query, 200),
            false,
        ),
        ToolUse::Fetch(address) => (
            say("Opening", "Opened", "Open"),
            one_line(address, 300),
            true,
        ),
        ToolUse::Delegate(task) => (
            say("Subagent at work:", "Subagent:", "Start a subagent:"),
            one_line(task, 200),
            false,
        ),
        ToolUse::Skill(name) => (
            say("Using the skill", "Used the skill", "Use the skill"),
            one_line(name, 120),
            true,
        ),
        ToolUse::Other(name) => (say("Using", "Used", "Use"), one_line(name, 120), true),
    };
    let (icon, file) = match &tool.what {
        ToolUse::Command { .. } => (LineIcon::Prompt, None),
        ToolUse::Read(_) => (LineIcon::Search, Some(object.clone())),
        ToolUse::Edit(paths) => {
            let moved = matches!(
                tool.changes.as_slice(),
                [only] if matches!(only.kind, FileChangeKind::Moved { .. })
            );
            let one = !moved && paths.len().max(tool.changes.len()) == 1;
            (LineIcon::Pen, one.then(|| object.clone()))
        }
        ToolUse::List(_) => (LineIcon::Search, Some(format!("{object}/"))),
        ToolUse::Search { .. } => (LineIcon::Search, None),
        ToolUse::WebSearch(_) | ToolUse::Fetch(_) => (LineIcon::Globe, None),
        ToolUse::Delegate(_) => (LineIcon::Agent, None),
        ToolUse::Skill(_) => (LineIcon::Spark, None),
        ToolUse::Other(_) => (LineIcon::Bolt, None),
    };
    let end = match (state, tool.exit_code) {
        // The mark and the color say that it failed.
        (ItemState::Failed, Some(code)) if code != 0 => format!("exit code {code}"),
        (ItemState::Failed, _) => "failed".to_owned(),
        (ItemState::Refused, _) => "refused".to_owned(),
        (ItemState::Interrupted, _) => "interrupted".to_owned(),
        (ItemState::Done, Some(code)) if code != 0 => format!("exit code {code}"),
        _ => String::new(),
    };
    Phrase {
        icon,
        verb,
        object,
        code,
        file,
        end,
    }
}

/// What the agent does now, in one line.
pub(super) fn doing(conversation: &Conversation, folder: &Path) -> String {
    /// Enough for what belongs to one answer of any use.
    const LOOK: usize = 400;
    let items = conversation.items(None).iter().rev().take(LOOK);
    let mut compacts = conversation.is_compacting();
    let (mut call, mut calls) = (None, 0);
    let (mut subagent, mut subagents) = (None, 0);
    let mut behind = None;
    let (mut thought, mut writes) = (None, false);
    let mut steps = None;
    let mut before = false;
    for item in items {
        if let ItemKind::Plan(plan) = &item.kind {
            // The last ones count, also when an earlier answer began them.
            steps = steps.or(Some(&plan.steps).filter(|steps| !steps.is_empty()));
        }
        before |= matches!(item.kind, ItemKind::User(_));
        if before || item.state != ItemState::Running {
            continue;
        }
        if let ItemKind::Tool(tool) = &item.kind {
            // What runs in the background has a place of its own, and the
            // answer goes on.
            let task = tool.task.as_ref().and_then(|id| conversation.task(id));
            if task.is_some_and(|task| task.background) {
                // Some agents say so also of one they wait for.
                if matches!(tool.what, ToolUse::Delegate(_)) {
                    behind = behind.or(Some(tool));
                }
                continue;
            }
        }
        match &item.kind {
            ItemKind::Notice(notice) => compacts |= notice.kind == NoticeKind::Compaction,
            ItemKind::Tool(tool) if matches!(tool.what, ToolUse::Delegate(_)) => {
                subagent = subagent.or(Some(tool));
                subagents += 1;
            }
            ItemKind::Tool(tool) => {
                call = call.or(Some(tool));
                calls += 1;
            }
            ItemKind::Thinking(thinking) => thought = thought.or(Some(&thinking.text)),
            ItemKind::Answer(_) => writes = true,
            _ => {}
        }
    }
    let say = |known: &Tool| {
        let own = known.description.as_deref().map(str::trim);
        let own = own.filter(|words| !words.is_empty());
        match (&known.what, own) {
            // Easier to read than the command.
            (ToolUse::Command { .. }, Some(words)) => one_line(words, 160),
            _ => {
                let Phrase { verb, object, .. } = tool(known, ItemState::Running, folder);
                format!("{verb} {}", one_line(&object, 160))
            }
        }
    };
    let words = if compacts {
        "Summarizing the conversation".to_owned()
    } else if let Some(call) = call {
        let more = if calls > 1 {
            format!(" and {} more", calls - 1)
        } else {
            String::new()
        };
        say(call) + &more
    } else if let (Some(subagent), 1) = (subagent, subagents) {
        say(subagent)
    } else if subagents > 1 {
        format!("{subagents} subagents at work")
    } else if let Some(thought) = thought {
        heading(thought).unwrap_or_else(|| "Thinking".to_owned())
    } else if writes {
        "Writing the answer".to_owned()
    } else if let Some(step) = steps.and_then(|steps| {
        let mut steps = steps.iter();
        steps.find(|step| step.state == StepState::Running)
    }) {
        one_line(&step.text, 160)
    } else if let Some(subagent) = behind {
        say(subagent)
    } else {
        "Working".to_owned()
    };
    let words = words.trim_end_matches(['.', '…', ':']);
    format!("{words}…")
}

/// The last title in what an agent thinks, where it writes titles.
fn heading(thought: &str) -> Option<String> {
    // The end is enough: it is read again for each frame.
    let from = thought.len().saturating_sub(4000);
    let from = (from..thought.len()).find(|at| thought.is_char_boundary(*at))?;
    let mut lines = thought[from..].lines().rev().map(str::trim);
    let title = lines.find_map(|line| {
        let title = line.strip_prefix("**")?.strip_suffix("**")?;
        (!title.contains("**") && !title.trim().is_empty()).then_some(title)
    })?;
    Some(one_line(title, 160))
}

/// Whether a call only looked at something and all went well: such calls,
/// one after the other, are told in one line.
pub(super) fn is_quiet(item: &Item) -> bool {
    let ItemKind::Tool(tool) = &item.kind else {
        return false;
    };
    item.state == ItemState::Done
        && matches!(
            tool.what,
            ToolUse::Read(_)
                | ToolUse::List(_)
                | ToolUse::Search { .. }
                | ToolUse::WebSearch(_)
                | ToolUse::Fetch(_)
        )
        && tool.exit_code.unwrap_or(0) == 0
        && tool.error.is_none()
        && tool.task.is_none()
        && tool.images.is_empty()
        && tool.changes.is_empty()
}

/// What quiet calls did, as `Read 6 files, searched twice`.
pub(super) fn quiet_calls<'a>(items: impl Iterator<Item = &'a Item>) -> String {
    let mut files = HashSet::new();
    let mut folders = HashSet::new();
    let (mut searches, mut web, mut pages) = (0, 0, 0);
    for item in items {
        let ItemKind::Tool(tool) = &item.kind else {
            continue;
        };
        match &tool.what {
            ToolUse::Read(file) => {
                files.insert(file.as_path());
            }
            ToolUse::List(folder) => {
                folders.insert(folder.as_path());
            }
            ToolUse::Search { .. } => searches += 1,
            ToolUse::WebSearch(_) => web += 1,
            _ => pages += 1,
        }
    }
    let count = |count: usize, one: &str, many: &str| match count {
        1 => format!("1 {one}"),
        count => format!("{count} {many}"),
    };
    let times = |count: usize| match count {
        1 => "once".to_owned(),
        2 => "twice".to_owned(),
        count => format!("{count} times"),
    };
    let mut parts = Vec::new();
    if !files.is_empty() {
        parts.push(format!("read {}", count(files.len(), "file", "files")));
    }
    if !folders.is_empty() {
        let folders = count(folders.len(), "folder", "folders");
        parts.push(format!("listed {folders}"));
    }
    if searches > 0 {
        parts.push(format!("searched {}", times(searches)));
    }
    if web > 0 {
        parts.push(format!("searched the web {}", times(web)));
    }
    if pages > 0 {
        parts.push(format!("opened {}", count(pages, "page", "pages")));
    }
    let mut words = parts.join(", ");
    if let Some(first) = words.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    words
}

/// The date and time of `at`, how long ago that is, and how long it took.
/// Also the seconds until these words change.
pub(super) fn when(at: SystemTime, now: SystemTime, took: Option<Duration>) -> (String, u64) {
    const DAY: u64 = 24 * 3600;
    let since = at
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let date = i64::try_from(since.as_millis()).unwrap_or_default();
    let date = full_time(date, &TimeZone::system());
    let ago = now.duration_since(at).unwrap_or_default().as_secs();
    let (ago, left) = match ago {
        0..60 => ("just now".to_owned(), 60 - ago),
        60..DAY => {
            let (words, left) = elapsed(ago);
            (format!("{words} ago"), left)
        }
        _ if ago < 2 * DAY => ("1 day ago".to_owned(), DAY - ago % DAY),
        _ => (format!("{} days ago", ago / DAY), DAY - ago % DAY),
    };
    let took = took.map_or(String::new(), |took| {
        format!(" · took {}", elapsed(took.as_secs().max(1)).0)
    });
    (format!("{date} · {ago}{took}"), left)
}

/// The effort as the menu of the efforts writes it.
pub(super) fn effort(effort: &str) -> Option<String> {
    let effort = one_line(effort, 30);
    if effort == "xhigh" {
        return Some("Extra high".to_owned());
    }
    let mut letters = effort.chars();
    let first = letters.next()?;
    Some(first.to_uppercase().chain(letters).collect())
}

/// What an answer was made with, as far as its parts tell: the last model with
/// its effort, and how fast all of it was written.
pub(super) fn made<'a>(parts: impl Iterator<Item = &'a Made>) -> String {
    let (mut last, mut tokens, mut time) = (None, 0, Duration::ZERO);
    for part in parts {
        last = Some(part).filter(|part| part.model.is_some()).or(last);
        if let Some((count, took)) = part.written {
            tokens += count;
            time += took;
        }
    }
    let model = last.and_then(|part| part.model.as_ref());
    let model = model.map(|model| one_line(model, 60));
    let effort = last.and_then(|part| effort(part.effort.as_ref()?));
    let speed = (tokens > 0 && !time.is_zero()).then(|| {
        format!(
            "{:.0} tokens/s",
            (tokens as f64 / time.as_secs_f64()).max(1.0)
        )
    });
    [model, effort, speed]
        .into_iter()
        .flatten()
        .filter(|words| !words.is_empty())
        .map(|words| format!(" · {words}"))
        .collect()
}

/// Time as `8 s`, `3 min` or `2 h 5 min`, and seconds until it reads
/// differently.
pub(super) fn elapsed(seconds: u64) -> (String, u64) {
    if seconds < 60 {
        (format!("{seconds} s"), 1)
    } else if seconds < 3600 {
        (format!("{} min", seconds / 60), 60 - seconds % 60)
    } else {
        let minutes = seconds % 3600 / 60;
        let hours = seconds / 3600;
        let words = if minutes == 0 {
            format!("{hours} h")
        } else {
            format!("{hours} h {minutes} min")
        };
        (words, 60 - seconds % 60)
    }
}

pub(super) fn task_kind(task: &Task) -> &'static str {
    match task.kind {
        TaskKind::Subagent => "Subagent",
        TaskKind::Command(_) => "Command",
    }
}

/// The name that the agent gave a subagent, or else what the task is for.
pub(super) fn task_title(task: &Task) -> String {
    let name = task.name.as_ref().map(|name| one_line(name, 80));
    name.filter(|name| !name.is_empty())
        .unwrap_or_else(|| task_name(task))
}

/// What the task is for, where its title does not say it already.
pub(super) fn task_purpose(task: &Task) -> Option<String> {
    let purpose = one_line(&task.description, 200);
    (!purpose.is_empty() && purpose != task_title(task)).then_some(purpose)
}

pub(super) fn task_name(task: &Task) -> String {
    let name = one_line(&task.description, 200);
    match &task.kind {
        TaskKind::Command(command) if name.is_empty() => one_line(command, 200),
        _ if name.is_empty() => task_kind(task).to_owned(),
        _ => name,
    }
}

pub(super) fn task_state(state: TaskState) -> &'static str {
    match state {
        TaskState::Running => "running",
        TaskState::Done => "done",
        TaskState::Failed => "failed",
        TaskState::Stopped => "stopped",
        TaskState::Lost => "connection lost",
    }
}

pub(super) fn option_name(kind: OptionKind) -> &'static str {
    match kind {
        OptionKind::Model => "Model",
        OptionKind::Effort => "Effort",
        OptionKind::Mode => "Mode",
        OptionKind::Permission => "Permissions",
    }
}

/// What went wrong, and whether it helps to try again or to use the terminal.
pub(super) struct Trouble {
    pub(super) title: String,
    pub(super) text: String,
    /// The agent's own words.
    pub(super) detail: Option<String>,
    pub(super) again: Option<&'static str>,
    pub(super) terminal: bool,
}

pub(super) fn trouble(agent: &str, error: &ChatError) -> Trouble {
    let (title, text, again, terminal) = match error.reason() {
        Reason::TooOld { needed, installed } => (
            format!("{agent} is too old for the chat"),
            format!(
                "Version {} is installed. The chat needs {needed} or later.",
                one_line(installed, 40)
            ),
            Some("Try again"),
            true,
        ),
        Reason::SignedOut => (
            format!("Sign in to {agent} first"),
            "Its own sign-in opens in the terminal.".to_owned(),
            Some("Try again"),
            true,
        ),
        Reason::InUse => (
            "The conversation is open elsewhere".to_owned(),
            "Close it there, then try again.".to_owned(),
            Some("Try again"),
            true,
        ),
        Reason::NotFound => (
            "The conversation was not found".to_owned(),
            format!("{agent} no longer has it."),
            Some("Try again"),
            true,
        ),
        Reason::NotStarted => (
            format!("{agent} did not start"),
            String::new(),
            Some("Try again"),
            true,
        ),
        Reason::Protocol => (
            format!("{agent} answered in a way the chat does not understand"),
            String::new(),
            Some("Reconnect"),
            true,
        ),
        Reason::Ended | Reason::Refused | Reason::Withdrawn | Reason::NotAMessage => (
            format!("{agent} stopped unexpectedly"),
            "The conversation is saved.".to_owned(),
            Some("Reconnect"),
            false,
        ),
    };
    Trouble {
        title,
        text,
        detail: error.detail().map(|detail| readable(detail)),
        again,
        terminal,
    }
}

/// How large a file is.
pub(super) fn size(bytes: u64) -> String {
    const KB: u64 = 1024;
    if bytes < KB {
        return format!("{bytes} B");
    }
    match bytes {
        // More than this would read as 1024 KB.
        ..=1_048_063 => format!("{} KB", (bytes + KB / 2) / KB),
        _ => theme::format_bytes(bytes),
    }
}

/// What a file for the browser is.
pub(super) fn page(kind: PageKind) -> &'static str {
    match kind {
        PageKind::Page => "Page",
        PageKind::Video => "Video",
        PageKind::Sound => "Sound",
        PageKind::Pdf => "PDF",
    }
}

/// A number of tokens, as short as it can be told.
pub(super) fn tokens(count: u64) -> String {
    let short = |count: f64, unit: &str| {
        let rounded = if count < 10.0 {
            format!("{count:.1}")
        } else {
            format!("{count:.0}")
        };
        format!("{}{unit}", rounded.trim_end_matches(".0"))
    };
    match count {
        0..1_000 => count.to_string(),
        1_000..999_500 => short(count as f64 / 1e3, "K"),
        _ => short(count as f64 / 1e6, "M"),
    }
}

/// What was paid, from millionths of a dollar.
pub(super) fn cost(millionths: u64) -> String {
    let dollars = millionths as f64 / 1e6;
    match millionths {
        0..100 => "less than $0.0001".to_owned(),
        100..10_000 => format!("${dollars:.4}"),
        _ => format!("${dollars:.2}"),
    }
}

#[cfg(test)]
#[test]
fn small_costs_keep_their_digits() {
    let told = [1, 99, 100, 4_200, 10_000, 1_250_000, 429_770_000].map(cost);
    let least = "less than $0.0001";
    let more = ["$0.0001", "$0.0042", "$0.01", "$1.25", "$429.77"];
    assert_eq!(told[..2], [least, least]);
    assert_eq!(told[2..], more);
}

/// One line for something that the agent did not take.
pub(super) fn refusal(error: &ChatError) -> String {
    match error.detail() {
        Some(detail) if !detail.trim().is_empty() => one_line(detail, 240),
        _ => {
            let words = error.to_string();
            let mut characters = words.chars();
            characters.next().map_or_else(String::new, |first| {
                first.to_uppercase().collect::<String>() + characters.as_str() + "."
            })
        }
    }
}

pub(super) fn incomplete(why: Incomplete) -> &'static str {
    match why {
        Incomplete::Missing => "What is asked for did not arrive, so it cannot be allowed here.",
        Incomplete::Cut => "Part of what is asked for is missing, so it cannot be allowed here.",
        Incomplete::TooLarge => {
            "What is asked for is too large to show completely, so it cannot be allowed here."
        }
    }
}

/// The question that a permission asks.
pub(super) fn permission(asked: &Permission) -> &'static str {
    match asked.subjects.as_slice() {
        [Subject::Command { .. }] => "Run this command?",
        [Subject::Changes(changes)] if changes.len() == 1 => match changes[0].kind {
            FileChangeKind::Added => "Create this file?",
            FileChangeKind::Deleted => "Delete this file?",
            FileChangeKind::Moved { .. } => "Move this file?",
            FileChangeKind::Modified => "Edit this file?",
        },
        [Subject::Changes(_)] => "Edit these files?",
        [Subject::Files {
            access: Access::Read,
            ..
        }] => "Allow reading?",
        [Subject::Files {
            access: Access::Write,
            ..
        }] => "Allow writing?",
        [Subject::Address(_)] => "Open this address?",
        [Subject::Tool { .. }] => "Use this tool?",
        _ => "Allow this?",
    }
}

/// The words of a choice: what its button says, and what it covers, for how
/// long and where that is kept.
pub(super) fn choice(choice: &Choice, plan: bool) -> (String, Vec<String>) {
    let mut details = Vec::new();
    let mode = choice.covers.iter().find_map(|cover| match cover {
        Cover::Mode { name, .. } => Some(reveal(name).text),
        _ => None,
    });
    let label = match (choice.effect, choice.lasts) {
        (Effect::Allow, _) if plan => match &mode {
            Some(mode) => format!("Approve, and change to {mode}"),
            None => "Approve and start".to_owned(),
        },
        (Effect::Allow, Lasts::Once) => "Allow once".to_owned(),
        (Effect::Allow, Lasts::Conversation) => "Allow in this conversation".to_owned(),
        (Effect::Allow, Lasts::Always) => "Always allow".to_owned(),
        (Effect::Refuse, _) if plan => "Keep planning".to_owned(),
        (Effect::Refuse, Lasts::Once) => "Refuse".to_owned(),
        (Effect::Refuse, Lasts::Conversation) => "Refuse in this conversation".to_owned(),
        (Effect::Refuse, Lasts::Always) => "Always refuse".to_owned(),
        (Effect::RefuseAndStop, _) => "Refuse and stop the answer".to_owned(),
    };
    for cover in &choice.covers {
        details.push(match cover {
            Cover::Rule(rule) => format!("Everything that matches {}", reveal(rule).text),
            Cover::Folder(folder) => {
                format!("Everything in {}", reveal(&folder.to_string_lossy()).text)
            }
            Cover::Host(host) => format!("Everything from {}", reveal(host).text),
            Cover::Mode {
                name,
                skips_approvals: true,
            } => format!(
                "Changes to {}: commands run without asking",
                reveal(name).text
            ),
            Cover::Mode { .. } if plan => continue,
            Cover::Mode { name, .. } => format!("Changes to {}", reveal(name).text),
        });
    }
    if choice.covers.is_empty() && choice.lasts != Lasts::Once {
        details.push("The agent did not say what else this covers".to_owned());
    }
    if let Some(stored) = &choice.stored {
        details.push(format!("Kept in {}", reveal(stored).text));
    } else if choice.lasts == Lasts::Always {
        details.push("Kept until you remove it".to_owned());
    }
    if let Some(words) = &choice.label {
        details.push(format!("The agent calls it \"{}\"", reveal(words).text));
    }
    (label, details)
}

#[cfg(test)]
mod tests {
    use super::*;
    use made_chat::Text;

    #[test]
    fn a_call_says_what_is_done_and_to_what() {
        let folder = Path::new("/work");
        let command = Tool::new(ToolUse::Command {
            command: "cargo test".into(),
            directory: None,
        });
        let words = tool(&command, ItemState::Running, folder);
        assert_eq!(
            (words.verb, words.object.as_str()),
            ("Running", "cargo test")
        );
        let mut failed = command.clone();
        failed.exit_code = Some(2);
        let words = tool(&failed, ItemState::Failed, folder);
        assert_eq!((words.verb, words.end.as_str()), ("Ran", "exit code 2"));
        let words = tool(&command, ItemState::Refused, folder);
        assert_eq!((words.verb, words.end.as_str()), ("Run", "refused"));
        let read = Tool::new(ToolUse::Read("/work/src/main.rs".into()));
        assert_eq!(tool(&read, ItemState::Done, folder).object, "src/main.rs");
    }

    #[test]
    fn a_task_is_called_by_its_name_once() {
        let mut task = Task::new("t", TaskKind::Subagent, "Check the fix");
        // Without a name, what it does names it.
        assert_eq!(task_title(&task), "Check the fix");
        assert_eq!(task_purpose(&task), None);
        task.name = Some("Check the fix".into());
        assert_eq!(task_title(&task), "Check the fix");
        assert_eq!(task_purpose(&task), None);
        task.name = Some("reviewer".into());
        assert_eq!(task_title(&task), "reviewer");
        assert_eq!(task_purpose(&task).as_deref(), Some("Check the fix"));
    }

    #[test]
    fn a_lasting_choice_says_for_how_long_what_and_where() {
        let mut lasting = Choice::new("x", Effect::Allow, Lasts::Always);
        lasting.covers = vec![Cover::Rule("npm run test:*".into())];
        lasting.stored = Some(Text::from("your user settings"));
        let (label, details) = choice(&lasting, false);
        assert_eq!(label, "Always allow");
        assert_eq!(
            details,
            [
                "Everything that matches npm run test:*",
                "Kept in your user settings"
            ]
        );
    }

    #[test]
    fn time_reads_in_the_largest_unit_that_moves() {
        assert_eq!(elapsed(8), ("8 s".into(), 1));
        assert_eq!(elapsed(185), ("3 min".into(), 55));
        assert_eq!(elapsed(7500), ("2 h 5 min".into(), 60));
    }
}
