//! Image, SVG and font view model: sizing, meta line, font samples, SVG modes
//! and unsaved state, safe failures, isolation from external references and
//! refresh after a disk change.
//!
//! The Source mode of an SVG is the editor owned by the file view (Phase B2 and
//! task A2.8); these tests cover the view model it is wired to.

mod bounded_child;
mod drawing_processes;
mod in_child;

use std::fs;
use std::io::ErrorKind;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(unix)]
use drawing_processes::{children, wait_for_children};
use eframe::egui;
use in_child::in_child;
use made_app::isolated_render::{child::svg_text_faces, set_program};
use made_app::media_view::{
    fit_size, reduce_for_texture, MediaView, SvgImage, SvgMode, FONT_SAMPLE_SIZES, SAMPLE_DIGITS,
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

/// Lets this process start drawing processes.
fn drawing() {
    set_program(env!("CARGO_BIN_EXE_made-app").into());
}

fn render_svg(source: &str) -> Result<SvgImage, String> {
    drawing();
    made_app::media_view::render_svg(source)
}

/// A font view, painted until its sample is drawn or refused.
fn open_font(name: &str) -> MediaView {
    let mut view = open(name);
    draw_font(&mut view);
    view
}

fn draw_font(view: &mut MediaView) {
    let ctx = egui::Context::default();
    let started = Instant::now();
    while view.failure().is_none() && view.font().is_some_and(|font| font.sample_size().is_none()) {
        run_frame(&ctx, |ui| {
            view.ui(ui);
        });
        assert!(started.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn open_in(root: &Path, name: &str) -> MediaView {
    drawing();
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
        let view = open_font(name);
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
    let view = open_font("bidi-name.ttf");
    let title = view.font().expect("the font opens").title();
    assert_eq!(title, "EvilFont[31mName Regular");
    assert!(!title.chars().any(char::is_control));
}

#[test]
fn a_font_with_no_displayable_names_falls_back_to_the_file_name() {
    let view = open_font("nameless.ttf");
    assert_eq!(view.font().expect("the font opens").title(), "nameless.ttf");
}

#[test]
fn an_opened_font_is_never_a_font_of_the_app() {
    let mut view = open("sample.ttf");
    let ctx = egui::Context::default();
    run_frame(&ctx, |_| {});
    let families = |ctx: &egui::Context| ctx.fonts(|fonts| fonts.definitions().families.clone());
    let before = families(&ctx);
    while view.font().unwrap().sample_size().is_none() {
        run_frame(&ctx, |ui| {
            view.ui(ui);
        });
        std::thread::sleep(Duration::from_millis(2));
    }
    for _ in 0..3 {
        run_frame(&ctx, |ui| {
            view.ui(ui);
        });
    }
    assert_eq!(families(&ctx), before);
}

#[test]
fn a_corrupt_font_is_a_safe_failure_with_the_file_size() {
    let mut view = open_font("corrupt.ttf");
    let failure = view.failure().expect("corrupt font fails safely");
    assert_eq!(failure.kind, FailureKind::Corrupt);
    assert!(failure
        .message
        .contains(&size_of("corrupt.ttf").to_string()));
    let font = view.font().unwrap();
    assert!(font.sample_size().is_none());
    let draws = font.draw_count();
    // It is not tried again by painting, only by a refresh.
    draw_font(&mut view);
    let ctx = egui::Context::default();
    for _ in 0..5 {
        run_frame(&ctx, |ui| {
            view.ui(ui);
        });
    }
    assert_eq!(view.font().unwrap().draw_count(), draws);
    view.refresh();
    wait_loaded(&mut view);
    draw_font(&mut view);
    assert!(view.failure().is_some());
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
    let pixel = &image.rgba()[at..at + 4];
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
        image.rgba()[at + 2] > 150 && image.rgba()[at] < 80,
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
        (16_384, 8_192),
        "no larger than an image is taken to be, its aspect kept"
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
    assert_eq!(image.rgba()[at + 3], 255);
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
            &image.rgba()[at..at + 4],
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
    let corner = &image.rgba()[0..4];
    assert_ne!(corner, &[0, 0, 0, 0], "the embedded image is drawn");
}

// --- svg text uses the bundled fonts only ----------------------------------------

fn text_svg(family: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"96\" height=\"32\">\
         <text x=\"4\" y=\"24\" font-size=\"22\" font-family=\"{family}\" fill=\"#fff\">Badge</text></svg>"
    )
}

fn drawn_pixels(svg: &str) -> usize {
    let image = render_svg(svg).expect("renders");
    image.rgba().chunks(4).filter(|pixel| pixel[3] != 0).count()
}

#[test]
fn svg_text_renders_without_system_fonts() {
    // A shields.io style badge is text on a colored rectangle: the text must
    // show. Only the bundled DejaVu faces exist, so every family, including
    // ones no machine has, draws with them.
    for family in [
        "DejaVu Sans",
        "Verdana, sans-serif",
        "No Such Family",
        "serif",
    ] {
        assert!(
            drawn_pixels(&text_svg(family)) > 150,
            "text in {family:?} is drawn"
        );
    }
    let bold = text_svg("DejaVu Sans").replace("fill=", "font-weight=\"bold\" fill=");
    assert!(
        drawn_pixels(&bold) > drawn_pixels(&text_svg("DejaVu Sans")),
        "bold is heavier"
    );
}

#[test]
fn the_svg_font_database_holds_only_the_embedded_faces() {
    assert_eq!(
        svg_text_faces(),
        vec![
            ("DejaVu Sans".to_owned(), false),
            ("DejaVu Sans".to_owned(), true),
            ("DejaVu Sans Mono".to_owned(), false),
        ]
    );
}

#[test]
fn svg_text_cannot_reach_a_font_file_or_url() {
    // An external `@font-face` or file reference resolves nothing: the text
    // still draws with the bundled face and nothing is read.
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"96\" height=\"32\">\
        <style>@font-face { font-family: Evil; src: url(\"file:///etc/passwd\"); }</style>\
        <text x=\"4\" y=\"24\" font-size=\"22\" font-family=\"Evil\" fill=\"#fff\">Badge</text></svg>";
    assert!(drawn_pixels(svg) > 150);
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
    draw_font(&mut view);
    assert_eq!(view.font().unwrap().title(), "Made Sample Regular");

    fs::copy(fixtures().join("bidi-name.ttf"), root.join("face.ttf")).unwrap();
    view.refresh();
    wait_loaded(&mut view);
    draw_font(&mut view);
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

// --- hostile and slow svgs ---------------------------------------------------

/// What one frame of `view` painted: its texts, and whether a picture.
fn painted(ctx: &egui::Context, view: &mut MediaView) -> (Vec<String>, bool) {
    fn visit(shape: &egui::Shape, texts: &mut Vec<String>, pictures: &mut usize) {
        match shape {
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, texts, pictures);
                }
            }
            egui::Shape::Text(text) => texts.push(text.galley.job.text.clone()),
            egui::Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => {
                *pictures += 1;
            }
            egui::Shape::Rect(rect) => {
                let id = rect.fill_texture_id();
                *pictures += usize::from(id != egui::TextureId::default());
            }
            _ => {}
        }
    }
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        )),
        ..Default::default()
    };
    let mut output = ctx.run_ui(raw, |ui| {
        view.ui(ui);
    });
    output.textures_delta.clear();
    let (mut texts, mut pictures) = (Vec::new(), 0);
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut texts, &mut pictures);
    }
    (texts, pictures > 0)
}

