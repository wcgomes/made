//! The images of rendered documents (Phase G): what may be loaded, the budgets,
//! the cache, the sizes, and what a frame does. Everything runs on a bare view
//! in a bare egui context; the fetcher is a fake, so no test reaches a network.

mod bounded_child;
mod drawing_processes;
mod in_child;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, Shape, TextureId};
use in_child::in_child;
use made_app::isolated_render::set_program;
use made_app::remote_workspace::NEEDS_UPDATED_HELPER;
use made_app::rendered_images::{
    root_reader, DocumentImages, Fetch, ImageFailure, ImageRequest, ImageService,
    DECODED_PER_DOCUMENT, DOWNLOADED_PER_DOCUMENT, FETCHES, IMAGES_PER_DOCUMENT, UPLOAD_PER_FRAME,
};
use made_app::rendered_view::{
    ImageLook, MarkupKind, PaintedImage, RenderedParams, RenderedView, FRAME_TEXT,
};
use made_app::theme;
use made_explorer::paths::PathGuard;
use made_explorer::root_switch::RootGeneration;
use made_platform::image_fetch::{FetchError, Fetched};
use resvg::tiny_skia;

const MIB: u64 = 1024 * 1024;
const WAIT: Duration = Duration::from_secs(60);
const NOTE: &str = "Some images were not loaded.";

// ── A fake network ──────────────────────────────────────────────────────────

#[derive(Clone)]
enum Reply {
    Bytes(Vec<u8>),
    /// Costs this much more than the body.
    Costs(Vec<u8>, u64),
    Fails(FetchError, u64),
    /// Receives this much more than its budget, then stops.
    Overshoots(u64),
}

#[derive(Default)]
struct Network {
    replies: Mutex<HashMap<String, Reply>>,
    calls: Mutex<Vec<(String, u64)>>,
    flying: AtomicUsize,
    peak: AtomicUsize,
    /// Budgets of the fetches in flight and bytes of the ended ones.
    promised: Mutex<u64>,
    most_promised: Mutex<u64>,
    /// How long each fetch takes.
    delay: Duration,
    /// While held, fetches wait.
    held: Mutex<bool>,
    released: Condvar,
}

impl Network {
    fn new() -> Arc<Self> {
        Arc::default()
    }

    fn with(self: Arc<Self>, url: &str, reply: Reply) -> Arc<Self> {
        self.set(url, reply);
        self
    }

    fn set(&self, url: &str, reply: Reply) {
        self.replies.lock().unwrap().insert(url.to_owned(), reply);
    }

    fn hold(&self) {
        *self.held.lock().unwrap() = true;
    }

    fn release(&self) {
        *self.held.lock().unwrap() = false;
        self.released.notify_all();
    }

    fn calls(&self) -> Vec<(String, u64)> {
        self.calls.lock().unwrap().clone()
    }

    fn urls(&self) -> Vec<String> {
        self.calls().into_iter().map(|(url, _)| url).collect()
    }

    fn wait_for_calls(&self, count: usize) {
        let deadline = Instant::now() + WAIT;
        while self.calls.lock().unwrap().len() < count {
            assert!(Instant::now() < deadline, "{:?}", self.calls());
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Fetch for Network {
    fn fetch(&self, url: &str, budget: u64) -> Fetched {
        self.calls.lock().unwrap().push((url.to_owned(), budget));
        let now = self.flying.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        {
            let mut promised = self.promised.lock().unwrap();
            *promised += budget;
            let mut most = self.most_promised.lock().unwrap();
            *most = (*most).max(*promised);
        }
        let mut held = self.held.lock().unwrap();
        while *held {
            let (guard, timeout) = self.released.wait_timeout(held, WAIT).unwrap();
            held = guard;
            assert!(!timeout.timed_out(), "a held fetch was never released");
        }
        drop(held);
        std::thread::sleep(self.delay);
        let reply = self.replies.lock().unwrap().get(url).cloned();
        let (downloaded, result) = match reply {
            Some(Reply::Bytes(bytes)) => (bytes.len() as u64, Ok(bytes)),
            Some(Reply::Costs(bytes, more)) => (bytes.len() as u64 + more, Ok(bytes)),
            Some(Reply::Fails(error, downloaded)) => (downloaded, Err(error)),
            Some(Reply::Overshoots(more)) => (budget + more, Err(FetchError::BudgetExceeded)),
            None => (0, Err(FetchError::Status(404))),
        };
        let (downloaded, result) = match result {
            Ok(_) if downloaded > budget => (budget, Err(FetchError::BudgetExceeded)),
            result => (downloaded, result),
        };
        *self.promised.lock().unwrap() -= budget.saturating_sub(downloaded);
        self.flying.fetch_sub(1, Ordering::SeqCst);
        Fetched { downloaded, result }
    }
}

// ── A document ──────────────────────────────────────────────────────────────

struct Bench {
    ctx: egui::Context,
    view: RenderedView,
    width: f32,
    height: f32,
    time: f64,
    last_repaint_delay: Duration,
    texts: Vec<(String, Rect)>,
    lines: usize,
    meshes: Vec<(TextureId, Rect)>,
    textures: HashMap<TextureId, egui::ColorImage>,
}

impl Bench {
    /// `source` as the file `document`, inside `root`.
    fn open(service: &Arc<ImageService>, root: &Path, document: &str, source: &str) -> Self {
        let mut bench = Self::unpainted(service, root, document, source);
        bench.settle();
        bench
    }

    fn unpainted(service: &Arc<ImageService>, root: &Path, document: &str, source: &str) -> Self {
        set_program(env!("CARGO_BIN_EXE_made-app").into());
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let guard = PathGuard::new(root).unwrap();
        let document = guard.root().join(document);
        let kind = MarkupKind::of_path(&document).unwrap_or(MarkupKind::Markdown);
        let mut view = RenderedView::new(kind);
        view.set_debounce(Duration::ZERO);
        view.set_images(DocumentImages::new(
            Arc::clone(service),
            root_reader(guard, document),
        ));
        view.set_source(source, RootGeneration::INITIAL);
        Self {
            ctx,
            view,
            width: 900.0,
            height: 700.0,
            time: 0.0,
            last_repaint_delay: Duration::MAX,
            texts: Vec::new(),
            lines: 0,
            meshes: Vec::new(),
            textures: HashMap::new(),
        }
    }

    fn frame(&mut self) {
        self.frame_with(Vec::new());
    }

    /// Run frames until `check` holds: how long an animation takes to go on
    /// depends on how busy the computer is.
    fn frame_until(&mut self, what: &str, check: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.frame();
            if check(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn frame_with(&mut self, events: Vec<egui::Event>) {
        self.time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(self.width, self.height),
            )),
            time: Some(self.time),
            events,
            max_texture_side: Some(8192),
            ..Default::default()
        };
        let mut output = self.ctx.run_ui(raw, |ui| {
            self.view.ui(ui, &RenderedParams::default());
        });
        self.last_repaint_delay = output
            .viewport_output
            .values()
            .map(|vp| vp.repaint_delay)
            .min()
            .unwrap_or(Duration::MAX);
        for (id, deltas) in output.textures_delta.set.drain() {
            for delta in deltas {
                let egui::ImageData::Color(image) = delta.image;
                if delta.pos.is_none() {
                    self.textures.insert(id, image.as_ref().clone());
                }
            }
        }
        for id in output.textures_delta.free.drain() {
            self.textures.remove(&id);
        }
        self.texts.clear();
        self.meshes.clear();
        self.lines = 0;
        for clipped in &output.shapes {
            let images = self.meshes.len();
            self.visit(&clipped.shape);
            for (_, rect) in &mut self.meshes[images..] {
                *rect = rect.intersect(clipped.clip_rect);
            }
        }
    }

    fn visit(&mut self, shape: &Shape) {
        match shape {
            Shape::Vec(shapes) => {
                for shape in shapes {
                    self.visit(shape);
                }
            }
            Shape::Text(text) => self.texts.push((
                text.galley.job.text.clone(),
                text.galley.rect.translate(text.pos.to_vec2()),
            )),
            Shape::LineSegment { .. } => self.lines += 1,
            Shape::Mesh(mesh) => self.meshes.push((mesh.texture_id, mesh.calc_bounds())),
            _ => {}
        }
    }

    /// Frames until the document is parsed and shown.
    fn parse(&mut self) {
        let deadline = Instant::now() + WAIT;
        loop {
            self.frame();
            if self.view.document().is_some() && !self.view.is_parsing() {
                break;
            }
            assert!(Instant::now() < deadline, "the parse did not finish");
            std::thread::sleep(Duration::from_millis(2));
        }
        self.frame();
    }

    /// Frames until nothing is parsed, loaded or uploaded any more.
    fn settle(&mut self) {
        self.parse();
        let deadline = Instant::now() + WAIT;
        let mut quiet = 0;
        while quiet < 4 {
            self.frame();
            if self.images().is_loading() {
                quiet = 0;
                std::thread::sleep(Duration::from_millis(1));
            } else {
                quiet += 1;
            }
            assert!(Instant::now() < deadline, "{:?}", self.images());
        }
    }

    fn images(&self) -> &DocumentImages {
        self.view.images().unwrap()
    }

    fn painted(&self) -> Vec<PaintedImage> {
        self.view.painted_images().to_vec()
    }

    fn shown(&self) -> Vec<(Rect, TextureId)> {
        self.painted()
            .into_iter()
            .filter_map(|image| match image.look {
                ImageLook::Shown(texture) => Some((image.rect, texture)),
                _ => None,
            })
            .collect()
    }

    fn broken(&self) -> usize {
        self.painted()
            .iter()
            .filter(|image| image.look == ImageLook::Broken)
            .count()
    }

    fn pixels(&self, texture: TextureId) -> &egui::ColorImage {
        &self.textures[&texture]
    }

    fn has_text(&self, needle: &str) -> bool {
        self.texts.iter().any(|(text, _)| text.contains(needle))
    }

    fn text_rect(&self, needle: &str) -> Rect {
        self.texts
            .iter()
            .find(|(text, _)| text.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} is not painted"))
            .1
    }

    fn notes(&self) -> usize {
        self.texts.iter().filter(|(text, _)| text == NOTE).count()
    }

    fn scroll(&mut self, by: f32) {
        let at = Pos2::new(self.width / 2.0, self.height / 2.0);
        self.frame_with(vec![egui::Event::PointerMoved(at), wheel(by)]);
        // Until the scroll comes to rest.
        let mut rest = 0;
        while rest < 8 {
            let before = self.view.scroll_offset();
            self.frame();
            rest = if self.view.scroll_offset() == before {
                rest + 1
            } else {
                0
            };
        }
    }

    /// The painted texts of lines of the document, by name.
    fn line_tops(&self) -> Vec<(String, f32)> {
        self.texts
            .iter()
            .filter(|(text, _)| text.contains(" line "))
            .map(|(text, rect)| (text.clone(), rect.top()))
            .collect()
    }
}

fn wheel(by: f32) -> egui::Event {
    egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -by),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    }
}

// ── Pictures ────────────────────────────────────────────────────────────────

fn png_of(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let mut pixmap = tiny_skia::Pixmap::new(width, height).unwrap();
    let [r, g, b, a] = color;
    pixmap.fill(tiny_skia::Color::from_rgba8(r, g, b, a));
    pixmap.encode_png().unwrap()
}

fn png(width: u32, height: u32) -> Vec<u8> {
    png_of(width, height, [200, 40, 40, 255])
}

/// A PNG header that declares a size, and nothing to decode.
fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = png(1, 1);
    bytes[16..20].copy_from_slice(&width.to_be_bytes());
    bytes[20..24].copy_from_slice(&height.to_be_bytes());
    let crc = crc32(&bytes[12..29]);
    bytes[29..33].copy_from_slice(&crc.to_be_bytes());
    bytes
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0_u32, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
            (crc >> 1) ^ (0xedb8_8320 & (0_u32.wrapping_sub(crc & 1)))
        })
    })
}

fn svg(width: u32, height: u32) -> Vec<u8> {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\">\
         <rect width=\"{width}\" height=\"{height}\" fill=\"#2266aa\"/></svg>"
    )
    .into_bytes()
}

/// An SVG of exactly `bytes` bytes.
fn heavy_svg(bytes: u64) -> Vec<u8> {
    let mut svg = svg(8, 8);
    let pad = bytes as usize - svg.len() - "<!---->".len();
    svg.extend(format!("<!--{}-->", "x".repeat(pad)).into_bytes());
    svg
}

fn badge(text: &str) -> Vec<u8> {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"96\" height=\"20\" role=\"img\">\
         <rect width=\"96\" height=\"20\" rx=\"3\" fill=\"#004400\"/>\
         <g fill=\"#fff\" font-family=\"Verdana,Geneva,DejaVu Sans,sans-serif\" \
         text-rendering=\"geometricPrecision\" font-size=\"110\">\
         <text x=\"100\" y=\"140\" transform=\"scale(.1)\">{text}</text></g></svg>"
    )
    .into_bytes()
}

