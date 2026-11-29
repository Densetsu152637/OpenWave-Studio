//! Routing through the compiler (stage 19): feedback cycles are refused before the engine,
//! sidechain keys are graph edges aligned by delay compensation, buses used as groups sum their
//! members, and mute, solo and solo-safe follow the routing.

use std::path::Path;

use ow_engine::export::render_project;
use ow_engine::{CompileContext, CompileError, compile_project};
use ow_model::{
    AuxSend, Bus, BusId, Clip, ClipContent, Device, DeviceBundle, DeviceId, DeviceSlot,
    EditCommand, EditError, Editor, MediaId, MediaItem, MixerRef, Output, Owned, Project, Strip,
    StripSettings, Track, TrackId, TrackKind,
};

const RATE: u32 = 48_000;
const FRAMES: usize = 24_000;
/// Where the key media turns on, in frames.
const ONSET: usize = 12_000;
const COMPRESSOR: &str = "builtin.compressor";
const LIMITER: &str = "builtin.limiter";

fn write_wav(path: &Path, frames: u32, sample: impl Fn(u32) -> f32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for frame in 0..frames {
        writer.write_sample(sample(frame)).unwrap();
    }
    writer.finalize().unwrap();
}

/// Media: `sine` (440 Hz at 0.2), `dc` (a constant 0.25) and `burst` (silent, then a constant
/// 0.9 from frame [`ONSET`]), one second each.
struct Fixture {
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let audio = root.path().join("audio");
        std::fs::create_dir_all(&audio).unwrap();
        write_wav(&audio.join("sine.wav"), RATE, |f| {
            (0.2 * (std::f64::consts::TAU * 440.0 * f64::from(f) / f64::from(RATE)).sin()) as f32
        });
        write_wav(&audio.join("dc.wav"), RATE, |_| 0.25);
        write_wav(&audio.join("burst.wav"), RATE, |f| {
            if f as usize >= ONSET { 0.9 } else { 0.0 }
        });
        Self { root }
    }

    fn ctx(&self) -> CompileContext {
        CompileContext::new(self.root.path())
    }
}

struct Mix {
    editor: Editor,
}

impl Mix {
    fn new() -> Self {
        Self {
            editor: Editor::new(Project::new("routing")),
        }
    }

    fn project(&self) -> &Project {
        self.editor.project()
    }

    fn media(&mut self, name: &str) -> MediaId {
        let id = self.editor.alloc_id().unwrap();
        self.editor
            .apply(EditCommand::AddMedia {
                item: MediaItem {
                    id,
                    name: name.into(),
                    path: format!("audio/{name}.wav"),
                    hash: "00".into(),
                    sample_rate: RATE,
                    channels: 1,
                    frames: u64::from(RATE),
                    tempo: None,
                    key: None,
                },
            })
            .unwrap();
        id
    }

    fn track(&mut self, media: MediaId, output: Output) -> TrackId {
        let id: TrackId = self.editor.alloc_id().unwrap();
        let clip = self.editor.alloc_id().unwrap();
        let index = self.project().tracks.len();
        let mut bundle = Owned::new(Track {
            id,
            name: format!("track {}", id.0),
            color: 0,
            kind: TrackKind::Audio,
            strip: Strip {
                settings: StripSettings {
                    output,
                    ..StripSettings::default()
                },
                ..Strip::default()
            },
            instrument: None,
            input: None,
            monitor: Default::default(),
        });
        bundle.clips.push(Clip {
            id: clip,
            track: id,
            name: "c".into(),
            start: 0.0,
            length: 4.0,
            muted: false,
            content: ClipContent::Audio {
                media,
                source_offset: 0,
                gain_db: 0.0,
                fade_in: 0.0,
                fade_out: 0.0,
                warp: None,
            },
            take: None,
        });
        self.editor
            .apply(EditCommand::InsertTrack {
                index,
                bundle: Box::new(bundle),
            })
            .unwrap();
        id
    }

    fn bus(&mut self, name: &str, output: Output) -> BusId {
        let id: BusId = self.editor.alloc_id().unwrap();
        let index = self.project().buses.len();
        self.editor
            .apply(EditCommand::InsertBus {
                index,
                bundle: Box::new(Owned::new(Bus {
                    id,
                    name: name.into(),
                    color: 0,
                    strip: Strip {
                        settings: StripSettings {
                            output,
                            ..StripSettings::default()
                        },
                        ..Strip::default()
                    },
                })),
            })
            .unwrap();
        id
    }

