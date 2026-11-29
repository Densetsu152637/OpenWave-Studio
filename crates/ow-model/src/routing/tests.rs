use super::*;
use crate::ids::{BusId, TrackId};
use crate::model::{AuxSend, Bus, Device, Track, TrackKind};

fn track(id: u64, output: Output) -> Track {
    let mut strip = Strip::default();
    strip.settings.output = output;
    Track {
        id: TrackId(id),
        name: format!("T{id}"),
        color: 0,
        kind: TrackKind::Audio,
        strip,
        instrument: None,
        input: None,
        monitor: Default::default(),
    }
}

fn bus(id: u64, output: Output) -> Bus {
    let mut strip = Strip::default();
    strip.settings.output = output;
    Bus {
        id: BusId(id),
        name: format!("B{id}"),
        color: 0,
        strip,
    }
}

fn send(target: u64) -> AuxSend {
    AuxSend {
        target: BusId(target),
        level_db: 0.0,
        pre_fader: false,
    }
}

/// Tracks 1 (to group bus 10) and 2 (to master, sending to reverb bus 11), track 3 (to bus 10),
/// bus 10 to master, bus 11 to master.
fn project() -> Project {
    let mut project = Project::new("r");
    project.tracks = vec![
        track(1, Output::Bus(BusId(10))),
        track(2, Output::Master),
        track(3, Output::Bus(BusId(10))),
    ];
    project.tracks[1].strip.sends = vec![send(11)];
    project.buses = vec![bus(10, Output::Master), bus(11, Output::Master)];
    project.next_id = 100;
    project
}

fn keyed(project: &mut Project, owner: MixerRef, source: MixerRef) {
    let id = DeviceId(50);
    project.devices.insert(
        id,
        Device {
            id,
            kind: "builtin.compressor".into(),
            name: "c".into(),
            enabled: true,
            params: Default::default(),
            state: vec![],
            sidechain: Some(source),
        },
    );
    match owner {
        MixerRef::Track(t) => project
            .tracks
            .iter_mut()
            .find(|x| x.id == t)
            .unwrap()
            .strip
            .inserts
            .push(id),
        MixerRef::Bus(b) => project
            .buses
            .iter_mut()
            .find(|x| x.id == b)
            .unwrap()
            .strip
            .inserts
            .push(id),
        MixerRef::Master => project.master.inserts.push(id),
    }
}

const T1: MixerRef = MixerRef::Track(TrackId(1));
const T2: MixerRef = MixerRef::Track(TrackId(2));
const T3: MixerRef = MixerRef::Track(TrackId(3));
const B10: MixerRef = MixerRef::Bus(BusId(10));
const B11: MixerRef = MixerRef::Bus(BusId(11));

#[test]
fn routing_an_acyclic_mix_has_no_cycle() {
    let mut p = project();
    assert_eq!(find_cycle(&p), None);
    // A track keyed by another track is fine: the key flows sideways.
    keyed(&mut p, T1, T2);
    assert_eq!(find_cycle(&p), None);
    assert!(p.validate().is_ok());
}

#[test]
fn routing_a_bus_send_loop_is_named() {
    let mut p = project();
    p.buses[1].strip.sends = vec![send(10)];
    p.buses[0].strip.sends = vec![send(11)];
    let cycle = find_cycle(&p).expect("loop");
    assert_eq!(cycle.first(), cycle.last());
    assert!(cycle.contains(&B10) && cycle.contains(&B11));
    let text = describe_cycle(&p, &cycle);
    assert!(
        text.contains("bus \"B10\"") && text.contains("->"),
        "{text}"
    );
    let error = p.validate().unwrap_err();
    assert!(error.message.contains("loop"), "{error}");
}

#[test]
fn routing_sidechain_loops_are_cycles() {
    // A device on bus 10 keyed by a track that plays into bus 10: the key would come back.
    let mut p = project();
    keyed(&mut p, T1, B10);
    assert!(find_cycle(&p).is_some());
    // Keyed by its own strip.
    let mut p = project();
    keyed(&mut p, T2, T2);
    assert_eq!(find_cycle(&p), Some(vec![T2, T2]));
    // Keyed by the master, which everything reaches.
    let mut p = project();
    keyed(&mut p, T3, MixerRef::Master);
    assert!(find_cycle(&p).is_some());
}

#[test]
fn routing_solo_follows_groups_returns_and_solo_safe() {
    let mut p = project();
    let all = solo_cleared(&p);
    assert_eq!(all.len(), 6, "nothing soloed: every strip");

    // Soloing track 2 keeps its output (master) and its send return; the group and the other
    // tracks fall silent.
    p.tracks[1].strip.settings.solo = true;
    let cleared = solo_cleared(&p);
    assert!(cleared.contains(&T2) && cleared.contains(&B11) && cleared.contains(&MixerRef::Master));
    assert!(!cleared.contains(&T1) && !cleared.contains(&T3) && !cleared.contains(&B10));

    // Solo-safe keeps a strip regardless.
    p.tracks[0].strip.settings.solo_safe = true;
    assert!(solo_cleared(&p).contains(&T1));
    p.tracks[0].strip.settings.solo_safe = false;

    // Soloing the group bus keeps its members, but not a track that only sends to a soloed
    // return.
    p.tracks[1].strip.settings.solo = false;
    p.buses[0].strip.settings.solo = true;
    let cleared = solo_cleared(&p);
    assert!(cleared.contains(&B10) && cleared.contains(&T1) && cleared.contains(&T3));
    assert!(!cleared.contains(&T2) && !cleared.contains(&B11));
    p.buses[0].strip.settings.solo = false;
    p.buses[1].strip.settings.solo = true;
    let cleared = solo_cleared(&p);
    assert!(cleared.contains(&B11) && !cleared.contains(&T2));

    // The master's own solo flag means nothing.
    let mut p = project();
    p.master.settings.solo = true;
    assert_eq!(solo_cleared(&p).len(), 6);
}

#[test]
fn routing_pan_law_names_are_stable() {
    let names: Vec<String> = PanLaw::ALL
        .iter()
        .map(|law| serde_json::to_string(law).unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "\"linear_0db\"",
            "\"constant_power_3db\"",
            "\"compromise_4_5db\"",
            "\"linear_6db\""
        ]
    );
    assert_eq!(PanLaw::default(), PanLaw::ConstantPower3Db);
}

#[test]
fn routing_a_soloed_group_keeps_its_members_sends() {
    // Track 1 plays into group bus 10 and sends to return bus 11.
    let mut p = project();
    p.tracks[0].strip.sends = vec![send(11)];
    p.buses[0].strip.settings.solo = true;
    let cleared = solo_cleared(&p);
    assert!(cleared.contains(&T1) && cleared.contains(&B10));
    assert!(cleared.contains(&B11), "the member's return keeps sounding");
    assert!(
        !cleared.contains(&T2),
        "a non-member sending to that return stays silent"
    );
}
