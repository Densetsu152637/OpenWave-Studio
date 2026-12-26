//! Reference values for the pan laws, send levels and polarity (`cargo test -p ow-engine mixer`).

use std::f64::consts::FRAC_1_SQRT_2;

use ow_model::{
    AuxSend, Bus, BusId, Clip, ClipContent, EditCommand, Editor, MediaItem, MixerRef, Output,
    Owned, PanLaw, Project, ProjectSettings, Strip, StripSettings, Track, TrackId, TrackKind,
};

use super::*;
use crate::{CompileContext, Message, OfflineRenderer, TransportCommand, compile_project};

const RATE: u32 = 48_000;
const FRAMES: usize = 12_000;
/// Amplitude of the test sine; its RMS is this over the square root of two.
const AMP: f64 = 0.2;
const SINE_RMS: f64 = AMP * FRAC_1_SQRT_2;

fn near(value: f64, expected: f64, tolerance: f64, what: &str) {
    assert!(
        (value - expected).abs() <= tolerance,
        "{what}: {value} vs {expected}"
    );
}

fn db(ratio: f64) -> f64 {
    20.0 * ratio.log10()
}

/// `(law, pan, left, right)`: the gains each law gives a mono source.
const PAN_TABLE: &[(PanLaw, f64, f64, f64)] = &[
    (PanLaw::Linear0Db, -1.0, 1.0, 0.0),
    (PanLaw::Linear0Db, 0.0, 1.0, 1.0),
    (PanLaw::Linear0Db, 0.5, 0.5, 1.0),
    (PanLaw::Linear0Db, 1.0, 0.0, 1.0),
    (PanLaw::ConstantPower3Db, -1.0, 1.0, 0.0),
    (PanLaw::ConstantPower3Db, 0.0, FRAC_1_SQRT_2, FRAC_1_SQRT_2),
    (PanLaw::ConstantPower3Db, 0.5, 0.382_683, 0.923_880),
    (PanLaw::ConstantPower3Db, 1.0, 0.0, 1.0),
    (PanLaw::Compromise4_5Db, -1.0, 1.0, 0.0),
    (PanLaw::Compromise4_5Db, 0.0, 0.594_604, 0.594_604),
    (PanLaw::Compromise4_5Db, 0.5, 0.309_307, 0.832_412),
    (PanLaw::Compromise4_5Db, 1.0, 0.0, 1.0),
    (PanLaw::Linear6Db, -1.0, 1.0, 0.0),
    (PanLaw::Linear6Db, 0.0, 0.5, 0.5),
    (PanLaw::Linear6Db, 0.5, 0.25, 0.75),
    (PanLaw::Linear6Db, 1.0, 0.0, 1.0),
];

#[test]
fn mixer_pan_laws_match_reference_values() {
    for &(law, pan, left, right) in PAN_TABLE {
        let [l, r] = pan_gains(pan, true, law);
        near(f64::from(l), left, 1e-5, &format!("{law:?} at {pan}: left"));
        near(
            f64::from(r),
            right,
            1e-5,
            &format!("{law:?} at {pan}: right"),
        );
        // Mirror symmetry.
        let [ml, mr] = pan_gains(-pan, true, law);
        near(
            f64::from(ml),
            right,
            1e-5,
            &format!("{law:?} at {}: left", -pan),
        );
        near(
            f64::from(mr),
            left,
            1e-5,
            &format!("{law:?} at {}: right", -pan),
        );
    }
    // The centre levels the laws are named after.
    for (law, centre_db) in [
        (PanLaw::Linear0Db, 0.0),
        (PanLaw::ConstantPower3Db, -3.0103),
        (PanLaw::Compromise4_5Db, -4.5154),
        (PanLaw::Linear6Db, -6.0206),
    ] {
        let [l, r] = pan_gains(0.0, true, law);
        near(
            db(f64::from(l)),
            centre_db,
            1e-3,
            &format!("{law:?} centre"),
        );
        assert_eq!(l, r);
    }
    // Constant power keeps l^2 + r^2 = 1; -6 dB keeps l + r = 1 everywhere.
    for step in -10..=10 {
        let pan = f64::from(step) / 10.0;
        let [l, r] = pan_gains(pan, true, PanLaw::ConstantPower3Db);
        near(f64::from(l * l + r * r), 1.0, 1e-6, "constant power");
        let [l, r] = pan_gains(pan, true, PanLaw::Linear6Db);
        near(f64::from(l + r), 1.0, 1e-6, "constant amplitude");
    }
    // Stereo sources get balance under every law; out-of-range and NaN pans are limited.
    for law in PanLaw::ALL {
        assert_eq!(pan_gains(0.0, false, law), [1.0, 1.0]);
        assert_eq!(pan_gains(0.5, false, law), balance_gains(0.5));
        assert_eq!(pan_gains(9.0, true, law), pan_gains(1.0, true, law));
        assert_eq!(pan_gains(f64::NAN, true, law), pan_gains(0.0, true, law));
    }
    near(
        f64::from(balance_gains(0.5)[0]),
        FRAC_1_SQRT_2,
        1e-5,
        "balance",
    );
    assert_eq!(balance_gains(0.5)[1], 1.0);
    assert!(balance_gains(-1.0)[1].abs() < 1e-6);
}

