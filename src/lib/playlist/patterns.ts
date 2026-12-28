import { type ArrangeApi, inTransaction } from "../arrange/edits";
import type { Clip, Note, Pattern } from "../ipc/types";

/**
 * Patterns and their instances in the playlist. An instance is a clip that names a pattern, so
 * editing the pattern changes every instance; "make unique" gives one instance its own copy.
 */

/** Colors new patterns cycle through (0xRRGGBB). */
export const PATTERN_COLORS = [0xff9f43, 0x5fd38d, 0x4aa3ff, 0xe56bd1, 0xf2cf4b, 0x8f7bff];
/** Length of a new pattern in beats: 16 sixteenth steps. */
export const NEW_PATTERN_BEATS = 4;
/** Longest pattern the UI accepts, in beats (64 steps of 4 beats). */
const MAX_PATTERN_BEATS = 256;

/** An empty pattern: a straight grid of 16 sixteenths and no channels. */
export function newPattern(id: number, count: number): Pattern {
  return {
    id,
    name: `Pattern ${count + 1}`,
    color: PATTERN_COLORS[count % PATTERN_COLORS.length]!,
    length: NEW_PATTERN_BEATS,
    notes: [],
    steps: 16,
    step_length: 0.25,
    swing: 0,
    seed: id % 0x1_0000_0000,
    channels: [],
  };
}

/** A clip that plays `pattern` once from `start`. */
export function newInstance(id: number, track: number, pattern: Pattern, start: number): Clip {
  return {
    id,
    track,
    name: pattern.name,
    start: Math.max(0, start),
    length: pattern.length,
    muted: false,
    content: { type: "pattern", pattern: pattern.id },
    take: null,
  };
}

/** Creates a pattern and places its first instance, as one undo step; resolves with the clip id. */
export async function createPattern(
  api: ArrangeApi,
  track: number,
  start: number,
  patternCount: number,
): Promise<number> {
  const [patternId, clipId] = await api.allocIds(2);
  if (patternId === undefined || clipId === undefined) throw new Error("no ids were reserved");
  const pattern = newPattern(patternId, patternCount);
  await inTransaction(api, "New pattern", async () => {
    await api.edit({ command: "add_pattern", pattern });
    await api.edit({ command: "add_clip", clip: newInstance(clipId, track, pattern, start) });
  });
  return clipId;
}

/** Places another instance of `pattern`; resolves with the clip id. */
export async function placeInstance(
  api: ArrangeApi,
  track: number,
  pattern: Pattern,
  start: number,
): Promise<number> {
  const [id] = await api.allocIds(1);
  if (id === undefined) throw new Error("no clip id was reserved");
  await api.edit({ command: "add_clip", clip: newInstance(id, track, pattern, start) });
  return id;
}

/** Gives the instance `clip` its own copy of its pattern; resolves with the copy's id. */
export async function makeUnique(api: ArrangeApi, clip: number): Promise<number> {
  const [pattern] = await api.allocIds(1);
  if (pattern === undefined) throw new Error("no pattern id was reserved");
  await api.edit({ command: "make_unique", clip, pattern });
  return pattern;
}

/** The pattern with length `beats`; unchanged for a length that is not usable. */
export function setPatternLength(pattern: Pattern, beats: number): Pattern {
  return Number.isFinite(beats) && beats > 0 && beats <= MAX_PATTERN_BEATS
    ? { ...pattern, length: beats }
    : pattern;
}

export function instanceCount(clips: Iterable<Clip>, pattern: number): number {
  let count = 0;
  for (const clip of clips) {
    if (clip.content.type === "pattern" && clip.content.pattern === pattern) count++;
  }
  return count;
}

/** Most notes an instance's preview draws. */
const MAX_PREVIEW_NOTES = 2000;

/**
 * The notes a lane draws for an instance `length` beats long: the pattern's notes and enabled
 * steps, looped. A drawing only: swing and probability are the engine's.
 */
export function previewNotes(pattern: Pattern, length: number): Note[] {
  const loop: Note[] = pattern.notes.filter((n) => n.start < pattern.length);
  for (const channel of pattern.channels) {
    if (channel.muted) continue;
    channel.steps.forEach((step, i) => {
      const start = i * pattern.step_length;
      if (step.on && start < pattern.length) {
        const key = Math.min(127, Math.max(0, channel.key + step.pitch));
        loop.push({ start, length: channel.gate * pattern.step_length, key, velocity: step.velocity });
      }
    });
  }
  const out: Note[] = [];
  if (loop.length === 0 || !(pattern.length > 0)) return out;
  for (let offset = 0; offset < length; offset += pattern.length) {
    for (const note of loop) {
      if (out.length >= MAX_PREVIEW_NOTES) return out;
      if (offset + note.start < length) out.push({ ...note, start: offset + note.start });
    }
  }
  return out;
}
