import { describe, expect, it } from "vitest";
import type { AutomationPoint, AutomationTarget, DeviceDescriptor, Track } from "../ipc/types";
import { fromProject, type MirrorProject } from "../stores/apply";
import { segmentValue, shapeValue, valueAt } from "./curve";
import { envelopePath, pointAt, valueToY, yToValue, type LaneBox } from "./geometry";
import { rowAt, rowOffsets, trackRowHeight, visibleRange } from "./layout";
import {
  addLaneCommand,
  addPoint,
  cycleShape,
  deletePoint,
  modeCommand,
  movePoint,
  replacePointsCommand,
  segmentAt,
  setTension,
  tensionFromDrag,
} from "./points";
import { modeOf, modeRecords, ownerOf, sameTarget, staticValue, targetKey, trackLanes, trackTargets } from "./targets";
import { stripRecorder, type Timers, TouchRouter } from "./touch";

const p = (beat: number, value: number, curve = 0, shape: AutomationPoint["shape"] = "curve"): AutomationPoint => ({
  beat,
  value,
  curve,
  shape,
});

describe("curve", () => {
  it("matches the model's reference values", () => {
    // Same values as `automation_shapes_start_at_zero_end_at_one_and_bend_as_documented`.
    for (const shape of ["curve", "s_curve"] as const) {
      for (const curve of [-1, -0.4, 0, 0.3, 1]) {
        expect(shapeValue(shape, curve, 0)).toBeCloseTo(0, 12);
        expect(shapeValue(shape, curve, 1)).toBeCloseTo(1, 12);
      }
    }
    expect(shapeValue("curve", 0, 0.25)).toBe(0.25);
    expect(shapeValue("curve", 0.5, 0.5)).toBeLessThan(0.5);
    expect(shapeValue("curve", -0.5, 0.5)).toBeGreaterThan(0.5);
    expect(shapeValue("curve", 0.7, 0.5)).toBeCloseTo(Math.expm1(4.2 * 0.5) / Math.expm1(4.2), 12);
    expect(shapeValue("s_curve", 0, 0.5)).toBeCloseTo(0.5, 12);
    expect(shapeValue("s_curve", 0, 0.1) + shapeValue("s_curve", 0, 0.9)).toBeCloseTo(1, 12);
    expect(shapeValue("hold", 0, 0.99)).toBe(0);
    expect(shapeValue("hold", 0, 1)).toBe(1);
    expect(shapeValue("curve", Number.NaN, 2)).toBe(1);
  });

  it("holds outside the points and steps at shared beats", () => {
    expect(valueAt([], 1)).toBeNull();
    const points = [p(1, 0.2), p(3, 0.6), p(3, 0.9), p(5, 0.1)];
    expect(valueAt(points, 0)).toBe(0.2);
    expect(valueAt(points, 2)).toBeCloseTo(0.4, 12);
    expect(valueAt(points, 3)).toBe(0.9);
    expect(valueAt(points, 9)).toBe(0.1);
    expect(segmentValue(p(0, 0, 0, "hold"), p(1, 1), 0.5)).toBe(0);
  });
});

describe("points", () => {
  const range = { min: 0, max: 1 };

  it("adds in order, taking the split segment's shape", () => {
    const { points, index } = addPoint([p(0, 0, 0, "s_curve"), p(4, 1)], 2, 5, range);
    expect(index).toBe(1);
    expect(points.map((x) => x.beat)).toEqual([0, 2, 4]);
    expect(points[1]).toEqual({ beat: 2, value: 1, curve: 0, shape: "s_curve" });
    expect(addPoint([], -3, 0.5, range, true).points[0]).toEqual({ beat: 0, value: 0.5, curve: 0, shape: "hold" });
  });

  it("moves between the neighbours and within the range", () => {
    const points = [p(0, 0), p(2, 0.5), p(4, 1)];
    expect(movePoint(points, 1, 9, 2, range)[1]).toEqual(p(4, 1));
    expect(movePoint(points, 1, -1, -1, range)[1]).toEqual(p(0, 0));
    expect(movePoint(points, 7, 1, 1, range)).toEqual(points);
    expect(deletePoint(points, 1).map((x) => x.beat)).toEqual([0, 4]);
  });

  it("bends and reshapes segments", () => {
    const points = [p(0, 0), p(4, 1)];
    expect(setTension(points, 0, 3)[0].curve).toBe(1);
    expect(cycleShape(points, 0)[0].shape).toBe("s_curve");
    expect(cycleShape(cycleShape(cycleShape(points, 0), 0), 0)[0].shape).toBe("curve");
    expect(tensionFromDrag(0, 50, 100, true)).toBe(1);
    expect(tensionFromDrag(0, 25, 100, false)).toBe(-0.5);
    expect(segmentAt(points, 2)).toBe(0);
    expect(segmentAt(points, 5)).toBe(-1);
  });

  it("builds the edit commands", () => {
    const target: AutomationTarget = { type: "strip", strip: { track: 3 }, param: "gain" };
    const lane = { id: 9, target, points: [], enabled: true };
    expect(addLaneCommand(9, target)).toEqual({ command: "add_lane", lane });
    expect(replacePointsCommand(lane, [p(1, -6)])).toEqual({
      command: "replace_lane",
      lane: { ...lane, points: [p(1, -6)] },
    });
    expect(modeCommand({ track: 3 }, "latch")).toEqual({
      command: "set_automation_mode",
      target: { track: 3 },
      mode: "latch",
    });
  });
});

