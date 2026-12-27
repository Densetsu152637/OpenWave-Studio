/** The arrangement's clip selection, as the export dialog needs it. */
import { writable } from "svelte/store";
import type { BeatRange } from "../ipc/types";

/** The beats from the first selected clip's start to the last one's end; null with none. */
export const selectedSpan = writable<BeatRange | null>(null);

export function publishSelection(clips: readonly { start: number; length: number }[]): void {
  selectedSpan.set(
    clips.length === 0
      ? null
      : {
          start: Math.min(...clips.map((c) => c.start)),
          end: Math.max(...clips.map((c) => c.start + c.length)),
        },
  );
}
