#!/usr/bin/env bash
# Puts FILES on the GitHub release $TAG, making it if no other build has yet (each build of a push to
# main publishes its own files when it is done: .github/workflows/rust.yml, desktop.yml). A new
# release is not the latest until scripts/ci/publish-latest-json.sh has put a latest.json on it, so
# installed apps always find one.
#
#   GH_TOKEN=… TAG=v1.2.3 scripts/ci/publish.sh FILE…
set -euo pipefail

if [ "$GITHUB_REF" != refs/heads/main ]; then
  echo "::error::$GITHUB_REF publishes nothing"; exit 1
fi
export GH_REPO="$GITHUB_REPOSITORY"

files=()
for f in "$@"; do
  test -f "$f"
  # (Android installs no unsigned APK, and the app's update check takes a release's first .apk)
  if [[ "$f" == *_unsigned.apk ]]; then echo "::warning::$f is not published"; else files+=("$f"); fi
done
[ ${#files[@]} -gt 0 ] || exit 0

# (without files, so it is made in one step: of two builds making it at once, one finds it made)
gh release view "$TAG" >/dev/null 2>&1 ||
  gh release create "$TAG" --target "$GITHUB_SHA" --latest=false --title "RustRadar $TAG" \
    --notes "Installed copies update to this version automatically the next time they open." ||
  gh release view "$TAG" >/dev/null
gh release upload "$TAG" "${files[@]}" --clobber