    fn insert(&mut self, strip: MixerRef, kind: &str, params: &[(u32, f64)]) -> DeviceId {
        let id: DeviceId = self.editor.alloc_id().unwrap();
        let index = self.project().strip(strip).unwrap().inserts.len();
        self.editor
            .apply(EditCommand::InsertDevice {
                slot: DeviceSlot::Insert { strip, index },
                bundle: Box::new(DeviceBundle {
                    device: Device {
                        id,
                        kind: kind.into(),
                        name: kind.into(),
                        enabled: true,
                        params: params.iter().copied().collect(),
                        state: vec![],
                        sidechain: None,
                    },
                    lanes: vec![],
                }),
            })
            .unwrap();
        id
    }

    fn key(&mut self, device: DeviceId, source: Option<MixerRef>) -> Result<(), EditError> {
        self.editor
            .apply(EditCommand::SetDeviceSidechain { device, source })
            .map(|_| ())
    }

    fn change(&mut self, strip: MixerRef, change: impl FnOnce(&mut StripSettings)) {
        let mut settings = self.project().strip(strip).unwrap().settings;
        change(&mut settings);
        self.editor
            .apply(EditCommand::SetStripSettings {
                target: strip,
                settings,
            })
            .unwrap();
    }

    fn set_output(&mut self, strip: MixerRef, output: Output) -> Result<(), EditError> {
        let mut settings = self.project().strip(strip).unwrap().settings;
        settings.output = output;
        self.editor
            .apply(EditCommand::SetStripSettings {
                target: strip,
                settings,
            })
            .map(|_| ())
    }

    fn send(&mut self, strip: MixerRef, target: BusId) -> Result<(), EditError> {
        self.editor
            .apply(EditCommand::SetSends {
                target: strip,
                sends: vec![AuxSend {
                    target,
                    level_db: 0.0,
                    pre_fader: false,
                }],
            })
            .map(|_| ())
    }
}

fn render(fixture: &Fixture, project: &Project) -> Vec<f32> {
    render_project(project, &fixture.ctx(), FRAMES).unwrap()
}

/// Left channel of an interleaved render.
fn left(signal: &[f32]) -> Vec<f32> {
    signal.chunks(2).map(|frame| frame[0]).collect()
}

/// RMS of the left channel from frame 2000 on.
fn rms(signal: &[f32]) -> f64 {
    let tail: Vec<f64> = left(signal).into_iter().skip(2000).map(f64::from).collect();
    (tail.iter().map(|s| s * s).sum::<f64>() / tail.len() as f64).sqrt()
}

fn assert_cycle(result: Result<(), EditError>, names: &[&str]) {
    match result {
        Err(EditError::RoutingCycle(cycle)) => {
            for name in names {
                assert!(cycle.contains(name), "{cycle:?} names {name}");
            }
            let message = EditError::RoutingCycle(cycle).to_string();
            assert!(message.contains("back into itself"), "{message}");
        }
        other => panic!("expected a routing cycle, got {other:?}"),
    }
}