fn base64(bytes: &[u8]) -> String {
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

fn root() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn write(root: &Path, name: &str, bytes: &[u8]) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// A service whose network is never asked.
fn offline() -> (Arc<ImageService>, Arc<Network>) {
    let network = Network::new();
    (ImageService::new(network.clone()), network)
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.6
}

// ── Scenario: local relative image ──────────────────────────────────────────

#[test]
fn local_relative_and_root_relative_images_resolve_and_decode_percent_names() {
    let root = root();
    write(root.path(), "docs/img/logo.png", &png(31, 17));
    write(root.path(), "assets/a.png", &png(47, 23));
    write(root.path(), "docs/img/logo dark.png", &png(53, 29));
    let (service, network) = offline();
    let bench = Bench::open(
        &service,
        root.path(),
        "docs/guide.md",
        "![Logo](img/logo.png)\n\n![Root](/assets/a.png?raw=true#x)\n\n<img src=\"img/logo%20dark.png\">\n",
    );
    let sizes: Vec<egui::Vec2> = bench.shown().iter().map(|(rect, _)| rect.size()).collect();
    assert_eq!(
        sizes,
        [
            egui::vec2(31.0, 17.0),
            egui::vec2(47.0, 23.0),
            egui::vec2(53.0, 29.0)
        ]
    );
    let (_, texture) = bench.shown()[0];
    assert_eq!(bench.pixels(texture).size, [31, 17]);
    assert_eq!(
        bench.pixels(texture).pixels[0],
        Color32::from_rgb(200, 40, 40)
    );
    assert!(bench.meshes.iter().any(|(id, _)| *id == texture), "painted");
    assert!(network.calls().is_empty());
}

#[test]
fn a_local_image_is_recognized_by_its_content_and_not_by_its_name() {
    let root = root();
    write(root.path(), "badge", &png(20, 20));
    write(root.path(), "logo.php", &svg(30, 30));
    write(root.path(), "wrong.jpg", &png(40, 40));
    write(root.path(), "text.png", b"<html><svg></svg></html>");
    write(root.path(), "truncated.png", &png(64, 64)[..60]);
    let (service, _) = offline();
    let bench = Bench::open(
        &service,
        root.path(),
        "a.md",
        "![a](badge)\n\n![b](logo.php)\n\n![c](wrong.jpg)\n\n![d](text.png)\n\n![e](truncated.png)\n\n![f](huge.png)\n",
    );
    assert_eq!(bench.shown().len(), 3);
    assert_eq!(
        bench.images().failures(),
        [
            ImageFailure::NotAnImage,
            ImageFailure::Broken,
            ImageFailure::Missing
        ]
    );
}

// ── Scenario: image outside the root is refused ─────────────────────────────

#[test]
fn images_outside_the_root_are_refused_with_alternative_text_and_a_broken_mark() {
    let base = root();
    let root = base.path().join("root");
    fs::create_dir_all(root.join("docs")).unwrap();
    write(base.path(), "outside.png", &png(10, 10));
    #[cfg(unix)]
    std::os::unix::fs::symlink(base.path().join("outside.png"), root.join("docs/link.png"))
        .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(base.path(), root.join("docs/up")).unwrap();
    let (service, network) = offline();
    let source = "Before\n\n![climb alt](../../outside.png)\n\n![encoded alt](%2e%2e/%2E%2E/outside.png)\n\n\
                  ![link alt](link.png)\n\n![folder link alt](up/outside.png)\n\n![file alt](file:///etc/hosts)\n\n\
                  <img src=\"C:\\Windows\\x.png\" alt=\"drive alt\">\n\n<img src=\"javascript:alert(1)\" alt=\"script alt\">\n\n\
                  <img src=\"//host/a.png\" alt=\"host alt\">\n\n![gone alt](gone.png)\n\n![absolute alt](/etc/hosts)\n\nAfter\n";
    let bench = Bench::open(&service, &root, "docs/guide.md", source);
    for alt in [
        "climb alt",
        "encoded alt",
        "link alt",
        "folder link alt",
        "file alt",
        "drive alt",
        "script alt",
        "host alt",
        "gone alt",
        "absolute alt",
    ] {
        assert!(bench.has_text(alt), "{alt}");
    }
    assert!(bench.shown().is_empty());
    assert_eq!(bench.broken(), 10);
    // The mark: a crack of three strokes each.
    assert!(bench.lines >= 30, "{}", bench.lines);
    assert!(bench.has_text("Before") && bench.has_text("After"));
    assert!(network.calls().is_empty(), "{:?}", network.calls());
    let failures = bench.images().failures();
    assert_eq!(
        failures[..2],
        [ImageFailure::OutsideRoot, ImageFailure::OutsideRoot]
    );
    assert!(failures[4..]
        .iter()
        .all(|failure| *failure == ImageFailure::Missing));
    #[cfg(unix)]
    assert_eq!(
        failures[2..4],
        [ImageFailure::OutsideRoot, ImageFailure::OutsideRoot]
    );
    assert_eq!(bench.notes(), 0, "a refused image is no budget");
}

#[test]
#[cfg(unix)]
fn an_entry_that_is_no_regular_file_is_refused_without_blocking() {
    let root = root();
    fs::create_dir_all(root.path().join("folder.png")).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(root.path().join("pipe.png"))
        .status()
        .unwrap();
    assert!(made.success());
    std::os::unix::fs::symlink(
        root.path().join("pipe.png"),
        root.path().join("to-pipe.png"),
    )
    .unwrap();
    fs::File::create(root.path().join("huge.png"))
        .unwrap()
        .set_len(16 * MIB + 1)
        .unwrap();
    write(root.path(), "fine.png", &png(9, 9));
    let (service, _) = offline();
    let bench = Bench::open(
        &service,
        root.path(),
        "a.md",
        "![a](folder.png) ![b](pipe.png) ![c](to-pipe.png) ![d](huge.png) ![e](fine.png)\n",
    );
    assert_eq!(
        bench.images().failures(),
        [
            ImageFailure::Unreadable,
            ImageFailure::Unreadable,
            ImageFailure::Unreadable,
            ImageFailure::TooLarge
        ]
    );
    assert_eq!(bench.shown().len(), 1);
}

// ── data: URLs ──────────────────────────────────────────────────────────────

#[test]
fn data_urls_are_decoded_only_for_image_types_and_by_their_content() {
    let root = root();
    let (service, network) = offline();
    let encoded = base64(&png(12, 14));
    let svg = "%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='21'%20height='22'/%3E";
    let source = format!(
        "<img src=\"data:image/png;base64,{encoded}\" alt=\"one\">\n\n\
         <img src=\"data:image/svg+xml,{svg}\" alt=\"two\">\n\n\
         <img src=\"data:image/jpeg;base64,{encoded}\" alt=\"three\">\n\n\
         <img src=\"data:text/html;base64,{encoded}\" alt=\"html alt\">\n\n\
         <img src=\"data:image/png;base64,****\" alt=\"bad alt\">\n\n\
         <img src=\"data:image/png,hello\" alt=\"text alt\">\n\n\
         <img src=\"data:image/png\" alt=\"none alt\">\n"
    );
    let bench = Bench::open(&service, root.path(), "a.md", &source);
    let sizes: Vec<egui::Vec2> = bench.shown().iter().map(|(rect, _)| rect.size()).collect();
    assert_eq!(
        sizes,
        [
            egui::vec2(12.0, 14.0),
            egui::vec2(21.0, 22.0),
            egui::vec2(12.0, 14.0)
        ]
    );
    for alt in ["html alt", "bad alt", "text alt", "none alt"] {
        assert!(bench.has_text(alt), "{alt}");
    }
    assert_eq!(
        bench.images().failures(),
        [
            ImageFailure::InvalidData,
            ImageFailure::NotAnImage,
            ImageFailure::InvalidData
        ]
    );
    assert!(network.calls().is_empty());
}

// ── Scenario: remote badge images load automatically ────────────────────────

const BADGES: &str = "[![build](https://img.shields.io/a.svg)](https://example.com) ![b](https://img.shields.io/b.svg) ![c](https://img.shields.io/c.svg)\n\n![shot](http://example.com/shot.png)\n";

fn badge_network() -> Arc<Network> {
    Network::new()
        .with(
            "https://img.shields.io/a.svg",
            Reply::Bytes(badge("passing")),
        )
        .with("https://img.shields.io/b.svg", Reply::Bytes(badge("v1.2")))
        .with("https://img.shields.io/c.svg", Reply::Bytes(badge("MIT")))
        .with("http://example.com/shot.png", Reply::Bytes(png(64, 48)))
}

#[test]
fn remote_badges_load_without_a_prompt_and_another_document_reuses_them() {
    let root = root();
    let network = badge_network();
    let service = ImageService::new(network.clone());
    let bench = Bench::open(&service, root.path(), "README.md", BADGES);
    assert_eq!(bench.shown().len(), 4);
    assert_eq!(network.calls().len(), 4);
    let downloaded = bench.images().stats().downloaded_bytes;
    assert!(downloaded > 0);
    let stats = bench.images().stats();
    assert!(stats.drawing > Duration::ZERO, "drawing is counted");
    assert_eq!(stats.failed_drawing, Duration::ZERO);
    // The text of the badges is drawn, with the bundled fonts.
    for (rect, texture) in &bench.shown()[..3] {
        assert_eq!(rect.size(), egui::vec2(96.0, 20.0));
        let light = bench
            .pixels(*texture)
            .pixels
            .iter()
            .filter(|pixel| pixel.r() > 200 && pixel.b() > 200)
            .count();
        assert!(light > 10, "{light} pixels of text");
    }
    // Badges of one paragraph share a line.
    assert!(close(bench.shown()[0].0.top(), bench.shown()[2].0.top()));
    // The same document again, while the first is open and after it closed.
    let again = Bench::open(&service, root.path(), "README.md", BADGES);
    drop(bench);
    let third = Bench::open(&service, root.path(), "other/README.md", BADGES);
    for bench in [&again, &third] {
        assert_eq!(bench.shown().len(), 4);
        assert_eq!(bench.images().stats().downloaded_bytes, 0, "from the cache");
    }
    assert_eq!(network.calls().len(), 4, "no new request");
}

#[test]
fn two_documents_that_open_together_request_an_image_once() {
    let root = root();
    let network = badge_network();
    let service = ImageService::new(network.clone());
    network.hold();
    let mut first = Bench::unpainted(&service, root.path(), "a.md", BADGES);
    let mut second = Bench::unpainted(&service, root.path(), "b.md", BADGES);
    first.parse();
    second.parse();
    network.wait_for_calls(3);
    network.release();
    first.settle();
    second.settle();
    assert_eq!(first.shown().len(), 4);
    assert_eq!(second.shown().len(), 4);
    assert_eq!(network.calls().len(), 4);
}

// ── Scenarios: private addresses, redirects, huge and invalid images ────────

/// The fetcher of the app, whose refusals need no network.
struct Platform;

impl Fetch for Platform {
    fn fetch(&self, url: &str, budget: u64) -> Fetched {
        made_platform::image_fetch::fetch(url, budget)
    }
}

#[test]
fn remote_images_of_private_addresses_are_refused_by_the_fetcher_of_the_app() {
    let root = root();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let urls = [
        format!("http://127.0.0.1:{port}/a.png"),
        format!("http://localhost:{port}/a.png"),
        "http://169.254.169.254/latest".to_owned(),
        "http://10.0.0.5/a.png".to_owned(),
        "http://100.64.0.1/a.png".to_owned(),
        "http://198.18.0.1/a.png".to_owned(),
        "http://[::1]/a.png".to_owned(),
        "http://[::ffff:192.168.1.1]/a.png".to_owned(),
        "http://[64:ff9b::a00:1]/a.png".to_owned(),
        "http://[2002:c0a8:101::1]/a.png".to_owned(),
        "http://[fc00::1]/a.png".to_owned(),
    ];
    let source: String = urls
        .iter()
        .enumerate()
        .map(|(at, url)| format!("<img src=\"{url}\" alt=\"alt {at}.\">\n\n"))
        .collect::<String>()
        + "After\n";
    let service = ImageService::new(Arc::new(Platform));
    let bench = Bench::open(&service, root.path(), "a.md", &source);
    assert!(bench.shown().is_empty());
    for (at, url) in urls.iter().enumerate() {
        assert!(bench.has_text(&format!("alt {at}.")), "{url}");
    }
    assert!(bench.has_text("After"));
    assert_eq!(
        bench.images().failures(),
        vec![ImageFailure::Fetch(FetchError::AddressRefused); urls.len()]
    );
    assert!(listener.accept().is_err(), "nothing connected");
}

#[test]
fn a_url_that_may_not_be_requested_reaches_no_worker() {
    let root = root();
    let (service, network) = offline();
    let long = format!("https://example.com/{}", "a".repeat(2048));
    let source = format!(
        "<img src=\"https://user@example.com/a.png\" alt=\"user\">\n\n\
         <img src=\"https://exa\nmple.com/a.png\" alt=\"line\">\n\n\
         <img src=\"https://example.com/a b.png\" alt=\"space\">\n\n\
         <img src=\"https://example.com/\u{202e}gnp.a\" alt=\"bidi\">\n\n\
         <img src=\"https://example.com:25/a.png\" alt=\"port\">\n\n\
         <img src=\"{long}\" alt=\"long\">\n\n\
         <img src=\"ftp://example.com/a.png\" alt=\"ftp\">\n\
         <img src=\" https://example.com/fine.svg#part\">\n"
    );
    network.set("https://example.com/fine.svg", Reply::Bytes(svg(8, 8)));
    let bench = Bench::open(&service, root.path(), "a.html", &source);
    // The fragment is never sent.
    assert_eq!(network.urls(), ["https://example.com/fine.svg"]);
    assert_eq!(bench.shown().len(), 1);
    for alt in ["user", "line", "space", "bidi", "port", "long", "ftp"] {
        assert!(bench.has_text(alt), "{alt}");
    }
}

#[test]
fn every_way_a_fetch_fails_shows_alternative_text_and_the_rest_renders() {
    let root = root();
    let failures = [
        FetchError::TooManyRedirects,
        FetchError::RedirectRefused("another scheme"),
        FetchError::RedirectRefused("to http"),
        FetchError::RedirectLoop,
        FetchError::AddressRefused,
        FetchError::PortRefused(25),
        FetchError::TooLarge,
        FetchError::Timeout,
        FetchError::Status(404),
    ];
    let network = Network::new();
    let mut source = String::new();
    for (at, failure) in failures.iter().enumerate() {
        let url = format!("https://example.com/{at}.png");
        network.set(&url, Reply::Fails(failure.clone(), 100));
        source += &format!("<img src=\"{url}\" alt=\"alt {at}.\">\n\n");
    }
    for (name, bytes) in [
        ("huge", png_header(100_000, 100_000)),
        (
            "html",
            b"<!doctype html><html><body><svg></svg></body></html>".to_vec(),
        ),
        ("junk", vec![7; 400]),
        ("empty", Vec::new()),
        ("valid", png(24, 24)),
    ] {
        let url = format!("https://example.com/{name}");
        network.set(&url, Reply::Bytes(bytes));
        source += &format!("<img src=\"{url}\" alt=\"alt {name}.\">\n\n");
    }
    source += "<img src=\"data:text/html,hi\" alt=\"alt data.\">\n\nAfter\n";
    let service = ImageService::new(network.clone());
    let bench = Bench::open(&service, root.path(), "a.md", &source);
    for at in 0..failures.len() {
        assert!(bench.has_text(&format!("alt {at}.")));
    }
    for name in ["huge", "html", "junk", "empty", "data"] {
        assert!(bench.has_text(&format!("alt {name}.")), "{name}");
    }
    assert!(bench.has_text("After"));
    assert_eq!(bench.shown().len(), 1, "the valid one loads");
    let mut expected: Vec<ImageFailure> =
        failures.iter().cloned().map(ImageFailure::Fetch).collect();
    expected.extend([
        ImageFailure::Broken,
        ImageFailure::NotAnImage,
        ImageFailure::NotAnImage,
        ImageFailure::NotAnImage,
    ]);
    assert_eq!(bench.images().failures(), expected);
    // What failed is downloaded too.
    assert!(bench.images().stats().downloaded_bytes >= 900);
}

#[test]
fn frames_do_nothing_for_images_while_they_are_fetched() {
    let root = root();
    let network = badge_network();
    let service = ImageService::new(network.clone());
    network.hold();
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", BADGES);
    bench.parse();
    network.wait_for_calls(3);
    for _ in 0..30 {
        bench.frame();
        let stats = bench.images().stats();
        assert_eq!((stats.uploads, stats.uploaded_bytes), (0, 0));
        assert_eq!(bench.view.stats().text_laid_out, 0);
        assert_eq!(stats.waiting, 4);
        assert_eq!(bench.painted().len(), 4, "their places are kept");
        assert!(bench.has_text("shot"), "with the alternative text");
        assert_eq!(bench.broken(), 0);
    }
    assert_eq!(network.calls().len(), 3);
    network.release();
    bench.settle();
    assert_eq!(bench.shown().len(), 4);
}

// ── Scenario: offline rendering ─────────────────────────────────────────────

#[test]
fn offline_images_load_after_refresh() {
    let root = root();
    let network = Network::new();
    for url in [
        "https://img.shields.io/a.svg",
        "https://img.shields.io/b.svg",
        "https://img.shields.io/c.svg",
        "http://example.com/shot.png",
    ] {
        let error = FetchError::Resolve("no answer");
        network.set(url, Reply::Fails(error, 0));
    }
    let service = ImageService::new(network.clone());
    let source = format!("{BADGES}\n![local](later.png)\n\nText\n");
    let mut bench = Bench::open(&service, root.path(), "a.md", &source);
    assert!(bench.has_text("Text") && bench.has_text("shot") && bench.has_text("local"));
    assert_eq!(bench.broken(), 5);
    // Nothing is retried on its own.
    for _ in 0..20 {
        bench.frame();
    }
    assert_eq!(network.calls().len(), 4);
    for (url, bytes) in [
        ("https://img.shields.io/a.svg", badge("a")),
        ("https://img.shields.io/b.svg", badge("b")),
        ("https://img.shields.io/c.svg", badge("c")),
        ("http://example.com/shot.png", png(64, 48)),
    ] {
        network.set(url, Reply::Bytes(bytes));
    }
    write(root.path(), "later.png", &png(5, 5));
    assert!(bench.view.refresh_images());
    bench.settle();
    assert_eq!(bench.shown().len(), 5);
    assert_eq!(network.calls().len(), 8);
    // What is shown is not asked for again.
    assert!(!bench.view.refresh_images());
    bench.settle();
    assert_eq!(network.calls().len(), 8);
}

// ── Scenario: image limits per document ─────────────────────────────────────

fn remote_images(count: usize, side: u32) -> String {
    (0..count)
        .map(|at| {
            format!("<img src=\"https://example.com/{at}.svg\" alt=\"alt {at}.\" width=\"{side}\" height=\"{side}\">\n")
        })
        .collect()
}

#[test]
fn a_document_loads_at_most_256_images_and_says_so_once() {
    let root = root();
    let network = Network::new();
    for at in 0..300 {
        let url = format!("https://example.com/{at}.svg");
        network.set(&url, Reply::Bytes(svg(8, 8)));
    }
    let service = ImageService::new(network.clone());
    let bench = Bench::open(&service, root.path(), "a.md", &remote_images(300, 8));
    assert_eq!(network.calls().len(), IMAGES_PER_DOCUMENT);
    assert_eq!(bench.shown().len(), IMAGES_PER_DOCUMENT);
    assert_eq!(bench.broken(), 300 - IMAGES_PER_DOCUMENT);
    assert_eq!(bench.notes(), 1);
    // The note covers nothing of the document.
    let note = bench.text_rect(NOTE);
    assert!(bench
        .painted()
        .iter()
        .all(|image| image.rect.bottom() < note.top()));
    let tall = Bench::open(&service, root.path(), "c.md", &remote_images(300, 60));
    let note = tall.text_rect(NOTE);
    assert!(tall.meshes.len() > 100, "{}", tall.meshes.len());
    assert!(tall
        .meshes
        .iter()
        .all(|(_, rect)| rect.bottom() < note.top()));
    // Every image of it came from the first 256, in document order.
    assert!(bench.painted()[..IMAGES_PER_DOCUMENT]
        .iter()
        .all(|image| matches!(image.look, ImageLook::Shown(_))));
    // An image used twice counts once.
    let source = "![a](https://example.com/0.svg)\n".repeat(300);
    let again = Bench::open(&service, root.path(), "b.md", &source);
    assert_eq!(again.notes(), 0);
    assert_eq!(again.images().stats().ready, 1);
}

#[test]
fn a_document_downloads_at_most_64_mib_and_the_next_one_has_its_own_budget() {
    let root = root();
    let network = Network::new();
    let heavy = heavy_svg(2 * MIB);
    for at in 0..40 {
        let url = format!("https://example.com/{at}.svg");
        network.set(&url, Reply::Bytes(heavy.clone()));
    }
    let service = ImageService::new(network.clone());
    let mut bench = Bench::open(&service, root.path(), "a.md", &remote_images(40, 16));
    let stats = bench.images().stats();
    assert_eq!(stats.downloaded_bytes, DOWNLOADED_PER_DOCUMENT);
    assert_eq!(stats.ready, 32, "{stats:?}");
    assert_eq!(stats.withheld, 8);
    assert_eq!(bench.broken(), 8);
    assert_eq!(bench.notes(), 1);
    assert!(bench.has_text("alt 39.") || bench.has_text("alt 3"));
    // At no moment were more bytes promised than the budget has.
    assert!(*network.most_promised.lock().unwrap() <= DOWNLOADED_PER_DOCUMENT);
    let calls = network.calls().len();
    assert_eq!(calls, 32);
    // Refresh gives no new budget.
    bench.view.refresh_images();
    bench.settle();
    assert_eq!(network.calls().len(), calls);
    // Another document reuses the 32 for nothing and downloads the rest.
    let next = Bench::open(&service, root.path(), "b.md", &remote_images(40, 16));
    assert_eq!(next.shown().len(), 40);
    assert_eq!(next.images().stats().downloaded_bytes, 16 * MIB);
    assert_eq!(next.notes(), 0);
}

#[test]
fn a_fetch_that_overshoots_spends_the_budget_and_never_wraps_it() {
    let root = root();
    let network = Network::new();
    for at in 0..12 {
        let url = format!("https://example.com/{at}.svg");
        network.set(&url, Reply::Overshoots(128 * 1024));
    }
    let service = ImageService::new(network.clone());
    let bench = Bench::open(&service, root.path(), "a.md", &remote_images(12, 16));
    let calls = network.calls();
    // Whole shares until what is left is less than one, which the last gets.
    assert_eq!(calls.len(), 4, "{calls:?}");
    let spent: u64 = calls.iter().map(|(_, budget)| budget + 128 * 1024).sum();
    let stats = bench.images().stats();
    assert_eq!(stats.downloaded_bytes, spent);
    assert!(spent <= DOWNLOADED_PER_DOCUMENT + 4 * 128 * 1024, "{spent}");
    assert!(calls[3].1 < calls[0].1, "{calls:?}");
    assert_eq!(stats.ready, 0);
    assert_eq!(stats.failed + stats.withheld, 12);
    assert_eq!(bench.notes(), 1);
    // The service still loads for others.
    network.set("https://example.com/0.svg", Reply::Bytes(svg(8, 8)));
    let next = Bench::open(&service, root.path(), "b.md", &remote_images(1, 8));
    assert_eq!(next.shown().len(), 1);
}

#[test]
fn headers_and_failed_fetches_count_as_downloaded() {
    let root = root();
    let network = Network::new()
        .with("https://example.com/0.svg", Reply::Costs(svg(8, 8), 5000))
        .with(
            "https://example.com/1.svg",
            Reply::Fails(FetchError::Status(500), 7000),
        );
    let service = ImageService::new(network);
    let bench = Bench::open(&service, root.path(), "a.md", &remote_images(2, 16));
    let body = svg(8, 8).len() as u64;
    assert_eq!(bench.images().stats().downloaded_bytes, body + 12_000);
}

#[test]
fn a_reservation_waits_for_the_fetches_in_flight_instead_of_failing() {
    let root = root();
    let network = Network::new();
    for at in 0..6 {
        let url = format!("https://example.com/{at}.svg");
        network.set(&url, Reply::Bytes(heavy_svg(10 * MIB)));
    }
    let service = ImageService::new(network.clone());
    let bench = Bench::open(&service, root.path(), "a.md", &remote_images(6, 16));
    // 60 MiB fit, however little of its share each one used.
    assert_eq!(bench.shown().len(), 6, "{:?}", bench.images());
    assert_eq!(bench.notes(), 0);
    assert!(*network.most_promised.lock().unwrap() <= DOWNLOADED_PER_DOCUMENT);
}

#[test]
fn large_images_are_retained_at_their_displayed_size() {
    let root = root();
    for at in 0..20 {
        let side = if at < 3 { 4000 } else { 900 };
        write(root.path(), &format!("{at}.png"), &png(side, side));
    }
    let source: String = (0..20)
        .map(|at| format!("<img src=\"{at}.png\" width=\"400\">\n"))
        .collect();
    let (service, _) = offline();
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
    bench.height = 5000.0;
    bench.settle();
    let shown = bench.shown();
    assert_eq!(shown.len(), 20, "{:?}", bench.images());
    for (rect, texture) in &shown {
        assert_eq!(rect.size(), egui::vec2(400.0, 400.0));
        assert_eq!(bench.pixels(*texture).size, [400, 400]);
    }
    let stats = bench.images().stats();
    assert_eq!(stats.retained_bytes, 20 * 400 * 400 * 4);
    assert_eq!(stats.decoded_bytes, stats.retained_bytes);
    assert!(stats.decoded_bytes <= DECODED_PER_DOCUMENT);
    assert_eq!(bench.notes(), 0);
}

#[test]
fn no_image_is_retained_larger_than_2048_pixels_or_than_it_is() {
    let root = root();
    write(root.path(), "wide.png", &png(4000, 1000));
    write(root.path(), "small.png", &png(30, 20));
    write(root.path(), "drawing.svg", &svg(40, 30));
    let (service, _) = offline();
    let source = "![w](wide.png)\n\n![s](small.png)\n\n<img src=\"drawing.svg\" width=\"800\">\n\n<img src=\"small.png\" width=\"300\">\n";
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", source);
    bench.height = 2500.0;
    bench.ctx.set_pixels_per_point(3.0);
    bench.settle();
    let column = bench.view.content_rect().width();
    let wide = bench.shown()[0];
    assert!(close(wide.0.width(), column) && close(wide.0.height(), column / 4.0));
    assert_eq!(
        bench.images().retained_sizes(),
        [[2048, 512], [30, 20], [2048, 1536]]
    );
}

#[test]
fn decoded_memory_stays_within_the_budget() {
    let root = root();
    let source: String = (0..20)
        .map(|at| {
            write(root.path(), &format!("{at}.svg"), &svg(2048, 2048));
            format!("<img src=\"{at}.svg\" alt=\"alt {at}.\">\n\n")
        })
        .collect();
    let (service, _) = offline();
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
    bench.height = 20_000.0;
    bench.ctx.set_pixels_per_point(3.0);
    bench.settle();
    let stats = bench.images().stats();
    assert_eq!(stats.ready, 16, "{stats:?}");
    assert_eq!(stats.withheld, 4);
    assert_eq!(stats.decoded_bytes, DECODED_PER_DOCUMENT);
    assert_eq!(bench.notes(), 1);
    // Images that leave the document give their memory back.
    bench.view.set_source("Nothing\n", RootGeneration::INITIAL);
    bench.settle();
    assert_eq!(bench.images().stats().decoded_bytes, 0);
    assert_eq!(bench.notes(), 0);
}

#[test]
fn an_image_is_decoded_again_from_the_cache_when_it_is_shown_larger() {
    let root = root();
    let network = Network::new().with("https://example.com/a.png", Reply::Bytes(png(800, 400)));
    let service = ImageService::new(network.clone());
    let source = "<img src=\"https://example.com/a.png\" width=\"100%\">\n";
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", source);
    bench.width = 300.0;
    bench.settle();
    let small = bench.images().retained_sizes()[0];
    assert_eq!(small, [bench.view.content_rect().width() as u32, small[1]]);
    bench.width = 900.0;
    bench.settle();
    assert_eq!(
        bench.images().retained_sizes(),
        [[800, 400]],
        "its own size at most"
    );
    assert_eq!(network.calls().len(), 1);
    let stats = bench.images().stats();
    assert_eq!(
        stats.decoded_bytes, stats.retained_bytes,
        "the old one is gone"
    );
    // Shown smaller, it is kept.
    bench.width = 300.0;
    bench.settle();
    assert_eq!(bench.images().retained_sizes(), [[800, 400]]);
}

// ── Sizes and alignment ─────────────────────────────────────────────────────

#[test]
fn sizes_and_alignment_come_from_the_attributes_with_the_aspect_kept() {
    let root = root();
    write(root.path(), "a.png", &png(200, 100));
    write(root.path(), "big.png", &png(2000, 1000));
    let (service, _) = offline();
    let mut bench = Bench::unpainted(
        &service,
        root.path(),
        "a.md",
        "<p align=\"center\"><img src=\"a.png\" width=\"128\" height=\"128\"></p>\n\n\
         <p><img src=\"a.png\" width=\"100\"></p>\n\n\
         <p><img src=\"a.png\" height=\"30\"></p>\n\n\
         <p><img src=\"a.png\" width=\"50%\" height=\"20\" align=\"right\"></p>\n\n\
         <p><img src=\"big.png\"></p>\n\n\
         <p><img src=\"a.png\" width=\"25%\"></p>\n",
    );
    bench.height = 1200.0;
    bench.settle();
    let column = bench.view.content_rect();
    let rects: Vec<Rect> = bench.shown().iter().map(|(rect, _)| *rect).collect();
    assert_eq!(rects.len(), 6);
    assert_eq!(rects[0].size(), egui::vec2(128.0, 128.0));
    assert!(close(rects[0].center().x, column.center().x));
    assert_eq!(rects[1].size(), egui::vec2(100.0, 50.0));
    assert_eq!(rects[2].size(), egui::vec2(60.0, 30.0));
    assert_eq!(rects[3].size(), egui::vec2(column.width() / 2.0, 20.0));
    assert!(close(rects[3].right(), column.right()));
    assert!(close(rects[4].width(), column.width()));
    assert!(close(rects[4].height(), column.width() / 2.0));
    assert!(close(rects[5].height(), column.width() / 8.0));
}

#[test]
fn an_image_in_a_table_cell_is_sized_and_its_column_follows() {
    let root = root();
    write(root.path(), "a.png", &png(220, 60));
    let (service, _) = offline();
    let bench = Bench::open(
        &service,
        root.path(),
        "a.md",
        "| a | b |\n|---|---|\n| ![x](a.png) | right |\n| text | more |\n",
    );
    let (rect, _) = bench.shown()[0];
    assert_eq!(rect.size(), egui::vec2(220.0, 60.0));
    assert!(bench.text_rect("right").left() >= rect.right());
    assert!(bench.text_rect("more").top() >= rect.bottom());
}

// ── The frame ───────────────────────────────────────────────────────────────

#[test]
fn a_frame_uploads_a_bounded_number_of_bytes() {
    let root = root();
    let source: String = (0..40)
        .map(|at| {
            write(root.path(), &format!("{at}.svg"), &svg(600, 600));
            format!("<img src=\"{at}.svg\" width=\"600\">\n\n")
        })
        .collect();
    let (service, _) = offline();
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
    bench.height = 30_000.0;
    bench.parse();
    // Everything is decoded before a frame looks.
    let deadline = Instant::now() + WAIT;
    while bench.images().stats().decoded_bytes < 40 * 600 * 600 * 4 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(200));
    let mut frames = 0;
    while bench.images().is_loading() {
        bench.frame();
        let stats = bench.images().stats();
        assert!(stats.uploaded_bytes <= UPLOAD_PER_FRAME, "{stats:?}");
        frames += usize::from(stats.uploads > 0);
        assert!(frames < 60);
    }
    // Two of 1.44 MB each fit in a frame.
    assert!((20..=22).contains(&frames), "{frames} frames");
    assert_eq!(bench.images().stats().ready, 40);
    bench.frame();
    assert_eq!(bench.images().stats().uploads, 0);
}

