//! Automation through the compiler (stage 21): lanes on faders, mute, pan, sends and device
//! parameters play sample-accurately against analytic references, across blocks of any size and
//! loop wraps; live values override a lane while held; a strip in the off mode ignores its lanes.

use std::path::Path;
use std::sync::Arc;

use ow_dsp::effects::utility;
use ow_engine::{
    AutomationControls, CompileContext, MAX_BLOCK, Message, OfflineRenderer, TransportCommand,
    compile_project,
};
use ow_model::automation::shape_value;
use ow_model::{
    AutomationLane, AutomationMode, AutomationPoint, AutomationTarget, AuxSend, Bus, BusId, Clip,
    ClipContent, CurveShape, Device, DeviceBundle, DeviceId, DeviceSlot, EditCommand, Editor,
    MediaItem, MixerRef, Owned, PanLaw, Project, ProjectSettings, Strip, StripParam, StripSettings,
    Track, TrackId, TrackKind,
};

const RATE: u32 = 48_000;
/// Samples per beat at the default 120 bpm.
const BEAT: f64 = 24_000.0;
/// The level of the constant test signal.
const LEVEL: f64 = 0.5;

fn db(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}

/// A project with one audio track playing a constant 0.5 (mono) for 8 beats, the 0 dB linear
/// pan law (unity at the centre), and the media folder.
struct Fixture {
    root: tempfile::TempDir,
    editor: Editor,
    track: TrackId,
}

fn write_dc(path: &Path, frames: u32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for _ in 0..frames {
        writer.write_sample(LEVEL as f32).unwrap();
    }
    writer.finalize().unwrap();
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("audio")).unwrap();
        write_dc(&root.path().join("audio/dc.wav"), 4 * RATE);
        let mut editor = Editor::new(Project::new("automation"));
        editor
            .apply(EditCommand::SetSettings {
                settings: ProjectSettings {
                    pan_law: PanLaw::Linear0Db,
                    ..ProjectSettings::default()
                },
            })
            .unwrap();
        let media = editor.alloc_id().unwrap();
        editor
            .apply(EditCommand::AddMedia {
                item: MediaItem {
                    id: media,
                    name: "dc".into(),
                    path: "audio/dc.wav".into(),
                    hash: "00".into(),
                    sample_rate: RATE,
                    channels: 1,
                    frames: u64::from(4 * RATE),
                    tempo: None,
                    key: None,
                },
            })
            .unwrap();
        let track: TrackId = editor.alloc_id().unwrap();
        let clip = editor.alloc_id().unwrap();
        let mut bundle = Owned::new(Track {
            id: track,
            name: "dc".into(),
            color: 0,
            kind: TrackKind::Audio,
            strip: Strip::default(),
            instrument: None,
            input: None,
            monitor: Default::default(),
        });
        bundle.clips.push(Clip {
            id: clip,
            track,
            name: "dc".into(),
            start: 0.0,
            length: 8.0,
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
        editor
            .apply(EditCommand::InsertTrack {
                index: 0,
                bundle: Box::new(bundle),
            })
            .unwrap();
        Self {
            root,
            editor,
            track,
        }
    }

    fn strip(&self) -> MixerRef {
        MixerRef::Track(self.track)
    }

    fn lane(&mut self, target: AutomationTarget, points: Vec<AutomationPoint>) {
        let id = self.editor.alloc_id().unwrap();
        self.editor
            .apply(EditCommand::AddLane {
                lane: AutomationLane {
                    id,
                    target,
                    points,
                    enabled: true,
                },
            })
            .unwrap();
    }

    fn strip_lane(&mut self, strip: MixerRef, param: StripParam, points: Vec<AutomationPoint>) {
        self.lane(AutomationTarget::Strip { strip, param }, points);
    }

    fn settings(&mut self, strip: MixerRef, change: impl FnOnce(&mut StripSettings)) {
        let mut settings = self.editor.project().strip(strip).unwrap().settings;
        change(&mut settings);
        self.editor
            .apply(EditCommand::SetStripSettings {
                target: strip,
                settings,
            })
            .unwrap();
    }

    fn mode(&mut self, strip: MixerRef, mode: AutomationMode) {
        self.editor
            .apply(EditCommand::SetAutomationMode {
                target: strip,
                mode,
            })
            .unwrap();
    }

    fn ctx(&self) -> CompileContext {
        CompileContext::new(self.root.path())
    }

    /// Renders `frames` from beat 0 in device blocks of `block` frames; `setup` may send
    /// transport commands first. Returns the left and right channels.
    fn render_with(
        &self,
        ctx: &CompileContext,
        frames: usize,
        block: usize,
        setup: impl FnOnce(&mut OfflineRenderer),
    ) -> (Vec<f32>, Vec<f32>) {
        let compiled = compile_project(self.editor.project(), ctx, RATE, MAX_BLOCK).unwrap();
        let mut renderer = OfflineRenderer::new(compiled.plan, 2);
        assert!(renderer.link().swap_timeline(compiled.timeline).is_ok());
        setup(&mut renderer);
        assert!(renderer.send(Message::Transport(TransportCommand::Locate(0))));
        assert!(renderer.send(Message::Transport(TransportCommand::Play)));
        let out = renderer.render(frames, block);
        let left = out.iter().step_by(2).copied().collect();
        let right = out.iter().skip(1).step_by(2).copied().collect();
        (left, right)
    }

    fn render(&self, frames: usize, block: usize) -> (Vec<f32>, Vec<f32>) {
        self.render_with(&self.ctx(), frames, block, |_| {})
    }
}

