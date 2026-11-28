//! Image, SVG and font view model: sizing, meta line, font samples, SVG modes
//! and unsaved state, safe failures, isolation from external references and
//! refresh after a disk change.
//!
//! The Source mode of an SVG is the editor owned by the file view (Phase B2 and
//! task A2.8); these tests cover the view model it is wired to.

use std::fs;
use std::io::ErrorKind;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use made_app::media_view::{
    fit_size, reduce_for_texture, render_svg, MediaView, SvgMode, FONT_SAMPLE_SIZES, SAMPLE_DIGITS,
    SAMPLE_LOWERCASE, SAMPLE_PANGRAM, SAMPLE_UPPERCASE, SVG_RENDER_MAX_SIDE, TEXTURE_MAX_SIDE,
};
use made_explorer::media::decode::FailureKind;
use made_explorer::media::{ImageFormat, MediaKind, MediaLoader};
use made_explorer::preview_refresh::PreviewRefresher;
use made_explorer::root_switch::RootGeneration;

fn fixtures() -> PathBuf {
    // The guard rejects `..` components, so hand it the canonical path.
    fs::canonicalize(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("made-explorer")
            .join("tests")
            .join("fixtures")
            .join("media"),
    )
    .expect("media fixtures")
}

fn open_in(root: &Path, name: &str) -> MediaView {
    let loader = MediaLoader::new(root).expect("root");
    let mut view = MediaView::open(loader, root.join(name));
    wait_loaded(&mut view);
    view
}

fn open(name: &str) -> MediaView {
    open_in(&fixtures(), name)
}

fn wait_loaded(view: &mut MediaView) {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        view.poll();
        if !view.is_loading() && !view_has_pending(view) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the view did not finish loading");
}

/// A refresh keeps the old content visible while it loads, so the content alone
/// cannot say whether a load is still running.
fn view_has_pending(view: &MediaView) -> bool {
    view.is_refreshing()
}

/// Runs one egui pass; the texture uploads are not applied by a headless context.
fn run_frame(ctx: &egui::Context, add_contents: impl FnMut(&mut egui::Ui)) {
    let mut output = ctx.run_ui(egui::RawInput::default(), add_contents);
    output.textures_delta.clear();
}

fn size_of(name: &str) -> u64 {
    fs::metadata(fixtures().join(name)).unwrap().len()
}

// --- natural size vs fit-down ------------------------------------------------

#[test]
fn a_small_image_is_shown_at_its_natural_size() {
    assert_eq!(fit_size((16.0, 16.0), (1000.0, 700.0)), (16.0, 16.0));
    assert_eq!(fit_size((16.0, 16.0), (400.0, 300.0)), (16.0, 16.0));
}

#[test]
fn a_large_image_scales_down_to_fit_with_its_aspect_ratio_kept() {
    for pane in [(1000.0_f32, 700.0_f32), (420.0, 380.0)] {
        let (width, height) = fit_size((6000.0, 4000.0), pane);
        assert!(
            width <= pane.0 + 0.01 && height <= pane.1 + 0.01,
            "{pane:?}"
        );
        assert!(
            (width / height - 1.5).abs() < 0.001,
            "aspect ratio kept at {pane:?}: {width}x{height}"
        );
        assert!(
            (width - pane.0).abs() < 0.01 || (height - pane.1).abs() < 0.01,
            "fills one dimension of {pane:?}"
        );
    }
}

#[test]
fn an_image_is_never_scaled_up() {
    let (width, height) = fit_size((100.0, 50.0), (5000.0, 5000.0));
    assert_eq!((width, height), (100.0, 50.0));
}

#[test]
fn a_degenerate_pane_still_yields_a_finite_size() {
    let (width, height) = fit_size((6000.0, 4000.0), (0.0, 0.0));
    assert!(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0);
}

#[test]
fn the_photo_and_the_icon_use_the_view_sizing_rules() {
    let photo = open("large.png");
    let photo = photo.image().expect("photo decodes");
    let (width, height) = photo.display_size((1000.0, 700.0));
    assert!(width <= 1000.0 && height <= 700.0);
    assert!((width / height - 1.5).abs() < 0.001);

    let icon = open("multi.ico");
    let icon = icon.image().expect("icon decodes");
    assert_eq!(icon.display_size((1000.0, 700.0)), (256.0, 256.0));
}

