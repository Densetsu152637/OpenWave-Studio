# Plan: OpenWave Studio

**The plan is data.** Nodes, statuses, dependencies, acceptance checks and forests live in [plan.json](plan.json), [nodes/](nodes/) and [policy.json](policy.json), edited only with the Imperium plan tool (0.5.0 or later). [render/plan.md](render/plan.md), [render/plan.mmd](render/plan.mmd) and [render/plan.dot](render/plan.dot) are generated views: run `render` again after an edit and never edit them by hand. This README holds the plan-level text: goals, scope, assumptions, ownership rules, the CI mirror and the group goals in full.

## Using the plan

Set `$tool` to the path of `plan.mjs` and run from the repository root:

~~~sh
node $tool status --plan docs/plans/openwave-studio
node $tool ready --forests --plan docs/plans/openwave-studio
node $tool show S23 --plan docs/plans/openwave-studio
node $tool check --plan docs/plans/openwave-studio
node $tool render --plan docs/plans/openwave-studio
~~~

- Node IDs: `S1` to `S30` are stages (alias `Stage-N`), `M1` to `M10` are slices (alias `Slice-Mn`). Stage 22 is split: `S22` holds the accepted slice (22a and 22b), `S22c` the content packs, which wait for owner decision `Q1` (open question 1).
- Groups: `foundation` (S1-S11), `mvp` (M1-M5), `editor` (M6-M10), `full-editor` (S12-S23, S22c, Q1), `plugins` (S24-S30), `blood-rewrite` (B1).
- Forests (one branch, one implementer, one critic, one PR each) cover the open nodes only; done nodes stay outside forests. Start only what `ready --forests` lists.
- Each node keeps its objective, owned paths, the source dependency text, its revision 6 status, outcome (SHAs, test counts, gate findings) and handoff notes in its notes, and its checks as acceptance items. A done node with unticked items still has owner or CI checks open; its notes say which.
- [docs/architecture.md](../../architecture.md) wins on design decisions; this plan wins on order, ownership and acceptance.

## Status (2026-12-28)

