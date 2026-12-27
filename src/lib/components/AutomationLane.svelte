<script lang="ts">
  import type { AutomationLane, AutomationPoint } from "../ipc/types";
  import { beatToX, xToBeat, type View } from "../arrange/view";
  import { envelopePath, pointAt, valueToY, yToValue, type LaneBox } from "../automation/geometry";
  import { addPoint, cycleShape, deletePoint, movePoint, segmentAt, setTension, tensionFromDrag } from "../automation/points";
  import type { TargetOption } from "../automation/targets";

  /**
   * One automation lane under a track: the envelope of `lane` drawn over the arrangement's view,
   * edited with the pointer. Click empty space to add a point (and drag it), drag a point to move
   * it, Alt-click or right-click a point to delete it, double-click a point to change the shape of
   * the segment it starts (curve, S-curve, hold), Shift-drag a segment up or down to bend it.
   * Every gesture is one edit, committed on release. With `lane` null the row offers the
   * parameters that have no lane yet.
   */
  let {
    lane,
    option,
    options,
    view,
    width,
    height,
    headerPx,
    learning,
    onCreate,
    onCommit,
    onRemove,
    onEnable,
    onLearn,
  }: {
    lane: AutomationLane | null;
    /** The lane's parameter (null for the add row, or a target that is gone). */
    option: TargetOption | null;
    /** Parameters that can get a lane (the add row's choices). */
    options: readonly TargetOption[];
    view: View;
    width: number;
    height: number;
    headerPx: number;
    /** MIDI learn is armed for this lane's target. */
    learning: boolean;
    onCreate: (option: TargetOption) => void;
    onCommit: (points: AutomationPoint[]) => void;
    onRemove: () => void;
    onEnable: (enabled: boolean) => void;
    onLearn: () => void;
  } = $props();

  type Drag =
    | { kind: "point"; index: number }
    | { kind: "tension"; index: number; startY: number; startCurve: number; rising: boolean };

  let draft = $state.raw<AutomationPoint[] | null>(null);
  let drag: Drag | null = null;
  let svg = $state<SVGSVGElement>();

  const range = $derived({ min: option?.min ?? 0, max: option?.max ?? 1 });
  const box = $derived<LaneBox>({ view, width, height, min: range.min, max: range.max });
  const points = $derived(draft ?? lane?.points ?? []);
  const path = $derived(envelopePath(points, box));
  const visible = $derived(
    points
      .map((p, index) => ({ p, index, x: beatToX(view, p.beat) }))
      .filter(({ x }) => x >= -8 && x <= width + 8),
  );

  function local(event: PointerEvent | MouseEvent): { x: number; y: number } {
    const rect = svg?.getBoundingClientRect();
    return { x: event.clientX - (rect?.left ?? 0), y: event.clientY - (rect?.top ?? 0) };
  }

  function onDown(event: PointerEvent) {
    if (!lane || !option) return;
    const { x, y } = local(event);
    const current = lane.points;
    const hit = pointAt(current, x, y, box);
    if (hit >= 0 && (event.altKey || event.button === 2)) {
      event.preventDefault();
      onCommit(deletePoint(current, hit));
      return;
    }
    if (event.button !== 0) return;
    (event.currentTarget as Element).setPointerCapture?.(event.pointerId);
    if (hit >= 0) {
      drag = { kind: "point", index: hit };
      draft = current;
      return;
    }
    const beat = xToBeat(view, x);
    const segment = segmentAt(current, beat);
    if (event.shiftKey && segment >= 0) {
      drag = {
        kind: "tension",
        index: segment,
        startY: y,
        startCurve: current[segment].curve,
        rising: current[segment + 1].value >= current[segment].value,
      };
      draft = current;
      return;
    }
    const added = addPoint(current, beat, yToValue(y, box), range, option.toggle);
    draft = added.points;
    drag = { kind: "point", index: added.index };
  }

  function onMove(event: PointerEvent) {
    if (!drag || !draft) return;
    const { x, y } = local(event);
    if (drag.kind === "point") {
      draft = movePoint(draft, drag.index, xToBeat(view, x), yToValue(y, box), range);
    } else {
      draft = setTension(draft, drag.index, tensionFromDrag(drag.startCurve, y - drag.startY, height, drag.rising));
    }
  }

  function onUp() {
    if (drag && draft && draft !== lane?.points) onCommit(draft);
    drag = null;
    draft = null;
  }

  function onDouble(event: MouseEvent) {
    if (!lane) return;
    const { x, y } = local(event);
    const hit = pointAt(lane.points, x, y, box);
    if (hit >= 0) onCommit(cycleShape(lane.points, hit));
  }

  function choose(event: Event) {
    const key = (event.currentTarget as HTMLSelectElement).value;
    const chosen = options.find((o) => o.key === key);
    if (chosen) onCreate(chosen);
    (event.currentTarget as HTMLSelectElement).value = "";
  }
