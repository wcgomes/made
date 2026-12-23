//! Image, SVG and font classification, the guarded 16 MiB read, and (behind the
//! `media-decode` feature) bounded off-thread decoding into UI-neutral data.
//!
//! Run the decoder tests with `cargo test -p made-explorer --features media-decode`;
//! `made-app` enables the feature, so a workspace test run covers them too.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use made_explorer::media::{
    classify, sanitize_font_name, FontFormat, ImageFormat, MediaKind, MediaLoad, MediaLoader,
    MAX_FONT_NAME_CHARS, MAX_IMAGE_PIXEL_BYTES, MAX_IMAGE_SIDE, MEDIA_SIZE_LIMIT,
};
use made_explorer::root_switch::RootGeneration;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("media")
}

fn loader() -> MediaLoader {
    MediaLoader::new(fixtures()).expect("fixture root")
}

#[test]
fn limits_match_the_spec() {
    assert_eq!(MEDIA_SIZE_LIMIT, 16 * 1024 * 1024);
    assert_eq!(MAX_IMAGE_SIDE, 16384);
    assert_eq!(MAX_IMAGE_PIXEL_BYTES, 128 * 1024 * 1024);
}

// --- classification ---------------------------------------------------------

#[test]
fn classifies_every_image_extension_case_insensitively() {
    let cases = [
        ("a.png", ImageFormat::Png),
        ("a.jpg", ImageFormat::Jpeg),
        ("a.jpeg", ImageFormat::Jpeg),
        ("a.gif", ImageFormat::Gif),
        ("a.ico", ImageFormat::Ico),
        ("a.webp", ImageFormat::Webp),
        ("a.bmp", ImageFormat::Bmp),
        ("A.PNG", ImageFormat::Png),
        ("photo.JpEg", ImageFormat::Jpeg),
        ("archive.tar.WEBP", ImageFormat::Webp),
    ];
    for (name, format) in cases {
        assert_eq!(
            classify(Path::new(name)),
            Some(MediaKind::Image(format)),
            "{name}"
        );
    }
}

#[test]
fn classifies_svg_and_font_extensions_case_insensitively() {
    assert_eq!(classify(Path::new("logo.svg")), Some(MediaKind::Svg));
    assert_eq!(classify(Path::new("LOGO.SVG")), Some(MediaKind::Svg));
    let fonts = [
        ("a.ttf", FontFormat::Ttf),
        ("a.otf", FontFormat::Otf),
        ("a.woff", FontFormat::Woff),
        ("a.woff2", FontFormat::Woff2),
        ("A.WOFF2", FontFormat::Woff2),
        ("a.TtF", FontFormat::Ttf),
    ];
    for (name, format) in fonts {
        assert_eq!(
            classify(Path::new(name)),
            Some(MediaKind::Font(format)),
            "{name}"
        );
    }
}

#[test]
fn leaves_other_files_to_the_text_preview() {
    for name in [
        "notes.txt",
        "Makefile",
        "image",
        "a.png.txt",
        "a.svgz",
        "a.ttc",
        "a.eot",
        "a.tiff",
        "a.avif",
        ".png",
        "png",
    ] {
        assert_eq!(classify(Path::new(name)), None, "{name}");
    }
}

#[test]
fn kinds_have_display_labels_for_the_meta_line() {
    assert_eq!(MediaKind::Image(ImageFormat::Png).label(), "PNG");
    assert_eq!(MediaKind::Image(ImageFormat::Jpeg).label(), "JPEG");
    assert_eq!(MediaKind::Image(ImageFormat::Webp).label(), "WebP");
    assert_eq!(MediaKind::Svg.label(), "SVG");
    assert_eq!(MediaKind::Font(FontFormat::Woff2).label(), "WOFF2");
}

// --- guarded bounded reads --------------------------------------------------

#[test]
fn loads_bytes_with_kind_and_size() {
    let MediaLoad::Loaded(file) = loader().load(fixtures().join("sample.png")) else {
        panic!("sample.png must load");
    };
    assert_eq!(file.kind, MediaKind::Image(ImageFormat::Png));
    assert_eq!(file.size, file.bytes.len() as u64);
    assert!(file.bytes.starts_with(b"\x89PNG"));
}

