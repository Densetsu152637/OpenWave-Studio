import type { ArrangeApi } from "../arrange/edits";
import { TRACK_COLORS, inTransaction, unkeyCommands, validName } from "../arrange/edits";
import type { MirrorProject } from "../stores/apply";
import type {
  AuxSend,
  Bus,
  Device,
  EditCommand,
  MixerRef,
  Output,
  Owned,
  PanLaw,
  ProjectSettings,
  Strip,
  StripSettings,
} from "../ipc/types";

/**
 * View-model of the mixer controls: pan, solo, buses, output routing, sends and the master
 * strip. The model holds everything (`Strip.settings`, `Strip.sends`, `Project.buses`); these are
 * pure helpers that read it and build the edits, so nothing here keeps state.
 */

/** Lowest and highest fader value, in dB. The lowest reads as "-inf". */
export const MIN_DB = -60;
export const MAX_DB = 6;

/** Send level range, in dB. */
export const MIN_SEND_DB = -60;
export const MAX_SEND_DB = 6;

/** The strip a reference names, or undefined when the project no longer has it. */
export function stripOf(
  project: Pick<MirrorProject, "tracks" | "buses" | "master">,
  ref: MixerRef,
): Strip | undefined {
  if (ref === "master") return project.master;
  if ("track" in ref) return project.tracks.find((t) => t.id === ref.track)?.strip;
  return project.buses.find((b) => b.id === ref.bus)?.strip;
}

/** True when `a` and `b` name the same strip. */
export function sameStrip(a: MixerRef, b: MixerRef): boolean {
  if (a === "master" || b === "master") return a === b;
  if ("track" in a) return "track" in b && a.track === b.track;
  return "bus" in b && a.bus === b.bus;
}

/** "C", "L40" or "R25": the pan as a mixer shows it (-1 is "L100", 1 is "R100"). */
export function panLabel(pan: number): string {
  if (!Number.isFinite(pan)) return "C";
  const percent = Math.round(Math.min(1, Math.max(-1, pan)) * 100);
  if (percent === 0) return "C";
  return percent < 0 ? `L${-percent}` : `R${percent}`;
}

/** A fader or send level as text: "-inf" at the bottom of the range, else one decimal and "dB". */
export function dbLabel(db: number, floor: number = MIN_DB): string {
  return db <= floor ? "-inf dB" : `${db.toFixed(1)} dB`;
}

/** `pan` limited to -1..1 and snapped to the centre when it is within 2 % of it. */
export function snapPan(pan: number): number {
  if (!Number.isFinite(pan)) return 0;
  const limited = Math.min(1, Math.max(-1, pan));
  return Math.abs(limited) < 0.02 ? 0 : limited;
}

/** `SetStripSettings` for `strip` with the given fields changed and the rest kept. */
export function setStripCommand(
  strip: MixerRef,
  current: StripSettings,
  change: Partial<StripSettings>,
): EditCommand {
  return {
    command: "set_strip_settings",
    target: strip,
    settings: { ...current, ...change },
  };
}

// ---------------------------------------------------------------------------------------------
// Routing
// ---------------------------------------------------------------------------------------------

/**
 * The buses `strip` could be routed or sent to without a cycle: every bus whose signal does not
 * already reach the strip, following outputs, sends and sidechain keys (the same edges the model
 * checks, see [`flowReaches`]). So a bus never feeds itself, and a track whose device is keyed
 * from a bus is not offered that bus. The master has no destinations.
 */
export function routeTargets(project: FlowProject, strip: MixerRef): Bus[] {
  if (strip === "master") return [];
  return project.buses.filter((bus) => !flowReaches(project, { bus: bus.id }, strip));
}

/** `SetStripSettings` routing a strip's output to the master or to a bus. */
export function setOutputCommand(
  strip: MixerRef,
  current: StripSettings,
  output: Output,
): EditCommand {
  return setStripCommand(strip, current, { output });
}

/** The routing as a `<select>` value: "master" or the bus id. */
export const outputValue = (output: Output): string =>
  output === "master" ? "master" : String(output.bus);

/** The inverse of [`outputValue`]; null for a value that is neither. */
export function parseOutput(value: string): Output | null {
  if (value === "master") return "master";
  if (!/^\d+$/.test(value)) return null;
  const id = Number(value);
  return Number.isSafeInteger(id) ? { bus: id } : null;
}

