<script lang="ts">
  import { clearProgram, loadSample, loadSfz, nativeSamplerDialogs } from "./actions";
  import type { SamplerDialogs, SamplerLoader } from "./actions";
  import { samplerState, summarize, unsupportedVersion } from "./state";
  import { samplerLoad } from "../../ipc/commands";
  import type { Device, SamplerLoad, SamplerLoadReply } from "../../ipc/types";

  /**
   * The program part of a sampler's panel: load an SFZ instrument or a single sample, clear it,
   * and see what the program maps (zones, key range, samples, the ones that are missing, what
   * the SFZ reader skipped). The program itself lives in the device's state; this panel shows
   * it from the mirrored project and changes it only through `sampler_load`.
   */
  let {
    device,
    missingMedia = new Set<number>(),
    dialogs = nativeSamplerDialogs,
    load = (id: number, request: SamplerLoad) => samplerLoad(id, request),
  }: {
    device: Device;
    missingMedia?: ReadonlySet<number>;
    dialogs?: SamplerDialogs;
    load?: SamplerLoader;
  } = $props();

  const program = $derived(samplerState(device));
  const newer = $derived(unsupportedVersion(device));
  const summary = $derived(program ? summarize(program, missingMedia) : null);

  let busy = $state(false);
  let error = $state<string | null>(null);
  /** The root key for "Load sample"; empty means the file's own (else middle C). */
  let rootKey = $state<number | null>(null);
  let oneShot = $state(false);

  async function act(work: () => Promise<SamplerLoadReply | null>) {
    busy = true;
    error = null;
    try {
      await work();
    } catch (cause) {
      error = cause instanceof Error ? cause.message : String(cause);
    } finally {
      busy = false;
    }
  }

  const key = () => (typeof rootKey === "number" && !Number.isNaN(rootKey) ? rootKey : null);
</script>

<div class="sampler" aria-label="Sampler program">
  <div class="buttons">
    <button type="button" disabled={busy} onclick={() => act(() => loadSfz(device.id, dialogs, load))}>
      Load SFZ…
    </button>
    <button
      type="button"
      disabled={busy}
      onclick={() => act(() => loadSample(device.id, key(), oneShot, dialogs, load))}
    >
      Load sample…
    </button>
    {#if program || newer !== null}
      <button type="button" disabled={busy} onclick={() => act(() => clearProgram(device.id, load))}>Clear</button>
    {/if}
  </div>
  <div class="options">
    <label>
      Root key
      <input type="number" min="0" max="127" placeholder="auto" aria-label="Root key" bind:value={rootKey} />
    </label>
    <label><input type="checkbox" bind:checked={oneShot} /> One-shot</label>
  </div>
  {#if busy}
    <p class="note">Loading…</p>
  {/if}
  {#if error}
    <p class="error" role="alert">{error}</p>
  {/if}
  {#if summary}
    <p class="title">{summary.title}</p>
    <p class="zones">{summary.zones}</p>
    <ul class="samples" aria-label="Samples">
      {#each summary.samples as sample, index (index)}
        <li class:missing={sample.missing}>
          {sample.name}{#if sample.missing}<span class="flag"> (file missing)</span>{/if}
        </li>
      {/each}
    </ul>
    {#if summary.notFound.length > 0}
      <p class="error">Not found: {summary.notFound.join(", ")}</p>
    {/if}
    {#if summary.warnings.length > 0}
      <details class="warnings">
        <summary>{summary.warnings.length} {summary.warnings.length === 1 ? "warning" : "warnings"}</summary>
        <ul>
          {#each summary.warnings as warning, index (index)}
            <li>{warning}</li>
          {/each}
        </ul>
      </details>
    {/if}
    {#if summary.sfz}
      <p class="note">
        This SFZ program carries its own envelopes: Attack, Decay, Sustain and Release below do not
        affect it (Tune, Fine and Gain do).
      </p>
    {/if}
  {:else if newer !== null}
    <p class="error" role="alert">
      Unsupported program version {newer}: it was saved by a newer OpenWave and does not play here.
      Load another program to replace it.
    </p>
  {:else}
    <p class="note">No program: the sampler is silent. Load an SFZ instrument or a sample.</p>
  {/if}
</div>

<style>
  .sampler {
    display: grid;
    gap: 4px;
    margin: 0 0 8px;
    font-size: 12px;
  }
  .buttons,
  .options {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
  }
  .options input[type="number"] {
    width: 56px;
  }
  p {
    margin: 0;
  }
  .title {
    font-weight: 600;
  }
  .note,
  .zones {
    color: var(--muted);
  }
  .error {
    color: var(--danger, #d55);
  }
  .samples {
    margin: 0;
    padding-left: 16px;
    max-height: 96px;
    overflow-y: auto;
  }
  .missing {
    color: var(--danger, #d55);
  }
  .warnings ul {
    margin: 0;
    padding-left: 16px;
  }
</style>
