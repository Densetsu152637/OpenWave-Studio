<script lang="ts">
  import { deviceReadout } from "../../ipc/commands";
  import type { DeviceReadout } from "../../ipc/types";
  import type { EffectPanelProps } from "./index";
  import {
    DEFAULT_FRAME,
    curvePath,
    dragChanges,
    eqBands,
    handlePosition,
    hitBand,
    spectrumPath,
    wheelQ,
    type ParamChange,
  } from "./eqCurve";
  import { pollReadout } from "./readout";

  /**
   * The `builtin.eq` graph: the response curve of the bands with the analyzer's spectrum behind it
   * and one draggable handle per band that is on. Dragging moves a band's frequency (left, right)
   * and, for shelves and the bell, its gain (up, down); the wheel over a handle changes its Q.
   * Edits are sent through `onParam` (the same `set_device_param` edits the sliders make) when the
   * pointer is released; meanwhile the curve follows the pointer. The generic sliders stay below.
   */
  let {
    device,
    descriptor,
    onParam,
  }: EffectPanelProps = $props();

  const frame = DEFAULT_FRAME;
  /** The band being dragged and the values it shows meanwhile. */
  let drag = $state<{ band: number; changes: ParamChange[] } | null>(null);
  let readout = $state<DeviceReadout | null>(null);

  /** The device with the drag's pending values applied, for drawing. */
  const shown = $derived.by(() => {
    if (!drag) return device;
    const params = { ...device.params };
    for (const change of drag.changes) params[change.param.id] = change.value;
    return { ...device, params };
  });
  const bands = $derived(eqBands(shown, descriptor));
  const curve = $derived(curvePath(bands, frame));
  const spectrum = $derived(
    readout?.spectrum ? spectrumPath(readout.spectrum.bandHz, readout.spectrum.levelsDb, frame) : "",
  );

  $effect(() => {
    const id = device.id;
    return pollReadout(
      () => deviceReadout(id),
      (next) => (readout = next),
    );
  });

  function local(event: PointerEvent | WheelEvent): { x: number; y: number } {
    const svg = event.currentTarget as SVGSVGElement;
    const box = svg.getBoundingClientRect();
    return {
      x: ((event.clientX - box.left) / box.width) * frame.width,
      y: ((event.clientY - box.top) / box.height) * frame.height,
    };
  }

  function down(event: PointerEvent) {
    const { x, y } = local(event);
    const band = hitBand(bands, frame, x, y);
    if (band === null) return;
    (event.currentTarget as Element).setPointerCapture(event.pointerId);
    drag = { band, changes: [] };
  }

  function move(event: PointerEvent) {
    if (!drag) return;
    const { x, y } = local(event);
    drag = { band: drag.band, changes: dragChanges(device, descriptor, drag.band, frame, x, y) };
  }

  function up() {
    if (!drag) return;
    const changes = drag.changes;
    drag = null;
    for (const change of changes) onParam(change.param, change.value);
  }

  function wheel(event: WheelEvent) {
    const { x, y } = local(event);
    const band = hitBand(bands, frame, x, y);
    if (band === null) return;
    event.preventDefault();
    const change = wheelQ(device, descriptor, band, event.deltaY);
    if (change) onParam(change.param, change.value);
  }

  const GRID_HZ = [100, 1000, 10_000];
</script>

<svg
  class="eq"
  viewBox="0 0 {frame.width} {frame.height}"
  role="application"
  aria-label="EQ curve"
  onpointerdown={down}
  onpointermove={move}
  onpointerup={up}
  onpointercancel={() => (drag = null)}
  onwheel={wheel}
>
  {#each GRID_HZ as hz (hz)}
    {@const x = (Math.log(hz / frame.minHz) / Math.log(frame.maxHz / frame.minHz)) * frame.width}
    <line class="grid" x1={x} x2={x} y1="0" y2={frame.height} />
  {/each}
  <line class="grid zero" x1="0" x2={frame.width} y1={frame.height / 2} y2={frame.height / 2} />
  {#if spectrum}
    <path class="spectrum" d={spectrum} />
  {/if}
  <path class="curve" d={curve} />
  {#each bands.filter((b) => b.on) as band (band.index)}
    {@const p = handlePosition(band, frame)}
    <g class="handle" class:active={drag?.band === band.index}>
      <circle cx={p.x} cy={p.y} r="6" />
      <text x={p.x} y={p.y + 3}>{band.index + 1}</text>
    </g>
  {/each}
</svg>

<style>
  .eq {
    display: block;
    width: 100%;
    height: auto;
    margin: 0 0 8px;
    background: var(--bg);
    border: 1px solid var(--border);
    touch-action: none;
    cursor: crosshair;
  }
  .grid {
    stroke: var(--border);
    stroke-width: 0.5;
  }
  .grid.zero {
    stroke-dasharray: 2 2;
  }
  .spectrum {
    fill: var(--muted);
    opacity: 0.25;
  }
  .curve {
    fill: none;
    stroke: var(--accent, #4aa3ff);
    stroke-width: 1.5;
  }
  .handle circle {
    fill: var(--panel);
    stroke: var(--accent, #4aa3ff);
    stroke-width: 1.5;
  }
  .handle.active circle {
    fill: var(--accent, #4aa3ff);
  }
  .handle text {
    font-size: 8px;
    text-anchor: middle;
    fill: currentColor;
    pointer-events: none;
    user-select: none;
  }
</style>
