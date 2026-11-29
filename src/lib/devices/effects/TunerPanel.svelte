<script lang="ts">
  import { deviceReadout } from "../../ipc/commands";
  import type { DeviceReadout } from "../../ipc/types";
  import type { EffectPanelProps } from "./index";
  import { pollReadout, tunerView } from "./readout";

  /**
   * The `builtin.tuner` readout: the note it hears, a needle from 50 cents flat to 50 cents sharp
   * and the frequency. Polls `device_readout` while open; the reference pitch and output mute are
   * the generic controls below.
   */
  let { device }: EffectPanelProps = $props();

  let readout = $state<DeviceReadout | null>(null);
  const view = $derived(tunerView(readout?.tuner));

  $effect(() => {
    const id = device.id;
    return pollReadout(
      () => deviceReadout(id),
      (next) => (readout = next),
    );
  });
</script>

<div class="tuner" class:tuned={view.inTune} aria-label="Tuner" role="status">
  <div class="note">{view.note}</div>
  <div class="meter">
    <div class="centre"></div>
    {#if view.detected}
      <div class="needle" style="left: {view.needle * 100}%"></div>
    {/if}
  </div>
  <div class="detail">
    <span>{view.cents}{view.detected ? " ct" : "no signal"}</span>
    <span>{view.frequency}</span>
  </div>
</div>

<style>
  .tuner {
    margin: 0 0 8px;
    padding: 6px;
    border: 1px solid var(--border);
    background: var(--bg);
    text-align: center;
  }
  .note {
    font-size: 28px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .tuned .note {
    color: var(--ok, #3fb950);
  }
  .meter {
    position: relative;
    height: 10px;
    margin: 4px 0;
    border-bottom: 1px solid var(--border);
  }
  .centre {
    position: absolute;
    left: 50%;
    top: 0;
    bottom: 0;
    border-left: 1px solid var(--muted);
  }
  .needle {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 3px;
    margin-left: -1px;
    background: var(--accent, #4aa3ff);
  }
  .detail {
    display: flex;
    justify-content: space-between;
    font-size: 11px;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }
</style>