- S18 and S23 to S30 are built: merged with pull request 10 at `9bb83f6`, released in `v0.1.99-experimental`. Their automated checks passed on Linux, Windows and macOS.
- Eight of them keep checks that need a person. Those, and the older ones, are listed in [Checks by hand](../../manual-checks.md).
- Of the stages, only S22c (content packs) is not built; the owner deferred it past 1.0.
- B1, the rewrite of the entire stack in [Blood](https://github.com/anomalyco/blood), is queued (owner request 2026-12-28). It is unrefined: split it into forests before any work starts.

## Status re-verification (2026-12-27)

A record of that day; the section above is current.

The Markdown plan stopped at revision 6 (2026-11-29). Statuses were re-checked against `git log --first-parent experimental` and every local branch:

- S17 done: 17a merged at `70670a2`; 17b (`473d48a` to `43a901e`) via `e9bbc6d`, `bf33556`, `f51226d`.
- S19 done: merged at `7f8c3c9`.
- S20 done: 20a merged at `fe1ad2c`; 20b (`7b85b92`, `120095a`, `95985d0`, `99c52d4`) via `bf33556` and `f51226d`. Both checks open.
- S21 done: `498ca4f`, `472b5b7`, `c088921`, critic fixes `93ddb68`, `34c46a3`, `14e7697`, then `f51226d`. Both checks open.
- S18 pending; starting material on local branch `worktree-agent-aa05b7f0396b72e83` (`6a0e28c`, `7e20565`, `5258483`, wip `c37b916`), not merged.
- No branch holds work for stages 22c or 23 to 30.
- Remote: origin/experimental stops at `fe1ad2c` plus PR #5 (relicense, `0eeb2af`, whose CI run failed); local experimental is 23 commits ahead and lacks PR #5, so 17b, 20b and 21 have no CI run yet. PR #3 is merged on main (`1883e66`); origin still has no stable tag after `v0.1.0` and no `updater-main` tag.

## Builder checks

Owner limit: at most **4 CPU cores per builder** (the App release has priority on this machine), and every build or test runs under the hardware lock.

**Lock.** There is no wrapper CLI: the hardware-lock plugin's hook locks some commands by their text, but it does not see scripts such as `scripts/check-rust.sh`. Acquire explicitly, run, release:

~~~text
hardware_lock {action: "acquire", resources: ["cpu", "ram", "disk:D:"], amounts: {"cpu": 4, "ram": 4096}, reason: "<forest> checks", expectedMinutes: 30}
  ... the commands below ...
hardware_lock {action: "release"}
~~~

Use the disk of the worktree (`D:`; `F:` for the main checkout). On a refusal or queue, never break the lock or poll: do other work, wait at most about 10 minutes, then commit and report `needs proof` with the head and the commands (a refused writer does not wait). A background command keeps the lease until you release it.

**Environment** (Git Bash, from the worktree root, in the same call as the commands or once per persistent shell). This machine's `~/.cargo/config.toml` sets `jobs = 20`; these variables override it:

~~~sh
export CARGO_BUILD_JOBS=4 RUST_TEST_THREADS=4 RAYON_NUM_THREADS=4
~~~

**Per forest.** Always `cargo fmt --all --check`, then clippy and tests for each crate the forest changed (and clippy again for dependents whose use of it changed):

~~~sh
cargo clippy -j 4 -p <crate> --all-targets --locked -- -D warnings
cargo test -j 4 -p <crate> --locked --test <name> -- --test-threads=4
~~~

| Area | Crate | Test targets (`--test <name>`; `--lib` for unit tests) |
| --- | --- | --- |
| Engine | `ow-engine` | files in `crates/ow-engine/tests/`; always `rt_safety` after a callback change, also with `OW_TEST_WORKERS=4` (CI uses 8) |
| Plugin host | `ow-plugin-host` | `editor`, `engine`, `hosting`, `latency`, `rt_safety`, `vst3` |
| DSP | `ow-dsp` | files in `crates/ow-dsp/tests/` |
| Model | `ow-model` | files in `crates/ow-model/tests/` |
| Media | `ow-media` | files in `crates/ow-media/tests/` |
| IO, IPC, MCP | `ow-io`, `ow-ipc`, `ow-mcp` | `devices`, `mock`; `bindings`, `mirror`, `telemetry`, `telemetry_rt`; `--lib` |
| App (`src-tauri`) | `openwave-studio` | `cargo test -j 4 -p openwave-studio --locked`; run `pnpm build` first (it embeds `dist/`) |
| Web (`src/`) | - | the web commands below |

~~~sh
pnpm install --frozen-lockfile            # once per worktree
pnpm typecheck
pnpm exec vitest run --maxWorkers=4       # add a path such as src/lib/arrange to narrow
cargo deny check licenses                 # when Cargo.toml or Cargo.lock changed
cargo test -j 4 -p ow-ipc --locked export_bindings   # when ow-ipc or ow-model DTOs changed
git diff --exit-code src/lib/ipc/generated src/lib/stores/fixtures && test -z "$(git status --porcelain -- src/lib/ipc/generated src/lib/stores/fixtures)"
python scripts/ci/check-links.py .        # when Markdown changed
~~~

**Join check** (where forest branches join; same lock, environment and limit). Duration: not measured.

~~~sh
pnpm install --frozen-lockfile && pnpm typecheck && pnpm exec vitest run --maxWorkers=4 && pnpm build
cargo fmt --all --check && cargo clippy -j 4 --workspace --all-targets --locked -- -D warnings
cargo test -j 4 --workspace --locked -- --test-threads=4
cargo deny check licenses
~~~

Then run the bindings check and the link check above. CI also runs what this does not: Linux and macOS, the Windows ASIO build, the release-mode telemetry and recording tests, the benchmark, actionlint and markdownlint.

**Build folders.** Owner rule 2026-12-28: build files stay on `F:`; prune when needed (build output no longer used, oldest first; never source, never a folder another session uses). A swarm run lends a pool of build folders, one builder per folder at a time, as `CARGO_TARGET_DIR`. Outside a run, a worktree on another drive sets its own `CARGO_TARGET_DIR` on `F:`. **Do not share a target dir between parallel builders**: they block on Cargo's build lock and overwrite each other's artifacts.

The size of a debug target dir is **not measured** yet; measure the first build with `du -sh`. The 4-core limit and the lock bound parallel builders long before disk space does.

## Plan text (revision 6, verbatim)

Revision: 2026-11-29, revision 6 (stages 15 and 16 done, deferred 22b improvements adopted; earlier: stage 12 started after the MVP and editor tracks; earlier: MVP track added at the owner's request; earlier: critic rounds 1–3, owner answers 1, 2 and 4)

Resumed 2026-11-23: the owner asked to continue on `experimental` until a minimum viable product exists with only the minimum features; see the [MVP track](#mvp-track-owner-request-2026-11-23), which runs before stage 12. (Previously paused after stage 11 at `661350c`. Owner checks still open: PR #3 merge and a stable `v*` tag for the `updater-main` feed; manual update procedures for stages 3–4; stage 9 device checks on macOS/Linux, real unplug, real MIDI hardware; open question 1.)

Goals: each is true when its verifying command or observation succeeds.

- G1. The app builds and launches on Windows, macOS and Linux. Verify: `gh run list --workflow ci.yml --branch main --limit 1 --json conclusion` reports `success`; and the stage 2 launch procedure (download each OS's release bundle on a machine without dev tools, launch, main window visible within 10 s, test tone audible) passes on all three OSes, recorded in stage 2's Outcome.
- G2. Pushing a `v*` tag on a `main` commit publishes a stable release and the `main` feed; pushing to `experimental` publishes an experimental pre-release and the `experimental` feed. Verify: `gh release view updater-main --json assets` and `gh release view updater-experimental --json assets` each list `latest.json`, and the post-publish URL check (every URL in each `latest.json` returns HTTP 200) passes in the publish job.
- G3. An installed or portable build on either channel updates itself to the next build of the same channel. Verify: the stage 3 and stage 4 update procedures (install build N, publish N+1, app shows "update ready" within 2 minutes of a manual check, after restart Settings › About shows N+1) pass, recorded in those stages' Outcomes.
- G4. A song can be recorded, arranged, mixed, automated and exported using only built-in instruments and effects. Verify: `cargo test -p ow-engine --test demo_song` passes in CI (stage 23), and the stage 23 manual journey is recorded in its Outcome.
- G5. Third-party CLAP, VST3, AU (macOS) and LV2 (Linux) plugins load, play, automate and save state. Verify: `cargo test -p ow-plugin-host` passes in CI on all three OSes. AU tests compile only on macOS (`#[cfg(target_os = "macos")]`) and LV2 tests only on Linux (`#[cfg(target_os = "linux")]`), so the same command covers each OS's formats.
- G6. OpenWave's built-in devices load in other DAWs as CLAP and VST3 (and AUv2 on macOS). Verify: the `clap-validator`, VST3 `validator` and `auval` CI jobs pass, and `gh release view <tag> --json assets` lists `OpenWave-Plugins-<version>-<platform>.zip` for every platform.
- G7. Official binaries link no GPL-family code. Verify: `cargo deny check licenses` passes in CI with GPL/LGPL/AGPL denied.

Scope / non-goals: scope is the application, its CI and release pipeline, the updater, and plugin hosting and export as described in the [architecture record](../../architecture.md). Non-goals: VST2, AAX, mobile, cloud or collaboration, video tracks, notation, MP3 export, ASIO in official binaries, MSI installers, bundling the WebView2 runtime.

Assumptions:

- Repository `Densetsu152637/OpenWave-Studio` on GitHub with Actions enabled, branches `main` and `experimental`; work lands on `experimental` and `main` only takes merges from `experimental` (enforced from stage 2).
- The owner creates `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` in stage 3.
- No Apple Developer ID: macOS app and plugin bundles are ad-hoc signed (`signingIdentity "-"`) and not notarized. Users clear Gatekeeper once per manual download (right-click › Open, or `xattr -dr com.apple.quarantine <path>`). Developer ID signing and notarization stay optional, used only if `APPLE_*` secrets are ever added.
- Toolchains: stable Rust, Node 24 with pnpm, Tauri CLI 2.x; versions at plan time are in the architecture record's sources.
- Builds and test suites run in CI (CI-first); implementers run only focused local checks. CI runners have no audio hardware, so realtime-path tests use the mock `AudioBackend` from stage 9.
- Manual checks: each states its procedure and threshold; the implementer records OS, build version, hardware and result in that stage's Outcome.

Relevant paths: `Cargo.toml`, `package.json`, `src/`, `src-tauri/`, `crates/*`, `plugins/*`, `xtask/`, `scripts/`, `.github/workflows/`, `docs/`. Reference CI: `D:\Git Repositories\Imperium-AI\.github\workflows\` and `D:\Git Repositories\Imperium-AI\scripts\ci\`.

Related docs: [docs/architecture.md](../../architecture.md) wins on design decisions (crates, formats, licensing, IPC, threading); this plan wins on stage order, ownership and acceptance.

Open questions for the owner:

1. Resolved 2026-12-27: content packs are deferred past 1.0 (S22c owner-deferred); the source of loop and instrument content is decided when packs return to scope.

Owner actions: generate the updater key pair and add both secrets (blocks stage 3).

Resolved 2026-11-22: ASIO stays source-build-only, no GPLv3 edition; plugin bundles ship on stable and experimental releases; no Apple Developer ID for now (ad-hoc signing, no notarization).

### Ownership rules and shared files

- The root `Cargo.toml` (stage 1) declares `members = ["src-tauri", "crates/*"]` (Cargo rejects member paths that do not exist yet), so new `crates/*` need no root edit; the stage that creates `plugins/ow-plugins` (27) or `xtask` appends it to `members` in that same commit. Each crate's own `Cargo.toml` is owned by the stage that creates the crate. `Cargo.lock` and `pnpm-lock.yaml` change in any stage that adds a dependency.
- Shared files are edited only in the section a stage names; later stages must not rewrite earlier stages' sections:

| Shared file | Stages and sections |
| --- | --- |
| `.github/workflows/build.yml` | 2 (matrix, tauri-action), 3 (signing secrets), 4 (portable signing), 27 (plugin packaging), 28 (macOS AU step), 30 (lilv in AppImage) |
| `.github/workflows/ci.yml` | 2 (all jobs), 9 (Windows `asio` build-only step), 27 (validator job), 28 (auval job) |
| `scripts/ci/publish-*.sh` | 2 (creates), 3 (feed upload), 27 (plugin zip attach) |
| `scripts/ci/install-linux-deps.sh` | 1 (creates: WebKitGTK 4.1, appindicator, librsvg, ALSA and JACK development packages), 2 (extends for bundling), 30 (lilv) |
| `src-tauri/tauri.conf.json` | 1 (creates), 2 (macOS signing identity, `infoPlist`, entitlements path), 3 (updater plugin), 30 (AppImage libs) |
| `src-tauri/Cargo.toml` | 1 (creates); any stage adding app dependencies |
| `src/routes/settings/` | 3 (updates panel), 9 (audio/MIDI/paths/theme/shortcuts panels) |
| `crates/ow-engine/tests/` | 5 (`render.rs`, `rt_safety.rs`), 6, 7, 9 (`devices.rs`), 14, 19, 21, 23 (each its own test file and fixtures) |
| `docs/releasing.md` | 2 (creates), 3 (feeds and keys), 4 (portable), 14 (macOS microphone re-prompt note) |
| `src-tauri/entitlements.plist` | 2 (creates, audio-input), 24 (library validation) |
| `docs/plugins.md` | 25 (hosting), 27 (export), 28 (AU license notes), 30 (lilv license notes) |

### How release CI mirrors Imperium-AI

| Imperium-AI | OpenWave Studio |
| --- | --- |
| `ci.yml`: PRs, pushes to `main`/`experimental`, merge queue; detect, docs, actionlint, rust, web, `source branch` (PRs into `main` only from `experimental`), `CI gate` | same jobs, plus `cargo deny`; plugin validators from stage 27 |
| `build.yml` reusable (`channel`, `version`), five-target matrix, `build-desktop.sh` calling `tauri build` | same matrix and inputs; `tauri-apps/tauri-action` v1 in build-only mode pinned by SHA; `collect-dist.sh` copies `artifactPaths`, builds and signs portable zips, fails on a missing `.sig` |
| `release.yml`: tags `v*`, `!v*-experimental*`; hyphen = pre-release | same, plus prepare fails unless the tagged commit is an ancestor of `origin/main` |
| `experimental.yml`: push to `experimental`; version `X.Y.<run>-experimental`; pre-release `--latest=false` | same, plus prepare fails unless the commit is an ancestor of `origin/experimental` |
| feed = `latest.json` of the newest channel release, found at runtime via the GitHub REST API | feed = fixed URL `releases/download/updater-<channel>/latest.json`; order release → feed → prune; `concurrency: updater-feed-<channel>`; no rollback of a newer feed; every feed URL checked for HTTP 200 |
| MSI and RPM skipped for hyphenated versions | NSIS only on Windows (no MSI); RPM skipped for hyphenated versions |
| Apple signing and notarization when `APPLE_*` secrets exist | macOS ad-hoc signed always; Developer ID signing and notarization only when `APPLE_*` secrets exist (none today) |
| — | plugin bundle zips attached to both stable and experimental releases (from stage 27) |

### MVP track (owner request 2026-11-23)

The owner asked to continue on `experimental` until a minimum viable product exists, implementing only the minimum features. The MVP is: import audio files onto tracks, arrange and play them, save and reopen the project, and export the mix to WAV. It replaces stages 12 and 13 with two reduced slices, M1 and M2, run in order. Everything in stages 12–30 that is not listed below is deferred until after the MVP; those stages stay in the plan unchanged and later extend the MVP code.

MVP goals:

- M-G1. A project with audio clips on two tracks plays through the engine: `cargo test -p ow-engine --test audio_clips` passes (clip placement, source offset, clip gain, clip and track mute, track volume, a media file at a rate different from the engine rate played by a clip with a non-zero source offset, missing media compiling to silence; compared with an analytic reference within 1e-5).
- M-G2. Import, save, open and export work end to end through the app's control layer without a window: `cargo test -p openwave-studio mvp` passes (import a WAV fixture into an unsaved project, add it as a clip, save, open into a fresh control, check the peak store serves the media, check `history.dirty` is false after save and true after an edit, export; the exported WAV equals the analytic expectation of the fixture placement within 1e-5).
- M-G3. Arrangement view-model logic is tested: `pnpm vitest run src/lib/arrange` passes (time↔pixel mapping, zoom, bar snap, clip drag → one `ReplaceClip` inside a transaction, import → `media_import` then `AddClip`).
- M-G4. CI is green on the commit that records M2: `gh run list --workflow ci.yml --branch experimental --commit <sha> --json conclusion` reports `success`.
- M-G5 (owner manual check; open). In an installed experimental build: add a track, import a WAV, move the clip, play, save, close, reopen (waveform shown), export; the exported file plays in a system media player and its duration equals the last clip end plus 1 s within one frame. Record in M2's Outcome when done.

MVP non-goals: recording, MIDI, instruments, effects, mixer view, sends and buses, automation, markers, track colour and reorder, fades, trim, split, time-stretch, loop recording, disk streaming of clips (MVP clips play from memory), the scroll benchmark, stems and formats other than WAV, plugin hosting and export.

#### MVP extension (owner request 2026-11-23): slices M3–M5

After M1–M2 the owner chose to extend the MVP with audio recording, MIDI with one synth, and basic effects. Slices run in order M3, M4, M5, each the minimal subset of its full stage (14, 15–16, 20); the full stages later extend this code. Non-goals stay as listed above except where a slice names the feature.

Extension goals:

- M-G6. Recording through the mock backend places a recorded impulse within 1 sample of its expected position after output+input latency compensation, writes the take into the media root, adds it as a clip on the armed track, the take length equals the frames recorded (no missing tail) and peaks are registered: `cargo test -p ow-engine --test record_loopback` and `cargo test -p openwave-studio mvp_record` pass.
- M-G7. A MIDI clip on a MIDI track drives the built-in synth: `cargo test -p ow-dsp synth` (a note renders the expected pitch within 1 cent and is silent after release + tail; RT-safe under `assert_no_alloc`) and `cargo test -p ow-engine --test midi_clips` (note-on lands on the sample its beat position maps to) pass.
- M-G8. Built-in EQ, compressor and reverb process as track inserts: `cargo test -p ow-dsp effects` (EQ band gain at centre frequency within 0.1 dB, compressor static curve within 0.5 dB, reverb finite and decaying; RT-safe) and `cargo test -p ow-engine --test inserts` (insert order and bypass) pass.
- M-G9. Piano-roll and device-panel view-model logic is tested: `pnpm vitest run src/lib/pianoroll src/lib/devices` passes.
- M-G10. CI is green on the commit that records M5: `gh run list --workflow ci.yml --branch experimental --commit <sha> --json conclusion` reports `success`.
- M-G11 (owner manual check; open). Record 4 bars from a microphone, draw a melody for the synth, add reverb to a track, export; listening to the exported file, the recorded audio, the synth melody and the reverb tail are each audible, and its duration equals the last clip end plus 1 s within one frame. Record in M5's Outcome.

#### Editor track (owner request 2026-11-23): slices M6–M10

The owner asked for OpenWave to be usable natively by an AI agent through MCP as an editor: the agent should be able to do anything a user can do in OpenWave except generate music itself (no generative tools), including mixing and mastering and using installed third-party plugins. The owner also asked root to run the manual checks itself once done. Slices run in order, one writing implementer at a time in this checkout. Each is the minimal subset of the matching full stage (19, 20, 24–26); the full stages later extend this code, and every later UI feature must add its MCP tool in the same slice (rule recorded in `docs/mcp.md`).

Editor goals:

- M-G12. Mixing applies pan (constant-power, -3 dB centre), solo, buses and pre/post sends, and a master insert chain; a lookahead limiter's latency is compensated: `cargo test -p ow-engine --test mix` passes (pan law values, send levels, bus sums, limiter ceiling never exceeded on a sample-peak basis, aligned output with PDC).
- M-G13. Offline analysis is correct: `cargo test -p ow-media analysis` passes (integrated loudness of EBU Tech 3341-style test signals generated in-test within 0.1 LU, true peak with 4× oversampling within 0.2 dB, RMS, stereo correlation, band energies).
- M-G14. The MCP server drives the running app: `cargo test -p openwave-studio mcp` passes (an MCP client over the real local transport lists tools, reads the project, applies edits that reach the UI mirror as patches, runs analysis and export, and is refused without the session token).
- M-G15. Tool parity: `cargo test -p openwave-studio mcp_parity` passes; it fails if any registered Tauri command or any `EditCommand`/`UiCommand` variant has no MCP route. Commands come from one `const COMMANDS: &[&str]` that `generate_handler!` registration is checked against (a test fails if they differ); variants come from a derived variant list (`strum::VariantNames` or an equivalent derive on the ow-model/ow-ipc enums). Exclusions (updater, window and telemetry-stream plumbing) are an explicit list in the test, each with a reason.
- M-G16. Third-party plugins load, process, expose parameters, save state and report latency: `cargo test -p ow-plugin-host` passes with in-repo fixture plugins from the `ow-plugin-fixtures` crate (a CLAP and a VST3 gain-with-latency plugin with a minimal editor, plus a plugin that crashes when scanned), covering: a scan through the `ow-scan` child binary that survives the crashing plugin; a parameter edit keeps the same plugin instance (no re-instantiation); state round-trips; latency reaches PDC; on Windows and macOS, creating, attaching and closing the editor window, and an editor-side parameter change arriving as a host parameter event. `cargo test -p openwave-studio plugin_state` passes: set a fixture parameter, save, reopen, the parameter and state match. `cargo build -p ow-plugin-fixtures --release` writes the fixture bundles to `target/plugin-fixtures/` (documented in `docs/plugins.md`); the tests build or locate the fixtures (and `ow-scan`) on demand, so a fresh checkout passes without a prior build step.
- M-G17. CI is green on the commit that records M9: `gh run list --workflow ci.yml --branch experimental --commit <sha> --json conclusion` reports `success`.
- M-G18 (root-run check, M10; done on Windows, see M10). Root launches a locally built app, connects as an MCP client and, through MCP only, runs the M-G5 and M-G11 journeys plus a mix-and-master journey, all against the local build (not an installed one): record audio if an input device exists, otherwise import audio, edit a synth part's notes, set levels and pans, add a reverb bus with sends, add EQ, compressor and limiter on the master, analyse, adjust to an integrated loudness of -14 LUFS ±0.5 with true peak ≤ -1 dBTP, export, and re-analyse the exported file. Plugin loading, parameter edits, state save/reopen and the editor window are checked with the fixture plugins from `target/plugin-fixtures/` added as a scan path through MCP (this machine has no installed VST3 or CLAP plugins). Root records results, screenshots of the UI reflecting MCP edits, and what could not be checked (audibility, real microphone, macOS and Linux, real installed plugins) in M10's Outcome.

Editor non-goals: generative music tools, automation lanes, MIDI learn, a separate mixer view, AU and LV2 hosting, Linux plugin editor windows, out-of-process plugin processing, plugin export, remote (non-local) MCP access.