</script>

<div class="auto-row" style:height="{height}px">
  <div class="auto-head" style:width="{headerPx}px">
    {#if lane}
      <input
        type="checkbox"
        checked={lane.enabled}
        title="Play this lane"
        aria-label="Play this lane"
        onchange={(e) => onEnable((e.currentTarget as HTMLInputElement).checked)}
      />
      <span class="label" title={option?.label ?? "Missing parameter"}>{option?.label ?? "Missing parameter"}</span>
      <button type="button" class:on={learning} title="MIDI learn: move a controller to map it" onclick={onLearn}>
        Learn
      </button>
      <button type="button" title="Delete lane" aria-label="Delete lane" onclick={onRemove}>&times;</button>
    {:else}
      <select aria-label="Add an automation lane" onchange={choose}>
        <option value="">+ Add lane…</option>
        {#each options as choice (choice.key)}
          <option value={choice.key}>{choice.label}</option>
        {/each}
      </select>
    {/if}
  </div>
  <svg
    bind:this={svg}
    class="auto-lane"
    class:disabled={lane !== null && !lane.enabled}
    {width}
    {height}
    role="application"
    aria-label={option ? `Automation of ${option.label}` : "New automation lane"}
    onpointerdown={onDown}
    onpointermove={onMove}
    onpointerup={onUp}
    onpointercancel={onUp}
    ondblclick={onDouble}
    oncontextmenu={(e) => e.preventDefault()}
  >
    {#if lane}
      <path d={path} class="curve" />
      {#each visible as { p, index, x } (index)}
        <circle cx={x} cy={valueToY(p.value, box)} r="3.5" class="point" class:hold={p.shape === "hold"} />
      {/each}
    {/if}
  </svg>
</div>

<style>
  .auto-row {
    display: flex;
    /* The border is inside the row's height, so rows stack at exactly the layout's offsets. */
    box-sizing: border-box;
    border-bottom: 1px solid var(--border, #2a2a2a);
    background: var(--surface-2, #1b1b1f);
  }
  .auto-head {
    flex: none;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 0 6px;
    box-sizing: border-box;
    font-size: 11px;
    overflow: hidden;
  }
  .label {
    flex: 1;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .auto-head button {
    font-size: 10px;
    padding: 1px 4px;
  }
  .auto-head button.on {
    background: var(--accent, #d9822b);
    color: #000;
  }
  .auto-head select {
    width: 100%;
    font-size: 11px;
  }
  .auto-lane {
    display: block;
    touch-action: none;
    cursor: crosshair;
  }
  .auto-lane.disabled {
    opacity: 0.45;
  }
  .curve {
    fill: none;
    stroke: var(--accent, #d9822b);
    stroke-width: 1.5;
  }
  .point {
    fill: var(--accent, #d9822b);
    stroke: #000;
    stroke-width: 1;
  }
  .point.hold {
    fill: #fff;
  }
</style>
