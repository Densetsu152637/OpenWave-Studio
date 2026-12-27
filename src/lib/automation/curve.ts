import type { AutomationPoint, CurveShape } from "../ipc/types";

/**
 * The automation curve, exactly as `ow_model::automation` evaluates it (the engine plays what the
 * lane draws). Keep the two in step: `curve.test.ts` pins the same reference values as the Rust
 * tests.
 */

/** Steepness of a `curve` segment at full tension: `(e^(k t) - 1) / (e^k - 1)`, `k = 6 curve`. */
export const CURVE_STEEPNESS = 6;
const LINEAR_EPSILON = 1e-9;

const clamp = (value: number, low: number, high: number) => Math.min(high, Math.max(low, value));

/**
 * Fraction 0..1 of the way from a segment's start value to its end value at `t` (0..1) for
 * `shape` bent by tension `curve` (-1..1).
 */
export function shapeValue(shape: CurveShape, curve: number, t: number): number {
  const at = Number.isFinite(t) ? clamp(t, 0, 1) : 0;
  const tension = Number.isFinite(curve) ? clamp(curve, -1, 1) : 0;
  switch (shape) {
    case "hold":
      return at >= 1 ? 1 : 0;
    case "curve": {
      if (Math.abs(tension) < LINEAR_EPSILON) return at;
      const k = CURVE_STEEPNESS * tension;
      return Math.expm1(k * at) / Math.expm1(k);
    }
    case "s_curve": {
      const a = 2 * Math.pow(4, tension);
      const rise = Math.pow(at, a);
      const fall = Math.pow(1 - at, a);
      return rise + fall === 0 ? at : rise / (rise + fall);
    }
  }
}

/** The value between `from` and `to` at `beat`. */
export function segmentValue(from: AutomationPoint, to: AutomationPoint, beat: number): number {
  const span = to.beat - from.beat;
  if (span <= 0) return to.value;
  return from.value + (to.value - from.value) * shapeValue(from.shape, from.curve, (beat - from.beat) / span);
}

/** Index of the first point after `beat` (points ordered by beat). */
function after(points: readonly AutomationPoint[], beat: number): number {
  let low = 0;
  let high = points.length;
  while (low < high) {
    const mid = (low + high) >> 1;
    if (points[mid].beat <= beat) low = mid + 1;
    else high = mid;
  }
  return low;
}

/** The envelope's value at `beat`, or null without points. Where two points share a beat the later wins. */
export function valueAt(points: readonly AutomationPoint[], beat: number): number | null {
  if (points.length === 0) return null;
  const next = after(points, beat);
  if (next === 0) return points[0].value;
  if (next === points.length) return points[next - 1].value;
  return segmentValue(points[next - 1], points[next], beat);
}
