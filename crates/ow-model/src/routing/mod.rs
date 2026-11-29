//! Mixer routing: the pan law setting and the signal-flow questions the editor, the compiler and
//! the UI all ask of a project.
//!
//! Signal flows between strips along three kinds of edge:
//!
//! * a strip's **output** (to the master or a bus), which is how tracks join a bus used as a group;
//! * its **sends** (pre- or post-fader, to buses);
//! * **sidechain** edges: a device that names a source strip in [`Device::sidechain`] receives that
//!   strip's signal, so the source feeds the strip holding the device. The engine taps the source
//!   pre-fader (after its inserts and pan, before its fader, mute and solo), so the key does not
//!   change when the source is muted, soloed out or its fader moves.
//!
//! Every edge points from the strip that sends audio to the strip that receives it. The graph must
//! be acyclic: [`find_cycle`] names a loop, and every edit that could close one is refused with
//! [`EditError::RoutingCycle`](crate::EditError::RoutingCycle) before it reaches the engine.
//!
//! [`solo_cleared`] implements solo: see its documentation for the rules.
//!
//! [`Device::sidechain`]: crate::Device::sidechain

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::ids::DeviceId;
use crate::model::{MixerRef, Output, Project, Strip};

/// How a strip's pan control splits a mono source between left and right (format version 4).
///
/// The law sets the level of a centred mono source; at the sides every law is `1` on the near
/// side and `0` on the far one. Strips that carry stereo (stereo audio, buses, the master) use
/// balance instead and are not affected. The engine's `pan_gains` computes the gains.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PanLaw {
    /// 0 dB at the centre: each side stays at unity until the pan moves away from it, then
    /// falls linearly (a centred source is as loud as a hard-panned one on its side, so the
    /// centre sums 6 dB louder in mono).
    #[serde(rename = "linear_0db")]
    Linear0Db,
    /// -3 dB at the centre, constant power (`cos`/`sin`): the summed power is the same at every
    /// position. The default, and what format versions 1 to 3 implied.
    #[default]
    #[serde(rename = "constant_power_3db")]
    ConstantPower3Db,
    /// -4.5 dB at the centre: the geometric mean of the constant-power and -6 dB laws.
    #[serde(rename = "compromise_4_5db")]
    Compromise4_5Db,
    /// -6 dB at the centre, linear amplitude: the mono sum is constant at every position.
    #[serde(rename = "linear_6db")]
    Linear6Db,
}

impl PanLaw {
    /// Every law, in menu order.
    pub const ALL: [PanLaw; 4] = [
        PanLaw::Linear0Db,
        PanLaw::ConstantPower3Db,
        PanLaw::Compromise4_5Db,
        PanLaw::Linear6Db,
    ];
}

/// One strip and the strips its signal goes to directly.
fn edges(project: &Project) -> BTreeMap<MixerRef, Vec<MixerRef>> {
    let mut edges: BTreeMap<MixerRef, Vec<MixerRef>> = BTreeMap::new();
    let mut sidechains: Vec<(MixerRef, MixerRef)> = Vec::new();
    let mut add = |at: MixerRef, strip: &Strip, instrument: Option<DeviceId>| {
        let targets = edges.entry(at).or_default();
        if let Output::Bus(bus) = strip.settings.output
            && at != MixerRef::Master
        {
            targets.push(MixerRef::Bus(bus));
        } else if at != MixerRef::Master {
            targets.push(MixerRef::Master);
        }
        targets.extend(strip.sends.iter().map(|send| MixerRef::Bus(send.target)));
        for device in strip.inserts.iter().copied().chain(instrument) {
            if let Some(source) = project.devices.get(&device).and_then(|d| d.sidechain) {
                sidechains.push((source, at));
            }
        }
    };
    for track in &project.tracks {
        add(MixerRef::Track(track.id), &track.strip, track.instrument);
    }
    for bus in &project.buses {
        add(MixerRef::Bus(bus.id), &bus.strip, None);
    }
    add(MixerRef::Master, &project.master, None);
    for (source, owner) in sidechains {
        edges.entry(source).or_default().push(owner);
    }
    edges
}

/// A loop in the signal flow, if there is one: the strips along it, starting and ending with the
/// same strip (`[a, b, a]` for a bus that sends to a bus that routes back). Follows outputs,
/// sends and sidechain sources. Iterative, so a long chain in a hostile file cannot overflow the
/// stack.
pub fn find_cycle(project: &Project) -> Option<Vec<MixerRef>> {
    let edges = edges(project);
    // 0 = unvisited, 1 = on the current path, 2 = done.
    let mut state: BTreeMap<MixerRef, u8> = BTreeMap::new();
    for &start in edges.keys() {
        if state.get(&start).copied().unwrap_or(0) != 0 {
            continue;
        }
        let mut stack = vec![(start, 0_usize)];
        state.insert(start, 1);
        while let Some((node, next)) = stack.last().copied() {
            let targets = edges.get(&node).map(Vec::as_slice).unwrap_or(&[]);
            if let Some(&target) = targets.get(next) {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
                match state.get(&target).copied().unwrap_or(0) {
                    1 => {
                        let from = stack.iter().position(|(n, _)| *n == target).unwrap_or(0);
                        let mut cycle: Vec<MixerRef> =
                            stack[from..].iter().map(|(n, _)| *n).collect();
                        cycle.push(target);
                        return Some(cycle);
                    }
                    0 => {
                        state.insert(target, 1);
                        stack.push((target, 0));
                    }
                    _ => {}
                }
            } else {
                state.insert(node, 2);
                stack.pop();
            }
        }
    }
    None
}

