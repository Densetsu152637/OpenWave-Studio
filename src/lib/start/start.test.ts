import { describe, expect, it } from "vitest";
import type { StartInfo } from "../ipc/types";
import { startActions, type StartOps } from "./start";

const info: StartInfo = {
  recent: [
    { path: "/p/new.owave", name: "new" },
    { path: "/p/old.owave", name: "old" },
  ],
  templates: [
    { id: "factory:beat", name: "Beat", description: "Drums", factory: true },
    { id: "user:My band", name: "My band", description: "", factory: false },
  ],
};

function setup(dirty = false, confirm = true, picked: string | null = "/p/x.owave") {
  const calls: string[] = [];
  const ops: StartOps = {
    startInfo: async () => info,
    projectNew: async () => calls.push("new"),
    projectOpen: async (path) => calls.push(`open:${path}`),
    templateNew: async (id) => calls.push(`template:${id}`),
    templateSave: async (name) => calls.push(`save:${name}`),
  };
  const dialogs = {
    confirmDiscard: async () => (calls.push("confirm"), confirm),
    pickProjectToOpen: async () => picked,
  };
  return { actions: startActions(ops, dialogs, () => dirty), calls };
}

describe("start screen", () => {
  it("opens the chosen recent project", async () => {
    const { actions, calls } = setup();
    const { recent } = await actions.info();
    expect(await actions.openRecent(recent[1].path)).toBe(true);
    expect(calls).toEqual(["open:/p/old.owave"]);
  });

  it("starts from the chosen template", async () => {
    const { actions, calls } = setup();
    const { templates } = await actions.info();
    for (const template of templates) expect(await actions.useTemplate(template.id)).toBe(true);
    expect(calls).toEqual(["template:factory:beat", "template:user:My band"]);
  });

  it("asks before replacing unsaved work and keeps it when declined", async () => {
    const yes = setup(true);
    await yes.actions.openRecent("/p/new.owave");
    expect(yes.calls).toEqual(["confirm", "open:/p/new.owave"]);
    const no = setup(true, false);
    expect(await no.actions.openRecent("/p/new.owave")).toBe(false);
    expect(await no.actions.useTemplate("factory:beat")).toBe(false);
    expect(await no.actions.newEmpty()).toBe(false);
    expect(await no.actions.openOther()).toBe(false);
    expect(no.calls).toEqual(["confirm", "confirm", "confirm", "confirm"]);
  });

  it("opens another project from the folder dialog", async () => {
    const { actions, calls } = setup();
    expect(await actions.openOther()).toBe(true);
    expect(calls).toEqual(["open:/p/x.owave"]);
    expect(await setup(false, true, null).actions.openOther()).toBe(false);
  });

  it("saves the project as a template under the typed name", async () => {
    const { actions, calls } = setup();
    expect(await actions.saveTemplate("  My band ")).toBe(true);
    expect(await actions.saveTemplate("   ")).toBe(false);
    expect(calls).toEqual(["save:My band"]);
  });
});
