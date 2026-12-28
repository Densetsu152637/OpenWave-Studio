import { describe, expect, it } from "vitest";
import type { ArrangeApi } from "../arrange/edits";
import type { EditCommand } from "../ipc/types";
import { addChannel, toggleStep } from "../stepseq/grid";
import {
  createPattern,
  instanceCount,
  makeUnique,
  newInstance,
  newPattern,
  placeInstance,
  previewNotes,
  setPatternLength,
} from "./patterns";

function fakeApi() {
  const log: (EditCommand | string)[] = [];
  let next = 100;
  const api: ArrangeApi = {
    edit: async (edit) => void log.push(edit),
    begin: async (label) => void log.push(`begin ${label}`),
    end: async () => void log.push("end"),
    cancel: async () => void log.push("cancel"),
    allocIds: async (count) => Array.from({ length: count }, () => next++),
    mediaImport: async () => {
      throw new Error("unused");
    },
  };
  return { api, log };
}

describe("patterns in the playlist", () => {
  it("creates a pattern with its first instance as one undo step", async () => {
    const { api, log } = fakeApi();
    expect(await createPattern(api, 7, 8, 0)).toBe(101);
    expect(log[0]).toBe("begin New pattern");
    expect(log[1]).toMatchObject({ command: "add_pattern", pattern: { id: 100 } });
    expect(log[2]).toMatchObject({
      command: "add_clip",
      clip: { id: 101, track: 7, start: 8, content: { type: "pattern", pattern: 100 } },
    });
    expect(log[3]).toBe("end");
  });

  it("places instances of one pattern and counts them", async () => {
    const { api, log } = fakeApi();
    const pattern = newPattern(3, 0);
    await placeInstance(api, 7, pattern, 4);
    expect(log[0]).toMatchObject({ clip: { length: 4, content: { pattern: 3 } } });
    const clips = [newInstance(1, 7, pattern, 0), newInstance(2, 7, pattern, 4)];
    expect(instanceCount(clips, 3)).toBe(2);
    expect(instanceCount(clips, 4)).toBe(0);
  });

  it("makes one instance unique under a new pattern id", async () => {
    const { api, log } = fakeApi();
    expect(await makeUnique(api, 9)).toBe(100);
    expect(log).toEqual([{ command: "make_unique", clip: 9, pattern: 100 }]);
  });

  it("previews steps looped over the instance, without the steps past the pattern's length", () => {
    let pattern = toggleStep(toggleStep(addChannel(newPattern(1, 0), true), 0, 0), 0, 12);
    expect(previewNotes(pattern, 8).map((n) => n.start)).toEqual([0, 3, 4, 7]);
    pattern = setPatternLength(pattern, 2);
    expect(previewNotes(pattern, 4).map((n) => n.start)).toEqual([0, 2]);
    expect(setPatternLength(pattern, -1)).toBe(pattern);
  });
});
