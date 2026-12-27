<script lang="ts">
  import { onMount } from "svelte";
  import MenuBar from "./lib/components/MenuBar.svelte";
  import Arrangement from "./lib/components/Arrangement.svelte";
  import MixerView from "./lib/mixer/MixerView.svelte";
  import Transport from "./lib/components/Transport.svelte";
  import StatusBar from "./lib/components/StatusBar.svelte";
  import SettingsDialog from "./routes/settings/SettingsDialog.svelte";
  import { nativeDialogs } from "./lib/arrange/dialogs";
  import { fileActions } from "./lib/arrange/files";
  import ExportDialog from "./lib/export/ExportDialog.svelte";
  import StartScreen from "./lib/start/StartScreen.svelte";
  import { startActions } from "./lib/start/start";
  import {
    mergeTransport,
    positionLabel,
    transportLocate,
    transportPlay,
    transportStop,
  } from "./lib/arrange/playback";
  import { commandsApi } from "./lib/arrange/edits";
  import { armedSet, canRecord, recordApi, startRecording } from "./lib/arrange/record";
  import {
    commitRange,
    defaultLoop,
    setSettings,
    stopNotice,
    withCountIn,
    withPunchEnabled,
  } from "./lib/record";
  import type { BeatRange } from "./lib/ipc/types";
  import { SignatureMap, TempoMap } from "./lib/arrange/time";
  import {
    engineStatus,
    exportMix,
    exportWav,
    midiExport,
    offlineStatus,
    audioDevices,
    prefsGet,
    projectConsolidate,
    projectNew,
    projectOpen,
    projectSave,
    redo,
    setTestTone,
    startInfo,
    templateNew,
    templateSave,
    undo,
    type EngineStatus,
  } from "./lib/ipc";
  import { applyTheme } from "./lib/prefs";
  import { inputChannelCount } from "./lib/record";
  import { modelMirror, telemetryStore, type MirrorState } from "./lib/stores";

  const POLL_MS = 500;
  /** When the UI last started or stopped the transport itself; older status replies are stale. */
  let actionAt = Number.NEGATIVE_INFINITY;
  const acted = () => (actionAt = performance.now());

  let status = $state<EngineStatus>(offlineStatus);
  let settingsOpen = $state(false);
  /** The Settings section to open at; the version button opens it at About › Updates. */
  let settingsTab = $state<"audio" | "about">("audio");
  let mirror = $state.raw<MirrorState>(modelMirror.state);
  let notice = $state<string | null>(null);
  /** What the last export wrote. */
  let done = $state<string | null>(null);
  /** The app starts on the start screen; the File menu opens it again. */
  let startOpen = $state(true);
  let exportOpen = $state(false);
  /** The main area: the arrangement or the mixer. */
  let view = $state<"arrange" | "mixer">("arrange");
  let playing = $state(false);
  /** A recording is running: Stop ends it and the takes arrive as clips. */
  let recording = $state(false);
  /** The last transport position, in samples, from telemetry; null before the first frame. */
  let framePosition = $state<number | null>(null);
  /** Where the playhead was last placed by a click, used until telemetry reports a position. */
  let locatedBeat = $state(0);

  const tempo = $derived(new TempoMap(mirror.project?.tempo_map ?? []));
  const signatures = $derived(new SignatureMap(mirror.project?.time_signature_map ?? []));
  const sampleRate = $derived(status.sampleRate ?? mirror.project?.settings.sample_rate ?? 48_000);
  const playheadBeat = $derived(
    framePosition === null ? locatedBeat : tempo.samplesToBeats(framePosition, sampleRate),
  );
  const projectName = $derived(mirror.project?.name ?? "No project");
  // A new or opened project replaces the one that was playing: stop, so Play is usable again.
  const stopAfter = (op: () => Promise<unknown>) => async () => {
    const result = await op();
    acted();
    playing = false;
    recording = false;
    await transportStop().catch(() => {});
    return result;
  };
  const files = fileActions(
    {
      projectNew: stopAfter(projectNew) as typeof projectNew,
      projectOpen: (path) => stopAfter(() => projectOpen(path))() as ReturnType<typeof projectOpen>,
      projectSave,
      exportWav,
      exportMix: (path, normalize) =>
        exportMix({ path, normalize, format: "wav32f", scope: "mix", range: null }),
      projectConsolidate,
    },
    nativeDialogs,
    () => ({
      dirty: mirror.history?.dirty ?? false,
      projectPath: mirror.projectPath,
      name: mirror.project?.name ?? "Untitled",
    }),
  );

  const start = startActions(
    {
      startInfo,
      projectNew: stopAfter(projectNew),
      projectOpen: (path) => stopAfter(() => projectOpen(path))(),
      templateNew: (id) => stopAfter(() => templateNew(id))(),
      templateSave,
    },
    nativeDialogs,
    () => mirror.history?.dirty ?? false,
  );

  const fail = (error: unknown) => (notice = String(error));

  async function play() {
    try {
      await transportPlay();
      acted();
      playing = true;
    } catch (error) {
      playing = false;
      fail(error);
    }
  }

  async function record() {
    try {
      await startRecording(recordApi, armedSet(mirror.history));
      acted();
      recording = true;
      playing = true;
    } catch (error) {
      recording = false;
      fail(error);
    }
  }

  /** The loop range as it was before looping was turned off, so turning it on restores it. */
  /** Channels of the input device, for the tracks' input selectors; null without one. */
  let inputChannels = $state<number | null>(null);

  async function refreshInputChannels() {
    try {
      const [snapshot, devices] = await Promise.all([prefsGet(), audioDevices()]);
      inputChannels = inputChannelCount(devices, snapshot.prefs.audio);
    } catch {
      inputChannels = null;
    }
  }

  let lastLoop: BeatRange | null = null;
  const settings = $derived(mirror.project?.settings);

  /** Runs a settings change as one undo step, reporting a failure. */
  async function editSettings(change: () => Promise<unknown>) {
    try {
      await change();
    } catch (error) {
      fail(error);
    }
  }

  const setCountIn = (bars: number) =>
    settings &&
    editSettings(() => setSettings(commandsApi, "Set count-in", withCountIn(settings, bars)));

  const togglePunch = () =>
    settings &&
    editSettings(() =>
      setSettings(
        commandsApi,
        settings.punch_enabled ? "Punch off" : "Punch on",
        withPunchEnabled(settings, !settings.punch_enabled),
      ),
    );

  function toggleLoop() {
    if (!settings) return;
    const current = settings;
    if (current.loop_range) lastLoop = current.loop_range;
    const next = current.loop_range ? null : (lastLoop ?? defaultLoop(playheadBeat, signatures));
    void editSettings(() => commitRange(commandsApi, current, "loop", next));
  }

  async function stop() {
    const wasRecording = recording;
    try {
      // While recording this also finishes the takes and adds them to the project.
      await transportStop();
    } catch (error) {
      // After a recording this lists what went wrong; the takes that could be added were.
      notice = stopNotice(error, wasRecording);
    } finally {
      // Whatever the engine is doing, Play must stay usable.
      acted();
      playing = false;
      recording = false;
    }
  }

  async function locate(beat: number) {
    locatedBeat = beat;
    try {
      await transportLocate(beat);
    } catch (error) {
      playing = false;
      fail(error);
    }
  }

  function onKey(event: KeyboardEvent) {
    // The shortcuts edit the project behind a dialog, which the user cannot see.
    if (startOpen || exportOpen) return;
    const target = event.target as HTMLElement | null;
    const typing = target?.closest("input, textarea, select, [contenteditable]");
    const command = event.ctrlKey || event.metaKey;
    const key = event.key.toLowerCase();
    if (event.key === "F3" && !command) {
      event.preventDefault();
      view = view === "mixer" || !mirror.project ? "arrange" : "mixer";
    } else if (command && !typing && (key === "z" || key === "y")) {
      event.preventDefault();
      const redoing = key === "y" || event.shiftKey;
      void (redoing ? redo() : undo()).catch(fail);
    } else if (event.key === " " && !command && !typing && !target?.closest("button")) {
      event.preventDefault();
      void (playing ? stop() : play());
    }
  }

  async function refresh() {
    try {
      const issuedAt = performance.now();
      const reply = await engineStatus();
      status = reply;
      // The engine's own state wins: it stops by itself, and agents play and stop it too.
      const next = mergeTransport({ playing, recording }, reply, issuedAt, actionAt);
      playing = next.playing;
      recording = next.recording;
    } catch (error) {
      status = { ...offlineStatus, error: String(error) };
      playing = false;
      recording = false;
    }
  }

  async function toggleTone(on: boolean) {
    try {
      status = await setTestTone(on);
    } catch (error) {
      status = { ...status, error: String(error) };
    }
  }

  onMount(() => {
    void refresh();
    void refreshInputChannels();
    // The project mirror: patches (including engine swap failures) arrive on its channel.
    const stopMirror = modelMirror.subscribe((state) => (mirror = state));
    void modelMirror.attach();
    // The transport position for the playhead.
    const stopTelemetry = telemetryStore.subscribe((frame) => (framePosition = frame?.position ?? null));
    telemetryStore.start().catch(() => {});
    // The saved theme applies at launch, not only when Settings opens.
    prefsGet()
      .then((snapshot) => applyTheme(snapshot.prefs.appearance.theme))
      .catch(() => {});
    const timer = setInterval(refresh, POLL_MS);
    return () => {
      clearInterval(timer);
      stopMirror();
      stopTelemetry();
    };
  });