// ---------------------------------------------------------------------------------------------
// Buses
// ---------------------------------------------------------------------------------------------

/** A new empty bus as the `InsertBus` bundle. */
export function newBus(id: number, name: string, color: number): Owned<Bus> {
  return {
    item: {
      id,
      name,
      color,
      strip: {
        settings: {
          gain_db: 0,
          pan: 0,
          mute: false,
          solo: false,
          solo_safe: false,
          invert_phase: false,
          output: "master",
        },
        sends: [],
        inserts: [],
        automation: "read",
      },
    },
    clips: [],
    devices: [],
    lanes: [],
  };
}

/** Appends an empty bus named "Bus N"; resolves with its id. */
export async function addBus(api: ArrangeApi, busCount: number): Promise<number> {
  const [id] = await api.allocIds(1);
  if (id === undefined) throw new Error("no bus id was reserved");
  await api.edit({
    command: "insert_bus",
    index: busCount,
    bundle: newBus(id, `Bus ${busCount + 1}`, TRACK_COLORS[(busCount + 3) % TRACK_COLORS.length]!),
  });
  return id;
}

/** Renames a bus; false (and nothing sent) for an unchanged or unacceptable name. */
export async function renameBus(api: ArrangeApi, bus: Bus, name: string): Promise<boolean> {
  const next = name.trim();
  if (next === bus.name || !validName(next)) return false;
  await api.edit({ command: "set_info", target: { bus: bus.id }, name: next, color: bus.color });
  return true;
}

/** Recolors a bus (`0xRRGGBB`); false (and nothing sent) when it already has that color. */
export async function setBusColor(api: ArrangeApi, bus: Bus, color: number): Promise<boolean> {
  if (color === bus.color) return false;
  await api.edit({ command: "set_info", target: { bus: bus.id }, name: bus.name, color });
  return true;
}

/** Moves a bus to index `to` (one `MoveBus`, one undo step). */
export const moveBus = (api: ArrangeApi, id: number, to: number) =>
  api.edit({ command: "move_bus", id, to });

/** Everything that still routes to bus `id`: the strips whose output or sends name it. */
export function busUsers(
  project: Pick<MirrorProject, "tracks" | "buses">,
  id: number,
): MixerRef[] {
  const users: MixerRef[] = [];
  const uses = (strip: Strip) =>
    (strip.settings.output !== "master" && strip.settings.output.bus === id) ||
    strip.sends.some((s) => s.target === id);
  for (const track of project.tracks) if (uses(track.strip)) users.push({ track: track.id });
  for (const bus of project.buses) if (bus.id !== id && uses(bus.strip)) users.push({ bus: bus.id });
  return users;
}

/**
 * Deletes a bus after rerouting what feeds it: every strip that outputs to it goes to the
 * master instead, every send to it is removed and every device keyed from it loses its key, all
 * inside one undo step. The bus's own inserts go with it (the model removes what a bus owns).
 */
export async function removeBus(
  api: ArrangeApi,
  project: Pick<MirrorProject, "tracks" | "buses"> & { devices?: ReadonlyMap<number, Device> },
  id: number,
): Promise<void> {
  const edits: EditCommand[] = unkeyCommands(project.devices, { bus: id });
  const strips: [MixerRef, Strip][] = [
    ...project.tracks.map((t): [MixerRef, Strip] => [{ track: t.id }, t.strip]),
    ...project.buses.filter((b) => b.id !== id).map((b): [MixerRef, Strip] => [{ bus: b.id }, b.strip]),
  ];
  for (const [ref, strip] of strips) {
    const settings = strip.settings;
    if (settings.output !== "master" && settings.output.bus === id) {
      edits.push(setOutputCommand(ref, settings, "master"));
    }
    if (strip.sends.some((s) => s.target === id)) {
      edits.push(setSendsCommand(ref, strip.sends.filter((s) => s.target !== id)));
    }
  }
  edits.push({ command: "remove_bus", id });
  await inTransaction(api, "Delete bus", async () => {
    for (const edit of edits) await api.edit(edit);
  });
}

// ---------------------------------------------------------------------------------------------
// Sends
// ---------------------------------------------------------------------------------------------

/** `SetSends` replacing a strip's sends. */
export const setSendsCommand = (strip: MixerRef, sends: readonly AuxSend[]): EditCommand => ({
  command: "set_sends",
  target: strip,
  sends: [...sends],
});

