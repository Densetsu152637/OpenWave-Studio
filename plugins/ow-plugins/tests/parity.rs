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
