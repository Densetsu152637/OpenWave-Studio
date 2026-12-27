#!/usr/bin/env bash
# Build the AUv2 components of the exported plugins (macOS) from their .clap bundles:
#   bundle-au.sh <folder of .clap bundles> <stage folder> <version>
#     writes one self-contained <name>.component per plugin, and licenses/, into the stage folder.
#   bundle-au.sh ids
#     prints "<type> <subtype> <manufacturer>|<name>" for every component in the CMake list.
set -euo pipefail

source_dir="$(cd "$(dirname "$0")/../../plugins/au-wrapper" && pwd)"

ids() {
  local manufacturer
  manufacturer="$(sed -n 's/^set(OW_AU_MANUFACTURER \([A-Za-z0-9]*\))\r*$/\1/p' "$source_dir/CMakeLists.txt")"
  if [ "${#manufacturer}" -ne 4 ]; then
    echo "::error::OW_AU_MANUFACTURER is not four characters." >&2
    return 1
  fi
  sed -n "s/^ow_au([a-z]* \"\([^\"]*\)\" \(au[a-z][a-z]\) \([a-z]\{4\}\))\r*$/\2 \3 $manufacturer|\1/p" "$source_dir/CMakeLists.txt"
}

if [ "${1:-}" = ids ]; then
  ids
  exit
fi
bundled="$1" stage="$2" version="$3"
build="${CARGO_TARGET_DIR:-target}/au-wrapper"

rm -rf "$build"
mkdir -p "$build"
cmake -S "$source_dir" -B "$build" -DCMAKE_BUILD_TYPE=Release -DOW_VERSION="$version" 2>&1 |
  tee "$build/configure.log"
# Only the three pinned dependencies may be fetched; clap-wrapper says "CPM" when it downloads.
fetched="$(cd "$build/_deps" && ls -d ./*-src | sed 's|^\./||' | LC_ALL=C sort | tr '\n' ' ')"
echo "Fetched dependencies: $fetched"
if [ "$fetched" != "audiounitsdk-src clap-src clap-wrapper-src " ] || grep -E 'CPM|Downloading' "$build/configure.log"; then
  echo "::error::The AU build fetched something beyond its three pinned dependencies."
  exit 1
fi

# The list in CMakeLists.txt must name exactly the plugins that the .clap bundles hold.
cmake --build "$build" --config Release --target ow-clap-list
listed="$(ids)"
plugins="$("$build/ow-clap-list" "$bundled"/*.clap)"
listed_count="$(grep -c . <<< "$listed" || true)"
plugin_count="$(grep -c . <<< "$plugins" || true)"
echo "Component IDs listed in plugins/au-wrapper/CMakeLists.txt ($listed_count):"
echo "$listed"
echo "Plugins in the .clap bundles ($plugin_count):"
echo "$plugins"
if [ "$listed_count" -ne "$plugin_count" ]; then
  echo "::error::$listed_count component IDs are listed for $plugin_count plugins."
  exit 1
fi
if [ -n "$(cut -d'|' -f1 <<< "$listed" | sort | uniq -d)" ]; then
  echo "::error::A component ID is listed twice."
  exit 1
fi
while IFS='|' read -r name _ feature; do
  type=aufx
  if [ "$feature" = instrument ]; then type=aumu; fi
  if ! awk -F'|' -v name="$name" -v type="$type" \
    '$2 == name && index($1, type " ") == 1 { found = 1 } END { exit !found }' <<< "$listed"; then
    echo "::error::No $type component is listed for $name."
    exit 1
  fi
done <<< "$plugins"

cmake --build "$build" --config Release --parallel "$(getconf _NPROCESSORS_ONLN)"

while IFS='|' read -r id name; do
  read -r type subtype _ <<< "$id"
  component="$stage/$name.component"
  ditto "$build/components/$name.component" "$component"
  for value in "$type" "$subtype"; do
    if ! grep -qF "<string>$value</string>" "$component/Contents/Info.plist"; then
      echo "::error::$name.component does not declare $id."
      exit 1
    fi
  done
  # The wrapper looks for <name>.clap in its own PlugIns folder first, so nothing else is installed.
  mkdir -p "$component/Contents/PlugIns"
  ditto "$bundled/$name.clap" "$component/Contents/PlugIns/$name.clap"
  # Inner first: the outer signature seals the inner one. Ad hoc, like the other bundles.
  codesign --force --sign - "$component/Contents/PlugIns/$name.clap"
  codesign --force --sign - "$component"
done <<< "$listed"

mkdir -p "$stage/licenses"
cp "$build/_deps/clap-wrapper-src/LICENSE" "$stage/licenses/clap-wrapper-LICENSE.txt"
cp "$build/_deps/audiounitsdk-src/LICENSE.txt" "$stage/licenses/AudioUnitSDK-LICENSE.txt"
cp "$build/_deps/clap-src/LICENSE" "$stage/licenses/CLAP-LICENSE.txt"
