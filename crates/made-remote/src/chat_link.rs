//! The private channel between the chat of an SSH tab ([`crate::chat_panel`])
//! and the connection to its agent on the server ([`crate::chat_host`]).
//!
//! It is a [`Link`] like the one of the browsers, carried by
//! [`crate::protocol::Operation::ChatLink`]. What the agent says and what the
//! user does is numbered, so that both go on after a lost connection where
//! they stopped: each side keeps what the other one has not confirmed.

use std::sync::Arc;

use made_chat::{
    Action, BranchOf, ConversationId, Event, Found, Image, ImageSource, OptionKind, Text, ValueId,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::browser_link::{Link, PART};
use crate::folder_trust::Coverage;
use crate::protocol::{Chunk, Operation, RemotePath};

/// The form of these messages, in [`crate::protocol::Capabilities::chat`]. It
/// changes with every change to what they hold, `made-chat`'s events and
/// actions included: the chat opens only where both sides have the same.
pub const VERSION: u32 = 4;
/// Most files of one [`Question::Looks`].
pub const MAX_LOOKS: usize = 128;
/// Bytes of one [`Question::Piece`].
pub const PIECE: usize = 1024 * 1024;

/// Most bytes of one event or action, images included.
const MAX_CONTENT: usize = 256 * 1024 * 1024;

/// One end of the channel, for whoever carries its pieces in the connection of
/// the tab. What makes no sense ends the channel and leaves the tab, and then
/// the desktop begins another one, with the next number: the pieces of the
/// earlier one that are still on the way are not for it.
pub(crate) struct Carried<In, Out> {
    pub(crate) number: u32,
    link: Link<In, Out>,
    /// The other side knows that it ended.
    end_known: bool,
}

impl<In: DeserializeOwned, Out: Serialize> Carried<In, Out> {
    pub(crate) fn new(number: u32, link: Link<In, Out>) -> Self {
        Self {
            number,
            link,
            end_known: false,
        }
    }

    /// The next piece, if one may go now.
    pub(crate) fn next_piece(&mut self) -> Option<Operation> {
        let ends = self.link.is_closed() && !self.end_known;
        let (credit, data) = if ends {
            self.end_known = true;
            (0, Chunk::new(Vec::new()).ok()?)
        } else {
            self.link.next_piece()?
        };
        Some(Operation::ChatLink {
            channel: self.number,
            credit,
            data,
        })
    }

    pub(crate) fn accept(&mut self, channel: u32, credit: u32, data: &[u8]) {
        if channel != self.number {
            return;
        }
        if credit == 0 && data.is_empty() {
            self.end_known = true;
            self.link.close();
        } else {
            // Nonsense in it ends the channel, not the tab.
            let _ = self.link.accept(credit, data);
        }
    }

    pub(crate) fn close(&self) {
        self.link.close();
    }
}

/// What the desktop tells the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToHost {
    /// The first message: the connection that the chat shows, 0 for none, and
    /// the last event of it that arrived.
    Hello {
        generation: u64,
        seen: u64,
    },
    /// The first message of a Made that goes on with what another one opened:
    /// tell it all of the connection there is.
    TakeOver,
    /// Open a conversation. A later generation takes the place of an earlier
    /// one. The content is a [`Spec`].
    Open {
        generation: u64,
        content: Content,
    },
    /// The content is an [`Action`].
    Action {
        generation: u64,
        number: u64,
        content: Content,
    },
    /// Everything up to this event arrived.
    Seen {
        generation: u64,
        number: u64,
    },
    /// End the connection and its processes, by force after so many
    /// milliseconds.
    Close {
        generation: u64,
        limit: u64,
    },
    Ask {
        id: u64,
        question: Question,
    },
    /// Raw bytes of the content of the next message that has one.
    Part,
}