#[test]
fn reads_files_with_an_uppercase_extension() {
    let loaded = loader().load(fixtures().join("UPPER.PNG"));
    assert!(matches!(loaded, MediaLoad::Loaded(_)), "{loaded:?}");
}

#[test]
fn refuses_a_file_over_the_cap_without_returning_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.png");
    // 20 MiB generated at test time, as sparse zeros.
    File::create(&path)
        .unwrap()
        .set_len(20 * 1024 * 1024)
        .unwrap();
    let loader = MediaLoader::new(dir.path()).unwrap();
    match loader.load(&path) {
        MediaLoad::TooLarge {
            size,
            limit,
            message,
            ..
        } => {
            assert_eq!(size, 20 * 1024 * 1024);
            assert_eq!(limit, MEDIA_SIZE_LIMIT);
            assert!(message.contains("20971520"), "{message}");
        }
        other => panic!("expected TooLarge, got {other:?}"),
    }
}

#[test]
fn accepts_a_file_of_exactly_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("edge.ttf");
    File::create(&path)
        .unwrap()
        .set_len(MEDIA_SIZE_LIMIT)
        .unwrap();
    let loader = MediaLoader::new(dir.path()).unwrap();
    match loader.load(&path) {
        MediaLoad::Loaded(file) => assert_eq!(file.bytes.len() as u64, MEDIA_SIZE_LIMIT),
        other => panic!("expected Loaded, got {other:?}"),
    }
}

#[test]
fn refuses_one_byte_over_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("edge.bmp");
    File::create(&path)
        .unwrap()
        .set_len(MEDIA_SIZE_LIMIT + 1)
        .unwrap();
    let loader = MediaLoader::new(dir.path()).unwrap();
    assert!(matches!(loader.load(&path), MediaLoad::TooLarge { .. }));
}

#[test]
fn reports_missing_unreadable_forbidden_and_non_media_safely() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.txt"), "hello").unwrap();
    fs::create_dir(root.join("folder.png")).unwrap();
    fs::write(dir.path().join("outside.png"), b"x").unwrap();
    let loader = MediaLoader::new(&root).unwrap();

    assert!(matches!(
        loader.load(root.join("gone.png")),
        MediaLoad::Missing { .. }
    ));
    assert!(matches!(
        loader.load(root.join("folder.png")),
        MediaLoad::Unreadable { .. }
    ));
    assert!(matches!(
        loader.load(dir.path().join("outside.png")),
        MediaLoad::Forbidden { .. }
    ));
    assert!(matches!(
        loader.load(root.join("note.txt")),
        MediaLoad::NotMedia { .. }
    ));
}

#[cfg(unix)]
#[test]
fn refuses_a_symlink_that_escapes_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    fs::create_dir(&root).unwrap();
    fs::write(dir.path().join("secret.png"), b"x").unwrap();
    std::os::unix::fs::symlink(dir.path().join("secret.png"), root.join("link.png")).unwrap();
    let loader = MediaLoader::new(&root).unwrap();
    assert!(matches!(
        loader.load(root.join("link.png")),
        MediaLoad::Forbidden { .. }
    ));
}

#[test]
fn rejects_a_stale_generation_before_touching_the_filesystem() {
    let dir = tempfile::tempdir().unwrap();
    let loader = MediaLoader::with_generation(dir.path(), RootGeneration::INITIAL.next()).unwrap();
    assert!(loader
        .load_for(dir.path().join("a.png"), RootGeneration::INITIAL)
        .is_err());
}

// --- font name sanitizing ---------------------------------------------------

#[test]
fn sanitizing_removes_control_and_bidi_characters() {
    let dirty = "Evil\u{202e}Font\u{7}\u{1b}[31m\u{2066}Name\u{200f}\u{0}";
    let clean = sanitize_font_name(dirty).expect("name survives");
    assert_eq!(clean, "EvilFont[31mName");
    assert!(!clean.chars().any(char::is_control));
}

#[test]
fn sanitizing_bounds_the_length() {
    let long = "A".repeat(10_000);
    let clean = sanitize_font_name(&long).unwrap();
    assert!(clean.chars().count() <= MAX_FONT_NAME_CHARS);
}