/// A media folder with `audio/m.wav`, a mono 440 Hz sine of amplitude [`AMP`], one second.
struct Media {
    _dir: tempfile::TempDir,
    ctx: CompileContext,
}

fn media_folder() -> Media {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("audio")).unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(dir.path().join("audio/m.wav"), spec).unwrap();
    for i in 0..RATE {
        let phase = std::f64::consts::TAU * 440.0 * f64::from(i) / f64::from(RATE);
        writer.write_sample((AMP * phase.sin()) as f32).unwrap();
    }
    writer.finalize().unwrap();
    let ctx = CompileContext::new(dir.path());
    Media { _dir: dir, ctx }
}

struct Session {
    editor: Editor,
    media: ow_model::MediaId,
}

impl Session {
    fn new() -> Self {
        let mut editor = Editor::new(Project::new("mixer"));
        let media = editor.alloc_id().unwrap();
        editor
            .apply(EditCommand::AddMedia {
                item: MediaItem {
                    id: media,
                    name: "m".into(),
                    path: "audio/m.wav".into(),
                    hash: "00".into(),
                    sample_rate: RATE,
                    channels: 1,
                    frames: u64::from(RATE),
                    tempo: None,
                    key: None,
                },
            })
            .unwrap();
        Self { editor, media }
    }