#[test]
fn an_image_beyond_the_texture_bound_is_reduced_before_upload() {
    assert_eq!(TEXTURE_MAX_SIDE, 4096);
    let (width, height) = (900_u32, 600_u32);
    let rgba = vec![200_u8; width as usize * height as usize * 4];
    let (reduced, out_width, out_height) = reduce_for_texture(&rgba, width, height, 300);
    assert!(out_width <= 300 && out_height <= 300);
    assert_eq!((out_width, out_height), (300, 200));
    assert_eq!(reduced.len(), out_width as usize * out_height as usize * 4);
    assert!(
        reduced.iter().all(|value| *value == 200),
        "a flat color stays flat"
    );
    let (same, w, h) = reduce_for_texture(&[1, 2, 3, 4], 1, 1, 300);
    assert_eq!((same, w, h), (vec![1, 2, 3, 4], 1, 1));
}

// --- meta line ---------------------------------------------------------------

#[test]
fn every_image_format_shows_format_dimensions_and_size_in_the_meta_line() {
    for (name, label, dimensions) in [
        ("sample.png", "PNG", "32\u{d7}24"),
        ("UPPER.PNG", "PNG", "32\u{d7}24"),
        ("sample.jpg", "JPEG", "32\u{d7}24"),
        ("sample.jpeg", "JPEG", "32\u{d7}24"),
        ("sample.gif", "GIF", "32\u{d7}24"),
        ("sample.ico", "ICO", "32\u{d7}32"),
        ("sample.webp", "WebP", "32\u{d7}24"),
        ("sample.bmp", "BMP", "32\u{d7}24"),
        ("sample.svg", "SVG", "64\u{d7}48"),
    ] {
        let mut view = open(name);
        let expected = format!(
            "{label} \u{b7} {dimensions} \u{b7} {}",
            made_app::theme::format_bytes(size_of(name))
        );
        assert_eq!(
            view.meta_line().as_deref(),
            Some(expected.as_str()),
            "{name}"
        );
    }
}

#[test]
fn an_animated_gif_and_webp_show_at_least_their_first_frame() {
    for (name, format) in [
        ("animated.gif", ImageFormat::Gif),
        ("animated.webp", ImageFormat::Webp),
    ] {
        let view = open(name);
        let image = view.image().unwrap_or_else(|| panic!("{name} decodes"));
        assert_eq!(
            (image.width(), image.height(), image.format()),
            (16, 16, format)
        );
    }
}

#[test]
fn an_ico_with_several_images_shows_the_largest_in_the_meta_line() {
    let mut view = open("multi.ico");
    let line = view.meta_line().unwrap();
    assert!(
        line.starts_with("ICO \u{b7} 256\u{d7}256 \u{b7} "),
        "{line}"
    );
}

#[test]
fn a_font_meta_line_has_the_format_and_size_but_no_dimensions() {
    let mut view = open("sample.woff2");
    let expected = format!(
        "WOFF2 \u{b7} {}",
        made_app::theme::format_bytes(size_of("sample.woff2"))
    );
    assert_eq!(view.meta_line().as_deref(), Some(expected.as_str()));
}

// --- fonts -------------------------------------------------------------------

#[test]
fn a_font_shows_its_names_and_samples_at_several_sizes() {
    for name in ["sample.ttf", "sample.otf", "sample.woff", "sample.woff2"] {
        let view = open(name);
        let font = view.font().unwrap_or_else(|| panic!("{name} is a font"));
        assert_eq!(font.title(), "Made Sample Regular", "{name}");
        let samples = font.samples();
        for text in [
            SAMPLE_UPPERCASE,
            SAMPLE_LOWERCASE,
            SAMPLE_DIGITS,
            SAMPLE_PANGRAM,
        ] {
            let sizes: Vec<f32> = samples
                .iter()
                .filter(|sample| sample.text == text)
                .map(|sample| sample.size)
                .collect();
            assert_eq!(sizes, FONT_SAMPLE_SIZES, "{name}: {text}");
        }
        assert!(FONT_SAMPLE_SIZES.len() >= 3, "several sizes");
    }
}