#[test]
fn routing_feedback_cycles_are_rejected_before_the_engine() {
    let mut mix = Mix::new();
    let a = mix.bus("Alpha", Output::Master);
    let b = mix.bus("Beta", Output::Bus(a));
    let before = mix.project().clone();
    // Bus to bus: Alpha routing into Beta, which routes into Alpha.
    assert_cycle(
        mix.set_output(MixerRef::Bus(a), Output::Bus(b)),
        &["Alpha", "Beta"],
    );
    // A send closing the same loop.
    assert_cycle(mix.send(MixerRef::Bus(a), b), &["Alpha", "Beta"]);
    // A bus sending to itself.
    assert_cycle(mix.send(MixerRef::Bus(a), a), &["Alpha"]);
    assert!(
        mix.project().same_content(&before),
        "refused edits change nothing"
    );

    // Sidechain edges: a compressor on Beta keyed from Alpha (which Beta feeds), a compressor on
    // Alpha keyed from its own strip or from the master (which everything feeds). Keying Alpha's
    // compressor from Beta is fine: Beta's signal already flows into Alpha.
    let on_beta = mix.insert(MixerRef::Bus(b), COMPRESSOR, &[]);
    assert_cycle(mix.key(on_beta, Some(MixerRef::Bus(a))), &["Alpha", "Beta"]);
    let compressor = mix.insert(MixerRef::Bus(a), COMPRESSOR, &[]);
    for (source, names) in [
        (MixerRef::Bus(a), &["Alpha"][..]),
        (MixerRef::Master, &["master"][..]),
    ] {
        assert_cycle(mix.key(compressor, Some(source)), names);
    }
    mix.key(compressor, Some(MixerRef::Bus(b))).unwrap();
    mix.key(compressor, None).unwrap();
    // An unrelated source is fine (a track key never loops: nothing feeds a track), and so is a
    // bus that does not depend on the keyed strip; routing the keyed strip into that bus then
    // closes a loop and is refused.
    let fixture = Fixture::new();
    let sine = mix.media("sine");
    let t = mix.track(sine, Output::Master);
    mix.key(compressor, Some(MixerRef::Track(t))).unwrap();
    let gamma = mix.bus("Gamma", Output::Master);
    mix.set_output(MixerRef::Track(t), Output::Bus(gamma))
        .unwrap();
    mix.key(compressor, Some(MixerRef::Bus(gamma))).unwrap();
    assert_cycle(
        mix.set_output(MixerRef::Bus(a), Output::Bus(gamma)),
        &["Alpha", "Gamma"],
    );
    assert_cycle(mix.send(MixerRef::Bus(a), gamma), &["Alpha", "Gamma"]);
    compile_project(mix.project(), &fixture.ctx(), RATE, 256).unwrap();

    // A project that bypassed the editor with a loop is a model error, never a graph error.
    let mut looped = mix.project().clone();
    looped
        .buses
        .iter_mut()
        .find(|bus| bus.id == a)
        .unwrap()
        .strip
        .settings
        .output = Output::Bus(b);
    match compile_project(&looped, &fixture.ctx(), RATE, 256) {
        Err(CompileError::Model(error)) => {
            assert!(error.message.contains("loop"), "{error}");
        }
        Err(other) => panic!("expected a model error, got {other}"),
        Ok(_) => panic!("a looped project compiled"),
    }
    let mut keyed = mix.project().clone();
    keyed.devices.get_mut(&compressor).unwrap().sidechain = Some(MixerRef::Master);
    assert!(matches!(
        compile_project(&keyed, &fixture.ctx(), RATE, 256),
        Err(CompileError::Model(_))
    ));
}

/// A DC track compressed by a key from another track. The key's onset sets where the gain drops.
struct Ducking {
    mix: Mix,
    compressor: DeviceId,
    key: TrackId,
    target: TrackId,
}

fn ducking() -> Ducking {
    let mut mix = Mix::new();
    let dc = mix.media("dc");
    let burst = mix.media("burst");
    let target = mix.track(dc, Output::Master);
    let key = mix.track(burst, Output::Master);
    // The key's own output is muted: the key is tapped before the fader, so it still keys.
    mix.change(MixerRef::Track(key), |s| s.mute = true);
    let compressor = mix.insert(
        MixerRef::Track(target),
        COMPRESSOR,
        &[(0, -20.0), (1, 20.0), (2, 0.0001), (3, 0.5)],
    );
    mix.key(compressor, Some(MixerRef::Track(key))).unwrap();
    Ducking {
        mix,
        compressor,
        key,
        target,
    }
}

/// First frame at which the left channel falls below 95 % of its level at frame 1000.
fn first_drop(signal: &[f32]) -> usize {
    let channel = left(signal);
    let baseline = channel[1000];
    assert!(baseline > 0.1, "the target plays: {baseline}");
    channel
        .iter()
        .position(|s| *s < baseline * 0.95)
        .expect("the key ducks the target")
}

#[test]
fn routing_sidechain_keys_duck_the_target_at_the_keys_onset() {
    let fixture = Fixture::new();
    let mut d = ducking();
    let out = render(&fixture, d.mix.project());
    assert_eq!(
        first_drop(&out),
        ONSET,
        "the gain drops when the key starts"
    );
    let level = left(&out)[ONSET + 4000];
    assert!(level < 0.1, "ducked hard: {level}");
    // Without the key the compressor follows its own (quiet, below threshold) input.
    d.mix.key(d.compressor, None).unwrap();
    let out = render(&fixture, d.mix.project());
    let channel = left(&out);
    assert!(
        (channel[ONSET + 4000] - channel[1000]).abs() < 1e-6,
        "unkeyed: no ducking"
    );
    let _ = (d.key, d.target);
}

