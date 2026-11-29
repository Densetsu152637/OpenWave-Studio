import { describe, expect, it, vi } from "vitest";
import type { DeviceReadout } from "../../ipc/types";
import { effectPanelFor } from "./index";
import { isFresh, pollReadout, tunerView } from "./readout";

const readout = (generation: number): DeviceReadout => ({
  device: 7,
  kind: "builtin.tuner",
  generation,
  values: [1, 441, 69, 3.9, 0.98, -12],
  tuner: { detected: true, frequencyHz: 441, note: 69, noteName: "A4", cents: 3.9, clarity: 0.98, levelDb: -12 },
});

describe("readout polling", () => {
  it("polls until stopped, one request at a time, and passes failures on as null", async () => {
    vi.useFakeTimers();
    let n = 0;
    const fetch = vi.fn(async () => {
      n += 1;
      if (n === 2) throw new Error("gone");
      return readout(n);
    });
    const seen: (number | null)[] = [];
    const stop = pollReadout(fetch, (r) => seen.push(r?.generation ?? null), 50);
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(50);
    await vi.advanceTimersByTimeAsync(50);
    expect(seen).toEqual([1, null, 3]);
    stop();
    await vi.advanceTimersByTimeAsync(500);
    expect(fetch).toHaveBeenCalledTimes(3);
    vi.useRealTimers();
  });

  it("tells fresh readouts from stale ones", () => {
    expect(isFresh(readout(5), 4)).toBe(true);
    expect(isFresh(readout(5), 5)).toBe(false);
    expect(isFresh(null, 5)).toBe(false);
  });
});

describe("tuner view", () => {
  it("shows note, cents and the needle", () => {
    const view = tunerView(readout(1).tuner);
    expect(view).toMatchObject({ note: "A4", cents: "+4", frequency: "441.0 Hz", inTune: true, detected: true });
    expect(view.needle).toBeCloseTo(0.539, 3);
    const flat = tunerView({ ...readout(1).tuner!, cents: -30, noteName: "E2" });
    expect(flat).toMatchObject({ note: "E2", cents: "-30", inTune: false });
    expect(flat.needle).toBeCloseTo(0.2, 6);
  });

  it("shows a dash without a pitch", () => {
    expect(tunerView(undefined)).toMatchObject({ note: "–", detected: false, needle: 0.5 });
    expect(tunerView({ ...readout(1).tuner!, detected: false }).detected).toBe(false);
  });
});

describe("custom effect panels", () => {
  it("exist for the EQ, tuner and spectrum only", () => {
    for (const kind of ["builtin.eq", "builtin.tuner", "builtin.spectrum"]) {
      expect(effectPanelFor(kind)).toBeDefined();
    }
    for (const kind of ["builtin.delay", "builtin.compressor", "clap:x"]) {
      expect(effectPanelFor(kind)).toBeUndefined();
    }
  });
});