#[test]
fn the_samples_cover_the_alphabets_digits_punctuation_and_a_pangram() {
    assert_eq!(SAMPLE_UPPERCASE.chars().count(), 26);
    assert_eq!(SAMPLE_LOWERCASE.chars().count(), 26);
    assert!(SAMPLE_DIGITS.starts_with("0123456789"));
    assert!(SAMPLE_DIGITS.contains('.') && SAMPLE_DIGITS.contains('?'));
    for letter in 'a'..='z' {
        assert!(SAMPLE_PANGRAM.to_lowercase().contains(letter), "{letter}");
    }
}

#[test]
fn a_font_name_with_control_and_bidi_characters_is_shown_sanitized() {
    let view = open("bidi-name.ttf");
    let title = view.font().expect("the font opens").title();
    assert_eq!(title, "EvilFont[31mName Regular");
    assert!(!title.chars().any(char::is_control));
}

#[test]
fn a_font_with_no_displayable_names_falls_back_to_the_file_name() {
    let view = open("nameless.ttf");
    assert_eq!(view.font().expect("the font opens").title(), "nameless.ttf");
}

#[test]
fn a_font_is_registered_only_under_its_private_family() {
    let mut view = open("sample.ttf");
    let key = view.font().unwrap().family_key().to_owned();
    assert!(key.starts_with("made-media-font-"));

    let ctx = egui::Context::default();
    run_frame(&ctx, |_| {});
    let proportional_before =
        ctx.fonts(|fonts| fonts.definitions().families[&egui::FontFamily::Proportional].clone());
    let monospace_before =
        ctx.fonts(|fonts| fonts.definitions().families[&egui::FontFamily::Monospace].clone());
    for _ in 0..3 {
        run_frame(&ctx, |ui| {
            view.ui(ui);
        });
    }
    ctx.fonts(|fonts| {
        let definitions = fonts.definitions();
        assert_eq!(
            definitions.families[&egui::FontFamily::Name(key.as_str().into())],
            vec![key.clone()],
            "the sample family holds only the sample font"
        );
        assert_eq!(
            definitions.families[&egui::FontFamily::Proportional],
            proportional_before
        );
        assert_eq!(
            definitions.families[&egui::FontFamily::Monospace],
            monospace_before
        );
    });
}

#[test]
fn a_corrupt_font_is_a_safe_failure_with_the_file_size() {
    let view = open("corrupt.ttf");
    let failure = view.failure().expect("corrupt font fails safely");
    assert_eq!(failure.kind, FailureKind::Corrupt);
    assert!(failure
        .message
        .contains(&size_of("corrupt.ttf").to_string()));
    assert!(view.font().is_none());
}

// --- unsafe or broken images -------------------------------------------------

#[test]
fn broken_images_show_a_safe_message_with_the_file_size() {
    for name in ["truncated.png", "text.jpg", "huge-header.png"] {
        let view = open(name);
        let failure = view.failure().unwrap_or_else(|| panic!("{name} must fail"));
        assert!(
            failure.message.contains(&size_of(name).to_string()),
            "{name}: {}",
            failure.message
        );
        assert!(
            !failure.message.contains("plain text"),
            "{name}: no raw bytes"
        );
        assert!(view.image().is_none(), "{name}");
    }
}

#[test]
fn a_20_mib_image_file_is_refused_with_its_size() {
    let dir = tempfile::tempdir().unwrap();
    fs::File::create(dir.path().join("huge.png"))
        .unwrap()
        .set_len(20 * 1024 * 1024)
        .unwrap();
    let view = open_in(dir.path(), "huge.png");
    let failure = view.failure().expect("over the cap");
    assert_eq!(failure.kind, FailureKind::TooLarge);
    assert!(failure.message.contains("20971520"), "{}", failure.message);
}

