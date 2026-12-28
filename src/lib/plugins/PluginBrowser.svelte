<script lang="ts">
  import { onMount } from "svelte";
  import { commandsApi } from "../arrange/edits";
  import { watchPlugins } from "../devices/descriptors";
  import { pluginsList, pluginsScan } from "../ipc/commands";
  import type { PluginScanSummary } from "../ipc/types";
  import {
    choosePlugin,
    emptyText,
    failureRows,
    filterRows,
    pluginRows,
    type EffectTarget,
    type PluginRow,
  } from "./browser";

  let {
    target,
    trackCount,
    onAdded,
    onError,
    onClose,
  }: {
    /** The chain an effect is added to; null when no track, bus or master is selected. */
    target: EffectTarget | null;
    trackCount: number;
    onAdded: (added: { trackId: number } | { deviceId: number }) => void;
    onError: (message: string) => void;
    onClose: () => void;
  } = $props();

  let summary = $state.raw<PluginScanSummary | null>(null);
  let text = $state("");
  let scanning = $state(false);
  /** An add is under way: a second click must not use the same chain position. */
  let adding = $state(false);

  const rows = $derived(summary ? pluginRows(summary) : []);
  const shown = $derived(filterRows(rows, text));
  const skipped = $derived(summary ? failureRows(summary) : []);
  const empty = $derived(summary ? emptyText(rows.length, shown.length) : "Loading…");

  async function load(fetch: () => Promise<PluginScanSummary>) {
    try {
      summary = await fetch();
    } catch (error) {
      onError(String(error));
    }
  }

  async function rescan() {
    scanning = true;
    await load(() => pluginsScan());
    scanning = false;
  }

  async function add(row: PluginRow) {
    adding = true;
    try {
      onAdded(await choosePlugin(commandsApi, row.descriptor, target, trackCount));
    } catch (error) {
      onError(String(error));
    }
    adding = false;
  }

  onMount(() => {
    let gone = false;
    let stop = () => {};
    const reload = () => void load(() => pluginsList());
    reload();
    void watchPlugins(reload).then((unlisten) => (gone ? unlisten() : (stop = unlisten)));
    return () => {
      gone = true;
      stop();
    };
  });
</script>

<section class="plugins" aria-label="Plugin browser">
  <header>
    <input type="search" aria-label="Filter plugins" placeholder="Name or vendor" bind:value={text} />
    <button type="button" onclick={rescan} disabled={scanning}>
      {scanning ? "Scanning…" : "Rescan"}
    </button>
    <span class="spacer"></span>
    <button type="button" aria-label="Close plugin browser" onclick={onClose}>&times;</button>
  </header>
  <div class="list">
    <ul>
      {#each shown as row (row.descriptor.kind)}
        <li>
          <span class="name">{row.name}</span>
          <span class="muted">{row.vendor}</span>
          <span class="muted">{row.format}</span>
          <button
            type="button"
            aria-label="Add {row.name}"
            title={row.descriptor.instrument
              ? "Add a track with this instrument"
              : "Add to the selected track, bus or master"}
            disabled={adding || (!row.descriptor.instrument && !target)}
            onclick={() => add(row)}
          >
            {row.descriptor.instrument ? "New track" : "Add"}
          </button>
        </li>
      {/each}
    </ul>
    {#if empty}
      <p class="muted">{empty}</p>
    {/if}
    {#if skipped.length > 0}
      <h3>Skipped</h3>
      <ul class="skipped">
        {#each skipped as file (file.path)}
          <li>
            <span class="path">{file.path}</span>
            <span class="muted">{file.reason}</span>
          </li>
        {/each}
      </ul>
    {/if}
  </div>
</section>

<style>
  .plugins {
    display: flex;
    flex-direction: column;
    height: 260px;
    flex: none;
    border-top: 1px solid var(--border);
    background: var(--panel);
    min-height: 0;
  }
  header {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 8px;
  }
  .spacer {
    flex: 1;
  }
  input {
    width: 200px;
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    border-top: 1px solid var(--border);
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    display: grid;
    grid-template-columns: minmax(120px, 2fr) minmax(80px, 2fr) 48px 80px;
    gap: 8px;
    align-items: center;
    padding: 2px 8px;
  }
  .skipped li {
    grid-template-columns: minmax(0, 3fr) minmax(0, 2fr);
  }
  .name,
  .path {
    overflow-wrap: anywhere;
  }
  .muted {
    color: var(--muted);
  }
  h3,
  p {
    margin: 0;
    padding: 6px 8px;
    font-size: 12px;
  }
</style>
