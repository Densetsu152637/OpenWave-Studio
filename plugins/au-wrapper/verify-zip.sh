#!/usr/bin/env bash
# Check the Audio Units of a macOS OpenWave-Plugins zip and validate them with auval:
#   verify-zip.sh <zip>
# It installs the components into ~/Library/Audio/Plug-Ins/Components, so it is meant for CI.
set -euo pipefail

zip="$1"
here="$(cd "$(dirname "$0")" && pwd)"
ids="$(bash "$here/../../scripts/ci/bundle-au.sh" ids)"

listing="$(unzip -l "$zip")"
echo "$listing"
for notice in clap-wrapper-LICENSE.txt AudioUnitSDK-LICENSE.txt; do
  if ! grep -qF " licenses/$notice" <<< "$listing"; then
    echo "::error::$zip has no licenses/$notice."
    exit 1
  fi
done

unpacked="$(mktemp -d)"
unzip -q "$zip" -d "$unpacked"
count=0
for clap in "$unpacked"/*.clap; do
  name="$(basename "$clap" .clap)"
  component="$unpacked/$name.component"
  count=$((count + 1))
  if [ ! -d "$component" ]; then
    echo "::error::$zip has no $name.component."
    exit 1
  fi
  codesign --verify --deep --strict "$component"
  for binary in "$component/Contents/MacOS/$name" "$component/Contents/PlugIns/$name.clap/Contents/MacOS/$name"; do
    archs=" $(lipo -archs "$binary") "
    echo "$name: $binary:$archs"
    for arch in x86_64 arm64; do
      if [[ "$archs" != *" $arch "* ]]; then
        echo "::error::$binary lacks $arch."
        exit 1
      fi
    done
  done
done
if [ "$count" -ne "$(grep -c . <<< "$ids")" ]; then
  echo "::error::$zip holds $count .clap bundles, not one per listed component."
  exit 1
fi

# The components must work with the plugin they carry: no .clap may be installed.
for folder in "$HOME/Library/Audio/Plug-Ins/CLAP" /Library/Audio/Plug-Ins/CLAP; do
  if [ -d "$folder" ] && [ -n "$(find "$folder" -name 'OpenWave*')" ]; then
    echo "::error::An OpenWave .clap is installed in $folder."
    exit 1
  fi
done
echo "No OpenWave .clap is installed."

installed="$HOME/Library/Audio/Plug-Ins/Components"
mkdir -p "$installed"
while IFS='|' read -r _ name; do
  ditto "$unpacked/$name.component" "$installed/$name.component"
done <<< "$ids"
# The registrar caches the component list; it restarts on the next query.
killall -9 AudioComponentRegistrar 2> /dev/null || true

all="$(auval -a)"
echo "$all"
failed=()
while IFS='|' read -r id name; do
  read -r type subtype manufacturer <<< "$id"
  echo "::group::auval -v $id ($name)"
  grep -qF "$id" <<< "$all" || failed+=("$id missing from auval -a")
  # </dev/null: auval must not read the list this loop reads.
  auval -v "$type" "$subtype" "$manufacturer" < /dev/null || failed+=("$id auval -v")
  echo "::endgroup::"
  echo "validated $id $name"
done <<< "$ids"
if [ "${#failed[@]}" -gt 0 ]; then
  printf '::error::failed: %s\n' "${failed[@]}"
  exit 1
fi
