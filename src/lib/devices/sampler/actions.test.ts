import { describe, expect, it } from "vitest";
import { clearPad, clearProgram, loadPad, loadSample, loadSfz } from "./actions";
import type { SamplerDialogs, SamplerLoader } from "./actions";
import type { SamplerLoad, SamplerLoadReply } from "../../ipc/types";

const reply: SamplerLoadReply = { name: "x", zones: 1, samples: 1, keys: [0, 127], missing: [], warnings: [] };

function fakes(picked: string | null): { dialogs: SamplerDialogs; load: SamplerLoader; sent: [number, SamplerLoad][] } {
  const sent: [number, SamplerLoad][] = [];
  return {
    dialogs: { pickSfz: async () => picked, pickSample: async () => picked },
    load: async (device, request) => {
      sent.push([device, request]);
      return reply;
    },
    sent,
  };
}

describe("sampler actions", () => {
  it("loads the picked SFZ into the device", async () => {
    const f = fakes("/kits/tones.sfz");
    expect(await loadSfz(5, f.dialogs, f.load)).toBe(reply);
    expect(f.sent).toEqual([[5, { kind: "sfz", path: "/kits/tones.sfz" }]]);
  });

  it("loads a sample with its root key and one-shot choice", async () => {
    const f = fakes("/kits/kick.wav");
    await loadSample(5, 36, true, f.dialogs, f.load);
    await loadSample(5, null, false, f.dialogs, f.load);
    expect(f.sent).toEqual([
      [5, { kind: "sample", path: "/kits/kick.wav", root_key: 36, one_shot: true }],
      [5, { kind: "sample", path: "/kits/kick.wav", root_key: null, one_shot: false }],
    ]);
  });

  it("does nothing when the picker is cancelled, and refuses a bad root key first", async () => {
    const f = fakes(null);
    expect(await loadSfz(5, f.dialogs, f.load)).toBeNull();
    expect(await loadSample(5, 60, false, f.dialogs, f.load)).toBeNull();
    await expect(loadSample(5, 128, false, f.dialogs, f.load)).rejects.toThrow("0 to 127");
    await expect(loadSample(5, 1.5, false, f.dialogs, f.load)).rejects.toThrow("0 to 127");
    expect(f.sent).toEqual([]);
  });

  it("loads and clears one drum pad", async () => {
    const f = fakes("/kits/snare.wav");
    await loadPad(5, 1, f.dialogs, f.load);
    await clearPad(5, 15, f.load);
    expect(f.sent).toEqual([
      [5, { kind: "pad", pad: 1, path: "/kits/snare.wav", one_shot: true }],
      [5, { kind: "clear_pad", pad: 15 }],
    ]);
  });

  it("clears the program", async () => {
    const f = fakes(null);
    await clearProgram(5, f.load);
    expect(f.sent).toEqual([[5, { kind: "clear" }]]);
  });
});
