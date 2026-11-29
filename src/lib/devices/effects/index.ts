import type { Component } from "svelte";
import type { Device, DeviceDescriptor, ParamDescriptorDto } from "../../ipc/types";
import EqPanel from "./EqPanel.svelte";
import SpectrumPanel from "./SpectrumPanel.svelte";
import TunerPanel from "./TunerPanel.svelte";

/**
 * Effect kinds with a panel of their own, drawn above the generic descriptor controls by
 * `DevicePanel` (which every other effect uses alone). Each takes the same props.
 */
export interface EffectPanelProps {
  device: Device;
  descriptor: DeviceDescriptor;
  onParam: (param: ParamDescriptorDto, value: number) => void;
}

const PANELS: Record<string, Component<EffectPanelProps>> = {
  "builtin.eq": EqPanel,
  "builtin.tuner": TunerPanel,
  "builtin.spectrum": SpectrumPanel,
};

/** The custom panel of an effect kind, if it has one. */
export function effectPanelFor(kind: string): Component<EffectPanelProps> | undefined {
  return PANELS[kind];
}

/** Kinds with a custom panel. */
export const CUSTOM_PANEL_KINDS = Object.keys(PANELS);
