# VST3 editors on Linux

OpenWave Studio shows the editors of VST3 plugins on Linux as it does on Windows and macOS: the **Open editor** button of the device panel (or the `plugin_editor` MCP tool) opens a window, and what you change there becomes ordinary, undoable edits of the project. For everything else about third-party plugins see [plugins.md](../plugins.md).

## The window

The editor is an X11 window; in a Wayland session it goes through XWayland, so it cannot be kept on top of the main window. The plugin is offered the `X11EmbedWindowID` platform type: it creates its own child window in OpenWave's window. A child that asks for XEmbed (an `_XEMBED_INFO` property) is told that it is embedded and is mapped when it asks to be.

A VST3 plugin whose controller has no editor, or whose view does not support `X11EmbedWindowID`, is edited with the generic device panel.

## The run loop

A Linux editor has no event loop of its own. It asks its host, through the `IRunLoop` interface of the `IPlugFrame` the host gave it, to call it when a file descriptor is readable (usually its X11 connection) and on timers. OpenWave serves these on the plugin main thread, the same thread and loop that serve CLAP's `timer-support` and `posix-fd-support`.

- A timer period under 1 ms is raised to 1 ms. Ticks that were missed are skipped, not delivered in a burst.
- Several instances of a plugin may watch the same descriptor; each one's handler is called.
- Closing the editor ends everything it registered, also what the plugin did not unregister. Registrations made after that, or from another thread, are refused.
- `IRunLoop` is offered through the frame only, not through the host context.

## Scan results from earlier versions

Earlier versions recorded that a VST3 plugin has no editor on Linux. The scan cache of those versions is not used, so the first scan after an update reads every plugin file again.

## Testing with the SDK examples

CI builds the VST3 SDK examples AGain, ADelay, Note Expression Synth and HostChecker from a pinned commit and hosts them on Linux, Windows and macOS (the `vst3-sdk` job in `.github/workflows/ci.yml`). All four report no latency when they are created. HostChecker takes one from its "Latency" parameter: the test sets 0.625 s, sets the plugin up again and expects 30 000 samples at 48 kHz.

To run the same tests locally you need CMake and a C++ toolchain, and on Linux the packages the CI job installs. Build the four examples from the commit the workflow names (`VST3_SDK_COMMIT`):

```bash
git clone https://github.com/steinbergmedia/vst3sdk.git
cd vst3sdk
git checkout 9fad9770f2ae8542ab1a548a68c1ad1ac690abe0
git submodule update --init base cmake pluginterfaces public.sdk vstgui4
# On macOS add: -G Xcode
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DSMTG_CREATE_PLUGIN_LINK=OFF \
  -DSMTG_RUN_VST_VALIDATOR=OFF -DSMTG_ENABLE_VST3_HOSTING_EXAMPLES=OFF
cmake --build build --config Release --target again adelay note-expression-synth host-checker
```

Copy `again.vst3`, `adelay.vst3`, `note-expression-synth.vst3` and `host-checker.vst3` from below `build/VST3` into one folder and point the tests at it:

```bash
OW_VST3_SDK_PLUGINS=<folder> cargo test -p ow-plugin-host --test vst3 sdk_ -- --nocapture
```

Without the variable the `sdk_` tests do nothing; with it, a missing example fails them.

The run loop and the editor window are tested without the SDK, against OpenWave's fixture plugins, under an X server:

```bash
xvfb-run cargo test -p ow-plugin-host --test vst3_runloop --test editor
```
