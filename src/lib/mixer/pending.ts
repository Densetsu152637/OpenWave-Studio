import type { EditCommand, MixerRef, Output, StripSettings } from "../ipc/types";
import { setStripCommand } from "./mixer";

/**
 * Optimistic local changes to one strip's settings. Every control builds a whole
 * `StripSettings` command, so two quick edits built from the same not yet updated project mirror
 * would overwrite each other. The strip instead keeps the fields it changed here and builds each
 * command from the mirror with these entries laid over it. Pure, so it can be tested.
 *
 * An entry leaves when the mirror shows its value, or (after the edit was accepted) as soon as
 * the mirror has changed since the edit was sent, even if the engine stored a different value
 * (clamping, rounding). A refused edit removes its entries, so the strip falls back to the mirror.
 *
 * Refused A then B: B was built while A was pending, so B's command carries A's field. If B is
 * accepted, A's value lands with it; if A alone is refused, A's field is not carried by commands
 * built afterwards.
 */
export interface PendingEntry {
  value: unknown;
  /** The mirror the edit was built from; a different mirror later means the engine answered. */
  base: StripSettings;
  /** The edit was accepted; waiting for the mirror to change. */
  settled: boolean;
}
export type Pending = { readonly [K in keyof StripSettings]?: PendingEntry };

const sameOutput = (a: Output, b: Output): boolean =>
  a === b || (typeof a === "object" && typeof b === "object" && a.bus === b.bus);

function sameField(key: keyof StripSettings, a: unknown, b: unknown): boolean {
  return key === "output" ? sameOutput(a as Output, b as Output) : a === b;
}

const keysOf = (change: object) => Object.keys(change) as (keyof StripSettings)[];

/** The settings to show and to build the next command from: the mirror with the entries over it. */
export function effectiveSettings(mirror: StripSettings, pending: Pending): StripSettings {
  const merged: Record<string, unknown> = { ...mirror };
  for (const key of keysOf(pending)) merged[key] = pending[key]!.value;
  return merged as unknown as StripSettings;
}

/**
 * One edit: the command (built from the mirror with the pending entries, so earlier quick edits
 * are kept) and the pending entries including this change.
 */
export function applyEdit(
  ref: MixerRef,
  mirror: StripSettings,
  pending: Pending,
  change: Partial<StripSettings>,
): { command: EditCommand; pending: Pending } {
  const command = setStripCommand(ref, effectiveSettings(mirror, pending), change);
  const next: Record<string, PendingEntry> = { ...pending } as Record<string, PendingEntry>;
  for (const key of keysOf(change)) next[key] = { value: change[key], base: mirror, settled: false };
  return { command, pending: next as Pending };
}

function without(pending: Pending, drop: (key: keyof StripSettings, entry: PendingEntry) => boolean) {
  const next: Record<string, PendingEntry> = {};
  let changed = false;
  for (const key of keysOf(pending)) {
    const entry = pending[key]!;
    if (drop(key, entry)) changed = true;
    else next[key] = entry;
  }
  return changed ? (next as Pending) : pending;
}

/** Drops entries the mirror shows, and accepted ones once the mirror moved on. */
export const reconcilePending = (pending: Pending, mirror: StripSettings): Pending =>
  without(
    pending,
    (key, entry) =>
      sameField(key, entry.value, mirror[key]) || (entry.settled && entry.base !== mirror),
  );

/**
 * The edit of `change` finished. Accepted: its entries (still holding that value) are marked
 * settled, and dropped at once if the mirror already changed since the send. Refused: they are
 * dropped. An entry that a newer edit replaced is left alone.
 */
export function settleEdit(
  pending: Pending,
  change: Partial<StripSettings>,
  mirror: StripSettings,
  ok: boolean,
): Pending {
  const mine = (key: keyof StripSettings, entry: PendingEntry) =>
    key in change && !entry.settled && sameField(key, entry.value, change[key]);
  if (!ok) return without(pending, mine);
  const next: Record<string, PendingEntry> = { ...pending } as Record<string, PendingEntry>;
  for (const key of keysOf(pending)) {
    const entry = pending[key]!;
    if (mine(key, entry)) next[key] = { ...entry, settled: true };
  }
  return reconcilePending(next as Pending, mirror);
}
