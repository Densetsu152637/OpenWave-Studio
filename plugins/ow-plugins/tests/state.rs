//! Saved state restores into a new instance, samples included, and bad state is refused.

mod common;

use common::*;
use nice_plug::params::InternalParamMut;
use nice_plug::prelude::{ParamPtr, Params};
use ow_plugins::params::{SAMPLES_FIELD, SIDECHAIN_ID, host_id};
use ow_plugins::samples::{MAX_SPEC_BYTES, SampleSpec, SpecError};
use ow_plugins::state::{MAX_STATE_BYTES, RestoreError, restore, save};
use ow_plugins::{EXPORTS, OwPlugin};

/// A plugin with every parameter changed and samples loaded.
fn configured<const K: usize>(samples: &Samples) -> OwPlugin<K> {
    let plugin = OwPlugin::<K>::default();
    set_non_default(&plugin);
    if let Some(param) = &plugin.parameters().sidechain {
        // SAFETY: nothing else touches the parameter.
        unsafe { param._internal_set_plain_value(true) };
    }
    if let Some(slot) = &plugin.parameters().samples {
        slot.set(samples.spec(slot.is_drum()))
            .expect("samples load");
    }
    plugin
}

fn round_trip<const K: usize>() {
    let samples = Samples::new();
    let mut first = configured::<K>(&samples);
    let state = save(first.parameters());
    let mut second = OwPlugin::<K>::default();
    restore(second.parameters(), &state).expect("restores");
    assert_eq!(save(second.parameters()), state);
    let expected = render_plugin(&mut first);
    assert!(energy(&expected) > 0.0, "{}: silent", EXPORTS[K].name);
    assert_eq!(render_plugin(&mut second), expected, "{}", EXPORTS[K].name);
}

#[test]
fn saved_state_restored_into_a_new_instance_renders_the_same() {
    for_each_plugin!(round_trip);
}

fn refuses_bad_state<const K: usize>() {
    let samples = Samples::new();
    let plugin = configured::<K>(&samples);
    let params = plugin.parameters();
    let good = save(params);
    for cut in 0..good.len() {
        assert_eq!(
            restore(params, &good[..cut]),
            Err(RestoreError::Malformed),
            "cut at {cut}"
        );
    }
    for garbage in [
        &b"\xff\x00\x13garbage"[..],
        b"[]",
        b"null",
        b"{\"params\":7}",
    ] {
        assert_eq!(restore(params, garbage), Err(RestoreError::Malformed));
    }
    let huge = vec![b' '; MAX_STATE_BYTES + 1];
    assert_eq!(restore(params, &huge), Err(RestoreError::TooLarge));
    assert_eq!(save(params), good, "a refused state changed the instance");
}

#[test]
fn truncated_garbage_and_oversized_state_is_an_error() {
    for_each_plugin!(refuses_bad_state);
}

fn with_samples(state: &[u8], list: &str) -> Vec<u8> {
    let mut value: serde_json::Value = serde_json::from_slice(state).expect("saved state");
    value["fields"][SAMPLES_FIELD] = list.into();
    value.to_string().into_bytes()
}

fn exported(slug: &str) -> usize {
    EXPORTS
        .iter()
        .position(|e| e.slug == slug)
        .expect("exported")
}

#[test]
fn a_bad_sample_list_is_refused_and_changes_nothing() {
    const DRUM: usize = 3;
    assert_eq!(exported("drum"), DRUM);
    let samples = Samples::new();
    let plugin = configured::<DRUM>(&samples);
    let params = plugin.parameters();
    let good = save(params);
    let path = serde_json::to_string(&samples.spec(true).pads[0].path).expect("path");
    let pad = |n: u32| format!("{{\"pad\":{n},\"path\":{path}}}");
    let long = "a".repeat(MAX_SPEC_BYTES);
    let cases = [
        "{".to_owned(),
        "7".to_owned(),
        "{\"version\":2}".to_owned(),
        format!("{{\"version\":1,\"pads\":[{}]}}", pad(16)),
        format!("{{\"version\":1,\"pads\":[{},{}]}}", pad(1), pad(1)),
        format!("{{\"version\":1,\"sample\":{path}}}"),
        "{\"version\":1,\"pads\":[{\"pad\":0,\"path\":\"relative.wav\"}]}".to_owned(),
        "{\"version\":1,\"pads\":[{\"pad\":0,\"path\":\"//server/share/a.wav\"}]}".to_owned(),
        // Windows reads either separator in a network prefix (the JSON value is `\/server`).
        "{\"version\":1,\"pads\":[{\"pad\":0,\"path\":\"\\\\/server/share/a.wav\"}]}".to_owned(),
        "{\"version\":1,\"pads\":[{\"pad\":0,\"path\":\"/\\\\server/share/a.wav\"}]}".to_owned(),
        format!("{{\"version\":1,\"pads\":[{{\"pad\":0,\"path\":\"/{long}\"}}]}}"),
    ];
    for list in &cases {
        let result = restore(params, &with_samples(&good, list));
        assert!(
            matches!(result, Err(RestoreError::Samples(_))),
            "{:.80}: {result:?}",
            list
        );
        // The path the wrappers take, which cannot return an error.
        params.deserialize_fields(&[(SAMPLES_FIELD.to_owned(), list.clone())].into());
        assert_eq!(save(params), good, "{:.80}", list);
    }
    assert_eq!(
        SampleSpec::parse("{\"version\":2}", true),
        Err(SpecError::Version(2))
    );
}

