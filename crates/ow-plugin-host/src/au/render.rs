//! The audio-thread half: the unit's render block, its pull-input block and the buffers between.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2_audio_toolbox::{AUAudioUnit, AUEventSampleTimeImmediate, AudioUnitRenderActionFlags};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp, AudioTimeStampFlags};
use ow_dsp::{Event, EventKind};

use super::unit::Channels;
use crate::hosted::{Pending, PluginProcessor, Releases};

type PullFn = dyn Fn(
    NonNull<AudioUnitRenderActionFlags>,
    NonNull<AudioTimeStamp>,
    u32,
    isize,
    NonNull<AudioBufferList>,
) -> i32;
type RenderFn = dyn Fn(
    NonNull<AudioUnitRenderActionFlags>,
    NonNull<AudioTimeStamp>,
    u32,
    isize,
    NonNull<AudioBufferList>,
    *mut DynBlock<PullFn>,
) -> i32;
type ParameterFn = dyn Fn(i64, u32, u64, f32);
type MidiFn = dyn Fn(i64, u8, isize, NonNull<u8>);

/// An `AudioBufferList` with room for two buffers.
#[repr(C)]
struct StereoList {
    count: u32,
    buffers: [AudioBuffer; 2],
}

/// The activated unit as the audio thread uses it. Everything is allocated when it is made.
pub(super) struct AudioSide {
    unit: Retained<AUAudioUnit>,
    render: RcBlock<RenderFn>,
    parameter: Option<RcBlock<ParameterFn>>,
    midi: Option<RcBlock<MidiFn>>,
    pull: RcBlock<PullFn>,
    /// Parameter id to tree address.
    addresses: Vec<(u32, u64)>,
    channels: Channels,
    /// What the pull block hands to the unit. Never resized: the block holds its pointers.
    input: [Vec<f32>; 2],
    output: [Vec<f32>; 2],
    sample_time: f64,
}

// SAFETY: the unit and its blocks are made for being called from a render thread, and the owner
// keeps the side behind a mutex, so one thread uses it at a time.
unsafe impl Send for AudioSide {}

impl AudioSide {
    /// Takes the blocks of an activated unit. Control thread.
    pub(super) fn new(
        unit: Retained<AUAudioUnit>,
        channels: Channels,
        max_block: usize,
        addresses: Vec<(u32, u64)>,
    ) -> Result<Self, String> {
        let max_block = max_block.max(1);
        let mut input = [vec![0.0_f32; max_block], vec![0.0_f32; max_block]];
        let output = [vec![0.0_f32; max_block], vec![0.0_f32; max_block]];
        let sources = [input[0].as_mut_ptr(), input[1].as_mut_ptr()];
        let pull = RcBlock::new(
            move |_flags: NonNull<AudioUnitRenderActionFlags>,
                  _time: NonNull<AudioTimeStamp>,
                  frames: u32,
                  _bus: isize,
                  data: NonNull<AudioBufferList>|
                  -> i32 {
                let frames = (frames as usize).min(max_block);
                let list = data.as_ptr();
                // SAFETY: the unit passes a list with `mNumberBuffers` buffers; `sources`
                // hold `max_block` frames as long as the side that owns this block lives.
                unsafe {
                    let count = ((*list).mNumberBuffers as usize).min(2);
                    let first = ptr::addr_of_mut!((*list).mBuffers).cast::<AudioBuffer>();
                    for (channel, &source) in sources.iter().enumerate().take(count) {
                        let buffer = &mut *first.add(channel);
                        if buffer.mData.is_null() {
                            buffer.mData = source.cast::<c_void>();
                        } else {
                            ptr::copy(source, buffer.mData.cast::<f32>(), frames);
                        }
                        buffer.mDataByteSize = (frames * size_of::<f32>()) as u32;
                    }
                }
                0
            },
        );
        // SAFETY: getters of an activated unit; the blocks are copied, so they outlive the call.
        let (render, parameter, midi) = unsafe {
            (
                RcBlock::copy(unit.renderBlock().cast()),
                RcBlock::copy(unit.scheduleParameterBlock().cast()),
                RcBlock::copy(unit.scheduleMIDIEventBlock().cast()),
            )
        };
        Ok(Self {
            render: render.ok_or("the Audio Unit has no render block")?,
            parameter,
            midi,
            pull,
            unit,
            addresses,
            channels,
            input,
            output,
            sample_time: 0.0,
        })
    }

    pub(super) fn unit(&self) -> &AUAudioUnit {
        &self.unit
    }

    fn schedule(
        parameter: &Option<RcBlock<ParameterFn>>,
        addresses: &[(u32, u64)],
        id: u32,
        value: f64,
    ) {
        if let Some(block) = parameter
            && let Some(&(_, address)) = addresses.iter().find(|(known, _)| *known == id)
        {
            block.call((AUEventSampleTimeImmediate, 0, address, value as f32));
        }
    }