#[test]
fn routing_sidechain_through_a_latent_device_stays_sample_aligned() {
    let fixture = Fixture::new();
    // 4 ms of lookahead on the key's strip: 192 frames of latency on the key path only.
    let mut d = ducking();
    d.mix
        .insert(MixerRef::Track(d.key), LIMITER, &[(0, 0.0), (2, 0.004)]);
    let compiled = compile_project(d.mix.project(), &fixture.ctx(), RATE, 256).unwrap();
    assert_eq!(compiled.plan.output_latency(), 192);
    let out = render(&fixture, d.mix.project());
    assert_eq!(
        first_drop(&out),
        ONSET,
        "the key is compensated: no 192-frame lag"
    );

    // Latency on the main path instead (before the compressor on the target) is compensated the
    // other way round: the key waits for the main signal.
    let mut d = ducking();
    let limiter: DeviceId = d.mix.editor.alloc_id().unwrap();
    d.mix
        .editor
        .apply(EditCommand::InsertDevice {
            slot: DeviceSlot::Insert {
                strip: MixerRef::Track(d.target),
                index: 0,
            },
            bundle: Box::new(DeviceBundle {
                device: Device {
                    id: limiter,
                    kind: LIMITER.into(),
                    name: "limiter".into(),
                    enabled: true,
                    params: [(0, 0.0), (2, 0.004)].into_iter().collect(),
                    state: vec![],
                    sidechain: None,
                },
                lanes: vec![],
            }),
        })
        .unwrap();
    let out = render(&fixture, d.mix.project());
    assert_eq!(
        first_drop(&out),
        ONSET,
        "main-path latency is compensated too"
    );

    // Through a bus: the key track routes into a bus with the latent device, and the key is
    // taken from the bus.
    let mut d = ducking();
    let keybus = d.mix.bus("Key bus", Output::Master);
    d.mix
        .set_output(MixerRef::Track(d.key), Output::Bus(keybus))
        .unwrap();
    d.mix.change(MixerRef::Track(d.key), |s| s.mute = false);
    d.mix.change(MixerRef::Bus(keybus), |s| s.mute = true);
    d.mix
        .insert(MixerRef::Bus(keybus), LIMITER, &[(0, 0.0), (2, 0.004)]);
    d.mix
        .key(d.compressor, Some(MixerRef::Bus(keybus)))
        .unwrap();
    let out = render(&fixture, d.mix.project());
    assert_eq!(first_drop(&out), ONSET, "keyed from a latent bus");
}

#[test]
fn routing_groups_and_buses_sum_their_members() {
    let fixture = Fixture::new();
    let mut mix = Mix::new();
    let sine = mix.media("sine");
    let dc = mix.media("dc");
    let outer = mix.bus("Outer", Output::Master);
    let group = mix.bus("Group", Output::Bus(outer));
    let a = mix.track(sine, Output::Bus(group));
    let b = mix.track(dc, Output::Bus(group));
    let c = mix.track(sine, Output::Master);
    let only = |mix: &Mix, keep: &[TrackId]| {
        let mut project = mix.project().clone();
        for clip in project.clips.values_mut() {
            clip.muted = !keep.contains(&clip.track);
        }
        left(&render(&fixture, &project))
    };
    // The whole mix is the sample-wise sum of each member alone (the graph is linear).
    let all = only(&mix, &[a, b, c]);
    let parts: Vec<Vec<f32>> = [a, b, c].iter().map(|t| only(&mix, &[*t])).collect();
    for (frame, sample) in all.iter().enumerate().skip(100) {
        let sum: f32 = parts.iter().map(|p| p[frame]).sum();
        assert!(
            (sample - sum).abs() < 1e-5,
            "frame {frame}: {sample} vs {sum}"
        );
    }
    // The group's fader scales both members and only them; the outer bus scales the group.
    let before_a = rms(&interleave(&parts[0]));
    let before_c = rms(&interleave(&parts[2]));
    mix.change(MixerRef::Bus(group), |s| s.gain_db = -6.0206);
    let a_after = rms(&interleave(&only(&mix, &[a])));
    let c_after = rms(&interleave(&only(&mix, &[c])));
    assert!(
        (a_after / before_a - 0.5).abs() < 1e-3,
        "{a_after} {before_a}"
    );
    assert!((c_after - before_c).abs() < 1e-6);
    mix.change(MixerRef::Bus(outer), |s| s.gain_db = -6.0206);
    let a_twice = rms(&interleave(&only(&mix, &[a])));
    assert!((a_twice / before_a - 0.25).abs() < 1e-3);
}