describe("geometry", () => {
  const box: LaneBox = { view: { originBeat: 0, pxPerBeat: 10 }, width: 100, height: 56, min: -1, max: 1 };

  it("maps values to y and back", () => {
    expect(valueToY(1, box)).toBe(3);
    expect(valueToY(-1, box)).toBe(53);
    expect(yToValue(valueToY(0.25, box), box)).toBeCloseTo(0.25, 12);
    expect(yToValue(-50, box)).toBe(1);
  });

  it("finds the point under the pointer and draws steps vertically", () => {
    const points = [p(2, 1, 0, "hold"), p(5, -1)];
    expect(pointAt(points, 21, 4, box)).toBe(0);
    expect(pointAt(points, 35, 30, box)).toBe(-1);
    const path = envelopePath(points, box);
    expect(path.startsWith("M0,3")).toBe(true);
    expect(path).toContain("L50,3L50,53");
    expect(envelopePath([], box)).toBe("");
  });
});

describe("layout", () => {
  it("places rows of different heights", () => {
    const offsets = rowOffsets([100, trackRowHeight(100, true, 2), 100]);
    expect(offsets).toEqual([0, 100, 312, 412]);
    expect(rowAt(offsets, -1)).toBe(-1);
    expect(rowAt(offsets, 0)).toBe(0);
    expect(rowAt(offsets, 311)).toBe(1);
    expect(rowAt(offsets, 312)).toBe(2);
    expect(rowAt(offsets, 999)).toBe(3);
    expect(visibleRange(offsets, 150, 50, 0)).toEqual({ first: 1, last: 2 });
    expect(visibleRange(offsets, 0, 1000)).toEqual({ first: 0, last: 3 });
    expect(trackRowHeight(100, false, 5)).toBe(100);
  });
});

function project(): { project: MirrorProject; track: Track; descriptors: DeviceDescriptor[] } {
  const strip = (id: number) => ({
    settings: {
      gain_db: -3,
      pan: 0.25,
      mute: true,
      solo: false,
      solo_safe: false,
      invert_phase: false,
      output: "master" as const,
    },
    sends: id === 1 ? [{ target: 2, level_db: -9, pre_fader: false }] : [],
    inserts: id === 1 ? [10] : [],
    automation: id === 1 ? ("latch" as const) : ("read" as const),
  });
  const track: Track = {
    id: 1,
    name: "Keys",
    color: 0,
    kind: "midi",
    strip: strip(1),
    instrument: 11,
    input: null,
    monitor: "off",
  };
  const device = (id: number, kind: string) => ({
    id,
    kind,
    name: kind,
    enabled: true,
    params: id === 10 ? { 0: -12 } : {},
    state: [],
    sidechain: null,
  });
  const descriptors = [
    {
      kind: "fx",
      name: "Fx",
      instrument: false,
      params: [
        { id: 0, name: "Gain", min: -24, max: 6, default: 0, unit: "decibels", scale: "linear", choices: [], group: "" },
        { id: 1, name: "Mode", min: 0, max: 2, default: 1, unit: "none", scale: "linear", choices: ["a", "b", "c"], group: "" },
      ],
    },
  ] as unknown as DeviceDescriptor[];
  const gain: AutomationTarget = { type: "strip", strip: { track: 1 }, param: "gain" };
  const wire = {
    name: "p",
    settings: {} as never,
    tempo_map: [],
    time_signature_map: [],
    tracks: [track],
    buses: [{ id: 2, name: "Verb", color: 0, strip: strip(2) }],
    master: strip(0),
    clips: [],
    patterns: [],
    media_pool: [],
    devices: [device(10, "fx"), device(11, "synth")],
    automation: [
      { id: 20, target: gain, points: [], enabled: true },
      { id: 21, target: { type: "strip" as const, strip: { bus: 2 }, param: "pan" as const }, points: [], enabled: true },
      { id: 22, target: { type: "device" as const, device: 10, param: 0 }, points: [], enabled: true },
    ],
    markers: [],
    midi_mappings: [],
    next_id: 30,
  };
  return { project: fromProject(wire as never), track, descriptors };
}

