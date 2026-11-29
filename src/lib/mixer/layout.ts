import { parseDockHeight } from "../arrange/dock";

/**
 * Sizing of the mixer's device panel, which sits below the strips. Pure so it can be tested.
 * The strips keep at least [`STRIP_MIN`] px, enough for the whole strip with its fader and
 * meter; the panel takes what is left, and starts at [`PANEL_DEFAULT`] until dragged.
 */

/** Least height the strips area keeps: all fixed rows of a strip plus a short fader. */
export const STRIP_MIN = 340;
/** Smallest panel: its header and a row of controls. */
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

/** Largest panel: what is left after the strips' minimum; 0 when even that does not fit. */
export function panelMax(space: PanelSpace): number {
  return Math.max(0, Math.floor(space.available - space.reserve - STRIP_MIN));
}

/** Clamps a requested height to the space: at most [`panelMax`], at least [`PANEL_MIN`] if that fits. */
export function clampPanel(height: number, space: PanelSpace): number {
  const max = panelMax(space);
  const min = Math.min(PANEL_MIN, max);
  if (!Number.isFinite(height)) return min;
  return Math.round(Math.min(max, Math.max(min, height)));
}

/** The height to show: the saved one, else the default, always clamped. */
export function panelHeight(saved: number | null, space: PanelSpace): number {
  return clampPanel(saved ?? PANEL_DEFAULT, space);
}

/** Reads a stored height; anything but a positive finite number means "use the default". */
export const parsePanelHeight = parseDockHeight;