</script>

<svelte:window onkeydown={onKey} />

<div class="shell">
  <MenuBar
    onSettings={() => {
      settingsTab = "audio";
      settingsOpen = true;
    }}
    onUpdates={() => {
      settingsTab = "about";
      settingsOpen = true;
    }}
    file={files}
    onStart={() => (startOpen = true)}
    onExport={() => (exportOpen = true)}
    title={mirror.history?.dirty ? `${projectName} *` : projectName}
    hasProject={mirror.project !== null}
    onError={fail}
    {view}
    onView={(next) => (view = next)}
  />
  <Transport
    {status}
    onToggle={toggleTone}
    {playing}
    position={positionLabel(playheadBeat, signatures)}
    {recording}
    canRecord={canRecord(armedSet(mirror.history), recording)}
    onPlay={play}
    onRecord={record}
    onStop={stop}
    countIn={settings?.count_in_bars ?? 0}
    punchOn={settings?.punch_enabled ?? false}
    punchSet={settings?.punch_range != null}
    loopOn={settings?.loop_range != null}
    onCountIn={setCountIn}
    onPunch={togglePunch}
    onLoop={toggleLoop}
  />
  {#if view === "mixer" && mirror.project}
    <MixerView project={mirror.project} {playing} onError={fail} />
  {:else}
    <Arrangement {mirror} {playheadBeat} {playing} {recording} {inputChannels} onLocate={locate} onError={fail} />
  {/if}
  <StatusBar {status} engineError={mirror.history?.engineError ?? null} />
</div>

{#if notice}
  <div class="notice" role="alert">
    <span>{notice}</span>
    <button type="button" onclick={() => (notice = null)}>Dismiss</button>
  </div>
{/if}

{#if startOpen}
  <StartScreen
    actions={start}
    canSaveTemplate={(mirror.project?.tracks.length ?? 0) > 0}
    onClose={() => (startOpen = false)}
  />
{/if}

{#if exportOpen}
  <ExportDialog
    name={projectName}
    hasLoop={settings?.loop_range != null}
    barStart={(bar) => signatures.barStart(bar)}
    ops={{ exportMix: (options) => exportMix(options), midiExport: (path) => midiExport(path) }}
    dialogs={nativeDialogs}
    onDone={(message) => (done = message)}
    onClose={() => (exportOpen = false)}
  />
{/if}

{#if done}
  <div class="notice done" role="status">
    <span>{done}</span>
    <button type="button" onclick={() => (done = null)}>Dismiss</button>
  </div>
{/if}

{#if settingsOpen}
  <SettingsDialog initialTab={settingsTab} {status} onStatus={(next) => (status = next)} onClose={() => {
      settingsOpen = false;
      void refreshInputChannels();
    }} />
{/if}

<style>
  .notice {
    position: fixed;
    right: 12px;
    bottom: 36px;
    z-index: 20;
    display: flex;
    align-items: center;
    gap: 10px;
    max-width: 60%;
    padding: 6px 10px;
    background: var(--panel-2);
    border: 1px solid var(--danger);
    border-radius: 4px;
    color: var(--danger);
    user-select: text;
  }
  .done {
    bottom: 80px;
    border-color: var(--accent);
    color: inherit;
  }
  .shell {
    display: grid;
    grid-template-rows: auto auto 1fr auto;
    height: 100%;
  }
</style>
