//! Hostile SVGs: each ends its own drawing process and nothing else. They are
//! generated small here, and every test that shows one runs in a child of the
//! harness, so that one that took this process down would fail by its name.

mod bounded_child;
mod drawing_processes;
mod in_child;
mod raw_drawing;

use std::time::{Duration, Instant};

use in_child::in_child;
use made_app::isolated_render::set_program;
use made_app::media_view::render_svg;
use raw_drawing::{draw, held};

/// The request for an SVG file view.
fn svg_request(svg: &[u8]) -> Vec<u8> {
    let mut request = vec![2];
    request.extend(2048_u32.to_le_bytes());
    request.push(0); // Mode::SingleShot (protocol v3)
    request.extend((svg.len() as u64).to_le_bytes());
    request.extend(svg);
    request
}

const SPACES: &str =
    "xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"";

fn svg(body: &str) -> String {
    format!("<svg {SPACES} width=\"100\" height=\"100\">{body}</svg>")
}

fn nested(levels: usize) -> String {
    format!("{}<rect/>{}", "<g>".repeat(levels), "</g>".repeat(levels))
}

/// `count` patterns, markers or filters that each refer to the next.
fn chain(kind: &str, count: usize) -> String {
    let links: String = (0..count)
        .map(|at| {
            let next = at + 1;
            match kind {
                "pattern" => format!("<pattern id=\"p{at}\" width=\"9\" height=\"9\" patternUnits=\"userSpaceOnUse\"><path d=\"M0 0h9v9\" fill=\"url(#p{next})\"/></pattern>"),
                "marker" => format!("<marker id=\"p{at}\"><path d=\"M0 0L9 9\" marker-end=\"url(#p{next})\"/></marker>"),
                "feImage" => format!("<filter id=\"f{at}\"><feImage xlink:href=\"#r{next}\"/></filter><rect id=\"r{at}\" width=\"9\" height=\"9\" filter=\"url(#f{at})\"/>"),
                other => panic!("{other}"),
            }
        })
        .collect();
    let first = match kind {
        "pattern" => "<rect width=\"90\" height=\"90\" fill=\"url(#p0)\"/>".to_owned(),
        "marker" => "<path d=\"M0 0L90 90\" marker-end=\"url(#p0)\"/>".to_owned(),
        _ => format!("<rect id=\"r{count}\" width=\"9\" height=\"9\"/>"),
    };
    svg(&format!("{links}{first}"))
}

/// Patterns or markers nested 12 levels deep with 10 uses each.
fn tree(kind: &str) -> String {
    let levels: String = (0..12)
        .map(|at| {
            let next = at + 1;
            if kind == "pattern" {
                let uses = format!("<rect width=\"9\" height=\"9\" fill=\"url(#p{next})\"/>").repeat(10);
                format!("<pattern id=\"p{at}\" width=\"10\" height=\"10\" patternUnits=\"userSpaceOnUse\">{uses}</pattern>")
            } else {
                let uses = format!("<path d=\"M0 0L9 9\" marker-end=\"url(#p{next})\"/>").repeat(10);
                format!("<marker id=\"p{at}\">{uses}</marker>")
            }
        })
        .collect();
    svg(&if kind == "pattern" {
        format!("{levels}<pattern id=\"p12\" width=\"9\" height=\"9\" patternUnits=\"userSpaceOnUse\"><rect width=\"9\" height=\"9\"/></pattern><rect width=\"90\" height=\"90\" fill=\"url(#p0)\"/>")
    } else {
        format!("{levels}<marker id=\"p12\"><path d=\"M0 0L9 9\"/></marker><path d=\"M0 0L90 90\" marker-end=\"url(#p0)\"/>")
    })
}

fn filtered(primitives: &str) -> String {
    format!("<svg {SPACES} width=\"2000\" height=\"2000\"><filter id=\"f\" x=\"0\" y=\"0\" width=\"1\" height=\"1\">{primitives}</filter><rect width=\"2000\" height=\"2000\" filter=\"url(#f)\"/></svg>")
}

