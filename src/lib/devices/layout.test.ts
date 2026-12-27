import { describe, expect, it } from "vitest";
import { groupTitle, isParamVisible, isSegmented, panelControls, panelGroups } from "./params";
import type { ParamDescriptorDto } from "../ipc/types";

const param = (over: Partial<ParamDescriptorDto>): ParamDescriptorDto => ({
  id: 1,
  name: "P",
  min: 0,
  max: 1,
  default: 0.5,
  unit: "none",
  scale: "linear",
  choices: [],
  ...over,
});

describe("generic panel layout", () => {
  it("drops long or many-option choices from button rows to a drop-down", () => {
    expect(isSegmented(param({ choices: ["Free", "Synced"] }))).toBe(true);
    expect(isSegmented(param({ choices: ["Off", "Pre", "Post"] }))).toBe(true);
    // Filter's modes add up to 28 characters: too wide for the control column.
    expect(isSegmented(param({ choices: ["Lowpass", "Highpass", "Bandpass", "Notch"] }))).toBe(false);
    expect(isSegmented(param({ choices: ["Off", "1 ms", "2 ms", "5 ms", "10 ms"] }))).toBe(false);
    expect(isSegmented(param({ choices: [] }))).toBe(false);
    const filterMode = param({ max: 3, default: 0, choices: ["Lowpass", "Highpass", "Bandpass", "Notch"] });
    const [control] = panelControls({ params: {} }, { params: [filterMode] });
    expect(control.choice && !control.segmented).toBe(true);
  });

  it("hides a section title that repeats the device name", () => {
    expect(groupTitle("Gate", "Gate")).toBe("");
    expect(groupTitle("GATE ", "Gate", "builtin.gate")).toBe("");
    expect(groupTitle("Timing", "Gate")).toBe("Timing");
    expect(groupTitle("", "Gate")).toBe("");
  });

  it("shows a parameter only while the choice it depends on has a listed value", () => {
    const mode = param({ id: 0, name: "Mode", max: 1, default: 0, choices: ["Free", "Synced"] });
    const time = param({ id: 1, name: "Time", visibleWhen: { param: 0, values: [0] } });
    const note = param({
      id: 2,
      name: "Note",
      max: 2,
      default: 1,
      choices: ["1/8", "1/4", "1/2"],
      visibleWhen: { param: 0, values: [1] },
    });
    const delay = { params: [mode, time, note] };
    expect(isParamVisible(time, { params: {} }, delay)).toBe(true);
    expect(isParamVisible(note, { params: {} }, delay)).toBe(false);
    expect(panelControls({ params: { 0: 1 } }, delay).map((c) => c.param.name)).toEqual(["Mode", "Note"]);
    expect(panelControls({ params: {} }, delay).map((c) => c.param.name)).toEqual(["Mode", "Time"]);
    // A rule naming a parameter the descriptor lacks shows the control.
    expect(isParamVisible(param({ visibleWhen: { param: 99, values: [1] } }), { params: {} }, delay)).toBe(true);
    // Sections left empty by hidden controls disappear.
    const grouped = { params: [{ ...mode, group: "Time" }, { ...note, group: "Sync" }] };
    expect(panelGroups({ params: {} }, grouped).map((g) => g.name)).toEqual(["Time"]);
  });
});