fn says(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text.contains(needle))
}

/// Frames until the drawing of the current source is shown or refused.
fn until_drawn(ctx: &egui::Context, view: &mut MediaView) -> (Vec<String>, bool) {
    let started = Instant::now();
    loop {
        let (texts, picture) = painted(ctx, view);
        if picture || says(&texts, "could not be rendered") {
            return (texts, picture);
        }
        assert!(says(&texts, "Rendering"), "{texts:?}");
        assert!(started.elapsed() < Duration::from_secs(30), "{texts:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn svg_of(body: &str) -> String {
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"800\" height=\"800\">{body}</svg>")
}

fn view_of(source: &str) -> (tempfile::TempDir, MediaView) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.svg"), source).unwrap();
    let view = open_in(dir.path(), "a.svg");
    (dir, view)
}

/// A drawing that takes a while, and one that does not.
fn slow_svg() -> String {
    svg_of("<path d=\"M0 0 C 900 10 10 900 800 800 Z\" stroke=\"#000\" stroke-dasharray=\".01\" stroke-width=\"9\"/>")
}

fn quick_svg(fill: &str) -> String {
    svg_of(&format!(
        "<rect width=\"800\" height=\"800\" fill=\"{fill}\"/>"
    ))
}

#[test]
fn a_deeply_nested_svg_shows_the_render_error_and_its_source() {
    if in_child("a_deeply_nested_svg_shows_the_render_error_and_its_source") {
        return;
    }
    let deep = svg_of(&format!(
        "{}<rect/>{}",
        "<g>".repeat(200_000),
        "</g>".repeat(200_000)
    ));
    let ctx = egui::Context::default();
    let (_dir, mut view) = view_of(&deep);
    let (texts, picture) = until_drawn(&ctx, &mut view);
    assert!(
        !picture && says(&texts, "could not be rendered"),
        "{texts:?}"
    );
    assert!(view.svg().unwrap().source_available());
    assert!(view.svg().unwrap().source().contains("<g><g>"));
    assert!(render_svg(&deep).is_err());
    assert!(!view.meta_line().unwrap().contains('\u{d7}'));
    // An edit to something sane renders again, and one back is refused again.
    view.sync_svg_source(&quick_svg("#cc2222"), false, None);
    assert!(until_drawn(&ctx, &mut view).1);
    assert!(view.meta_line().unwrap().contains("800\u{d7}800"));
    view.sync_svg_source(&deep, false, None);
    assert!(!until_drawn(&ctx, &mut view).1);
    // Depth it shows, close to the bound.
    let shown = svg_of(&format!(
        "{}<rect width=\"9\" height=\"9\"/>{}",
        "<g>".repeat(400),
        "</g>".repeat(400)
    ));
    assert!(render_svg(&shown).is_ok());
}

