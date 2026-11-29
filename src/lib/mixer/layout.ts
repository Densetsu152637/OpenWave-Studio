import { parseDockHeight } from "../arrange/dock";

/**
 * Sizing of the mixer view: the strip's rows and the device panel below the strips. Pure so it
 * can be tested. The row sizes live here once; the view sets them as CSS variables
 * ([`LAYOUT_VARS`]) that the strip styles read, so CSS and the math below cannot drift.
 */

/** Heights in px of the fixed rows of a strip, top to bottom, and the spacing between them. */
export const STRIP_ROWS = {
  header: 36,
  inserts: 56,
  sends: 56,
  output: 22,
  pan: 20,
  buttons: 22,
  /** The fader row shrinks to this, never below. */
  fader: 100,
  readouts: 14,
} as const;
/** Gap between a strip's rows, and a strip's padding and border on each side. */
export const STRIP_GAP = 4;
export const STRIP_PAD = 4;
export const STRIP_BORDER = 1;
/** Padding around the strips and the room kept for a horizontal scrollbar. */
export const STRIPS_PAD = 6;
export const SCROLLBAR = 17;

const rowCount = Object.keys(STRIP_ROWS).length;
const rowSum = Object.values(STRIP_ROWS).reduce((a, b) => a + b, 0);
/** Least height of one strip. */
export const STRIP_HEIGHT_MIN = rowSum + (rowCount - 1) * STRIP_GAP + 2 * (STRIP_PAD + STRIP_BORDER);
/** Least height the strips area keeps: a strip, the area's padding and a scrollbar. */
export const STRIP_MIN = STRIP_HEIGHT_MIN + 2 * STRIPS_PAD + SCROLLBAR;

/** The sizes as CSS custom properties for the mixer's root element. */
export const LAYOUT_VARS = [
  ...Object.entries(STRIP_ROWS).map(([name, px]) => `--row-${name}: ${px}px`),
  `--strip-gap: ${STRIP_GAP}px`,
  `--strip-pad: ${STRIP_PAD}px`,
  `--strips-pad: ${STRIPS_PAD}px`,
  `--strip-min: ${STRIP_HEIGHT_MIN}px`,
  `--strips-min: ${STRIP_MIN}px`,
].join("; ");

/** Smallest panel: its header with the close button, and a little of its content. */
export const PANEL_MIN = 80;
/** Panel height until the user drags the handle. */
export const PANEL_DEFAULT = 220;
export const PANEL_KEY = "openwave.mixer.panel.height";

/** What the panel is sized against; px, measured by the caller. */
export interface PanelSpace {
  /** Height of the whole mixer view. */
  available: number;
  /** Height of the view besides strips and panel: the toolbar row. */
  reserve: number;
}

/**
 * Largest panel: what is left after the strips' minimum, but never below [`PANEL_MIN`]. When
 * the minimums do not fit the view, the view scrolls vertically instead.
 */
export function panelMax(space: PanelSpace): number {
  return Math.max(PANEL_MIN, Math.floor(space.available - space.reserve - STRIP_MIN));
}

/** Clamps a requested height between [`PANEL_MIN`] and [`panelMax`]. */
export function clampPanel(height: number, space: PanelSpace): number {
  if (!Number.isFinite(height)) return PANEL_MIN;
  return Math.round(Math.min(panelMax(space), Math.max(PANEL_MIN, height)));
}

/** The height to show: the saved one, else the default, always clamped. */
export function panelHeight(saved: number | null, space: PanelSpace): number {
  return clampPanel(saved ?? PANEL_DEFAULT, space);
}

/** Reads a stored height; anything but a positive finite number means "use the default". */
export const parsePanelHeight = parseDockHeight;
