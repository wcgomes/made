#!/usr/bin/env python3
"""Regenerates the media fixtures in this folder (Pillow required).

Usage: python3 generate.py [output-dir]

`sample.woff2` is produced separately from `sample.ttf` with ttf2woff2 0.14.1
(see README.md). Everything is generated, so the files carry no third-party
license.
"""
import struct
import sys
import zlib
from pathlib import Path

from PIL import Image, ImageDraw

OUT = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent


def sample_image(w, h):
    img = Image.new("RGB", (w, h))
    px = img.load()
    for y in range(h):
        for x in range(w):
            px[x, y] = (x * 255 // max(w - 1, 1), y * 255 // max(h - 1, 1), 128)
    return img


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


def png_with_header(w, h):
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(b""))
        + chunk(b"IEND", b"")
    )


def write_images():
    img = sample_image(32, 24)
    img.save(OUT / "sample.png")
    img.save(OUT / "UPPER.PNG")
    img.save(OUT / "sample.jpg", quality=80)
    img.save(OUT / "sample.jpeg", quality=80)
    img.save(OUT / "sample.gif")
    img.save(OUT / "sample.bmp")
    img.save(OUT / "sample.webp", lossless=True)
    sample_image(32, 32).convert("RGBA").save(OUT / "sample.ico", sizes=[(32, 32)])
    frames = []
    for i in range(3):
        f = Image.new("RGB", (16, 16), (i * 100, 40, 200 - i * 90))
        ImageDraw.Draw(f).rectangle([0, 0, 3, 3], fill=(255, 255, 255))
        frames.append(f)
    frames[0].save(
        OUT / "animated.gif", save_all=True, append_images=frames[1:], duration=100, loop=0
    )
    frames[0].save(
        OUT / "animated.webp",
        save_all=True,
        append_images=frames[1:],
        duration=100,
        loop=0,
        lossless=True,
    )
    Image.new("RGBA", (256, 256), (10, 120, 220, 255)).save(
        OUT / "multi.ico", sizes=[(16, 16), (32, 32), (256, 256)]
    )
    Image.new("RGB", (6000, 4000), (30, 90, 160)).save(OUT / "large.png", optimize=True)
    data = (OUT / "sample.png").read_bytes()
    (OUT / "truncated.png").write_bytes(data[: len(data) // 2])
    (OUT / "text.jpg").write_bytes(b"this is plain text, not a JPEG\n")
    (OUT / "huge-header.png").write_bytes(png_with_header(100000, 100000))


def write_svgs():
    (OUT / "sample.svg").write_text(
        '<svg xmlns="http://www.w3.org/2000/svg" width="64" height="48" viewBox="0 0 64 48">'
        '<rect width="64" height="48" fill="#cc2222"/></svg>\n'
    )
    (OUT / "hostile.svg").write_text(
        '<?xml version="1.0"?>\n'
        '<?xml-stylesheet type="text/css" href="http://127.0.0.1:9/style.css"?>\n'
        '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"'
        ' width="64" height="48">\n'
        '<style>@import url("http://127.0.0.1:9/import.css"); rect { fill: #22aa22; }</style>\n'
        "<script>alert(1)</script>\n"
        '<image href="http://127.0.0.1:9/remote.png" width="8" height="8"/>\n'
        '<image xlink:href="secret.png" width="8" height="8"/>\n'
        '<image href="../secret.png" width="8" height="8"/>\n'
        '<rect width="64" height="48"/>\n'
        "</svg>\n"
    )
    (OUT / "malformed.svg").write_text('<svg xmlns="http://www.w3.org/2000/svg"><rect width="4"\n')


# --- minimal fonts ---------------------------------------------------------


def pad4(b):
    return b + b"\0" * (-len(b) % 4)


def name_table(family, style):
    recs = [(1, family), (2, style), (4, f"{family} {style}"), (6, "MadeSample-Regular")]
    strings = b""
    entries = b""
    for nid, text in recs:
        data = text.encode("utf-16-be")
        entries += struct.pack(">HHHHHH", 3, 1, 0x409, nid, len(data), len(strings))
        strings += data
    return struct.pack(">HHH", 0, len(recs), 6 + 12 * len(recs)) + entries + strings


def cmap_table(chars):
    # Format 4, one segment per character plus the terminator; glyph ids start at 1.
    segs = [(ord(c), ord(c), i + 1) for i, c in enumerate(chars)] + [(0xFFFF, 0xFFFF, 0)]
    n = len(segs)
    end = b"".join(struct.pack(">H", e) for _, e, _ in segs)
    start = b"".join(struct.pack(">H", s) for s, _, _ in segs)
    delta = b"".join(
        struct.pack(">H", ((g - s) if s != 0xFFFF else 1) & 0xFFFF) for s, _, g in segs
    )
    ranges = b"\0\0" * n
    length = 16 + 8 * n
    sub = (
        struct.pack(">HHHHHHH", 4, length, 0, n * 2, 0, 0, 0)
        + end
        + b"\0\0"
        + start
        + delta
        + ranges
    )
    return struct.pack(">HH", 0, 1) + struct.pack(">HHI", 3, 1, 12) + sub


def head_table(loca_fmt):
    return struct.pack(
        ">IIIIHHqqhhhhHHhhh",
        0x00010000, 0x00010000, 0, 0x5F0F3CF5, 0, 1000, 0, 0,
        0, 0, 1000, 1000, 0, 8, 2, loca_fmt, 0,
    )  # fmt: skip


def hhea_table(n):
    return struct.pack(
        ">IhhhHhhhhhhhhhhhH",
        0x00010000, 800, -200, 0, 1000, 0, 0, 1000, 1, 0, 0, 0, 0, 0, 0, 0, n,
    )  # fmt: skip


def post_table():
    return struct.pack(">IIhhIIIII", 0x00030000, 0, -100, 50, 0, 0, 0, 0, 0)


def square_glyph(x0, y0, x1, y1):
    pts = [(x0, y0), (x0, y1), (x1, y1), (x1, y0)]
    body = struct.pack(">hhhhh", 1, x0, y0, x1, y1) + struct.pack(">H", 3) + struct.pack(">H", 0)
    body += bytes([1] * 4)  # on-curve points with explicit 16-bit deltas
    prev = (0, 0)
    xs = b""
    ys = b""
    for x, y in pts:
        xs += struct.pack(">h", x - prev[0])
        ys += struct.pack(">h", y - prev[1])
        prev = (x, y)
    return pad4(body + xs + ys)


def sfnt(version, tables):
    tags = sorted(tables)
    n = len(tags)
    sr = 1
    es = 0
    while sr * 2 <= n:
        sr *= 2
        es += 1
    out = struct.pack(">IHHHH", version, n, sr * 16, es, n * 16 - sr * 16)
    offset = 12 + 16 * n
    directory = b""
    body = b""
    for tag in tags:
        data = tables[tag]
        padded = pad4(data)
        csum = sum(struct.unpack(">%dI" % (len(padded) // 4), padded)) & 0xFFFFFFFF
        directory += tag.encode() + struct.pack(">III", csum, offset + len(body), len(data))
        body += padded
    return out + directory + body


def make_ttf(family="Made Sample", style="Regular"):
    chars = "AaBb"
    glyphs = [b""] + [square_glyph(100, 0, 500, 700) for _ in chars]
    loca = b""
    glyf = b""
    for g in glyphs:
        loca += struct.pack(">I", len(glyf))
        glyf += g
    loca += struct.pack(">I", len(glyf))
    n = len(glyphs)
    maxp = struct.pack(">IHHHHHHHHHHHHHH", 0x00010000, n, 4, 1, 4, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0)
    hmtx = b"".join(struct.pack(">Hh", 600, 0) for _ in glyphs)
    return sfnt(
        0x00010000,
        {
            "head": head_table(1),
            "hhea": hhea_table(n),
            "maxp": maxp,
            "hmtx": hmtx,
            "cmap": cmap_table(chars),
            "name": name_table(family, style),
            "post": post_table(),
            "glyf": glyf,
            "loca": loca,
        },
    )


def cff_int(v):
    return b"\x1d" + struct.pack(">i", v)


def cff_index(items):
    if not items:
        return b"\0\0"
    offs = [1]
    for it in items:
        offs.append(offs[-1] + len(it))
    return (
        struct.pack(">HB", len(items), 2)
        + b"".join(struct.pack(">H", o) for o in offs)
        + b"".join(items)
    )


def make_otf(family="Made Sample", style="Regular"):
    def num(v):
        if -107 <= v <= 107:
            return bytes([v + 139])
        return b"\x1c" + struct.pack(">h", v)

    # Type 2 charstring: a 400x700 box (rmoveto, rlineto x3, endchar).
    box = (
        num(100) + num(0) + b"\x15"
        + num(0) + num(700) + b"\x05"
        + num(400) + num(0) + b"\x05"
        + num(0) + num(-700) + b"\x05"
        + b"\x0e"
    )  # fmt: skip
    charstrings = cff_index([b"\x0e", box, box, box, box])
    header = b"\x01\x00\x04\x01"
    name_idx = cff_index([b"MadeSample"])
    strings = cff_index([])
    gsubrs = cff_index([])
    top_len = 5 + 1 + 5 + 5 + 1
    top_idx_len = 2 + 1 + 2 + top_len
    cs_off = len(header) + len(name_idx) + top_idx_len + len(strings) + len(gsubrs)
    priv_off = cs_off + len(charstrings)
    top = cff_int(cs_off) + b"\x11" + cff_int(0) + cff_int(priv_off) + b"\x12"
    assert len(top) == top_len
    top_idx = struct.pack(">HB", 1, 1) + bytes([1, 1 + len(top)]) + top
    assert len(top_idx) == top_idx_len
    cff = header + name_idx + top_idx + strings + gsubrs + charstrings
    n = 5
    maxp = struct.pack(">IH", 0x00005000, n)
    hmtx = b"".join(struct.pack(">Hh", 600, 0) for _ in range(n))
    return sfnt(
        0x4F54544F,
        {
            "head": head_table(0),
            "hhea": hhea_table(n),
            "maxp": maxp,
            "hmtx": hmtx,
            "cmap": cmap_table("AaBb"),
            "name": name_table(family, style),
            "post": post_table(),
            "CFF ": cff,
        },
    )


def make_woff(ttf):
    n = struct.unpack(">H", ttf[4:6])[0]
    entries = []
    for i in range(n):
        tag, csum, off, length = struct.unpack(">4sIII", ttf[12 + 16 * i : 28 + 16 * i])
        data = ttf[off : off + length]
        comp = zlib.compress(data, 9)
        if len(comp) >= length:
            comp = data
        entries.append((tag, csum, data, comp))
    offset = 44 + 20 * n
    directory = b""
    body = b""
    for tag, csum, data, comp in entries:
        directory += struct.pack(">4sIIII", tag, offset + len(body), len(comp), len(data), csum)
        body += pad4(comp)
    total = offset + len(body)
    flavor = struct.unpack(">I", ttf[:4])[0]
    header = struct.pack(
        ">4sIIHHIHHIIIII", b"wOFF", flavor, total, n, 0, len(ttf), 1, 0, 0, 0, 0, 0, 0
    )
    return header + directory + body


def write_fonts():
    ttf = make_ttf()
    (OUT / "sample.ttf").write_bytes(ttf)
    (OUT / "sample.otf").write_bytes(make_otf())
    (OUT / "sample.woff").write_bytes(make_woff(ttf))
    (OUT / "corrupt.ttf").write_bytes(ttf[:12] + b"\xff" * 64)
    (OUT / "nameless.ttf").write_bytes(make_ttf("\u202e\x07", "\u200f"))
    (OUT / "bidi-name.ttf").write_bytes(
        make_ttf("Evil‮Font\x07\x1b[31m⁦Name", "Re\x00g‏ular")
    )


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    write_images()
    write_svgs()
    write_fonts()
