# Document fonts

Made embeds these files with `include_bytes!` in `src/render.rs`, so nothing is read from disk at run time. They are the upstream faces, unmodified: none is subset, renamed or converted.

## Provenance

| Field | Inter | DejaVu Sans |
|---|---|---|
| Upstream project | [Inter](https://github.com/rsms/inter) by Rasmus Andersson and the Inter Project Authors | [DejaVu Fonts](https://github.com/dejavu-fonts/dejavu-fonts) |
| Pinned version | `4.1` (tag `v4.1`) | `2.37` (tag `version_2_37`) |
| Release asset | https://github.com/rsms/inter/releases/download/v4.1/Inter-4.1.zip | https://github.com/dejavu-fonts/dejavu-fonts/releases/download/version_2_37/dejavu-fonts-ttf-2.37.zip |
| Asset size | 33707794 bytes | 5522795 bytes |
| Asset sha256 | `9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e`, observed when the files were added: upstream publishes no digest for this release, so it is recorded here, not checked against anything upstream | `7576310b219e04159d35ff61dd4a4ec4cdba4f35c00e002a136f00e96a908b0a` (the same release asset as `assets/terminal-font/`) |
| Source faces | `extras/ttf/Inter-Regular.ttf`, `Inter-Bold.ttf`, `Inter-Italic.ttf`, `Inter-BoldItalic.ttf` (the static TTFs) | `dejavu-fonts-ttf-2.37/ttf/DejaVuSans.ttf`, `DejaVuSans-Bold.ttf` |
| License | SIL Open Font License 1.1, see [`LICENSE-Inter`](LICENSE-Inter), the archive's `LICENSE.txt` unchanged | Bitstream Vera Fonts license with DejaVu changes in the public domain, see [`LICENSE-DejaVu`](LICENSE-DejaVu), the archive's `LICENSE` unchanged |

## Files and use

| File | sha256 | Used for |
|---|---|---|
| `Inter-Regular.ttf` | `40d692fce188e4471e2b3cba937be967878f631ad3ebbbdcd587687c7ebe0c82` | Body text of rendered Markdown and HTML: egui family `document` |
| `Inter-Bold.ttf` | `288316099b1e0a47a4716d159098005eef7c0066921f34e3200393dbdb01947f` | Strong text and headings: family `document-bold` |
| `Inter-Italic.ttf` | `bbc051dd204b5019a1aa0bc0ae2aa8a05ab13e7a3f979fa357631dc7feb6833a` | Emphasis: family `document-italic` |
| `Inter-BoldItalic.ttf` | `948405a16cdc62701da5f4005ed068ca5f4d27061d98f7974ccfc37831d9581d` | Strong emphasis: family `document-bold-italic` |
| `DejaVuSans.ttf` | `7da195a74c55bef988d0d48f9508bd5d849425c1770dba5d7bfc6ce9ed848954` | Text inside SVG images |
| `DejaVuSans-Bold.ttf` | `e6476c1b80502924294eed40894c5b18e06c181444ca953e5334262df9c27724` | Bold text inside SVG images |
| `LICENSE-Inter` | `262481e844521b326f5ecd053e59b98c8b2da78c8ee1bdbb6e8174305e54935a` | License text |
| `LICENSE-DejaVu` | `7a083b136e64d064794c3419751e5c7dd10d2f64c108fe5ba161eae5e5958a93` | License text |

The Inter families are used only by the rendered Markdown and HTML view. Every other part of the interface keeps its fonts. Each family ends with egui's proportional chain, so characters Inter lacks still draw.

The DejaVu pair is the only font database of SVG text (`usvg` is built without `system-fonts` and `memmap-fonts`): an SVG can use no operating-system, workspace or network font.

## Update procedure

Download the pinned release asset, check its size, and for DejaVu its sha256 above. For Inter, compare against the sha256 recorded here (upstream publishes none), then record the new one. List the archive, extract only the files named above, run nothing from it, and update the table, the sha256 values, `src/render.rs` and `tests/document_font_assets.rs` together. Do not subset or rename a face: the unmodified upstream files need no reproducible subsetting script.