#[test]
fn sanitizing_an_empty_result_is_none_so_the_file_name_is_used() {
    assert_eq!(sanitize_font_name("\u{202e}\u{7}  "), None);
    assert_eq!(sanitize_font_name(""), None);
}

// --- decoding (feature `media-decode`) --------------------------------------

#[cfg(feature = "media-decode")]
mod decode {
    use std::time::{Duration, Instant};

    use made_explorer::media::decode::{
        decode, load_and_decode, Decoded, FailureKind, MediaOutcome, MediaTask, RepeatCount,
        DEFAULT_FRAME_DELAY_MS, MAX_ANIMATION_FRAMES, MAX_ANIMATION_PIXEL_BYTES,
    };
    use made_explorer::media::{ImageFormat, MediaFile, MediaKind, MediaLoad};

    use super::*;

    fn outcome(name: &str) -> MediaOutcome {
        load_and_decode(&loader(), fixtures().join(name))
    }

    fn image(name: &str) -> (u32, u32, ImageFormat, u64) {
        match outcome(name) {
            MediaOutcome::Ready(item) => match item.content {
                Decoded::Image(image) => {
                    assert_eq!(
                        image.rgba.len() as u64,
                        u64::from(image.width) * u64::from(image.height) * 4
                    );
                    (image.width, image.height, image.format, item.size)
                }
                other => panic!("{name}: not an image: {other:?}"),
            },
            MediaOutcome::Failed(failure) => panic!("{name}: {failure:?}"),
        }
    }

    fn failure(name: &str) -> made_explorer::media::decode::MediaFailure {
        match outcome(name) {
            MediaOutcome::Failed(failure) => failure,
            MediaOutcome::Ready(item) => panic!("{name} must fail, got {:?}", item.kind),
        }
    }

    fn font(name: &str) -> made_explorer::media::decode::DecodedFont {
        match outcome(name) {
            MediaOutcome::Ready(item) => match item.content {
                Decoded::Font(font) => font,
                other => panic!("{name}: not a font: {other:?}"),
            },
            MediaOutcome::Failed(failure) => panic!("{name}: {failure:?}"),
        }
    }

