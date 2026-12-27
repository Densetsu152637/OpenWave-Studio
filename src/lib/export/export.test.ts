import { describe, expect, it } from "vitest";
import type { ExportOptions } from "../ipc/types";
import {
  DEFAULT_CHOICE,
  FORMATS,
  SCOPES,
  runExport,
  type ExportChoice,
  type ExportOps,
} from "./export";

/** 4/4: bar n starts at beat 4n. */
const barStart = (bar: number) => bar * 4;

function setup(picked: string | null = "/out/song") {
  const mixes: ExportOptions[] = [];
  const midis: string[] = [];
  const asked: string[] = [];
  const ops: ExportOps = {
    exportMix: async (options) => (mixes.push(options), { files: [options.path] }),
    midiExport: async (path) => (midis.push(path), { path }),
  };
  const run = (choice: Partial<ExportChoice>) =>
    runExport(
      { ...DEFAULT_CHOICE, ...choice },
      "Song",
      ops,
      {
        pickExportFile: async (name, extension) => (asked.push(`${name}.${extension}`), picked),
      },
      barStart,
    );
  return { run, mixes, midis, asked };
}

describe("export dialog", () => {
  it("offers the mix, stems, selection and loop scopes and every format", () => {
    expect(SCOPES.map((s) => s.id)).toEqual(["mix", "stems", "selection", "loop"]);
    expect(FORMATS.map((f) => f.id)).toEqual([
      "wav16",
      "wav24",
      "wav32f",
      "flac16",
      "flac24",
      "midi",
    ]);
  });

  it("sends each scope with each audio format and the normalize option", async () => {
    for (const { id: scope } of SCOPES) {
      for (const { id: format, extension } of FORMATS) {
        if (format === "midi") continue;
        for (const normalize of [false, true]) {
          const { run, mixes, midis, asked } = setup();
          expect(await run({ scope, format, normalize, fromBar: 2, toBar: 3 })).toEqual([
            "/out/song",
          ]);
          expect(asked).toEqual([`Song.${extension}`]);
          expect(midis).toEqual([]);
          expect(mixes).toEqual([
            {
              path: "/out/song",
              format,
              scope,
              range: scope === "selection" ? { start: 4, end: 12 } : null,
              normalize: normalize ? { targetLufs: -14, truePeakCeilingDb: -1 } : null,
            },
          ]);
        }
      }
    }
  });

  it("sends MIDI to the MIDI export", async () => {
    const { run, mixes, midis, asked } = setup("/out/song.mid");
    expect(await run({ format: "midi", scope: "stems", normalize: true })).toEqual([
      "/out/song.mid",
    ]);
    expect(asked).toEqual(["Song.mid"]);
    expect(midis).toEqual(["/out/song.mid"]);
    expect(mixes).toEqual([]);
  });

  it("exports nothing when the file dialog is cancelled", async () => {
    const { run, mixes, midis } = setup(null);
    expect(await run({})).toBeNull();
    expect(await run({ format: "midi" })).toBeNull();
    expect([...mixes, ...midis]).toEqual([]);
  });

  it("refuses bad bars before asking for a file", async () => {
    const { run, asked, mixes } = setup();
    for (const [fromBar, toBar] of [
      [0, 2],
      [3, 2],
      [1.5, 2],
      [Number.NaN, 2],
    ]) {
      await expect(run({ scope: "selection", fromBar, toBar })).rejects.toThrow("bars");
    }
    expect(asked).toEqual([]);
    expect(mixes).toEqual([]);
  });
});
