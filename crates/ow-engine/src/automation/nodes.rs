//! The mixer stages of an automated strip: a gain stage whose level and mute follow lanes, and
//! a pan stage whose position does.

use std::f64::consts::LN_10;
use std::sync::Arc;

use ow_ipc::TelemetryBank;
use ow_model::PanLaw;

use super::AutoParam;
use crate::graph::{Node, ProcessContext};
use crate::mixer::pan_gains;

/// Frames over which an automated mute fades in or out, so a switch does not click.
pub const MUTE_RAMP_FRAMES: usize = 64;

/// Stereo (or `channels`-wide) gain whose level in dB and mute can each follow automation, per
/// sample. Used for automated faders and sends.
///
/// The gain of a frame is `factor * 10^(dB / 20) * mute`, where `factor` holds what does not
/// move (polarity, solo, and a static mute when the mute is not automated) and `mute` fades
/// between 1 and 0 over [`MUTE_RAMP_FRAMES`] whenever the mute value crosses 0.5.
pub struct StripGainNode {
    channels: usize,
    gain_db: Option<AutoParam>,
    static_db: f64,
    mute: Option<AutoParam>,
    factor: f32,
    mute_gain: f32,
    /// The mute has been read once: the first block starts in its state instead of fading.
    primed: bool,
    gains: Vec<f64>,
    mutes: Vec<f64>,
    meter: Option<(Arc<TelemetryBank>, usize)>,
}

impl StripGainNode {
    /// A gain over `channels` channels at `static_db` (or following `gain_db`), scaled by
    /// `factor` and silenced while `mute` (if given) is at or above 0.5.
    pub fn new(
        channels: usize,
        static_db: f64,
        gain_db: Option<AutoParam>,
        mute: Option<AutoParam>,
        factor: f32,
    ) -> Self {
        Self {
            channels,
            gain_db,
            static_db,
            mute,
            factor,
            mute_gain: 1.0,
            primed: false,
            gains: Vec::new(),
            mutes: Vec::new(),
            meter: None,
        }
    }

    /// Publishes the block peak and RMS of the output like
    /// [`GainNode::with_meter`](crate::GainNode::with_meter).
    pub fn with_meter(mut self, bank: Arc<TelemetryBank>, slot: usize) -> Self {
        self.meter = Some((bank, slot));
        self
    }
}

fn db_to_gain(db: f64) -> f64 {
    (db * LN_10 / 20.0).exp()
}

impl Node for StripGainNode {
    fn name(&self) -> &'static str {
        "automated-gain"
    }
    fn input_channels(&self) -> usize {
        self.channels
    }
    fn output_channels(&self) -> usize {
        self.channels
    }
    fn prepare(&mut self, _sample_rate: u32, max_block: usize) {
        self.gains = vec![0.0; max_block];
        self.mutes = vec![0.0; max_block];
        self.primed = false;
    }
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        let frames = ctx.frames;
        match &mut self.gain_db {
            Some(param) => param.render(&ctx.timing, &mut self.gains),
            None => self.gains[..frames].fill(self.static_db),
        }
        for gain in &mut self.gains[..frames] {
            *gain = db_to_gain(*gain);
        }
        let step = 1.0 / MUTE_RAMP_FRAMES as f32;
        if let Some(param) = &mut self.mute {
            param.render(&ctx.timing, &mut self.mutes);
            if !self.primed {
                // Start in the state the first frame asks for rather than fading into it.
                self.mute_gain = if self.mutes[0] >= 0.5 { 0.0 } else { 1.0 };
                self.primed = true;
            }
            for (gain, mute) in self.gains[..frames].iter_mut().zip(&self.mutes[..frames]) {
                let target = if *mute >= 0.5 { 0.0 } else { 1.0 };
                self.mute_gain = if self.mute_gain < target {
                    (self.mute_gain + step).min(target)
                } else {
                    (self.mute_gain - step).max(target)
                };
                *gain *= f64::from(self.mute_gain);
            }
        }
        let factor = f64::from(self.factor);
        let mut peak = [0.0_f32; 2];
        let mut mean_square = [0.0_f32; 2];
        for channel in 0..self.channels {
            let input = ctx.inputs.channel(channel);
            let output = ctx.outputs.channel_mut(channel);
            for ((out, sample), gain) in output.iter_mut().zip(input).zip(&self.gains) {
                *out = (f64::from(*sample) * gain * factor) as f32;
            }
            if self.meter.is_some() && channel < 2 {
                let (mut top, mut sum) = (0.0_f32, 0.0_f32);
                for sample in output.iter() {
                    top = top.max(sample.abs());
                    sum += sample * sample;
                }
                peak[channel] = top;
                mean_square[channel] = sum / output.len().max(1) as f32;
            }
        }
        if let Some((bank, slot)) = &self.meter {
            if self.channels < 2 {
                peak[1] = peak[0];
                mean_square[1] = mean_square[0];
            }
            bank.write_meter(*slot, peak, [mean_square[0].sqrt(), mean_square[1].sqrt()]);
        }
    }
}

/// Stereo pan or balance stage whose position follows automation, per sample: the gains are
/// [`pan_gains`] of the frame's pan value.
pub struct AutoPanNode {
    pan: AutoParam,
    mono: bool,
    law: PanLaw,
    pans: Vec<f64>,
    gains: Vec<[f32; 2]>,
}

impl AutoPanNode {
    /// A pan stage following `pan`, for a mono source (pan law `law`) or a stereo one (balance).
    pub fn new(pan: AutoParam, mono: bool, law: PanLaw) -> Self {
        Self {
            pan,
            mono,
            law,
            pans: Vec::new(),
            gains: Vec::new(),
        }
    }
}

impl Node for AutoPanNode {
    fn name(&self) -> &'static str {
        "automated-pan"
    }
    fn input_channels(&self) -> usize {
        2
    }
    fn output_channels(&self) -> usize {
        2
    }
    fn prepare(&mut self, _sample_rate: u32, max_block: usize) {
        self.pans = vec![0.0; max_block];
        self.gains = vec![[1.0; 2]; max_block];
    }
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        let frames = ctx.frames;
        self.pan.render(&ctx.timing, &mut self.pans);
        let mut last = f64::NAN;
        let mut gains = [1.0_f32; 2];
        for (pan, slot) in self.pans[..frames].iter().zip(&mut self.gains) {
            // The law is only recomputed when the position moves.
            if *pan != last {
                gains = pan_gains(*pan, self.mono, self.law);
                last = *pan;
            }
            *slot = gains;
        }
        for channel in 0..2 {
            let input = ctx.inputs.channel(channel);
            let output = ctx.outputs.channel_mut(channel);
            for ((out, sample), gains) in output.iter_mut().zip(input).zip(&self.gains) {
                *out = sample * gains[channel];
            }
        }
    }
}