/// A dense document of 2 MiB: `unit` over and over.
fn dense(unit: impl Fn(usize) -> String) -> String {
    let mut source = String::new();
    let mut at = 0;
    while source.len() < 2 * MIB as usize - 200 {
        source += &unit(at);
        at += 1;
    }
    source
}

#[test]
fn no_frame_of_a_dense_image_document_does_more_than_its_share() {
    let root = root();
    for at in 0..40 {
        write(
            root.path(),
            &format!("i{at}.png"),
            &png(40 + at, 20 + 2 * at),
        );
    }
    let shapes = [
        ("images", dense(|at| format!("![alt {at}](i{at}.png) "))),
        (
            "one image",
            dense(|at| format!("![alt {at}](i{}.png)\n\n", at % 3)),
        ),
        (
            "table",
            "| a | b | c | d |\n|---|---|---|---|\n".to_owned()
                + &dense(|at| {
                    format!(
                        "| ![x](i{}.png) | text {at} | ![y](i{at}.png) | ![z](none{at}.png) |\n",
                        at % 40
                    )
                }),
        ),
        (
            "wide table",
            format!("|{}\n|{}\n", " h |".repeat(60), "---|".repeat(60))
                + &dense(|at| format!("|{}\n", format!(" ![x](i{}.png) |", at % 40).repeat(60))),
        ),
        (
            "web",
            dense(|at| format!("<img src=\"https://example.com/{at}.svg\" width=\"9\">\n")),
        ),
    ];
    for (shape, source) in shapes {
        let (service, network) = offline();
        let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
        bench.parse();
        let mut slowest = Duration::ZERO;
        for frame in 0..160 {
            let started = Instant::now();
            if frame % 8 == 7 {
                bench.frame_with(vec![wheel(900.0)]);
            } else {
                bench.frame();
            }
            slowest = slowest.max(started.elapsed());
            std::thread::sleep(Duration::from_millis(2));
            let stats = bench.view.stats();
            // A row that alone is over the share of a frame is the only one.
            assert!(
                stats.text_laid_out <= FRAME_TEXT || stats.blocks_measured_last_frame == 1,
                "{shape}: {stats:?}"
            );
            assert!(stats.blocks_painted <= 60, "{shape}: {stats:?}");
            let images = bench.images().stats();
            assert!(
                images.uploaded_bytes <= UPLOAD_PER_FRAME,
                "{shape}: {images:?}"
            );
            let asked = images.ready + images.waiting + images.failed + images.withheld;
            assert!(asked <= IMAGES_PER_DOCUMENT, "{shape}: {images:?}");
            assert!(
                bench.painted().len() <= 4000,
                "{shape}: {}",
                bench.painted().len()
            );
        }
        assert!(network.calls().len() <= IMAGES_PER_DOCUMENT);
        eprintln!(
            "{shape}: slowest frame {slowest:?}, {:?}",
            bench.images().stats()
        );
    }
}

