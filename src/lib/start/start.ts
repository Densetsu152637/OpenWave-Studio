/**
 * The start screen's behavior: open a recent project or a template, save the open project as a
 * template. Every action that replaces the project asks first when there are unsaved changes.
 */
import type { StartInfo } from "../ipc/types";

export interface StartOps {
  startInfo(): Promise<StartInfo>;
  projectNew(): Promise<unknown>;
  projectOpen(path: string): Promise<unknown>;
  templateNew(id: string): Promise<unknown>;
  templateSave(name: string): Promise<unknown>;
}

export interface StartDialogs {
  confirmDiscard(): Promise<boolean>;
  pickProjectToOpen(): Promise<string | null>;
}

/** Each action resolves true when it did something (false: cancelled). */
export function startActions(ops: StartOps, dialogs: StartDialogs, dirty: () => boolean) {
  const discardOk = async () => !dirty() || (await dialogs.confirmDiscard());
  return {
    info: () => ops.startInfo(),
    async openRecent(path: string): Promise<boolean> {
      if (!(await discardOk())) return false;
      await ops.projectOpen(path);
      return true;
    },
    async openOther(): Promise<boolean> {
      if (!(await discardOk())) return false;
      const path = await dialogs.pickProjectToOpen();
      if (!path) return false;
      await ops.projectOpen(path);
      return true;
    },
    async newEmpty(): Promise<boolean> {
      if (!(await discardOk())) return false;
      await ops.projectNew();
      return true;
    },
    async useTemplate(id: string): Promise<boolean> {
      if (!(await discardOk())) return false;
      await ops.templateNew(id);
      return true;
    },
    async saveTemplate(name: string): Promise<boolean> {
      if (!name.trim()) return false;
      await ops.templateSave(name.trim());
      return true;
    },
  };
}

export type StartActions = ReturnType<typeof startActions>;