/// Layers as large as the canvas, one in the other.
fn layers(count: usize, side: u32) -> String {
    format!(
        "<svg {SPACES} width=\"{side}\" height=\"{side}\">{}<rect width=\"{side}\" height=\"{side}\" fill=\"#228833\"/>{}</svg>",
        "<g opacity=\".9\">".repeat(count),
        "</g>".repeat(count)
    )
}

fn hostile() -> Vec<(&'static str, String)> {
    let deep = nested(200_000);
    let uses: String = (1..40)
        .map(|at| {
            let use_of = format!("<use xlink:href=\"#u{}\"/>", at - 1).repeat(2);
            format!("<g id=\"u{at}\">{use_of}</g>")
        })
        .collect();
    let line = format!("M0 0{}", "l1 1".repeat(60_000));
    vec![
        ("nested groups", svg(&deep)),
        (
            "nested groups in an entity a scan does not see",
            format!("<!DOCTYPE svg [<!-- ]><?x --><!ENTITY a \"{deep}\"><!-- ?><svg -->]><svg {SPACES} width=\"9\" height=\"9\">&a;</svg>"),
        ),
        ("chain of patterns", chain("pattern", 12_000)),
        ("chain of markers", chain("marker", 12_000)),
        ("chain of feImage", chain("feImage", 12_000)),
        ("tree of markers", tree("marker")),
        ("tree of patterns", tree("pattern")),
        (
            "use elements",
            svg(&format!("<rect id=\"u0\" width=\"9\" height=\"9\"/>{uses}")),
        ),
        (
            "use of a long path",
            svg(&format!("<defs><path id=\"p\" d=\"{line}\"/></defs>{}", "<use xlink:href=\"#p\"/>".repeat(40_000))),
        ),
        (
            "entities",
            format!("<!DOCTYPE svg [<!ENTITY a \"{}\">]><svg {SPACES} width=\"9\" height=\"9\"><desc>{}</desc></svg>", "x".repeat(100_000), "&a;".repeat(100_000)),
        ),
        ("morphology", filtered("<feMorphology radius=\"900\"/>")),
        (
            "turbulence",
            filtered("<feTurbulence baseFrequency=\".1\" numOctaves=\"100000000\"/>"),
        ),
        ("filters by the hundred", filtered(&"<feOffset dx=\"1\" result=\"a\"/>".repeat(400))),
        ("layers by the hundred", layers(400, 2000)),
        (
            "markers on markers",
            svg(&format!("<marker id=\"m\"><path d=\"{line}\"/></marker><path marker-mid=\"url(#m)\" d=\"{line}\" stroke=\"red\"/>")),
        ),
        (
            "dashes",
            svg(&"<path d=\"M0 0 C 90 10 10 90 100 100 Z\" stroke=\"#000\" stroke-dasharray=\".001\" stroke-width=\"9\"/>".repeat(4_000)),
        ),
    ]
}

fn badge() -> String {
    format!("<svg {SPACES} width=\"96\" height=\"20\"><rect width=\"96\" height=\"20\" rx=\"3\" fill=\"#004400\"/><text x=\"8\" y=\"14\" font-size=\"11\" fill=\"#fff\" font-family=\"Verdana\">passing</text></svg>")
}

#[test]
fn each_hostile_svg_ends_its_own_drawing_process_quietly() {
    if in_child("each_hostile_svg_ends_its_own_drawing_process_quietly") {
        return;
    }
    let mut worst = (Duration::ZERO, "");
    let mut largest = (0, "");
    for (name, source) in hostile() {
        let outcome = draw(svg_request(source.as_bytes()));
        eprintln!(
            "{name}: {} bytes, {:?}, {} MiB, status {:?}, {:?}",
            source.len(),
            outcome.took,
            outcome.peak >> 20,
            outcome.status,
            outcome.exit
        );
        assert!(outcome.is_quiet_failure(), "{name}: {outcome:?}");
        assert!(outcome.took < Duration::from_secs(6), "{name}");
        // A quarter over the limit, and what is taken between two looks, which
        // the process itself bounds however late its watchdog is.
        assert!(outcome.peak < 800 << 20, "{name}: {}", outcome.peak);
        worst = worst.max((outcome.took, name));
        largest = largest.max((outcome.peak, name));
    }
    eprintln!("longest {worst:?}, largest {largest:?}");
}