fn assert_matches(actual: &[f32], expected: impl Fn(usize) -> f64, tolerance: f64, what: &str) {
    for (n, sample) in actual.iter().enumerate() {
        let want = expected(n);
        assert!(
            (f64::from(*sample) - want).abs() <= tolerance,
            "{what}: sample {n} is {sample}, expected {want}"
        );
    }
}

/// The acceptance check: a linear ramp of the fader from -24 dB to 0 dB over 4 beats matches
/// the analytic ramp at every sample, whatever the device block size.
#[test]
fn a_ramp_automates_gain_sample_accurately() {
    let mut fixture = Fixture::new();
    let strip = fixture.strip();
    fixture.strip_lane(
        strip,
        StripParam::Gain,
        vec![
            AutomationPoint::linear(0.0, -24.0),
            AutomationPoint::linear(4.0, 0.0),
        ],
    );
    let ramp = |n: usize| {
        let gain_db = if (n as f64) < 4.0 * BEAT {
            -24.0 + 24.0 * n as f64 / (4.0 * BEAT)
        } else {
            0.0
        };
        LEVEL * db(gain_db)
    };
    let frames = (5.0 * BEAT) as usize;
    for block in [64, 333, 4096] {
        let (left, right) = fixture.render(frames, block);
        assert_matches(&left, ramp, 1e-6, &format!("left, blocks of {block}"));
        assert_matches(&right, ramp, 1e-6, &format!("right, blocks of {block}"));
    }
}

/// Curved and S-shaped segments follow the model's curve function at every sample, and a hold
/// segment steps exactly on its breakpoint.
#[test]
fn curves_and_steps_follow_the_model_shapes() {
    let mut fixture = Fixture::new();
    let strip = fixture.strip();
    let point = |beat: f64, value: f64, curve: f64, shape: CurveShape| AutomationPoint {
        beat,
        value,
        curve,
        shape,
    };
    fixture.strip_lane(
        strip,
        StripParam::Gain,
        vec![
            point(0.0, -30.0, 0.7, CurveShape::Curve),
            point(1.0, 0.0, -0.5, CurveShape::SCurve),
            point(2.0, -12.0, 0.0, CurveShape::Hold),
            point(3.0, -6.0, 0.0, CurveShape::Curve),
        ],
    );
    let expected = |n: usize| {
        let beat = n as f64 / BEAT;
        let gain_db = if beat < 1.0 {
            -30.0 + 30.0 * shape_value(CurveShape::Curve, 0.7, beat)
        } else if beat < 2.0 {
            -12.0 * shape_value(CurveShape::SCurve, -0.5, beat - 1.0)
        } else if beat < 3.0 {
            -12.0
        } else {
            -6.0
        };
        LEVEL * db(gain_db)
    };
    let (left, _) = fixture.render((4.0 * BEAT) as usize, 480);
    assert_matches(&left, expected, 1e-6, "shaped lane");
    assert!((f64::from(left[3 * BEAT as usize - 1]) - LEVEL * db(-12.0)).abs() < 1e-6);
    assert!((f64::from(left[3 * BEAT as usize]) - LEVEL * db(-6.0)).abs() < 1e-6);
}

