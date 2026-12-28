//! Limits on what is kept of one message and one output.

mod common;

use std::io::BufReader;

use common::*;
use made_chat::wire::{Message, MessageReader, MAX_MESSAGE};
use made_chat::*;

#[test]
fn a_long_output_loses_its_middle_and_says_how_much() {
    let mut output = Output::default();
    let mut sent = 0;
    let mut number = 0;
    while sent < 3 * MAX_OUTPUT {
        let line = format!("línea {number}\n");
        output.push(&line);
        sent += line.len();
        number += 1;
        assert!(output.len() <= MAX_OUTPUT);
        assert_eq!(output.len() + output.dropped(), sent);
    }
    assert!(output.head().starts_with("línea 0\n"));
    assert!(output.tail().ends_with(&format!("línea {}\n", number - 1)));
    assert!(output.len() > MAX_OUTPUT - 8);
}

#[test]
fn one_huge_piece_is_cut_like_many_small_ones() {
    let huge = format!("begin{}end", "é".repeat(MAX_OUTPUT));
    let output = Output::from(huge.as_str());
    assert!(output.len() <= MAX_OUTPUT);
    assert_eq!(output.len() + output.dropped(), huge.len());
    assert!(output.head().starts_with("begin"));
    assert!(output.tail().ends_with("end"));

    let small = Output::from("all of it");
    assert_eq!(
        (small.head(), small.tail(), small.dropped()),
        ("all of it", "", 0)
    );
}

#[test]
fn output_that_loses_its_middle_counts_as_replaced() {
    let mut chat = Conversation::new();
    chat.apply(Event::Item(command("t", ItemState::Running)));
    let full = "x".repeat(MAX_OUTPUT);
    let change = chat.apply(append("t", &full));
    assert_eq!(change.items[0].what, What::Appended { from: 0 });
    let change = chat.apply(append("t", "more"));
    assert_eq!(change.items[0].what, What::Replaced);
}

fn read_all(input: &[u8]) -> Vec<Message> {
    let mut reader = MessageReader::new(BufReader::new(input));
    let mut messages = Vec::new();
    while let Some(message) = reader.read().expect("read") {
        messages.push(message);
    }
    messages
}

#[test]
fn messages_come_one_per_line_without_the_unfinished_last() {
    assert_eq!(
        read_all(b"{\"a\":1}\n\n{\"b\":2}\n{\"c\""),
        [
            Message::Whole(b"{\"a\":1}".to_vec()),
            Message::Whole(b"{\"b\":2}".to_vec()),
        ]
    );
}

#[test]
fn a_message_over_the_limit_keeps_its_ends_and_the_next_one_arrives() {
    let mut input = b"{\"method\":\"ask\",".to_vec();
    input.resize(MAX_MESSAGE, b'x');
    input.extend_from_slice(b"\n");
    let within = read_all(&input);
    assert!(matches!(&within[..], [Message::Whole(bytes)] if bytes.len() == MAX_MESSAGE));

    input.pop();
    input.extend_from_slice(b"\"id\":\"1\"}\nnext\n");
    let messages = read_all(&input);
    let [Message::TooLong { start, end }, Message::Whole(next)] = &messages[..] else {
        panic!("expected a long message and one more");
    };
    assert!(start.starts_with(b"{\"method\":\"ask\","));
    assert!(end.ends_with(b"\"id\":\"1\"}"));
    assert!(start.len() + end.len() <= 8 * 1024);
    assert_eq!(next, b"next");
}

fn with_image(id: &str, size: usize) -> Item {
    let mut message = UserMessage::default();
    message.images.push(Image {
        source: ImageSource::Data {
            media_type: "image/png".into(),
            bytes: vec![0; size].into(),
        },
        name: None,
    });
    Item::new(id, ItemKind::User(message), ItemState::Done)
}

#[test]
fn the_oldest_images_of_a_conversation_leave_when_there_are_too_many() {
    let part = MAX_IMAGES / 4;
    let mut chat = Conversation::new();
    let has = |chat: &Conversation, id: &str| match &chat.item(&id.into()).unwrap().kind {
        ItemKind::User(message) => match &message.images[0].source {
            ImageSource::Data { bytes, .. } => {
                assert_eq!(bytes.len(), part);
                true
            }
            source => {
                assert_eq!(*source, ImageSource::Missing);
                false
            }
        },
        _ => unreachable!(),
    };
    chat.apply(Event::History {
        parent: None,
        items: ["a", "b", "c"].map(|id| with_image(id, part)).into(),
        more: true,
    });
    let before = chat.item(&"a".into()).unwrap().revision();
    chat.apply(Event::Item(with_image("d", part)));
    assert!(has(&chat, "a"));
    // The same again adds nothing.
    chat.apply(Event::Item(with_image("d", part)));
    assert!(has(&chat, "a"));
    let change = chat.apply(Event::Item(with_image("e", part)));
    let changed: Vec<&str> = change.items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(changed, ["e", "a"]);
    assert!(!has(&chat, "a") && has(&chat, "b"));
    assert_ne!(chat.item(&"a".into()).unwrap().revision(), before);
    // Older ones do not take the place of newer ones.
    chat.apply(Event::Older {
        parent: None,
        items: ["x", "y"].map(|id| with_image(id, part)).into(),
        more: false,
    });
    assert!(!has(&chat, "x") && !has(&chat, "y") && has(&chat, "b") && has(&chat, "e"));
    // Those that left with their list count no more.
    chat.apply(Event::History {
        parent: None,
        items: ["1", "2", "3", "4"].map(|id| with_image(id, part)).into(),
        more: false,
    });
    assert!(["1", "2", "3", "4"].iter().all(|id| has(&chat, id)));
}
