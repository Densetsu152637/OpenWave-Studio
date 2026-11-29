<script lang="ts">
  import {
    MAX_DB,
    MAX_SEND_DB,
    MIN_DB,
    MIN_SEND_DB,
    changeSend,
    dbLabel,
    levelDb,
    meterFraction,
    outputValue,
    panLabel,
    parseOutput,
    parseSource,
    readout,
    sendTargets,
    setSendsCommand,
    setSidechainCommand,
    sidechainSources,
    snapPan,
    sourceValue,
    withSend,
    withoutSend,
    type MixerColumn,
  } from "./mixer";
  import { applyEdit, effectiveSettings, reconcilePending, settleEdit, type Pending } from "./pending";
  import type { StripRecorder } from "../automation/touch";
  import { descriptorFor } from "../devices/params";
  import { removeInsertCommand, toggleBypassCommand } from "../devices/chain";
  import type { MirrorProject } from "../stores/apply";
  import type {
    Device,
    DeviceDescriptor,
    EditCommand,
    MixerRef,
    StripSettings,
  } from "../ipc/types";

  /**
   * One channel strip of the mixer view: insert slots (with a sidechain source selector for
   * devices that take a key), sends with pre/post-fader taps, output routing, pan, mute, solo,
   * solo-safe and polarity, the fader and a peak/RMS meter. It edits nothing itself: every change
   * is an `EditCommand` handed to `onEdit`.
   */
  let {
    column,
    project,
    descriptors,
    meter,
    shownDevice,
    onEdit,
    onAddInsert,
    onShowDevice,
    recorder = null,
  }: {
    column: MixerColumn;
    project: MirrorProject;
    descriptors: readonly DeviceDescriptor[];
    /** Held peak and latest RMS per channel, linear. */
    meter: { peak: [number, number]; rms: [number, number] } | null;
    /** The device whose panel is open, if any. */
    shownDevice: number | null;
    /** Resolves to false when the edit was refused. */
    onEdit: (command: EditCommand) => void | Promise<boolean | void>;
    onAddInsert: (descriptor: DeviceDescriptor) => void;
    onShowDevice: (device: Device) => void;
    /**
     * Automation recording for the fader and pan (see `$lib/automation/touch`): while it is
     * `active` (playing, strip in touch, latch or write mode) a drag is a touch whose values are
     * recorded; `change` resolves false when the backend did not record, and the value is then
     * an ordinary edit.
     */
    recorder?: StripRecorder | null;
  } = $props();

  /** Fader or pan moved: a recording touch while the recorder is active, the edit otherwise. */
  function control(param: "gain" | "pan", value: number, done: boolean) {
    const change = param === "gain" ? { gain_db: value } : { pan: value };
    if (!recorder?.active()) {
      if (done) set(change);
      return;
    }
    void recorder.change(param, value).then((recorded) => {
      if (!done) return;
      void recorder?.release(param);
      if (!recorded) set(change);
    });
  }

  /** Fields changed here that the project mirror does not show yet, so quick edits compose. */
  let pending = $state.raw<Pending>({});
  const mirror = $derived(column.strip.settings);
  const settings = $derived(effectiveSettings(mirror, pending));
  $effect(() => {
    const next = reconcilePending(pending, mirror);
    if (next !== pending) pending = next;
  });
  const isMaster = $derived(column.kind === "master");
  const inserts = $derived(
    column.strip.inserts
      .map((id) => project.devices.get(id))
      .filter((d): d is Device => d !== undefined),
  );
  const instrument = $derived(
    column.kind === "track"
      ? project.tracks.find((t) => t.id === (column.ref as { track: number }).track)?.instrument
      : null,
  );
  const instrumentDevice = $derived(instrument == null ? undefined : project.devices.get(instrument));
  const effects = $derived(descriptors.filter((d) => !d.instrument));
  const destinations = $derived(sendTargets(project, column.ref));
  const busName = (id: number) => project.buses.find((b) => b.id === id)?.name ?? `Bus ${id}`;

  let fading = $state<number | null>(null);
  let panning = $state<number | null>(null);
  let sendSliding = $state<{ index: number; value: number } | null>(null);
  const gain = $derived(fading ?? settings.gain_db);
  const pan = $derived(panning ?? settings.pan);

  const set = (change: Partial<StripSettings>) => {
    const edit = applyEdit(column.ref, mirror, pending, change);
    pending = edit.pending;
    void Promise.resolve(onEdit(edit.command)).then(
      (ok) => (pending = settleEdit(pending, change, mirror, ok !== false)),
      () => (pending = settleEdit(pending, change, mirror, false)),
    );
  };
  const keyed = (device: Device) => descriptorFor(descriptors, device)?.sidechain === true;
  const sourceName = (source: MixerRef) => {
    if (source === "master") return "Master";
    if ("track" in source) return project.tracks.find((t) => t.id === source.track)?.name ?? "";
    return busName(source.bus);
  };

  const peakDb = $derived(meter ? [levelDb(meter.peak[0]), levelDb(meter.peak[1])] : [-Infinity, -Infinity]);
  const rmsDb = $derived(meter ? [levelDb(meter.rms[0]), levelDb(meter.rms[1])] : [-Infinity, -Infinity]);
