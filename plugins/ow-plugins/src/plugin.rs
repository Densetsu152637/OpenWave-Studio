//! The nice-plug adapter around one built-in [`Device`].

use std::num::NonZeroU32;
use std::sync::Arc;

use nice_plug::midi::Key;
use nice_plug::prelude::*;
use ow_dsp::{Device, Event};

use crate::editor::{OwEditor, create};
use crate::params::OwParams;
use crate::{EXPORTS, Export};

/// Most events of one host block; the rest are dropped rather than allocating on the audio thread.
const MAX_EVENTS: usize = 2048;

const fn id16(slug: &str) -> [u8; 16] {
    let mut id = [0_u8; 16];
    let prefix = b"OWSt";
    let slug = slug.as_bytes();
    assert!(slug.len() <= id.len() - prefix.len());
    let mut i = 0;
    while i < prefix.len() {
        id[i] = prefix[i];
        i += 1;
    }
    let mut j = 0;
    while j < slug.len() {
        id[prefix.len() + j] = slug[j];
        j += 1;
    }
    id
}

const STEREO: NonZeroU32 = new_nonzero_u32(2);

const INSTRUMENT_IO: &[AudioIOLayout] = &[AudioIOLayout {
    main_input_channels: None,
    main_output_channels: Some(STEREO),
    ..AudioIOLayout::const_default()
}];
const EFFECT_IO: &[AudioIOLayout] = &[AudioIOLayout {
    main_input_channels: Some(STEREO),
    main_output_channels: Some(STEREO),
    ..AudioIOLayout::const_default()
}];
const SIDECHAIN_IO: &[AudioIOLayout] = &[AudioIOLayout {
    main_input_channels: Some(STEREO),
    main_output_channels: Some(STEREO),
    aux_input_ports: &[STEREO],
    ..AudioIOLayout::const_default()
}];

/// The plugin of `EXPORTS[K]`.
pub struct OwPlugin<const K: usize> {
    params: Arc<OwParams>,
    device: Option<Box<dyn Device>>,
    /// Bits of the value the device was last given, per descriptor.
    applied: Vec<u64>,
    events: Vec<Event>,
    chunk: Vec<Event>,
    transport: Option<(u64, bool)>,
    latency: u32,
    max_block: usize,
}

impl<const K: usize> OwPlugin<K> {
    const EXPORT: &'static Export = &EXPORTS[K];

    /// The instance's parameters.
    pub fn parameters(&self) -> &Arc<OwParams> {
        &self.params
    }

    /// Gives the device every parameter that changed.
    fn apply_params(params: &OwParams, applied: &mut [u64], device: &mut dyn Device) {
        for ((descriptor, control), last) in
            params.info.params.iter().zip(&params.controls).zip(applied)
        {
            let value = control.value(descriptor);
            if value.to_bits() != *last {
                *last = value.to_bits();
                device.set_param(descriptor.id, value);
            }
        }
    }
}

impl<const K: usize> Default for OwPlugin<K> {
    fn default() -> Self {
        Self {
            params: Arc::new(OwParams::new(Self::EXPORT.info)),
            device: None,
            applied: Vec::new(),
            events: Vec::with_capacity(MAX_EVENTS),
            chunk: Vec::with_capacity(MAX_EVENTS),
            transport: None,
            latency: 0,
            max_block: 0,
        }
    }
}

fn velocity(value: f32) -> u8 {
    (value * 127.0).round().clamp(1.0, 127.0) as u8
}

/// Appends what `event` means to a device.
fn convert<S>(event: &NoteEvent<S>, events: &mut Vec<Event>) {
    let mut push = |e| {
        if events.len() < MAX_EVENTS {
            events.push(e);
        }
    };
    match *event {
        NoteEvent::NoteOn {
            timing,
            key: Key::Number(key),
            velocity: v,
            ..
        } => push(Event::note_on(timing, key.min(127), velocity(v))),
        NoteEvent::NoteOff { timing, key, .. } | NoteEvent::Choke { timing, key, .. } => {
            match key {
                Key::Number(key) => push(Event::note_off(timing, key.min(127))),
                Key::Wildcard => (0..128).for_each(|key| push(Event::note_off(timing, key))),
            }
        }
        NoteEvent::MidiCC {
            timing, cc, value, ..
        } => push(Event::control_change(
            timing,
            cc.min(127),
            (value * 127.0).round().clamp(0.0, 127.0) as u8,
        )),
        _ => {}
    }
}

impl<const K: usize> Plugin for OwPlugin<K> {
    const NAME: &'static str = Self::EXPORT.name;
    const VENDOR: &'static str = "OpenWave Studio";
    const URL: &'static str = env!("CARGO_PKG_REPOSITORY");
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = if Self::EXPORT.info.instrument {
        INSTRUMENT_IO
    } else if Self::EXPORT.info.sidechain {
        SIDECHAIN_IO
    } else {
        EFFECT_IO
    };
    const MIDI_INPUT: MidiConfig = if Self::EXPORT.info.instrument {
        MidiConfig::MidiCCs
    } else {
        MidiConfig::None
    };
    const SAMPLE_ACCURATE_AUTOMATION: bool = true;

