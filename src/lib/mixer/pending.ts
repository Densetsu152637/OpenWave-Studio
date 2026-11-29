import type { Output, StripSettings } from "../ipc/types";

/**
 * Optimistic local changes to one strip's settings. Every control builds a whole
 * `StripSettings` command, so two quick edits built from the same not yet updated project mirror
 * would overwrite each other. The strip instead keeps the fields it changed here and builds each
 * command from the mirror with this patch laid over it; the patch shrinks as the mirror catches
 * up. Pure, so it can be tested.
 */
export type StripPatch = Partial<StripSettings>;

const sameOutput = (a: Output, b: Output): boolean =>
  a === b || (typeof a === "object" && typeof b === "object" && a.bus === b.bus);

function sameField(key: keyof StripSettings, a: unknown, b: unknown): boolean {
  return key === "output" ? sameOutput(a as Output, b as Output) : a === b;
}

const keysOf = (patch: StripPatch) => Object.keys(patch) as (keyof StripSettings)[];

/** The settings to show and to build the next command from: the mirror with the patch over it. */
export const effectiveSettings = (mirror: StripSettings, patch: StripPatch): StripSettings => ({
  ...mirror,
  ...patch,
});

/** The patch after one more change; later values win, other fields stay. */
export const addPatch = (patch: StripPatch, change: StripPatch): StripPatch => ({
  ...patch,
  ...change,
});

function without(patch: StripPatch, drop: (key: keyof StripSettings) => boolean): StripPatch {
  const next: Record<string, unknown> = {};
  let changed = false;
  for (const key of keysOf(patch)) {
    if (drop(key)) changed = true;
    else next[key] = patch[key];
  }
  return changed ? (next as StripPatch) : patch;
}

/** Drops the fields the mirror already shows; returns `patch` itself when nothing changed. */
export const reconcilePatch = (patch: StripPatch, mirror: StripSettings): StripPatch =>
  without(patch, (key) => sameField(key, patch[key], mirror[key]));

/**
 * Drops the fields of `failed` that the patch still holds with the same value, after an edit
 * was refused, so the strip falls back to the mirror. A newer value for a field stays.
 */
export const dropFailed = (patch: StripPatch, failed: StripPatch): StripPatch =>
  without(patch, (key) => key in failed && sameField(key, patch[key], failed[key]));
