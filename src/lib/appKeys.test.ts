import { describe, expect, it } from "vitest";
import { appKeyAction, type AppKeyEvent } from "./appKeys";

const press = (key: string, extra: Partial<AppKeyEvent> = {}): AppKeyEvent => ({
  key,
  ctrlKey: false,
  metaKey: false,
  shiftKey: false,
  ...extra,
});

describe("app shortcuts", () => {
  const shortcuts = [
    [press("F3"), "toggle-mixer"],
    [press("z", { ctrlKey: true }), "undo"],
    [press("Z", { ctrlKey: true, shiftKey: true }), "redo"],
    [press("y", { metaKey: true }), "redo"],
    [press(" "), "toggle-play"],
  ] as const;

  it("maps the keys", () => {
    for (const [event, action] of shortcuts) expect(appKeyAction(event)).toBe(action);
  });

  it("does nothing while a dialog is open", () => {
    for (const [event] of shortcuts) expect(appKeyAction(event, { modalOpen: true })).toBeNull();
  });

  it("leaves editing keys to text fields and Space to buttons", () => {
    expect(appKeyAction(press("z", { ctrlKey: true }), { typing: true })).toBeNull();
    expect(appKeyAction(press(" "), { typing: true })).toBeNull();
    expect(appKeyAction(press(" "), { onButton: true })).toBeNull();
  });
});
