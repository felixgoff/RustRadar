#!/usr/bin/env bash
# A platform's desktop packages, checked and signed for the updater (.github/workflows/desktop.yml,
# job `sign`). DIR holds what its `package` job made; it must hold exactly the packages below, by
# their names (doc 07 §9.1, §13), and each one the updater installs gets its .sig from
# `cargo xtask sign` (with TAURI_SIGNING_PRIVATE_KEY and TAURI_SIGNING_PRIVATE_KEY_PASSWORD): the
# NSIS installer, the .app.tar.gz and the AppImage. The dmg gets none, as today.
#
# The .app.tar.gz is signed under the name tauri-bundler gave it, RustRadar.app.tar.gz, which
# v0.3.16's .sig files name in their trusted comment, and
# its .sig is put beside it under its asset name.
#
#   XTASK=target/debug/xtask scripts/ci/sign-updater-artifacts.sh DIR VERSION PLATFORM
#
# Prints names and sizes only, never the key.
set -euo pipefail

dir="${1:?usage: sign-updater-artifacts.sh DIR VERSION}"
version="${2:?usage: sign-updater-artifacts.sh DIR VERSION PLATFORM}"
platform="${3:?usage: sign-updater-artifacts.sh DIR VERSION PLATFORM}"
xtask="${XTASK:-target/debug/xtask}"

unsigned=()
case "$platform" in
  windows-x86_64) signed=("RustRadar_${version}_x64-setup.exe") ;;
  macos-aarch64)
    signed=("RustRadar_${version}_aarch64.app.tar.gz")
    unsigned=("RustRadar_${version}_aarch64.dmg")
    ;;
  linux-x86_64) signed=("RustRadar_${version}_amd64.AppImage") ;;
  *) echo "unknown platform $platform"; exit 1 ;;
esac

status=0
for name in "${signed[@]}" "${unsigned[@]}"; do
  if [ ! -f "$dir/$name" ]; then
    echo "::error title=Release packages::$name is missing"
    status=1
  fi
done
# and nothing else: whatever is in DIR goes out with the release
for path in "$dir"/*; do
  name="$(basename "$path")"
  case " ${signed[*]} ${unsigned[*]} " in
    *" $name "*) ;;
    *)
      echo "::error title=Release packages::$name is not one of the release's packages"
      status=1
      ;;
  esac
done
ls -l "$dir"
[ "$status" = 0 ] || exit 1

# one `xtask sign` for all of them: the key is decrypted once (scrypt, about a minute and a half in
# xtask's debug build)
work="$(mktemp -d)"
files=()
for name in "${signed[@]}"; do
  case "$name" in
    *.app.tar.gz)
      mkdir "$work/$name"
      ln "$dir/$name" "$work/$name/RustRadar.app.tar.gz" 2>/dev/null || cp "$dir/$name" "$work/$name/RustRadar.app.tar.gz"
      files+=("$work/$name/RustRadar.app.tar.gz")
      ;;
    *) files+=("$dir/$name") ;;
  esac
done
"$xtask" sign "${files[@]}"
for name in "${signed[@]}"; do
  case "$name" in
    *.app.tar.gz) mv "$work/$name/RustRadar.app.tar.gz.sig" "$dir/$name.sig" ;;
  esac
done
rm -rf "$work"
ls -l "$dir"
