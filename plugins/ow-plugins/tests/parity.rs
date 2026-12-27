//! The exported plugin renders what the in-app device renders, sample for sample.

mod common;

use common::*;
use nice_plug::params::InternalParamMut;
use ow_plugins::plugin::CLAP_IDS;
use ow_plugins::{EXCLUDED, EXPORTED_IN_ALL, EXPORTS, OwPlugin};

#[test]
fn every_built_in_kind_is_exported_or_excluded_with_a_reason() {
    for info in ow_dsp::registry::all() {
        let exported = EXPORTS.iter().filter(|e| e.info.kind == info.kind).count();
        let excluded = EXCLUDED
            .iter()
            .filter(|(kind, reason)| *kind == info.kind && !reason.is_empty())
            .count();
        assert_eq!(
            exported + excluded,
            1,
            "{} must be exported or excluded with a reason",
            info.kind
        );
    }
    assert_eq!(EXPORTED_IN_ALL, EXPORTS.len());
    for (export, id) in EXPORTS.iter().zip(CLAP_IDS) {
        assert_eq!(id, format!("studio.openwave.{}", export.slug));
    }
}

fn parity<const K: usize>() {
    let info = EXPORTS[K].info;
    let drum = info.kind == ow_dsp::instruments::drum::KIND;
    let samples = Samples::new();
    let program = || info.programs.then(|| samples.program(drum));
    let load = |plugin: &OwPlugin<K>| {
        if let Some(slot) = &plugin.parameters().samples {
            slot.set(samples.spec(drum)).expect("samples load");
            assert_eq!(slot.problems(), Vec::<String>::new());
        }
    };

    // Defaults.
    let mut plugin = OwPlugin::<K>::default();
    load(&plugin);
    let defaults = render_plugin(&mut plugin);
    assert!(energy(&defaults) > 0.01, "{}: silent", info.kind);
    assert_eq!(
        defaults,
        render_device(info, &[], program(), false),
        "{}: defaults",
        info.kind
    );

    // Non-default parameters, and a compressor keyed from the sidechain.
    let mut plugin = OwPlugin::<K>::default();
    load(&plugin);
    let values = set_non_default(&plugin);
    if let Some(param) = &plugin.parameters().sidechain {
        // SAFETY: nothing else touches the parameter.
        unsafe { param._internal_set_plain_value(true) };
    }
    let changed = render_plugin(&mut plugin);
    assert_ne!(changed, defaults, "{}: parameters had no effect", info.kind);
    assert_eq!(
        changed,
        render_device(info, &values, program(), info.sidechain),
        "{}: non-default parameters",
        info.kind
    );
}

#[test]
fn every_exported_plugin_renders_like_the_in_app_device() {
    for_each_plugin!(parity);
}

/// Gives the WAV file at `path` a `smpl` chunk with middle C and one forward loop.
fn add_loop(path: &std::path::Path, start: u32, end: u32) {
    let mut bytes = std::fs::read(path).expect("WAV");
    let mut body = [0_u32; 15];
    body[3] = 60; // unity note
    body[7] = 1; // one loop
    body[11] = start;
    body[12] = end;
    bytes.extend_from_slice(b"smpl");
    bytes.extend_from_slice(&60_u32.to_le_bytes());
    bytes.extend(body.iter().flat_map(|word| word.to_le_bytes()));
    let size = u32::try_from(bytes.len() - 8).expect("small file");
    bytes[4..8].copy_from_slice(&size.to_le_bytes());
    std::fs::write(path, bytes).expect("WAV");
}

/// The samples follow the host's rate as an app project at that rate has them, loops included,
/// also when the host changes rate under a loaded instance.
fn follows_the_rate<const K: usize>(samples: &Samples) {
    let info = EXPORTS[K].info;
    let drum = info.kind == ow_dsp::instruments::drum::KIND;
    let mut plugin = OwPlugin::<K>::default();
    let slot = plugin.parameters().samples.clone().expect("loads samples");
    slot.set(samples.spec(drum)).expect("samples load");
    for rate in [48_000_u32, 96_000, 44_100, 48_000] {
        let program = Some(samples.program_at(drum, rate));
        assert_eq!(
            render_plugin_at(&mut plugin, rate as f32),
            render_device_at(info, &[], program, false, rate as f32),
            "{} at {rate} Hz",
            info.kind
        );
        assert_eq!(slot.problems(), Vec::<String>::new());
    }
}

#[test]
fn samples_follow_the_host_rate_as_the_app_imports_them() {
    let samples = Samples::new();
    for file in &samples.files {
        add_loop(file, 500, 1500);
    }
    assert_eq!(
        ow_media::sampler::read_wav_sampler_info(&samples.files[0])
            .and_then(|info| info.loop_points),
        Some([500, 1500])
    );
    follows_the_rate::<2>(&samples);
    follows_the_rate::<3>(&samples);
}
