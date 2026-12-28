# Checks by hand

What the automated checks cannot show for the features built so far. Everything here is open. The full wording of each check is in the [plan](plans/openwave-studio/render/plan.md) under the stage and check number given.

For a result, note the date, the build, the system and pass or fail, and record it in the stage's outcome.

## Windows

| Check | Do this | Stage |
| --- | --- | --- |
| Record to export | From the empty template record 8 bars, add a drum pattern and a synth part, EQ and reverb, automate a filter, export WAV. The file plays elsewhere and matches what you heard. Also export stems, FLAC and MIDI, and open a recent project and a template from the start screen. | S23 (4) |
| Drums and patterns | Load two pads, program velocity, probability and swing, place the pattern twice, edit it, make one unique, save and reopen. | S18 (8) |
| Plugin browser | With `target/plugin-fixtures` as a plugin folder, filter "gain", insert it, and see the crashing test plugin listed as skipped with a reason. | S25 (5) |
| Surge XT | The CLAP and the VST3 each open their editor within 3 s, respond and close; the VST3 plays a note and restores its state. | S25 (3), S26 (3) |
| Our plugins in REAPER | The synth loads and plays as CLAP and VST3; a sample loaded in the sampler survives saving and reopening; each control in the synth and one effect editor changes the sound. | S27 (5, 6) |
| Audio device switch | Change device and buffer size in Settings while playing; audio is back within 1 s. The same switch passed outside the app's own screen (130 to 262 ms). | S9 (4) |
| First arrangement and effects | Import, move, save, reopen and export; then a microphone recording, a synth melody and reverb in one export. | M2 (4), M5 (5) |
| Loop preview | A 120 BPM loop previewed in a 90 BPM project stays in time for 8 bars. | S22 (3) |
| Updates | Installed and portable builds find and apply the next build; switching channel installs the stable build once. | S3 (5, 6), S4 (2) |

## macOS

| Check | Do this | Stage |
| --- | --- | --- |
| Our synth in GarageBand or Logic | Copy `OpenWave Synth.component` to `~/Library/Audio/Plug-Ins/Components`, load it and play. | S28 (3) |
| Apple's sampler | Insert AUSampler, open its editor, play a note, close the editor. No automated test opens an Audio Unit editor. | S29 (2) |
| A third-party AUv3 | Scan, insert, hear it, save and reopen. | S29 (7) |
| Surge XT | As on Windows. | S25 (3), S26 (3) |
| Microphone | On a Mac that never ran OpenWave, the first recording asks for the microphone and then records sound. | S14 (3) |
| Audio device switch | Change device and buffer size in Settings while playing; audio is back within 1 s. | S9 (4) |
| Updates | Portable update, and the move prompt for a freshly downloaded copy. | S4 (3, 4) |

## Linux

| Check | Do this | Stage |
| --- | --- | --- |
| AppImage on a clean Ubuntu 22.04 | Without lilv installed, start the AppImage, scan a folder with the LV2 test plugin, insert it and hear the gain change. | S30 (2) |
| Surge XT | As on Windows, in an X11 and in a Wayland session. | S25 (3), S26 (3) |
| Scrolling | In a development build with the 100-track fixture open, `window.__owPerf.scrollBenchmark()` reports 95 % of frames within 16.7 ms, in an X11 and in a Wayland session. Windows passed (4.3 ms). | S12 (2) |
| Audio device switch | As on macOS. | S9 (4) |
| Updates | The AppImage updates itself; the deb shows the package manager message and does not contact the update feed. | S3 (7), S4 (3) |

## Release process

| Check | Do this | Stage |
| --- | --- | --- |
| Clean machines | Install `v0.1.0` from a browser download on each system without developer tools; a window appears within 10 s and the test tone sounds. | S2 (8) |
| Update feed | Every URL in the feed answers for one experimental and one stable publish. The experimental half runs in each publish; no stable publish has run it yet. | S3 (2) |
| Forced feed | `force_feed` puts an older build in the feed, and the branch and ancestry checks still refuse what they should. | S3 (4) |
