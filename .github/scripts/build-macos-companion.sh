#!/usr/bin/env bash
# Native macOS companion. Deployment target 12.0 is mandatory; the runner OS
# is newer and must not become the binary's minimum.
set -euo pipefail

target="${TARGET:?TARGET required}"
case "$target" in
  aarch64-apple-darwin) ;;
  *)
    echo "build-macos-companion.sh refuses $target" >&2
    exit 1
    ;;
esac

if [ "${MACOSX_DEPLOYMENT_TARGET:-}" != "12.0" ]; then
  echo "MACOSX_DEPLOYMENT_TARGET must be 12.0" >&2
  exit 1
fi
export MACOSX_DEPLOYMENT_TARGET=12.0
export CFLAGS="${CFLAGS:+$CFLAGS }-mmacosx-version-min=12.0"
export LDFLAGS="${LDFLAGS:+$LDFLAGS }-mmacosx-version-min=12.0"

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

cargo test -p made-remote --locked --no-fail-fast --target "$target"
cargo test -p made-platform --test headless --locked --no-fail-fast --no-default-features --target "$target"
cargo test -p made-grok-hook --locked --no-fail-fast --target "$target"
cargo test -p made-claude-hook --locked --no-fail-fast --target "$target"
cargo test -p made-antigravity-hook --locked --no-fail-fast --target "$target"
cargo test -p made-codex-hook --locked --no-fail-fast --target "$target"
cargo build -p made-remote --locked --release --target "$target"
# The native session-status hook ships beside the companion in the staged
# grok-made package and is built for the same deployment target.
cargo build -p made-grok-hook --locked --release --target "$target"
# The native session-event hook ships in the staged claude-code-made package
# and is built for the same deployment target.
cargo build -p made-claude-hook --locked --release --target "$target"
cargo build -p made-antigravity-hook --locked --release --target "$target"
cargo build -p made-codex-hook --locked --release --target "$target"
# The helper of the browser skill, in every staged plugin package.
cargo build -p made-platform --bin made-browser --no-default-features --locked --release --target "$target"

tree="$(cargo tree -p made-remote --locked --target "$target" -e features)"
if printf '%s\n' "$tree" | grep -F 'feature "desktop"'; then
  echo "made-platform desktop feature leaked into the companion" >&2
  exit 1
fi
if printf '%s\n' "$tree" | grep -F 'feature "media-decode"'; then
  echo "made-explorer media-decode feature leaked into the companion" >&2
  exit 1
fi
if printf '%s\n' "$tree" | grep -F 'feature "markup"'; then
  echo "made-explorer markup feature leaked into the companion" >&2
  exit 1
fi
packages="$(cargo tree -p made-remote --locked --target "$target" --prefix none --format '{p}')"
if printf '%s\n' "$packages" | grep -E '^(arboard|image|raw-window-handle|objc2|objc2-app-kit|window-vibrancy|wayland-client|wayland-sys|x11rb|x11-dl|winit|gtk|ttf-parser|wuff|resvg|usvg|tiny-skia) '; then
  echo "GUI crate leaked into the companion graph" >&2
  exit 1
fi
# The Markdown parser, the HTML tokenizer and the crates only they use.
if printf '%s\n' "$packages" | grep -E '^(comrak|html5gum|fontdb|rustybuzz|core_maths|caseless|entities|finl_unicode|memchr-n|typed-arena|unicode-normalization|tinyvec|fearless_simd|fearless_simd_macros|phf|phf_codegen|phf_generator|phf_shared) '; then
  echo "markup parser crate leaked into the companion graph" >&2
  exit 1
fi

bin="target/${target}/release/made-remote"
hook_bin="target/${target}/release/made-grok-status"
claude_hook_bin="target/${target}/release/made-claude-status"
agy_hook_bin="target/${target}/release/made-antigravity-status"
codex_hook_bin="target/${target}/release/made-codex-status"
browser_bin="target/${target}/release/made-browser"
test -s "$bin"
test -s "$hook_bin"
test -s "$claude_hook_bin"
test -s "$agy_hook_bin"
test -s "$codex_hook_bin"
test -s "$browser_bin"
chmod 755 "$bin" "$hook_bin" "$claude_hook_bin" "$agy_hook_bin" "$codex_hook_bin" "$browser_bin"

# Every executable must record deployment target 12.0 and link no GUI framework.
for artifact in "$bin" "$hook_bin" "$claude_hook_bin" "$agy_hook_bin" "$codex_hook_bin" "$browser_bin"; do
  minos="$(otool -l "$artifact" | awk '/minos / { print $2 }')"
  if [ -z "$minos" ]; then
    echo "LC_BUILD_VERSION minos missing in $artifact; deployment target was not recorded" >&2
    exit 1
  fi
  while IFS= read -r version; do
    if [ "$version" != "12.0" ]; then
      echo "macOS minos of $artifact is $version, want 12.0" >&2
      exit 1
    fi
  done <<< "$minos"

  if otool -L "$artifact" | grep -E 'AppKit|Cocoa\.framework|Metal|OpenGL|libEGL|libGL|Vulkan|QuartzCore'; then
    echo "$artifact links a GUI framework" >&2
    exit 1
  fi
done

runtime_out="$(mktemp)"
runtime_err="$(mktemp)"
set +e
env -u DISPLAY -u WAYLAND_DISPLAY \
  "$bin" >"$runtime_out" 2>"$runtime_err"
status=$?
set -e
if [ "$status" -ne 1 ]; then
  echo "headless runtime smoke expected exit 1, got $status" >&2
  cat "$runtime_err" >&2 || true
  exit 1
fi
if [ -s "$runtime_out" ]; then
  echo "companion wrote protocol bytes without a frame" >&2
  exit 1
fi
if ! grep -q 'made-remote: operation failed' "$runtime_err"; then
  echo "companion did not report the headless failure" >&2
  cat "$runtime_err" >&2 || true
  exit 1
fi

# Askpass is a desktop helper, built only after the companion checks pass.
bash "$root/.github/scripts/stage-askpass.sh"

LINKAGE_KIND=macos \
LINKAGE_DEPLOYMENT_TARGET=12.0 \
LINKAGE_MINOS=12.0 \
  bash "$root/.github/scripts/stage-companion.sh" \
    "$target" "$bin" "$hook_bin" "$claude_hook_bin" "$agy_hook_bin" "$codex_hook_bin" "$browser_bin" "$root/dist/ssh-companion-${target}"

echo "staged macOS 12.0 companion for $target"