#[test]
fn failure_states_have_no_save_control() {
    for name in ["truncated.png", "corrupt.ttf"] {
        let view = open(name);
        assert!(
            !view.shows_save_control() && !view.save_available(),
            "{name}"
        );
    }
}

// --- save controls ------------------------------------------------------------

#[test]
fn raster_images_and_fonts_show_no_save_control_and_have_no_unsaved_state() {
    for name in [
        "sample.png",
        "sample.gif",
        "sample.ico",
        "sample.ttf",
        "sample.woff2",
    ] {
        let view = open(name);
        assert!(!view.shows_save_control(), "{name}");
        assert!(!view.save_available(), "{name}");
        assert!(!view.has_unsaved_edits(), "{name}");
    }
}

// --- svg ----------------------------------------------------------------------

fn red(image: &made_app::media_view::SvgImage) -> bool {
    let at = ((image.height / 2) * image.width + image.width / 2) as usize * 4;
    let pixel = &image.rgba[at..at + 4];
    pixel[0] > 150 && pixel[1] < 80 && pixel[2] < 80 && pixel[3] == 255
}

#[test]
fn an_svg_opens_rendered_by_default() {
    let mut view = open("sample.svg");
    let svg = view.svg_mut().expect("svg");
    assert_eq!(svg.mode(), SvgMode::Rendered);
    assert!(svg.source_available());
    let image = svg.render().as_ref().expect("renders");
    assert_eq!((image.width, image.height), (64, 48));
    assert!(red(image));
    assert!(view.shows_save_control(), "an SVG is editable text");
    assert!(!view.save_available(), "nothing is unsaved yet");
}

#[test]
fn the_toggle_switches_between_rendered_and_source_and_back() {
    let mut view = open("sample.svg");
    let svg = view.svg_mut().unwrap();
    svg.set_mode(SvgMode::Source);
    assert_eq!(svg.mode(), SvgMode::Source);
    assert!(svg.source().contains("<rect"));
    svg.set_mode(SvgMode::Rendered);
    assert_eq!(svg.mode(), SvgMode::Rendered);
}

#[test]
fn the_rendering_follows_unsaved_source_and_the_disk_stays_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("edit.svg");
    let original = fs::read_to_string(fixtures().join("sample.svg")).unwrap();
    fs::write(&path, &original).unwrap();
    let mut view = open_in(dir.path(), "edit.svg");

    let svg = view.svg_mut().unwrap();
    svg.set_mode(SvgMode::Source);
    let edited = original.replace("#cc2222", "#2222cc");
    svg.set_source(edited.clone());
    svg.set_mode(SvgMode::Rendered);

    let image = svg.render().as_ref().expect("edited source renders");
    let at = ((image.height / 2) * image.width + image.width / 2) as usize * 4;
    assert!(
        image.rgba[at + 2] > 150 && image.rgba[at] < 80,
        "rendered view shows the edited blue"
    );
    assert!(view.has_unsaved_edits());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        original,
        "disk unchanged"
    );
}

#[test]
fn unsaved_svg_edits_show_the_indicator_and_save_in_both_modes() {
    let mut view = open("sample.svg");
    assert!(!view.has_unsaved_edits());
    view.svg_mut()
        .unwrap()
        .set_source("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>");
    for mode in [SvgMode::Source, SvgMode::Rendered] {
        view.svg_mut().unwrap().set_mode(mode);
        assert!(view.has_unsaved_edits(), "indicator in {mode:?}");
        assert!(view.save_available(), "Save and Cmd/Ctrl+S in {mode:?}");
        assert!(view.shows_save_control(), "{mode:?}");
    }
}

#[test]
fn saving_or_discarding_clears_the_unsaved_state_in_either_mode() {
    let mut view = open("sample.svg");
    let original = view.svg().unwrap().source().to_owned();
    let svg = view.svg_mut().unwrap();
    svg.set_source("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>");
    assert!(svg.is_dirty());
    svg.mark_saved();
    assert!(!svg.is_dirty());

    svg.set_source(original.clone());
    assert!(svg.is_dirty());
    svg.set_source(svg_saved_text());
    assert!(!svg.is_dirty(), "editing back to the saved text is clean");
}