    fn track(&mut self, settings: StripSettings) -> TrackId {
        let id: TrackId = self.editor.alloc_id().unwrap();
        let clip = self.editor.alloc_id().unwrap();
        let index = self.editor.project().tracks.len();
        let mut bundle = Owned::new(Track {
            id,
            name: "t".into(),
            color: 0,
            kind: TrackKind::Audio,
            strip: Strip {
                settings,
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
                media: self.media,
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

    fn bus(&mut self, settings: StripSettings) -> BusId {
        let id: BusId = self.editor.alloc_id().unwrap();
        let index = self.editor.project().buses.len();
        self.editor
            .apply(EditCommand::InsertBus {
                index,
                bundle: Box::new(Owned::new(Bus {
                    id,
                    name: "b".into(),
                    color: 0,
                    strip: Strip {
                        settings,
                        ..Strip::default()
                    },
                })),
            })
            .unwrap();
        id
    }

    fn sends(&mut self, strip: MixerRef, sends: Vec<AuxSend>) {
        self.editor
            .apply(EditCommand::SetSends {
                target: strip,
                sends,
            })
            .unwrap();
    }

    fn law(&mut self, law: PanLaw) {
        let settings = ProjectSettings {
            pan_law: law,
            ..self.editor.project().settings.clone()
        };
        self.editor
            .apply(EditCommand::SetSettings { settings })
            .unwrap();
    }

    /// RMS of the left and right channels of the rendered master after 2000 frames.
    fn levels(&self, media: &Media) -> [f64; 2] {
        let compiled = compile_project(self.editor.project(), &media.ctx, RATE, 256).unwrap();
        let mut renderer = OfflineRenderer::new(compiled.plan, 2);
        assert!(renderer.send(Message::Transport(TransportCommand::Play)));
        let out = renderer.render(FRAMES, 256);
        let tail: Vec<&[f32]> = out.chunks(2).skip(2000).collect();
        let rms = |c: usize| {
            (tail.iter().map(|f| f64::from(f[c]).powi(2)).sum::<f64>() / tail.len() as f64).sqrt()
        };
        [rms(0), rms(1)]
    }
}

fn settings(gain_db: f64, pan: f64, output: Output) -> StripSettings {
    StripSettings {
        gain_db,
        pan,
        output,
        ..StripSettings::default()
    }
}

/// The project's pan law reaches the render: a mono track at the centre, then panned to 0.5.
#[test]
fn mixer_pan_law_setting_shapes_the_render() {
    let media = media_folder();
    for &(law, pan, left, right) in PAN_TABLE.iter().filter(|row| row.1 >= 0.0) {
        let mut session = Session::new();
        session.track(settings(0.0, pan, Output::Master));
        session.law(law);
        let [l, r] = session.levels(&media);
        near(l, SINE_RMS * left, 1e-4, &format!("{law:?} at {pan}: left"));
        near(
            r,
            SINE_RMS * right,
            1e-4,
            &format!("{law:?} at {pan}: right"),
        );
    }
}

/// Sends from a track whose own output is muted (it goes to a muted bus): a pre-fader send
/// carries the signal after pan at the send level whatever the fader; a post-fader send also
/// carries the fader.
#[test]
fn mixer_send_levels_match_reference_values_pre_and_post_fader() {
    let media = media_folder();
    let centre = FRAC_1_SQRT_2; // -3 dB pan law at the centre.
    for (pre_fader, fader_db, send_db) in [
        (true, -12.0, -6.0),
        (true, 0.0, -20.0),
        (false, -12.0, -6.0),
        (false, -3.0, 0.0),
    ] {
        let mut session = Session::new();
        let dry = session.bus(StripSettings {
            mute: true,
            ..StripSettings::default()
        });
        let ret = session.bus(StripSettings::default());
        let track = session.track(settings(fader_db, 0.0, Output::Bus(dry)));
        session.sends(
            MixerRef::Track(track),
            vec![AuxSend {
                target: ret,
                level_db: send_db,
                pre_fader,
            }],
        );
        let [l, r] = session.levels(&media);
        let fader = if pre_fader { 0.0 } else { fader_db };
        let expected = SINE_RMS * centre * 10.0_f64.powf((fader + send_db) / 20.0);
        let what = format!("pre {pre_fader}, fader {fader_db}, send {send_db}");
        near(l, expected, 1e-4, &what);
        near(r, expected, 1e-4, &what);
        near(db(l / (SINE_RMS * centre)), fader + send_db, 0.01, &what);
    }
}

/// Polarity: two identical tracks, one inverted, cancel; the inverted fader gain is negative and
/// a pre-fader send ignores the polarity while a post-fader send carries it.
#[test]
fn mixer_phase_invert_cancels_and_follows_post_fader_sends() {
    let media = media_folder();
    let mut session = Session::new();
    let a = session.track(StripSettings::default());
    let b = session.track(StripSettings {
        invert_phase: true,
        ..StripSettings::default()
    });
    let [l, r] = session.levels(&media);
    assert!(l < 1e-6 && r < 1e-6, "inverted copy cancels: {l} {r}");
    assert_eq!(
        fader_gain(session.editor.project(), MixerRef::Track(a)),
        1.0
    );
    assert_eq!(
        fader_gain(session.editor.project(), MixerRef::Track(b)),
        -1.0
    );

    // Both tracks send into a return; with the inverted track's send pre-fader the polarity is
    // not applied there, so the return holds twice the signal (the dry paths still cancel).
    let ret = session.bus(StripSettings::default());
    for (track, pre_fader) in [(a, false), (b, true)] {
        session.sends(
            MixerRef::Track(track),
            vec![AuxSend {
                target: ret,
                level_db: 0.0,
                pre_fader,
            }],
        );
    }
    let [l, _] = session.levels(&media);
    near(l, 2.0 * SINE_RMS * FRAC_1_SQRT_2, 1e-4, "pre-fader send");
    // Post-fader, the inverted send cancels the other one too.
    session.sends(
        MixerRef::Track(b),
        vec![AuxSend {
            target: ret,
            level_db: 0.0,
            pre_fader: false,
        }],
    );
    let [l, _] = session.levels(&media);
    assert!(l < 1e-6, "post-fader send carries the polarity: {l}");
}
