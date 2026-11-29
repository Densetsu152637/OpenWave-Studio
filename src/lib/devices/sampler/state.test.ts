import { describe, expect, it } from "vitest";
import { noteName, SAMPLER_STATE_FORMAT, samplerState, summarize, unsupportedVersion } from "./state";
import type { SamplerState } from "./state";

/** The chunk the backend writes: the state as JSON, in base64 (UTF-8 safe). */
function chunk(state: unknown): { format: string; data: string } {
  const bytes = new TextEncoder().encode(JSON.stringify(state));
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return { format: SAMPLER_STATE_FORMAT, data: btoa(binary) };
}

const sfzState: SamplerState = {
  version: 1,
  name: "tönes",
  source: { kind: "sfz", path: "/x/tones.sfz" },
  sfz: "<region> sample=a.wav",
  samples: [
    { path: "samples/tone_low.wav", media: 7, name: "tone_low" },
    { path: "samples/click.wav", media: 9, name: "click" },
  ],
  missing: ["samples/not_here.wav"],
  warnings: ["line 3: unsupported opcode `lorand` is ignored"],
  summary: { zones: 4, keys: [0, 127] },
};

describe("sampler state", () => {
  it("reads the program from the device's state chunk", () => {
    const device = { state: [{ format: "builtin", data: "AAAA" }, chunk(sfzState)] };
    expect(samplerState(device)).toEqual(sfzState);
  });

  it("answers null without a chunk or for a damaged one", () => {
    expect(samplerState({ state: [] })).toBeNull();
    expect(samplerState({ state: [{ format: SAMPLER_STATE_FORMAT, data: "%%%" }] })).toBeNull();
    expect(samplerState({ state: [{ format: SAMPLER_STATE_FORMAT, data: btoa("not json") }] })).toBeNull();
  });

  it("refuses a program of a newer version and says which", () => {
    const newer = { state: [chunk({ ...sfzState, version: 2 })] };
    expect(samplerState(newer)).toBeNull();
    expect(unsupportedVersion(newer)).toBe(2);
    expect(unsupportedVersion({ state: [chunk(sfzState)] })).toBeNull();
    expect(unsupportedVersion({ state: [] })).toBeNull();
  });

  it("names notes with middle C as C4", () => {
    expect([noteName(60), noteName(0), noteName(127), noteName(61)]).toEqual(["C4", "C-1", "G9", "C#4"]);
  });

  it("summarizes zones, samples, missing files and warnings for the panel", () => {
    const summary = summarize(sfzState, new Set([9]));
    expect(summary.title).toBe("tönes (SFZ)");
    expect(summary.zones).toBe("4 zones, C-1 to G9");
    expect(summary.samples).toEqual([
      { name: "tone_low", missing: false },
      { name: "click", missing: true },
    ]);
    expect(summary.notFound).toEqual(["samples/not_here.wav"]);
    expect(summary.warnings).toHaveLength(1);
    expect(summary.sfz).toBe(true);
    const single = summarize(
      { ...sfzState, source: { kind: "sample", root_key: 36, one_shot: true }, summary: { zones: 1 } },
      new Set(),
    );
    expect(single.title).toBe("tönes (sample on C2, one-shot)");
    expect(single.zones).toBe("1 zone");
    expect(single.sfz).toBe(false);
  });
});
