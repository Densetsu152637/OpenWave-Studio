//! The built-in device kinds.
//!
//! Effects follow the synth in [`ALL`]; the engine, the IPC layer and the UI all go
//! through this list, so a new kind needs no change anywhere else.

use crate::device::DeviceInfo;
use crate::effects::{
    bitcrusher, chorus, compressor, delay, eq, filter, flanger, gate, limiter, phaser, reverb,
    saturation, spectrum, tuner, utility,
};
use crate::instruments::{drum, fm, sampler, synth};

/// Every built-in device kind, instruments first.
pub static ALL: &[DeviceInfo] = &[
    synth::INFO,
    fm::INFO,
    sampler::INFO,
    drum::INFO,
    eq::INFO,
    compressor::INFO,
    reverb::INFO,
    limiter::INFO,
    delay::INFO,
    utility::INFO,
    gate::INFO,
    chorus::INFO,
    flanger::INFO,
    phaser::INFO,
    saturation::INFO,
    filter::INFO,
    bitcrusher::INFO,
    tuner::INFO,
    spectrum::INFO,
];

/// Every built-in device kind.
pub fn all() -> &'static [DeviceInfo] {
    ALL
}

/// The built-in kind named `kind` (the string stored in `Device::kind`).
pub fn find(kind: &str) -> Option<&'static DeviceInfo> {
    ALL.iter().find(|info| info.kind == kind)
}
