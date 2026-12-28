//! Drives a plugin the way a wrapper does, and builds the samples and devices to compare with.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nice_plug::context::process::SendEventError;
use nice_plug::midi::{Channel, Key, VoiceID};
use nice_plug::params::InternalParamMut;
use nice_plug::prelude::*;
use ow_dsp::instruments::drum::pad_key;
use ow_dsp::instruments::sampler::{LoadedProgram, Program};
use ow_dsp::{Device, DeviceInfo, Event, EventKind, ParamKind};
use ow_media::import::{ImportLimits, decode_file, import_file, probe_rate, write_wav};
use ow_media::sampler::{
    DrumPad, SampleRef, SamplerSource, SamplerState, build_program, drum_sfz,
    read_wav_sampler_info, sample_data, scale_loop, single_sample_sfz,
};
use ow_plugins::params::Control;
use ow_plugins::samples::{PadSpec, SampleSpec};
use ow_plugins::{EXPORTS, OwPlugin};

pub const RATE: f32 = 48_000.0;
pub const MAX_BLOCK: usize = 512;
pub const TEMPO: f64 = 97.0;
pub const BLOCKS: [usize; 24] = [
    512, 300, 512, 64, 1, 511, 512, 512, 128, 512, 512, 7, 512, 512, 512, 512, 512, 512, 512, 512,
    512, 512, 512, 512,
];

/// Runs `$body` with `K` bound to each exported plugin's index.
#[macro_export]
macro_rules! for_each_plugin {
    ($function:ident) => {{
        $crate::for_each_plugin!(@ $function; 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16);
    }};
    (@ $function:ident; $($k:literal)+) => {
        assert_eq!([$($k),+].len(), ow_plugins::EXPORTS.len(), "a plugin is not tested");
        $($function::<$k>();)+
    };
}

struct Context {
    transport: Transport,
    events: VecDeque<NoteEvent<()>>,
}

impl<const K: usize> ProcessContext<OwPlugin<K>> for Context {
    fn plugin_api(&self) -> PluginApi {
        PluginApi::Clap
    }
    fn execute_background(&self, _task: ()) {}
    fn execute_gui(&self, _task: ()) {}
    fn transport(&self) -> &Transport {
        &self.transport
    }
    fn next_event(&mut self) -> Option<NoteEvent<()>> {
        self.events.pop_front()
    }
    fn try_send_event(
        &mut self,
        event: NoteEvent<()>,
    ) -> Result<(), (NoteEvent<()>, SendEventError)> {
        let _ = event;
        Ok(())
    }
    fn set_latency_samples(&self, _samples: u32) {}
    fn request_restart(&self) {}
    fn set_current_voice_capacity(&self, _capacity: u32) {}
}

struct Activation;

impl<const K: usize> ActivateContext<OwPlugin<K>> for Activation {
    fn plugin_api(&self) -> PluginApi {
        PluginApi::Clap
    }
    fn execute(&self, _task: ()) {}
    fn set_latency_samples(&self, _samples: u32) {}
    fn set_current_voice_capacity(&self, _capacity: u32) {}
}

/// Stereo test signal: two detuned tones with a level that moves.
pub fn signal(frames: usize, seed: f32) -> [Vec<f32>; 2] {
    let tone = |step: f32| {
        (0..frames)
            .map(|i| {
                let t = i as f32 / RATE;
                let level = 0.2 + 0.7 * ((t * 11.0 * seed).sin() * 0.5 + 0.5);
                level * (t * step * seed * std::f32::consts::TAU).sin()
            })
            .collect()
    };
    [tone(220.0), tone(331.0)]
}

/// The notes of the score, at absolute frames.
pub fn score(info: &DeviceInfo) -> Vec<(usize, EventKind)> {
    if !info.instrument {
        return Vec::new();
    }
    let (a, b) = if info.kind == ow_dsp::instruments::drum::KIND {
        (pad_key(0), pad_key(1))
    } else {
        (60, 67)
    };
    let on = |key| EventKind::NoteOn { key, velocity: 101 };
    let off = |key| EventKind::NoteOff { key };
    let cc = |controller, value| EventKind::ControlChange { controller, value };
    vec![
        (3, on(a)),
        (700, on(b)),
        (900, cc(1, 90)),
        (1500, cc(64, 127)),
        (2000, off(a)),
        (2600, cc(64, 0)),
        (5000, off(b)),
        (6000, on(a)),
    ]
}

fn note(timing: u32, kind: EventKind) -> NoteEvent<()> {
    match kind {
        EventKind::NoteOn { key, velocity } => NoteEvent::NoteOn {
            timing,
            voice_id: VoiceID::Wildcard,
            channel: Channel::Number(0),
            key: Key::Number(key),
            velocity: f32::from(velocity) / 127.0,
        },
        EventKind::NoteOff { key } => NoteEvent::NoteOff {
            timing,
            voice_id: VoiceID::Wildcard,
            channel: Channel::Number(0),
            key: Key::Number(key),
            velocity: 0.0,
        },
        EventKind::ControlChange { controller, value } => NoteEvent::MidiCC {
            timing,
            channel: 0,
            cc: controller,
            value: f32::from(value) / 127.0,
        },
    }
}

