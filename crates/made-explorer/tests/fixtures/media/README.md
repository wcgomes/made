# Media fixtures

Small generated files for `crates/made-explorer/tests/media.rs` and
`crates/made-app/tests/media_view.rs`. None of them is third-party content, so
none carries a license.

- Run `python3 generate.py` (Pillow required) to regenerate everything except
  `sample.woff2`.
- `sample.woff2` is `sample.ttf` converted with ttf2woff2 0.14.1
  (`ttf2woff2::encode(&ttf, BrotliQuality::default())`).
- The fonts (`sample.ttf`, `sample.otf`, `sample.woff`, `bidi-name.ttf`,
  `corrupt.ttf`) are hand-assembled by `generate.py`: four square glyphs mapped
  to `A`, `a`, `B` and `b`, so no font license applies.
- The 20 MiB file of the size-cap tests is generated at test time and is not
  committed.
- `hostile.svg` points only at `127.0.0.1:9` and at files that do not exist; the
  tests assert that nothing is fetched or read.
