//! Forward migration of `project.json` between format versions.
//!
//! Each step rewrites the parsed JSON of version `N` into version `N + 1` before it is
//! deserialized into the current model, so the model never carries old shapes. A project file
//! from version `N` therefore keeps loading as long as the chain from `N` to
//! [`FORMAT_VERSION`] is complete. Every version keeps a golden file under
//! `tests/fixtures/` that the `serde` tests load.

use serde_json::Value;

use crate::format::{FORMAT_VERSION, FormatError};

/// One migration step: rewrites the document in place from version `N` to `N + 1` (the runner
/// updates `format_version`).
pub type Migration = fn(&mut Value) -> Result<(), String>;

/// The oldest format version ever written; `CHAIN[0]` migrates it to the next.
pub const FIRST_VERSION: u32 = 1;

/// The steps from [`FIRST_VERSION`] up to [`FORMAT_VERSION`]: entry `i` migrates version
/// `FIRST_VERSION + i`.
pub const CHAIN: &[Migration] = &[v1_to_v2, v2_to_v3, v3_to_v4, v4_to_v5, v5_to_v6];

/// Version 2 adds the recording fields: a track's `input` and `monitor`, a clip's `take` and
/// the settings' `punch_range` and `punch_enabled`. All have serde defaults that mean what a
/// version 1 file implies (default input, no monitoring, no take, no punch), so nothing is
/// rewritten; the step exists so the chain is complete and the version moves on.
fn v1_to_v2(doc: &mut Value) -> Result<(), String> {
    if doc.is_object() {
        Ok(())
    } else {
        Err("not an object".into())
    }
}

/// Version 3 adds the smart-tempo fields: a media item's detected `tempo` and `key` and an audio
/// clip's `warp`. Absent means what version 2 implies (nothing detected, the clip plays as it
/// is), and the serializer leaves them out when unset, so nothing is rewritten here either.
fn v2_to_v3(doc: &mut Value) -> Result<(), String> {
    if doc.is_object() {
        Ok(())
    } else {
        Err("not an object".into())
    }
}

/// Version 4 adds the mixer's pan law (`settings.pan_law`) and connects sidechain inputs.
///
/// Versions up to 3 always panned mono sources with the -3 dB constant-power law, so a file
/// without the field gets that law written in explicitly (the serde default agrees; writing it
/// keeps the step correct should the default ever change).
///
/// Up to version 3 a device's `sidechain` source was stored but never connected: no device ever
/// heard it. Version 4 feeds sources into the graph, so keeping them would change how an old
/// project sounds (a compressor that followed its own input would start ducking from the key),
/// and some could even close a feedback loop (earlier checks ignored routing to the master). The
/// step therefore clears every sidechain source, which keeps the sound exactly as it was. It
/// works on the JSON tree alone (no model types), so later model changes cannot break it; a
/// device that is not an object is left for deserialization to reject.
fn v3_to_v4(doc: &mut Value) -> Result<(), String> {
    let object = doc.as_object_mut().ok_or("not an object")?;
    if let Some(settings) = object.get_mut("settings").and_then(Value::as_object_mut) {
        settings
            .entry("pan_law")
            .or_insert_with(|| Value::from("constant_power_3db"));
    }
    if let Some(devices) = object.get_mut("devices").and_then(Value::as_array_mut) {
        for device in devices.iter_mut().filter_map(Value::as_object_mut) {
            if device.contains_key("sidechain") {
                device.insert("sidechain".into(), Value::Null);
            }
        }
    }
    Ok(())
}