#[test]
fn an_svg_that_costs_too_much_is_refused_and_the_app_lives() {
    if in_child("an_svg_that_costs_too_much_is_refused_and_the_app_lives") {
        return;
    }
    let ctx = egui::Context::default();
    let filter = |primitive: &str| {
        svg_of(&format!("<filter id=\"f\" x=\"0\" y=\"0\" width=\"1\" height=\"1\">{primitive}</filter><rect width=\"800\" height=\"800\" filter=\"url(#f)\"/>"))
    };
    for source in [
        filter("<feMorphology radius=\"700\"/>"),
        filter("<feTurbulence baseFrequency=\".1\" numOctaves=\"100000000\"/>"),
        svg_of(&format!(
            "{}<rect width=\"800\" height=\"800\"/>{}",
            "<g opacity=\".9\">".repeat(400),
            "</g>".repeat(400)
        )),
        "<!DOCTYPE svg [<!ENTITY a '<g><g>'>]><svg xmlns=\"http://www.w3.org/2000/svg\">&a;</svg>"
            .to_owned(),
    ] {
        let (_dir, mut view) = view_of(&source);
        let (texts, picture) = until_drawn(&ctx, &mut view);
        assert!(!picture, "{source:.200}");
        assert!(says(&texts, "could not be rendered"), "{texts:?}");
    }
}

#[test]
fn an_svg_is_drawn_away_from_the_frame_that_shows_it() {
    if in_child("an_svg_is_drawn_away_from_the_frame_that_shows_it") {
        return;
    }
    let ctx = egui::Context::default();
    let (_dir, mut view) = view_of(&slow_svg());
    // Frames come and go while it is drawn, once, and show that they wait.
    let mut waited = 0;
    loop {
        let (texts, picture) = painted(&ctx, &mut view);
        if picture {
            break;
        }
        assert!(says(&texts, "Rendering"), "{texts:?}");
        assert!(
            !view.info_line().unwrap().contains('\u{d7}'),
            "no size before it is known"
        );
        waited += 1;
        assert!(waited < 10_000);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(waited >= 1, "the first frame does not wait for the drawing");
    assert_eq!(view.svg().unwrap().render_count(), 1);
    let (_, picture) = painted(&ctx, &mut view);
    // The file view paints the size in its one thin row, from this line.
    assert!(
        picture && view.info_line().unwrap().contains("800\u{d7}800"),
        "{:?}",
        view.info_line()
    );
}

#[test]
fn a_drawing_that_lands_between_prepare_and_ui_is_taken_in_the_next_pass() {
    if in_child("a_drawing_that_lands_between_prepare_and_ui_is_taken_in_the_next_pass") {
        return;
    }
    // The file view card calls `prepare` and builds its info text from
    // `info_line`, then calls `ui`. The drawing finishes in between (the sleep):
    // `ui` must not take it, or the picture shows with no size in the info.
    let ctx = egui::Context::default();
    // Every request for a frame made from another thread: the finished
    // drawing must wake the window, no poll finds it.
    let wakes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let ui_thread = std::thread::current().id();
    ctx.set_repaint_observer({
        let wakes = std::sync::Arc::clone(&wakes);
        move |info| {
            if std::thread::current().id() != ui_thread {
                wakes.lock().unwrap().push(info.delay);
            }
        }
    });
    let (_dir, mut view) = view_of(&quick_svg("#cc2222"));
    let started = Instant::now();
    loop {
        let mut info = None;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            view.prepare(ui.ctx());
            info = view.info_line();
            std::thread::sleep(Duration::from_millis(100));
            view.ui(ui);
        });
        output.textures_delta.clear();
        let mut pictures = 0;
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut texts, &mut pictures);
        }
        let picture = pictures > 0;
        assert_eq!(
            info.as_deref().is_some_and(|line| line.contains('\u{d7}')),
            picture,
            "the info and the picture come from different states: {info:?} {texts:?}"
        );
        let delay = output
            .viewport_output
            .values()
            .map(|viewport| viewport.repaint_delay)
            .min()
            .unwrap();
        if picture {
            break;
        }
        assert!(says(&texts, "Rendering"), "{texts:?}");
        // A drawing lapses unless a frame renews it within 500 ms, so a
        // pending one asks for a frame in half that; it is not polled faster.
        assert!(
            delay <= Duration::from_millis(250),
            "no renewal asked while pending: {delay:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(30), "never drawn");
    }
    assert!(
        wakes.lock().unwrap().contains(&Duration::ZERO),
        "the finished drawing did not wake the window: {:?}",
        wakes.lock().unwrap()
    );
    // At rest nothing asks for another frame.
    let mut delay = Duration::ZERO;
    for _ in 0..3 {
        delay = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                view.ui(ui);
            })
            .viewport_output
            .values()
            .map(|viewport| viewport.repaint_delay)
            .min()
            .unwrap();
    }
    assert!(
        delay > Duration::from_secs(3600),
        "repaints at rest: {delay:?}"
    );
}