/// What the server tells the desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToPanel {
    /// The answer to a `Hello`: the connection that the server has, 0 for
    /// none, and the last action of it that it took. The events that the
    /// desktop did not see follow.
    Hello {
        generation: u64,
        taken: u64,
    },
    /// The answer to a `TakeOver`: as `Hello`, for a connection that goes on.
    /// The events after `seen` bring the whole conversation. Where there is
    /// none, the answer is a `Hello` without one.
    TakenOver {
        generation: u64,
        taken: u64,
        seen: u64,
    },
    /// The agent was started, or reached. Whether it goes on working after the
    /// connection is closed, which some agents know only later: it is told
    /// again when that changes and on each new channel.
    Opened {
        generation: u64,
        outlives: bool,
    },
    /// The content is an [`Event`].
    Event {
        generation: u64,
        number: u64,
        /// The number of the one before it. It is lower by more than one after
        /// events that are not kept any more.
        after: u64,
        content: Content,
    },
    /// The actions up to this one are with the agent, or were refused with an
    /// event.
    Taken {
        generation: u64,
        number: u64,
    },
    /// More happened while the desktop was away than is kept, and a part of the
    /// conversation is missing. The agent goes on, so the conversation is
    /// opened again only when it is at rest.
    Behind {
        generation: u64,
    },
    /// The connection and its processes have ended.
    Closed {
        generation: u64,
    },
    Answer {
        id: u64,
        answer: Answer,
    },
    /// See [`ToHost::Part`].
    Part,
}

/// How the bytes of a content are divided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Content {
    text: usize,
    images: Vec<usize>,
}

impl Content {
    pub(crate) fn size(&self) -> usize {
        let images = self.images.iter();
        images.fold(self.text, |sum, size| sum.saturating_add(*size))
    }
}

/// What a connection starts from. Which program that is, its variables and its
/// arguments are the server's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    pub folder: RemotePath,
    pub conversation: Option<ConversationId>,
    pub branch: Option<BranchOf>,
    pub options: Vec<(OptionKind, ValueId)>,
    /// Only read along while the program in the terminal works, for an agent
    /// where that is possible.
    pub watch: bool,
}

/// What the desktop has to know about the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Question {
    /// What there is to know before a conversation opens in a folder.
    Place {
        folder: RemotePath,
        conversation: Option<ConversationId>,
    },
    /// The files below a folder that answer what was typed after an `@`.
    Files { folder: RemotePath, query: Text },
    /// What became of files that the conversation names. Only what is below
    /// `root` or an explicitly allowed read-only folder `grant` is looked at,
    /// at most [`MAX_LOOKS`] of them.
    Looks {
        root: RemotePath,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<RemotePath>,
        paths: Vec<RemotePath>,
    },
    /// Up to [`PIECE`] bytes from `offset` of a file below `root` or an
    /// explicitly allowed read-only folder `grant`, for an image that the
    /// conversation shows.
    Piece {
        root: RemotePath,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<RemotePath>,
        path: RemotePath,
        offset: u64,
    },
    /// What names files or has images in the conversation that the terminal
    /// shows: up to [`PIECE`] bytes from `offset` of it. It is read again for
    /// the first of them, and starts nothing.
    Found {
        folder: RemotePath,
        conversation: ConversationId,
        offset: u64,
    },
    /// Not a question alone: change the program in the tab's terminal. It is
    /// answered when that is done, and is done once however often it is asked.
    Change(ChildChange),
}

/// What becomes of the program in the terminal. Which one that is and how its
/// options are called is the server's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChildChange {
    /// It ends, and the terminal stays without one.
    End {
        folder: RemotePath,
        /// The one it shows, for the permission mode that the agent records.
        conversation: Option<ConversationId>,
    },
    /// The tab's program starts in the place of nothing, or of one that ended.
    Start {
        folder: RemotePath,
        conversation: Option<ConversationId>,
        options: Vec<(OptionKind, ValueId)>,
        /// What it is told first.
        prompt: Option<Text>,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Place(Place),
    Files(Vec<String>),
    /// In the order in which they were asked for.
    Looks(Vec<FileSeen>),
    /// `None` for what cannot be read.
    Piece(Option<Piece>),
    Found(Option<FoundPiece>),
    /// The permission mode in which the program ended, where its agent records
    /// that. An error when it did not start.
    Changed(Result<Option<ValueId>, ()>),
}

/// Neither the paths nor what they answer.
impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Place(_) => f.write_str("Place"),
            Self::Files(files) => write!(f, "Files(<{}>)", files.len()),
            Self::Looks(files) => write!(f, "Looks(<{}>)", files.len()),
            Self::Found(piece) => write!(f, "Found({})", piece.is_some()),
            Self::Piece(piece) => write!(f, "Piece({})", piece.is_some()),
            Self::Changed(changed) => write!(f, "Changed({})", changed.is_ok()),
        }
    }
}

/// A part of a file.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    /// Of the whole file.
    pub size: u64,
    /// It goes after the message, as it is.
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

