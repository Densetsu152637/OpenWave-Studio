<script lang="ts">
  import { commandsApi, validName, type ArrangeApi } from "../arrange/edits";
  import ColorPicker from "../components/ColorPicker.svelte";
  import { makeUnique, setPatternLength } from "../playlist/patterns";
  import type { Pattern } from "../ipc/types";
  import {
    MAX_STEPS,
    MAX_STEP_PITCH,
    addChannel,
    removeChannel,
    replacePattern,
    setChannel,
    setStep,
    setStepCount,
    setSwing,
    toggleStep,
  } from "./grid";

  /**
   * The channel rack of one pattern: a row of steps per channel, the selected step's velocity,
   * probability and pitch, and the pattern's name, color, length and swing. Every change
   * replaces the pattern, so all its instances follow.
   */
  let {
    pattern,
    clip,
    instances,
    drum,
    api = commandsApi,
    onError,
    onClose,
  }: {
    pattern: Pattern;
    /** The instance that was opened: "Make unique" detaches it. */
    clip: number;
    instances: number;
    /** The track's instrument is a drum machine. */
    drum: boolean;
    api?: ArrangeApi;
    onError: (message: string) => void;
    onClose: () => void;
  } = $props();

  let selected = $state<{ channel: number; step: number } | null>(null);
  const current = $derived(
    selected ? pattern.channels[selected.channel]?.steps[selected.step] : undefined,
  );

  async function run(action: () => Promise<unknown>) {
    try {
      await action();
    } catch (error) {
      onError(String(error));
    }
  }

  const change = (next: Pattern) => next !== pattern && run(() => replacePattern(api, next));
  const number = (event: Event) => (event.currentTarget as HTMLInputElement).valueAsNumber;

  function press(channel: number, step: number, event: MouseEvent) {
    selected = { channel, step };
    // Shift selects a step to edit it without toggling it.
    if (!event.shiftKey) change(toggleStep(pattern, channel, step));
  }

  const rename = (value: string) =>
    validName(value) && value.trim() !== pattern.name && change({ ...pattern, name: value.trim() });
</script>

<section class="rack" aria-label="Channel rack">
  <header>
    <input aria-label="Pattern name" value={pattern.name} onchange={(e) => rename(e.currentTarget.value)} />
    <ColorPicker color={pattern.color} label="Pattern color" onPick={(color) => change({ ...pattern, color })} />
    <label>
      Length (beats)
      <input type="number" min="0.25" max="256" step="0.25" value={pattern.length}
        onchange={(e) => change(setPatternLength(pattern, number(e)))} />
    </label>
    <label>
      Steps
      <input type="number" min="1" max={MAX_STEPS} value={pattern.steps}
        onchange={(e) => change(setStepCount(pattern, number(e)))} />
    </label>
    <label>
      Swing
      <input type="range" min="0" max="1" step="0.01" value={pattern.swing}
        onchange={(e) => change(setSwing(pattern, number(e)))} />
    </label>
    <span>{instances} {instances === 1 ? "instance" : "instances"}</span>
    <button type="button" disabled={instances < 2} onclick={() => run(() => makeUnique(api, clip))}>
      Make unique
    </button>
    <button type="button" onclick={() => change(addChannel(pattern, drum))}>Add channel</button>
    <button type="button" aria-label="Close channel rack" onclick={onClose}>&times;</button>
  </header>

  <div class="rows">
    {#each pattern.channels as channel, c (c)}
      <div class="row" role="group" aria-label={channel.name || `Channel ${c + 1}`}>
        <input class="name" aria-label="Channel name" value={channel.name}
          onchange={(e) => validName(e.currentTarget.value) && change(setChannel(pattern, c, { name: e.currentTarget.value.trim() }))} />
        <input class="key" type="number" min="0" max="127" aria-label="Channel key" value={channel.key}
          onchange={(e) => Number.isFinite(number(e)) && change(setChannel(pattern, c, { key: number(e) }))} />
        <button type="button" aria-pressed={channel.muted} title="Mute channel"
          onclick={() => change(setChannel(pattern, c, { muted: !channel.muted }))}>M</button>
        {#each channel.steps as step, s (s)}
          <button
            type="button"
            class="step"
            class:on={step.on}
            class:beat={s % 4 === 0}
            class:past={s * pattern.step_length >= pattern.length}
            class:selected={selected?.channel === c && selected.step === s}
            aria-pressed={step.on}
            aria-label="Step {s + 1}"
            onclick={(e) => press(c, s, e)}
          ></button>
        {/each}
        <button type="button" aria-label="Remove channel"
          onclick={() => { selected = null; change(removeChannel(pattern, c)); }}>&times;</button>
      </div>
    {:else}
      <p>No channels yet. Add one, then click its steps.</p>
    {/each}
  </div>

  {#if current && selected}
    {@const at = selected}
    <div class="step-editor" role="group" aria-label="Selected step">
      <span>Step {at.step + 1}</span>
      <label>
        Velocity
        <input type="number" min="1" max="127" value={current.velocity}
          onchange={(e) => Number.isFinite(number(e)) && change(setStep(pattern, at.channel, at.step, { velocity: number(e) }))} />
      </label>
      <label>
        Probability (%)
        <input type="number" min="0" max="100" value={Math.round(current.probability * 100)}
          onchange={(e) => Number.isFinite(number(e)) && change(setStep(pattern, at.channel, at.step, { probability: number(e) / 100 }))} />
      </label>
      <label title={drum ? "A drum pad is chosen by its key; tune the pad in the drum machine." : ""}>
        Pitch (semitones)
        <input type="number" min={-MAX_STEP_PITCH} max={MAX_STEP_PITCH} value={current.pitch} disabled={drum}
          onchange={(e) => change(setStep(pattern, at.channel, at.step, { pitch: number(e) }))} />
      </label>
    </div>
  {/if}
</section>

<style>
  .rack {
    flex: 1;
    min-width: 0;
    overflow: auto;
    padding: 4px 8px;
    font-size: 12px;
  }
  header,
  .step-editor {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin: 0 0 6px;
  }
  input[type="number"] {
    width: 56px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 2px;
    margin-bottom: 2px;
  }
  .row .name {
    width: 90px;
  }
  .step {
    width: 18px;
    height: 22px;
    flex: none;
    padding: 0;
    border: 1px solid var(--border);
    background: var(--panel);
    cursor: pointer;
  }
  .step.beat {
    background: var(--panel-2);
  }
  .step.on {
    background: var(--accent, #4aa3ff);
  }
  .step.past {
    opacity: 0.35;
  }
  .step.selected {
    outline: 2px solid currentColor;
  }
</style>
