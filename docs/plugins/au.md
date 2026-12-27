# Audio Units

On macOS, OpenWave Studio hosts Audio Units, both AUv2 components and AUv3 app extensions, as track instruments and insert effects. What [third-party plugins](../plugins.md) says about projects, automation, the plugin browser and the parameter panel holds for them too. On Windows and Linux a project with Audio Units opens, and each of them is silent (an effect passes the sound through) with its settings kept.

## Discovery

Audio Units are not found in folders: macOS keeps a component registry, and the scan lists every unit in it of the types effect (`aufx`), music effect (`aumf`) and instrument (`aumu`). Apple's built-in units are among them. A component is installed in `/Library/Audio/Plug-Ins/Components` or `~/Library/Audio/Plug-Ins/Components`; an AUv3 extension comes with its app, which usually has to have been started once before macOS registers it.

Each unit is read in a process of its own, like a plugin file, with the same 10 second limit. One that crashes or hangs is listed under "Skipped" and not tried again until its version changes or you choose **Rescan all**.

## The `au:` kind

A device's kind is `au:<type>:<subtype>:<manufacturer>`, the three four-character codes of the unit: `au:aufx:lpas:appl` is Apple's low-pass filter and `au:aumu:samp:appl` its sampler. A code with bytes that cannot be written this way is given as eight hexadecimal digits. The codes are the same on every Mac, so a project finds its units wherever they are installed. The unit's state (its `fullState`, as a binary property list) is saved in the project under the tag `au`.

## Parameters and editors

Parameters are those of the unit's parameter tree. Changes made in the unit's own view reach the project as edits, and one gesture is one undo step where the view reports its start and end. **Open editor** shows the unit's view; a unit without one gets the system's generic parameter view. The window has a fixed size unless the unit's view changes it.

## AUv3 limits

- An app extension runs in its own process (the system's default). If that process dies, the unit stops producing sound until the device is re-created, for example by reopening the project.
- Only the main input and output are used, stereo or mono. Side-chain inputs, further output buses and MIDI output are not connected.
- The host gives a unit no tempo or transport position, so tempo-synced units run at their own default.
- Notes and controllers are sent on MIDI channel 1. MPE and MIDI 2.0 are not used.
- Factory and user presets are not listed; choose them in the unit's view.
- Generators (`augn`) and offline units are not hosted.
- Loading a unit can take up to 20 seconds before it is given up on.

## Tests

`cargo test -p ow-plugin-host --test au` (macOS only) processes through Apple's units, registers an AUv3 unit of its own in the test process (`ow-plugin-fixtures`, `au_unit`) and installs a component that crashes and hangs into `~/Library/Audio/Plug-Ins/Components` while the scan test runs. `cargo test -p openwave-studio plugin_state_au` saves and reopens a project with an Audio Unit.