/** A new send to `target` at 0 dB, post-fader. */
export const newSend = (target: number): AuxSend => ({
  target,
  level_db: 0,
  pre_fader: false,
});

/** The sends after adding one to bus `target`. */
export const withSend = (sends: readonly AuxSend[], target: number): AuxSend[] => [
  ...sends,
  newSend(target),
];

/** The sends with send `index` changed. */
export function changeSend(
  sends: readonly AuxSend[],
  index: number,
  change: Partial<AuxSend>,
): AuxSend[] {
  return sends.map((send, i) => (i === index ? { ...send, ...change } : send));
}

/** The sends without send `index`. */
export const withoutSend = (sends: readonly AuxSend[], index: number): AuxSend[] =>
  sends.filter((_, i) => i !== index);

/**
 * The buses a new send from `strip` could go to: the routing targets (no cycle). A bus that is
 * the strip's own output is still allowed (a send alongside the output is legitimate).
 */
export const sendTargets = routeTargets;

// ---------------------------------------------------------------------------------------------
// Mixer view (stage 19)
// ---------------------------------------------------------------------------------------------

/** The pan laws in menu order, with their labels (the law sets a centred mono source's level). */
export const PAN_LAWS: readonly { law: PanLaw; label: string }[] = [
  { law: "linear_0db", label: "0 dB (linear)" },
  { law: "constant_power_3db", label: "-3 dB (constant power)" },
  { law: "compromise_4_5db", label: "-4.5 dB" },
  { law: "linear_6db", label: "-6 dB (linear)" },
];

/** `SetSettings` changing only the pan law; null when it is already that law. */
export function setPanLawCommand(settings: ProjectSettings, law: PanLaw): EditCommand | null {
  if (settings.pan_law === law) return null;
  return { command: "set_settings", settings: { ...settings, pan_law: law } };
}

/** One column of the mixer view. */
export interface MixerColumn {
  ref: MixerRef;
  /** Stable key for keyed lists: "t12", "b7" or "master". */
  key: string;
  name: string;
  color: number;
  kind: "track" | "bus" | "master";
  strip: Strip;
  /** For a bus: how many strips route their output into it (a bus with members is a group). */
  members: number;
}

/** A stable string key of a strip reference. */
export const refKey = (ref: MixerRef): string =>
  ref === "master" ? "master" : "track" in ref ? `t${ref.track}` : `b${ref.bus}`;

/** The mixer's columns: tracks in display order, then buses, then the master. */
export function mixerColumns(
  project: Pick<MirrorProject, "tracks" | "buses" | "master">,
): MixerColumn[] {
  const strips = [...project.tracks.map((t) => t.strip), ...project.buses.map((b) => b.strip)];
  const routedInto = (id: number) =>
    strips.filter((s) => s.settings.output !== "master" && s.settings.output.bus === id).length;
  return [
    ...project.tracks.map(
      (t): MixerColumn => ({
        ref: { track: t.id },
        key: `t${t.id}`,
        name: t.name,
        color: t.color,
        kind: "track",
        strip: t.strip,
        members: 0,
      }),
    ),
    ...project.buses.map(
      (b): MixerColumn => ({
        ref: { bus: b.id },
        key: `b${b.id}`,
        name: b.name,
        color: b.color,
        kind: "bus",
        strip: b.strip,
        members: routedInto(b.id),
      }),
    ),
    {
      ref: "master",
      key: "master",
      name: "Master",
      color: 0x808080,
      kind: "master",
      strip: project.master,
      members: 0,
    },
  ];
}

/** What the routing questions read; without `devices` there are no sidechain edges. */
type FlowProject = Pick<MirrorProject, "tracks" | "buses" | "master"> & {
  readonly devices?: ReadonlyMap<number, Device>;
};

/**
 * Where each strip's signal goes directly: its output, its sends and, for a sidechain source, the
 * strip holding the keyed device. The same edges the model checks for cycles.
 */
