#!/usr/bin/env bash
# Decides whether .github/workflows/release.yml should build, and for which tag.
#
# A push to main is released when its version has no published release yet. Once a
# version is out, its files and checksums stay as they are: ship later changes by
# raising the version in Cargo.toml. Tags and manual runs always build.
#
# Needs GITHUB_REF, GITHUB_EVENT_NAME, GITHUB_OUTPUT and GH_TOKEN.
set -euo pipefail

decide() {
  echo "$2"
  echo "should_build=$1" >> "$GITHUB_OUTPUT"
  exit 0
}

if [[ "$GITHUB_REF" == refs/tags/v* ]]; then
  TAG="${GITHUB_REF#refs/tags/}"
else
  VERSION="$(sed -nE 's/^version = "([^"]+)".*/\1/p' Cargo.toml | head -n 1)"
  [[ -n "$VERSION" ]] || { echo "No version in Cargo.toml" >&2; exit 1; }
  TAG="v$VERSION"
fi
echo "Release tag: $TAG"
echo "tag=$TAG" >> "$GITHUB_OUTPUT"

if [[ "$GITHUB_REF" == refs/tags/v* || "$GITHUB_EVENT_NAME" == workflow_dispatch ]]; then
  decide true "Tag or manual run: building."
fi

# A draft is a release whose upload did not finish, so it counts as unreleased.
if [[ "$(gh release view "$TAG" --json isDraft --jq .isDraft 2>/dev/null || true)" != false ]]; then
  decide true "$TAG is not released yet: building."
fi

decide false "::notice::$TAG is already published, so nothing was built. Raise the version in Cargo.toml to release this change."