fn svg_saved_text() -> String {
    "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>".to_owned()
}

#[test]
fn a_refresh_leaves_an_svg_with_unsaved_edits_alone() {
    let mut view = open("sample.svg");
    view.svg_mut()
        .unwrap()
        .set_source("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>");
    view.refresh();
    assert!(
        !view.is_refreshing(),
        "unsaved edits are not replaced by a reload"
    );
    assert!(view.has_unsaved_edits());
}

#[test]
fn unparseable_edited_source_shows_a_render_error_and_keeps_the_source() {
    let mut view = open("sample.svg");
    let svg = view.svg_mut().unwrap();
    svg.set_source("<svg xmlns=\"http://www.w3.org/2000/svg\"><rect");
    let message = svg.render_error().expect("render error").to_owned();
    assert!(message.contains("could not be rendered"), "{message}");
    assert!(svg.source_available(), "the source stays available");
    assert_eq!(
        svg.source(),
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect"
    );
    // Fixing the source renders again.
    svg.set_source(fs::read_to_string(fixtures().join("sample.svg")).unwrap());
    assert!(svg.render_error().is_none());
}

#[test]
fn an_invalid_svg_file_shows_a_message_rendered_and_its_text_in_source() {
    let mut view = open("malformed.svg");
    let svg = view
        .svg_mut()
        .expect("a malformed SVG still opens as an SVG");
    assert_eq!(svg.mode(), SvgMode::Rendered);
    assert!(svg.render_error().is_some());
    assert!(svg.source_available());
    svg.set_mode(SvgMode::Source);
    assert!(svg.source().contains("<rect width=\"4\""));
}

#[test]
fn an_svg_above_the_text_limit_renders_but_has_no_source_mode() {
    let dir = tempfile::tempdir().unwrap();
    let mut source = String::from(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\"><rect width=\"8\" height=\"8\" fill=\"#cc2222\"/><!--",
    );
    source.push_str(&"x".repeat(3 * 1024 * 1024));
    source.push_str("--></svg>");
    fs::write(dir.path().join("big.svg"), source).unwrap();
    let mut view = open_in(dir.path(), "big.svg");
    assert!(!view.shows_save_control());
    let svg = view.svg_mut().unwrap();
    assert!(!svg.source_available());
    svg.set_mode(SvgMode::Source);
    assert_eq!(svg.mode(), SvgMode::Rendered, "no document to edit");
    assert!(svg.render().is_ok());
}

#[test]
fn a_huge_svg_is_rendered_within_the_bitmap_bound() {
    let image = render_svg(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100000\" height=\"50000\"><rect width=\"100000\" height=\"50000\" fill=\"#000\"/></svg>",
    )
    .expect("renders reduced");
    assert!(image.width <= SVG_RENDER_MAX_SIDE && image.height <= SVG_RENDER_MAX_SIDE);
    assert_eq!(
        (image.natural_width, image.natural_height),
        (100_000, 50_000)
    );
}

// --- svg cannot reach outside itself ------------------------------------------

#[test]
fn an_svg_renders_with_scripts_and_external_references_ignored() {
    let mut view = open("hostile.svg");
    let svg = view.svg_mut().unwrap();
    let image = svg
        .render()
        .as_ref()
        .expect("the rest of the image renders");
    assert_eq!((image.width, image.height), (64, 48));
    // The stylesheet rule that would color the rect is external content too,
    // so the rect keeps its default black fill; the point is that it renders.
    let at = ((image.height / 2) * image.width + image.width / 2) as usize * 4;
    assert_eq!(image.rgba[at + 3], 255);
}

