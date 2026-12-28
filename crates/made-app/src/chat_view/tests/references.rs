//! References to attached images in the text of the message (CV-05).

use super::*;

fn ready() -> Bench {
    let mut bench = Bench::with(vec![user("u", "Hello")]);
    bench.enter();
    bench
}

fn chord() -> Modifiers {
    Modifiers {
        command: true,
        mac_cmd: true,
        ..Modifiers::NONE
    }
}

fn attach(bench: &mut Bench, name: &str) {
    let mut image = picture(40, 30);
    image.name = Some(name.into());
    bench.view.attach_image(image);
    bench.frames(3);
}

fn draft(bench: &Bench) -> (String, Vec<String>) {
    let (text, images) = bench.view.draft();
    let names = images.iter().filter_map(|image| image.name.as_ref());
    (text, names.map(|name| name.to_string()).collect())
}

fn sent(bench: &Bench) -> made_chat::Prompt {
    let mut intents = bench.intents.iter().rev();
    intents
        .find_map(|intent| match intent {
            ChatIntent::Send(prompt) => Some(prompt.clone()),
            _ => None,
        })
        .expect("a message")
}

/// *Refer to pasted images*.
#[test]
fn the_number_of_a_reference_follows_what_is_attached() {
    let mut bench = ready();
    bench.write("Compare ");
    attach(&mut bench, "one.png");
    bench.write("with ");
    attach(&mut bench, "two.png");
    bench.write("please");
    let (text, _) = draft(&bench);
    assert_eq!(text, "Compare [Image #1] with [Image #2] please");
    bench.settle();
    assert!(bench.has("Image #1") && bench.has("Image #2"));

    bench.press("Remove image 1, one.png");
    let (text, images) = draft(&bench);
    assert_eq!(text, "Compare with [Image #1] please");
    assert_eq!(images, ["two.png"]);
    bench.frames(2);
    assert!(bench.has("Image #1") && !bench.has("Image #2"));
    assert!(bench.control("Remove image 1, two.png").is_some());

    bench.key(Key::Enter);
    let sent = sent(&bench);
    assert_eq!(sent.text.as_str(), "Compare with [Image #1] please");
    assert_eq!(sent.images.len(), 1);
    assert!(!bench.view.has_draft());
}

#[test]
fn a_reference_is_one_character_and_takes_its_image_with_it() {
    let mut bench = ready();
    attach(&mut bench, "one.png");
    bench.write("a");
    bench.key(Key::ArrowLeft);
    bench.key(Key::ArrowLeft);
    bench.key(Key::ArrowLeft);
    bench.write("b");
    assert_eq!(draft(&bench).0, "b[Image #1] a");
    bench.key(Key::Delete);
    assert_eq!(draft(&bench), ("b a".to_owned(), Vec::new()));
    assert!(bench.control("Remove image").is_none());

    // Undoing brings both back.
    bench.wait(2.0);
    bench.key_with(Key::Z, chord());
    bench.frames(2);
    let (text, images) = draft(&bench);
    assert!(text.contains("[Image #1]"), "{text}");
    assert_eq!(images, ["one.png"]);
    assert!(bench.control("Remove image 1").is_some());

    // So it does after its own control was used.
    bench.wait(2.0);
    bench.press("Remove image 1");
    assert!(draft(&bench).1.is_empty());
    bench.wait(2.0);
    bench.key_with(Key::Z, chord());
    bench.frames(2);
    assert_eq!(draft(&bench).1, ["one.png"]);
}

#[test]
fn words_that_look_like_a_reference_stay_words() {
    let mut bench = ready();
    bench.view.insert_text("see [Image #1] ");
    bench.frames(2);
    assert!(bench.control("Remove image").is_none());
    attach(&mut bench, "one.png");
    let (text, images) = draft(&bench);
    assert_eq!(text, "see [Image #1] [Image #1] ");
    assert_eq!(images.len(), 1);
    bench.press("Remove image 1");
    assert_eq!(draft(&bench).0, "see [Image #1] ");
}

#[test]
fn what_is_cut_has_words_for_others_and_its_image_here() {
    let mut bench = ready();
    attach(&mut bench, "one.png");
    bench.write("and ");
    attach(&mut bench, "two.png");
    bench.key_with(Key::A, chord());
    bench.key_with(Key::C, chord());
    let whole = "[Image #1] and [Image #2] ";
    assert_eq!(bench.copied.as_deref(), Some(whole));
    bench.key_with(Key::X, chord());
    assert_eq!(bench.copied.as_deref(), Some(whole));
    assert!(!bench.view.has_draft());
    bench.view.insert_text(whole);
    bench.frames(3);
    assert_eq!(draft(&bench).1, ["one.png", "two.png"]);
}

#[test]
fn pointing_at_one_shows_the_other() {
    let mut bench = ready();
    attach(&mut bench, "one.png");
    attach(&mut bench, "two.png");
    bench.settle();
    let chip = bench.at("Image #2").center();
    bench.frame(vec![egui::Event::PointerMoved(chip)]);
    bench.frames(2);
    let second = bench.view.composer.lit_number();
    assert_eq!(second, Some(2));
    let image = bench.control("Remove image 1").unwrap().rect.center() + egui::vec2(-20.0, 30.0);
    bench.frame(vec![egui::Event::PointerMoved(image)]);
    bench.frames(2);
    assert_eq!(bench.view.composer.lit_number(), Some(1));
}

#[test]
fn each_agent_has_its_own_words() {
    let mut bench = ready();
    bench.form = "Image ";
    attach(&mut bench, "one.png");
    assert_eq!(draft(&bench).0, "[Image 1] ");
}

#[test]
fn a_waiting_message_keeps_its_references() {
    let mut bench = ready();
    bench.say(Event::Activity(Activity::Working));
    attach(&mut bench, "one.png");
    bench.write("next");
    bench.key(Key::Enter);
    bench.frames(2);
    assert!(bench.has("[Image #1] next") && !bench.has("[1 image]"));
    // Taken back beside another draft, both have their own.
    attach(&mut bench, "two.png");
    bench.press("Edit");
    let (text, images) = draft(&bench);
    assert_eq!(text, "[Image #1] next\n[Image #2] ");
    assert_eq!(images, ["one.png", "two.png"]);
}
