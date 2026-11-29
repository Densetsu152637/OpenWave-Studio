import { describe, expect, it } from "vitest";
import {
  LAYOUT_VARS,
  PANEL_DEFAULT,
  PANEL_MIN,
  SCROLLBAR,
  STRIPS_PAD,
  STRIP_HEIGHT_MIN,
  STRIP_MIN,
  STRIP_ROWS,
  clampPanel,
  panelHeight,
  panelMax,
  parsePanelHeight,
} from "./layout";

describe("mixer device panel layout", () => {
  it("derives the strips' minimum from the rows, padding and scrollbar", () => {
    expect(STRIP_HEIGHT_MIN).toBe(
      Object.values(STRIP_ROWS).reduce((a, b) => a + b, 0) + 7 * 4 + 2 * 5,
    );
    expect(STRIP_MIN).toBe(STRIP_HEIGHT_MIN + 2 * STRIPS_PAD + SCROLLBAR);
    expect(LAYOUT_VARS).toContain(`--strips-min: ${STRIP_MIN}px`);
    expect(LAYOUT_VARS).toContain(`--row-inserts: ${STRIP_ROWS.inserts}px`);
  });

  it("leaves the strips their minimum", () => {
    const space = { available: 900, reserve: 40 };
    expect(panelMax(space)).toBe(900 - 40 - STRIP_MIN);
    expect(space.available - space.reserve - panelMax(space)).toBeGreaterThanOrEqual(STRIP_MIN);
  });

  it("caps a requested height and keeps the smallest", () => {
    const space = { available: 900, reserve: 40 };
    expect(clampPanel(5000, space)).toBe(panelMax(space));
    expect(clampPanel(1, space)).toBe(PANEL_MIN);
    expect(clampPanel(Number.NaN, space)).toBe(PANEL_MIN);
    expect(clampPanel(200.4, space)).toBe(200);
  });

  it("never shrinks the panel below its header, however small the view", () => {
    const space = { available: 360, reserve: 40 };
    expect(panelMax(space)).toBe(PANEL_MIN);
    expect(clampPanel(300, space)).toBe(PANEL_MIN);
    expect(panelHeight(null, { available: 0, reserve: 40 })).toBe(PANEL_MIN);
  });

  it("uses the default until a height is saved, clamped to the space", () => {
    const big = { available: 1200, reserve: 40 };
    expect(panelHeight(null, big)).toBe(PANEL_DEFAULT);
    expect(panelHeight(400, big)).toBe(400);
    const small = { available: STRIP_MIN + 40 + 150, reserve: 40 };
    expect(panelHeight(400, small)).toBe(150);
    expect(panelHeight(null, small)).toBe(150);
  });

  it("parses stored heights", () => {
    expect(parsePanelHeight("240")).toBe(240);
    expect(parsePanelHeight("-3")).toBeNull();
    expect(parsePanelHeight("abc")).toBeNull();
    expect(parsePanelHeight(null)).toBeNull();
  });
});
