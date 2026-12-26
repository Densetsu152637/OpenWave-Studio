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
  import { addStripInsert } from "../devices/chain";
  import { loadDescriptors } from "../devices/descriptors";
  import { descriptorFor, setParamCommand } from "../devices/params";
  import { commandsApi } from "../arrange/edits";
  import { pluginEditorOpen } from "../ipc/commands";
  import { meterSlot, type Loudness, type TelemetryFrame } from "../ipc/telemetry";
  import { telemetryStore } from "../stores/telemetry";
  import type { MirrorProject } from "../stores/apply";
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
  }: {
    project: MirrorProject;
    onError: (message: string) => void;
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
  const slots = $derived(
    columns.map((c) => meterSlot(project, c.ref)).filter((s): s is number => s !== null),
  );
  const shownDevice = $derived(shown === null ? undefined : project.devices.get(shown));
  const shownDescriptor = $derived(shownDevice ? descriptorFor(descriptors, shownDevice) : undefined);

  async function run(action: () => Promise<unknown>) {
    try {
      await action();
    } catch (error) {
      onError(String(error));
    }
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

<section class="mixer" aria-label="Mixer">
  <header class="bar">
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
      />
    {/each}
  </div>
  {#if shownDevice && shownDescriptor}
    <div class="panel">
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
    overflow: hidden;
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
    flex: 1;
    align-items: flex-start;
  }
  .panel {
    border-top: 1px solid var(--border);
    background: var(--panel);
    max-height: 40%;
    overflow: auto;
    padding: 6px;
  }
  .panel-head {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }
</style>