/// A strip's display name for messages: the track or bus name, or "Master".
pub fn strip_name(project: &Project, strip: MixerRef) -> String {
    match strip {
        MixerRef::Track(id) => project.track(id).map_or_else(
            || format!("track {}", id.0),
            |t| format!("track \"{}\"", t.name),
        ),
        MixerRef::Bus(id) => project.bus(id).map_or_else(
            || format!("bus {}", id.0),
            |b| format!("bus \"{}\"", b.name),
        ),
        MixerRef::Master => "the master".into(),
    }
}

/// `a -> b -> a` with strip names, for the error that refuses a cycle.
pub fn describe_cycle(project: &Project, cycle: &[MixerRef]) -> String {
    cycle
        .iter()
        .map(|strip| strip_name(project, *strip))
        .collect::<Vec<_>>()
        .join(" -> ")
}

/// The strips that solo leaves audible (mute aside); every strip when nothing is soloed.
///
/// Solo is in force when any track or bus has `solo` set (the master's flag means nothing). A
/// strip then stays audible when it is
///
/// * soloed itself, or solo-safe, or the master;
/// * downstream of a soloed strip, through outputs and sends (the bus a soloed track plays
///   into, and the reverb return it sends to, keep sounding);
/// * upstream of a soloed strip through output routing (soloing a bus used as a group keeps its
///   member tracks, and the buses feeding it, sounding), or downstream of such a member (the
///   returns a soloed group's members send to keep sounding).
///
/// Tracks that only send to a soloed bus stay silent: their sends would carry their dry level
/// into the mix through their own outputs. Sidechain keys are tapped before the fader, so solo
/// never silences a key.
pub fn solo_cleared(project: &Project) -> BTreeSet<MixerRef> {
    let mut all: Vec<(MixerRef, &Strip)> = project
        .tracks
        .iter()
        .map(|t| (MixerRef::Track(t.id), &t.strip))
        .chain(
            project
                .buses
                .iter()
                .map(|b| (MixerRef::Bus(b.id), &b.strip)),
        )
        .collect();
    let soloed: Vec<MixerRef> = all
        .iter()
        .filter(|(_, strip)| strip.settings.solo)
        .map(|(at, _)| *at)
        .collect();
    all.push((MixerRef::Master, &project.master));
    if soloed.is_empty() {
        return all.into_iter().map(|(at, _)| at).collect();
    }
    let mut cleared: BTreeSet<MixerRef> = all
        .iter()
        .filter(|(at, strip)| *at == MixerRef::Master || strip.settings.solo_safe)
        .map(|(at, _)| *at)
        .collect();
    // Downstream through outputs and sends (sidechain edges carry no audio to the mix).
    let mut down: BTreeMap<MixerRef, Vec<MixerRef>> = BTreeMap::new();
    // Upstream through outputs only: who routes into each strip.
    let mut up: BTreeMap<MixerRef, Vec<MixerRef>> = BTreeMap::new();
    for (at, strip) in &all {
        if *at == MixerRef::Master {
            continue;
        }
        let output = match strip.settings.output {
            Output::Master => MixerRef::Master,
            Output::Bus(bus) => MixerRef::Bus(bus),
        };
        let targets = down.entry(*at).or_default();
        targets.push(output);
        targets.extend(strip.sends.iter().map(|send| MixerRef::Bus(send.target)));
        up.entry(output).or_default().push(*at);
    }
    // Everything reachable from `start` in `graph`, the starts included.
    let walk = |graph: &BTreeMap<MixerRef, Vec<MixerRef>>, start: Vec<MixerRef>| {
        let mut seen: BTreeSet<MixerRef> = BTreeSet::new();
        let mut stack = start;
        while let Some(at) = stack.pop() {
            if seen.insert(at)
                && let Some(next) = graph.get(&at)
            {
                stack.extend(next.iter().copied());
            }
        }
        seen
    };
    // Upstream first (a soloed group's members), then downstream of all of them, so members
    // keep their own sends (a soloed group keeps its effect returns).
    let upstream = walk(&up, soloed);
    cleared.extend(walk(&down, upstream.into_iter().collect()));
    cleared
}

#[cfg(test)]
mod tests;