fn collect(shape: &egui::Shape, texts: &mut Vec<String>, pictures: &mut usize) {
    match shape {
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, texts, pictures)),
        egui::Shape::Text(text) => texts.push(text.galley.job.text.clone()),
        egui::Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => *pictures += 1,
        egui::Shape::Rect(rect) => {
            *pictures += usize::from(rect.fill_texture_id() != egui::TextureId::default());
        }
        _ => {}
    }
}

#[test]
fn the_newest_source_wins_and_no_stale_drawing_is_shown() {
    if in_child("the_newest_source_wins_and_no_stale_drawing_is_shown") {
        return;
    }
    let ctx = egui::Context::default();
    let (_dir, mut view) = view_of(&quick_svg("#cc2222"));
    assert!(until_drawn(&ctx, &mut view).1);
    // An edit to a slow drawing: the old picture is not shown for it.
    view.sync_svg_source(&slow_svg(), false, None);
    let (texts, picture) = painted(&ctx, &mut view);
    assert!(!picture && says(&texts, "Rendering"), "{texts:?}");
    // And one more while it draws: the newest source is the one shown.
    view.sync_svg_source(&quick_svg("#2222cc"), false, None);
    let started = Instant::now();
    assert!(until_drawn(&ctx, &mut view).1);
    let newest = started.elapsed();
    let blue = |view: &mut MediaView| {
        let image = view.svg_mut().unwrap().render().as_ref().unwrap();
        (image.rgba()[0], image.rgba()[2]) == (0x22, 0xcc)
    };
    assert!(blue(&mut view));
    let count = view.svg().unwrap().render_count();
    // The slow one ends meanwhile and changes nothing.
    render_svg(&slow_svg()).expect("renders in the end");
    for _ in 0..5 {
        assert!(painted(&ctx, &mut view).1);
    }
    assert!(blue(&mut view));
    assert_eq!(view.svg().unwrap().render_count(), count);
    eprintln!("newest shown after {newest:?}");
}

// --- what ends and repeats a drawing ---------------------------------------------

/// An SVG that is drawn until its time is over.
fn stuck_svg() -> String {
    let patterns: String = (0..12)
        .map(|at| {
            let uses = format!("<rect width=\"9\" height=\"9\" fill=\"url(#p{})\"/>", at + 1);
            format!(
                "<pattern id=\"p{at}\" width=\"10\" height=\"10\" patternUnits=\"userSpaceOnUse\">{}</pattern>",
                uses.repeat(10)
            )
        })
        .collect();
    svg_of(&format!(
        "{patterns}<pattern id=\"p12\" width=\"9\" height=\"9\" patternUnits=\"userSpaceOnUse\"><rect width=\"9\" height=\"9\"/></pattern><rect width=\"90\" height=\"90\" fill=\"url(#p0)\"/>"
    ))
}

#[test]
#[cfg(unix)]
fn a_newer_source_a_refresh_and_closing_end_the_drawing() {
    if in_child("a_newer_source_a_refresh_and_closing_end_the_drawing") {
        return;
    }
    let at_once = Duration::from_millis(1500);
    let ctx = egui::Context::default();
    let (dir, mut view) = view_of(&stuck_svg());
    painted(&ctx, &mut view);
    wait_for_children(at_once, |count| count == 1);
    let first = children();
    // Newer sources, many in a row: never more than one, and the last is shown.
    for step in 0..30 {
        view.sync_svg_source(&stuck_svg().replace("90", &format!("8{step}")), false, None);
        painted(&ctx, &mut view);
        assert!(children().len() <= 1, "{:?}", children());
    }
    view.sync_svg_source(&quick_svg("#2222cc"), false, None);
    let started = Instant::now();
    assert!(until_drawn(&ctx, &mut view).1);
    assert!(started.elapsed() < at_once, "{:?}", started.elapsed());
    wait_for_children(at_once, |count| count == 0);
    assert!(!children().contains(&first[0]));
    // A refresh.
    view.svg_mut().unwrap().mark_saved();
    fs::write(dir.path().join("a.svg"), stuck_svg()).unwrap();
    view.refresh();
    wait_loaded(&mut view);
    painted(&ctx, &mut view);
    wait_for_children(at_once, |count| count == 1);
    fs::write(dir.path().join("a.svg"), quick_svg("#cc2222")).unwrap();
    view.refresh();
    wait_loaded(&mut view);
    let started = Instant::now();
    assert!(until_drawn(&ctx, &mut view).1);
    assert!(started.elapsed() < at_once, "{:?}", started.elapsed());
    // Closing.
    view.sync_svg_source(&stuck_svg(), false, None);
    painted(&ctx, &mut view);
    wait_for_children(at_once, |count| count == 1);
    drop(view);
    wait_for_children(at_once, |count| count == 0);
}