/// A part of what was found in a conversation.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundPiece {
    /// Of all of it: a [`Found`].
    pub content: Content,
    /// It goes after the message, as it is.
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

impl Answer {
    /// The bytes that go after the message.
    pub(crate) fn bytes(&mut self) -> Option<&mut Vec<u8>> {
        match self {
            Self::Piece(Some(piece)) => Some(&mut piece.bytes),
            Self::Found(Some(piece)) => Some(&mut piece.bytes),
            _ => None,
        }
    }
}

/// What the server tells of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileSeen {
    Here {
        /// Where it is once links are followed.
        path: RemotePath,
        size: u64,
        /// When it was written, in milliseconds since 1970.
        modified: Option<u64>,
    },
    Gone,
    /// Outside of the root, or no regular file.
    Refused,
}

/// A folder on the server, and a conversation in it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// What the user has to trust. `None` when the folder cannot be resolved.
    pub coverage: Option<Coverage>,
    /// The folder is gone. A conversation of it opens in the user's home.
    pub gone: Option<RemotePath>,
    /// The agent's file of the conversation exists.
    pub stored: bool,
    /// Nothing of the conversation was stored, for sure.
    pub nothing: bool,
}

/// An event or an action on its way.
pub(crate) struct Packed {
    text: Vec<u8>,
    images: Vec<Arc<[u8]>>,
}

/// What can hold images, whose bytes travel as they are.
pub(crate) trait Travels: Serialize + DeserializeOwned {
    fn images(&mut self) -> Vec<&mut Image>;
}

impl Travels for Event {
    fn images(&mut self) -> Vec<&mut Image> {
        self.images_mut()
    }
}

impl Travels for Found {
    fn images(&mut self) -> Vec<&mut Image> {
        self.images_mut()
    }
}

impl Travels for Action {
    fn images(&mut self) -> Vec<&mut Image> {
        self.images_mut()
    }
}

impl Travels for Spec {
    fn images(&mut self) -> Vec<&mut Image> {
        Vec::new()
    }
}

fn data(images: Vec<&mut Image>) -> impl Iterator<Item = &mut Arc<[u8]>> {
    images
        .into_iter()
        .filter_map(|image| match &mut image.source {
            ImageSource::Data { bytes, .. } => Some(bytes),
            _ => None,
        })
}

impl Packed {
    pub(crate) fn new<T: Travels>(mut value: T) -> Self {
        let nothing: Arc<[u8]> = Arc::default();
        let images = data(value.images())
            .map(|bytes| std::mem::replace(bytes, Arc::clone(&nothing)))
            .collect();
        Self {
            // Everything that travels has a form as text.
            text: serde_json::to_vec(&value).unwrap_or_default(),
            images,
        }
    }

    fn content(&self) -> Content {
        Content {
            text: self.text.len(),
            images: self.images.iter().map(|image| image.len()).collect(),
        }
    }

    /// All of it in one piece.
    pub(crate) fn joined(mut self) -> (Content, Vec<u8>) {
        let content = self.content();
        for image in &self.images {
            self.text.extend_from_slice(image);
        }
        (content, self.text)
    }

    pub(crate) fn image_size(&self) -> usize {
        self.images.iter().map(|image| image.len()).sum()
    }

    /// The same without the bytes of its images, which are then missing.
    pub(crate) fn without_images<T: Travels>(&self) -> Option<Self> {
        let mut value: T = serde_json::from_slice(&self.text).ok()?;
        for image in value.images() {
            if matches!(image.source, ImageSource::Data { .. }) {
                image.source = ImageSource::Missing;
            }
        }
        Some(Self::new(value))
    }

    pub(crate) fn size(&self) -> usize {
        self.text.len() + self.images.iter().map(|image| image.len()).sum::<usize>()
    }

    /// Send it with the message that `message` makes, in parts, and wait while
    /// much is on its way already. False once the channel is closed.
    pub(crate) fn send<In, Out>(
        &self,
        link: &Link<In, Out>,
        part: &Out,
        message: impl FnOnce(Content) -> Out,
    ) -> bool
    where
        In: DeserializeOwned,
        Out: Serialize,
    {
        let content = self.content();
        let pieces = std::iter::once(&self.text[..]).chain(self.images.iter().map(|it| &it[..]));
        // A small one goes with its message.
        if self.size() <= PART {
            let pieces: Vec<&[u8]> = pieces.collect();
            return link.send_data(&message(content), &pieces);
        }
        let sent = pieces
            .flat_map(|piece| piece.chunks(PART))
            .all(|piece| link.send_data(part, &[piece]));
        sent && link.send_data(&message(content), &[])
    }
}

