# OpenWave plugins (CLAP, VST3 and Audio Unit)

The built-in instruments and effects are also available as CLAP and VST3 plugins for other hosts,
and on macOS as Audio Units (AUv2).
Each release carries one `OpenWave-Plugins-<version>-<platform>.zip` per platform (linux-x64,
linux-arm64, windows-x64, windows-arm64, macos-universal) with a `.clap` and a `.vst3` bundle of
every plugin and the LICENSE; the macOS zip also has a `.component` (AUv2) of every plugin. A plugin
renders what the same device renders inside OpenWave Studio.

## Plugins

| Plugin | Kind |
| --- | --- |
| OpenWave Synth | instrument |
| OpenWave FM Synth | instrument |
| OpenWave Sampler | instrument |
| OpenWave Drum Machine | instrument |
| OpenWave EQ | effect |
| OpenWave Compressor | effect, with a sidechain input |
| OpenWave Reverb | effect |
| OpenWave Limiter | effect |
| OpenWave Delay | effect |
| OpenWave Utility | effect |
| OpenWave Gate | effect |
| OpenWave Chorus | effect |
| OpenWave Flanger | effect |
| OpenWave Phaser | effect |
| OpenWave Saturation | effect |
| OpenWave Filter | effect |
| OpenWave Bitcrusher | effect |

The tuner and the spectrum analyzer are not exported: they pass audio through and only feed a
readout that the plugin editor cannot show.

## Install

Unzip and copy the bundles you want into the plugin folder, then let the host rescan.

| OS | CLAP | VST3 |
| --- | --- | --- |
| Windows | `%LOCALAPPDATA%\Programs\Common\CLAP` or `C:\Program Files\Common Files\CLAP` | `%LOCALAPPDATA%\Programs\Common\VST3` or `C:\Program Files\Common Files\VST3` |
| macOS | `~/Library/Audio/Plug-Ins/CLAP` | `~/Library/Audio/Plug-Ins/VST3` |
| Linux | `~/.clap` | `~/.vst3` |

On macOS the bundles are signed ad hoc and are not notarized. A DAW may refuse to load them until
you remove the quarantine attribute that the download added:

```sh
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/CLAP/OpenWave*.clap ~/Library/Audio/Plug-Ins/VST3/OpenWave*.vst3
```

## Audio Units (macOS)

Copy the `.component` bundles into `~/Library/Audio/Plug-Ins/Components` (or
`/Library/Audio/Plug-Ins/Components` for every user). Each one carries its own copy of the plugin,
so it works without the `.clap` being installed. They are signed ad hoc like the other bundles:

```sh
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/Components/OpenWave*.component
```

The components need macOS 10.15 or later. Hosts list them under the manufacturer "OpenWave Studio"
(code `OpWv`); the instruments have type `aumu`, the effects `aufx`:

| Component | Type and subtype |
| --- | --- |
| OpenWave Synth | `aumu synt` |
| OpenWave FM Synth | `aumu fmsy` |
| OpenWave Sampler | `aumu smpl` |
| OpenWave Drum Machine | `aumu drum` |
| OpenWave EQ | `aufx eqlz` |
| OpenWave Compressor | `aufx comp` |
| OpenWave Reverb | `aufx revb` |
| OpenWave Limiter | `aufx limt` |
| OpenWave Delay | `aufx dely` |
| OpenWave Utility | `aufx util` |
| OpenWave Gate | `aufx gate` |
| OpenWave Chorus | `aufx chor` |
| OpenWave Flanger | `aufx flng` |
| OpenWave Phaser | `aufx phas` |
| OpenWave Saturation | `aufx satr` |
| OpenWave Filter | `aufx filt` |
| OpenWave Bitcrusher | `aufx crsh` |

The components are the CLAP plugins behind
[clap-wrapper](https://github.com/free-audio/clap-wrapper) (MIT) and Apple's
[AudioUnitSDK](https://github.com/apple/AudioUnitSDK) (Apache-2.0), built against the
[CLAP SDK](https://github.com/free-audio/clap) (MIT). The license notices are in the zip's
`licenses` folder.

## Editors

Each editor has one control per parameter of the device. The text is drawn with a font of the
operating system; where none of the known fonts exists, there is no editor and the host shows its
own generic controls. Editors are built for Windows, macOS and Linux (X11 or XWayland). Linux
editors are not checked by hand.

The Compressor has one switch the app does not: **External sidechain**. Off (the default), it keys
from its own input. On, it keys from the sidechain input, which is silent until the host routes a
signal to it.

## Samples and saved state

The host saves each plugin's parameters with its project. The sampler and the drum machine also
save what is loaded, as **paths to the files, not copies of them**:

- Sampler: one SFZ file, or one audio file played across the keyboard (the root key comes from a
  WAV file's `smpl` chunk, else middle C).
- Drum machine: one audio file per pad.

Type or paste the full path of a file into the editor's field and press **Load**. When a project is
reopened the files are read again. A file that is missing, moved or unreadable leaves its zones
silent; the path is kept, so restoring the file and reloading the project brings it back. To move a
project to another computer, move the sample files to the same paths. A path from the other kind of
system (`C:\...` on macOS or Linux, `/...` on Windows) is not read; its zones are silent and the
path is kept, so the project finds its samples again where it came from.

Samples are resampled to the host's sample rate when they are loaded, as the app resamples them to
the project's rate on import; when the host changes rate, the files are read again.

Limits: paths must be absolute and at most 2048 bytes; network paths (`\\server\share`) are not
loaded, neither from the saved list nor from the samples an SFZ names; an SFZ file is at most 4 MiB
and names at most 1024 samples; decoded samples, after resampling, are at most 1 GiB per instance.
In a host, the plugin framework reads the saved state and sets no size limit on it as a whole. Only
the sample list has a limit there (64 KiB): a list that is damaged or over a limit is not loaded,
and the plugin keeps the samples it had.

## Build

```sh
cargo xtask bundle-plugins                 # every plugin for this computer, in target/bundled/
cargo xtask bundle-plugins --only synth    # one of them
```

On a Mac with CMake, the zip that a release carries, Audio Units included, comes from
`bash scripts/ci/bundle-plugins.sh macos-universal <version>`. CI builds it that way and validates
every component out of it with `auval`.

CI runs `clap-validator` and the VST3 SDK's `validator` on every bundle on Linux, Windows and macOS.

VST is a trademark of Steinberg Media Technologies GmbH.