    #[test]
    fn a_task_calls_its_wake_after_the_outcome_is_queued() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let woken = Arc::new(AtomicBool::new(false));
        let flag = woken.clone();
        let mut task = MediaTask::spawn_with_wake(
            loader(),
            fixtures().join("large.png"),
            Arc::new(move || flag.store(true, Ordering::SeqCst)),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while !woken.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "no wake");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(task.poll().is_some(), "outcome is ready when the wake runs");
    }

    #[test]
    fn decodes_each_image_format_with_its_dimensions() {
        for (name, format, size) in [
            ("sample.png", ImageFormat::Png, (32, 24)),
            ("UPPER.PNG", ImageFormat::Png, (32, 24)),
            ("sample.jpg", ImageFormat::Jpeg, (32, 24)),
            ("sample.jpeg", ImageFormat::Jpeg, (32, 24)),
            ("sample.gif", ImageFormat::Gif, (32, 24)),
            ("sample.ico", ImageFormat::Ico, (32, 32)),
            ("sample.webp", ImageFormat::Webp, (32, 24)),
            ("sample.bmp", ImageFormat::Bmp, (32, 24)),
        ] {
            let (w, h, got, _) = image(name);
            assert_eq!((w, h, got), (size.0, size.1, format), "{name}");
        }
    }

    #[test]
    fn decodes_a_6000_by_4000_photo_within_the_pixel_bound() {
        let (w, h, format, _) = image("large.png");
        assert_eq!((w, h, format), (6000, 4000, ImageFormat::Png));
        assert!(u64::from(w) * u64::from(h) * 4 <= MAX_IMAGE_PIXEL_BYTES);
    }

    #[test]
    fn animated_gif_and_webp_show_their_first_frame() {
        let (w, h, format, _) = image("animated.gif");
        assert_eq!((w, h, format), (16, 16, ImageFormat::Gif));
        let (w, h, format, _) = image("animated.webp");
        assert_eq!((w, h, format), (16, 16, ImageFormat::Webp));
    }

    #[test]
    fn animated_gif_first_frame_is_the_first_frames_pixels() {
        let MediaOutcome::Ready(item) = outcome("animated.gif") else {
            panic!("animated.gif must decode");
        };
        let Decoded::Image(image) = item.content else {
            panic!("image expected");
        };
        // Frame 0 is (0, 40, 200) with a white 4x4 corner; frame 2 is (200, 40, 20).
        assert_eq!(&image.rgba[0..4], &[255, 255, 255, 255]);
        let below_corner = (8 * 16 + 8) * 4;
        assert!(image.rgba[below_corner + 2] > 150, "first frame is blue");
    }

    fn synthetic_gif(frames: usize, delay_cs: u16, loop_count: Option<u16>) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"GIF89a");
        out.extend_from_slice(&1_u16.to_le_bytes()); // width
        out.extend_from_slice(&1_u16.to_le_bytes()); // height
        out.push(0x80); // GCT flag, 2-color table
        out.push(0); // bg index
        out.push(0); // pixel aspect
                     // GCT: color 0 = red, color 1 = green
        out.extend_from_slice(&[255, 0, 0, 0, 255, 0]);
        if let Some(loops) = loop_count {
            out.extend_from_slice(&[0x21, 0xFF, 0x0B]);
            out.extend_from_slice(b"NETSCAPE2.0");
            out.extend_from_slice(&[0x03, 0x01]);
            out.extend_from_slice(&loops.to_le_bytes());
            out.push(0x00);
        }
        for i in 0..frames {
            // GCE
            out.extend_from_slice(&[0x21, 0xF9, 0x04, 0x00]);
            out.extend_from_slice(&delay_cs.to_le_bytes());
            out.extend_from_slice(&[0x00, 0x00]);
            // Image descriptor: 1x1 at (0,0)
            out.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0]);
            // LZW min code size = 2, 1 data sub-block encoding a single pixel (0 or 1)
            let code_byte = if i % 2 == 0 { 0x44 } else { 0x4C };
            out.extend_from_slice(&[0x02, 0x02, code_byte, 0x01, 0x00]);
        }
        out.push(0x3B);
        out
    }

    #[test]
    fn animated_gif_and_webp_decode_multiple_distinct_frames() {
        for name in ["animated.gif", "animated.webp"] {
            let MediaOutcome::Ready(item) = outcome(name) else {
                panic!("{name} must decode");
            };
            let Decoded::Image(image) = item.content else {
                panic!("image expected");
            };
            assert!(image.is_animated(), "{name} should be animated");
            assert_eq!(image.frame_count(), 3, "{name} frame count");
            assert_eq!(image.repeat, RepeatCount::Infinite, "{name} repeat");
            assert_eq!(image.delay_ms, 100, "{name} delay");
            assert!(!image.cut, "{name} is whole");
            let source = image.source.as_ref().expect("source");
            assert_eq!(source.frames().count(), 3, "{name} frames read again");
            assert_ne!(
                image.rgba, image.extra_frames[1].rgba,
                "{name} frames must differ"
            );
        }
    }

    #[test]
    fn gif_delay_normalization_loop_counts_truncation_and_frame_cap() {
        // Sub-20ms delay normalizes to 100ms; loop=2 means 3 total plays.
        let bytes = synthetic_gif(3, 1, Some(2)); // 1 cs = 10 ms -> 100 ms
        let MediaOutcome::Ready(item) = decode(MediaFile {
            path: PathBuf::from("fast.gif"),
            kind: MediaKind::Image(ImageFormat::Gif),
            size: bytes.len() as u64,
            bytes: bytes.clone(),
        }) else {
            panic!("synthetic gif must decode");
        };
        let Decoded::Image(image) = item.content else {
            panic!("image expected");
        };
        assert_eq!(image.frame_count(), 3);
        assert_eq!(image.delay_ms, DEFAULT_FRAME_DELAY_MS);
        assert_eq!(image.extra_frames[0].delay_ms, DEFAULT_FRAME_DELAY_MS);
        assert_eq!(image.repeat, RepeatCount::Finite(3));

        // Truncated trailing frame keeps earlier valid frames cleanly.
        let truncated = &bytes[..bytes.len() - 6];
        let MediaOutcome::Ready(item) = decode(MediaFile {
            path: PathBuf::from("trunc.gif"),
            kind: MediaKind::Image(ImageFormat::Gif),
            size: truncated.len() as u64,
            bytes: truncated.to_vec(),
        }) else {
            panic!("truncated trailing frame must keep valid prefix");
        };
        let Decoded::Image(image) = item.content else {
            panic!("image expected");
        };
        assert!(
            image.frame_count() >= 2,
            "kept prefix: {}",
            image.frame_count()
        );

        // Frame count caps at MAX_ANIMATION_FRAMES.
        let many = synthetic_gif(MAX_ANIMATION_FRAMES + 20, 5, Some(0));
        let MediaOutcome::Ready(item) = decode(MediaFile {
            path: PathBuf::from("many.gif"),
            kind: MediaKind::Image(ImageFormat::Gif),
            size: many.len() as u64,
            bytes: many,
        }) else {
            panic!("high-frame gif must decode within cap");
        };
        let Decoded::Image(image) = item.content else {
            panic!("image expected");
        };
        assert_eq!(image.frame_count(), MAX_ANIMATION_FRAMES);
        // The rest are read from its source, one at a time.
        assert!(image.cut);
        let frames: Vec<_> = image.source.unwrap().frames().collect();
        assert_eq!(frames.len(), MAX_ANIMATION_FRAMES + 20);
        assert_eq!(frames[0].rgba, image.rgba);
        assert_eq!(frames[1..MAX_ANIMATION_FRAMES], image.extra_frames);
        assert_eq!(image.repeat, RepeatCount::Infinite);

        // No NETSCAPE extension -> Finite(1).
        let once = synthetic_gif(2, 5, None);
        let MediaOutcome::Ready(item) = decode(MediaFile {
            path: PathBuf::from("once.gif"),
            kind: MediaKind::Image(ImageFormat::Gif),
            size: once.len() as u64,
            bytes: once,
        }) else {
            panic!("no-loop gif must decode");
        };
        let Decoded::Image(image) = item.content else {
            panic!("image expected");
        };
        assert_eq!(image.repeat, RepeatCount::Finite(1));
    }

    fn lzw_solid_subblocks(pixel: u8, count: usize) -> Vec<u8> {
        let mut bits_buf = 0_u64;
        let mut bits_len = 0_u32;
        let mut stream = Vec::new();
        let mut emit = |code: u16, width: u32| {
            bits_buf |= u64::from(code) << bits_len;
            bits_len += width;
            while bits_len >= 8 {
                stream.push((bits_buf & 0xFF) as u8);
                bits_buf >>= 8;
                bits_len -= 8;
            }
        };
        let mut rem = count;
        let mut width = 3_u32;
        let mut next = 6_u16;
        let mut run_len = 1_usize;
        emit(4, width); // CLEAR
        if rem > 0 {
            emit(u16::from(pixel), width);
            rem -= 1;
        }
        while rem > 0 {
            let next_len = run_len + 1;
            if rem < next_len {
                let code = if rem == 1 {
                    u16::from(pixel)
                } else {
                    4 + rem as u16
                };
                emit(code, width);
                break;
            }
            emit(next, width);
            rem -= next_len;
            run_len = next_len;
            next += 1;
            if next == (1_u16 << width) && width < 12 {
                width += 1;
            } else if next == 4095 {
                emit(4, width); // CLEAR
                width = 3;
                next = 6;
                run_len = 1;
                if rem > 0 {
                    emit(u16::from(pixel), width);
                    rem -= 1;
                }
            }
        }
        emit(5, width); // EOI
        if bits_len > 0 {
            stream.push((bits_buf & 0xFF) as u8);
        }
        let mut out = vec![0x02]; // LZW min code size = 2
        for chunk in stream.chunks(255) {
            out.push(chunk.len() as u8);
            out.extend_from_slice(chunk);
        }
        out.push(0x00);
        out
    }

    fn synthetic_large_gif(width: u16, height: u16, frames: usize) -> Vec<u8> {
        let pixels = usize::from(width) * usize::from(height);
        let mut out = Vec::new();
        out.extend_from_slice(b"GIF89a");
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&[0x80, 0, 0]); // GCT flag, 2-color table
        out.extend_from_slice(&[255, 0, 0, 0, 255, 0]);
        out.extend_from_slice(&[0x21, 0xFF, 0x0B]);
        out.extend_from_slice(b"NETSCAPE2.0");
        out.extend_from_slice(&[0x03, 0x01, 0x00, 0x00, 0x00]);
        for i in 0..frames {
            out.extend_from_slice(&[0x21, 0xF9, 0x04, 0x00, 10, 0, 0, 0]);
            out.extend_from_slice(&[0x2C, 0, 0, 0, 0]);
            out.extend_from_slice(&width.to_le_bytes());
            out.extend_from_slice(&height.to_le_bytes());
            out.push(0);
            out.extend(lzw_solid_subblocks((i % 2) as u8, pixels));
        }
        out.push(0x3B);
        out
    }

    #[test]
    fn gif_animation_caps_frames_at_max_animation_pixel_bytes() {
        // 2048x2048x4 = 16 MiB per frame; 10 frames = 160 MiB > 128 MiB cap.
        let bytes = synthetic_large_gif(2048, 2048, 10);
        let MediaOutcome::Ready(item) = decode(MediaFile {
            path: PathBuf::from("large-anim.gif"),
            kind: MediaKind::Image(ImageFormat::Gif),
            size: bytes.len() as u64,
            bytes,
        }) else {
            panic!("large animated gif must decode within pixel-byte cap");
        };
        let Decoded::Image(image) = item.content else {
            panic!("image expected");
        };
        let frame_bytes = u64::from(image.width) * u64::from(image.height) * 4;
        let total_bytes = frame_bytes * image.frame_count() as u64;
        assert_eq!(
            image.frame_count(),
            8,
            "expected exact cap of 8 frames at 16 MiB/frame, got {}",
            image.frame_count()
        );
        assert!(
            total_bytes <= MAX_ANIMATION_PIXEL_BYTES,
            "{total_bytes} exceeded {MAX_ANIMATION_PIXEL_BYTES}"
        );
    }

    #[test]
    fn a_webp_beyond_the_frame_cap_is_read_whole_from_its_source() {
        // Repeats the frame chunks of the 3-frame fixture.
        let file = std::fs::read(fixtures().join("animated.webp")).unwrap();
        let (mut head, mut frames) = (file[..12].to_vec(), Vec::new());
        let mut at = 12;
        while at < file.len() {
            let length = u32::from_le_bytes(file[at + 4..at + 8].try_into().unwrap()) as usize;
            let end = at + 8 + length + length % 2;
            let chunks = if &file[at..at + 4] == b"ANMF" {
                &mut frames
            } else {
                &mut head
            };
            chunks.extend_from_slice(&file[at..end]);
            at = end;
        }
        let mut bytes = head;
        bytes.extend(frames.repeat(110));
        let riff = (bytes.len() as u32 - 8).to_le_bytes();
        bytes[4..8].copy_from_slice(&riff);
        let MediaOutcome::Ready(item) = decode(MediaFile {
            path: PathBuf::from("long.webp"),
            kind: MediaKind::Image(ImageFormat::Webp),
            size: bytes.len() as u64,
            bytes,
        }) else {
            panic!("long webp must decode");
        };
        let Decoded::Image(image) = item.content else {
            panic!("image expected");
        };
        assert!(image.cut);
        let read: Vec<_> = image.source.unwrap().frames().collect();
        assert_eq!(read.len(), 330);
        assert_eq!(read[1..MAX_ANIMATION_FRAMES], image.extra_frames);
    }

    #[test]
    fn an_ico_with_several_images_shows_the_largest() {
        let (w, h, format, _) = image("multi.ico");
        assert_eq!((w, h, format), (256, 256, ImageFormat::Ico));
    }

    #[test]
    fn a_truncated_png_is_a_safe_failure_with_the_size() {
        let failure = failure("truncated.png");
        assert_eq!(failure.kind, FailureKind::Corrupt);
        let size = fs::metadata(fixtures().join("truncated.png"))
            .unwrap()
            .len();
        assert_eq!(failure.size, Some(size));
        assert!(failure.message.contains(&size.to_string()), "{failure:?}");
    }

    #[test]
    fn a_text_file_named_jpg_is_a_safe_failure_without_raw_bytes() {
        let failure = failure("text.jpg");
        assert!(
            matches!(failure.kind, FailureKind::Mismatch | FailureKind::Corrupt),
            "{failure:?}"
        );
        assert!(!failure.message.contains("plain text"), "{failure:?}");
        assert!(failure.message.contains("31"), "size is shown: {failure:?}");
    }

    #[test]
    fn a_png_header_declaring_100000_by_100000_is_refused_before_allocating() {
        let started = Instant::now();
        let failure = failure("huge-header.png");
        assert_eq!(failure.kind, FailureKind::TooManyPixels);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(failure.message.contains("100000"), "{failure:?}");
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0_u32;
        for byte in data {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    fn chunk(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = (body.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        let mut crc_input = kind.to_vec();
        crc_input.extend_from_slice(body);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
        out
    }

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut ihdr = width.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        out.extend(chunk(b"IHDR", &ihdr));
        out.extend(chunk(
            b"IDAT",
            &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01],
        ));
        out.extend(chunk(b"IEND", &[]));
        out
    }

    fn decode_bytes(name: &str, bytes: Vec<u8>) -> MediaOutcome {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        load_and_decode(&MediaLoader::new(dir.path()).unwrap(), &path)
    }

    #[test]
    fn a_side_over_16384_pixels_is_refused() {
        let MediaOutcome::Failed(failure) = decode_bytes("wide.png", png_header(16385, 1)) else {
            panic!("16385 px side must fail");
        };
        assert_eq!(failure.kind, FailureKind::TooManyPixels);
    }

    #[test]
    fn more_than_128_mib_of_decoded_pixels_is_refused() {
        // 16384 x 2049 x 4 bytes is just over 128 MiB.
        let MediaOutcome::Failed(failure) = decode_bytes("tall.png", png_header(16384, 2049))
        else {
            panic!("over-budget pixels must fail");
        };
        assert_eq!(failure.kind, FailureKind::TooManyPixels);
    }

    #[test]
    fn a_picture_that_is_not_what_its_extension_claims_is_a_mismatch() {
        let png = fs::read(fixtures().join("sample.png")).unwrap();
        let MediaOutcome::Failed(failure) = decode_bytes("actually-png.jpg", png) else {
            panic!("png bytes named .jpg must fail");
        };
        assert_eq!(failure.kind, FailureKind::Mismatch);
    }

    #[test]
    fn oversized_input_never_reaches_the_decoder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.png");
        File::create(&path)
            .unwrap()
            .set_len(20 * 1024 * 1024)
            .unwrap();
        let outcome = load_and_decode(&MediaLoader::new(dir.path()).unwrap(), &path);
        let MediaOutcome::Failed(failure) = outcome else {
            panic!("20 MiB must fail");
        };
        assert_eq!(failure.kind, FailureKind::TooLarge);
        assert_eq!(failure.size, Some(20 * 1024 * 1024));
    }

    #[test]
    fn decodes_ttf_otf_woff_and_woff2_with_their_names() {
        for name in ["sample.ttf", "sample.otf", "sample.woff", "sample.woff2"] {
            let font = font(name);
            assert_eq!(font.family.as_deref(), Some("Made Sample"), "{name}");
            assert_eq!(font.style.as_deref(), Some("Regular"), "{name}");
            assert!(font.sfnt.len() > 100, "{name} keeps usable sfnt bytes");
            assert!(
                font.sfnt.starts_with(&[0, 1, 0, 0]) || font.sfnt.starts_with(b"OTTO"),
                "{name} is a plain sfnt, not a web font container"
            );
        }
    }

    #[test]
    fn a_corrupt_font_is_a_safe_failure_with_the_size() {
        let failure = failure("corrupt.ttf");
        assert_eq!(failure.kind, FailureKind::Corrupt);
        let size = fs::metadata(fixtures().join("corrupt.ttf")).unwrap().len();
        assert!(failure.message.contains(&size.to_string()), "{failure:?}");
    }

    #[test]
    fn a_font_name_with_control_and_bidi_characters_is_sanitized() {
        let font = font("bidi-name.ttf");
        let family = font.family.expect("family survives sanitizing");
        let style = font.style.expect("style survives sanitizing");
        for name in [&family, &style] {
            assert!(name.chars().count() <= MAX_FONT_NAME_CHARS);
            assert!(!name.chars().any(char::is_control), "{name:?}");
            assert!(
                !name
                    .chars()
                    .any(|c| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')),
                "{name:?}"
            );
        }
        assert_eq!(family, "EvilFont[31mName");
        assert_eq!(style, "Regular");
    }

    /// A view hands a font to the process that draws it: nothing of it is
    /// read here, however broken it is.
    #[test]
    fn a_task_hands_over_the_bytes_of_a_font_undecoded() {
        let wait = |mut task: MediaTask| match task.wait(Duration::from_secs(10)) {
            Some(MediaOutcome::Ready(item)) => item,
            other => panic!("{other:?}"),
        };
        for name in [
            "sample.ttf",
            "sample.otf",
            "sample.woff",
            "sample.woff2",
            "corrupt.ttf",
        ] {
            let bytes = std::fs::read(fixtures().join(name)).unwrap();
            let format = match classify(Path::new(name)) {
                Some(MediaKind::Font(format)) => format,
                other => panic!("{other:?}"),
            };
            let read = wait(MediaTask::spawn(loader(), fixtures().join(name)));
            let sent = wait(MediaTask::spawn_decode(MediaFile {
                path: name.into(),
                kind: MediaKind::Font(format),
                size: bytes.len() as u64,
                bytes: bytes.clone(),
            }));
            for item in [read, sent] {
                assert_eq!(item.size, bytes.len() as u64);
                assert_eq!(item.kind, MediaKind::Font(format));
                let Decoded::FontFile(file) = item.content else {
                    panic!("{name}: not the file");
                };
                assert_eq!(file.format, format);
                assert!(file.bytes == bytes, "{name}");
            }
        }
        // `decode` still reads one.
        assert!(matches!(
            load_and_decode(&loader(), fixtures().join("sample.ttf")),
            MediaOutcome::Ready(item) if matches!(item.content, Decoded::Font(_))
        ));
    }

    #[test]
    fn an_image_given_a_font_extension_is_a_safe_failure() {
        let png = fs::read(fixtures().join("sample.png")).unwrap();
        let MediaOutcome::Failed(failure) = decode_bytes("fake.woff2", png) else {
            panic!("png bytes named .woff2 must fail");
        };
        assert_eq!(failure.kind, FailureKind::Corrupt);
    }

    #[test]
    fn svg_keeps_its_source_and_is_editable_within_the_text_limit() {
        let MediaOutcome::Ready(item) = outcome("sample.svg") else {
            panic!("svg must load");
        };
        assert_eq!(item.kind, MediaKind::Svg);
        let Decoded::Svg(svg) = item.content else {
            panic!("svg content expected");
        };
        assert!(svg.source.contains("<rect"));
        assert!(svg.editable);
    }

    #[test]
    fn a_large_svg_renders_but_is_not_editable() {
        let mut source = String::from("<svg xmlns=\"http://www.w3.org/2000/svg\"><!--");
        source.push_str(&"x".repeat(3 * 1024 * 1024));
        source.push_str("--></svg>");
        let MediaOutcome::Ready(item) = decode_bytes("big.svg", source.into_bytes()) else {
            panic!("a 3 MiB svg is within the media cap");
        };
        let Decoded::Svg(svg) = item.content else {
            panic!("svg content expected");
        };
        assert!(!svg.editable);
    }

    #[test]
    fn an_svg_that_is_not_utf8_is_a_safe_failure() {
        let MediaOutcome::Failed(failure) = decode_bytes("bad.svg", vec![0xff, 0xfe, 0x00, 0x80])
        else {
            panic!("non-UTF-8 svg must fail");
        };
        assert_eq!(failure.kind, FailureKind::Corrupt);
    }

    #[test]
    fn decode_works_on_already_loaded_bytes() {
        let MediaLoad::Loaded(file) = loader().load(fixtures().join("sample.bmp")) else {
            panic!("bmp loads");
        };
        assert!(matches!(decode(file), MediaOutcome::Ready(_)));
    }

    #[test]
    fn the_background_task_delivers_one_outcome_off_the_calling_thread() {
        let mut task = MediaTask::spawn(loader(), fixtures().join("large.png"));
        let outcome = task.wait(Duration::from_secs(10));
        assert!(matches!(outcome, Some(MediaOutcome::Ready(_))));
        assert!(task.poll().is_none(), "the outcome is delivered once");
    }
}