#[test]
#[cfg(unix)]
fn a_hidden_view_gives_way_and_is_drawn_again_when_it_is_shown() {
    if in_child("a_hidden_view_gives_way_and_is_drawn_again_when_it_is_shown") {
        return;
    }
    // The system checks a new program at its first start, which the app had.
    render_svg(&quick_svg("#000000")).expect("a program that starts");
    let ctx = egui::Context::default();
    let (_hidden_dir, mut hidden) = view_of(&stuck_svg());
    painted(&ctx, &mut hidden);
    wait_for_children(Duration::from_secs(2), |count| count == 1);
    let hidden_child = children();
    // Another tab: a font and an SVG that change on disk are shown within 1 s,
    // while the hidden one would be drawn for 5 s.
    let dir = tempfile::tempdir().unwrap();
    fs::copy(fixtures().join("sample.ttf"), dir.path().join("a.ttf")).unwrap();
    fs::write(dir.path().join("b.svg"), quick_svg("#cc2222")).unwrap();
    let mut font = open_in(dir.path(), "a.ttf");
    let mut svg = open_in(dir.path(), "b.svg");
    assert_eq!(children(), hidden_child, "opening it has ended nothing");
    let started = Instant::now();
    let shown = |font: &mut MediaView, svg: &mut MediaView, title: &str| loop {
        painted(&ctx, font);
        let drawn = painted(&ctx, svg).1;
        if drawn && font.font().unwrap().title() == title {
            return started.elapsed();
        }
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "{:?}",
            font.font()
        );
        std::thread::sleep(Duration::from_millis(16));
    };
    let first = shown(&mut font, &mut svg, "Made Sample Regular");
    assert!(first < Duration::from_secs(1), "{first:?}");
    assert!(
        !children().contains(&hidden_child[0]),
        "its drawing is ended"
    );
    fs::copy(fixtures().join("bidi-name.ttf"), dir.path().join("a.ttf")).unwrap();
    fs::write(dir.path().join("b.svg"), quick_svg("#2222cc")).unwrap();
    let changed = Instant::now();
    font.refresh();
    svg.refresh();
    wait_loaded(&mut font);
    wait_loaded(&mut svg);
    shown(&mut font, &mut svg, "EvilFont[31mName Regular");
    let took = changed.elapsed();
    assert!(took < Duration::from_secs(1), "{took:?}");
    eprintln!("shown after {first:?}, a change after {took:?}");
    // Shown again, the hidden one is drawn again, and says its own reason.
    painted(&ctx, &mut hidden);
    wait_for_children(Duration::from_secs(2), |count| count == 1);
    let (texts, picture) = until_drawn(&ctx, &mut hidden);
    assert!(
        !picture && says(&texts, "takes too much to draw"),
        "{texts:?}"
    );
    // What was drawn of the others is still there, without another drawing.
    let draws = font.font().unwrap().draw_count();
    assert!(painted(&ctx, &mut svg).1 && painted(&ctx, &mut font).1);
    assert_eq!(font.font().unwrap().draw_count(), draws);
    wait_for_children(Duration::from_secs(1), |count| count == 0);
}

#[test]
fn a_stalled_or_idle_window_does_not_do_a_drawing_over_without_end() {
    if in_child("a_stalled_or_idle_window_does_not_do_a_drawing_over_without_end") {
        return;
    }
    let ctx = egui::Context::default();
    let (_dir, mut view) = view_of(&stuck_svg());
    let started = Instant::now();
    // Every frame takes 700 ms, longer than a drawing goes on unrenewed.
    loop {
        let (texts, _) = painted(&ctx, &mut view);
        if says(&texts, "takes too much to draw") {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(15), "{texts:?}");
        std::thread::sleep(Duration::from_millis(700));
    }
    let draws = view.svg().unwrap().render_count();
    assert!(draws <= 2, "{draws} drawings");
    // A window that waits for its drawing asks to be painted again.
    let (_dir, mut view) = view_of(&stuck_svg());
    let raw = egui::RawInput::default();
    let mut output = ctx.run_ui(raw, |ui| {
        view.ui(ui);
    });
    output.textures_delta.clear();
    let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(delay < Duration::from_millis(400), "{delay:?}");
}

