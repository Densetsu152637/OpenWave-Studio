import { describe, expect, it } from "vitest";
import type { StripSettings } from "../ipc/types";
import { applyEdit, effectiveSettings, reconcilePending, settleEdit, type Pending } from "./pending";

const base: StripSettings = {
  gain_db: 0,
  pan: 0,
  mute: false,
  solo: false,
  solo_safe: false,
  invert_phase: false,
  output: "master",
};

const settingsOf = (command: { command: string }): StripSettings => {
  const c = command as unknown as { command: string; settings: StripSettings };
  if (c.command !== "set_strip_settings") throw new Error("unexpected command");
  return c.settings;
};

describe("applyEdit", () => {
  it("composes back to back edits built from a stale mirror", () => {
    let pending: Pending = {};
    const sent: StripSettings[] = [];
    for (const change of [{ mute: true }, { solo: true }, { gain_db: -6 }, { invert_phase: true }]) {
      const result = applyEdit("master", base, pending, change);
      sent.push(settingsOf(result.command));
      pending = result.pending;
    }
    expect(sent[1].mute).toBe(true);
    expect(sent[3]).toEqual({ ...base, mute: true, solo: true, gain_db: -6, invert_phase: true });
  });

  it("handles a quick on then off toggle", () => {
    const on = applyEdit("master", base, {}, { mute: true });
    const off = applyEdit("master", base, on.pending, { mute: !effectiveSettings(base, on.pending).mute });
    expect(settingsOf(off.command).mute).toBe(false);
    // The first edit finishing must not resurrect or settle the newer value.
    const afterFirst = settleEdit(off.pending, { mute: true }, base, true);
    expect(effectiveSettings(base, afterFirst).mute).toBe(false);
  });

  it("carries a refused edit's field in a command built meanwhile, but not later ones", () => {
    const a = applyEdit("master", base, {}, { mute: true });
    const b = applyEdit("master", base, a.pending, { solo: true });
    expect(settingsOf(b.command)).toEqual({ ...base, mute: true, solo: true });
    const refused = settleEdit(b.pending, { mute: true }, base, false);
    expect(refused.mute).toBeUndefined();
    expect(refused.solo).toBeDefined();
    const c = applyEdit("master", base, refused, { invert_phase: true });
    expect(settingsOf(c.command).mute).toBe(false);
    expect(settingsOf(c.command).solo).toBe(true);
  });
});

describe("reconcilePending", () => {
  it("drops entries once the mirror shows them", () => {
    const edit = applyEdit("master", base, {}, { mute: true, output: { bus: 2 } }).pending;
    const mirror: StripSettings = { ...base, mute: true, output: { bus: 2 } };
    expect(reconcilePending(edit, mirror)).toEqual({});
    expect(reconcilePending(edit, base)).toBe(edit);
  });

  it("drops an accepted edit when the mirror moved on even with a different value", () => {
    const edit = applyEdit("master", base, {}, { gain_db: -6.04 }).pending;
    // Accepted before the mirror changed: kept, shown optimistically.
    const settled = settleEdit(edit, { gain_db: -6.04 }, base, true);
    expect(settled.gain_db?.settled).toBe(true);
    expect(effectiveSettings(base, settled).gain_db).toBe(-6.04);
    // The mirror then updates with the engine's rounded value: the entry goes.
    const rounded: StripSettings = { ...base, gain_db: -6 };
    const next = reconcilePending(settled, rounded);
    expect(next.gain_db).toBeUndefined();
    expect(effectiveSettings(rounded, next).gain_db).toBe(-6);
  });

  it("drops at once when the mirror changed before the edit was accepted", () => {
    const edit = applyEdit("master", base, {}, { gain_db: -6.04 }).pending;
    const rounded: StripSettings = { ...base, gain_db: -6 };
    expect(settleEdit(edit, { gain_db: -6.04 }, rounded, true)).toEqual({});
  });

  it("keeps an unaccepted edit when an unrelated mirror change arrives", () => {
    const edit = applyEdit("master", base, {}, { gain_db: -6.04 }).pending;
    expect(reconcilePending(edit, { ...base, pan: 0.5 })).toBe(edit);
  });
});
