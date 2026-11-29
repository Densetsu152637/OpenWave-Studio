import { describe, expect, it } from "vitest";
import type { StripSettings } from "../ipc/types";
import { setStripCommand } from "./mixer";
import { addPatch, dropFailed, effectiveSettings, reconcilePatch, type StripPatch } from "./pending";

const base: StripSettings = {
  gain_db: 0,
  pan: 0,
  mute: false,
  solo: false,
  solo_safe: false,
  invert_phase: false,
  output: "master",
};

describe("pending strip patches", () => {
  it("composes back to back edits built from a stale mirror", () => {
    let pending: StripPatch = {};
    const sent: StripSettings[] = [];
    const set = (change: Partial<StripSettings>) => {
      const command = setStripCommand("master", effectiveSettings(base, pending), change);
      if (command.command !== "set_strip_settings") throw new Error("unexpected command");
      sent.push(command.settings);
      pending = addPatch(pending, change);
    };
    set({ mute: true });
    set({ solo: true });
    set({ gain_db: -6 });
    set({ invert_phase: true });
    expect(sent[1].mute).toBe(true);
    expect(sent[3]).toEqual({ ...base, mute: true, solo: true, gain_db: -6, invert_phase: true });
  });

  it("lets a later value win", () => {
    const pending = addPatch(addPatch({}, { mute: true }), { mute: false });
    expect(effectiveSettings(base, pending).mute).toBe(false);
  });

  it("drops fields once the mirror shows them", () => {
    const pending: StripPatch = { mute: true, gain_db: -6, output: { bus: 2 } };
    const mirror: StripSettings = { ...base, mute: true, output: { bus: 2 } };
    expect(reconcilePatch(pending, mirror)).toEqual({ gain_db: -6 });
    const same: StripPatch = { gain_db: -6 };
    expect(reconcilePatch(same, mirror)).toBe(same);
    expect(reconcilePatch({ output: "master" }, base)).toEqual({});
  });

  it("falls back to the mirror when an edit is refused, keeping newer values", () => {
    expect(dropFailed({ mute: true, solo: true }, { mute: true })).toEqual({ solo: true });
    expect(dropFailed({ mute: false }, { mute: true })).toEqual({ mute: false });
  });
});