#[test]
fn a_missing_sample_leaves_only_its_zones_silent() {
    const SAMPLER: usize = 2;
    const DRUM: usize = 3;
    assert_eq!((exported("sampler"), exported("drum")), (SAMPLER, DRUM));
    let samples = Samples::new();
    let sampler = configured::<SAMPLER>(&samples);
    let drum = configured::<DRUM>(&samples);
    let (sampler_state, drum_state) = (save(sampler.parameters()), save(drum.parameters()));

    let play = |state: &[u8]| {
        let mut plugin = OwPlugin::<DRUM>::default();
        restore(plugin.parameters(), state).expect("a missing file is not an error");
        render_plugin(&mut plugin)
    };
    let both = play(&drum_state);
    std::fs::remove_file(&samples.files[1]).expect("remove");
    let one = play(&drum_state);
    assert!(energy(&one) > 0.0, "the other pad still plays");
    assert_ne!(one, both, "the missing pad still plays");
    // Pad 2 starts at frame 700: before it, nothing changed.
    assert_eq!(one[0][..700], both[0][..700]);

    std::fs::remove_file(&samples.files[0]).expect("remove");
    assert_eq!(energy(&play(&drum_state)), 0.0);
    let mut plugin = OwPlugin::<SAMPLER>::default();
    restore(plugin.parameters(), &sampler_state).expect("restores");
    assert_eq!(energy(&render_plugin(&mut plugin)), 0.0);
    let slot = plugin.parameters().samples.as_ref().expect("a sampler");
    assert!(!slot.problems().is_empty(), "the missing file is reported");
    assert!(slot.spec().sample.is_some(), "the path is kept");
}

#[test]
fn an_sfz_loads_beside_its_samples_and_a_new_list_reaches_a_running_instance() {
    const SAMPLER: usize = 2;
    let samples = Samples::new();
    let sfz = samples.folder.path().join("kit.sfz");
    std::fs::write(
        &sfz,
        "<region> lokey=0 hikey=127 pitch_keycenter=60 sample=hit1.wav\n",
    )
    .expect("write SFZ");
    let spec = SampleSpec {
        sfz: Some(sfz.to_str().expect("UTF-8").to_owned()),
        ..SampleSpec::default()
    };
    let mut plugin = OwPlugin::<SAMPLER>::default();
    let slot = plugin.parameters().samples.clone().expect("a sampler");
    slot.set(spec.clone()).expect("loads");
    assert_eq!(slot.problems(), Vec::<String>::new());
    assert!(energy(&render_plugin(&mut plugin)) > 0.0);

    // Loaded after activation: the audio thread takes it over.
    let mut device = EXPORTS[SAMPLER].info.create(RATE, MAX_BLOCK);
    let empty = ow_plugins::samples::SampleSlot::new(false);
    empty.install(device.as_mut());
    empty.set(spec).expect("loads");
    empty.sync(device.as_mut());
    let mut left = vec![0.0; MAX_BLOCK];
    let mut right = vec![0.0; MAX_BLOCK];
    device.process(
        &mut [&mut left, &mut right],
        &[ow_dsp::Event::note_on(0, 60, 100)],
    );
    assert!(energy(&[left, right]) > 0.0);
}