/// Activates `plugin` and renders the score through it.
pub fn render_plugin<const K: usize>(plugin: &mut OwPlugin<K>) -> [Vec<f32>; 2] {
    render_plugin_at(plugin, RATE)
}

/// [`render_plugin`] in a host that runs at `rate`.
pub fn render_plugin_at<const K: usize>(plugin: &mut OwPlugin<K>, rate: f32) -> [Vec<f32>; 2] {
    let info = EXPORTS[K].info;
    let config = BufferConfig {
        sample_rate: rate,
        min_buffer_size: None,
        max_buffer_size: MAX_BLOCK as u32,
        process_mode: ProcessMode::Realtime,
    };
    assert!(plugin.activate(
        &OwPlugin::<K>::AUDIO_IO_LAYOUTS[0],
        &config,
        &mut Activation
    ));
    plugin.reset();
    let total: usize = BLOCKS.iter().sum();
    let [mut left, mut right] = if info.instrument {
        [vec![0.0; total], vec![0.0; total]]
    } else {
        signal(total, 1.0)
    };
    let [mut key_left, mut key_right] = signal(total, 1.7);
    let score = score(info);
    let mut start = 0;
    for frames in BLOCKS {
        let range = start..start + frames;
        let mut transport = Transport::new(rate);
        transport.playing = true;
        transport.tempo = Some(TEMPO);
        let mut context = Context {
            transport,
            events: score
                .iter()
                .filter(|(at, _)| range.contains(at))
                .map(|(at, kind)| note((at - start) as u32, *kind))
                .collect(),
        };
        let mut buffer = Buffer::default();
        let mut side = Buffer::default();
        let (out_l, out_r) = (&mut left[range.clone()], &mut right[range.clone()]);
        let (side_l, side_r) = (&mut key_left[range.clone()], &mut key_right[range.clone()]);
        // SAFETY: every slice has `frames` samples and outlives the buffers.
        unsafe {
            buffer.set_slices(frames, move |slices| {
                slices.push(out_l);
                slices.push(out_r);
            });
            side.set_slices(frames, move |slices| {
                slices.push(side_l);
                slices.push(side_r);
            });
        }
        let mut inputs = [side];
        let inputs: &mut [Buffer] = if info.sidechain { &mut inputs } else { &mut [] };
        let mut aux = AuxiliaryBuffers {
            inputs,
            outputs: &mut [],
        };
        plugin.process(&mut buffer, &mut aux, &mut context);
        start += frames;
    }
    [left, right]
}

/// Renders the score through the in-app device, the way the engine drives it.
pub fn render_device(
    info: &DeviceInfo,
    values: &[(u32, f64)],
    program: Option<Arc<Program>>,
    external_key: bool,
) -> [Vec<f32>; 2] {
    render_device_at(info, values, program, external_key, RATE)
}

/// [`render_device`] in a project at `rate`.
pub fn render_device_at(
    info: &DeviceInfo,
    values: &[(u32, f64)],
    program: Option<Arc<Program>>,
    external_key: bool,
    rate: f32,
) -> [Vec<f32>; 2] {
    let mut device: Box<dyn Device> = info.create(rate, MAX_BLOCK);
    for &(id, value) in values {
        device.set_param(id, value);
    }
    if let Some(program) = program {
        drop(device.swap_program(Some(LoadedProgram::boxed(program))));
    }
    device.set_transport(TEMPO, true);
    let total: usize = BLOCKS.iter().sum();
    let [mut left, mut right] = if info.instrument {
        [vec![0.0; total], vec![0.0; total]]
    } else {
        signal(total, 1.0)
    };
    let [key_left, key_right] = signal(total, 1.7);
    let score = score(info);
    let mut start = 0;
    for frames in BLOCKS {
        let range = start..start + frames;
        let events: Vec<Event> = score
            .iter()
            .filter(|(at, _)| range.contains(at))
            .map(|&(at, kind)| Event {
                offset: (at - start) as u32,
                kind,
            })
            .collect();
        let mut audio = [&mut left[range.clone()], &mut right[range.clone()]];
        if external_key {
            device.process_sidechain(
                &mut audio,
                &[&key_left[range.clone()], &key_right[range.clone()]],
                &events,
            );
        } else {
            device.process(&mut audio, &events);
        }
        start += frames;
    }
    [left, right]
}

