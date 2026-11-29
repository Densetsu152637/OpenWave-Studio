import type { Device, DeviceDescriptor, ParamDescriptorDto } from "../../ipc/types";
import { clampParam, paramValue } from "../params";

/**
 * The EQ panel's model (`builtin.eq`): the response curve the bands make, where each band's handle
 * sits on the graph and what dragging a handle does. Pure functions; the panel component only draws
 * and forwards pointer events. The filter maths mirrors `crates/ow-dsp/src/effects/eq.rs` (RBJ
 * cookbook biquads), so the curve is the response the engine applies.
 */

/** Band types, in the order of each band's type choice. */
export const BAND_TYPES = ["Low cut", "Low shelf", "Bell", "High shelf", "High cut", "Notch"] as const;
export const BAND_COUNT = 8;
/** Types whose gain matters (shelves and bell). */
const GAIN_TYPES = new Set([1, 2, 3]);

export type BandRole = "on" | "type" | "freq" | "gain" | "q";

/**
 * Parameter id of `role` for the band with index `band` (0 to 7; index 0 is "Band 1"); mirrors
 * `eq::param_id` in Rust. Indices 0 to 2 keep the three-band ids (frequency, gain, Q at `3 * band`
 * plus 0, 1, 2; type and on at `9 + 2 * band` and `10 + 2 * band`), indices 3 to 7 use
 * `15 + 5 * (band - 3)` plus 0 on, 1 type, 2 frequency, 3 gain, 4 Q.
 */
export function bandParamId(band: number, role: BandRole): number {
  if (band < 3) {
    switch (role) {
      case "freq":
        return band * 3;
      case "gain":
        return band * 3 + 1;
      case "q":
        return band * 3 + 2;
      case "type":
        return 9 + band * 2;
      case "on":
        return 10 + band * 2;
    }
  }
  const base = 15 + 5 * (band - 3);
  return base + ["on", "type", "freq", "gain", "q"].indexOf(role);
}

/** One band as the panel sees it. */
export interface EqBand {
  index: number;
  on: boolean;
  type: number;
  freq: number;
  gain: number;
  q: number;
  /** Whether dragging changes the gain (shelves and bell) or only the frequency. */
  usesGain: boolean;
}

function param(descriptor: Pick<DeviceDescriptor, "params">, id: number): ParamDescriptorDto | undefined {
  return descriptor.params.find((p) => p.id === id);
}

/** The bands of `device`, from its values (or the descriptor's defaults). */
export function eqBands(device: Pick<Device, "params">, descriptor: Pick<DeviceDescriptor, "params">): EqBand[] {
  const value = (band: number, role: BandRole) => {
    const p = param(descriptor, bandParamId(band, role));
    return p ? paramValue(device, p) : 0;
  };
  return Array.from({ length: BAND_COUNT }, (_, index) => {
    const type = value(index, "type");
    return {
      index,
      on: value(index, "on") >= 0.5,
      type,
      freq: value(index, "freq"),
      gain: value(index, "gain"),
      q: value(index, "q"),
      usesGain: GAIN_TYPES.has(type),
    };
  });
}

interface Coefs {
  b0: number;
  b1: number;
  b2: number;
  a1: number;
  a2: number;
}

