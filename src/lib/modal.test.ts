import { afterEach, describe, expect, it, vi } from "vitest";
import app from "../App.svelte?raw";
import arrangement from "./components/Arrangement.svelte?raw";
import pianoRoll from "./components/PianoRoll.svelte?raw";
import { modalOpen } from "./modal";

afterEach(() => vi.unstubAllGlobals());

describe("modalOpen", () => {
  it("is true exactly while the document holds a modal element", () => {
    let open = false;
    vi.stubGlobal("document", {
      querySelector: (selector: string) => (open && selector === '[aria-modal="true"]' ? {} : null),
    });
    expect(modalOpen()).toBe(false);
    open = true;
    expect(modalOpen()).toBe(true);
  });

  // The components cannot be rendered here (no DOM), so their wiring is checked in the source.
  it("is asked by every window key handler", () => {
    for (const source of [app, arrangement, pianoRoll]) {
      expect(source).toMatch(/KeyAction\(event, \{[^}]*modalOpen: modalOpen\(\)/);
    }
  });
});