    type Editor = nice_plug_egui::EguiEditor<OwEditor>;
    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _executor: AsyncExecutor<Self>) -> Option<Self::Editor> {
        create(Self::EXPORT.name, self.params.clone())
    }

    fn activate(
        &mut self,
        _layout: &AudioIOLayout,
        config: &BufferConfig,
        context: &mut impl ActivateContext<Self>,
    ) -> bool {
        let info = Self::EXPORT.info;
        let max_block = (config.max_buffer_size as usize).max(1);
        let mut device = info.create(config.sample_rate, max_block);
        self.applied = info.params.iter().map(|p| p.default.to_bits()).collect();
        Self::apply_params(&self.params, &mut self.applied, device.as_mut());
        if let Some(samples) = &self.params.samples {
            samples.set_rate(config.sample_rate);
            samples.install(device.as_mut());
        }
        // Nobody reads a readout here.
        device.set_analysis(false);
        self.latency = device.latency_frames();
        context.set_latency_samples(self.latency);
        self.transport = None;
        self.max_block = max_block;
        self.device = Some(device);
        true
    }

    fn reset(&mut self) {
        if let Some(device) = &mut self.device {
            device.reset();
        }
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let Some(device) = self.device.as_mut() else {
            return ProcessStatus::Normal;
        };
        let transport = context.transport();
        let tempo = transport.tempo.unwrap_or(120.0);
        let now = (tempo.to_bits(), transport.playing);
        if self.transport != Some(now) {
            device.set_transport(tempo, transport.playing);
            self.transport = Some(now);
        }
        Self::apply_params(&self.params, &mut self.applied, device.as_mut());
        if let Some(samples) = &self.params.samples {
            samples.sync(device.as_mut());
        }
        let latency = device.latency_frames();
        if latency != self.latency {
            self.latency = latency;
            // CLAP allows a new latency only during activation, where `activate` reports it.
            // Announcing it from here makes the wrapper call the host's `changed` whenever its
            // main thread gets to it, which may be after the plugin was deactivated.
            if context.plugin_api() == PluginApi::Clap {
                context.request_restart();
            } else {
                context.set_latency_samples(latency);
            }
        }
        self.events.clear();
        while let Some(event) = context.next_event() {
            convert(&event, &mut self.events);
        }

        let frames = buffer.samples();
        let [left, right, ..] = buffer.as_slice() else {
            return ProcessStatus::Normal;
        };
        let external = self.params.sidechain.as_ref().is_some_and(|p| p.value());
        let key = match aux.inputs.first_mut() {
            Some(input) if external && input.samples() >= frames => {
                match input.as_slice_immutable() {
                    [l, r, ..] => Some([&**l, &**r]),
                    _ => None,
                }
            }
            _ => None,
        };
        let mut start = 0;
        let mut next = 0;
        while start < frames {
            let end = frames.min(start + self.max_block);
            self.chunk.clear();
            while let Some(event) = self.events.get(next)
                && ((event.offset as usize) < end || end == frames)
            {
                let offset = (event.offset as usize).clamp(start, end - 1) - start;
                self.chunk.push(Event {
                    offset: offset as u32,
                    ..*event
                });
                next += 1;
            }
            let mut audio = [&mut left[start..end], &mut right[start..end]];
            match key {
                Some([l, r]) => device.process_sidechain(
                    &mut audio,
                    &[&l[start..end], &r[start..end]],
                    &self.chunk,
                ),
                None => device.process(&mut audio, &self.chunk),
            }
            start = end;
        }
        // Tails (reverb, delay, releases) keep sounding after the input stops.
        ProcessStatus::KeepAlive
    }
}

impl<const K: usize> ClapPlugin for OwPlugin<K> {
    const CLAP_ID: &'static str = {
        // One id per plugin; the table is checked against EXPORTS by a test.
        CLAP_IDS[K]
    };
    const CLAP_DESCRIPTION: Option<&'static str> = Some("A built-in device of OpenWave Studio");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = if Self::EXPORT.info.instrument {
        &[ClapFeature::Instrument, ClapFeature::Stereo]
    } else {
        &[ClapFeature::AudioEffect, ClapFeature::Stereo]
    };
}

impl<const K: usize> Vst3Plugin for OwPlugin<K> {
    const VST3_CLASS_ID: [u8; 16] = id16(Self::EXPORT.slug);
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = if Self::EXPORT.info.instrument {
        &[Vst3SubCategory::Instrument, Vst3SubCategory::Stereo]
    } else {
        &[Vst3SubCategory::Fx, Vst3SubCategory::Stereo]
    };
}

/// CLAP ids in [`EXPORTS`] order.
pub const CLAP_IDS: [&str; 17] = [
    "studio.openwave.synth",
    "studio.openwave.fm",
    "studio.openwave.sampler",
    "studio.openwave.drum",
    "studio.openwave.eq",
    "studio.openwave.compressor",
    "studio.openwave.reverb",
    "studio.openwave.limiter",
    "studio.openwave.delay",
    "studio.openwave.utility",
    "studio.openwave.gate",
    "studio.openwave.chorus",
    "studio.openwave.flanger",
    "studio.openwave.phaser",
    "studio.openwave.saturation",
    "studio.openwave.filter",
    "studio.openwave.bitcrusher",
];
