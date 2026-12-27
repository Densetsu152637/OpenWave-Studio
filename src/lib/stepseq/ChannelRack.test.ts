import { render } from "svelte/server";
import { describe, expect, it } from "vitest";
import ChannelRack from "./ChannelRack.svelte";
import { newPattern } from "../playlist/patterns";
import { addChannel, toggleStep } from "./grid";

const rack = (instances: number) =>
  render(ChannelRack, {
    props: {
      pattern: toggleStep(addChannel(newPattern(1, 0), true), 0, 2),
      clip: 5,
      instances,
      drum: true,
      onError: () => {},
      onClose: () => {},
    },
  }).body;

describe("ChannelRack", () => {
  it("shows one button per step, with the enabled ones pressed", () => {
    const html = rack(2);
    expect(html.match(/aria-label="Step \d+"/g)).toHaveLength(16);
    expect(html).toMatch(/aria-pressed="true" aria-label="Step 3"/);
    expect(html).not.toMatch(/aria-pressed="true" aria-label="Step 4"/);
    expect(html).toContain("2 instances");
  });

  it("offers Make unique only when the pattern has another instance", () => {
    const button = (html: string) => /<button[^>]*>\s*Make unique/.exec(html)![0];
    expect(button(rack(1))).toContain("disabled");
    expect(button(rack(2))).not.toContain("disabled");
  });
});