#[test]
fn an_image_is_asked_for_when_it_is_laid_out() {
    let root = root();
    let network = badge_network();
    let service = ImageService::new(network.clone());
    let filler = "text\n\n".repeat(400);
    let source = format!(
        "![a](https://img.shields.io/a.svg)\n\n<details><summary>More</summary>\n\n![b](https://img.shields.io/b.svg)\n\n</details>\n\n{filler}![c](https://img.shields.io/c.svg)\n"
    );
    // A document that is not painted, as in the source mode, asks for nothing.
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
    let deadline = Instant::now() + WAIT;
    while !bench.view.poll() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(network.calls().is_empty());
    bench.settle();
    assert_eq!(network.urls(), ["https://img.shields.io/a.svg"]);
    bench.scroll(100_000.0);
    bench.settle();
    assert_eq!(
        network.urls(),
        [
            "https://img.shields.io/a.svg",
            "https://img.shields.io/c.svg"
        ]
    );
}

/// Paragraphs with an image of unknown size among them.
fn tall_document() -> String {
    let filler = |name: &str| {
        (0..60)
            .map(|at| format!("{name} line {at}.\n\n"))
            .collect::<String>()
    };
    format!(
        "{}![tall](https://example.com/tall.svg)\n\n{}",
        filler("above"),
        filler("below")
    )
}

fn tall_network() -> Arc<Network> {
    Network::new().with("https://example.com/tall.svg", Reply::Bytes(svg(300, 900)))
}

#[test]
fn an_image_that_arrives_above_the_viewport_moves_nothing_on_screen() {
    let root = root();
    let network = tall_network();
    let service = ImageService::new(network.clone());
    network.hold();
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &tall_document());
    bench.parse();
    // To its place, and past it, before it arrives.
    for _ in 0..200 {
        if !bench.painted().is_empty() {
            break;
        }
        bench.scroll(200.0);
    }
    network.wait_for_calls(1);
    bench.scroll(900.0);
    assert!(bench.painted().is_empty(), "it is above the viewport");
    let before = bench.line_tops();
    assert!(before.len() > 10);
    network.release();
    bench.settle();
    assert_eq!(bench.images().stats().ready, 1);
    assert_eq!(bench.line_tops(), before);
    // Scrolling up into it moves what is on screen by the scroll alone.
    scroll_up_to_the_image(&mut bench);
    assert_eq!(bench.shown()[0].0.size(), egui::vec2(300.0, 900.0));
}

/// Scrolls up until the image begins on screen. What is on screen moves by
/// the scroll and nothing else.
fn scroll_up_to_the_image(bench: &mut Bench) {
    for _ in 0..60 {
        let before: HashMap<String, f32> = bench.line_tops().into_iter().collect();
        bench.scroll(-60.0);
        let moved: Vec<f32> = bench
            .line_tops()
            .iter()
            .filter_map(|(text, top)| Some(top - before.get(text)?))
            .collect();
        // A frame that finds a height it did not know takes no scroll.
        let by = moved.first().copied().unwrap_or(60.0);
        assert!((30.0..=60.6).contains(&by), "{moved:?}");
        assert!(moved.iter().all(|other| close(*other, by)), "{moved:?}");
        if bench
            .painted()
            .first()
            .is_some_and(|image| image.rect.top() > 0.0)
        {
            return;
        }
    }
    panic!("the image was not reached");
}

