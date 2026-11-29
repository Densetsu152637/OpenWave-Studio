import { describe, expect, it } from "vitest";
import type { DeviceDescriptor, ParamDescriptorDto } from "../../ipc/types";
import {
  BAND_COUNT,
  BAND_TYPES,
  DEFAULT_FRAME,
  bandParamId,
  curvePath,
  dbToY,
  dragChanges,
  eqBands,
  freqToX,
  handlePosition,
  hitBand,
  responseDb,
  spectrumPath,
  wheelQ,
  xToFreq,
  yToDb,
  type EqBand,
} from "./eqCurve";

/** A descriptor shaped like `builtin.eq`'s (ids, ranges, defaults as `eq.rs` declares them). */
function eqDescriptor(): DeviceDescriptor {
  const defaults: [boolean, number, number, number, number, number][] = [
    [true, 1, 100, 0.707, 20, 2000],
    [true, 2, 1000, 1, 100, 10_000],
    [true, 3, 8000, 0.707, 1000, 20_000],
    [false, 0, 30, 0.707, 20, 20_000],
    [false, 2, 300, 1, 20, 20_000],
    [false, 2, 2500, 1, 20, 20_000],
    [false, 2, 5000, 1, 20, 20_000],
    [false, 4, 18_000, 0.707, 20, 20_000],
  ];
  const base: Pick<ParamDescriptorDto, "unit" | "scale" | "choices"> = { unit: "none", scale: "linear", choices: [] };
  const params: ParamDescriptorDto[] = defaults.flatMap(([on, type, freq, q, min, max], band) => [
    { ...base, id: bandParamId(band, "on"), name: "On", min: 0, max: 1, default: on ? 1 : 0, choices: ["Off", "On"] },
    { ...base, id: bandParamId(band, "type"), name: "Type", min: 0, max: 5, default: type, choices: [...BAND_TYPES] },
    { ...base, id: bandParamId(band, "freq"), name: "Freq", min, max, default: freq, unit: "hertz", scale: "log" },
    { ...base, id: bandParamId(band, "gain"), name: "Gain", min: -18, max: 18, default: 0, unit: "decibels" },
    { ...base, id: bandParamId(band, "q"), name: "Q", min: 0.1, max: 10, default: q, scale: "log" },
  ]);
  return { kind: "builtin.eq", name: "EQ", instrument: false, params };
}

const descriptor = eqDescriptor();
const band = (over: Partial<EqBand>): EqBand => ({
  index: 0,
  on: true,
  type: 2,
  freq: 1000,
  gain: 0,
  q: 1,
  usesGain: true,
  ...over,
});

describe("EQ parameter ids", () => {
  it("keeps the three-band ids and numbers the rest like eq.rs", () => {
    expect([0, 1, 2].map((b) => bandParamId(b, "freq"))).toEqual([0, 3, 6]);
    expect([0, 1, 2].map((b) => bandParamId(b, "q"))).toEqual([2, 5, 8]);
    expect([bandParamId(0, "type"), bandParamId(0, "on"), bandParamId(2, "on")]).toEqual([9, 10, 14]);
    expect(bandParamId(3, "on")).toBe(15);
    expect(bandParamId(7, "q")).toBe(39);
    const all = Array.from({ length: BAND_COUNT }, (_, b) =>
      (["on", "type", "freq", "gain", "q"] as const).map((r) => bandParamId(b, r)),
    ).flat();
    expect(new Set(all).size).toBe(40);
  });

  it("reads bands from the device with defaults", () => {
    const bands = eqBands({ params: { 4: 6, 15: 1 } }, descriptor);
    expect(bands).toHaveLength(8);
    expect(bands[1]).toMatchObject({ on: true, type: 2, freq: 1000, gain: 6, usesGain: true });
    expect(bands[3]).toMatchObject({ on: true, type: 0, usesGain: false });
    expect(bands[4].on).toBe(false);
  });
});

describe("EQ response", () => {
  it("matches the cookbook at reference frequencies", () => {
    expect(responseDb([band({ gain: 9 })], 1000)).toBeCloseTo(9, 2);
    expect(Math.abs(responseDb([band({ gain: 9 })], 30))).toBeLessThan(0.1);
    expect(Math.abs(responseDb([band({ type: 1, freq: 200, gain: 12, q: 0.707 })], 200) - 6)).toBeLessThan(0.1);
    expect(responseDb([band({ type: 0, freq: 400, q: 0.707, usesGain: false })], 400)).toBeCloseTo(-3.01, 1);
    expect(responseDb([band({ type: 4, freq: 2000, q: 0.707, usesGain: false })], 8000)).toBeLessThan(-20);
    expect(responseDb([band({ type: 5, freq: 1000, q: 4, usesGain: false })], 1000)).toBeLessThan(-60);
  });

  it("ignores bands that are off or flat and adds the rest", () => {
    expect(responseDb([band({ on: false, gain: 12 }), band({ gain: 0 })], 1000)).toBe(0);
    const two = responseDb([band({ gain: 3 }), band({ gain: 3 })], 1000);
    expect(two).toBeCloseTo(6, 2);
  });

  it("draws a curve across the frame", () => {
    const path = curvePath([band({ gain: 6 })], DEFAULT_FRAME, 40);
    expect(path.startsWith("M0.0,")).toBe(true);
    expect(path.split("L")).toHaveLength(Math.floor(DEFAULT_FRAME.width / 40) + 1);
  });
});