#[test]
fn two_views_that_wait_for_their_turn_do_not_fail_for_it() {
    if in_child("two_views_that_wait_for_their_turn_do_not_fail_for_it") {
        return;
    }
    let ctx = egui::Context::default();
    let (_a, mut stuck) = view_of(&stuck_svg());
    let (_b, mut first) = view_of(&quick_svg("#cc2222"));
    let (_c, mut second) = view_of(&quick_svg("#2222cc"));
    let started = Instant::now();
    // All three are painted all the time, so the stuck one keeps its turn.
    loop {
        painted(&ctx, &mut stuck);
        let drawn = painted(&ctx, &mut first).1 && painted(&ctx, &mut second).1;
        if drawn {
            break;
        }
        for view in [&mut first, &mut second] {
            let (texts, picture) = painted(&ctx, view);
            assert!(picture || says(&texts, "Rendering"), "{texts:?}");
        }
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(says(
        &until_drawn(&ctx, &mut stuck).0,
        "takes too much to draw"
    ));
}

#[test]
fn without_a_program_nothing_is_drawn_and_the_reason_is_shown() {
    if in_child("without_a_program_nothing_is_drawn_and_the_reason_is_shown") {
        return;
    }
    let ctx = egui::Context::default();
    let open = |name: &str| {
        let loader = MediaLoader::new(fixtures()).unwrap();
        let mut view = MediaView::open(loader, fixtures().join(name));
        wait_loaded(&mut view);
        view
    };
    let mut svg = open("sample.svg");
    let (texts, picture) = until_drawn(&ctx, &mut svg);
    assert!(!picture && says(&texts, "cannot be started"), "{texts:?}");
    assert!(svg.svg().unwrap().source_available());
    let mut font = open("sample.ttf");
    draw_font(&mut font);
    let message = &font.failure().expect("not drawn").message;
    let size = size_of("sample.ttf").to_string();
    assert!(
        message.contains("cannot be started") && message.contains(&size),
        "{message}"
    );
    assert!(made_app::media_view::render_svg("<svg/>").is_err());
}

// --- fonts as pictures ------------------------------------------------------------

/// One frame of `view` in a window, as its texts.
fn window_frame(ctx: &egui::Context, view: &mut MediaView, width: f32, scale: f32) -> Vec<String> {
    let mut raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, 600.0),
        )),
        max_texture_side: Some(8192),
        ..Default::default()
    };
    raw.viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(scale);
    let mut texts = Vec::new();
    let mut output = ctx.run_ui(raw, |ui| {
        view.ui(ui);
    });
    output.textures_delta.clear();
    for clipped in &output.shapes {
        if let egui::Shape::Text(text) = &clipped.shape {
            texts.push(text.galley.job.text.clone());
        }
    }
    texts
}