function flowEdges(project: FlowProject): Map<string, string[]> {
  const edges = new Map<string, string[]>();
  const push = (from: string, to: string) => {
    const list = edges.get(from) ?? [];
    list.push(to);
    edges.set(from, list);
  };
  type Entry = [MixerRef, Strip, number | null];
  const strips: Entry[] = [
    ...project.tracks.map((t): Entry => [{ track: t.id }, t.strip, t.instrument]),
    ...project.buses.map((b): Entry => [{ bus: b.id }, b.strip, null]),
    ["master", project.master, null],
  ];
  for (const [ref, strip, instrument] of strips) {
    const at = refKey(ref);
    if (ref !== "master") {
      const output = strip.settings.output;
      push(at, output === "master" ? "master" : `b${output.bus}`);
      for (const send of strip.sends) push(at, `b${send.target}`);
    }
    const devices = instrument == null ? strip.inserts : [...strip.inserts, instrument];
    for (const id of devices) {
      const source = project.devices?.get(id)?.sidechain;
      if (source != null) push(refKey(source), at);
    }
  }
  return edges;
}

/** True when signal leaving `from` reaches `to` (or they are the same strip). */
export function flowReaches(project: FlowProject, from: MixerRef, to: MixerRef): boolean {
  const edges = flowEdges(project);
  const target = refKey(to);
  const seen = new Set<string>();
  const stack = [refKey(from)];
  while (stack.length > 0) {
    const at = stack.pop()!;
    if (at === target) return true;
    if (seen.has(at)) continue;
    seen.add(at);
    stack.push(...(edges.get(at) ?? []));
  }
  return false;
}

/**
 * The strips a device on `owner` may take its sidechain key from: every track and bus that the
 * owner's signal does not reach (a key from downstream would feed back), never the owner itself
 * or the master. The device's current source is ignored while testing, so it stays listed.
 */
export function sidechainSources(
  project: FlowProject,
  owner: MixerRef,
  device: Pick<Device, "id">,
): MixerColumn[] {
  const devices = new Map(project.devices ?? []);
  const current = devices.get(device.id);
  if (current) devices.set(device.id, { ...current, sidechain: null });
  const view = { ...project, devices };
  return mixerColumns(project).filter(
    (column) => column.kind !== "master" && !flowReaches(view, owner, column.ref),
  );
}

/** `SetDeviceSidechain`: the key source, or null to disconnect. */
export const setSidechainCommand = (
  device: Pick<Device, "id">,
  source: MixerRef | null,
): EditCommand => ({
  command: "set_device_sidechain",
  device: device.id,
  source,
});

/** A sidechain source as a `<select>` value ("" for none). */
export const sourceValue = (source: MixerRef | null | undefined): string =>
  source == null ? "" : refKey(source);

/** The inverse of [`sourceValue`]: a track or bus, or null for "none" and anything else. */
export function parseSource(value: string): MixerRef | null {
  const match = /^([tb])(\d+)$/.exec(value);
  if (!match) return null;
  const id = Number(match[2]);
  if (!Number.isSafeInteger(id)) return null;
  return match[1] === "t" ? { track: id } : { bus: id };
}

/** A linear meter level in dBFS (-Infinity for silence). */
export const levelDb = (linear: number): number =>
  linear > 0 && Number.isFinite(linear) ? 20 * Math.log10(linear) : Number.NEGATIVE_INFINITY;

/** The lowest level a meter shows, in dBFS. */
export const METER_FLOOR_DB = -60;

/** How full a meter bar is, 0 to 1, for a level in dB between the floor and 0 dB (above is 1). */
export function meterFraction(db: number): number {
  if (!(db > METER_FLOOR_DB)) return 0;
  return Math.min(1, (db - METER_FLOOR_DB) / -METER_FLOOR_DB);
}

/** The lowest level a readout shows, in dBFS; anything quieter reads as silence. */
export const READOUT_FLOOR_DB = -120;
/** The same floor as a linear amplitude (1e-6), below which a held peak snaps to 0. */
export const PEAK_FLOOR = 10 ** (READOUT_FLOOR_DB / 20);

/** A loudness or level readout: one decimal and the unit, or "-inf" for silence (below -120). */
export const readout = (value: number, unit: string): string =>
  Number.isFinite(value) && value >= READOUT_FLOOR_DB
    ? `${value.toFixed(1)} ${unit}`
    : `-inf ${unit}`;

/**
 * Peak hold that decays: the peak to show given the one held and a new frame's peak. A decayed
 * value under [`PEAK_FLOOR`] (-120 dB) becomes exactly 0, so a stopped meter reaches "-inf"
 * instead of an ever more negative number.
 */
export function holdPeak(held: number, next: number, decay = 0.9): number {
  const value = Number.isFinite(next) && next > 0 ? next : 0;
  const kept = Math.max(value, held * decay);
  return kept < PEAK_FLOOR ? 0 : kept;
}
