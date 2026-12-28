import { afterEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_CHOICE, runExport } from "./export";
import { publishSelection } from "./selection";

/** What a selection export asks the backend for. */
async function exportedRange() {
  const exportMix = vi.fn(async () => ({ files: ["out.wav"] }));
  await runExport(
    { ...DEFAULT_CHOICE, scope: "selection", fromBar: 1, toBar: 2 },
    "Song",
    { exportMix, midiExport: vi.fn() },
    { pickExportFile: async () => "out.wav" },
    (bar) => bar * 4,
  );
  return (exportMix.mock.calls[0] as unknown as [{ range: unknown }])[0].range;
}

describe("the arrangement's selection in the export", () => {
  afterEach(() => publishSelection([]));

  it("exports the beats the selected clips span", async () => {
    publishSelection([
      { start: 9, length: 2 },
      { start: 3, length: 1.5 },
      { start: 4, length: 12 },
    ]);
    expect(await exportedRange()).toEqual({ start: 3, end: 16 });
  });

  it("falls back to the chosen bars once nothing is selected", async () => {
    publishSelection([{ start: 3, length: 1 }]);
    publishSelection([]);
    expect(await exportedRange()).toEqual({ start: 0, end: 8 });
  });
});