#[test]
fn an_svg_never_reads_another_file_even_by_absolute_path() {
    let dir = tempfile::tempdir().unwrap();
    // A PNG next to the SVG; if the SVG could read it, the sampled pixels
    // would be image colors instead of white.
    fs::copy(
        fixtures().join("sample.png"),
        dir.path().join("neighbor.png"),
    )
    .unwrap();
    let neighbor = fs::canonicalize(dir.path().join("neighbor.png")).unwrap();
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"32\" height=\"24\">\
         <rect width=\"32\" height=\"24\" fill=\"#ffffff\"/>\
         <image href=\"neighbor.png\" width=\"32\" height=\"24\"/>\
         <image xlink:href=\"{}\" width=\"32\" height=\"24\"/>\
         <image href=\"file://{}\" width=\"32\" height=\"24\"/>\
         </svg>",
        neighbor.display(),
        neighbor.display()
    );
    let image = render_svg(&svg).expect("renders without the images");
    for (x, y) in [(2, 2), (16, 12), (29, 21)] {
        let at = ((y * image.width + x) * 4) as usize;
        assert_eq!(
            &image.rgba[at..at + 4],
            &[255, 255, 255, 255],
            "({x},{y}) stayed white"
        );
    }
}

#[test]
fn an_svg_makes_no_network_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let svg = format!(
        "<?xml version=\"1.0\"?>\
         <?xml-stylesheet type=\"text/css\" href=\"http://127.0.0.1:{port}/a.css\"?>\
         <svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\">\
         <style>@import url(\"http://127.0.0.1:{port}/b.css\");</style>\
         <image href=\"http://127.0.0.1:{port}/c.png\" width=\"8\" height=\"8\"/>\
         <script>fetch(\"http://127.0.0.1:{port}/d\")</script>\
         </svg>"
    );
    render_svg(&svg).expect("renders");
    std::thread::sleep(Duration::from_millis(150));
    match listener.accept() {
        Err(error) if error.kind() == ErrorKind::WouldBlock => {}
        other => panic!("the SVG reached the network: {other:?}"),
    }
}

#[test]
fn embedded_data_in_an_svg_may_be_used() {
    let png = fs::read(fixtures().join("sample.png")).unwrap();
    let encoded = base64_encode(&png);
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"32\" height=\"24\">\
         <image href=\"data:image/png;base64,{encoded}\" width=\"32\" height=\"24\"/></svg>"
    );
    let image = render_svg(&svg).expect("renders");
    let corner = &image.rgba[0..4];
    assert_ne!(corner, &[0, 0, 0, 0], "the embedded image is drawn");
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let value = chunk.iter().enumerate().fold(0_u32, |acc, (i, byte)| {
            acc | (u32::from(*byte) << (16 - 8 * i))
        });
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[((value >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

// --- refresh -------------------------------------------------------------------

#[test]
fn an_image_view_refreshes_within_a_second_of_a_disk_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::copy(fixtures().join("sample.gif"), root.join("pic.gif")).unwrap();
    let mut view = open_in(&root, "pic.gif");
    assert_eq!(view.image().map(|image| image.width()), Some(32));

    let mut refresher = PreviewRefresher::new(&root, RootGeneration::INITIAL).unwrap();
    refresher.select(root.join("pic.gif")).unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let started = Instant::now();
    fs::copy(fixtures().join("animated.gif"), root.join("pic.gif")).unwrap();
    let event = refresher
        .wait_for_event(Duration::from_secs(1))
        .expect("a disk change event within a second");
    assert_eq!(event.path, fs::canonicalize(root.join("pic.gif")).unwrap());
    view.refresh();
    while started.elapsed() < Duration::from_secs(1) {
        view.poll();
        if view.image().is_some_and(|image| image.width() == 16) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        view.image().map(|image| (image.width(), image.height())),
        Some((16, 16)),
        "the new content is shown within 1 s ({:?} elapsed)",
        started.elapsed()
    );
}

#[test]
fn a_font_view_refreshes_after_a_disk_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::copy(fixtures().join("sample.ttf"), root.join("face.ttf")).unwrap();
    let mut view = open_in(&root, "face.ttf");
    assert_eq!(view.font().unwrap().title(), "Made Sample Regular");

    fs::copy(fixtures().join("bidi-name.ttf"), root.join("face.ttf")).unwrap();
    view.refresh();
    wait_loaded(&mut view);
    assert_eq!(view.font().unwrap().title(), "EvilFont[31mName Regular");
}

#[test]
fn a_refresh_that_fails_replaces_the_view_with_the_safe_message() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::copy(fixtures().join("sample.png"), root.join("pic.png")).unwrap();
    let mut view = open_in(&root, "pic.png");
    fs::write(root.join("pic.png"), b"not a png").unwrap();
    view.refresh();
    wait_loaded(&mut view);
    assert!(view.failure().is_some());
    fs::remove_file(root.join("pic.png")).unwrap();
    view.refresh();
    wait_loaded(&mut view);
    assert_eq!(
        view.failure().map(|failure| failure.kind),
        Some(FailureKind::Missing)
    );
}