/// Version 5 adds automation (stage 21): a breakpoint's `shape`, a strip's `automation` mode,
/// the project's `midi_mappings`, and the strip parameters `mute` and `send`.
///
/// Up to version 4 every segment was a `curve` segment, every lane played (the read mode) and
/// there were no mappings, so the step writes exactly that: `shape: "curve"` on every point of
/// every lane, `automation: "read"` on every strip, and an empty mapping list. The serde
/// defaults agree; writing the values keeps the step correct should a default change. Like the
/// other steps it works on the JSON tree alone, so later model changes cannot break it; an entry
/// that is not an object is left for deserialization to reject.
fn v4_to_v5(doc: &mut Value) -> Result<(), String> {
    let object = doc.as_object_mut().ok_or("not an object")?;
    let read_mode = |strip: &mut Value| {
        if let Some(strip) = strip.as_object_mut() {
            strip
                .entry("automation")
                .or_insert_with(|| Value::from("read"));
        }
    };
    for list in ["tracks", "buses"] {
        if let Some(items) = object.get_mut(list).and_then(Value::as_array_mut) {
            for item in items.iter_mut().filter_map(Value::as_object_mut) {
                if let Some(strip) = item.get_mut("strip") {
                    read_mode(strip);
                }
            }
        }
    }
    if let Some(master) = object.get_mut("master") {
        read_mode(master);
    }
    if let Some(lanes) = object.get_mut("automation").and_then(Value::as_array_mut) {
        for lane in lanes.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(points) = lane.get_mut("points").and_then(Value::as_array_mut) {
                for point in points.iter_mut().filter_map(Value::as_object_mut) {
                    point.entry("shape").or_insert_with(|| Value::from("curve"));
                }
            }
        }
    }
    object
        .entry("midi_mappings")
        .or_insert_with(|| Value::Array(Vec::new()));
    Ok(())
}

/// Version 6 adds the step sequencer (stage 18): a pattern's step grid (`steps`,
/// `step_length`, `swing`, `seed` and `channels`).
///
/// Up to version 5 a pattern held notes only, so the step writes what that meant: an empty
/// grid (no channels, so nothing more plays) of 16 sixteenth-note steps, straight, seed 0. The
/// serde defaults agree; writing the values keeps the step correct should a default change.
/// Like the other steps it works on the JSON tree alone; a pattern that is not an object is
/// left for deserialization to reject.
fn v5_to_v6(doc: &mut Value) -> Result<(), String> {
    let object = doc.as_object_mut().ok_or("not an object")?;
    if let Some(patterns) = object.get_mut("patterns").and_then(Value::as_array_mut) {
        for pattern in patterns.iter_mut().filter_map(Value::as_object_mut) {
            pattern.entry("steps").or_insert_with(|| Value::from(16));
            pattern
                .entry("step_length")
                .or_insert_with(|| Value::from(0.25));
            pattern.entry("swing").or_insert_with(|| Value::from(0.0));
            pattern.entry("seed").or_insert_with(|| Value::from(0));
            pattern
                .entry("channels")
                .or_insert_with(|| Value::Array(Vec::new()));
        }
    }
    Ok(())
}

/// Migrates `value` from `from` to the current version using the built-in chain.
pub fn migrate(value: &mut Value, from: u32) -> Result<(), FormatError> {
    migrate_chain(value, from, FORMAT_VERSION, FIRST_VERSION, CHAIN)
}

/// Runs the steps of `chain` (whose first entry migrates `chain_start`) from version `from`
/// up to `target`, updating `format_version` after each step.
pub fn migrate_chain(
    value: &mut Value,
    from: u32,
    target: u32,
    chain_start: u32,
    chain: &[Migration],
) -> Result<(), FormatError> {
    for version in from..target {
        let step = version
            .checked_sub(chain_start)
            .and_then(|index| chain.get(index as usize))
            .ok_or_else(|| {
                FormatError::Migration(format!("no migration from version {version}"))
            })?;
        step(value).map_err(|why| {
            FormatError::Migration(format!("version {version} to {}: {why}", version + 1))
        })?;
        match value.as_object_mut() {
            Some(object) => {
                object.insert("format_version".into(), Value::from(version + 1));
            }
            None => {
                return Err(FormatError::Migration(
                    "the project is not a JSON object".into(),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_chain_reaches_the_current_version() {
        assert_eq!(CHAIN.len() as u32, FORMAT_VERSION - FIRST_VERSION);
    }
}