/// A loop wrap inside a block restarts the lane at the loop start on the exact sample.
#[test]
fn automation_follows_a_loop_wrap_inside_a_block() {
    let mut fixture = Fixture::new();
    let strip = fixture.strip();
    fixture.strip_lane(
        strip,
        StripParam::Gain,
        vec![
            AutomationPoint::linear(0.0, -20.0),
            AutomationPoint::linear(2.0, 0.0),
        ],
    );
    let lap = (2.0 * BEAT) as usize;
    let expected = |n: usize| {
        let at = (n % lap) as f64;
        LEVEL * db(-20.0 + 20.0 * at / lap as f64)
    };
    // Blocks that do not divide the lap, so the wrap lands inside a block.
    for block in [333, 1001] {
        let (left, _) = fixture.render_with(&fixture.ctx(), 3 * lap, block, |renderer| {
            assert!(renderer.send(Message::Transport(TransportCommand::SetLoop {
                enabled: true,
                start_beats: 0.0,
                end_beats: 2.0,
            })));
        });
        assert_ne!(lap % block, 0);
        assert_matches(
            &left,
            expected,
            1e-6,
            &format!("looped lane, blocks of {block}"),
        );
    }
}

/// Mute steps at its breakpoint with a short fade; pan moves the mono source across the 0 dB
/// linear law sample by sample.
#[test]
fn mute_and_pan_lanes_play() {
    let mut fixture = Fixture::new();
    let strip = fixture.strip();
    fixture.strip_lane(
        strip,
        StripParam::Mute,
        vec![
            AutomationPoint {
                shape: CurveShape::Hold,
                ..AutomationPoint::linear(0.0, 0.0)
            },
            AutomationPoint::linear(3.0, 1.0),
        ],
    );
    fixture.strip_lane(
        strip,
        StripParam::Pan,
        vec![
            AutomationPoint::linear(0.0, -1.0),
            AutomationPoint::linear(2.0, 1.0),
        ],
    );
    let (left, right) = fixture.render((4.0 * BEAT) as usize, 256);
    let pan = |n: usize| (-1.0 + 2.0 * n as f64 / (2.0 * BEAT)).min(1.0);
    let law = |n: usize| {
        let x = (pan(n) + 1.0) / 2.0;
        ((2.0 * (1.0 - x)).min(1.0), (2.0 * x).min(1.0))
    };
    let unmuted = 3 * BEAT as usize;
    assert_matches(&left[..unmuted], |n| LEVEL * law(n).0, 1e-6, "pan left");
    assert_matches(&right[..unmuted], |n| LEVEL * law(n).1, 1e-6, "pan right");
    // The mute fades out over its ramp and stays silent.
    let ramp = ow_engine::automation::MUTE_RAMP_FRAMES;
    assert!(right[unmuted] > 0.0);
    assert!(right[unmuted + ramp..].iter().all(|s| *s == 0.0));
}

