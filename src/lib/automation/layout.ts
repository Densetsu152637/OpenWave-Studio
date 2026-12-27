/**
 * Track rows of different heights (a track with its automation lanes shown is taller): where
 * each row starts, which rows a viewport shows, and which row is under a y. Pure, so the
 * arrangement's virtualised list and its drop targets agree.
 */

/** Height of one automation lane under a track, in pixels. */
export const AUTOMATION_LANE_PX = 56;

/** Rows overscanned on each side of the viewport. */
const OVERSCAN = 2;

/** Row tops: `offsets[i]` is where row `i` starts, `offsets[n]` the total height. */
export function rowOffsets(heights: readonly number[]): number[] {
  const offsets = [0];
  for (const height of heights) offsets.push(offsets[offsets.length - 1] + Math.max(0, height));
  return offsets;
}

/** The row under `y` (from the top of the first row), or -1 above it; `n` below the last row. */
export function rowAt(offsets: readonly number[], y: number): number {
  if (y < 0) return -1;
  const n = offsets.length - 1;
  let low = 0;
  let high = n;
  while (low < high) {
    const mid = (low + high) >> 1;
    if (offsets[mid + 1] <= y) low = mid + 1;
    else high = mid;
  }
  return low;
}

/** The rows `[first, last)` that intersect `[scrollTop, scrollTop + viewport)`, widened by the overscan. */
export function visibleRange(
  offsets: readonly number[],
  scrollTop: number,
  viewport: number,
  overscan = OVERSCAN,
): { first: number; last: number } {
  const n = offsets.length - 1;
  const top = Math.max(0, rowAt(offsets, Math.max(0, scrollTop)));
  const bottom = Math.min(n, rowAt(offsets, Math.max(0, scrollTop + viewport)) + 1);
  const first = Math.max(0, Math.min(n, top - overscan));
  const last = Math.min(n, Math.max(first, bottom + overscan));
  return { first, last };
}

/** The height of a track row: the track lane plus `lanes` automation lanes when shown. */
export function trackRowHeight(lanePx: number, shown: boolean, lanes: number): number {
  return lanePx + (shown ? lanes * AUTOMATION_LANE_PX : 0);
}
