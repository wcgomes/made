//! Fonts in the drawing process: each format gives its names and a sample, and
//! a hostile font ends its own process and nothing else. Hostile fonts are
//! built here, table by table.

mod bounded_child;
mod drawing_processes;
mod in_child;
mod raw_drawing;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use in_child::in_child;
use made_app::isolated_render::set_program;
use made_app::media_view::MediaView;
use made_explorer::media::{FontFormat, MediaKind, MediaLoader};
use raw_drawing::{draw, held};

/// The request for a font sample of `format` (0 to 3: ttf, otf, woff, woff2).
fn font_request(format: u8, font: &[u8]) -> Vec<u8> {
    let mut request = vec![3, format];
    request.extend(800_u32.to_le_bytes());
    request.extend(1.0_f32.to_le_bytes());
    request.extend(4096_u32.to_le_bytes());
    request.push(0); // Mode::SingleShot (protocol v3)
    request.extend((font.len() as u64).to_le_bytes());
    request.extend(font);
    request
}

// ── Building fonts ──────────────────────────────────────────────────────────

fn be16(values: &[i32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| (*value as u16).to_be_bytes())
        .collect()
}

fn be32(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

fn padded(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    bytes
}

fn name_table(records: usize, platform_text: &[u8], id: i32, language: i32) -> Vec<u8> {
    let storage = (6 + 12 * records) as i32;
    let mut table = be16(&[0, records as i32, storage]);
    for _ in 0..records {
        table.extend(be16(&[3, 1, language, id, platform_text.len() as i32, 0]));
    }
    table.extend(platform_text);
    table
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

/// An sfnt of `tables` and of those every font needs, for `glyphs` glyphs, in
/// which every character is glyph 1.
fn sfnt(version: u32, glyphs: usize, tables: Vec<(&[u8; 4], Vec<u8>)>) -> Vec<u8> {
    let mut all = tables;
    let mut head = be32(&[0x0001_0000, 0x0001_0000, 0, 0x5f0f_3cf5]);
    head.extend(be16(&[0, 1000]));
    head.extend([0; 16]);
    head.extend(be16(&[0, 0, 1000, 1000, 0, 8, 2, 1, 0]));
    let mut hhea = be32(&[0x0001_0000]);
    hhea.extend(be16(&[
        800, -200, 0, 600, 0, 0, 600, 1, 0, 0, 0, 0, 0, 0, 0,
    ]));
    hhea.extend(be16(&[glyphs as i32]));
    let mut maxp = be32(&[if version == 0x4f54_544f {
        0x5000
    } else {
        0x0001_0000
    }]);
    maxp.extend(be16(&[glyphs as i32]));
    if version != 0x4f54_544f {
        maxp.extend(be16(&[10, 2, 100, 10, 1, 0, 0, 0, 0, 0, 0, 10, 10]));
    }
    let mut cmap = be16(&[0, 1, 3, 1]);
    cmap.extend(be32(&[12]));
    cmap.extend(be16(&[6, 10 + 2 * 95, 0, 32, 95]));
    cmap.extend(be16(&[1; 95]));
    let mut post = be32(&[0x0003_0000, 0]);
    post.extend([0; 24]);
    all.extend([
        (b"head", head),
        (b"hhea", hhea),
        (b"maxp", maxp),
        (b"cmap", cmap),
        (b"post", post),
        (b"hmtx", be16(&[600, 0]).repeat(glyphs)),
    ]);
    if !all.iter().any(|(tag, _)| *tag == b"name") {
        all.push((b"name", name_table(1, &utf16("Hostile"), 1, 0x409)));
    }
    all.sort_by_key(|(tag, _)| **tag);
    let mut file = be32(&[version]);
    file.extend(be16(&[all.len() as i32, 128, 3, 16]));
    let mut offset = 12 + 16 * all.len();
    let mut body = Vec::new();
    for (tag, table) in all {
        file.extend(tag);
        file.extend(be32(&[0, offset as u32, table.len() as u32]));
        let table = padded(table);
        offset += table.len();
        body.extend(table);
    }
    file.extend(body);
    file
}

fn triangle() -> Vec<u8> {
    let mut glyph = be16(&[1, 0, 0, 500, 700, 2, 0]);
    glyph.extend([1, 1, 1]);
    glyph.extend(be16(&[0, 500, -250, 0, 0, 700]));
    padded(glyph)
}

/// A glyph of `count` components, each glyph `of`.
fn composite(of: usize, count: usize) -> Vec<u8> {
    let mut glyph = be16(&[-1, 0, 0, 100, 100]);
    for at in 0..count {
        let more = if at + 1 < count { 0x20 } else { 0 };
        glyph.extend(be16(&[0x2 | more, of as i32, 0]));
    }
    padded(glyph)
}

fn truetype(glyphs: &[Vec<u8>], extra: Vec<(&'static [u8; 4], Vec<u8>)>) -> Vec<u8> {
    let mut loca = vec![0];
    let mut glyf = Vec::new();
    for glyph in glyphs {
        glyf.extend(glyph);
        loca.push(glyf.len() as u32);
    }
    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"glyf", glyf), (b"loca", be32(&loca))];
    tables.extend(extra);
    sfnt(0x0001_0000, glyphs.len(), tables)
}

/// Composite glyphs whose work doubles, or more, per level.
fn composite_bomb(levels: usize) -> Vec<u8> {
    let mut glyphs = vec![triangle()];
    glyphs.extend((1..levels).map(|level| composite(level + 1, 2)));
    glyphs.push(triangle());
    truetype(&glyphs, Vec::new())
}

fn cff_index(items: &[Vec<u8>]) -> Vec<u8> {
    let mut index = be16(&[items.len() as i32]);
    if items.is_empty() {
        return index;
    }
    index.push(4);
    let mut offset = 1;
    index.extend(be32(&[offset]));
    for item in items {
        offset += item.len() as u32;
        index.extend(be32(&[offset]));
    }
    index.extend(items.concat());
    index
}

/// CFF outlines whose subroutines call the next one over and over.
fn cff_bomb() -> Vec<u8> {
    const CALL: u8 = 29;
    const RETURN: u8 = 11;
    const END: u8 = 14;
    // The index of a subroutine, as a number with the bias of a short index.
    let call = |at: u8| [32 + at, CALL];
    let mut subroutines: Vec<Vec<u8>> = (0..9)
        .map(|at| {
            let mut body = call(at + 1).repeat(400);
            body.push(RETURN);
            body
        })
        .collect();
    subroutines.push(vec![RETURN]);
    let mut start = call(0).to_vec();
    start.push(END);
    let charstrings = cff_index(&[vec![END], start]);
    let number = |value: u32| {
        let mut number = vec![29];
        number.extend(value.to_be_bytes());
        number
    };
    let names = cff_index(&[b"Hostile".to_vec()]);
    let strings = cff_index(&[]);
    let global = cff_index(&subroutines);
    let top = |offset: u32| {
        let mut top = number(offset);
        top.push(17);
        top.extend(number(0));
        top.extend(number(offset));
        top.push(18);
        cff_index(&[top])
    };
    let before = 4 + names.len() + top(0).len() + strings.len() + global.len();
    let mut cff = vec![1, 0, 4, 4];
    cff.extend(names);
    cff.extend(top(before as u32));
    cff.extend(strings);
    cff.extend(global);
    cff.extend(charstrings);
    sfnt(0x4f54_544f, 2, vec![(b"CFF ", cff)])
}

/// As many `name` records as there can be, all of one long name that shows
/// nothing.
fn names_bomb() -> Vec<u8> {
    let text = [0x20, 0x0b].repeat(32_000);
    let name = name_table(65_535, &text, 16, 0x407);
    truetype(&[triangle(), triangle()], vec![(b"name", name)])
}

/// A WOFF2 that says it is gigabytes.
fn woff2_bomb() -> Vec<u8> {
    let mut file = be32(&[0x774f_4632, 0x0001_0000, 0]);
    file.extend(be16(&[1, 0]));
    file.extend(be32(&[0xf000_0000, 64]));
    file.extend(be16(&[1, 0]));
    file.extend([0; 20]);
    // One table, whose length takes five bytes.
    file.push(0x3f);
    file.extend(b"DATA");
    file.extend([0x8f, 0xff, 0xff, 0xff, 0x7f]);
    file.extend([0x5b, 0xff, 0xff, 0xaf].repeat(16));
    let length = file.len() as u32;
    file[8..12].copy_from_slice(&length.to_be_bytes());
    file
}

/// Glyphs that are lines a hundred thousand points tall.
fn tall_font() -> Vec<u8> {
    let mut font = truetype(&[triangle(), triangle()], Vec::new());
    // The ascent in `hhea`, found by its version and first value.
    let at = font
        .windows(8)
        .position(|bytes| bytes == [0, 1, 0, 0, 3, 32, 255, 56])
        .unwrap();
    font[at + 4..at + 6].copy_from_slice(&32_767_i16.to_be_bytes());
    font
}

fn hostile() -> Vec<(&'static str, FontFormat, Vec<u8>)> {
    vec![
        ("composites", FontFormat::Ttf, composite_bomb(31)),
        ("subroutines", FontFormat::Otf, cff_bomb()),
        ("names", FontFormat::Ttf, names_bomb()),
        ("expanding", FontFormat::Woff2, woff2_bomb()),
    ]
}

const fn code(format: FontFormat) -> u8 {
    match format {
        FontFormat::Ttf => 0,
        FontFormat::Otf => 1,
        FontFormat::Woff => 2,
        FontFormat::Woff2 => 3,
    }
}

// ── Tests ───────────────────────────────────────────────────────────────────

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../made-explorer/tests/fixtures/media")
        .canonicalize()
        .unwrap()
}

