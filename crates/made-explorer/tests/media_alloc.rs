//! A PNG whose `iCCP` chunk inflates far beyond the decoded-pixel budget must
//! not make the decoder allocate more than that budget.
//!
//! The decoder limits have to be in force while the header chunks are read,
//! not set afterwards. This file measures the peak of live heap bytes with a
//! counting allocator, so it holds a single test: any other test thread would
//! add its own allocations to the peak.

#![cfg(feature = "media-decode")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use made_explorer::media::decode::{decode, MediaOutcome};
use made_explorer::media::{
    ImageFormat, MediaFile, MediaKind, MAX_IMAGE_PIXEL_BYTES, MEDIA_SIZE_LIMIT,
};

/// Room beside a profile that fills the budget: chunk and row buffers.
const HEADROOM: u64 = 16 * 1024 * 1024;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Counting;

fn grew(by: usize) {
    let live = LIVE.fetch_add(by, Ordering::Relaxed) + by;
    PEAK.fetch_max(live, Ordering::Relaxed);
}

// SAFETY: every call forwards to `System` unchanged; the counters are atomics.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        System.alloc(layout)
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        System.alloc_zeroed(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(ptr, layout);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size >= layout.size() {
            grew(new_size - layout.size());
        } else {
            LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
        }
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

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

/// Adler-32 of `data`.
fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1_u32, 0_u32);
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// A zlib stream that inflates to `1 + 258 * matches` zero bytes, about 13
/// bits per 258 bytes: one fixed-Huffman block of a literal and then
/// length-258, distance-1 matches.
fn zero_bomb(matches: usize) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    // Huffman codes go out most significant bit first.
    let mut code = |value: u32, width: u32| {
        for shift in (0..width).rev() {
            bits.push(value >> shift & 1 == 1);
        }
    };
    // BFINAL = 1, BTYPE = 01 (fixed codes), least significant bit first.
    code(1, 1);
    code(0b10, 2);
    code(0b0011_0000, 8); // literal 0
    for _ in 0..matches {
        code(0b1100_0101, 8); // length code 285: 258 bytes
        code(0, 5); // distance code 0: distance 1
    }
    code(0, 7); // end of block
    let mut stream = vec![0x78, 0x01];
    for group in bits.chunks(8) {
        let byte = group
            .iter()
            .enumerate()
            .fold(0_u8, |byte, (bit, set)| byte | (u8::from(*set) << bit));
        stream.push(byte);
    }
    let inflated = 1 + 258 * matches as u64;
    let low = (inflated % 65521) as u32;
    stream.extend_from_slice(&((low << 16) | 1).to_be_bytes());
    stream
}

/// A 10 by 10 RGBA PNG with one `iCCP` chunk that inflates to `inflated_mib`.
fn icc_bomb_png(inflated_mib: usize) -> Vec<u8> {
    let matches = inflated_mib * 1024 * 1024 / 258;
    let mut icc = b"a\0\0".to_vec();
    icc.extend(zero_bomb(matches));

    let mut ihdr = 10_u32.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&10_u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);

    let pixels = vec![0_u8; 10 * (1 + 10 * 4)];
    let mut idat = vec![0x78, 0x01, 0x01];
    idat.extend_from_slice(&(pixels.len() as u16).to_le_bytes());
    idat.extend_from_slice(&(!(pixels.len() as u16)).to_le_bytes());
    idat.extend_from_slice(&pixels);
    idat.extend_from_slice(&adler32(&pixels).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend(chunk(b"IHDR", &ihdr));
    out.extend(chunk(b"iCCP", &icc));
    out.extend(chunk(b"IDAT", &idat));
    out.extend(chunk(b"IEND", &[]));
    out
}

#[test]
fn an_icc_profile_bomb_peaks_below_the_pixel_budget() {
    // Inflating to a quarter more than the pixel budget cannot be done in
    // memory below it.
    let inflated_mib = MAX_IMAGE_PIXEL_BYTES as usize / (1024 * 1024) * 5 / 4;
    let bytes = icc_bomb_png(inflated_mib);
    assert!(
        (bytes.len() as u64) < MEDIA_SIZE_LIMIT,
        "the bomb is a loadable file of {} bytes",
        bytes.len()
    );
    let file = MediaFile {
        path: PathBuf::from("bomb.png"),
        kind: MediaKind::Image(ImageFormat::Png),
        size: bytes.len() as u64,
        bytes,
    };

    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let outcome = decode(file);
    let peak = PEAK.load(Ordering::Relaxed) - before;

    // The ten-pixel picture itself is fine, with or without its profile.
    assert!(
        matches!(outcome, MediaOutcome::Ready(_) | MediaOutcome::Failed(_)),
        "decoding ends either way"
    );
    // The file moved into `decode`, so `before` counts it; only the decoder's
    // own allocations are in `peak`. The profile may fill the budget, and a
    // few buffers sit beside it.
    let allowed = MAX_IMAGE_PIXEL_BYTES + HEADROOM;
    assert!(
        (peak as u64) <= allowed,
        "peak {peak} bytes above {allowed}: the {MAX_IMAGE_PIXEL_BYTES} byte budget plus headroom"
    );
}
