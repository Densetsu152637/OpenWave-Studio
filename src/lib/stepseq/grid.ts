import type { ArrangeApi } from "../arrange/edits";
import type { Device, Pattern, Step, StepChannel } from "../ipc/types";

/**
 * Edits of a pattern's step grid. Each returns a new pattern (the argument is not changed); the
 * result goes out as one `replace_pattern`, which every instance of the pattern follows.
 */

/** The kind of the drum machine. */
export const DRUM_KIND = "builtin.drum";
export const DRUM_PADS = 16;
/** The key of pad 1; pad `p` (from 0) is `DRUM_BASE_KEY + p`. */
export const DRUM_BASE_KEY = 36;

// The model's limits (`ow_model::pattern`).
export const MAX_STEPS = 64;
export const MAX_CHANNELS = 64;
export const MAX_STEP_PITCH = 48;

const emptyStep = (): Step => ({ on: false, velocity: 100, probability: 1, pitch: 0 });

const clamp = (value: number, low: number, high: number): number =>
  Number.isFinite(value) ? Math.min(high, Math.max(low, value)) : low;

/** The name of `key`'s row on a drum machine ("Pad 1"), or null outside the pads. */
export function padName(key: number): string | null {
  const pad = key - DRUM_BASE_KEY;
  return pad >= 0 && pad < DRUM_PADS ? `Pad ${pad + 1}` : null;
}

/** Whether `instrument` is a drum machine: its channels are pads and take no pitch offset. */
export function isDrum(instrument: Pick<Device, "kind"> | undefined): boolean {
  return instrument?.kind === DRUM_KIND;
}

/**
 * The key of a new channel: the first pad no channel plays yet on a drum machine, else middle C
 * and upwards.
 */
export function nextChannelKey(pattern: Pattern, drum: boolean): number {
  const used = new Set(pattern.channels.map((c) => c.key));
  const base = drum ? DRUM_BASE_KEY : 60;
  const count = drum ? DRUM_PADS : 128 - base;
  for (let i = 0; i < count; i++) if (!used.has(base + i)) return base + i;
  return base;
}

/** Adds an empty channel; unchanged when the grid is full. */
export function addChannel(pattern: Pattern, drum: boolean): Pattern {
  if (pattern.channels.length >= MAX_CHANNELS) return pattern;
  const key = nextChannelKey(pattern, drum);
  const channel: StepChannel = {
    name: (drum ? padName(key) : null) ?? `Channel ${pattern.channels.length + 1}`,
    key,
    muted: false,
    gate: 0.5,
    steps: Array.from({ length: pattern.steps }, emptyStep),
  };
  return { ...pattern, channels: [...pattern.channels, channel] };
}

export function removeChannel(pattern: Pattern, index: number): Pattern {
  return { ...pattern, channels: pattern.channels.filter((_, i) => i !== index) };
}

/** Changes a channel's name, key, mute or gate. */
export function setChannel(
  pattern: Pattern,
  index: number,
  change: Partial<Pick<StepChannel, "name" | "key" | "muted" | "gate">>,
): Pattern {
  const next = { ...change };
  if (next.key !== undefined) next.key = Math.round(clamp(next.key, 0, 127));
  return {
    ...pattern,
    channels: pattern.channels.map((c, i) => (i === index ? { ...c, ...next } : c)),
  };
}

/** Changes one step, keeping velocity, probability and pitch inside the model's ranges. */
export function setStep(pattern: Pattern, channel: number, at: number, change: Partial<Step>): Pattern {
  const next = { ...change };
  if (next.velocity !== undefined) next.velocity = Math.round(clamp(next.velocity, 1, 127));
  if (next.probability !== undefined) next.probability = clamp(next.probability, 0, 1);
  if (next.pitch !== undefined) {
    next.pitch = Number.isFinite(next.pitch)
      ? Math.round(clamp(next.pitch, -MAX_STEP_PITCH, MAX_STEP_PITCH))
      : 0;
  }
  return {
    ...pattern,
    channels: pattern.channels.map((c, i) =>
      i === channel ? { ...c, steps: c.steps.map((s, j) => (j === at ? { ...s, ...next } : s)) } : c,
    ),
  };
}

export function toggleStep(pattern: Pattern, channel: number, at: number): Pattern {
  const step = pattern.channels[channel]?.steps[at];
  return step ? setStep(pattern, channel, at, { on: !step.on }) : pattern;
}

/**
 * Sets the number of steps (every channel is cut or padded with empty steps). A pattern as long
 * as its grid stays so; a length set apart from the grid is kept.
 */
export function setStepCount(pattern: Pattern, count: number): Pattern {
  // An empty number field reads as NaN: not a step count.
  if (!Number.isFinite(count)) return pattern;
  const steps = Math.round(clamp(count, 1, MAX_STEPS));
  const followsGrid = pattern.length === pattern.steps * pattern.step_length;
  return {
    ...pattern,
    steps,
    length: followsGrid ? steps * pattern.step_length : pattern.length,
    channels: pattern.channels.map((c) => ({
      ...c,
      steps: Array.from({ length: steps }, (_, i) => c.steps[i] ?? emptyStep()),
    })),
  };
}

/** Swing, 0 (straight) to 1. */
export function setSwing(pattern: Pattern, swing: number): Pattern {
  return { ...pattern, swing: clamp(swing, 0, 1) };
}

/** Sends the changed pattern as one undo step. */
export const replacePattern = (api: ArrangeApi, pattern: Pattern) =>
  api.edit({ command: "replace_pattern", pattern });