    fn note(&self, offset: u32, kind: EventKind) {
        let Some(block) = &self.midi else {
            return;
        };
        let mut bytes = match kind {
            EventKind::NoteOn { key, velocity } => [0x90, key, velocity],
            EventKind::NoteOff { key } => [0x80, key, 0],
            EventKind::ControlChange { controller, value } => [0xb0, controller, value],
        };
        let Some(data) = NonNull::new(bytes.as_mut_ptr()) else {
            return;
        };
        block.call((AUEventSampleTimeImmediate + i64::from(offset), 0, 3, data));
    }

    /// Renders frames `from..from + frames` of `audio` in place. False when the unit failed.
    fn render(&mut self, audio: &mut [&mut [f32]; 2], from: usize, frames: usize) -> bool {
        let range = from..from + frames;
        match self.channels.input {
            0 => {}
            1 => {
                for (frame, sample) in self.input[0][..frames].iter_mut().enumerate() {
                    *sample = 0.5 * (audio[0][from + frame] + audio[1][from + frame]);
                }
            }
            _ => {
                self.input[0][..frames].copy_from_slice(&audio[0][range.clone()]);
                self.input[1][..frames].copy_from_slice(&audio[1][range.clone()]);
            }
        }
        let outputs = self.channels.output.min(2);
        let bytes = (frames * size_of::<f32>()) as u32;
        let [left, right] = &mut self.output;
        let mut list = StereoList {
            count: outputs as u32,
            buffers: [left, right].map(|buffer| AudioBuffer {
                mNumberChannels: 1,
                mDataByteSize: bytes,
                mData: buffer.as_mut_ptr().cast::<c_void>(),
            }),
        };
        // SAFETY: an all-zero time stamp is valid; the fields that count are set below.
        let mut time: AudioTimeStamp = unsafe { std::mem::zeroed() };
        time.mSampleTime = self.sample_time;
        time.mFlags = AudioTimeStampFlags::SampleTimeValid;
        self.sample_time += frames as f64;
        let mut flags = AudioUnitRenderActionFlags(0);
        let pull: *const DynBlock<PullFn> = &*self.pull;
        let status = self.render.call((
            NonNull::from(&mut flags),
            NonNull::from(&mut time),
            frames as u32,
            0,
            NonNull::from(&mut list).cast::<AudioBufferList>(),
            pull.cast_mut(),
        ));
        if status != 0 {
            return false;
        }
        for (channel, out) in audio.iter_mut().enumerate() {
            let source = list.buffers[channel.min(outputs - 1)].mData.cast::<f32>();
            if source.is_null() {
                return false;
            }
            // SAFETY: the unit filled `frames` frames at the pointer it left in the list,
            // which is not part of `audio`.
            unsafe { ptr::copy(source, out[range.clone()].as_mut_ptr(), frames) };
        }
        true
    }

    fn run(
        &mut self,
        pending: &mut Pending,
        releases: &Releases,
        generation: u64,
        audio: &mut [&mut [f32]; 2],
        events: &[Event],
    ) -> bool {
        let Self {
            parameter,
            addresses,
            ..
        } = self;
        releases.take(generation, |id, value| {
            Self::schedule(parameter, addresses, id, value);
        });
        pending.drain(|id, value| Self::schedule(parameter, addresses, id, value));
        let total = audio[0].len().min(audio[1].len());
        let max_block = self.input[0].len();
        let mut from = 0;
        while from < total {
            let frames = (total - from).min(max_block);
            for event in events {
                let at = event.offset as usize;
                if at >= from && at < from + frames {
                    self.note((at - from) as u32, event.kind);
                }
            }
            if !self.render(audio, from, frames) {
                return false;
            }
            from += frames;
        }
        true
    }
}

/// The audio side of one instance, replaced when it is re-activated.
pub(super) type Slot = Arc<Mutex<Option<AudioSide>>>;

/// The processor a device node owns.
pub(super) struct AuProcessor {
    pub(super) slot: Slot,
    pub(super) latency: Arc<AtomicU32>,
    pub(super) instrument: bool,
    pub(super) pending: Pending,
    pub(super) releases: Arc<Releases>,
    pub(super) generation: u64,
}

impl PluginProcessor for AuProcessor {
    fn process(&mut self, audio: &mut [&mut [f32]; 2], events: &[Event]) {
        // A held lock means the control side is re-activating or releasing the unit: skip the
        // block (an effect passes its input through, an instrument is silent).
        let processed = match self.slot.try_lock() {
            Ok(mut slot) => slot.as_mut().is_some_and(|side| {
                side.run(
                    &mut self.pending,
                    &self.releases,
                    self.generation,
                    audio,
                    events,
                )
            }),
            Err(_) => false,
        };
        if !processed && self.instrument {
            audio[0].fill(0.0);
            audio[1].fill(0.0);
        }
    }

    fn set_param(&mut self, id: u32, value: f64) {
        self.pending.set(id, value);
    }

    fn reset(&mut self) {
        if let Ok(slot) = self.slot.try_lock()
            && let Some(side) = slot.as_ref()
        {
            // SAFETY: a live unit that nothing else renders while the slot is held.
            unsafe { side.unit().reset() };
        }
    }

    fn latency_frames(&self) -> u32 {
        self.latency.load(Ordering::Relaxed)
    }
}