/// A send's level lane drives what reaches the bus.
#[test]
fn a_send_level_lane_drives_the_send() {
    let mut fixture = Fixture::new();
    let strip = fixture.strip();
    let bus: BusId = fixture.editor.alloc_id().unwrap();
    fixture
        .editor
        .apply(EditCommand::InsertBus {
            index: 0,
            bundle: Box::new(Owned::new(Bus {
                id: bus,
                name: "fx".into(),
                color: 0,
                strip: Strip::default(),
            })),
        })
        .unwrap();
    // The track itself is (almost) silent; only its pre-fader send reaches the master.
    fixture.settings(strip, |s| s.gain_db = -144.0);
    fixture
        .editor
        .apply(EditCommand::SetSends {
            target: strip,
            sends: vec![AuxSend {
                target: bus,
                level_db: -6.0,
                pre_fader: true,
            }],
        })
        .unwrap();
    fixture.strip_lane(
        strip,
        StripParam::Send(bus),
        vec![
            AutomationPoint::linear(0.0, -40.0),
            AutomationPoint::linear(2.0, 0.0),
        ],
    );
    let (left, _) = fixture.render((3.0 * BEAT) as usize, 512);
    let expected = |n: usize| LEVEL * db((-40.0 + 40.0 * n as f64 / (2.0 * BEAT)).min(0.0));
    assert_matches(&left, expected, 1e-5, "send lane");
}

fn utility(fixture: &mut Fixture) -> DeviceId {
    let id: DeviceId = fixture.editor.alloc_id().unwrap();
    let strip = fixture.strip();
    fixture
        .editor
        .apply(EditCommand::InsertDevice {
            slot: DeviceSlot::Insert { strip, index: 0 },
            bundle: Box::new(DeviceBundle {
                device: Device {
                    id,
                    kind: utility::KIND.into(),
                    name: "Utility".into(),
                    enabled: true,
                    params: Default::default(),
                    state: vec![],
                    sidechain: None,
                },
                lanes: vec![],
            }),
        })
        .unwrap();
    id
}

/// A device parameter lane reaches the device on its breakpoint's exact sample (an unsmoothed
/// switch), whatever the block size: the node cuts its sub-blocks there.
#[test]
fn a_device_parameter_changes_on_its_breakpoint_sample() {
    let mut fixture = Fixture::new();
    let device = utility(&mut fixture);
    fixture.lane(
        AutomationTarget::Device {
            device,
            param: utility::PARAM_INVERT_LEFT,
        },
        vec![
            AutomationPoint {
                shape: CurveShape::Hold,
                ..AutomationPoint::linear(0.0, 0.0)
            },
            // An off-grid sample, which a beat only reaches with rounding error.
            AutomationPoint::linear(36_007.0 / BEAT, 1.0),
        ],
    );
    let flip = 36_007;
    for block in [64, 333, 1000, 4096] {
        let (left, right) = fixture.render(2 * BEAT as usize, block);
        let what = format!("blocks of {block}");
        assert_matches(&left[..flip], |_| LEVEL, 1e-6, &what);
        assert_matches(&left[flip..], |_| -LEVEL, 1e-6, &what);
        assert_matches(&right, |_| LEVEL, 1e-6, &what);
    }
}

