//! What a connection knows of the agent's MCP servers and when it asks for
//! them again. All connections use it, also those of other protocols.
//!
//! A list that was asked for before a change may be older than the change, and
//! one that is told ends what the user waits for. So nothing is asked while
//! the agent changes a server, and a list from before is dropped.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::{ChatError, Event, Reason, Server, ServerId, ServerState, Servers, Text};

/// The most servers that are told.
const MOST: usize = 200;
/// The most characters of a name.
const NAME: usize = 200;
/// The most characters of what the agent says about a failure.
const ERROR: usize = 1000;

/// The least time between two questions that a sign of the agent leads to.
const SIGNS: Duration = Duration::from_secs(1);

/// Between the questions while a server connects. After the last one it is
/// asked for when something happens.
const PAUSES: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
];

#[derive(Default)]
pub(crate) struct Watch {
    /// The agent does not say when a server has connected.
    looks: bool,
    /// How often it was asked for a server that connects.
    looked: usize,
    told: Option<Servers>,
    /// When to ask next.
    next: Option<Instant>,
    asked: Option<Instant>,
    /// The agent has not answered.
    asking: bool,
    /// The answer to come is from before a change.
    stale: bool,
    /// Servers that the agent is changing.
    changing: Vec<ServerId>,
    /// Those that it has changed, until a list says how they are.
    changed: Vec<ServerId>,
    /// What the agent said about servers beside the list.
    reasons: HashMap<ServerId, Text>,
}

impl Watch {
    /// For an agent that does not say when a server has connected.
    pub(crate) fn looking() -> Self {
        Self {
            looks: true,
            ..Self::default()
        }
    }

    /// The list is wanted now.
    pub(crate) fn ask(&mut self) {
        self.next = Some(Instant::now());
        self.looked = 0;
    }

    /// The agent said that something about its servers changed. It may say so
    /// for each of them.
    pub(crate) fn sign(&mut self) {
        let now = Instant::now();
        let at = self.asked.map_or(now, |asked| now.max(asked + SIGNS));
        self.next = Some(self.next.map_or(at, |next| next.min(at)));
    }

    /// Why a server does not work, where a list leaves it out.
    pub(crate) fn reason(&mut self, server: ServerId, reason: Option<Text>) {
        match reason {
            Some(reason) if self.reasons.len() < MOST => {
                let reason = said(&reason, &server);
                self.reasons.insert(server, reason);
            }
            _ => drop(self.reasons.remove(&server)),
        }
    }

    /// Whether to ask the agent now. Its answer goes to [`Watch::listed`].
    pub(crate) fn due(&mut self) -> bool {
        let is_due = self.wait().is_some_and(|next| next <= Instant::now());
        if is_due {
            self.next = None;
            self.asked = Some(Instant::now());
            self.asking = true;
        }
        is_due
    }

    /// When [`Watch::due`] may be true next, if nothing happens until then.
    pub(crate) fn wait(&self) -> Option<Instant> {
        let is_free = !self.asking && self.changing.is_empty();
        self.next.filter(|_| is_free)
    }

    /// Whether the answer to come is from before a change.
    pub(crate) fn is_stale(&self) -> bool {
        self.stale
    }

    /// Whether the agent has told about its servers.
    pub(crate) fn is_told(&self) -> bool {
        self.told.is_some()
    }

    /// The agent was asked to change a server. It says what became of it with
    /// [`Watch::changed`].
    pub(crate) fn change(&mut self, server: ServerId) {
        self.stale |= self.asking;
        self.changing.push(server);
    }

    pub(crate) fn changed(
        &mut self,
        server: ServerId,
        answer: Result<(), ChatError>,
    ) -> Option<Event> {
        if let Some(at) = self.changing.iter().position(|known| *known == server) {
            self.changing.remove(at);
        }
        match answer {
            Ok(()) => {
                self.changed.push(server);
                self.ask();
                None
            }
            Err(error) => {
                self.changed.retain(|known| *known != server);
                Some(refused(server, &error))
            }
        }
    }

