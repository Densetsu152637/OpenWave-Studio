<script lang="ts">
  import { deviceReadout } from "../../ipc/commands";
  import type { DeviceReadout } from "../../ipc/types";
  import type { EffectPanelProps } from "./index";
  import { DEFAULT_FRAME, freqToX, spectrumPath } from "./eqCurve";
  import { pollReadout } from "./readout";

  /**
   * The `builtin.spectrum` display: band levels from 20 Hz to 20 kHz on a log axis, 0 to -90
   * dBFS. Polls `device_readout` while open; resolution and release are the generic controls
   * below.
   */
  let { device }: EffectPanelProps = $props();

  const frame = { ...DEFAULT_FRAME, height: 100 };
  let readout = $state<DeviceReadout | null>(null);
  const path = $derived(
    readout?.spectrum ? spectrumPath(readout.spectrum.bandHz, readout.spectrum.levelsDb, frame) : "",
  );

  $effect(() => {
    const id = device.id;
    return pollReadout(
      () => deviceReadout(id),
      (next) => (readout = next),
    );
  });

  const GRID_HZ = [100, 1000, 10_000];
  const GRID_DB = [-30, -60];
</script>

<svg class="spectrum" viewBox="0 0 {frame.width} {frame.height}" role="img" aria-label="Spectrum">
  {#each GRID_HZ as hz (hz)}
    <line class="grid" x1={freqToX(frame, hz)} x2={freqToX(frame, hz)} y1="0" y2={frame.height} />
  {/each}
  {#each GRID_DB as db (db)}
    <line class="grid" x1="0" x2={frame.width} y1={(-db / 90) * frame.height} y2={(-db / 90) * frame.height} />
  {/each}
  {#if path}
    <path class="level" d={path} />
  {/if}
</svg>

<style>
  .spectrum {
    display: block;
    width: 100%;
    height: auto;
    margin: 0 0 8px;
    background: var(--bg);
    border: 1px solid var(--border);
  }
  .grid {
    stroke: var(--border);
    stroke-width: 0.5;
  }
  .level {
    fill: var(--accent, #4aa3ff);
    opacity: 0.6;
  }
</style>
