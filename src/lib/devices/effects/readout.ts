import type { DeviceReadout, TunerReadout } from "../../ipc/types";

/**
 * Polling a measuring device's readout (`device_readout`) while its panel is open, and the pure
 * helpers the tuner and spectrum panels draw from.
 */

/** How often an open panel asks for its readout. */
export const POLL_MS = 50;

/**
 * Calls `fetch` every `ms` milliseconds (never two at once) and hands each answer to `onReadout`;
 * a failed or `null` answer is passed on as `null`. Returns the function that stops it.
 */
export function pollReadout(
  fetch: () => Promise<DeviceReadout | null>,
  onReadout: (readout: DeviceReadout | null) => void,
  ms = POLL_MS,
  timers: { set: typeof setTimeout; clear: typeof clearTimeout } = { set: setTimeout, clear: clearTimeout },
): () => void {
  let stopped = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const tick = async () => {
    let readout: DeviceReadout | null = null;
    try {
      readout = await fetch();
    } catch {
      readout = null;
    }
    if (stopped) return;
    onReadout(readout);
    timer = timers.set(tick, ms);
  };
  timer = timers.set(tick, 0);
  return () => {
    stopped = true;
    if (timer !== undefined) timers.clear(timer);
  };
}

/** Whether a readout is still moving: its generation changed since `previous`. */
export function isFresh(readout: DeviceReadout | null, previous: number | null): boolean {
  return readout !== null && readout.generation !== previous;
}

/** What the tuner panel shows. */
export interface TunerView {
  /** The note name (`A4`), or a dash when nothing is detected. */
  note: string;
  /** Cents as text (`+3`, `-12`, `0`). */
  cents: string;
  /** Frequency as text (`440.0 Hz`). */
  frequency: string;
  /** Needle position 0 (50 cents flat) to 1 (50 cents sharp); 0.5 when nothing is detected. */
  needle: number;
  /** Within 5 cents of the note. */
  inTune: boolean;
  detected: boolean;
}

/** The tuner panel's view of a readout. */
export function tunerView(tuner: TunerReadout | undefined | null): TunerView {
  if (!tuner || !tuner.detected) {
    return { note: "–", cents: "", frequency: "", needle: 0.5, inTune: false, detected: false };
  }
  const cents = Math.round(tuner.cents);
  return {
    note: tuner.noteName,
    cents: cents > 0 ? `+${cents}` : String(cents),
    frequency: `${tuner.frequencyHz.toFixed(1)} Hz`,
    needle: Math.min(1, Math.max(0, 0.5 + tuner.cents / 100)),
    inTune: Math.abs(tuner.cents) <= 5,
    detected: true,
  };
}
