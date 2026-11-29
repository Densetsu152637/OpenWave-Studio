import type {
  AutomationLane,
  AutomationMode,
  AutomationTarget,
  DeviceDescriptor,
  MixerRef,
  StripParam,
  Track,
} from "../ipc/types";
import type { MirrorProject } from "../stores/apply";

/**
 * What can be automated, and how: the parameters of a track (its fader, pan, mute, sends and its
 * devices' parameters), their ranges and static values, and which strip's mode applies. Mirrors
 * `Project::automation_owner` and `Project::static_value` in `ow_model::automation`.
 */

/** One parameter a lane can drive. */
export interface TargetOption {
  /** Stable key ({@link targetKey}). */
  key: string;
  label: string;
  target: AutomationTarget;
  min: number;
  max: number;
  /** A switch (mute, a choice parameter): drawn and recorded as steps. */
  toggle: boolean;
}

/** The control range of a strip parameter (matches `StripParam::range`). */
export function stripRange(param: StripParam): { min: number; max: number } {
  if (param === "pan") return { min: -1, max: 1 };
  if (param === "mute") return { min: 0, max: 1 };
  return { min: -60, max: 12 };
}

function refKey(strip: MixerRef): string {
  if (strip === "master") return "master";
  return "track" in strip ? `t${strip.track}` : `b${strip.bus}`;
}

/** A string that is equal for equal targets. */
export function targetKey(target: AutomationTarget): string {
  if (target.type === "device") return `d${target.device}:${target.param}`;
  const param = typeof target.param === "string" ? target.param : `send${target.param.send}`;
  return `s${refKey(target.strip)}:${param}`;
}

export function sameTarget(a: AutomationTarget, b: AutomationTarget): boolean {
  return targetKey(a) === targetKey(b);
}

function sameRef(a: MixerRef, b: MixerRef): boolean {
  return refKey(a) === refKey(b);
}

/** The strip whose mode governs `target` (a device's strip is the one whose slot holds it). */
export function ownerOf(project: MirrorProject, target: AutomationTarget): MixerRef | null {
  if (target.type === "strip") return target.strip;
  const device = target.device;
  const track = project.tracks.find((t) => t.instrument === device || t.strip.inserts.includes(device));
  if (track) return { track: track.id };
  const bus = project.buses.find((b) => b.strip.inserts.includes(device));
  if (bus) return { bus: bus.id };
  return project.master.inserts.includes(device) ? "master" : null;
}

/** The mode `target` plays and records in. */
export function modeOf(project: MirrorProject, target: AutomationTarget): AutomationMode {
  const owner = ownerOf(project, target);
  if (owner === null) return "read";
  if (owner === "master") return project.master.automation;
  if ("track" in owner) return project.tracks.find((t) => t.id === owner.track)?.strip.automation ?? "read";
  return project.buses.find((b) => b.id === owner.bus)?.strip.automation ?? "read";
}

/** Whether moving a control in `mode` records while the transport plays. */
export function modeRecords(mode: AutomationMode): boolean {
  return mode === "touch" || mode === "latch" || mode === "write";
}

/** Every parameter of `track` that a lane can drive. */
export function trackTargets(
  project: MirrorProject,
  track: Track,
  descriptors: readonly DeviceDescriptor[],
): TargetOption[] {
  const strip: MixerRef = { track: track.id };
  const option = (param: StripParam, label: string): TargetOption => {
    const target: AutomationTarget = { type: "strip", strip, param };
    return { key: targetKey(target), label, target, ...stripRange(param), toggle: param === "mute" };
  };
  const options = [option("gain", "Volume"), option("pan", "Pan"), option("mute", "Mute")];
  const sent = new Set<number>();
  for (const send of track.strip.sends) {
    if (sent.has(send.target)) continue;
    sent.add(send.target);
    const bus = project.buses.find((b) => b.id === send.target);
    options.push(option({ send: send.target }, `Send to ${bus?.name ?? `bus ${send.target}`}`));
  }
  const devices = [...(track.instrument !== null ? [track.instrument] : []), ...track.strip.inserts];
  for (const id of devices) {
    const device = project.devices.get(id);
    const descriptor = device && descriptors.find((d) => d.kind === device.kind);
    if (!device || !descriptor) continue;
    for (const param of descriptor.params) {
      const target: AutomationTarget = { type: "device", device: id, param: param.id };
      options.push({
        key: targetKey(target),
        label: `${device.name}: ${param.name}`,
        target,
        min: param.min,
        max: param.max,
        toggle: param.choices.length > 0,
      });
    }
  }
  return options;
}

/** The lanes whose target belongs to `track` (its strip or its devices), in id order. */
export function trackLanes(project: MirrorProject, track: Track): AutomationLane[] {
  return [...project.automation.values()]
    .filter((lane) => {
      const owner = ownerOf(project, lane.target);
      return owner !== null && sameRef(owner, { track: track.id });
    })
    .sort((a, b) => a.id - b.id);
}

/** The value `target` has without automation (what an empty lane stands for). */
export function staticValue(
  project: MirrorProject,
  target: AutomationTarget,
  descriptors: readonly DeviceDescriptor[],
): number {
  if (target.type === "device") {
    const device = project.devices.get(target.device);
    const set = device?.params[target.param];
    if (set !== undefined) return set;
    const descriptor = device && descriptors.find((d) => d.kind === device.kind);
    return descriptor?.params.find((p) => p.id === target.param)?.default ?? 0;
  }
  const ref = target.strip;
  const strip =
    ref === "master"
      ? project.master
      : "track" in ref
        ? project.tracks.find((t) => t.id === ref.track)?.strip
        : project.buses.find((b) => b.id === ref.bus)?.strip;
  if (!strip) return 0;
  const param = target.param;
  if (param === "gain") return strip.settings.gain_db;
  if (param === "pan") return strip.settings.pan;
  if (param === "mute") return strip.settings.mute ? 1 : 0;
  return strip.sends.find((s) => s.target === param.send)?.level_db ?? 0;
}