describe("EQ handles", () => {
  const frame = DEFAULT_FRAME;

  it("maps frequency and gain to pixels and back", () => {
    expect(freqToX(frame, 20)).toBe(0);
    expect(freqToX(frame, 20_000)).toBeCloseTo(frame.width);
    expect(xToFreq(frame, freqToX(frame, 1234))).toBeCloseTo(1234, 6);
    expect(dbToY(frame, 0)).toBe(frame.height / 2);
    expect(yToDb(frame, dbToY(frame, 7.5))).toBeCloseTo(7.5, 9);
    // Off the frame clamps.
    expect(dbToY(frame, 40)).toBe(0);
    expect(xToFreq(frame, -10)).toBe(20);
  });

  it("finds the nearest handle of a band that is on", () => {
    const bands = eqBands({ params: { 4: 6 } }, descriptor);
    const mid = handlePosition(bands[1], frame);
    expect(hitBand(bands, frame, mid.x + 3, mid.y - 2)).toBe(1);
    expect(hitBand(bands, frame, mid.x + 40, mid.y)).toBeNull();
    // Band 5 is off: its handle cannot be grabbed.
    const off = handlePosition(bands[4], frame);
    expect(hitBand(bands, frame, off.x, off.y, 3)).toBeNull();
    // A cut sits on the 0 dB line whatever its gain.
    const cut = eqBands({ params: { 15: 1, 18: 12 } }, descriptor)[3];
    expect(handlePosition(cut, frame).y).toBe(frame.height / 2);
  });

  it("turns a drag into frequency and gain edits within the band's ranges", () => {
    const device = { params: {} };
    const x = freqToX(frame, 2000);
    const y = dbToY(frame, 4.5);
    const changes = dragChanges(device, descriptor, 1, frame, x, y);
    expect(changes.map((c) => c.param.id)).toEqual([3, 4]);
    expect(changes[0].value).toBeCloseTo(2000, -1);
    expect(changes[1].value).toBe(4.5);
    // Band 1's frequency range ends at 2 kHz; the gain clamps at +18 dB.
    const far = dragChanges(device, descriptor, 0, frame, frame.width, -50);
    expect(far.find((c) => c.param.id === 0)?.value).toBe(2000);
    expect(far.find((c) => c.param.id === 1)?.value).toBe(18);
    // A cut only moves its frequency.
    const cut = dragChanges({ params: { 15: 1 } }, descriptor, 3, frame, freqToX(frame, 80), 0);
    expect(cut.map((c) => c.param.id)).toEqual([17]);
    // No movement, no edit.
    const here = eqBands(device, descriptor)[1];
    const at = handlePosition(here, frame);
    expect(dragChanges(device, descriptor, 1, frame, at.x, at.y)).toEqual([]);
  });

  it("changes Q with the wheel", () => {
    const up = wheelQ({ params: {} }, descriptor, 1, -100);
    expect(up?.param.id).toBe(5);
    expect(up?.value).toBeCloseTo(1.1, 6);
    expect(wheelQ({ params: {} }, descriptor, 1, 100)?.value).toBeCloseTo(0.909, 3);
    expect(wheelQ({ params: { 5: 10 } }, descriptor, 1, -1)).toBeNull();
    expect(wheelQ({ params: {} }, descriptor, 1, 0)).toBeNull();
  });
});

describe("spectrum path", () => {
  it("fills under the band levels and skips bands outside the frame", () => {
    const frame = { ...DEFAULT_FRAME, height: 90 };
    const path = spectrumPath([10, 100, 1000], [-10, 0, -45], frame, -90);
    expect(path.startsWith(`M0,90L`)).toBe(true);
    expect(path).toContain(`${freqToX(frame, 100).toFixed(1)},0.0`);
    expect(path).toContain(`${freqToX(frame, 1000).toFixed(1)},45.0`);
    expect(path.split("L")).toHaveLength(4);
    expect(spectrumPath([], [], frame)).toBe("");
  });
});
