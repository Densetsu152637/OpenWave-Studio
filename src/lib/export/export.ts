/**
 * What the export dialog does with the user's choice: which file it asks for and which command
 * gets which options.
 */
import { get } from "svelte/store";
import { STREAMING_TARGET } from "../arrange/files";
import type { BeatRange, ExportFormat, ExportOptions, ExportScope } from "../ipc/types";
import { selectedSpan } from "./selection";

export type Format = ExportFormat | "midi";

export const SCOPES: readonly { id: ExportScope; label: string }[] = [
  { id: "mix", label: "Whole mix" },
  { id: "stems", label: "Stems (one file per track and bus)" },
  { id: "selection", label: "Selected bars" },
  { id: "loop", label: "Loop range" },
];

export const FORMATS: readonly { id: Format; label: string; extension: string }[] = [
  { id: "wav16", label: "WAV, 16-bit", extension: "wav" },
  { id: "wav24", label: "WAV, 24-bit", extension: "wav" },
  { id: "wav32f", label: "WAV, 32-bit float", extension: "wav" },
  { id: "flac16", label: "FLAC, 16-bit", extension: "flac" },
  { id: "flac24", label: "FLAC, 24-bit", extension: "flac" },
  { id: "midi", label: "MIDI (notes of every MIDI track)", extension: "mid" },
];

export interface ExportChoice {
  /** Ignored for MIDI, which always holds the whole project. */
  scope: ExportScope;
  format: Format;
  /** Scale to the streaming loudness target; ignored for MIDI. */
  normalize: boolean;
  /** The bars of a selection export with no clips selected, numbered from 1, both included. */
  fromBar: number;
  toBar: number;
}

export const DEFAULT_CHOICE: ExportChoice = {
  scope: "mix",
  format: "wav32f",
  normalize: false,
  fromBar: 1,
  toBar: 8,
};

export interface ExportOps {
  exportMix(options: ExportOptions): Promise<{ files: string[] }>;
  midiExport(path: string): Promise<{ path: string }>;
}

export interface ExportDialogs {
  /** The native save dialog; null when the user cancels. */
  pickExportFile(defaultName: string, extension: string): Promise<string | null>;
}

/** The beats of the chosen bars; `barStart` takes a bar index from 0. */
export function selectionRange(
  choice: ExportChoice,
  barStart: (bar: number) => number,
): BeatRange {
  const { fromBar, toBar } = choice;
  if (!Number.isInteger(fromBar) || !Number.isInteger(toBar) || fromBar < 1 || toBar < fromBar) {
    throw new Error("Choose bars from 1 up, the last one not before the first");
  }
  return { start: barStart(fromBar - 1), end: barStart(toBar) };
}

/** Asks for the file and exports; answers the files written, or null when cancelled. */
export async function runExport(
  choice: ExportChoice,
  name: string,
  ops: ExportOps,
  dialogs: ExportDialogs,
  barStart: (bar: number) => number,
): Promise<string[] | null> {
  const { format, scope } = choice;
  // Checked before the save dialog, so bad bars are reported at once.
  const range =
    format !== "midi" && scope === "selection"
      ? (get(selectedSpan) ?? selectionRange(choice, barStart))
      : null;
  const extension = FORMATS.find((f) => f.id === format)!.extension;
  const path = await dialogs.pickExportFile(name, extension);
  if (!path) return null;
  if (format === "midi") return [(await ops.midiExport(path)).path];
  const normalize = choice.normalize ? STREAMING_TARGET : null;
  return (await ops.exportMix({ path, format, scope, range, normalize })).files;
}