#[test]
fn each_hostile_svg_shows_a_reason_and_the_next_one_is_drawn() {
    if in_child("each_hostile_svg_shows_a_reason_and_the_next_one_is_drawn") {
        return;
    }
    set_program(env!("CARGO_BIN_EXE_made-app").into());
    render_svg(&badge()).expect("a good one");
    let before = held(std::process::id());
    for (name, source) in hostile() {
        let begun = Instant::now();
        let reason = render_svg(&source).expect_err(name);
        let took = begun.elapsed();
        assert!(reason.contains("could not be rendered"), "{name}: {reason}");
        assert!(took < Duration::from_secs(6), "{name}: {took:?}");
        let grown = held(std::process::id()).saturating_sub(before);
        assert!(grown < 64 << 20, "{name}: {grown} bytes more");
        let image = render_svg(&badge()).unwrap_or_else(|reason| panic!("{name}: {reason}"));
        assert_eq!((image.width, image.height), (96, 20));
    }
    #[cfg(unix)]
    drawing_processes::wait_for_children(Duration::from_secs(1), |count| count == 0);
}

#[test]
fn an_embedded_compressed_svg_is_not_opened_without_bound() {
    if in_child("an_embedded_compressed_svg_is_not_opened_without_bound") {
        return;
    }
    // A gzip stream of 4 GiB of zeros, as stored blocks would never be small:
    // one deflate block that repeats a zero, over and over.
    let mut bits = Bits::default();
    bits.put(1, 1);
    bits.put(1, 2);
    bits.code(0x30, 8);
    for _ in 0..3_000_000 {
        // Length 258, distance 1.
        bits.code(0b1100_0101, 8);
        bits.code(0, 5);
    }
    bits.code(0, 7);
    let mut gzip = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
    gzip.extend(bits.bytes());
    gzip.extend([0; 8]);
    let source = svg(&format!(
        "<image href=\"data:image/svg+xml;base64,{}\" width=\"9\" height=\"9\"/>",
        base64(&gzip)
    ));
    let outcome = draw(svg_request(source.as_bytes()));
    eprintln!("embedded: {outcome:?}");
    assert!(outcome.took < Duration::from_secs(6));
    assert!(outcome.peak < 800 << 20, "{}", outcome.peak);
    assert!(outcome.exit.is_none_or(|exit| exit.code().is_some()));
}

#[test]
fn ordinary_svgs_with_many_layers_and_text_are_drawn() {
    set_program(env!("CARGO_BIN_EXE_made-app").into());
    // Smaller in a debug build, to keep the test quick.
    let side: u32 = if cfg!(debug_assertions) { 500 } else { 2000 };
    let image = render_svg(&layers(24, side)).expect("24 full-canvas layers");
    assert_eq!((image.width, image.height), (side, side));
    let center = ((side / 2) * side + side / 2) as usize * 4;
    assert!(image.rgba()[center + 1] > image.rgba()[center], "its color");
    let image = render_svg(&badge()).expect("a badge");
    let light = image
        .rgba()
        .chunks(4)
        .filter(|pixel| pixel[0] > 200)
        .count();
    assert!(light > 10, "its text is drawn");
    let icon = include_str!("../assets/app-icon/made-icon.svg");
    let image = render_svg(icon).expect("the repository icon");
    assert!(image.rgba().chunks(4).any(|pixel| pixel[3] == 255));
}

/// Deflate bits, least significant first.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    held: u32,
    count: u32,
}

impl Bits {
    fn put(&mut self, value: u32, bits: u32) {
        self.held |= value << self.count;
        self.count += bits;
        while self.count >= 8 {
            self.bytes.push(self.held as u8);
            self.held >>= 8;
            self.count -= 8;
        }
    }

    /// A Huffman code, most significant bit first.
    fn code(&mut self, code: u32, bits: u32) {
        for bit in (0..bits).rev() {
            self.put((code >> bit) & 1, 1);
        }
    }

    fn bytes(mut self) -> Vec<u8> {
        self.put(0, 7);
        self.bytes
    }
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