/** RBJ cookbook coefficients for a band, as the engine computes them. */
export function designBand(band: Pick<EqBand, "type" | "freq" | "gain" | "q">, sampleRate: number): Coefs {
  const freq = Math.min(band.freq, sampleRate * 0.45);
  const w0 = (2 * Math.PI * freq) / sampleRate;
  const sin = Math.sin(w0);
  const cos = Math.cos(w0);
  const alpha = sin / (2 * band.q);
  const a = Math.pow(10, band.gain / 40);
  let c: [number, number, number, number, number, number];
  switch (band.type) {
    case 0:
      c = [(1 + cos) / 2, -(1 + cos), (1 + cos) / 2, 1 + alpha, -2 * cos, 1 - alpha];
      break;
    case 1: {
      const k = 2 * Math.sqrt(a) * alpha;
      c = [
        a * (a + 1 - (a - 1) * cos + k),
        2 * a * (a - 1 - (a + 1) * cos),
        a * (a + 1 - (a - 1) * cos - k),
        a + 1 + (a - 1) * cos + k,
        -2 * (a - 1 + (a + 1) * cos),
        a + 1 + (a - 1) * cos - k,
      ];
      break;
    }
    case 3: {
      const k = 2 * Math.sqrt(a) * alpha;
      c = [
        a * (a + 1 + (a - 1) * cos + k),
        -2 * a * (a - 1 + (a + 1) * cos),
        a * (a + 1 + (a - 1) * cos - k),
        a + 1 - (a - 1) * cos + k,
        2 * (a - 1 - (a + 1) * cos),
        a + 1 - (a - 1) * cos - k,
      ];
      break;
    }
    case 4:
      c = [(1 - cos) / 2, 1 - cos, (1 - cos) / 2, 1 + alpha, -2 * cos, 1 - alpha];
      break;
    case 5:
      c = [1, -2 * cos, 1, 1 + alpha, -2 * cos, 1 - alpha];
      break;
    default:
      c = [1 + alpha * a, -2 * cos, 1 - alpha * a, 1 + alpha / a, -2 * cos, 1 - alpha / a];
  }
  const [b0, b1, b2, a0, a1, a2] = c;
  return { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 };
}

/** Magnitude in dB of one biquad at `freq`. */
function biquadDb(c: Coefs, freq: number, sampleRate: number): number {
  const w = (2 * Math.PI * freq) / sampleRate;
  const cos1 = Math.cos(w);
  const cos2 = Math.cos(2 * w);
  const sin1 = Math.sin(w);
  const sin2 = Math.sin(2 * w);
  const nr = c.b0 + c.b1 * cos1 + c.b2 * cos2;
  const ni = -(c.b1 * sin1 + c.b2 * sin2);
  const dr = 1 + c.a1 * cos1 + c.a2 * cos2;
  const di = -(c.a1 * sin1 + c.a2 * sin2);
  const num = nr * nr + ni * ni;
  const den = dr * dr + di * di;
  return 10 * Math.log10(Math.max(num, 1e-30) / Math.max(den, 1e-30));
}

/** True when the band changes the sound (on, and not a flat shelf or bell). */
export function bandActive(band: EqBand): boolean {
  return band.on && (!band.usesGain || Math.abs(band.gain) > 1e-3);
}

/** The whole EQ's response in dB at `freq`: the sum of the active bands. */
export function responseDb(bands: readonly EqBand[], freq: number, sampleRate = 48_000): number {
  let total = 0;
  for (const band of bands) {
    if (bandActive(band)) total += biquadDb(designBand(band, sampleRate), freq, sampleRate);
  }
  return total;
}

/** The graph's frame: a log frequency axis and a linear dB axis, in pixels. */
export interface Frame {
  width: number;
  height: number;
  minHz: number;
  maxHz: number;
  /** The dB at the top edge; the bottom edge is its negative. */
  rangeDb: number;
}

export const DEFAULT_FRAME: Frame = { width: 240, height: 120, minHz: 20, maxHz: 20_000, rangeDb: 18 };

export function freqToX(frame: Frame, hz: number): number {
  return (Math.log(hz / frame.minHz) / Math.log(frame.maxHz / frame.minHz)) * frame.width;
}

export function xToFreq(frame: Frame, x: number): number {
  const t = Math.min(1, Math.max(0, x / frame.width));
  return frame.minHz * Math.pow(frame.maxHz / frame.minHz, t);
}

export function dbToY(frame: Frame, db: number, rangeDb = frame.rangeDb): number {
  const t = (rangeDb - db) / (2 * rangeDb);
  return Math.min(1, Math.max(0, t)) * frame.height;
}

export function yToDb(frame: Frame, y: number): number {
  const t = Math.min(1, Math.max(0, y / frame.height));
  return frame.rangeDb - t * 2 * frame.rangeDb;
}