/// On release a held value glides back to the lane over a quarter beat (the return the recording
/// writes) instead of stepping; the hold itself ramps in from the lane's value.
#[test]
fn a_released_value_glides_back_to_the_lane() {
    let mut fixture = Fixture::new();
    let strip = fixture.strip();
    let target = AutomationTarget::Strip {
        strip,
        param: StripParam::Gain,
    };
    fixture.strip_lane(
        strip,
        StripParam::Gain,
        vec![AutomationPoint::linear(0.0, -12.0)],
    );
    fixture.mode(strip, AutomationMode::Touch);
    let controls = Arc::new(AutomationControls::default());
    let ctx = CompileContext {
        automation: Arc::clone(&controls),
        ..fixture.ctx()
    };
    controls.hold(target, 0.0).unwrap();
    let compiled = compile_project(fixture.editor.project(), &ctx, RATE, MAX_BLOCK).unwrap();
    let mut renderer = OfflineRenderer::new(compiled.plan, 2);
    assert!(renderer.link().swap_timeline(compiled.timeline).is_ok());
    assert!(renderer.send(Message::Transport(TransportCommand::Play)));
    let held: Vec<f32> = renderer.render(4096, 256).into_iter().step_by(2).collect();
    // The first block ramps from the lane's -12 dB to the held 0 dB.
    assert!(f64::from(held[0]) < LEVEL * db(-11.0));
    assert!((f64::from(held[4095]) - LEVEL).abs() < 1e-6);
    controls.release(target);
    let glide = (BEAT / 4.0) as usize;
    let after: Vec<f32> = renderer
        .render(glide + 4096, 256)
        .into_iter()
        .step_by(2)
        .collect();
    let lane = LEVEL * db(-12.0);
    assert!(f64::from(after[0]) > LEVEL * db(-0.1), "no step on release");
    assert!(
        after.windows(2).take(glide).all(|w| w[1] <= w[0] + 1e-7),
        "falls steadily"
    );
    let mid = f64::from(after[glide / 2]);
    assert!(mid < LEVEL * db(-1.0) && mid > lane, "{mid}");
    assert_matches(&after[glide + 256..], |_| lane, 1e-6, "back on the lane");
}

/// A smoothed device parameter follows its lane: the utility's gain ramp ends where the lane
/// does.
#[test]
fn a_device_gain_lane_ramps_the_device() {
    let mut fixture = Fixture::new();
    let device = utility(&mut fixture);
    fixture.lane(
        AutomationTarget::Device {
            device,
            param: utility::PARAM_GAIN,
        },
        vec![
            AutomationPoint::linear(0.0, -20.0),
            AutomationPoint::linear(1.0, 0.0),
        ],
    );
    let (left, _) = fixture.render(2 * BEAT as usize, 512);
    // Half-way through the ramp the gain is near -10 dB (the device smooths over 10 ms).
    let mid = f64::from(left[BEAT as usize / 2]);
    assert!((mid / LEVEL - db(-10.0)).abs() < 0.04, "{mid}");
    let end = f64::from(left[2 * BEAT as usize - 1]);
    assert!((end - LEVEL).abs() < 1e-4, "{end}");
}

/// While a control is held its live value replaces the lane; released, the lane plays again. A
/// strip in read mode ignores held values, and one in the off mode ignores its lanes.
#[test]
fn live_values_override_the_lane_in_recording_modes_only() {
    let mut fixture = Fixture::new();
    let strip = fixture.strip();
    let target = AutomationTarget::Strip {
        strip,
        param: StripParam::Gain,
    };
    fixture.strip_lane(
        strip,
        StripParam::Gain,
        vec![AutomationPoint::linear(0.0, -12.0)],
    );
    let controls = Arc::new(AutomationControls::default());
    let ctx = CompileContext {
        automation: Arc::clone(&controls),
        ..fixture.ctx()
    };
    assert_eq!(controls.hold(target, -3.0), Ok(true), "a new slot");
    let frames = 4096;
    // Read mode: the lane plays, the held value is ignored.
    let (left, _) = fixture.render_with(&ctx, frames, 256, |_| {});
    assert_matches(&left, |_| LEVEL * db(-12.0), 1e-6, "read mode");
    // Touch mode: the held value plays (ramped in over the first block).
    fixture.mode(strip, AutomationMode::Touch);
    let (left, _) = fixture.render_with(&ctx, frames, 256, |_| {});
    assert_matches(&left[256..], |_| LEVEL * db(-3.0), 1e-6, "held");
    // Released: the lane again.
    controls.release(target);
    let (left, _) = fixture.render_with(&ctx, frames, 256, |_| {});
    assert_matches(&left, |_| LEVEL * db(-12.0), 1e-6, "released");
    // Off: the static fader.
    fixture.mode(strip, AutomationMode::Off);
    fixture.settings(strip, |s| s.gain_db = -1.0);
    let (left, _) = fixture.render_with(&ctx, frames, 256, |_| {});
    assert_matches(&left, |_| LEVEL * db(-1.0), 1e-6, "off");
}