#[test]
fn an_image_that_arrives_partly_above_the_viewport_moves_nothing_below_it() {
    let root = root();
    let network = Network::new().with(
        "https://example.com/tall.svg",
        Reply::Fails(FetchError::Timeout, 0),
    );
    let service = ImageService::new(network.clone());
    network.hold();
    // A square of the declared width until it arrives, and then not.
    let source = tall_document().replace(
        "![tall](https://example.com/tall.svg)",
        "<img src=\"https://example.com/tall.svg\" width=\"300\">",
    );
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
    bench.parse();
    for _ in 0..400 {
        let placed = bench.painted();
        if placed.first().is_some_and(|image| image.rect.top() < -40.0) {
            break;
        }
        bench.scroll(60.0);
    }
    assert!(bench.painted()[0].rect.top() < -40.0);
    let below = |bench: &Bench| -> Vec<(String, f32)> {
        let mut lines = bench.line_tops();
        lines.retain(|(text, _)| text.contains("below"));
        lines
    };
    let before = below(&bench);
    assert!(!before.is_empty());
    network.set("https://example.com/tall.svg", Reply::Bytes(svg(300, 900)));
    network.release();
    bench.settle();
    assert_eq!(bench.shown()[0].0.size(), egui::vec2(300.0, 900.0));
    assert_eq!(below(&bench), before);
}

#[test]
fn an_image_that_arrives_in_a_table_above_the_viewport_moves_nothing_on_screen() {
    let root = root();
    let network = tall_network();
    let service = ImageService::new(network.clone());
    network.hold();
    let source = tall_document().replace(
        "![tall](https://example.com/tall.svg)",
        "| a | b |\n|---|---|\n| ![tall](https://example.com/tall.svg) | cell |\n| x | a longer cell of text |",
    );
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
    bench.parse();
    for _ in 0..200 {
        if !bench.painted().is_empty() {
            break;
        }
        bench.scroll(200.0);
    }
    network.wait_for_calls(1);
    bench.scroll(1000.0);
    assert!(bench.painted().is_empty());
    let before = bench.line_tops();
    network.release();
    bench.settle();
    assert_eq!(bench.line_tops(), before);
    scroll_up_to_the_image(&mut bench);
    assert_eq!(bench.shown()[0].0.size(), egui::vec2(300.0, 900.0));
}

// ── Late results, fairness and concurrency ──────────────────────────────────

#[test]
fn a_late_result_for_an_edited_or_closed_document_is_dropped() {
    let root = root();
    let network = tall_network().with("https://example.com/b.svg", Reply::Bytes(svg(20, 20)));
    let service = ImageService::new(network.clone());
    network.hold();
    let first = "![a](https://example.com/tall.svg)\n";
    let mut edited = Bench::unpainted(&service, root.path(), "a.md", first);
    edited.parse();
    let mut closed = Bench::unpainted(
        &service,
        root.path(),
        "b.md",
        "![b](https://example.com/b.svg)\n",
    );
    closed.parse();
    network.wait_for_calls(2);
    write(root.path(), "other.png", &png(7, 5));
    edited
        .view
        .set_source("![other](other.png)\n", RootGeneration::INITIAL);
    edited.settle();
    let other = edited.shown();
    drop(closed);
    network.release();
    let deadline = Instant::now() + WAIT;
    while service.cached_bytes() < (svg(300, 900).len() + svg(20, 20).len()) as u64 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(Duration::from_millis(100));
    for _ in 0..10 {
        edited.frame();
        assert_eq!(edited.images().stats().uploads, 0);
    }
    let stats = edited.images().stats();
    assert_eq!((stats.ready, stats.decoded_bytes), (1, 140), "{stats:?}");
    assert_eq!(edited.shown(), other);
    // It is the document's again when the text names it again.
    edited.view.set_source(first, RootGeneration::INITIAL);
    edited.settle();
    assert_eq!(edited.shown().len(), 1);
    assert_eq!(network.calls().len(), 2);
}

#[test]
fn an_edit_keeps_the_images_that_are_still_named() {
    let root = root();
    let network = badge_network();
    let service = ImageService::new(network.clone());
    let mut bench = Bench::open(&service, root.path(), "a.md", BADGES);
    let before: Vec<TextureId> = bench.shown().iter().map(|(_, texture)| *texture).collect();
    let edited = format!("# New\n\n{BADGES}");
    bench.view.set_source(&edited, RootGeneration::INITIAL);
    bench.settle();
    let after: Vec<TextureId> = bench.shown().iter().map(|(_, texture)| *texture).collect();
    assert_eq!(before, after);
    assert_eq!(network.calls().len(), 4);
}

#[test]
fn closing_a_document_drops_what_it_waits_for() {
    let root = root();
    let network = Network::new();
    let service = ImageService::new(network.clone());
    network.hold();
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &remote_images(100, 8));
    bench.parse();
    network.wait_for_calls(3);
    drop(bench);
    network.release();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(network.calls().len(), 3, "the rest was never requested");
}

#[test]
fn fetches_are_few_over_the_whole_app_and_no_document_starves_another() {
    let root = root();
    let network = Arc::new(Network {
        delay: Duration::from_millis(4),
        ..Network::default()
    });
    let service = ImageService::new(network.clone());
    network.hold();
    let images = |name: &str, count: usize| -> String {
        (0..count)
            .map(|at| {
                let url = format!("https://example.com/{name}{at}.svg");
                network.set(&url, Reply::Bytes(svg(8, 8)));
                format!("<img src=\"{url}\" width=\"8\" height=\"8\">\n")
            })
            .collect()
    };
    let (long, other, short) = (
        images("long", 100),
        images("other", 100),
        images("short", 3),
    );
    let mut first = Bench::unpainted(&service, root.path(), "a.md", &long);
    first.parse();
    network.wait_for_calls(3);
    let mut busy = Bench::unpainted(&service, root.path(), "c.md", &other);
    busy.parse();
    network.wait_for_calls(FETCHES);
    let mut second = Bench::unpainted(&service, root.path(), "b.md", &short);
    second.parse();
    for _ in 0..20 {
        first.frame();
        second.frame();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(network.flying.load(Ordering::SeqCst), FETCHES);
    assert_eq!(network.calls().len(), FETCHES);
    network.release();
    first.settle();
    busy.settle();
    second.settle();
    assert_eq!(first.shown().len(), 100);
    assert_eq!(busy.shown().len(), 100);
    assert_eq!(second.shown().len(), 3);
    assert!(network.peak.load(Ordering::SeqCst) <= FETCHES);
    let last = network.urls().iter().rposition(|url| url.contains("short"));
    assert!(last.unwrap() < 60, "{last:?}");
}

// ── Image life ──────────────────────────────────────────────────────────────

/// A PNG padded after its end to `bytes` bytes.
fn heavy_png(width: u32, height: u32, bytes: u64) -> Vec<u8> {
    let mut image = png(width, height);
    image.resize(bytes as usize, 0);
    image
}

/// Fills the session cache with other images, so that what was in it is gone.
fn fill_cache(service: &Arc<ImageService>, network: &Network, root: &Path) {
    let heavy = heavy_png(8, 8, 15 * MIB);
    for document in 0..3 {
        let source: String = (0..4)
            .map(|at| {
                let url = format!("https://example.com/fill-{document}-{at}.png");
                network.set(&url, Reply::Bytes(heavy.clone()));
                format!("<img src=\"{url}\" width=\"8\" height=\"8\">\n")
            })
            .collect();
        let bench = Bench::open(service, root, "fill.md", &source);
        assert_eq!(bench.shown().len(), 4);
    }
}

#[test]
fn a_larger_picture_of_an_image_that_is_not_kept_waits_for_refresh() {
    let root = root();
    let url = "https://example.com/a.png";
    let network = Network::new().with(url, Reply::Bytes(png(800, 400)));
    let service = ImageService::new(network.clone());
    let source = format!("<img src=\"{url}\" width=\"100%\">\n");
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
    bench.width = 300.0;
    bench.settle();
    let small = bench.images().retained_sizes()[0];
    fill_cache(&service, &network, root.path());
    let requests = |network: &Network| network.urls().iter().filter(|at| *at == url).count();
    for width in [500.0, 700.0, 900.0] {
        bench.width = width;
        bench.settle();
        assert_eq!(bench.shown().len(), 1, "the picture stays, scaled");
        assert_eq!(bench.images().retained_sizes(), [small]);
    }
    assert_eq!(requests(&network), 1, "nothing is requested by a resize");
    // Refresh asks once, and keeps the picture when that fails.
    network.set(url, Reply::Fails(FetchError::Timeout, 10));
    bench.view.refresh_images();
    bench.settle();
    assert_eq!(requests(&network), 2);
    assert_eq!(bench.images().retained_sizes(), [small]);
    assert_eq!(bench.broken(), 0);
    bench.width = 880.0;
    bench.settle();
    assert_eq!(requests(&network), 2, "and not again by itself");
    network.set(url, Reply::Bytes(png(800, 400)));
    assert!(bench.view.refresh_images());
    bench.settle();
    assert_eq!(requests(&network), 3);
    assert_eq!(bench.images().retained_sizes(), [[800, 400]]);
    assert!(!bench.view.refresh_images());
    bench.settle();
    assert_eq!(requests(&network), 3);
}

#[test]
fn a_new_reader_asks_for_local_images_again_and_keeps_the_others() {
    let root = root();
    for (folder, side) in [("old", 10), ("new", 20)] {
        write(root.path(), &format!("{folder}/logo.png"), &png(side, side));
    }
    write(root.path(), "old/only.png", &png(7, 7));
    write(root.path(), "new/late.png", &png(9, 9));
    let network = Network::new().with("https://example.com/a.png", Reply::Bytes(png(30, 30)));
    let service = ImageService::new(network.clone());
    let data = base64(&png(5, 5));
    let source = format!("![l](logo.png)\n\n![o](only.png)\n\n![late](late.png)\n\n![r](https://example.com/a.png)\n\n![d](data:image/png;base64,{data})\n");
    let mut bench = Bench::open(&service, root.path(), "old/a.md", &source);
    let widths = |bench: &Bench| -> Vec<f32> {
        bench.shown().iter().map(|(rect, _)| rect.width()).collect()
    };
    assert_eq!(widths(&bench), [10.0, 7.0, 30.0, 5.0]);
    let remote: Vec<TextureId> = bench.shown()[2..].iter().map(|(_, id)| *id).collect();
    let guard = PathGuard::new(root.path()).unwrap();
    let moved = guard.root().join("new/a.md");
    bench
        .view
        .set_image_reader(root_reader(guard.clone(), moved));
    bench.settle();
    assert_eq!(widths(&bench), [20.0, 9.0, 30.0, 5.0]);
    assert_eq!(
        bench.broken(),
        1,
        "what is not there shows its alternative text"
    );
    assert!(bench.has_text("o"));
    let kept: Vec<TextureId> = bench.shown()[2..].iter().map(|(_, id)| *id).collect();
    assert_eq!(remote, kept);
    assert_eq!(network.calls().len(), 1);
    let stats = bench.images().stats();
    assert_eq!(stats.decoded_bytes, stats.retained_bytes);
}

#[test]
fn an_answer_for_the_old_folder_is_dropped() {
    let root = root();
    let (service, _) = offline();
    let (release, hold) = std::sync::mpsc::channel::<()>();
    let (enter, entered) = std::sync::mpsc::channel::<()>();
    let pair = Mutex::new((enter, hold));
    let old: made_app::rendered_images::LocalReader = Arc::new(move |_| {
        let pair = pair.lock().unwrap();
        pair.0.send(()).unwrap();
        let _ = pair.1.recv_timeout(WAIT);
        Ok(png(10, 10))
    });
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", "![l](logo.png)\n");
    bench.view.set_image_reader(old);
    bench.parse();
    assert_eq!(bench.images().stats().waiting, 1);
    // It is being read, not waiting to be.
    entered.recv_timeout(WAIT).unwrap();
    bench.view.set_image_reader(Arc::new(|_| Ok(png(20, 20))));
    bench.frame();
    release.send(()).unwrap();
    bench.settle();
    assert_eq!(bench.shown()[0].0.width(), 20.0);
    // The dropped answer is still decoded, and gives its memory back then.
    bench.frame_until("the memory of the dropped answer", |bench| {
        let stats = bench.images().stats();
        stats.decoded_bytes == stats.retained_bytes
    });
}

// ── SVG ─────────────────────────────────────────────────────────────────────

#[test]
fn an_svg_reaches_nothing_outside_itself() {
    let root = root();
    write(
        root.path(),
        "neighbor.png",
        &png_of(10, 10, [255, 0, 0, 255]),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let path = root.path().join("neighbor.png");
    let outside = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"30\" height=\"10\">\
         <image href=\"neighbor.png\" width=\"10\" height=\"10\"/>\
         <image xlink:href=\"file://{}\" x=\"10\" width=\"10\" height=\"10\"/>\
         <image href=\"http://127.0.0.1:{port}/c.png\" x=\"20\" width=\"10\" height=\"10\"/></svg>",
        path.display()
    );
    write(root.path(), "outside.svg", outside.as_bytes());
    let logo = base64(&svg(10, 10));
    let inside = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\">\
         <image href=\"data:image/svg+xml;base64,{logo}\" width=\"10\" height=\"10\"/></svg>"
    );
    write(root.path(), "inside.svg", inside.as_bytes());
    let (service, network) = offline();
    let bench = Bench::open(
        &service,
        root.path(),
        "a.md",
        "![o](outside.svg)\n\n![i](inside.svg)\n",
    );
    let shown = bench.shown();
    assert_eq!(shown.len(), 2);
    assert!(bench
        .pixels(shown[0].1)
        .pixels
        .iter()
        .all(|pixel| *pixel == Color32::TRANSPARENT));
    // A badge's embedded logo is drawn.
    assert_eq!(
        bench.pixels(shown[1].1).pixels[55],
        Color32::from_rgb(0x22, 0x66, 0xaa)
    );
    assert!(listener.accept().is_err());
    assert!(network.calls().is_empty());
}

