<script lang="ts">
  import { clearPad, loadPad, nativeSamplerDialogs, type SamplerDialogs, type SamplerLoader } from "./actions";
  import { samplerState, unsupportedVersion } from "./state";
  import { samplerLoad } from "../../ipc/commands";
  import { DRUM_PADS } from "../../stepseq/grid";
  import type { Device, SamplerLoad, SamplerLoadReply } from "../../ipc/types";

  /** The 16 pads of a drum machine: load a sample onto one or clear it, each on its own. */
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
  const pads = $derived(
    Array.from({ length: DRUM_PADS }, (_, pad) => {
      const loaded = program?.source.kind === "drum" ? program.source.pads.find((p) => p.pad === pad) : undefined;
      const sample = loaded && program?.samples.find((s) => s.path === loaded.path);
      return { pad, loaded, missing: sample ? missingMedia.has(sample.media) : false };
    }),
  );

  let busy = $state(false);
  let error = $state<string | null>(null);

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
</script>

<div class="drum" aria-label="Drum pads">
  {#if newer !== null}
    <p class="error" role="alert">Unsupported program version {newer}: it was saved by a newer OpenWave.</p>
  {/if}
  <ul>
    {#each pads as { pad, loaded, missing } (pad)}
      <li>
        <button type="button" disabled={busy} aria-label="Load pad {pad + 1}"
          onclick={() => act(() => loadPad(device.id, pad, dialogs, load))}>{pad + 1}</button>
        <span class:missing>{loaded ? loaded.name : "empty"}{missing ? " (file missing)" : ""}</span>
        {#if loaded}
          <button type="button" disabled={busy} aria-label="Clear pad {pad + 1}"
            onclick={() => act(() => clearPad(device.id, pad, load))}>&times;</button>
        {/if}
      </li>
    {/each}
  </ul>
  {#if error}
    <p class="error" role="alert">{error}</p>
  {/if}
</div>

<style>
  .drum {
    margin: 0 0 8px;
    font-size: 12px;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  li {
    display: grid;
    grid-template-columns: 30px 1fr auto;
    align-items: center;
    gap: 4px;
  }
  span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  p {
    margin: 0;
  }
  .missing,
  .error {
    color: var(--danger, #d55);
  }
</style>