fn interleave(channel: &[f32]) -> Vec<f32> {
    channel.iter().flat_map(|s| [*s, *s]).collect()
}

#[test]
fn routing_solo_mute_and_solo_safe_follow_the_routing() {
    let fixture = Fixture::new();
    let mut mix = Mix::new();
    let sine = mix.media("sine");
    let group = mix.bus("Group", Output::Master);
    let reverb = mix.bus("Reverb", Output::Master);
    let member = mix.track(sine, Output::Bus(group));
    let lead = mix.track(sine, Output::Master);
    mix.send(MixerRef::Track(lead), reverb).unwrap();
    let other = mix.track(sine, Output::Master);
    // Heard: each track alone, so its contribution can be checked under the solo state.
    let heard = |mix: &Mix, track: TrackId| {
        let mut project = mix.project().clone();
        for clip in project.clips.values_mut() {
            clip.muted = clip.track != track;
        }
        rms(&render(&fixture, &project))
    };
    let full = heard(&mix, other);
    assert!(full > 0.05);

    // Solo the lead: its reverb return keeps sounding (lead dry + return = twice), the member
    // and the other track fall silent.
    mix.change(MixerRef::Track(lead), |s| s.solo = true);
    assert!((heard(&mix, lead) / full - 2.0).abs() < 1e-3);
    assert_eq!(heard(&mix, member), 0.0);
    assert_eq!(heard(&mix, other), 0.0);
    // Solo-safe keeps the other track.
    mix.change(MixerRef::Track(other), |s| s.solo_safe = true);
    assert!((heard(&mix, other) / full - 1.0).abs() < 1e-3);
    mix.change(MixerRef::Track(other), |s| s.solo_safe = false);
    mix.change(MixerRef::Track(lead), |s| s.solo = false);

    // Solo the group: its member sounds through it, the rest is silent.
    mix.change(MixerRef::Bus(group), |s| s.solo = true);
    assert!((heard(&mix, member) / full - 1.0).abs() < 1e-3);
    assert_eq!(heard(&mix, lead), 0.0);
    assert_eq!(heard(&mix, other), 0.0);
    // Muting the soloed group silences its member too.
    mix.change(MixerRef::Bus(group), |s| s.mute = true);
    assert_eq!(heard(&mix, member), 0.0);
    mix.change(MixerRef::Bus(group), |s| {
        s.mute = false;
        s.solo = false;
    });

    // Nothing soloed: muting a member silences only it.
    mix.change(MixerRef::Track(member), |s| s.mute = true);
    assert_eq!(heard(&mix, member), 0.0);
    assert!((heard(&mix, other) / full - 1.0).abs() < 1e-3);
}

#[test]
fn routing_a_soloed_group_keeps_its_members_effect_returns() {
    let fixture = Fixture::new();
    let mut mix = Mix::new();
    let sine = mix.media("sine");
    let group = mix.bus("Group", Output::Master);
    let reverb = mix.bus("Reverb", Output::Master);
    let member = mix.track(sine, Output::Bus(group));
    mix.send(MixerRef::Track(member), reverb).unwrap();
    let other = mix.track(sine, Output::Master);
    let heard = |mix: &Mix, track: TrackId| {
        let mut project = mix.project().clone();
        for clip in project.clips.values_mut() {
            clip.muted = clip.track != track;
        }
        rms(&render(&fixture, &project))
    };
    let single = heard(&mix, other);
    let both = heard(&mix, member);
    assert!(
        (both / single - 2.0).abs() < 1e-3,
        "dry through the group plus the return"
    );
    mix.change(MixerRef::Bus(group), |s| s.solo = true);
    assert!(
        (heard(&mix, member) / single - 2.0).abs() < 1e-3,
        "the soloed group's member keeps its reverb return"
    );
    assert_eq!(heard(&mix, other), 0.0);
}