/** The SVG path of the response curve (one point every `step` pixels). */
export function curvePath(bands: readonly EqBand[], frame: Frame, step = 2, sampleRate = 48_000): string {
  const points: string[] = [];
  for (let x = 0; x <= frame.width; x += step) {
    const db = responseDb(bands, xToFreq(frame, x), sampleRate);
    points.push(`${x.toFixed(1)},${dbToY(frame, db).toFixed(1)}`);
  }
  return `M${points.join("L")}`;
}

/** Where a band's handle is drawn: at its frequency, at its gain (or on the 0 dB line). */
export function handlePosition(band: EqBand, frame: Frame): { x: number; y: number } {
  return { x: freqToX(frame, band.freq), y: dbToY(frame, band.usesGain ? band.gain : 0) };
}

/** The band whose handle is nearest to `(x, y)` within `radius` pixels (only bands that are on). */
export function hitBand(bands: readonly EqBand[], frame: Frame, x: number, y: number, radius = 10): number | null {
  let best: number | null = null;
  let bestDistance = radius;
  for (const band of bands) {
    if (!band.on) continue;
    const p = handlePosition(band, frame);
    const distance = Math.hypot(p.x - x, p.y - y);
    if (distance <= bestDistance) {
      best = band.index;
      bestDistance = distance;
    }
  }
  return best;
}

/** One parameter change a drag produces. */
export interface ParamChange {
  param: ParamDescriptorDto;
  value: number;
}

/**
 * What dragging band `band`'s handle to `(x, y)` sets: its frequency (clamped to the band's
 * range) and, for shelves and the bell, its gain. Values equal to the current ones are left out.
 */
export function dragChanges(
  device: Pick<Device, "params">,
  descriptor: Pick<DeviceDescriptor, "params">,
  band: number,
  frame: Frame,
  x: number,
  y: number,
): ParamChange[] {
  const bands = eqBands(device, descriptor);
  const current = bands[band];
  if (!current) return [];
  const changes: ParamChange[] = [];
  const freqParam = param(descriptor, bandParamId(band, "freq"));
  if (freqParam) {
    const value = clampParam(freqParam, round(xToFreq(frame, x), 3));
    if (value !== current.freq) changes.push({ param: freqParam, value });
  }
  const gainParam = param(descriptor, bandParamId(band, "gain"));
  if (gainParam && current.usesGain) {
    const value = clampParam(gainParam, Math.round(yToDb(frame, y) * 10) / 10);
    if (value !== current.gain) changes.push({ param: gainParam, value });
  }
  return changes;
}

/** A wheel turn over a handle: the band's quality one step up (`deltaY < 0`) or down. */
export function wheelQ(
  device: Pick<Device, "params">,
  descriptor: Pick<DeviceDescriptor, "params">,
  band: number,
  deltaY: number,
): ParamChange | null {
  const qParam = param(descriptor, bandParamId(band, "q"));
  if (!qParam || deltaY === 0) return null;
  const current = paramValue(device, qParam);
  const value = clampParam(qParam, round(current * Math.pow(1.1, deltaY < 0 ? 1 : -1), 3));
  return value === current ? null : { param: qParam, value };
}

/** `value` with `digits` significant digits. */
function round(value: number, digits: number): number {
  return Number(value.toPrecision(digits));
}

/** The SVG path of a spectrum (band centres and levels in dB) inside `frame`, `floorDb` at the bottom. */
export function spectrumPath(bandHz: readonly number[], levelsDb: readonly number[], frame: Frame, floorDb = -90): string {
  const y = (db: number) => {
    const t = (0 - db) / (0 - floorDb);
    return Math.min(1, Math.max(0, t)) * frame.height;
  };
  const points = bandHz
    .map((hz, i) => (hz >= frame.minHz && hz <= frame.maxHz ? `${freqToX(frame, hz).toFixed(1)},${y(levelsDb[i] ?? floorDb).toFixed(1)}` : null))
    .filter((p): p is string => p !== null);
  if (points.length === 0) return "";
  return `M0,${frame.height}L${points.join("L")}L${frame.width},${frame.height}Z`;
}
