#!/usr/bin/env bash
# Build the CLAP and VST3 bundles of every exported plugin (on macOS also AUv2 components, with
# bundle-au.sh) and zip them with the LICENSE as
# release-dist/OpenWave-Plugins-<version>-<platform-id>.zip: bundle-plugins.sh <platform-id> <version>
set -euo pipefail

id="$1" version="$2"
case "$id" in
  linux-x64) targets=(x86_64-unknown-linux-gnu) ;;
  linux-arm64) targets=(aarch64-unknown-linux-gnu) ;;
  windows-x64) targets=(x86_64-pc-windows-msvc) ;;
  windows-arm64) targets=(aarch64-pc-windows-msvc) ;;
  macos-universal) targets=(aarch64-apple-darwin x86_64-apple-darwin) ;;
  *) echo "::error::unknown platform id $id"; exit 1 ;;
esac

args=()
for target in "${targets[@]}"; do args+=(--target "$target"); done
cargo xtask bundle-plugins "${args[@]}"

bundled="${CARGO_TARGET_DIR:-target}/bundled"
# Not `mapfile`: macOS ships bash 3.2.
names=()
while IFS= read -r name; do names+=("$name"); done < <(cargo xtask plugin-names | tr -d '\r')
if [ "${#names[@]}" -eq 0 ]; then
  echo "::error::No exported plugins."
  exit 1
fi

stage="$(mktemp -d)"
for name in ${names[@]+"${names[@]}"}; do
  for format in clap vst3; do
    cp -R "$bundled/$name.$format" "$stage/"
  done
done
cp LICENSE "$stage/LICENSE"
# macOS also gets an Audio Unit of every plugin, with the notices of what it is built with.
if [ "$id" = macos-universal ]; then
  bash scripts/ci/bundle-au.sh "$bundled" "$stage" "$version"
fi

mkdir -p release-dist
zip="release-dist/OpenWave-Plugins-${version}-${id}.zip"
rm -f "$zip"
if [ "$id" = macos-universal ]; then
  # ditto keeps the bundles' signatures and file modes.
  ditto -c -k --norsrc "$stage" "$zip"
else
  python="$(command -v python3 || command -v python)"
  "$python" -I -c '
import os, sys, zipfile
root, out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    for folder, _, files in os.walk(root):
        for name in files:
            path = os.path.join(folder, name)
            z.write(path, os.path.relpath(path, root))
' "$stage" "$zip"
fi
rm -rf "$stage"
ls -l "$zip"