#[test]
fn each_format_gives_a_picture() {
    for (name, format) in [
        ("sample.ttf", FontFormat::Ttf),
        ("sample.otf", FontFormat::Otf),
        ("sample.woff", FontFormat::Woff),
        ("sample.woff2", FontFormat::Woff2),
    ] {
        let font = std::fs::read(fixtures().join(name)).unwrap();
        let outcome = draw(font_request(code(format), &font));
        assert_eq!(outcome.status, Some(0), "{name}: {outcome:?}");
    }
    let outcome = draw(font_request(0, &tall_font()));
    assert_eq!(outcome.status, Some(0), "a huge line is cut: {outcome:?}");
    let outcome = draw(font_request(0, b"not a font"));
    assert_eq!(outcome.status, Some(3), "{outcome:?}");
    // What the others are built from is a font.
    let plain = truetype(&[triangle(), triangle()], Vec::new());
    assert_eq!(draw(font_request(0, &plain)).status, Some(0));
    assert_eq!(draw(font_request(0, &composite_bomb(3))).status, Some(0));
}

#[test]
fn each_hostile_font_ends_its_own_drawing_process_quietly() {
    if in_child("each_hostile_font_ends_its_own_drawing_process_quietly") {
        return;
    }
    for (name, format, font) in hostile() {
        let outcome = draw(font_request(code(format), &font));
        eprintln!("{name}: {} bytes, {outcome:?}", font.len());
        assert!(outcome.is_quiet_failure(), "{name}: {outcome:?}");
        assert!(outcome.took < Duration::from_secs(6), "{name}");
        assert!(outcome.peak < 800 << 20, "{name}: {}", outcome.peak);
    }
}