#[test]
fn hostile_svgs_fail_and_the_next_images_still_load() {
    if in_child("hostile_svgs_fail_and_the_next_images_still_load") {
        return;
    }
    let root = root();
    let wrap = |body: &str| {
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"2000\" height=\"2000\">{body}</svg>"
        )
    };
    let filter = |primitive: &str| {
        wrap(&format!(
            "<filter id=\"f\" x=\"0\" y=\"0\" width=\"1\" height=\"1\">{primitive}</filter><rect width=\"2000\" height=\"2000\" filter=\"url(#f)\"/>"
        ))
    };
    let deep = format!("{}<rect/>{}", "<g>".repeat(100_000), "</g>".repeat(100_000));
    let layers = format!(
        "{}<rect width=\"2000\" height=\"2000\"/>{}",
        "<g opacity=\".9\">".repeat(400),
        "</g>".repeat(400)
    );
    let uses: String = (1..40)
        .map(|at| {
            let use_of = format!("<use xlink:href=\"#u{}\"/>", at - 1);
            format!("<g id=\"u{at}\">{use_of}{use_of}</g>")
        })
        .collect();
    let cases = [
        ("morphology", filter("<feMorphology radius=\"900\"/>")),
        (
            "turbulence",
            filter("<feTurbulence baseFrequency=\".1\" numOctaves=\"100000000\"/>"),
        ),
        ("depth", wrap(&deep)),
        ("layers", wrap(&layers)),
        (
            "uses",
            wrap(&format!("<rect id=\"u0\" width=\"9\" height=\"9\"/>{uses}")),
        ),
        (
            "entities",
            format!(
                "<!DOCTYPE svg [<!ENTITY a \"aaaaaaaaaa\">{}]>{}",
                (1..9)
                    .map(|at| {
                        let before = if at == 1 {
                            "a".to_owned()
                        } else {
                            format!("e{}", at - 1)
                        };
                        format!("<!ENTITY e{at} \"{}\">", format!("&{before};").repeat(10))
                    })
                    .collect::<String>(),
                wrap("<text>&e8;</text>")
            ),
        ),
    ];
    let mut source = String::new();
    for (name, svg) in &cases {
        write(root.path(), &format!("{name}.svg"), svg.as_bytes());
        source += &format!(
            "<img src=\"{name}.svg\" alt=\"{name} alt\" width=\"800\" height=\"800\">\n\n"
        );
    }
    write(root.path(), "fine.svg", &svg(20, 20));
    write(root.path(), "fine.png", &png(20, 20));
    source += "![fine](fine.svg) ![fine](fine.png)\n";
    let (service, _) = offline();
    let started = Instant::now();
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
    bench.height = 6000.0;
    bench.settle();
    eprintln!(
        "hostile SVGs: {:?} {:?}",
        started.elapsed(),
        bench.images().failures()
    );
    assert_eq!(
        bench.broken(),
        cases.len(),
        "{:?}",
        bench.images().failures()
    );
    assert_eq!(bench.shown().len(), 2);
    for (name, _) in &cases {
        assert!(bench.has_text(&format!("{name} alt")));
    }
}

/// An SVG that is drawn until its time is over.
fn stuck_svg() -> Vec<u8> {
    let patterns: String = (0..12)
        .map(|at| {
            let next = at + 1;
            let uses = format!("<rect width=\"9\" height=\"9\" fill=\"url(#p{next})\"/>").repeat(10);
            format!("<pattern id=\"p{at}\" width=\"10\" height=\"10\" patternUnits=\"userSpaceOnUse\">{uses}</pattern>")
        })
        .collect();
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"100\">{patterns}<pattern id=\"p12\" width=\"9\" height=\"9\" patternUnits=\"userSpaceOnUse\"><rect width=\"9\" height=\"9\"/></pattern><rect width=\"90\" height=\"90\" fill=\"url(#p0)\"/></svg>").into_bytes()
}

/// Nested markers that ask for gigabytes.
fn greedy_svg() -> Vec<u8> {
    let markers: String = (0..12)
        .map(|at| {
            let next = at + 1;
            let uses = format!("<path d=\"M0 0L9 9\" marker-end=\"url(#p{next})\"/>").repeat(10);
            format!("<marker id=\"p{at}\">{uses}</marker>")
        })
        .collect();
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100\" height=\"100\">{markers}<marker id=\"p12\"><path d=\"M0 0L9 9\"/></marker><path d=\"M0 0L90 90\" marker-end=\"url(#p0)\"/></svg>").into_bytes()
}

/// Groups that overflow a stack, in an entity that a scan of the text does not
/// see.
fn hidden_svg() -> Vec<u8> {
    let deep = format!("{}{}", "<g>".repeat(50_000), "</g>".repeat(50_000));
    format!("<!DOCTYPE svg [<!-- ]><?x --><!ENTITY a \"{deep}\"><!-- ?><svg -->]><svg xmlns=\"http://www.w3.org/2000/svg\" width=\"9\" height=\"9\">&a;</svg>").into_bytes()
}

#[test]
fn a_remote_or_embedded_svg_that_would_end_the_app_shows_alternative_text() {
    if in_child("a_remote_or_embedded_svg_that_would_end_the_app_shows_alternative_text") {
        return;
    }
    let root = root();
    let network = Network::new()
        .with("https://example.com/hidden", Reply::Bytes(hidden_svg()))
        .with("https://example.com/greedy", Reply::Bytes(greedy_svg()))
        .with("https://example.com/badge", Reply::Bytes(badge("fine")));
    let service = ImageService::new(network);
    let source = format!(
        "<img src=\"https://example.com/hidden\" alt=\"hidden alt\">\n\n\
         <img src=\"https://example.com/greedy\" alt=\"greedy alt\">\n\n\
         <img src=\"data:image/svg+xml;base64,{}\" alt=\"data alt\">\n\n\
         <img src=\"data:image/png;base64,{}\" alt=\"lying alt\">\n\n\
         ![fine](https://example.com/badge)\n",
        base64(&hidden_svg()),
        base64(&greedy_svg()),
    );
    let bench = Bench::open(&service, root.path(), "a.md", &source);
    for alt in ["hidden alt", "greedy alt", "data alt", "lying alt"] {
        assert!(bench.has_text(alt), "{alt}");
    }
    assert_eq!(bench.shown().len(), 1);
    assert_eq!(bench.images().failures().len(), 4);
}

#[test]
#[cfg(unix)]
fn four_svgs_that_hold_the_processor_do_not_disable_later_ones() {
    if in_child("four_svgs_that_hold_the_processor_do_not_disable_later_ones") {
        return;
    }
    let root = root();
    let mut source = String::new();
    for at in 0..4 {
        write(root.path(), &format!("{at}.svg"), &stuck_svg());
        source +=
            &format!("<img src=\"{at}.svg\" alt=\"stuck {at}.\" width=\"90\" height=\"90\">\n");
    }
    write(root.path(), "badge.svg", &badge("passing"));
    write(root.path(), "more.svg", &badge("v1.2"));
    write(root.path(), "a.png", &png(20, 20));
    source += "\n![b](badge.svg) ![m](more.svg) ![p](a.png)\n";
    let (service, _) = offline();
    let mut first = Bench::unpainted(&service, root.path(), "a.md", &source);
    first.parse();
    let mut second = Bench::unpainted(&service, root.path(), "b.md", "![n](more.svg)\n");
    second.parse();
    let begun = Instant::now();
    let (mut most, mut second_shown) = (0, None);
    while first.images().is_loading() || second.images().is_loading() {
        first.frame();
        second.frame();
        most = most.max(drawing_processes::children().len());
        if second_shown.is_none() && second.shown().len() == 1 {
            second_shown = Some((begun.elapsed(), first.images().stats().failed));
        }
        assert!(begun.elapsed() < WAIT);
        std::thread::sleep(Duration::from_millis(5));
    }
    first.settle();
    let (after, failed_before) = second_shown.expect("the second document's is shown");
    eprintln!(
        "the second document's SVG after {after:?}, all after {:?}",
        begun.elapsed()
    );
    assert!(failed_before < 4, "not after all of the first");
    assert!(most <= 3, "{most} at once");
    assert_eq!(first.shown().len(), 3);
    assert_eq!(first.broken(), 4);
    for at in 0..4 {
        assert!(first.has_text(&format!("stuck {at}.")));
    }
    drawing_processes::wait_for_children(Duration::from_secs(1), |count| count == 0);
}

#[test]
fn a_document_spends_at_most_30_seconds_on_drawings_that_fail() {
    if in_child("a_document_spends_at_most_30_seconds_on_drawings_that_fail") {
        return;
    }
    let root = root();
    let mut source = String::new();
    for at in 0..40 {
        write(root.path(), &format!("{at}.svg"), &stuck_svg());
        source +=
            &format!("<img src=\"{at}.svg\" alt=\"stuck {at}.\" width=\"60\" height=\"60\">\n");
    }
    write(root.path(), "a.png", &png(20, 20));
    source += "\n![p](a.png)\n";
    let (service, _) = offline();
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
    bench.height = 1500.0;
    let begun = Instant::now();
    bench.settle();
    let stats = bench.images().stats();
    eprintln!("{:?} {stats:?}", begun.elapsed());
    assert_eq!(stats.ready, 1, "the PNG is shown");
    assert!((6..=8).contains(&stats.failed), "{stats:?}");
    assert_eq!(stats.failed + stats.withheld, 40);
    assert!(stats.failed_drawing >= Duration::from_secs(30), "{stats:?}");
    assert_eq!(bench.notes(), 1);
    // An ordinary one is not drawn either, in this document only.
    write(root.path(), "badge.svg", &badge("passing"));
    let next = Bench::open(&service, root.path(), "b.md", "![b](badge.svg)\n");
    assert_eq!(next.shown().len(), 1);
}