// --- painting ------------------------------------------------------------------

#[test]
fn every_kind_paints_without_panicking_and_svg_source_mode_defers_to_the_editor() {
    for name in [
        "sample.png",
        "sample.ttf",
        "sample.otf",
        "sample.woff2",
        "truncated.png",
        "corrupt.ttf",
        "sample.svg",
        "malformed.svg",
        "hostile.svg",
    ] {
        let mut view = open(name);
        let ctx = egui::Context::default();
        for _ in 0..2 {
            run_frame(&ctx, |ui| {
                let output = view.ui(ui);
                assert!(!output.source_requested, "{name} is not in Source mode");
            });
        }
    }
    let mut view = open("sample.svg");
    view.svg_mut().unwrap().set_mode(SvgMode::Source);
    let ctx = egui::Context::default();
    run_frame(&ctx, |ui| {
        assert!(view.ui(ui).source_requested);
    });
}

#[test]
fn kinds_are_reported_for_the_header() {
    assert_eq!(
        open("sample.png").kind(),
        Some(MediaKind::Image(ImageFormat::Png))
    );
    assert_eq!(open("sample.svg").kind(), Some(MediaKind::Svg));
    assert_eq!(open("truncated.png").kind(), None);
}

// --- cost per frame --------------------------------------------------------------

#[test]
fn the_source_mode_neither_rasterizes_nor_parses_per_keystroke() {
    let mut view = open("sample.svg");
    view.svg_mut().unwrap().set_mode(SvgMode::Source);
    let ctx = egui::Context::default();
    let original = view.svg().unwrap().source().to_owned();
    for step in 0..5 {
        // A keystroke: the source changes, and the frame paints.
        view.sync_svg_source(&format!("{original}<!-- {step} -->"), false, None);
        run_frame(&ctx, |ui| {
            assert!(view.ui(ui).source_requested);
        });
    }
    let svg = view.svg().unwrap();
    assert_eq!(svg.render_count(), 0, "nothing was drawn");
    assert_eq!(svg.size_parse_count(), 0, "nothing was parsed for a size");
    assert!(
        !view.meta_line().unwrap().contains('\u{d7}'),
        "the size shows with the rendering"
    );

    // Back to the rendering: the size is read once for the revision.
    view.svg_mut().unwrap().set_mode(SvgMode::Rendered);
    for _ in 0..3 {
        run_frame(&ctx, |ui| {
            view.ui(ui);
        });
    }
    assert!(view.meta_line().unwrap().contains('\u{d7}'));
    assert_eq!(view.svg().unwrap().render_count(), 1);
}

#[test]
fn the_rendered_mode_draws_once_per_revision_and_keeps_its_texture() {
    let mut view = open("sample.svg");
    let ctx = egui::Context::default();
    for _ in 0..6 {
        run_frame(&ctx, |ui| {
            view.ui(ui);
        });
    }
    assert_eq!(
        view.svg().unwrap().render_count(),
        1,
        "six frames, one rasterization"
    );
    // An edit draws once more, however many frames follow.
    let edited = view.svg().unwrap().source().replace("#cc2222", "#2222cc");
    view.sync_svg_source(&edited, false, None);
    for _ in 0..4 {
        run_frame(&ctx, |ui| {
            view.ui(ui);
        });
    }
    assert_eq!(view.svg().unwrap().render_count(), 2);
}

#[test]
fn an_svg_that_does_not_parse_has_no_size_and_no_drawing() {
    let mut view = open("malformed.svg");
    assert_eq!(view.svg_mut().unwrap().natural_size(), None);
    assert!(!view.meta_line().unwrap().contains('\u{d7}'));
}
