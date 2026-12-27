# AUv2 (Audio Unit) components of the exported plugins, built with clap-wrapper (macOS only).
# Run through scripts/ci/bundle-au.sh, which also embeds each .clap in its component.
cmake_minimum_required(VERSION 3.24)

# Set before project(). 10.15 is the first release with std::filesystem; below it clap-wrapper
# downloads a substitute library.
set(CMAKE_OSX_DEPLOYMENT_TARGET 10.15 CACHE STRING "Minimum macOS version")
set(CMAKE_OSX_ARCHITECTURES "x86_64;arm64" CACHE STRING "Universal binaries")

project(openwave-au LANGUAGES C CXX OBJC OBJCXX)

if(NOT APPLE)
    message(FATAL_ERROR "Audio Units are built on macOS only.")
endif()

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(CMAKE_CXX_VISIBILITY_PRESET hidden)
set(CMAKE_OBJC_VISIBILITY_PRESET hidden)
set(CMAKE_OBJCXX_VISIBILITY_PRESET hidden)
set(CMAKE_VISIBILITY_INLINES_HIDDEN ON)

# clap-wrapper makes its warnings errors, and the pinned fmt it bundles uses what newer SDKs
# deprecate. Deprecations stay warnings; this comes before the targets it applies to.
add_compile_options(-Wno-error=deprecated -Wno-error=deprecated-declarations
    -Wno-error=deprecated-literal-operator)

# The three dependencies, each pinned to a commit. SOURCE_SUBDIR names a folder that does not
# exist, so CMake only fetches the CLAP SDK and AudioUnitSDK; clap-wrapper adds them itself.
include(FetchContent)
set(FETCHCONTENT_QUIET OFF)
FetchContent_Declare(clap
    GIT_REPOSITORY https://github.com/free-audio/clap.git
    GIT_TAG 29ffcc273be7c7c651f6c9953b99e69700e2387a # 1.2.7, MIT
    SOURCE_SUBDIR fetch-only)
FetchContent_Declare(AudioUnitSDK
    GIT_REPOSITORY https://github.com/apple/AudioUnitSDK.git
    GIT_TAG 53a9a2008aae7fb1b0a9f093dd523b9b12f6c0d9 # AudioUnitSDK-1.1.0, Apache-2.0
    SOURCE_SUBDIR fetch-only)
FetchContent_Declare(clap-wrapper
    GIT_REPOSITORY https://github.com/free-audio/clap-wrapper.git
    GIT_TAG eb8b1901defd9588fa4a5e66edb0d4c302760ff2) # v0.9.1, MIT
FetchContent_MakeAvailable(clap AudioUnitSDK)

set(CLAP_SDK_ROOT "${clap_SOURCE_DIR}" CACHE PATH "CLAP SDK" FORCE)
set(AUDIOUNIT_SDK_ROOT "${audiounitsdk_SOURCE_DIR}" CACHE PATH "AudioUnitSDK" FORCE)
set(CLAP_WRAPPER_DOWNLOAD_DEPENDENCIES OFF CACHE BOOL "No downloads by clap-wrapper" FORCE)
set(CLAP_WRAPPER_DONT_ADD_TARGETS ON CACHE BOOL "Only the targets below" FORCE)
FetchContent_MakeAvailable(clap-wrapper)

# Prints the plugins inside .clap bundles, for the check against the list below.
add_executable(ow-clap-list list-plugins.c)
target_link_libraries(ow-clap-list PRIVATE clap)

set(OW_VERSION "0.0.0" CACHE STRING "Version of the components")
set(OW_AU_MANUFACTURER OpWv)

# One component per exported plugin. Name is the plugin's name in plugins/ow-plugins, which is also
# the name of its .clap. A type and subtype are how hosts find a plugin in a saved project: never
# change them. The scripts read these lines, so keep one call per line.
function(ow_au slug name type subtype)
    set(target ow_au_${slug})
    add_library(${target} MODULE)
    target_add_auv2_wrapper(
        TARGET ${target}
        OUTPUT_NAME "${name}"
        BUNDLE_IDENTIFIER "studio.openwave.${slug}.au"
        BUNDLE_VERSION "${OW_VERSION}"
        INSTRUMENT_TYPE "${type}"
        SUBTYPE_CODE "${subtype}"
        MANUFACTURER_CODE "${OW_AU_MANUFACTURER}"
        MANUFACTURER_NAME "OpenWave Studio")
    set_target_properties(${target} PROPERTIES
        LIBRARY_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/components")
endfunction()

ow_au(synth "OpenWave Synth" aumu synt)
ow_au(fm "OpenWave FM Synth" aumu fmsy)
ow_au(sampler "OpenWave Sampler" aumu smpl)
ow_au(drum "OpenWave Drum Machine" aumu drum)
ow_au(eq "OpenWave EQ" aufx eqlz)
ow_au(compressor "OpenWave Compressor" aufx comp)
ow_au(reverb "OpenWave Reverb" aufx revb)
ow_au(limiter "OpenWave Limiter" aufx limt)
ow_au(delay "OpenWave Delay" aufx dely)
ow_au(utility "OpenWave Utility" aufx util)
ow_au(gate "OpenWave Gate" aufx gate)
ow_au(chorus "OpenWave Chorus" aufx chor)
ow_au(flanger "OpenWave Flanger" aufx flng)
ow_au(phaser "OpenWave Phaser" aufx phas)
ow_au(saturation "OpenWave Saturation" aufx satr)
ow_au(filter "OpenWave Filter" aufx filt)
ow_au(bitcrusher "OpenWave Bitcrusher" aufx crsh)
