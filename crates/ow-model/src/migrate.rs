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
pub const CHAIN: &[Migration] = &[v1_to_v2, v2_to_v3, v3_to_v4];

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
/// Up to version 3 a device's `sidechain` source was stored but never connected, and the check
/// on it ignored strips' routing to the master, so a file could name a source that its own strip
/// feeds (a bus compressor keyed from the master). Version 4 feeds sources into the graph, where
/// such a source is a feedback loop, so this step clears every sidechain source that would close
/// one: sources are kept one by one in device id order while the flow stays acyclic. Clearing
/// one changes nothing audible, since it was never connected. The step reads the version 3
/// shapes from the JSON tree alone (no model types), so later model changes cannot break it;
/// shapes it does not recognise are left for deserialization to reject.
fn v3_to_v4(doc: &mut Value) -> Result<(), String> {
    let object = doc.as_object_mut().ok_or("not an object")?;
    if let Some(settings) = object.get_mut("settings").and_then(Value::as_object_mut) {
        settings
            .entry("pan_law")
            .or_insert_with(|| Value::from("constant_power_3db"));
    }
    v3_flow::drop_looping_sidechains(doc);
    Ok(())
}

/// The version 3 signal flow, read from JSON for [`v3_to_v4`].
mod v3_flow {
    use std::collections::{BTreeMap, BTreeSet};

    use serde_json::Value;

    /// A strip: `(0, 0)` is the master, `(1, id)` a track, `(2, id)` a bus.
    type Node = (u8, u64);
    const MASTER: Node = (0, 0);

    /// A version 3 `MixerRef` or `Output`.
    fn node(value: &Value) -> Option<Node> {
        if value.as_str() == Some("master") {
            return Some(MASTER);
        }
        let object = value.as_object()?;
        if let Some(id) = object.get("track").and_then(Value::as_u64) {
            return Some((1, id));
        }
        object.get("bus").and_then(Value::as_u64).map(|id| (2, id))
    }

    fn ids(value: Option<&Value>) -> Vec<u64> {
        value
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default()
    }

    /// Strips with their audio edges (output and sends), and the strip holding each device.
    struct Flow {
        audio: BTreeMap<Node, Vec<Node>>,
        owner: BTreeMap<u64, Node>,
    }

    fn read(doc: &Value) -> Flow {
        let mut flow = Flow {
            audio: BTreeMap::new(),
            owner: BTreeMap::new(),
        };
        let mut strip = |at: Node, strip: Option<&Value>, instrument: Option<u64>| {
            let targets = flow.audio.entry(at).or_default();
            if at != MASTER {
                let output = strip
                    .and_then(|s| s.pointer("/settings/output"))
                    .and_then(node)
                    .unwrap_or(MASTER);
                targets.push(output);
                let sends = strip.and_then(|s| s.get("sends")).and_then(Value::as_array);
                for send in sends.into_iter().flatten() {
                    if let Some(bus) = send.get("target").and_then(Value::as_u64) {
                        targets.push((2, bus));
                    }
                }
            }
            for device in ids(strip.and_then(|s| s.get("inserts")))
                .into_iter()
                .chain(instrument)
            {
                flow.owner.insert(device, at);
            }
        };
        let list = |key: &str| doc.get(key).and_then(Value::as_array).into_iter().flatten();
        for track in list("tracks") {
            if let Some(id) = track.get("id").and_then(Value::as_u64) {
                let instrument = track.get("instrument").and_then(Value::as_u64);
                strip((1, id), track.get("strip"), instrument);
            }
        }
        for bus in list("buses") {
            if let Some(id) = bus.get("id").and_then(Value::as_u64) {
                strip((2, id), bus.get("strip"), None);
            }
        }
        strip(MASTER, doc.get("master"), None);
        flow
    }

    fn acyclic(edges: &BTreeMap<Node, Vec<Node>>) -> bool {
        let mut state: BTreeMap<Node, u8> = BTreeMap::new();
        for &start in edges.keys() {
            if state.contains_key(&start) {
                continue;
            }
            let mut stack = vec![(start, 0_usize)];
            state.insert(start, 1);
            while let Some((at, next)) = stack.last().copied() {
                match edges.get(&at).and_then(|targets| targets.get(next)) {
                    Some(&target) => {
                        if let Some(top) = stack.last_mut() {
                            top.1 += 1;
                        }
                        match state.get(&target) {
                            Some(1) => return false,
                            Some(_) => {}
                            None => {
                                state.insert(target, 1);
                                stack.push((target, 0));
                            }
                        }
                    }
                    None => {
                        state.insert(at, 2);
                        stack.pop();
                    }
                }
            }
        }
        true
    }

    pub(super) fn drop_looping_sidechains(doc: &mut Value) {
        let flow = read(doc);
        let mut edges = flow.audio;
        if !acyclic(&edges) {
            // Buses already loop without any sidechain: validation rejects the file.
            return;
        }
        let Some(devices) = doc.get_mut("devices").and_then(Value::as_array_mut) else {
            return;
        };
        let mut order: Vec<(u64, usize)> = devices
            .iter()
            .enumerate()
            .filter_map(|(index, d)| Some((d.get("id")?.as_u64()?, index)))
            .collect();
        order.sort_unstable();
        let mut dropped: BTreeSet<usize> = BTreeSet::new();
        for (id, index) in order {
            let Some(source) = devices[index].get("sidechain").and_then(node) else {
                continue;
            };
            let Some(&owner) = flow.owner.get(&id) else {
                continue;
            };
            edges.entry(source).or_default().push(owner);
            if !acyclic(&edges) {
                if let Some(targets) = edges.get_mut(&source) {
                    targets.pop();
                }
                dropped.insert(index);
            }
        }
        for index in dropped {
            if let Some(device) = devices[index].as_object_mut() {
                device.insert("sidechain".into(), Value::Null);
            }
        }
    }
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
