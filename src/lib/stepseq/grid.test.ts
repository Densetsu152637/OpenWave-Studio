import { describe, expect, it } from "vitest";
import { newPattern } from "../playlist/patterns";
import {
  addChannel,
  removeChannel,
  setChannel,
  setStep,
  setStepCount,
  setSwing,
  toggleStep,
} from "./grid";

const base = () => addChannel(newPattern(1, 0), true);

describe("step grid edits", () => {
  it("adds drum channels on free pads and other channels from middle C", () => {
    const two = addChannel(base(), true);
    expect(two.channels.map((c) => [c.name, c.key])).toEqual([["Pad 1", 36], ["Pad 2", 37]]);
    expect(two.channels[0]!.steps).toHaveLength(16);
    expect(addChannel(newPattern(2, 0), false).channels[0]!.key).toBe(60);
    expect(removeChannel(two, 0).channels.map((c) => c.key)).toEqual([37]);
  });

  it("toggles one step and leaves the argument unchanged", () => {
    const before = base();
    const on = toggleStep(before, 0, 4);
    expect(on.channels[0]!.steps.map((s) => s.on).indexOf(true)).toBe(4);
    expect(before.channels[0]!.steps[4]!.on).toBe(false);
    expect(toggleStep(on, 0, 4).channels[0]!.steps[4]!.on).toBe(false);
  });

  it("keeps step values, swing and keys inside the model's ranges", () => {
    const step = setStep(base(), 0, 0, { velocity: 400, probability: -1, pitch: 99 }).channels[0]!.steps[0]!;
    expect([step.velocity, step.probability, step.pitch]).toEqual([127, 0, 48]);
    expect(setStep(base(), 0, 0, { pitch: Number.NaN }).channels[0]!.steps[0]!.pitch).toBe(0);
    expect(setSwing(base(), 3).swing).toBe(1);
    expect(setChannel(base(), 0, { key: 200 }).channels[0]!.key).toBe(127);
  });

  it("resizes every channel, and the length follows only when it was the grid's", () => {
    const longer = setStepCount(base(), 32);
    expect([longer.steps, longer.length, longer.channels[0]!.steps.length]).toEqual([32, 8, 32]);
    expect(setStepCount({ ...base(), length: 2 }, 32).length).toBe(2);
    expect(setStepCount(base(), 200).steps).toBe(64);
    expect(setStepCount(base(), 0).channels[0]!.steps).toHaveLength(1);
  });

  it("leaves the pattern alone while the step count field is empty", () => {
    const pattern = base();
    expect(setStepCount(pattern, Number.NaN)).toBe(pattern);
  });
});
