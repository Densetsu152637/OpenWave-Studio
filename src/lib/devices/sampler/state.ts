import type { Device } from "../../ipc/types";

/** The kind of the built-in sampler. */
export const SAMPLER_KIND = "builtin.sampler";

/** The `StateChunk::format` that holds a sampler's program. */
export const SAMPLER_STATE_FORMAT = "builtin.sampler";

/** A sample the program's SFZ names and the media item holding it. */
export interface SamplerSampleRef {
  path: string;
  media: number;
  name: string;
  loop_points?: [number, number];
}

/** One loaded pad of a drum machine. */
export interface DrumPadRef {
  pad: number;
  path: string;
  name: string;
  one_shot: boolean;
}

/**
 * A sampler's saved program, as the backend writes it into the device's `builtin.sampler` state
 * chunk (`ow_media::sampler::SamplerState`, JSON in base64). Read only: the backend owns it and
 * changes it through `sampler_load`.
 */
export interface SamplerState {
  version: number;
  name: string;
  source:
    | { kind: "sfz"; path: string }
    | { kind: "sample"; root_key: number; one_shot: boolean }
    | { kind: "drum"; pads: DrumPadRef[] };
  sfz: string;
  samples: SamplerSampleRef[];
  missing: string[];
  warnings: string[];
  summary: { zones: number; keys?: [number, number] };
}

/** The bytes of base64 `text`; `null` when it is not base64. */
function decodeBase64(text: string): Uint8Array | null {
  try {
    const binary = atob(text);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return bytes;
  } catch {
    return null;
  }
}

/** The newest program version this UI (and the engine it ships with) reads. */
export const SAMPLER_STATE_VERSION = 1;

/** The parsed chunk of `device`, whatever its version; `null` without a readable one. */
function rawState(device: Pick<Device, "state">): SamplerState | null {
  const chunk = device.state.find((c) => c.format === SAMPLER_STATE_FORMAT);
  const bytes = chunk ? decodeBase64(chunk.data) : null;
  if (!bytes) return null;
  try {
    const state = JSON.parse(new TextDecoder().decode(bytes)) as SamplerState;
    if (typeof state !== "object" || state === null || !Array.isArray(state.samples)) return null;
    return state;
  } catch {
    return null;
  }
}

/**
 * The version of a program the engine refuses (written by a newer OpenWave), or `null`. The
 * panel says so instead of showing a program that does not play.
 */
export function unsupportedVersion(device: Pick<Device, "state">): number | null {
  const state = rawState(device);
  if (!state) return null;
  const supported = Number.isInteger(state.version) && state.version >= 1 && state.version <= SAMPLER_STATE_VERSION;
  return supported ? null : state.version;
}

/**
 * The program a sampler device carries; `null` without one, with an unreadable chunk, or with
 * a version this build does not read (see `unsupportedVersion`).
 */
export function samplerState(device: Pick<Device, "state">): SamplerState | null {
  const state = rawState(device);
  if (!state || unsupportedVersion(device) !== null) return null;
  return {
    ...state,
    missing: state.missing ?? [],
    warnings: state.warnings ?? [],
    summary: state.summary ?? { zones: 0 },
  };
}

const NOTE_NAMES = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

/** A MIDI key as a note name, middle C (60) being C4. */
export function noteName(key: number): string {
  return `${NOTE_NAMES[key % 12]}${Math.floor(key / 12) - 1}`;
}

/** What the sampler panel shows about a program. */
export interface SamplerSummary {
  /** The program's name and where it came from. */
  title: string;
  /** "4 zones, C-1 to G9" and the like. */
  zones: string;
  /** Each sample with whether its file is missing from the project now. */
  samples: { name: string; missing: boolean }[];
  /** Samples the SFZ names that were not found when it was loaded. */
  notFound: string[];
  warnings: string[];
  /** The program came from an SFZ file, whose zones carry their own envelopes. */
  sfz: boolean;
}

/** The panel's view of `state`; `missingMedia` lists media items whose files are missing. */
export function summarize(state: SamplerState, missingMedia: ReadonlySet<number>): SamplerSummary {
  const keys = state.summary.keys;
  const range = keys ? `, ${noteName(keys[0])} to ${noteName(keys[1])}` : "";
  const count = state.summary.zones;
  const source =
    state.source.kind === "sfz"
      ? "SFZ"
      : state.source.kind === "drum"
        ? "drum pads"
        : `sample on ${noteName(state.source.root_key)}${state.source.one_shot ? ", one-shot" : ""}`;
  return {
    title: `${state.name} (${source})`,
    zones: `${count} ${count === 1 ? "zone" : "zones"}${range}`,
    samples: state.samples.map((s) => ({ name: s.name, missing: missingMedia.has(s.media) })),
    notFound: state.missing,
    warnings: state.warnings,
    sfz: state.source.kind === "sfz",
  };
}