/// Paints `view` until its sample is drawn or refused, while the window is
/// resized and zoomed. Returns the slowest frame.
fn until_drawn(view: &mut MediaView) -> Duration {
    let ctx = egui::Context::default();
    let started = Instant::now();
    let mut slowest = Duration::ZERO;
    let mut frame = 0_u32;
    while view.failure().is_none() && view.font().is_none_or(|font| font.sample_size().is_none()) {
        frame += 1;
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            ..Default::default()
        };
        raw.viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(1.0);
        let began = Instant::now();
        let mut output = ctx.run_ui(raw, |ui| {
            view.ui(ui);
        });
        output.textures_delta.clear();
        if frame > 3 {
            slowest = slowest.max(began.elapsed());
        }
        assert!(started.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(4));
    }
    slowest
}

#[test]
fn each_hostile_font_shows_a_message_and_the_next_one_is_drawn() {
    if in_child("each_hostile_font_shows_a_message_and_the_next_one_is_drawn") {
        return;
    }
    set_program(env!("CARGO_BIN_EXE_made-app").into());
    let dir = tempfile::tempdir().unwrap();
    let open = |name: &str| {
        let mut view =
            MediaView::open(MediaLoader::new(dir.path()).unwrap(), dir.path().join(name));
        while view.is_loading() {
            view.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
        view
    };
    std::fs::copy(fixtures().join("sample.ttf"), dir.path().join("good.ttf")).unwrap();
    let before = held(std::process::id());
    for (name, format, font) in hostile() {
        let file = format!(
            "{name}.{}",
            ["ttf", "otf", "woff", "woff2"][code(format) as usize]
        );
        std::fs::write(dir.path().join(&file), &font).unwrap();
        let remote = MediaView::from_remote(
            format!("/srv/{file}"),
            MediaKind::Font(format),
            made_remote::protocol::MediaState::Loaded,
            font.len() as u64,
            font.clone(),
        );
        for mut view in [open(&file), remote] {
            let begun = Instant::now();
            let slowest = until_drawn(&mut view);
            let took = begun.elapsed();
            eprintln!("{name}: {took:?}, slowest frame {slowest:?}");
            assert!(took < Duration::from_secs(7), "{name}: {took:?}");
            assert!(slowest < Duration::from_millis(250), "{name}: {slowest:?}");
            let message = view.failure().expect(name).message.clone();
            assert!(message.contains(&font.len().to_string()), "{message}");
            // It is not tried again for another size.
            let draws = view.font().unwrap().draw_count();
            let ctx = egui::Context::default();
            for width in [300.0, 500.0, 700.0] {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 600.0),
                    )),
                    ..Default::default()
                };
                ctx.set_zoom_factor(width / 400.0);
                ctx.run_ui(raw, |ui| {
                    view.ui(ui);
                })
                .textures_delta
                .clear();
                std::thread::sleep(Duration::from_millis(160));
            }
            assert_eq!(view.font().unwrap().draw_count(), draws, "{name}");
        }
        let mut good = open("good.ttf");
        until_drawn(&mut good);
        assert_eq!(good.font().unwrap().title(), "Made Sample Regular");
        let grown = held(std::process::id()).saturating_sub(before);
        assert!(grown < 64 << 20, "{name}: {grown} bytes more");
    }
    #[cfg(unix)]
    drawing_processes::wait_for_children(Duration::from_secs(1), |count| count == 0);
}
