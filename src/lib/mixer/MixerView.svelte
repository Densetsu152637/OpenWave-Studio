<script lang="ts">
  import { onMount } from "svelte";
  import MixerStrip from "./MixerStrip.svelte";
  import DevicePanel from "../devices/DevicePanel.svelte";
  import {
    PAN_LAWS,
    addBus,
    holdPeak,
    mixerColumns,
    readout,
    setPanLawCommand,
  } from "./mixer";
  import {
    LAYOUT_VARS,
    PANEL_KEY,
    PANEL_MIN,
    clampPanel,
    panelHeight,
    panelMax,
    parsePanelHeight,
    type PanelSpace,
  } from "./layout";
  import { addStripInsert } from "../devices/chain";
  import { loadDescriptors } from "../devices/descriptors";
  import { descriptorFor, setParamCommand } from "../devices/params";
  import { commandsApi } from "../arrange/edits";
  import { pluginEditorOpen } from "../ipc/commands";
  import { meterSlot, type Loudness, type TelemetryFrame } from "../ipc/telemetry";
  import { telemetryStore } from "../stores/telemetry";
  import type { MirrorProject } from "../stores/apply";
  import { stripRecorder, TouchRouter } from "../automation/touch";
  import { modeOf, modeRecords } from "../automation/targets";
  import { automationTouch } from "../ipc/commands";
  import type {
    Device,
    DeviceDescriptor,
    EditCommand,
    MixerRef,
    PanLaw,
    ParamDescriptorDto,
  } from "../ipc/types";

  /**
   * The mixer view: one strip per track, bus and the master, side by side, with the project's
   * pan law, an "Add bus" button and the master's loudness (momentary, short-term, integrated).
   * Selecting an insert opens its panel below the strips. Every control is an edit through the
   * same commands the MCP `edit` tool takes.
   */
  let {
    project,
    onError,
    playing = false,
  }: {
    project: MirrorProject;
    onError: (message: string) => void;
    /** The transport is playing: faders of strips in a recording mode record automation. */
    playing?: boolean;
  } = $props();

  let descriptors = $state.raw<readonly DeviceDescriptor[]>([]);
  let shown = $state<number | null>(null);
  /** Held peaks and latest RMS by meter slot. */
  let meters = $state.raw<Map<number, { peak: [number, number]; rms: [number, number] }>>(new Map());
  let loudness = $state.raw<Loudness>({
    momentary: Number.NEGATIVE_INFINITY,
    shortTerm: Number.NEGATIVE_INFINITY,
    integrated: Number.NEGATIVE_INFINITY,
  });

  const columns = $derived(mixerColumns(project));
  /** Fader and pan moves of strips in a recording mode become touches (see `stripRecorder`). */
  const touchRouter = new TouchRouter({ touch: (target, phase, value) => automationTouch(target, phase, value) });
  const slots = $derived(
    columns.map((c) => meterSlot(project, c.ref)).filter((s): s is number => s !== null),
  );
  const shownDevice = $derived(shown === null ? undefined : project.devices.get(shown));
  const shownDescriptor = $derived(shownDevice ? descriptorFor(descriptors, shownDevice) : undefined);

  /** Runs an action; false when it threw (the error is reported). */
  async function run(action: () => Promise<unknown>): Promise<boolean> {
    try {
      await action();
      return true;
    } catch (error) {
      onError(String(error));
      return false;
    }
  }

  // The device panel: measured against the view, capped so the strips keep their fader, and
  // resizable by dragging its top edge (the height is remembered in browser storage).
  let viewHeight = $state(0);
  let barHeight = $state(0);
  let savedPanel = $state<number | null>(loadPanel());
  let panelDrag: { pointer: number; startY: number; startHeight: number } | null = null;
  function loadPanel(): number | null {
    try {
      return parsePanelHeight(localStorage.getItem(PANEL_KEY));
    } catch {
      return null;
    }
  }
  function storePanel(height: number | null) {
    try {
      if (height === null) localStorage.removeItem(PANEL_KEY);
      else localStorage.setItem(PANEL_KEY, String(height));
    } catch {
      // Browser storage can be unavailable; the panel still resizes.
    }
  }
  const panelSpace = $derived<PanelSpace>({ available: viewHeight || 800, reserve: barHeight });
  const panelPx = $derived(panelHeight(savedPanel, panelSpace));
  const panelHigh = $derived(panelMax(panelSpace));
  function panelDown(event: PointerEvent) {
    if (event.button !== 0) return;
    try {
      (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    } catch {
      // Capture is only a convenience.
    }
    panelDrag = { pointer: event.pointerId, startY: event.clientY, startHeight: panelPx };
    event.preventDefault();
  }
  function panelMove(event: PointerEvent) {
    if (!panelDrag || event.pointerId !== panelDrag.pointer) return;
    savedPanel = clampPanel(
      panelDrag.startHeight + panelDrag.startY - event.clientY,
      panelSpace,
    );
  }
  function panelUp(event: PointerEvent) {
    if (!panelDrag || event.pointerId !== panelDrag.pointer) return;
    panelDrag = null;
    storePanel(savedPanel);
  }
  function panelReset() {
    savedPanel = null;
    storePanel(null);
  }
  function panelKey(event: KeyboardEvent) {
    const step = event.key === "ArrowUp" ? 24 : event.key === "ArrowDown" ? -24 : 0;
    if (step === 0) return;
    event.preventDefault();
    savedPanel = clampPanel(panelPx + step, panelSpace);
    storePanel(savedPanel);
  }

  const edit = (command: EditCommand) => run(() => commandsApi.edit(command));
  const addInsert = (ref: MixerRef, strip: { inserts: number[] }, descriptor: DeviceDescriptor) =>
    run(async () => {
      shown = await addStripInsert(commandsApi, ref, strip, descriptor);
    });
  const setLaw = (law: PanLaw) => {
    const command = setPanLawCommand(project.settings, law);
    if (command) edit(command);
  };
  const setParam = (device: Device, param: ParamDescriptorDto, value: number) =>
    edit(setParamCommand(device, param, value));

  function onFrame(frame: TelemetryFrame | null) {
    if (!frame) return;
    const next = new Map<number, { peak: [number, number]; rms: [number, number] }>();
    for (const strip of frame.strips) {
      const held = meters.get(strip.slot)?.peak ?? [0, 0];
      next.set(strip.slot, {
        peak: [holdPeak(held[0], strip.peak[0]), holdPeak(held[1], strip.peak[1])],
        rms: strip.rms,
      });
    }
    meters = next;
    loudness = frame.loudness;
  }

  // The bridge sends meters only for the strips on screen.
  $effect(() => {
    void telemetryStore.setVisibleStrips(slots).catch(() => {});
  });

  onMount(() => {
    loadDescriptors()
      .then((loaded) => (descriptors = loaded))
      .catch(() => {});
    const stop = telemetryStore.subscribe(onFrame);
    return () => {
      stop();
      void telemetryStore.setVisibleStrips([]).catch(() => {});
    };
  });
</script>

<section class="mixer" aria-label="Mixer" style={LAYOUT_VARS} bind:clientHeight={viewHeight}>
  <header class="bar" bind:offsetHeight={barHeight}>
    <h2>Mixer</h2>
    <label>
      Pan law
      <select
        aria-label="Pan law"
        value={project.settings.pan_law}
        onchange={(event) => setLaw(event.currentTarget.value as PanLaw)}
      >
        {#each PAN_LAWS as option (option.law)}
          <option value={option.law}>{option.label}</option>
        {/each}
      </select>
    </label>
    <button type="button" onclick={() => run(() => addBus(commandsApi, project.buses.length))}>
      Add bus
    </button>
    <span class="loudness" aria-label="Master loudness">
      <span title="Momentary loudness (400 ms)">M {readout(loudness.momentary, "LUFS")}</span>
      <span title="Short-term loudness (3 s)">S {readout(loudness.shortTerm, "LUFS")}</span>
      <span title="Integrated loudness since playback started">
        I {readout(loudness.integrated, "LUFS")}
      </span>
    </span>
  </header>
  <div class="strips">
    {#each columns as column (column.key)}
      {@const slot = meterSlot(project, column.ref)}
      <MixerStrip
        {column}
        {project}
        {descriptors}
        meter={slot === null ? null : (meters.get(slot) ?? null)}
        shownDevice={shown}
        onEdit={edit}
        onAddInsert={(descriptor) => addInsert(column.ref, column.strip, descriptor)}
        onShowDevice={(device) => (shown = shown === device.id ? null : device.id)}
        recorder={stripRecorder(touchRouter, column.ref, () =>
          playing && modeRecords(modeOf(project, { type: "strip", strip: column.ref, param: "gain" })),
        )}
      />
    {/each}
  </div>
  {#if shownDevice && shownDescriptor}
    <!-- A resize handle is a focusable separator: it takes drags and the arrow keys. -->
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
    <div
      class="panel-handle"
      role="separator"
      aria-orientation="horizontal"
      aria-label="Resize device panel"
      aria-valuemin={PANEL_MIN}
      aria-valuemax={panelHigh}
      aria-valuenow={panelPx}
      title="Drag to resize (double-click to reset)"
      tabindex="0"
      onpointerdown={panelDown}
      onpointermove={panelMove}
      onpointerup={panelUp}
      onpointercancel={panelUp}
      ondblclick={panelReset}
      onkeydown={panelKey}
    ></div>
    <div class="panel" style:height="{panelPx}px">
      <div class="panel-head">
        <strong>{shownDevice.name}</strong>
        <button type="button" aria-label="Close panel" onclick={() => (shown = null)}>&times;</button>
      </div>
      <DevicePanel
        device={shownDevice}
        descriptor={shownDescriptor}
        onParam={(param, value) => setParam(shownDevice, param, value)}
        onEditor={() => run(() => pluginEditorOpen(shownDevice.id))}
      />
    </div>
  {/if}
</section>

<style>
  .mixer {
    display: flex;
    flex-direction: column;
    min-height: 0;
    overflow-x: hidden;
    overflow-y: auto; /* scrolls when the strips and the panel cannot both keep their minimum */
    background: var(--bg);
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 4px 8px;
    border-bottom: 1px solid var(--border);
    background: var(--panel);
  }
  h2 {
    margin: 0;
    font-size: 14px;
  }
  .loudness {
    margin-left: auto;
    display: flex;
    gap: 12px;
    font-variant-numeric: tabular-nums;
  }
  .strips {
    display: flex;
    gap: 4px;
    padding: 6px;
    overflow: auto;
    align-items: stretch;
    flex: 1 0 var(--strips-min);
    min-height: var(--strips-min);
  }
  .panel-handle {
    flex: none;
    height: 6px;
    margin-bottom: -6px;
    position: relative;
    z-index: 5;
    cursor: ns-resize;
    touch-action: none;
  }
  .panel-handle:hover,
  .panel-handle:focus-visible {
    background: color-mix(in srgb, var(--accent) 50%, transparent);
    outline: none;
  }
  .panel {
    flex: none;
    box-sizing: border-box;
    border-top: 1px solid var(--border);
    background: var(--panel);
    overflow: auto;
    padding: 6px;
  }
  .panel-head {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }
</style>