/// Moves every parameter off its default and returns the values the plugin now holds.
pub fn set_non_default<const K: usize>(plugin: &OwPlugin<K>) -> Vec<(u32, f64)> {
    let params = plugin.parameters();
    params
        .info
        .params
        .iter()
        .zip(&params.controls)
        .map(|(descriptor, control)| {
            let value = match control {
                Control::Float(param) => {
                    let ptr = param.as_ptr();
                    // SAFETY: nothing else touches the parameter.
                    unsafe {
                        let mut travel = 0.6;
                        if (ptr.preview_plain(travel) - param.default_plain_value()).abs() < 1e-6 {
                            travel = 0.7;
                        }
                        param._internal_set_plain_value(ptr.preview_plain(travel));
                    }
                    assert_ne!(
                        param.value(),
                        param.default_plain_value(),
                        "{}",
                        descriptor.name
                    );
                    f64::from(param.value())
                }
                Control::Choice(param) => {
                    let ParamKind::Choice(options) = descriptor.kind else {
                        panic!("{} is not a choice", descriptor.name);
                    };
                    let next = (param.default_plain_value() + 1) % options.len() as i32;
                    // SAFETY: nothing else touches the parameter.
                    unsafe { param._internal_set_plain_value(next) };
                    f64::from(next)
                }
            };
            (descriptor.id, value)
        })
        .collect()
}

/// Sample files in a temporary folder and what loads them.
pub struct Samples {
    pub folder: tempfile::TempDir,
    pub files: Vec<PathBuf>,
}

impl Samples {
    pub fn new() -> Self {
        let folder = tempfile::tempdir().expect("temporary folder");
        let files = [1.3_f32, 2.9]
            .iter()
            .enumerate()
            .map(|(i, &seed)| {
                let path = folder.path().join(format!("hit{i}.wav"));
                let pcm = ow_media::Pcm {
                    sample_rate: 44_100,
                    channels: signal(12_000, seed).to_vec(),
                };
                write_wav(&path, &pcm).expect("write sample");
                path
            })
            .collect();
        Self { folder, files }
    }

    fn text(path: &Path) -> String {
        path.to_str().expect("UTF-8 temporary path").to_owned()
    }

    /// The plugin's sample list: pads 0 and 1 (drum), or the first file (sampler).
    pub fn spec(&self, drum: bool) -> SampleSpec {
        let mut spec = SampleSpec::default();
        if drum {
            spec.pads = self
                .files
                .iter()
                .zip(0..)
                .map(|(file, pad)| PadSpec {
                    pad,
                    path: Self::text(file),
                })
                .collect();
        } else {
            spec.sample = Some(Self::text(&self.files[0]));
        }
        spec
    }

    /// The same samples as the app builds them from a project at [`RATE`].
    pub fn program(&self, drum: bool) -> Arc<Program> {
        self.program_at(drum, RATE as u32)
    }

    /// The same samples imported into a project at `rate`, the way the app's sampler load does it.
    pub fn program_at(&self, drum: bool, rate: u32) -> Arc<Program> {
        let project = tempfile::tempdir().expect("project folder");
        let count = if drum { 2 } else { 1 };
        let names: Vec<String> = (0..count).map(|i| format!("hit{i}.wav")).collect();
        let (source, sfz) = if drum {
            let pads: Vec<DrumPad> = names
                .iter()
                .zip(0..)
                .map(|(name, pad)| DrumPad {
                    pad,
                    path: name.clone(),
                    name: name.clone(),
                    one_shot: true,
                })
                .collect();
            let sfz = drum_sfz(&pads);
            (SamplerSource::Drum { pads }, sfz)
        } else {
            (
                SamplerSource::Sample {
                    root_key: 60,
                    one_shot: false,
                },
                single_sample_sfz(&names[0], 60, false),
            )
        };
        let state = SamplerState {
            version: ow_media::sampler::STATE_VERSION,
            name: String::new(),
            source,
            sfz,
            samples: names
                .iter()
                .zip(0..)
                .map(|(name, media)| {
                    let file = self.folder.path().join(name);
                    SampleRef {
                        path: name.clone(),
                        media,
                        name: name.clone(),
                        loop_points: read_wav_sampler_info(&file).and_then(|info| {
                            info.loop_points
                                .map(|points| scale_loop(points, info.sample_rate, rate))
                        }),
                        source_rate: probe_rate(&file),
                    }
                })
                .collect(),
            missing: Vec::new(),
            warnings: Vec::new(),
            summary: Default::default(),
        };
        let (program, _, failed) = build_program(
            &state,
            rate,
            |_| None,
            |sample| {
                let file = self.folder.path().join(&sample.path);
                let limits = ImportLimits::default();
                let imported =
                    import_file(&file, project.path(), rate, &limits).map_err(|e| e.to_string())?;
                let pcm = decode_file(&project.path().join(imported.path), &limits)
                    .map_err(|e| e.to_string())?;
                sample_data(&pcm.channels, rate, sample.loop_points).map(Arc::new)
            },
        );
        assert!(failed.is_empty());
        Arc::new(program)
    }
}

pub fn energy(audio: &[Vec<f32>; 2]) -> f32 {
    audio.iter().flatten().map(|s| s * s).sum()
}