/// Frames until the sample for this window is shown.
fn sample_for(ctx: &egui::Context, view: &mut MediaView, width: f32, scale: f32) -> [u32; 2] {
    let started = Instant::now();
    loop {
        window_frame(ctx, view, width, scale);
        let sample = view.font().unwrap().sample_size();
        if let Some((size, asked, drawn_scale)) = sample {
            let close = (asked as f32 / drawn_scale - width).abs() < 24.0;
            if close && (drawn_scale == scale || width * scale > 4096.0) {
                return size;
            }
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{sample:?}");
        assert!(view.failure().is_none(), "{:?}", view.failure());
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_font_sample_is_wrapped_to_the_width_and_drawn_at_the_scale() {
    let mut view = open("sample.ttf");
    let ctx = egui::Context::default();
    let wide = sample_for(&ctx, &mut view, 900.0, 1.0);
    let narrow = sample_for(&ctx, &mut view, 300.0, 1.0);
    assert!(
        narrow[0] < wide[0] && narrow[1] > wide[1],
        "{wide:?} {narrow:?}"
    );
    let sharp = sample_for(&ctx, &mut view, 900.0, 2.0);
    let twice = |a: u32, b: u32| (a as f32 / b as f32 - 2.0).abs() < 0.1;
    assert!(
        twice(sharp[0], wide[0]) && twice(sharp[1], wide[1]),
        "{sharp:?} {wide:?}"
    );
    // Wider than the bound, it is drawn at the bound and shown scaled.
    let bound = sample_for(&ctx, &mut view, 3000.0, 2.0);
    assert!(bound[0] <= 4096 && bound[0] > 4000, "{bound:?}");
}

#[test]
fn the_earlier_sample_stays_while_a_resize_draws_and_resizing_draws_little() {
    let mut view = open("sample.ttf");
    let ctx = egui::Context::default();
    let first = sample_for(&ctx, &mut view, 900.0, 1.0);
    let draws = view.font().unwrap().draw_count();
    let mut slowest = Duration::ZERO;
    for step in 0..60 {
        let started = Instant::now();
        window_frame(&ctx, &mut view, 900.0 - step as f32 * 5.0, 1.0);
        slowest = slowest.max(started.elapsed());
        assert_eq!(view.font().unwrap().sample_size().unwrap().0, first);
    }
    assert_eq!(
        view.font().unwrap().draw_count(),
        draws,
        "not while it changes"
    );
    eprintln!("slowest frame while resizing: {slowest:?}");
    let last = sample_for(&ctx, &mut view, 605.0, 1.0);
    assert_ne!(last, first);
    assert_eq!(view.font().unwrap().draw_count(), draws + 1);
}

#[test]
fn a_font_the_server_sent_is_drawn_like_a_local_one() {
    drawing();
    let bytes = fs::read(fixtures().join("sample.otf")).unwrap();
    let mut view = MediaView::from_remote(
        "/srv/sample.otf",
        MediaKind::Font(made_explorer::media::FontFormat::Otf),
        made_remote::protocol::MediaState::Loaded,
        bytes.len() as u64,
        bytes,
    );
    wait_loaded(&mut view);
    draw_font(&mut view);
    assert_eq!(view.font().unwrap().title(), "Made Sample Regular");
    assert!(view.font().unwrap().sample_size().is_some());
}

#[test]
fn animated_gif_and_webp_advance_frames_in_media_view_and_schedule_repaint() {
    for name in ["animated.gif", "animated.webp"] {
        let mut view = open(name);
        let ctx = egui::Context::default();
        let mut output0 = ctx.run_ui(egui::RawInput::default(), |ui| {
            view.ui(ui);
        });
        output0.textures_delta.clear();
        let img = view.image().expect("image loaded");
        assert!(img.is_animated(), "{name}");
        assert_eq!(img.frame_count(), 3, "{name}");
        assert_eq!(img.current_frame(), 0, "{name}");
        assert!(
            output0
                .viewport_output
                .values()
                .any(|vp| vp.repaint_delay <= Duration::from_millis(120)),
            "{name} should schedule repaint while visible"
        );
        std::thread::sleep(Duration::from_millis(130));
        let mut out1 = ctx.run_ui(egui::RawInput::default(), |ui| {
            view.ui(ui);
        });
        out1.textures_delta.clear();
        assert!(
            view.image().unwrap().current_frame() >= 1,
            "{name} should advance frame after delay"
        );
    }
}

#[test]
fn finite_repeat_gif_stops_without_scheduling_further_repaints() {
    let dir = tempfile::tempdir().unwrap();
    // 2-frame 1x1 GIF, delay = 20ms (2 cs), no NETSCAPE extension -> Finite(1).
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"GIF89a");
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&[0x80, 0, 0, 255, 0, 0, 0, 255, 0]);
    for i in 0..2 {
        bytes.extend_from_slice(&[0x21, 0xF9, 0x04, 0x00, 2, 0, 0, 0]);
        bytes.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0]);
        bytes.extend_from_slice(&[0x02, 0x02, if i == 0 { 0x44 } else { 0x4C }, 0x01, 0x00]);
    }
    bytes.push(0x3B);
    fs::write(dir.path().join("once.gif"), &bytes).unwrap();
    let mut view = open_in(dir.path(), "once.gif");
    let ctx = egui::Context::default();
    let mut first_out = ctx.run_ui(egui::RawInput::default(), |ui| {
        view.ui(ui);
    });
    first_out.textures_delta.clear();
    assert!(view.image().unwrap().is_animated());
    std::thread::sleep(Duration::from_millis(80));
    let mut finish_out = ctx.run_ui(egui::RawInput::default(), |ui| {
        view.ui(ui);
    });
    finish_out.textures_delta.clear();
    let img = view.image().unwrap();
    assert!(img.is_animation_finished(), "finite(1) should finish");
    assert_eq!(img.current_frame(), 1, "stops on last frame");
    // Warm past egui's initial pass repaint and verify steady finished state schedules no repaint.
    let mut done = ctx.run_ui(egui::RawInput::default(), |ui| {
        view.ui(ui);
    });
    done.textures_delta.clear();
    assert!(
        done.viewport_output
            .values()
            .all(|vp| vp.repaint_delay == Duration::MAX),
        "no repaint scheduled after finite repeat completes: {:?}",
        done.viewport_output
            .values()
            .map(|vp| vp.repaint_delay)
            .collect::<Vec<_>>()
    );
}

