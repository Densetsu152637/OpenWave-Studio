<script lang="ts">
  import type { Pattern } from "../ipc/types";

  /**
   * The playlist's pattern controls: a new pattern on the selected MIDI track, or another
   * instance of an existing one, at the playhead.
   */
  let {
    patterns,
    enabled,
    onNew,
    onPlace,
  }: {
    patterns: ReadonlyMap<number, Pattern>;
    /** A MIDI track is selected. */
    enabled: boolean;
    onNew: () => void;
    onPlace: (pattern: Pattern) => void;
  } = $props();

  const list = $derived([...patterns.values()].sort((a, b) => a.id - b.id));
</script>

<button type="button" disabled={!enabled} onclick={onNew}>New pattern</button>
{#if list.length > 0}
  <select
    aria-label="Place a pattern at the playhead"
    value=""
    disabled={!enabled}
    onchange={(event) => {
      const id = Number(event.currentTarget.value);
      event.currentTarget.value = "";
      const pattern = patterns.get(id);
      if (pattern) onPlace(pattern);
    }}
  >
    <option value="" disabled>Place pattern&hellip;</option>
    {#each list as pattern (pattern.id)}
      <option value={String(pattern.id)}>{pattern.name}</option>
    {/each}
  </select>
{/if}