describe("targets", () => {
  it("lists a track's parameters with their ranges", () => {
    const { project: mirror, track, descriptors } = project();
    const options = trackTargets(mirror, track, descriptors);
    expect(options.map((o) => o.label)).toEqual(["Volume", "Pan", "Mute", "Send to Verb", "fx: Gain", "fx: Mode"]);
    expect(options[2].toggle).toBe(true);
    expect(options[5]).toMatchObject({ min: 0, max: 2, toggle: true });
    expect(options[3].target).toEqual({ type: "strip", strip: { track: 1 }, param: { send: 2 } });
  });

  it("finds a target's owner, mode, lanes and static value", () => {
    const { project: mirror, track, descriptors } = project();
    const device: AutomationTarget = { type: "device", device: 10, param: 0 };
    expect(ownerOf(mirror, device)).toEqual({ track: 1 });
    expect(modeOf(mirror, device)).toBe("latch");
    expect(modeRecords("latch")).toBe(true);
    expect(modeRecords("read")).toBe(false);
    expect(trackLanes(mirror, track).map((l) => l.id)).toEqual([20, 22]);
    expect(staticValue(mirror, device, descriptors)).toBe(-12);
    expect(staticValue(mirror, { type: "device", device: 10, param: 1 }, descriptors)).toBe(1);
    expect(staticValue(mirror, { type: "strip", strip: { track: 1 }, param: "mute" }, descriptors)).toBe(1);
    expect(staticValue(mirror, { type: "strip", strip: { track: 1 }, param: { send: 2 } }, descriptors)).toBe(-9);
    expect(sameTarget(device, { type: "device", device: 10, param: 0 })).toBe(true);
    expect(targetKey(device)).not.toBe(targetKey({ type: "device", device: 10, param: 1 }));
  });
});

describe("touch router", () => {
  function fake() {
    const calls: [string, number | null][] = [];
    let pending: (() => void) | null = null;
    const timers: Timers = {
      set: (callback) => {
        pending = callback;
        return 1;
      },
      clear: () => {
        pending = null;
      },
    };
    return { calls, timers, fire: () => pending?.() };
  }
  const target: AutomationTarget = { type: "strip", strip: { track: 1 }, param: "gain" };

  it("begins, moves and releases after a pause", async () => {
    const { calls, timers, fire } = fake();
    let edits = 0;
    const router = new TouchRouter(
      {
        touch: async (_t, phase, value) => {
          calls.push([phase, value]);
          return { recording: true };
        },
      },
      timers,
    );
    await router.change(target, -6, true, async () => void edits++);
    await router.change(target, -3, true, async () => void edits++);
    expect(router.isHeld(target)).toBe(true);
    fire();
    await Promise.resolve();
    expect(calls).toEqual([
      ["begin", -6],
      ["move", -3],
      ["end", null],
    ]);
    expect(edits).toBe(0);
    expect(router.isHeld(target)).toBe(false);
  });

  it("records a mixer strip's fader and reports when the backend did not", async () => {
    const { timers } = fake();
    const seen: [string, AutomationTarget, number | null][] = [];
    let answer = true;
    const router = new TouchRouter(
      {
        touch: async (t, phase, value) => {
          seen.push([phase, t, value]);
          return { recording: answer };
        },
      },
      timers,
    );
    const recorder = stripRecorder(router, { bus: 4 }, () => true);
    expect(recorder.active()).toBe(true);
    expect(await recorder.change("gain", -3)).toBe(true);
    await recorder.release("gain");
    answer = false;
    expect(await recorder.change("pan", 0.5)).toBe(false);
    const gainTarget: AutomationTarget = { type: "strip", strip: { bus: 4 }, param: "gain" };
    const panTarget: AutomationTarget = { type: "strip", strip: { bus: 4 }, param: "pan" };
    expect(seen).toEqual([
      ["begin", gainTarget, -3],
      ["end", gainTarget, null],
      ["begin", panTarget, 0.5],
    ]);
  });

  it("falls back to the edit when nothing records", async () => {
    const { calls, timers } = fake();
    let edits = 0;
    const router = new TouchRouter(
      {
        touch: async (_t, phase, value) => {
          calls.push([phase, value]);
          return { recording: false };
        },
      },
      timers,
    );
    await router.change(target, -6, true, async () => void edits++);
    await router.change(target, -6, false, async () => void edits++);
    expect(edits).toBe(2);
    expect(calls).toEqual([["begin", -6]]);
    expect(router.isHeld(target)).toBe(false);
  });
});
