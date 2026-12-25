#!/usr/bin/env bash
# Writes the release $TAG's latest.json from the entries of every platform whose package is on it (the
# `updater-*` artifacts of this run, .github/workflows/desktop.yml), then makes the release the latest.
#
# The platforms' jobs may run this at once. Each puts its package up first, and looks again after
# writing: whoever writes last sees every package that was up, so no platform is lost.
set -euo pipefail

export GH_REPO="$GITHUB_REPOSITORY"
signed() { gh release view "$TAG" --json assets -q '.assets[].name | select(endswith(".sig"))' | sort; }

for _ in {1..20}; do
  have="$(signed)"
  work="$(mktemp -d)"
  gh run download "$GITHUB_RUN_ID" --pattern 'updater-*' --dir "$work"
  jq -s --arg have "$have" '
    ($have | split("\n")) as $names
    | (.[0] | del(.platforms)) + {platforms: (map(.platforms) | add
        | with_entries(select((.value.url | split("/") | last) + ".sig" | IN($names[]))))}
  ' "$work"/*/latest.json > "$work/latest.json"
  # (two jobs replacing it at once: one is refused, and tries again)
  if gh release upload "$TAG" "$work/latest.json" --clobber && [ "$(signed)" = "$have" ]; then
    cat "$work/latest.json"
    gh release edit "$TAG" --latest
    exit 0
  fi
  sleep $((RANDOM % 5 + 2))
done
echo "::error::latest.json could not be written"
exit 1
