#!/usr/bin/env bash
# Stamp a release checkout with the version of the tag being released (REL-01,
# REL-02).
#
# Usage: stamp-release-version.sh [vX.Y.Z]    (default: $GITHUB_REF_NAME)
#
# Committed sources carry the development placeholder 0.0.0-dev. Every release
# job that compiles, packs or smoke-tests binaries runs this right after
# checking out the tag, before any `cargo build --locked`, so the tag alone
# decides what the artifacts are called. The rewrite stays in the runner's
# checkout: nothing is committed or pushed. After stamping, every version site
# must equal the tag.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
tag="${1:-${GITHUB_REF_NAME:-}}"
case "$tag" in
  v?*) ;;
  *) echo "stamp-release-version: need a v<version> tag, got '${tag}'" >&2; exit 2 ;;
esac
py=python3
command -v python3 >/dev/null 2>&1 || py=python

bash "$root/scripts/bump-version.sh" "${tag#v}"
"$py" "$root/.github/scripts/check-versions.py" --root "$root" --tag "$tag"
