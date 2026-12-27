import { open } from "@tauri-apps/plugin-dialog";
import { AUDIO_EXTENSIONS } from "../../arrange/dialogs";
import { samplerLoad } from "../../ipc/commands";
import type { SamplerLoad, SamplerLoadReply } from "../../ipc/types";

/** The file pickers the sampler panel needs (native dialogs in the app, fakes in tests). */
export interface SamplerDialogs {
  pickSfz(): Promise<string | null>;
  pickSample(): Promise<string | null>;
}

const single = (picked: string | string[] | null): string | null =>
  typeof picked === "string" ? picked : null;

/** The native file pickers. */
export const nativeSamplerDialogs: SamplerDialogs = {
  pickSfz: async () =>
    single(
      await open({
        multiple: false,
        title: "Load SFZ instrument",
        filters: [{ name: "SFZ instrument", extensions: ["sfz"] }],
      }),
    ),
  pickSample: async () =>
    single(
      await open({
        multiple: false,
        title: "Load sample",
        filters: [{ name: "Audio", extensions: AUDIO_EXTENSIONS }],
      }),
    ),
};

/** Sends a load to the backend. */
export type SamplerLoader = (device: number, load: SamplerLoad) => Promise<SamplerLoadReply>;

const backend: SamplerLoader = (device, load) => samplerLoad(device, load);

/** Asks for an SFZ file and loads it into `device`; `null` when the user cancelled. */
export async function loadSfz(
  device: number,
  dialogs: SamplerDialogs = nativeSamplerDialogs,
  load: SamplerLoader = backend,
): Promise<SamplerLoadReply | null> {
  const path = await dialogs.pickSfz();
  return path === null ? null : load(device, { kind: "sfz", path });
}

/**
 * Asks for an audio file and maps it across the keyboard from `rootKey` (`null`: the root key
 * stored in the file, else middle C); `null` when the user cancelled.
 */
export async function loadSample(
  device: number,
  rootKey: number | null,
  oneShot: boolean,
  dialogs: SamplerDialogs = nativeSamplerDialogs,
  load: SamplerLoader = backend,
): Promise<SamplerLoadReply | null> {
  if (rootKey !== null && !(Number.isInteger(rootKey) && rootKey >= 0 && rootKey <= 127)) {
    throw new Error("The root key must be a whole number from 0 to 127.");
  }
  const path = await dialogs.pickSample();
  return path === null ? null : load(device, { kind: "sample", path, root_key: rootKey, one_shot: oneShot });
}

/** Removes the program of `device`. */
export function clearProgram(device: number, load: SamplerLoader = backend): Promise<SamplerLoadReply> {
  return load(device, { kind: "clear" });
}