    /// The agent's answer; `None` when there is no list in it.
    pub(crate) fn listed(&mut self, servers: Option<Servers>) -> Vec<Event> {
        self.asking = false;
        if std::mem::take(&mut self.stale) {
            self.next = Some(Instant::now());
            return Vec::new();
        }
        let changed = std::mem::take(&mut self.changed);
        let Some(mut servers) = servers else {
            let error = Reason::Protocol.into();
            return changed
                .into_iter()
                .map(|server| refused(server, &error))
                .collect();
        };
        self.bound(&mut servers);
        let connects = |server: &Server| server.state == ServerState::Connecting;
        if self.looks && self.next.is_none() && servers.list.iter().any(connects) {
            self.next = PAUSES.get(self.looked).map(|pause| Instant::now() + *pause);
            self.looked += 1;
        }
        // The same list again would only take away why a change was refused.
        if changed.is_empty() && self.told.as_ref() == Some(&servers) {
            return Vec::new();
        }
        self.told = Some(servers.clone());
        servers.answers = changed;
        vec![Event::Servers(servers)]
    }

    /// The agent has ended and starts again: it answers nothing any more.
    pub(crate) fn restart(&mut self) -> Vec<Event> {
        self.next = None;
        self.asking = false;
        self.stale = false;
        let error = Reason::Ended.into();
        let waiting = self.changing.drain(..).chain(self.changed.drain(..));
        waiting.map(|server| refused(server, &error)).collect()
    }

    fn bound(&self, servers: &mut Servers) {
        let mut known = HashSet::new();
        let list = &mut servers.list;
        list.retain(|server| known.len() < MOST && known.insert(server.id.clone()));
        for server in list {
            server.name = cut(&server.name, NAME);
            if server.state == ServerState::Failed && server.error.is_none() {
                server.error = self.reasons.get(&server.id).cloned();
            }
            let error = server.error.take();
            let error = error.map(|error| said(&error, &server.id));
            server.error = error.filter(|error| !error.is_empty());
        }
    }
}

/// The answer to a change that did not happen.
pub(crate) fn refused(server: ServerId, error: &ChatError) -> Event {
    let reason = error.reason().clone();
    let words = error.detail().map(|words| said(words, &server));
    let error = match words.filter(|words| !words.is_empty()) {
        Some(words) => ChatError::with_detail(reason, words),
        None => reason.into(),
    };
    Event::ServerRefused { server, error }
}

/// The words of which a failure may be told. Any other could be a command, an
/// address or a key.
const PLAIN: &str = "a an and are auth authentication authorization authorize authorized be been \
    by cancelled cannot client close closed code config configuration connect connected connecting \
    connection could did disabled directory disconnected does due during enabled ended error exist exited \
    expired fail failed failure file for forbidden found from handshake handshaking has host http in initialization \
    initialize initializing internal invalid is it list lost mcp method network no not of on or \
    os out params process program protocol reached refused rejected request required reset response server servers \
    session signal sign start started starting startup status stopped such supported terminated \
    the time timed timeout to tools transport unable unauthorized unavailable unexpected unknown \
    unreachable unsupported was while with within";

/// What the agent says about a failure of `server`, or nothing when that may
/// hold more than plain words.
fn said(text: &Text, server: &ServerId) -> Text {
    let name: Vec<_> = server.as_str().split_whitespace().collect();
    let is_plain = |word: &str| {
        let word = word.trim_matches(|sign: char| ".,:;!?()'\"`".contains(sign));
        let is_number = word.len() <= 5 && word.bytes().all(|sign| sign.is_ascii_digit());
        let is_known = |known: &str| known.eq_ignore_ascii_case(word);
        is_number || name.contains(&word) || PLAIN.split_whitespace().any(is_known)
    };
    if text.split_whitespace().all(is_plain) {
        cut(&text.trim().into(), ERROR)
    } else {
        Text::default()
    }
}

