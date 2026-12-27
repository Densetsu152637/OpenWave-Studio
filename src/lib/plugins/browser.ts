/**
 * The view-model of the plugin browser: the rows of the scanned plugins, the text filter, the
 * files the scan skipped, and what choosing a plugin adds to the project.
 */
import type { ArrangeApi } from "../arrange/edits";
import { addMidiTrack } from "../arrange/midi";
import { addStripInsert } from "../devices/chain";
import type { DeviceDescriptor, MixerRef, PluginScanSummary, Strip } from "../ipc/types";

export interface PluginRow {
  descriptor: DeviceDescriptor;
  name: string;
  vendor: string;
  /** "CLAP" or "VST3". */
  format: string;
}

/** Where a chosen effect goes: the chain of a track, a bus or the master. */
export interface EffectTarget {
  ref: MixerRef;
  strip: Pick<Strip, "inserts">;
}

/** One row per kind: when two scanned files provide a plugin, the first is the one hosted. */
export const pluginRows = (summary: Pick<PluginScanSummary, "plugins">): PluginRow[] =>
  summary.plugins
    .filter((plugin, i) => summary.plugins.findIndex((p) => p.kind === plugin.kind) === i)
    .map((descriptor) => ({
      descriptor,
      name: descriptor.name,
      vendor: descriptor.vendor ?? "",
      format: (descriptor.format ?? "").toUpperCase(),
    }));

/** The rows whose name or vendor contains `text`, ignoring case. */
export function filterRows(rows: readonly PluginRow[], text: string): PluginRow[] {
  const wanted = text.trim().toLowerCase();
  return rows.filter(
    (row) => row.name.toLowerCase().includes(wanted) || row.vendor.toLowerCase().includes(wanted),
  );
}

const STATUS: Record<string, string> = {
  crashed: "Crashed",
  timed_out: "Timed out",
  failed: "Failed",
};

/** The files the last scan could not use, each with why. */
export const failureRows = (
  summary: Pick<PluginScanSummary, "failures">,
): { path: string; reason: string }[] =>
  summary.failures.map(({ path, status, detail }) => ({
    path,
    reason: `${STATUS[status] ?? status}: ${detail}`,
  }));

/** Why no row is shown ("" when some are). */
export function emptyText(total: number, shown: number): string {
  if (shown > 0) return "";
  return total === 0
    ? "No plugins found. Add plugin folders in Settings, then rescan."
    : "No plugin matches the filter.";
}

/**
 * Adds the chosen plugin: an instrument as a new MIDI track that plays it, an effect at the end
 * of `target`'s chain.
 */
export async function choosePlugin(
  api: ArrangeApi,
  descriptor: DeviceDescriptor,
  target: EffectTarget | null,
  trackCount: number,
): Promise<{ trackId: number } | { deviceId: number }> {
  if (descriptor.instrument) {
    return { trackId: await addMidiTrack(api, trackCount, [descriptor], descriptor) };
  }
  if (!target) throw new Error("Select a track, bus or the master to add an effect to");
  return { deviceId: await addStripInsert(api, target.ref, target.strip, descriptor) };
}