#[test]
fn animated_smil_and_css_svgs_play_in_rendered_mode_and_stop_in_source_mode() {
    drawing();
    let smil_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48" viewBox="0 0 48 48">
        <rect x="0" y="0" width="20" height="20" fill="#ff0000">
            <animate attributeName="x" from="0" to="28" dur="0.4s" repeatCount="indefinite"/>
        </rect>
    </svg>"##;
    let css_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48" viewBox="0 0 48 48">
        <style>
            @keyframes pulse { from { opacity: 0.2; } to { opacity: 1; } }
            rect { animation: pulse 0.4s linear infinite alternate; }
        </style>
        <rect width="48" height="48" fill="#00aa44"/>
    </svg>"##;
    let script_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48" viewBox="0 0 48 48">
        <script>setInterval(() => {}, 16);</script>
        <rect width="48" height="48" fill="#0044ff"/>
    </svg>"##;

    for (label, source, expect_animated) in [
        ("smil", smil_svg, true),
        ("css", css_svg, true),
        ("script-only", script_svg, false),
    ] {
        let (_dir, mut view) = view_of(source);
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        while view.svg().unwrap().frame_count().is_none() {
            assert!(Instant::now() < deadline, "{label} did not render");
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                view.ui(ui);
            });
            out.textures_delta.clear();
            std::thread::sleep(Duration::from_millis(10));
        }
        let svg = view.svg().unwrap();
        assert_eq!(svg.is_animated(), expect_animated, "{label}");
        if expect_animated {
            assert!(svg.frame_count().unwrap() >= 2, "{label} frame count");
            while view.svg().unwrap().current_frame().unwrap() == 0 {
                assert!(Instant::now() < deadline, "{label} should advance frame");
                std::thread::sleep(Duration::from_millis(10));
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    view.ui(ui);
                });
                out.textures_delta.clear();
            }
            // Switching to Source stops animation repaint scheduling.
            view.svg_mut().unwrap().set_mode(SvgMode::Source);
            let mut src_out = ctx.run_ui(egui::RawInput::default(), |ui| {
                view.ui(ui);
            });
            src_out.textures_delta.clear();
            let mut src_idle = ctx.run_ui(egui::RawInput::default(), |ui| {
                view.ui(ui);
            });
            src_idle.textures_delta.clear();
            assert!(
                src_idle
                    .viewport_output
                    .values()
                    .all(|vp| vp.repaint_delay == Duration::MAX),
                "{label} Source mode must not schedule animation repaints"
            );
        }
    }
}

#[test]
fn discrete_hold_svg_longer_than_350ms_advances_without_resetting() {
    set_program(env!("CARGO_BIN_EXE_made-app").into());
    // Mirrors mascot-dark.svg's 0.8s discrete cursor blink (400ms hold on frame 0).
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32">
        <rect width="32" height="32" fill="#00ff00">
            <animate attributeName="opacity" dur="0.8s" repeatCount="indefinite"
                calcMode="discrete" values="1;0" keyTimes="0;0.5"/>
        </rect>
    </svg>"##;
    let (_dir, mut view) = view_of(svg);
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while view.svg().unwrap().frame_count().is_none() {
        assert!(Instant::now() < deadline, "did not render frame 0");
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            view.ui(ui);
        });
        out.textures_delta.clear();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(view.svg().unwrap().is_animated());
    // Wait past the 400ms discrete hold without sending intermediate UI ticks.
    std::thread::sleep(Duration::from_millis(550));
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        view.ui(ui);
    });
    out.textures_delta.clear();
    let deadline = Instant::now() + Duration::from_secs(2);
    while view.svg().unwrap().current_frame().unwrap_or(0) < 1 {
        assert!(
            Instant::now() < deadline,
            "400ms discrete hold stalled on frame 0 instead of advancing"
        );
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            view.ui(ui);
        });
        out.textures_delta.clear();
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// An endless GIF of `side` x `side` whose frames, 20 ms each, draw one pixel.
fn long_gif(side: u16, frames: usize) -> Vec<u8> {
    let [low, high] = side.to_le_bytes();
    let mut bytes = b"GIF89a".to_vec();
    bytes.extend([low, high, low, high, 0x80, 0, 0, 255, 0, 0, 0, 255, 0]);
    bytes.extend(b"\x21\xff\x0bNETSCAPE2.0\x03\x01\0\0\0");
    for index in 0..frames {
        bytes.extend([0x21, 0xF9, 4, 0, 2, 0, 0, 0]);
        bytes.extend([0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2]);
        bytes.extend([if index % 2 == 0 { 0x44 } else { 0x4C }, 1, 0]);
    }
    bytes.push(0x3B);
    bytes
}

#[test]
fn an_animated_gif_beyond_the_frame_bounds_plays_every_frame() {
    let dir = tempfile::tempdir().unwrap();
    // 10 frames of 16 MiB: 8 of them can be kept.
    fs::write(dir.path().join("long.gif"), long_gif(2048, 10)).unwrap();
    let mut view = open_in(dir.path(), "long.gif");
    assert!(view.image().unwrap().is_animated());
    let ctx = egui::Context::default();
    let mut seen = vec![0];
    let deadline = Instant::now() + Duration::from_secs(60);
    while seen.len() < 12 {
        assert!(Instant::now() < deadline, "{seen:?}");
        ctx.run_ui(egui::RawInput::default(), |ui| {
            view.ui(ui);
        })
        .textures_delta
        .clear();
        let index = view.image().unwrap().current_frame();
        if seen.last() != Some(&index) {
            seen.push(index);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(seen, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0, 1]);
}