fn cut(text: &Text, most: usize) -> Text {
    match text.char_indices().nth(most) {
        Some((end, _)) => text[..end].into(),
        None => text.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kept, Switch};

    fn list(servers: &[(&str, ServerState)]) -> Servers {
        let servers = servers.iter();
        let list = servers.map(|(name, state)| Server::new(*name, *state));
        let kept = Kept::Project;
        Servers::new(list.collect(), Some(Switch { kept }))
    }

    #[test]
    fn a_server_that_connects_is_asked_for_a_few_times() {
        let connecting = || Some(list(&[("a", ServerState::Connecting)]));
        let mut watch = Watch::looking();
        assert_eq!(watch.wait(), None, "nothing to wait for");
        watch.ask();
        assert!(watch.due() && !watch.due());
        assert_eq!(watch.listed(connecting()).len(), 1);
        let mut before = Duration::ZERO;
        for _ in PAUSES {
            let pause = watch.wait().unwrap() - Instant::now();
            assert!(pause > before);
            before = pause;
            // As if the time had passed.
            watch.next = Some(Instant::now());
            assert!(watch.due());
            assert!(watch.listed(connecting()).is_empty(), "the same");
        }
        assert_eq!(watch.wait(), None, "it stops");
        watch.ask();
        assert!(watch.due());
        watch.listed(connecting());
        assert!(watch.wait().is_some(), "and begins again when asked");

        let mut watch = Watch::default();
        watch.ask();
        assert!(watch.due());
        watch.listed(connecting());
        assert_eq!(watch.wait(), None, "the agent says it");
    }

    #[test]
    fn signs_lead_to_one_question_a_second() {
        let mut watch = Watch::default();
        watch.sign();
        assert!(watch.due(), "the first at once");
        watch.sign();
        assert_eq!(watch.wait(), None, "it has not answered");
        watch.listed(Some(list(&[])));
        watch.sign();
        assert!(!watch.due());
        let pause = watch.wait().unwrap() - Instant::now();
        assert!(pause > SIGNS / 2 && pause <= SIGNS);
    }

    #[test]
    fn a_list_from_before_a_change_is_not_told() {
        let on = || Some(list(&[("a", ServerState::Connected)]));
        let mut watch = Watch::default();
        watch.ask();
        assert!(watch.due());
        assert_eq!(watch.listed(on()).len(), 1);
        watch.ask();
        assert!(watch.due());
        watch.change("a".into());
        assert!(watch.listed(on()).is_empty());
        assert_eq!(watch.wait(), None, "it is still changing");
        assert!(watch.changed("a".into(), Ok(())).is_none());
        assert!(watch.due());
        // Also when it is as before, since somebody waits.
        assert_eq!(watch.listed(on()).len(), 1);
    }

    #[test]
    fn what_an_agent_sends_is_bounded() {
        let mut servers: Vec<_> = (0..300)
            .map(|number| Server::new(format!("s{number}"), ServerState::Failed))
            .collect();
        servers[0].name = "é".repeat(5000).into();
        servers[1].error = Some("no ".repeat(5000).into());
        servers[2].id = "s3".into();
        let mut watch = Watch::default();
        watch.reason("s4".into(), Some("Connection closed".into()));
        let events = watch.listed(Some(Servers::new(servers, None)));
        let [Event::Servers(Servers { list, .. })] = &events[..] else {
            panic!("{events:?}");
        };
        assert_eq!(list.len(), MOST);
        assert_eq!(list[0].name.chars().count(), NAME);
        let error = |at: usize| list[at].error.as_ref();
        assert_eq!(error(1).unwrap().chars().count(), ERROR);
        assert_eq!(list[3].id.as_str(), "s4", "each has its own name");
        assert_eq!(error(3).unwrap().as_str(), "Connection closed");
    }

    #[test]
    fn only_plain_words_about_a_failure_are_told() {
        let said = |text: &str| said(&text.into(), &"my-server2".into()).into_string();
        for plain in [
            "Connection closed",
            "Connection closed: MCP server process exited with code 1",
            "Server not found: my-server2",
            "server 'my-server2' not found in config",
            "HTTP 401 (Unauthorized)",
            "No such file or directory (os error 2)",
            "handshaking with MCP server failed: connection closed: initialize response",
        ] {
            assert_eq!(said(plain), plain);
        }
        for more in [
            "error sending request for url (https://mcp.example.test/sse?api_key=MARKER)",
            "connect to mcp.example.test failed",
            "spawn npx ENOENT",
            "command not found: npx",
            "npx: not found",
            "getaddrinfo ENOTFOUND intranet",
            "Invalid key MARKER",
            "No such file: /home/me/server",
            "Bad key sk-MARKER123",
            "TOKEN=MARKER is not valid",
        ] {
            assert_eq!(said(more), "", "{more}");
        }
    }
}
