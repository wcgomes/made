# Marks of model makers and providers

Shown in the chat's list of models and beside the model in use.

## Provenance

| Field | Value |
|---|---|
| Upstream project | [OpenCode](https://github.com/anomalyco/opencode) |
| Pinned version | tag `v2.6.7` at `e78283a2217c8c7501c5b45a4687ab1781f8e8c2` |
| Upstream folder | `packages/ui/src/assets/icons/provider/` |
| License | MIT, see [`LICENSE`](LICENSE) |

## Contents

- `icons/`: 16 SVG files of that folder, unmodified. They draw in `currentColor`; `src/chat_view/models.rs` gives them a color when it embeds them, and paints a neutral mark for everyone else.
- `LICENSE`: the upstream MIT license text.

Anthropic has the mark in [`../claude-code.svg`](../claude-code.svg), which names its own source.

The license covers the drawings. The marks are trademarks of their owners and are used only to identify who makes or sells a model. Nothing is downloaded at build or run time.