#[test]
fn a_network_path_in_an_sfz_is_reported_and_not_opened() {
    let folder = tempfile::tempdir().expect("temporary folder");
    let sfz = folder.path().join("kit.sfz");
    // `//` starts a comment in an SFZ, so a pack spells its share with backslashes.
    for text in [
        "<region> sample=\\\\server.invalid\\share\\a.wav\n",
        "<control> default_path=\\\\server.invalid\\share\\\n<region> sample=a.wav\n",
    ] {
        std::fs::write(&sfz, text).expect("write SFZ");
        let slot = ow_plugins::samples::SampleSlot::new(false);
        slot.set(SampleSpec {
            sfz: Some(sfz.to_str().expect("UTF-8").to_owned()),
            ..SampleSpec::default()
        })
        .expect("the SFZ itself is local");
        // The message is the refusal's own, not the operating system's about a file it looked for.
        let problems = slot.problems();
        assert!(
            problems
                .iter()
                .any(|p| p.ends_with("a.wav: network paths are not loaded")),
            "{text}: {problems:?}"
        );
    }
}

/// The state as the CLAP and VST3 wrappers make and apply it: the ids and pointers of
/// `param_map` and the persisted fields, without this crate's `save` and `restore`.
fn host_round_trip<const K: usize>() {
    let samples = Samples::new();
    let mut first = configured::<K>(&samples);
    let mut second = OwPlugin::<K>::default();
    let (from, to) = (first.parameters().clone(), second.parameters().clone());
    let saved = from.param_map();
    let mut ids: Vec<&str> = saved.iter().map(|(id, _, _)| id.as_str()).collect();
    let mut expected: Vec<String> = from.info.params.iter().map(|p| host_id(p.id)).collect();
    if from.info.sidechain {
        expected.push(SIDECHAIN_ID.to_owned());
    }
    ids.sort_unstable();
    expected.sort_unstable();
    assert_eq!(ids, expected, "{}: what the host saves", EXPORTS[K].name);
    let loaded = to.param_map();
    for (id, ptr, _) in &saved {
        let (_, target, _) = loaded
            .iter()
            .find(|(other, _, _)| other == id)
            .expect("the same ids");
        // SAFETY: nothing else touches the parameters, and each pointer matches its variant.
        unsafe {
            match (ptr, target) {
                (ParamPtr::FloatParam(a), ParamPtr::FloatParam(b)) => {
                    (**b)._internal_set_plain_value((**a).value());
                }
                (ParamPtr::IntParam(a), ParamPtr::IntParam(b)) => {
                    (**b)._internal_set_plain_value((**a).value());
                }
                (ParamPtr::BoolParam(a), ParamPtr::BoolParam(b)) => {
                    (**b)._internal_set_plain_value((**a).value());
                }
                _ => panic!("{id}: unexpected kind of parameter"),
            }
        }
    }
    to.deserialize_fields(&from.serialize_fields());
    assert_eq!(save(&to), save(&from), "{}", EXPORTS[K].name);
    let expected = render_plugin(&mut first);
    assert_eq!(render_plugin(&mut second), expected, "{}", EXPORTS[K].name);
}

#[test]
fn what_the_host_saves_restores_every_parameter_and_the_samples() {
    for_each_plugin!(host_round_trip);
}

#[test]
fn a_sample_path_of_another_system_is_kept_and_not_read() {
    const SAMPLER: usize = 2;
    assert_eq!(exported("sampler"), SAMPLER);
    let foreign = if cfg!(windows) {
        "/Users/someone/Samples/kick.wav"
    } else {
        "C:\\Samples\\kick.wav"
    };
    let list = serde_json::json!({"version": 1, "sample": foreign}).to_string();
    let empty = save(OwPlugin::<SAMPLER>::default().parameters());
    let plugin = OwPlugin::<SAMPLER>::default();
    restore(plugin.parameters(), &with_samples(&empty, &list)).expect("restores");
    let slot = plugin.parameters().samples.as_ref().expect("a sampler");
    assert_eq!(slot.spec().sample.as_deref(), Some(foreign));
    assert!(
        slot.problems().iter().any(|p| p.contains("this system")),
        "{:?}",
        slot.problems()
    );
    let saved: serde_json::Value = serde_json::from_slice(&save(plugin.parameters())).unwrap();
    let kept = saved["fields"][SAMPLES_FIELD].as_str().unwrap();
    assert_eq!(
        SampleSpec::parse(kept, false).unwrap().sample.as_deref(),
        Some(foreign)
    );
}
