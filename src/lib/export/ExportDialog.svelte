<script lang="ts">
  import { DEFAULT_CHOICE, FORMATS, SCOPES, runExport, type ExportChoice } from "./export";
  import type { ExportDialogs, ExportOps } from "./export";
  import { selectedSpan } from "./selection";

  let {
    name,
    hasLoop,
    barStart,
    ops,
    dialogs,
    onDone,
    onClose,
  }: {
    /** The project's name, the default file name. */
    name: string;
    hasLoop: boolean;
    /** The beat a bar (index from 0) starts at. */
    barStart: (bar: number) => number;
    ops: ExportOps;
    dialogs: ExportDialogs;
    /** Called with a message once files are written. */
    onDone: (message: string) => void;
    onClose: () => void;
  } = $props();

  let choice = $state<ExportChoice>({ ...DEFAULT_CHOICE });
  let busy = $state(false);
  let error = $state<string | null>(null);
  const midi = $derived(choice.format === "midi");

  async function start() {
    busy = true;
    error = null;
    try {
      const files = await runExport(choice, name, ops, dialogs, barStart);
      if (files) {
        onDone(files.length === 1 ? `Exported ${files[0]}` : `Exported ${files.length} files`);
        onClose();
      }
    } catch (failure) {
      error = String(failure);
    } finally {
      busy = false;
    }
  }
</script>

<svelte:window onkeydown={(event) => event.key === "Escape" && !busy && onClose()} />

<div class="backdrop">
  <div class="dialog" role="dialog" aria-modal="true" aria-label="Export">
    <h2>Export</h2>
    <label>
      Format
      <select bind:value={choice.format}>
        {#each FORMATS as format (format.id)}
          <option value={format.id}>{format.label}</option>
        {/each}
      </select>
    </label>
    <label>
      What
      <select bind:value={choice.scope} disabled={midi}>
        {#each SCOPES as scope (scope.id)}
          <option value={scope.id} disabled={scope.id === "loop" && !hasLoop}>{scope.label}</option>
        {/each}
      </select>
    </label>
    {#if choice.scope === "selection" && !midi && $selectedSpan}
      <p class="note">Exports from the first selected clip to the end of the last one.</p>
    {:else if choice.scope === "selection" && !midi}
      <div class="bars">
        <label>From bar <input type="number" min="1" step="1" bind:value={choice.fromBar} /></label>
        <label>To bar <input type="number" min="1" step="1" bind:value={choice.toBar} /></label>
      </div>
    {/if}
    <label class="check">
      <input type="checkbox" bind:checked={choice.normalize} disabled={midi} />
      Normalise to -14 LUFS
    </label>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="buttons">
      <button type="button" onclick={onClose} disabled={busy}>Cancel</button>
      <button type="button" onclick={start} disabled={busy}>{busy ? "Exporting…" : "Export…"}</button>
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 30;
    display: grid;
    place-items: center;
    background: rgb(0 0 0 / 0.4);
  }
  .dialog {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 320px;
    padding: 16px 20px;
    background: var(--panel);
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  h2 {
    margin: 0;
    font-size: 1.1rem;
  }
  label {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 10px;
  }
  .check {
    justify-content: flex-start;
  }
  .note {
    margin: 0;
  }
  .bars {
    display: flex;
    gap: 16px;
  }
  .bars input {
    width: 70px;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
  .error {
    margin: 0;
    color: var(--danger);
  }
</style>