/// The parts of a content that arrived before their message.
#[derive(Default)]
pub(crate) struct Arriving(Vec<u8>);

impl Arriving {
    /// False when it is more than anything can be.
    pub(crate) fn add(&mut self, part: &[u8]) -> bool {
        self.0.extend_from_slice(part);
        self.0.len() <= MAX_CONTENT
    }

    /// The message of the parts came, with the rest of them. `None` for what
    /// is not what it says.
    pub(crate) fn finish<T: Travels>(&mut self, content: &Content, rest: &[u8]) -> Option<T> {
        if !self.add(rest) {
            return None;
        }
        let bytes = std::mem::take(&mut self.0);
        let (text, mut images) = bytes.split_at_checked(content.text)?;
        let mut value: T = serde_json::from_slice(text).ok()?;
        let mut lengths = content.images.iter();
        for bytes in data(value.images()) {
            let (image, more) = images.split_at_checked(*lengths.next()?)?;
            *bytes = image.into();
            images = more;
        }
        (lengths.next().is_none() && images.is_empty()).then_some(value)
    }
}

pub type PanelLink = Link<ToPanel, ToHost>;
pub type HostLink = Link<ToHost, ToPanel>;

#[cfg(test)]
mod tests {
    use super::*;
    use made_chat::{Item, ItemKind, ItemState, UserMessage};

    fn picture(byte: u8, size: usize) -> Image {
        Image {
            source: ImageSource::Data {
                media_type: "image/png".into(),
                bytes: vec![byte; size].into(),
            },
            name: None,
        }
    }

    #[test]
    fn a_long_history_with_images_arrives_whole() {
        let items: Vec<Item> = (0..40)
            .map(|index| {
                let message = UserMessage {
                    text: "x".repeat(400_000).into(),
                    images: vec![
                        picture(index, 100_000),
                        picture(0, 0),
                        Image {
                            source: ImageSource::Missing,
                            name: None,
                        },
                    ],
                    ..UserMessage::default()
                };
                Item::new(
                    format!("i{index}"),
                    ItemKind::User(message),
                    ItemState::Done,
                )
            })
            .collect();
        let packed = Packed::new(Event::History {
            parent: None,
            items: items.clone(),
            more: true,
        });
        // Twice what one message of the channel may have.
        assert!(packed.size() > 16 * 1024 * 1024);
        let (panel, host): (PanelLink, HostLink) = (Link::new(|| {}), Link::new(|| {}));
        crate::browser_link::carry(panel.clone(), host.clone());
        let sends = std::thread::spawn(move || {
            assert!(
                packed.send(&host, &ToPanel::Part, |content| ToPanel::Event {
                    generation: 1,
                    number: 1,
                    after: 0,
                    content
                })
            );
            host
        });
        let mut arriving = Arriving::default();
        let event: Event = loop {
            match panel.receive().unwrap() {
                (ToPanel::Part, data) => assert!(arriving.add(&data)),
                (ToPanel::Event { content, .. }, rest) => {
                    break arriving.finish(&content, &rest).unwrap()
                }
                other => panic!("{:?}", other.0),
            }
        };
        let Event::History {
            items: arrived,
            more: true,
            ..
        } = event
        else {
            panic!("another event");
        };
        assert_eq!(arrived.len(), items.len());
        assert!(arrived
            .iter()
            .zip(&items)
            .all(|(arrived, sent)| arrived.kind == sent.kind));
        drop(sends.join().unwrap());
    }

    #[test]
    fn a_content_that_is_not_what_it_says_is_refused() {
        let bad = |text, images: Vec<usize>, bytes: &[u8]| {
            Arriving::default()
                .finish::<Action>(&Content { text, images }, bytes)
                .is_none()
        };
        assert!(!bad(6, vec![], b"\"Stop\""));
        assert!(bad(9, vec![], b"\"Stop\""));
        assert!(bad(6, vec![1], b"\"Stop\"x"));
        assert!(bad(6, vec![], b"\"Stop\"x"));
        assert!(bad(6, vec![], b"\"Halt\""));
    }
}
