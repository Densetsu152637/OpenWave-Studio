import { describe, expect, it } from "vitest";
import type { ArrangeApi } from "../arrange/edits";
import type { DeviceDescriptor, EditCommand, PluginScanSummary } from "../ipc/types";
import { choosePlugin, emptyText, failureRows, filterRows, pluginRows } from "./browser";

const plugin = (
  kind: string,
  name: string,
  vendor: string,
  instrument = false,
): DeviceDescriptor => ({
  kind,
  name,
  vendor,
  format: kind.split(":")[0]!,
  instrument,
  params: [],
});

const GAIN = plugin("clap:com.openwave.fixture.gain", "Fixture Gain", "OpenWave Studio tests");
const PAD = plugin("vst3:ABC", "Warm Pad", "Acme Audio", true);

const summary: PluginScanSummary = {
  plugins: [GAIN, PAD],
  failures: [
    { path: "/plugins/ow-fixture-crash.clap", status: "crashed", detail: "signal 6" },
    { path: "/plugins/slow.vst3", status: "timed_out", detail: "no answer in 10 seconds" },
  ],
  files: 4,
  scanned: 4,
  folders: ["/plugins"],
};

function recorder() {
  const edits: EditCommand[] = [];
  let next = 100;
  const api: ArrangeApi = {
    edit: async (edit) => void edits.push(edit),
    begin: async () => {},
    end: async () => {},
    cancel: async () => {},
    allocIds: async (count) => Array.from({ length: count }, () => next++),
    mediaImport: async () => {
      throw new Error("not used");
    },
  };
  return { api, edits };
}

describe("plugin browser", () => {
  it("shows each plugin's name, vendor and format from its descriptor", () => {
    expect(pluginRows(summary).map((r) => [r.name, r.vendor, r.format])).toEqual([
      ["Fixture Gain", "OpenWave Studio tests", "CLAP"],
      ["Warm Pad", "Acme Audio", "VST3"],
    ]);
  });

  // Two scanned files can provide one plugin (a per-user and a system-wide install). The list
  // is keyed by kind, and the backend hosts the first.
  it("shows one row for a plugin that two files provide, the first one", () => {
    const rows = pluginRows({ plugins: [GAIN, PAD, { ...GAIN, name: "Fixture Gain (copy)" }] });
    expect(rows.map((r) => [r.descriptor.kind, r.name])).toEqual([
      [GAIN.kind, "Fixture Gain"],
      [PAD.kind, "Warm Pad"],
    ]);
  });

  it("shows a plugin that two scanned files provide once, as its first file has it", () => {
    const copy = { ...GAIN, name: "Fixture Gain (backup copy)" };
    const rows = pluginRows({ plugins: [GAIN, PAD, copy] });
    expect(rows.map((r) => r.descriptor)).toEqual([GAIN, PAD]);
  });

  it("filters by name and vendor, ignoring case, and excludes the others", () => {
    const rows = pluginRows(summary);
    const names = (text: string) => filterRows(rows, text).map((r) => r.name);
    expect(names("GAIN")).toEqual(["Fixture Gain"]);
    expect(names("acme")).toEqual(["Warm Pad"]);
    expect(names("  openwave ")).toEqual(["Fixture Gain"]);
    expect(names("")).toEqual(["Fixture Gain", "Warm Pad"]);
    expect(names("reverb")).toEqual([]);
    // The format and the kind are not searched.
    expect(names("clap")).toEqual([]);
  });

  it("adds an effect as a device at the end of the chosen chain, with its kind", async () => {
    const { api, edits } = recorder();
    const target = { ref: { track: 3 }, strip: { inserts: [8, 9] } };
    const added = await choosePlugin(api, GAIN, target, 1);
    expect(added).toEqual({ deviceId: 100 });
    expect(edits).toHaveLength(1);
    expect(edits[0]).toMatchObject({
      command: "insert_device",
      slot: { type: "insert", strip: { track: 3 }, index: 2 },
      bundle: { device: { id: 100, kind: "clap:com.openwave.fixture.gain" } },
    });
  });

  it("adds an instrument as a new track that plays it", async () => {
    const { api, edits } = recorder();
    const added = await choosePlugin(api, PAD, null, 2);
    expect(added).toEqual({ trackId: 100 });
    expect(edits).toHaveLength(1);
    expect(edits[0]).toMatchObject({
      command: "insert_track",
      index: 2,
      bundle: { item: { id: 100, kind: "midi" }, devices: [{ kind: "vst3:ABC" }] },
    });
  });

  it("asks for a track, bus or master before it adds an effect", async () => {
    const { api, edits } = recorder();
    await expect(choosePlugin(api, GAIN, null, 2)).rejects.toThrow(/select a track/i);
    expect(edits).toEqual([]);
  });

  it("lists every skipped file with its path and reason", () => {
    expect(failureRows(summary)).toEqual([
      { path: "/plugins/ow-fixture-crash.clap", reason: "Crashed: signal 6" },
      { path: "/plugins/slow.vst3", reason: "Timed out: no answer in 10 seconds" },
    ]);
  });

  it("says why the list is empty", () => {
    expect(emptyText(0, 0)).toMatch(/no plugins/i);
    expect(emptyText(3, 0)).toMatch(/filter/i);
    expect(emptyText(3, 1)).toBe("");
  });
});
