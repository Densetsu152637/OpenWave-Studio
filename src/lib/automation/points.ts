import type {
  AutomationLane,
  AutomationMode,
  AutomationPoint,
  AutomationTarget,
  CurveShape,
  EditCommand,
  MixerRef,
} from "../ipc/types";

/**
 * Breakpoint edits on a lane, as pure functions of its points, and the edit commands that commit
 * them. Points stay ordered by beat, values stay in the target's range, tension in -1..1.
 */

const clamp = (value: number, low: number, high: number) => Math.min(high, Math.max(low, value));

/** A point at `beat` with `value`, starting a linear segment (a step for a switch). */
export function point(beat: number, value: number, toggle = false): AutomationPoint {
  return { beat: Math.max(0, beat), value, curve: 0, shape: toggle ? "hold" : "curve" };
}

/** `points` with a new point at `beat` (after any point at the same beat); returns its index too. */
export function addPoint(
  points: readonly AutomationPoint[],
  beat: number,
  value: number,
  range: { min: number; max: number },
  toggle = false,
): { points: AutomationPoint[]; index: number } {
  const at = Math.max(0, beat);
  const index = points.findIndex((p) => p.beat > at);
  const insert = index < 0 ? points.length : index;
  const next = [...points];
  // A new point takes the shape of the segment it splits, so the curve keeps its character.
  const shape: CurveShape = insert > 0 ? points[insert - 1].shape : toggle ? "hold" : "curve";
  next.splice(insert, 0, { beat: at, value: clamp(value, range.min, range.max), curve: 0, shape });
  return { points: next, index: insert };
}

/**
 * `points` with point `index` moved to `beat` and `value`: the beat stays between its
 * neighbours' (so the order holds), the value within the range.
 */
export function movePoint(
  points: readonly AutomationPoint[],
  index: number,
  beat: number,
  value: number,
  range: { min: number; max: number },
): AutomationPoint[] {
  if (index < 0 || index >= points.length) return [...points];
  const low = index > 0 ? points[index - 1].beat : 0;
  const high = index + 1 < points.length ? points[index + 1].beat : Number.POSITIVE_INFINITY;
  const next = [...points];
  next[index] = {
    ...points[index],
    beat: clamp(Number.isFinite(beat) ? beat : points[index].beat, low, high),
    value: clamp(Number.isFinite(value) ? value : points[index].value, range.min, range.max),
  };
  return next;
}

/** `points` without point `index`. */
export function deletePoint(points: readonly AutomationPoint[], index: number): AutomationPoint[] {
  return points.filter((_, i) => i !== index);
}

/** `points` with the tension of the segment starting at point `index` set to `curve` (clamped). */
export function setTension(points: readonly AutomationPoint[], index: number, curve: number): AutomationPoint[] {
  if (index < 0 || index >= points.length) return [...points];
  const next = [...points];
  next[index] = { ...points[index], curve: clamp(Number.isFinite(curve) ? curve : 0, -1, 1) };
  return next;
}

const SHAPES: readonly CurveShape[] = ["curve", "s_curve", "hold"];

/** `points` with the segment starting at point `index` switched to the next shape. */
export function cycleShape(points: readonly AutomationPoint[], index: number): AutomationPoint[] {
  if (index < 0 || index >= points.length) return [...points];
  const next = [...points];
  const shape = SHAPES[(SHAPES.indexOf(points[index].shape) + 1) % SHAPES.length];
  next[index] = { ...points[index], shape };
  return next;
}

/**
 * The tension after a vertical drag of `dy` pixels (down positive) that started at `start`, over
 * a lane `height` pixels tall: a full lane height moves the tension by 2 (one end to the other).
 * Dragging a rising segment down bends it toward a slow start; a falling one the other way.
 */
export function tensionFromDrag(start: number, dy: number, height: number, rising: boolean): number {
  const delta = (2 * dy) / Math.max(1, height);
  return clamp(start + (rising ? delta : -delta), -1, 1);
}

/** The index of the segment (its first point) that contains `beat`, or -1 outside the points. */
export function segmentAt(points: readonly AutomationPoint[], beat: number): number {
  for (let i = 0; i + 1 < points.length; i++) {
    if (beat >= points[i].beat && beat < points[i + 1].beat) return i;
  }
  return -1;
}

/** Replaces a lane's points. */
export function replacePointsCommand(lane: AutomationLane, points: readonly AutomationPoint[]): EditCommand {
  return { command: "replace_lane", lane: { ...lane, points: [...points] } };
}

/** Adds a lane for `target` with `points` under the new id `id`. */
export function addLaneCommand(id: number, target: AutomationTarget, points: readonly AutomationPoint[] = []): EditCommand {
  return { command: "add_lane", lane: { id, target, points: [...points], enabled: true } };
}

/** Removes a lane. */
export function removeLaneCommand(id: number): EditCommand {
  return { command: "remove_lane", id };
}

/** Switches a lane on or off. */
export function enableLaneCommand(lane: AutomationLane, enabled: boolean): EditCommand {
  return { command: "replace_lane", lane: { ...lane, enabled } };
}

/** Sets a strip's automation mode. */
export function modeCommand(target: MixerRef, mode: AutomationMode): EditCommand {
  return { command: "set_automation_mode", target, mode };
}

/** The modes in the order the selector lists them. */
export const MODES: readonly { mode: AutomationMode; label: string }[] = [
  { mode: "off", label: "Off" },
  { mode: "read", label: "Read" },
  { mode: "touch", label: "Touch" },
  { mode: "latch", label: "Latch" },
  { mode: "write", label: "Write" },
];