</script>

<article
  class="strip"
  class:master={isMaster}
  aria-label="{column.name} strip"
  data-strip={column.key}
>
  <header style="border-top-color: #{column.color.toString(16).padStart(6, '0')}">
    <span class="name" title={column.name}>{column.name}</span>
    {#if column.kind === "bus"}
      <span class="kind" title="Strips routed into this bus">
        {column.members > 0 ? `Group · ${column.members}` : "Bus"}
      </span>
    {/if}
  </header>

  <section class="inserts" aria-label="Inserts">
    {#if instrumentDevice}
      <div class="slot instrument">
        <button
          type="button"
          class="device"
          class:shown={instrumentDevice.id === shownDevice}
          title="Show {instrumentDevice.name}"
          onclick={() => onShowDevice(instrumentDevice)}>{instrumentDevice.name}</button
        >
      </div>
    {/if}
    {#each inserts as device (device.id)}
      <div class="slot" class:bypassed={!device.enabled}>
        <button
          type="button"
          class="device"
          class:shown={device.id === shownDevice}
          title="Show {device.name}"
          onclick={() => onShowDevice(device)}>{device.name}</button
        >
        <button
          type="button"
          class="tiny"
          class:on={!device.enabled}
          aria-pressed={!device.enabled}
          aria-label="Bypass {device.name}"
          title="Bypass"
          onclick={() => onEdit(toggleBypassCommand(device))}>B</button
        >
        <button
          type="button"
          class="tiny"
          aria-label="Remove {device.name}"
          title="Remove"
          onclick={() => onEdit(removeInsertCommand(device))}>&times;</button
        >
        {#if keyed(device)}
          <select
            class="key"
            aria-label="Sidechain source for {device.name}"
            title="Sidechain key (taken before the source's fader)"
            value={sourceValue(device.sidechain)}
            onchange={(event) =>
              onEdit(setSidechainCommand(device, parseSource(event.currentTarget.value)))}
          >
            <option value="">No key</option>
            {#each sidechainSources(project, column.ref, device) as source (source.key)}
              <option value={source.key}>Key: {source.name}</option>
            {/each}
          </select>
          {#if device.sidechain}
            <span class="keyed" title="Keyed from {sourceName(device.sidechain)}">SC</span>
          {/if}
        {/if}
      </div>
    {/each}
    <select
      class="add"
      aria-label="Add insert to {column.name}"
      value=""
      onchange={(event) => {
        const kind = event.currentTarget.value;
        event.currentTarget.value = "";
        const descriptor = effects.find((d) => d.kind === kind);
        if (descriptor) onAddInsert(descriptor);
      }}
    >
      <option value="">+ Insert</option>
      {#each effects as effect (effect.kind)}
        <option value={effect.kind}>{effect.name}</option>
      {/each}
    </select>
  </section>

  {#if !isMaster}
    <section class="sends" aria-label="Sends">
      {#each column.strip.sends as send, index (index)}
        {@const level = sendSliding?.index === index ? sendSliding.value : send.level_db}
        <div class="send">
          <span class="target" title={busName(send.target)}>{busName(send.target)}</span>
          <button
            type="button"
            class="tiny"
            class:on={send.pre_fader}
            aria-pressed={send.pre_fader}
            aria-label="Send to {busName(send.target)} pre-fader"
            title={send.pre_fader ? "Pre-fader (click for post)" : "Post-fader (click for pre)"}
            onclick={() =>
              onEdit(
                setSendsCommand(
                  column.ref,
                  changeSend(column.strip.sends, index, { pre_fader: !send.pre_fader }),
                ),
              )}>{send.pre_fader ? "Pre" : "Post"}</button
          >
          <button
            type="button"
            class="tiny"
            aria-label="Remove send to {busName(send.target)}"
            title="Remove"
            onclick={() => onEdit(setSendsCommand(column.ref, withoutSend(column.strip.sends, index)))}
            >&times;</button
          >
          <input
            type="range"
            aria-label="Send level to {busName(send.target)}"
            title={dbLabel(level, MIN_SEND_DB)}
            min={MIN_SEND_DB}
            max={MAX_SEND_DB}
            step="0.1"
            value={level}
            oninput={(event) => (sendSliding = { index, value: event.currentTarget.valueAsNumber })}
            onchange={(event) => {
              sendSliding = null;
              onEdit(
                setSendsCommand(
                  column.ref,
                  changeSend(column.strip.sends, index, {
                    level_db: event.currentTarget.valueAsNumber,
                  }),
                ),
              );
            }}
          />
        </div>
      {/each}
      {#if destinations.length > 0}
        <select
          class="add"
          aria-label="Add send from {column.name}"
          value=""
          onchange={(event) => {
            const target = Number(event.currentTarget.value);
            event.currentTarget.value = "";
            if (Number.isSafeInteger(target) && target > 0)
              onEdit(setSendsCommand(column.ref, withSend(column.strip.sends, target)));
          }}
        >
          <option value="">+ Send</option>
          {#each destinations as bus (bus.id)}
            <option value={String(bus.id)}>{bus.name}</option>
          {/each}
        </select>
      {/if}
    </section>

    <select
      class="output"
      aria-label="Output of {column.name}"
      title="Output"
      value={outputValue(settings.output)}
      onchange={(event) => {
        const output = parseOutput(event.currentTarget.value);
        if (output !== null) set({ output });
      }}
    >
      <option value="master">→ Master</option>
      {#each destinations as bus (bus.id)}
        <option value={String(bus.id)}>→ {bus.name}</option>
      {/each}
    </select>
  {:else}
    <!-- The master has no sends or output; blank rows keep its fader level with the others. -->
    <div class="sends" aria-hidden="true"></div>
    <div class="output"></div>
  {/if}

  <div class="pan">
    <input
      type="range"
      aria-label="Pan of {column.name}"
      title="Pan (double-click to centre)"
      min="-1"
      max="1"
      step="0.01"
      value={pan}
      oninput={(event) => {
        panning = event.currentTarget.valueAsNumber;
        control("pan", panning, false);
      }}
      onchange={(event) => {
        const next = snapPan(event.currentTarget.valueAsNumber);
        panning = null;
        control("pan", next, true);
      }}
      ondblclick={() => control("pan", 0, true)}
    />
    <span class="value">{panLabel(pan)}</span>
  </div>

  <div class="buttons">
    <button
      type="button"
      class="toggle mute"
      class:on={settings.mute}
      aria-pressed={settings.mute}
      aria-label="Mute {column.name}"
      title="Mute"
      onclick={() => set({ mute: !settings.mute })}>M</button
    >
    {#if !isMaster}
      <button
        type="button"
        class="toggle solo"
        class:on={settings.solo}
        aria-pressed={settings.solo}
        aria-label="Solo {column.name}"
        title="Solo"
        onclick={() => set({ solo: !settings.solo })}>S</button
      >
      <button
        type="button"
        class="toggle safe"
        class:on={settings.solo_safe}
        aria-pressed={settings.solo_safe}
        aria-label="Solo-safe {column.name}"
        title="Solo-safe: never silenced by another strip's solo"
        onclick={() => set({ solo_safe: !settings.solo_safe })}>SS</button
      >
    {/if}
    <button
      type="button"
      class="toggle phase"
      class:on={settings.invert_phase}
      aria-pressed={settings.invert_phase}
      aria-label="Invert polarity of {column.name}"
      title="Invert polarity"
      onclick={() => set({ invert_phase: !settings.invert_phase })}>Ø</button
    >
  </div>

  <div class="fader-row">
    <input
      class="fader"
      type="range"
      aria-label="Fader of {column.name}"
      title="Fader (double-click for 0 dB)"
      min={MIN_DB}
      max={MAX_DB}
      step="0.1"
      value={gain}
      oninput={(event) => {
        fading = event.currentTarget.valueAsNumber;
        control("gain", fading, false);
      }}
      onchange={(event) => {
        fading = null;
        control("gain", event.currentTarget.valueAsNumber, true);
      }}
      ondblclick={() => control("gain", 0, true)}
    />
    <div class="meter" role="meter" aria-label="Level of {column.name}" aria-valuemin={-60} aria-valuemax={0} aria-valuenow={Math.max(-60, Math.min(0, peakDb[0]))}>
      {#each [0, 1] as channel (channel)}
        <div class="bar">
          <div class="rms" style="height: {meterFraction(rmsDb[channel]) * 100}%"></div>
          <div
            class="peak"
            class:clip={peakDb[channel] >= 0}
            style="bottom: {meterFraction(peakDb[channel]) * 100}%"
          ></div>
        </div>
      {/each}
    </div>
  </div>
  <div class="readouts">
    <span class="db" title="Fader">{dbLabel(gain)}</span>
    <span class="pk" title="Peak">{readout(Math.max(peakDb[0], peakDb[1]), "pk")}</span>
  </div>
</article>

<style>
  .strip {
    display: flex;
    flex-direction: column;
    box-sizing: border-box;
    align-self: stretch;
    min-height: var(--strip-min); /* row sizes come from layout.ts via the view */
    gap: var(--strip-gap);
    width: 132px;
    min-width: 132px;
    padding: 4px;
    background: var(--panel);
    border: 1px solid var(--border);
    border-radius: 4px;
    font-size: 11px;
  }
  .strip.master {
    background: var(--panel-2);
  }
  header {
    display: flex;
    flex-direction: column;
    border-top: 3px solid var(--border);
    padding-top: 2px;
    box-sizing: border-box;
    flex: none;
    height: var(--row-header);
    overflow: hidden;
  }
  .name {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .kind {
    color: var(--muted);
  }
  /* Fixed-height areas that scroll inside the strip, so faders line up across strips. */
  .inserts {
    height: var(--row-inserts);
  }
  .sends {
    height: var(--row-sends);
  }
  .inserts,
  .sends {
    display: flex;
    flex-direction: column;
    flex: none;
    gap: 2px;
    overflow-x: hidden;
    overflow-y: auto;
  }
  .slot,
  .send {
    flex: none;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 2px;
  }
  .slot.bypassed .device {
    opacity: 0.5;
    text-decoration: line-through;
  }
  .device {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: left;
  }
  .device.shown {
    outline: 1px solid var(--accent);
  }
  .tiny {
    padding: 0 4px;
    min-width: 18px;
  }
  .tiny.on,
  .toggle.on {
    background: var(--accent);
    color: var(--bg);
  }
  .toggle.solo.on {
    background: #e0c040;
  }
  .toggle.mute.on {
    background: var(--danger);
  }
  .key {
    width: 100%;
    min-width: 0;
  }
  .keyed {
    color: var(--accent);
    font-weight: 600;
  }
  .add,
  .output {
    width: 100%;
    min-width: 0;
  }
  .output {
    flex: none;
    box-sizing: border-box;
    height: var(--row-output);
  }
  .add {
    flex: none;
  }
  .target {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .send input {
    width: 100%;
  }
  .pan {
    flex: none;
    height: var(--row-pan);
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .pan input {
    flex: 1;
    min-width: 0;
  }
  .value {
    width: 30px;
    text-align: right;
    color: var(--muted);
  }
  .buttons {
    flex: none;
    height: var(--row-buttons);
    display: flex;
    gap: 2px;
  }
  .toggle {
    flex: 1;
    padding: 2px 0;
  }
  .fader-row {
    display: flex;
    justify-content: center;
    gap: 6px;
    flex: 1;
    min-height: var(--row-fader);
  }
  .fader {
    writing-mode: vertical-lr;
    direction: rtl;
    height: 100%;
    width: 24px;
  }
  .meter {
    display: flex;
    gap: 2px;
    height: 100%;
  }
  .bar {
    position: relative;
    width: 8px;
    height: 100%;
    background: var(--bg);
    border: 1px solid var(--border);
  }
  .rms {
    position: absolute;
    bottom: 0;
    left: 0;
    right: 0;
    background: #3fbf6f;
  }
  .peak {
    position: absolute;
    left: 0;
    right: 0;
    height: 2px;
    background: #e8e070;
  }
  .peak.clip {
    background: var(--danger);
  }
  .readouts {
    flex: none;
    height: var(--row-readouts);
    display: flex;
    justify-content: space-between;
    color: var(--muted);
  }
</style>
