# LV2 plugins (Linux)

OpenWave Studio hosts LV2 plugins on Linux as track instruments and insert effects, next to CLAP and VST3 plugins ([third-party plugins](../plugins.md)). Windows and macOS builds do not host LV2.

## Scan folders

A plugin is a bundle folder named `*.lv2` with a `manifest.ttl`, found up to four folders below:

- `~/.lv2`
- `/usr/lib/lv2`, `/usr/lib64/lv2`, `/usr/lib/x86_64-linux-gnu/lv2`, `/usr/lib/aarch64-linux-gnu/lv2`, `/usr/local/lib/lv2`
- the folders in the `LV2_PATH` environment variable (these are added to the folders above, not instead of them)
- the extra folders from Settings, under Folders

Each bundle is read, and each plugin in it instantiated and run once, in the separate scan process. A bundle with bad Turtle data, a missing library or a crashing plugin is skipped and listed under "Skipped". Bundles without a plugin (specifications, presets) are passed over. Each bundle is loaded on its own, so metadata that another bundle adds to a plugin is not read.

## In a project

- A hosted LV2 plugin is a device of kind `lv2:<plugin URI>`.
- Its saved state is tagged `lv2`: the Turtle text of the LV2 State extension, with the control port values and whatever else the plugin stores. State that refers to files is not supported.

## What is supported

- **Parameters** are the control input ports, shown in the generic device panel, set through [MCP](../mcp.md) and automatable. A parameter's id comes from the port symbol.
- **MIDI** (notes and controllers) goes to the first atom input that accepts MIDI events.
- **Audio**: the first two audio ports carry the stereo signal; a mono input gets the sum of both sides and a mono output is doubled. Further audio ports and CV ports are silent.
- **Latency** reported on a latency port is compensated; a change recompiles the audio graph.
- **Features**: URID map and unmap, options, bounded block length, worker and default state. A plugin that requires anything else is not listed, nor is one with a control port whose bounds are multiples of the sample rate (`lv2:sampleRate`, used by some LADSPA-derived bundles). Worker replies can take up to about 100 ms, also in an export.
- **Stopping**: LV2 has no reset call, so the host sends "all sound off" and "all notes off"; an effect's tail rings out.
- **Plugin windows**: native LV2 user interfaces (X11 and others) are not shown, and the `plugin_editor` tool answers that the editor is unavailable.

## Libraries and licenses

LV2 hosting uses the `livi` Rust crate (MIT) over the system's `lilv` library. `lilv`, `serd`, `sord` and `sratom` are by David Robillard under the ISC license.

- The **deb** and **rpm** packages depend on the distribution's lilv.
- The **AppImage** bundles the four libraries, with their copyright and license notices in `usr/share/doc/openwave-studio/licenses/` (run it with `--appimage-extract` to read them).
- Building from source needs the development package (`liblilv-dev` on Debian and Ubuntu, `lilv-devel` on Fedora).
