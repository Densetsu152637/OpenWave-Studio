//! OpenWave Studio's built-in instruments and effects as CLAP and VST3 plugins.
//!
//! Every plugin is the in-app [`ow_dsp::Device`] behind a nice-plug adapter ([`OwPlugin`]), so it
//! renders what the app renders. [`EXPORTS`] lists the exported kinds and [`EXCLUDED`] the others,
//! each with its reason. `docs/plugins/export.md` describes installing and the state format.

pub mod editor;
pub mod params;
pub mod plugin;
pub mod samples;
pub mod state;

use nice_plug::prelude::*;
use ow_dsp::DeviceInfo;
use ow_dsp::effects::{
    bitcrusher, chorus, compressor, delay, eq, filter, flanger, gate, limiter, phaser, reverb,
    saturation, spectrum, tuner, utility,
};
use ow_dsp::instruments::{drum, fm, sampler, synth};

pub use plugin::OwPlugin;

/// One exported plugin.
pub struct Export {
    /// The built-in device it wraps.
    pub info: &'static DeviceInfo,
    /// Stable short name: part of the CLAP and VST3 ids, never changed.
    pub slug: &'static str,
    /// Plugin and bundle name.
    pub name: &'static str,
}

macro_rules! export {
    ($info:expr, $slug:literal, $name:literal) => {
        Export {
            info: &$info,
            slug: $slug,
            name: $name,
        }
    };
}

/// The exported plugins. The bundler (`xtask`) reads the slugs and names from here.
pub const EXPORTS: &[Export] = &[
    export!(synth::INFO, "synth", "OpenWave Synth"),
    export!(fm::INFO, "fm", "OpenWave FM Synth"),
    export!(sampler::INFO, "sampler", "OpenWave Sampler"),
    export!(drum::INFO, "drum", "OpenWave Drum Machine"),
    export!(eq::INFO, "eq", "OpenWave EQ"),
    export!(compressor::INFO, "compressor", "OpenWave Compressor"),
    export!(reverb::INFO, "reverb", "OpenWave Reverb"),
    export!(limiter::INFO, "limiter", "OpenWave Limiter"),
    export!(delay::INFO, "delay", "OpenWave Delay"),
    export!(utility::INFO, "utility", "OpenWave Utility"),
    export!(gate::INFO, "gate", "OpenWave Gate"),
    export!(chorus::INFO, "chorus", "OpenWave Chorus"),
    export!(flanger::INFO, "flanger", "OpenWave Flanger"),
    export!(phaser::INFO, "phaser", "OpenWave Phaser"),
    export!(saturation::INFO, "saturation", "OpenWave Saturation"),
    export!(filter::INFO, "filter", "OpenWave Filter"),
    export!(bitcrusher::INFO, "bitcrusher", "OpenWave Bitcrusher"),
];

/// Built-in kinds that are not exported, with the reason.
pub const EXCLUDED: &[(&str, &str)] = &[
    (
        tuner::KIND,
        "a meter: it passes audio through and only feeds a readout that the generated editor cannot show",
    ),
    (
        spectrum::KIND,
        "a meter: it passes audio through and only feeds a readout that the generated editor cannot show",
    ),
];

#[cfg(ow_single)]
const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// The plugin `OW_PLUGIN` names; an unknown slug stops the build.
#[cfg(ow_single)]
const SELECTED: usize = {
    let wanted = match option_env!("OW_PLUGIN") {
        Some(slug) => slug,
        None => "",
    };
    let mut i = 0;
    while i < EXPORTS.len() && !same(EXPORTS[i].slug, wanted) {
        i += 1;
    }
    assert!(i < EXPORTS.len(), "OW_PLUGIN names no exported plugin");
    i
};

#[cfg(ow_single)]
nice_export_clap!(OwPlugin<{ SELECTED }>);
#[cfg(ow_single)]
nice_export_vst3!(OwPlugin<{ SELECTED }>);

macro_rules! export_all {
    ($($index:literal),+) => {
        /// Number of plugins in the all-in-one binary; a test holds it to [`EXPORTS`].
        pub const EXPORTED_IN_ALL: usize = [$($index),+].len();

        #[cfg(not(ow_single))]
        nice_export_clap!($(OwPlugin<$index>),+);
        #[cfg(not(ow_single))]
        nice_export_vst3!($(OwPlugin<$index>),+);
    };
}

export_all!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16);
