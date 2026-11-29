import { describe, expect, it } from "vitest";
import {
  PANEL_DEFAULT,
  PANEL_MIN,
  STRIP_MIN,
  clampPanel,
  panelHeight,
  panelMax,
  parsePanelHeight,
} from "./layout";

describe("mixer device panel layout", () => {
  it("leaves the strips their minimum", () => {
    const space = { available: 800, reserve: 40 };
    expect(panelMax(space)).toBe(800 - 40 - STRIP_MIN);
    expect(space.available - space.reserve - panelMax(space)).toBeGreaterThanOrEqual(STRIP_MIN);
  });

  it("caps a requested height and keeps the smallest", () => {
    const space = { available: 800, reserve: 40 };
    expect(clampPanel(5000, space)).toBe(panelMax(space));
    expect(clampPanel(1, space)).toBe(PANEL_MIN);
    expect(clampPanel(Number.NaN, space)).toBe(PANEL_MIN);
    expect(clampPanel(200.4, space)).toBe(200);
  });

  it("shrinks to nothing when the strips need all the room", () => {
    const space = { available: 360, reserve: 40 };
    expect(panelMax(space)).toBe(0);
    expect(clampPanel(300, space)).toBe(0);
  });

  it("uses the default until a height is saved, clamped to the space", () => {
    expect(panelHeight(null, { available: 1000, reserve: 40 })).toBe(PANEL_DEFAULT);
    expect(panelHeight(400, { available: 1000, reserve: 40 })).toBe(400);
    expect(panelHeight(400, { available: 600, reserve: 40 })).toBe(220);
    expect(panelHeight(null, { available: 500, reserve: 40 })).toBe(120);
  });

  it("parses stored heights", () => {
    expect(parsePanelHeight("240")).toBe(240);
    expect(parsePanelHeight("-3")).toBeNull();
    expect(parsePanelHeight("abc")).toBeNull();
    expect(parsePanelHeight(null)).toBeNull();
  });
});