#[test]
#[cfg(unix)]
fn closing_an_edit_and_a_resize_end_the_drawing() {
    if in_child("closing_an_edit_and_a_resize_end_the_drawing") {
        return;
    }
    let at_once = Duration::from_secs(1);
    let root = root();
    write(root.path(), "stuck.svg", &stuck_svg());
    write(root.path(), "badge.svg", &badge("passing"));
    let (service, _) = offline();
    let source = "<img src=\"stuck.svg\" width=\"100%\">\n";
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", source);
    bench.parse();
    let one = |bench: &mut Bench, not: &[u32]| -> Vec<u32> {
        let begun = Instant::now();
        loop {
            bench.frame();
            let children = drawing_processes::children();
            if children.len() == 1 && children != not {
                return children;
            }
            assert!(begun.elapsed() < at_once * 2, "{children:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let first = one(&mut bench, &[]);
    // A resize draws it at its new size, and the old drawing is gone.
    bench.width = 500.0;
    let second = one(&mut bench, &first);
    // The worker that drew it adds the cost once its child is gone, which can
    // be after the next child is there.
    let begun = Instant::now();
    let restarted = loop {
        let restarted = bench.images().stats().failed_drawing;
        if restarted > Duration::ZERO {
            break restarted;
        }
        assert!(begun.elapsed() < at_once * 2, "a restart for a size costs");
        std::thread::sleep(Duration::from_millis(5));
    };
    bench
        .view
        .set_source("![b](badge.svg)\n", RootGeneration::INITIAL);
    bench.parse();
    drawing_processes::wait_for_children(at_once, |count| count <= 1);
    assert!(!drawing_processes::children().contains(&second[0]));
    bench.settle();
    assert_eq!(bench.shown().len(), 1);
    // The edit and what the close below ends cost nothing.
    let spent = bench.images().stats().failed_drawing;
    assert!(
        spent == restarted && spent < Duration::from_secs(1),
        "{spent:?}"
    );
    bench.view.set_source(source, RootGeneration::INITIAL);
    bench.parse();
    one(&mut bench, &[]);
    drop(bench);
    drawing_processes::wait_for_children(at_once, |count| count == 0);
}

/// Frames until `done`, one after the other as while something animates.
/// Returns the drawing processes that were seen, and the time.
#[cfg(unix)]
fn animate(
    bench: &mut Bench,
    within: Duration,
    mut done: impl FnMut(&mut Bench) -> bool,
) -> (usize, Duration) {
    let mut seen = std::collections::HashSet::new();
    let begun = Instant::now();
    loop {
        bench.frame();
        seen.extend(drawing_processes::children());
        if done(bench) {
            return (seen.len(), begun.elapsed());
        }
        assert!(
            begun.elapsed() < within,
            "{} processes, {:?}",
            seen.len(),
            bench.images()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[cfg(unix)]
fn places_of_one_svg_do_not_end_each_others_drawing() {
    if in_child("places_of_one_svg_do_not_end_each_others_drawing") {
        return;
    }
    let root = root();
    write(root.path(), "stuck.svg", &stuck_svg());
    let (service, _) = offline();
    for source in [
        // Two widths.
        "<img src=\"stuck.svg\" width=\"100\">\n\n<p><img src=\"stuck.svg\" width=\"300\"></p>\n",
        // The larger one first.
        "<img src=\"stuck.svg\" width=\"300\">\n\n<p><img src=\"stuck.svg\" width=\"100\"></p>\n",
        // One declared size, in places of different widths.
        "![a](stuck.svg)\n\n<img src=\"stuck.svg\" height=\"40\">\n\n- <img src=\"stuck.svg\" height=\"40\">\n  - ![a](stuck.svg)\n\n| ![a](stuck.svg) | b |\n|---|---|\n",
    ] {
        let mut bench = Bench::unpainted(&service, root.path(), "a.md", source);
        bench.parse();
        let (processes, took) = animate(&mut bench, Duration::from_secs(9), |bench| {
            !bench.images().is_loading()
        });
        eprintln!("{processes} processes, {took:?}");
        assert!(processes <= 2, "{processes} processes: {source}");
        assert_eq!(bench.images().failures(), [ImageFailure::TooComplex]);
        assert!(bench.images().stats().failed_drawing > Duration::from_secs(4));
    }
}

#[test]
#[cfg(unix)]
fn the_largest_place_of_an_svg_decides_how_it_is_drawn() {
    if in_child("the_largest_place_of_an_svg_decides_how_it_is_drawn") {
        return;
    }
    let root = root();
    write(root.path(), "a.svg", &svg(40, 20));
    let (service, _) = offline();
    for (first, second) in [(40, 400), (400, 40)] {
        let source = format!(
            "<img src=\"a.svg\" width=\"{first}\">\n\n<p><img src=\"a.svg\" width=\"{second}\"></p>\n\n- <img src=\"a.svg\" width=\"90\">\n"
        );
        let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
        bench.parse();
        animate(&mut bench, Duration::from_secs(5), |bench| {
            !bench.images().is_loading()
        });
        assert_eq!(bench.images().retained_sizes(), [[400, 200]]);
        // And nothing is drawn again for the smaller ones.
        let (processes, _) = animate(&mut bench, Duration::from_secs(5), {
            let begun = Instant::now();
            move |_| begun.elapsed() > Duration::from_millis(400)
        });
        assert_eq!(processes, 0);
        // One that becomes larger later is drawn larger, once.
        let wider = source.replace("width=\"90\"", "width=\"600\"");
        bench.view.set_source(&wider, RootGeneration::INITIAL);
        bench.parse();
        animate(&mut bench, Duration::from_secs(5), |bench| {
            bench.images().retained_sizes() == [[600, 300]]
        });
    }
}

#[test]
#[cfg(unix)]
fn hostile_svgs_in_many_places_reach_the_budget_under_continuous_frames() {
    if in_child("hostile_svgs_in_many_places_reach_the_budget_under_continuous_frames") {
        return;
    }
    let root = root();
    let mut source = String::new();
    for at in 0..14 {
        write(root.path(), &format!("{at}.svg"), &stuck_svg());
        source += &format!(
            "<p><img src=\"{at}.svg\" width=\"40\"> <img src=\"{at}.svg\" width=\"80\"></p>\n\n- <img src=\"{at}.svg\" width=\"40\">\n\n"
        );
    }
    let (service, _) = offline();
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
    bench.height = 4000.0;
    bench.parse();
    let (processes, took) = animate(&mut bench, Duration::from_secs(40), |bench| {
        !bench.images().is_loading()
    });
    let stats = bench.images().stats();
    eprintln!("{processes} processes, {took:?}, {stats:?}");
    assert!(processes <= 10, "{processes}");
    assert_eq!(stats.failed + stats.withheld, 14);
    assert!(stats.withheld >= 6, "{stats:?}");
    assert_eq!(bench.notes(), 1);
}

#[test]
#[cfg(unix)]
fn drawings_restarted_for_their_size_use_up_the_budget_too() {
    if in_child("drawings_restarted_for_their_size_use_up_the_budget_too") {
        return;
    }
    let root = root();
    let mut source = String::new();
    for at in 0..4 {
        write(root.path(), &format!("{at}.svg"), &stuck_svg());
        source += &format!("<p><img src=\"{at}.svg\" width=\"{}%\"></p>\n\n", 10 + at);
    }
    let (service, _) = offline();
    let mut bench = Bench::unpainted(&service, root.path(), "a.md", &source);
    bench.parse();
    let mut step = 0_u32;
    let (processes, took) = animate(&mut bench, Duration::from_secs(60), |bench| {
        step += 1;
        bench.width = 500.0 + (step % 300) as f32;
        bench.images().is_limited()
    });
    let stats = bench.images().stats();
    eprintln!("{processes} processes, {took:?}, {stats:?}");
    assert!(stats.failed_drawing >= Duration::from_secs(30), "{stats:?}");
    bench.settle();
    assert_eq!(bench.notes(), 1);
    drawing_processes::wait_for_children(Duration::from_secs(1), |count| count == 0);
}

#[test]
fn a_renderer_that_is_killed_from_outside_is_no_fault_of_the_image() {
    if in_child("a_renderer_that_is_killed_from_outside_is_no_fault_of_the_image") {
        return;
    }
    let root = root();
    let network = Network::new().with("https://example.com/a", Reply::Bytes(stuck_svg()));
    let service = ImageService::new(network.clone());
    // The system checks a new program at its first start, which the app had.
    write(root.path(), "b.svg", &badge("first"));
    Bench::open(&service, root.path(), "b.md", "![b](b.svg)\n");
    let mut bench = Bench::unpainted(
        &service,
        root.path(),
        "a.md",
        "![a](https://example.com/a)\n",
    );
    bench.parse();
    #[cfg(unix)]
    {
        drawing_processes::wait_for_children(Duration::from_secs(5), |count| count == 1);
        std::thread::sleep(Duration::from_millis(300));
        let id = drawing_processes::children()[0].to_string();
        let killed = std::process::Command::new("kill")
            .args(["-9", &id])
            .status();
        assert!(killed.unwrap().success());
        bench.settle();
        assert_eq!(bench.images().failures(), [ImageFailure::Stopped]);
        // Its bytes are still there.
        assert!(bench.view.refresh_images());
        bench.settle();
        assert_eq!(bench.images().failures(), [ImageFailure::TooComplex]);
        assert_eq!(network.calls().len(), 1);
    }
}

#[test]
#[cfg(unix)]
fn an_svg_that_could_not_be_drawn_here_is_shown_by_refresh_without_a_request() {
    if in_child("an_svg_that_could_not_be_drawn_here_is_shown_by_refresh_without_a_request") {
        return;
    }
    let root = root();
    // There is no such program yet.
    let program = root.path().join("program");
    set_program(program.clone());
    let network = Network::new()
        .with("https://example.com/badge", Reply::Bytes(badge("passing")))
        .with(
            "https://example.com/broken",
            Reply::Bytes(b"<svg xmlns=\"http://www.w3.org/2000/svg\"><rect".to_vec()),
        );
    write(root.path(), "local.svg", &badge("local"));
    let service = ImageService::new(network.clone());
    let source = "![badge alt](https://example.com/badge)\n\n![local alt](local.svg)\n\n![broken alt](https://example.com/broken)\n";
    let mut bench = Bench::open(&service, root.path(), "a.md", source);
    assert_eq!(
        bench.images().failures(),
        vec![ImageFailure::Unavailable; 3]
    );
    assert!(bench.has_text("badge alt") && bench.has_text("local alt"));
    assert_eq!(network.calls().len(), 2);
    assert_eq!(bench.images().stats().failed_drawing, Duration::ZERO);
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_made-app"), &program).unwrap();
    assert!(bench.view.refresh_images());
    bench.settle();
    assert_eq!(bench.shown().len(), 2);
    assert_eq!(network.calls().len(), 2, "without a request");
    assert_eq!(bench.images().failures(), [ImageFailure::Broken]);
    // One that is broken is requested again.
    network.set("https://example.com/broken", Reply::Bytes(badge("mended")));
    assert!(bench.view.refresh_images());
    bench.settle();
    assert_eq!(bench.shown().len(), 3);
    assert_eq!(network.calls().len(), 3);
}

// ── The app's own service ───────────────────────────────────────────────────

#[test]
fn the_service_of_the_app_requests_nothing_until_the_app_allows_it() {
    let root = root();
    write(root.path(), "a.png", &png(10, 10));
    let bench = Bench::open(
        &ImageService::shared(),
        root.path(),
        "a.md",
        "![r](https://example.com/a.png)\n\n![l](a.png)\n",
    );
    assert_eq!(bench.images().failures(), [ImageFailure::RemoteOff]);
    assert_eq!(bench.shown().len(), 1);
}

// ── Images that are read elsewhere ──────────────────────────────────────────

/// A document whose local images come through a queue.
fn queued(
    service: &Arc<ImageService>,
    root: &Path,
    source: &str,
) -> (Bench, mpsc::Receiver<ImageRequest>) {
    let (sender, requests) = mpsc::channel();
    let mut bench = Bench::unpainted(service, root, "a.md", source);
    bench
        .view
        .set_images(DocumentImages::queued(Arc::clone(service), sender));
    bench.parse();
    (bench, requests)
}

fn next(requests: &mpsc::Receiver<ImageRequest>) -> ImageRequest {
    requests.recv_timeout(WAIT).unwrap()
}

#[test]
fn an_image_read_elsewhere_is_shown_by_its_content_or_fails_with_the_reason() {
    let root = root();
    write(root.path(), "a.png", &png(10, 10));
    let (service, _) = offline();
    let (mut bench, requests) = queued(
        &service,
        root.path(),
        "![a](a.png) ![b](badge) ![c](c.png) ![d](d.png) ![e](e.png)\n",
    );
    let mut asked: Vec<_> = (0..5).map(|_| next(&requests)).collect();
    asked.sort_by(|a, b| a.written().cmp(b.written()));
    let names: Vec<_> = asked.iter().map(ImageRequest::written).collect();
    assert_eq!(
        names,
        [&b"a.png"[..], b"badge", b"c.png", b"d.png", b"e.png"]
    );
    let mut asked = asked.into_iter();
    asked
        .next()
        .unwrap()
        .answer(Ok(png_of(7, 7, [1, 2, 3, 255])));
    asked.next().unwrap().answer(Ok(svg(20, 10)));
    asked.next().unwrap().answer(Ok(b"no image".to_vec()));
    asked.next().unwrap().answer(Err(ImageFailure::NeedsHelper));
    // Given up by whoever reads it.
    drop(asked.next().unwrap());
    bench.settle();
    let shown = bench.shown();
    assert_eq!(shown.len(), 2);
    assert_eq!(bench.pixels(shown[0].1).size, [7, 7], "not the file here");
    assert_eq!(bench.broken(), 3);
    assert_eq!(
        bench.images().failures(),
        [
            ImageFailure::NotAnImage,
            ImageFailure::NeedsHelper,
            ImageFailure::Stopped
        ]
    );
    assert!(bench.images().needs_helper());
    assert!(
        bench.has_text(&format!("{NOTE} {NEEDS_UPDATED_HELPER}")),
        "{:?}",
        bench.texts
    );
    // Refresh asks again for what failed, and the note goes with it.
    assert!(bench.view.refresh_images());
    bench.frame();
    for _ in 0..3 {
        next(&requests).answer(Ok(png(5, 5)));
    }
    bench.settle();
    assert_eq!(bench.shown().len(), 5);
    assert!(!bench.has_text(NOTE));
}

#[test]
fn the_written_bytes_of_a_name_are_handed_over_and_one_that_is_no_text_is_none_here() {
    let root = root();
    let (service, _) = offline();
    let source = "![a](a%20b.png?x#y) ![b](caf%E9.png) ![c](a\\\\b.png) ![d](a%00b.png)\n";
    let (_bench, requests) = queued(&service, root.path(), source);
    let mut names: Vec<_> = (0..3).map(|_| next(&requests).written().to_vec()).collect();
    names.sort();
    assert_eq!(
        names,
        [&b"a b.png"[..], b"a\\b.png", b"caf\xe9.png"],
        "and none with a control character"
    );
    let bench = Bench::open(&service, root.path(), "a.md", "![b](caf%E9.png)\n");
    assert_eq!(bench.broken(), 1);
    assert_eq!(bench.images().failures(), [ImageFailure::Missing]);
}

#[test]
fn images_that_are_not_answered_hold_no_worker_and_ones_not_wanted_are_marked() {
    let root = root();
    write(root.path(), "here.png", &png(10, 10));
    let (service, _) = offline();
    let source: String = (0..8).map(|n| format!("![x]({n}.png)\n\n")).collect();
    let (mut bench, requests) = queued(&service, root.path(), &source);
    let held: Vec<_> = (0..8).map(|_| next(&requests)).collect();
    // Another document of the app loads its own meanwhile.
    let other = Bench::open(&service, root.path(), "b.md", "![here](here.png)\n");
    assert_eq!(other.shown().len(), 1);
    assert!(held.iter().all(|request| !request.is_cancelled()));
    // The document moved: what was asked for before is not wanted any more,
    // and its answer is dropped.
    bench.view.read_images_again();
    bench.frame();
    let again: Vec<_> = (0..8).map(|_| next(&requests)).collect();
    assert!(held.iter().all(ImageRequest::is_cancelled));
    for request in held {
        request.answer(Ok(png_of(3, 3, [0, 0, 0, 255])));
    }
    for request in again {
        request.answer(Ok(png(6, 6)));
    }
    bench.settle();
    let shown = bench.shown();
    assert_eq!(shown.len(), 8);
    assert!(shown
        .iter()
        .all(|(_, texture)| bench.pixels(*texture).size == [6, 6]));
    // Closing cancels what is still asked for.
    bench.view.read_images_again();
    bench.frame();
    let last = next(&requests);
    drop(bench);
    assert!(last.is_cancelled());
    // With nobody to read them, they fail.
    let (mut bench, requests) = queued(&service, root.path(), "![a](a.png)\n");
    drop(requests);
    bench.view.read_images_again();
    bench.settle();
    assert_eq!(bench.images().failures(), [ImageFailure::Stopped]);
}

// ── Scenario: the repository README ─────────────────────────────────────────

#[test]
fn the_readme_shows_its_local_icon_centered_at_128_pixels() {
    let repository: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let readme = fs::read_to_string(repository.join("README.md")).unwrap();
    let (service, _) = offline();
    let mut bench = Bench::unpainted(&service, &repository, "README.md", &readme);
    (bench.width, bench.height) = (1280.0, 800.0);
    bench.settle();
    let (rect, texture) = bench.shown()[0];
    assert_eq!(rect.size(), egui::vec2(128.0, 128.0));
    assert!(close(rect.center().x, bench.view.content_rect().center().x));
    assert_eq!(bench.pixels(texture).size, [128, 128], "not its 512 pixels");
    assert!(bench.text_rect("MADE").top() > rect.bottom());
}

#[test]
fn animated_gif_and_webp_play_in_rendered_markdown_and_html_and_count_against_budget() {
    let media_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../made-explorer/tests/fixtures/media");
    let root = root();
    for name in ["animated.gif", "animated.webp"] {
        fs::copy(media_dir.join(name), root.path().join(name)).unwrap();
    }
    let (service, _) = offline();
    let md = "![g](animated.gif) ![w](animated.webp)\n";
    let mut bench = Bench::open(&service, root.path(), "anim.md", md);
    assert!(bench.images().is_image_animated(0));
    assert!(bench.images().is_image_animated(1));
    assert_eq!(bench.images().image_frame_count(0), Some(3));
    assert_eq!(bench.images().image_frame_count(1), Some(3));
    // Budget accounts for ALL retained frames: 2 images * 3 frames * 16 * 16 * 4 = 6144 bytes.
    assert_eq!(bench.images().stats().decoded_bytes, 2 * 3 * 16 * 16 * 4);
    let before_tex = bench.shown().iter().map(|(_, id)| *id).collect::<Vec<_>>();
    std::thread::sleep(Duration::from_millis(130));
    bench.frame();
    let after_tex = bench.shown().iter().map(|(_, id)| *id).collect::<Vec<_>>();
    assert_eq!(before_tex, after_tex, "same TextureId updated in place");
    assert!(bench.images().image_frame_index(0).unwrap() >= 1);
    assert!(bench.images().image_frame_index(1).unwrap() >= 1);

    // HTML document with <img> also animates.
    let html = "<html><body><img src=\"animated.gif\" alt=\"g\"></body></html>";
    let mut html_bench = Bench::unpainted(&service, root.path(), "anim.html", html);
    html_bench.view =
        made_app::rendered_view::RenderedView::new(made_app::rendered_view::MarkupKind::Html);
    html_bench.view.set_debounce(Duration::ZERO);
    html_bench.view.set_source(html, RootGeneration::INITIAL);
    let guard = made_explorer::paths::PathGuard::new(root.path()).unwrap();
    html_bench.view.set_images(DocumentImages::new(
        service.clone(),
        made_app::rendered_images::root_reader(guard, root.path().join("anim.html")),
    ));
    html_bench.settle();
    assert!(html_bench.images().is_image_animated(0));
    std::thread::sleep(Duration::from_millis(130));
    html_bench.frame();
    assert!(html_bench.images().image_frame_index(0).unwrap() >= 1);
}

#[test]
fn offscreen_animated_gif_does_not_advance_or_schedule_repaints() {
    let media_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../made-explorer/tests/fixtures/media");
    let root = root();
    fs::copy(
        media_dir.join("animated.gif"),
        root.path().join("animated.gif"),
    )
    .unwrap();
    let (service, _) = offline();
    let mut source = String::from("![g](animated.gif)\n\n");
    for i in 0..80 {
        source.push_str(&format!(
            "Paragraph number {i} pushing image out of view.\n\n"
        ));
    }
    let mut bench = Bench::open(&service, root.path(), "scroll.md", &source);
    assert!(bench.images().is_image_animated(0));
    // Scroll far down so the image leaves the viewport.
    let center = bench.view.content_rect().center();
    for _ in 0..8 {
        bench.frame_with(vec![egui::Event::PointerMoved(center), wheel(500.0)]);
    }
    bench.frame();
    assert!(
        bench.shown().is_empty(),
        "image must be scrolled out of view before checking idle"
    );
    // Let egui's scrollbar fade animation settle so we verify zero ongoing repaints.
    for _ in 0..40 {
        bench.time += 0.1;
        bench.frame();
        if bench.last_repaint_delay == Duration::MAX {
            break;
        }
    }
    assert_eq!(
        bench.last_repaint_delay,
        Duration::MAX,
        "off-screen animated image must not schedule repaints"
    );
    let frame_when_scrolled = bench.images().image_frame_index(0).unwrap();
    // The thread that loaded the image may wake the window once, late, on a
    // busy machine. An animation asks for a frame after every frame.
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(180));
        bench.frame();
        assert_eq!(
            bench.images().image_frame_index(0).unwrap(),
            frame_when_scrolled,
            "off-screen animated image must not advance"
        );
        if bench.last_repaint_delay == Duration::MAX {
            break;
        }
    }
    assert_eq!(
        bench.last_repaint_delay,
        Duration::MAX,
        "off-screen animated image must remain idle after frame delay elapses"
    );
}

#[test]
fn oversized_animated_svg_degrades_within_per_image_cap_without_withheld_note() {
    set_program(env!("CARGO_BIN_EXE_made-app").into());
    let root = root();
    // Under Protocol v3 streaming, only the single displayed frame is retained
    // in decoded memory regardless of animation length, without marking the
    // document limited.
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">
        <rect x="0" y="0" width="200" height="200" fill="#2563eb">
            <animate attributeName="x" from="0" to="800" dur="10s" repeatCount="indefinite"/>
        </rect>
    </svg>"##;
    fs::write(root.path().join("big-anim.svg"), svg).unwrap();
    let (service, _) = offline();
    let md = "<img src=\"big-anim.svg\" width=\"1024\" height=\"1024\">\n";
    let mut bench = Bench::unpainted(&service, root.path(), "big.md", md);
    (bench.width, bench.height) = (1200.0, 1200.0);
    bench.settle();
    assert!(!bench.images().is_limited());
    let stats = bench.images().stats();
    assert!(
        stats.decoded_bytes <= made_app::rendered_images::DOCUMENT_ANIMATION_MAX_BYTES,
        "decoded_bytes {} exceeded 32 MiB cap",
        stats.decoded_bytes
    );
    assert!(bench.images().image_frame_count(0).is_some());
    let (_, tex) = bench.shown()[0];
    let dims = bench.pixels(tex).size;
    let frame_bytes = u64::from(dims[0] as u32) * u64::from(dims[1] as u32) * 4;
    assert_eq!(
        stats.decoded_bytes, frame_bytes,
        "streaming SVG should retain only one displayed frame ({frame_bytes} bytes), got {}",
        stats.decoded_bytes
    );
}

#[test]
fn animated_svg_plays_in_rendered_markdown_and_html() {
    set_program(env!("CARGO_BIN_EXE_made-app").into());
    let root = root();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40" viewBox="0 0 40 40">
        <rect x="0" y="0" width="16" height="16" fill="#e11d48">
            <animate attributeName="x" from="0" to="24" dur="0.4s" repeatCount="indefinite"/>
        </rect>
    </svg>"##;
    fs::write(root.path().join("spinner.svg"), svg).unwrap();
    let (service, _) = offline();
    let mut bench = Bench::open(&service, root.path(), "doc.md", "![s](spinner.svg)\n");
    assert!(bench.images().is_image_animated(0));
    // Streaming SVG retains only the single displayed frame in decoded memory.
    assert_eq!(bench.images().stats().decoded_bytes, 40 * 40 * 4);
    bench.frame_until("a later frame", |bench| {
        bench.images().image_frame_index(0).unwrap() >= 1
    });

    // HTML <img> also animates the SVG.
    let html = "<html><body><img src=\"spinner.svg\" alt=\"s\"></body></html>";
    let mut html_bench = Bench::open(&service, root.path(), "doc.html", html);
    assert!(html_bench.images().is_image_animated(0));
    assert!(html_bench.images().image_frame_count(0).unwrap() >= 2);
    html_bench.frame_until("a later frame", |bench| {
        bench.images().image_frame_index(0).unwrap() >= 1
    });
}

#[test]
fn animated_svg_alpha_color_renders_across_frames() {
    set_program(env!("CARGO_BIN_EXE_made-app").into());
    let root = root();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20">
        <rect x="0" y="0" width="20" height="20" fill="transparent">
            <animate attributeName="fill" from="transparent" to="#ff0000" dur="0.4s" repeatCount="indefinite"/>
        </rect>
    </svg>"##;
    fs::write(root.path().join("fade.svg"), svg).unwrap();
    let (service, _) = offline();
    let mut bench = Bench::open(&service, root.path(), "fade.md", "![f](fade.svg)\n");
    assert!(bench.images().is_image_animated(0));
    let (_, tex0) = bench.shown()[0];
    let px0 = bench.pixels(tex0).pixels[0];
    assert_eq!(px0.a(), 0, "frame 0 should be transparent: {px0:?}");
    bench.frame_until("a later frame with some of the color", |bench| {
        let (_, texture) = bench.shown()[0];
        let pixel = bench.pixels(texture).pixels[0];
        pixel.a() > 0 && pixel.r() > 0
    });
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
fn an_animated_gif_beyond_the_per_image_cap_plays_every_frame() {
    let root = root();
    // 36 frames of 1 MiB: 32 of them can be kept.
    let gif = long_gif(512, 36);
    fs::write(root.path().join("long.gif"), &gif).unwrap();
    let (service, _) = offline();
    let mut bench = Bench::unpainted(&service, root.path(), "long.md", "![g](long.gif)\n");
    (bench.width, bench.height) = (1200.0, 1200.0);
    bench.settle();
    assert!(bench.images().is_image_animated(0));
    assert!(!bench.images().is_limited());
    // The frame shown, the next one, the canvas and the file.
    assert_eq!(
        bench.images().stats().decoded_bytes,
        3 * 512 * 512 * 4 + gif.len() as u64
    );
    let texture = bench.shown()[0].1;
    let mut seen = vec![bench.images().image_frame_index(0).unwrap()];
    let deadline = Instant::now() + WAIT;
    while seen.iter().filter(|index| **index == 0).count() < 2 || seen.len() < 37 {
        assert!(Instant::now() < deadline, "{seen:?}");
        std::thread::sleep(Duration::from_millis(2));
        bench.frame();
        let index = bench.images().image_frame_index(0).unwrap();
        if seen.last() != Some(&index) {
            seen.push(index);
        }
    }
    let first = seen[0];
    let expected: Vec<_> = (0..seen.len()).map(|at| (first + at) % 36).collect();
    assert_eq!(seen, expected, "no frame is skipped or cut");
    assert_eq!(bench.shown()[0].1, texture, "one texture, updated in place");
}
