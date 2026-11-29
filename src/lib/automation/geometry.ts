import type { AutomationPoint } from "../ipc/types";
import { beatToX, xToBeat, type View } from "../arrange/view";
import { valueAt } from "./curve";

/**
 * Where a lane's points and curve are drawn: value to y (top is the range's maximum), the SVG
 * path of the envelope over the visible beats, and which point a pointer is on.
 */

/** Pixels around a point that grab it. */
export const POINT_HIT_PX = 6;

export interface LaneBox {
  view: View;
  width: number;
  height: number;
  min: number;
  max: number;
}

/** The y of `value` in a lane (the range's top at 0, bottom at `height`), with a 3 px margin. */
export function valueToY(value: number, box: LaneBox): number {
  const span = box.max - box.min;
  const t = span > 0 ? (value - box.min) / span : 0.5;
  const margin = 3;
  return margin + (1 - Math.min(1, Math.max(0, t))) * (box.height - 2 * margin);
}

/** The value at `y` in a lane (inverse of {@link valueToY}, clamped to the range). */
export function yToValue(y: number, box: LaneBox): number {
  const margin = 3;
  const t = 1 - (y - margin) / Math.max(1, box.height - 2 * margin);
  return box.min + Math.min(1, Math.max(0, t)) * (box.max - box.min);
}

/**
 * The SVG path of the envelope across the lane: sampled every `step` pixels (and exactly at each
 * visible point, so steps and corners are sharp). Empty without points.
 */
export function envelopePath(points: readonly AutomationPoint[], box: LaneBox, step = 3): string {
  if (points.length === 0) return "";
  const xs = new Set<number>();
  for (let x = 0; x <= box.width; x += step) xs.add(x);
  xs.add(box.width);
  for (const p of points) {
    const x = beatToX(box.view, p.beat);
    // Each visible point is sampled on both sides, so a step at it is vertical.
    if (x >= 0 && x <= box.width) xs.add(x);
  }
  const sorted = [...xs].sort((a, b) => a - b);
  let d = "";
  for (const x of sorted) {
    const beat = xToBeat(box.view, x);
    const before = valueAt(points, beat - 1e-9) ?? 0;
    const at = valueAt(points, beat) ?? 0;
    const y0 = valueToY(before, box);
    const y1 = valueToY(at, box);
    d += d === "" ? `M${x},${y0}` : `L${x},${y0}`;
    if (y1 !== y0) d += `L${x},${y1}`;
  }
  return d;
}

/** The index of the point within {@link POINT_HIT_PX} of (`x`, `y`), the nearest one, or -1. */
export function pointAt(points: readonly AutomationPoint[], x: number, y: number, box: LaneBox): number {
  let best = -1;
  let bestDistance = POINT_HIT_PX * POINT_HIT_PX;
  points.forEach((p, index) => {
    const dx = beatToX(box.view, p.beat) - x;
    const dy = valueToY(p.value, box) - y;
    const distance = dx * dx + dy * dy;
    if (distance <= bestDistance) {
      best = index;
      bestDistance = distance;
    }
  });
  return best;
}
