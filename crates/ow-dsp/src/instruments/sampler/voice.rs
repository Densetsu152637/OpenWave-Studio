//! One sampler voice: one zone's sample played at a pitch through an amplitude envelope.

use crate::instruments::common::{EnvCoefs, Envelope};
use crate::program::{CHOKE_RELEASE, LoopMode, OffMode, Resolved, SampleData, Zone, ZoneEnvelope};

/// The device-wide values a voice uses for one control interval.
#[derive(Debug, Clone, Copy)]
pub(super) struct Frame {
    /// Attack, decay, sustain and release from the envelope parameters.
    pub adsr: [f64; 4],
    /// Coefficients of `adsr`, shared by every zone without envelope overrides.
    pub coefs: EnvCoefs,
    /// Device tuning in cents.
    pub cents: f64,
    /// Output gain.
    pub gain: f32,
    /// The device's sample rate.
    pub sample_rate: f64,
}

/// A per-key adjustment on top of the zone (a drum machine's pad level, pan and tune). The
/// identity leaves the voice exactly as the zone plays it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Trim {
    /// Gains of the left and right output.
    pub gains: [f32; 2],
    /// Pitch offset in cents.
    pub cents: f64,
}

impl Trim {
    /// No change.
    pub const IDENTITY: Self = Self {
        gains: [1.0, 1.0],
        cents: 0.0,
    };
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Voice {
    pub active: bool,
    /// The note is held (no note-off yet, or the pedal holds it).
    pub gate: bool,
    /// The note-off came while the sustain pedal was down; the release waits for the pedal.
    pub sustained: bool,
    /// Stopping over [`CHOKE_RELEASE`] after a choke.
    choked: bool,
    pub key: u8,
    /// Note-on counter value, for stealing the oldest and for choking only older notes.
    pub age: u64,
    /// Index of the zone in the program.
    pub zone: usize,
    /// The zone plays one-shot: note-offs do not release it.
    one_shot: bool,
    /// Read position in the sample, in source frames.
    pos: f64,
    /// Source frames per output frame.
    step: f64,
    /// Pitch of the note in cents from the recorded pitch (zone tuning and key tracking).
    cents: f64,
    /// Source sample rate over the device's.
    rate: f64,
    /// The position has wrapped from the loop end at least once.
    wrapped: bool,
    velocity: f32,
    pub amp: Envelope,
    coefs: EnvCoefs,
    /// `coefs` cannot change for the rest of the note: the zone sets all four envelope values
    /// (every SFZ zone does), so the device's parameters do not reach it.
    coefs_fixed: bool,
    /// The last frame this voice added (before the device gain), to declick a cut.
    pub last: [f32; 2],
    /// The key's trim, refreshed with the control values.
    pub trim: Trim,
}

impl Voice {
    pub fn idle() -> Self {
        Self {
            active: false,
            gate: false,
            sustained: false,
            choked: false,
            key: 0,
            age: 0,
            zone: 0,
            one_shot: false,
            pos: 0.0,
            step: 1.0,
            cents: 0.0,
            rate: 1.0,
            wrapped: false,
            velocity: 0.0,
            amp: Envelope::idle(),
            coefs: EnvCoefs::default(),
            coefs_fixed: false,
            last: [0.0; 2],
            trim: Trim::IDENTITY,
        }
    }

    /// Starts `zone` (index `index`) for a note on `key` at `velocity`, from silence.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        index: usize,
        zone: &Zone,
        resolved: &Resolved,
        sample: &SampleData,
        key: u8,
        velocity: u8,
        age: u64,
        frame: &Frame,
        trim: Trim,
    ) {
        *self = Self::idle();
        self.trim = trim;
        self.active = true;
        self.gate = true;
        self.key = key;
        self.age = age;
        self.zone = index;
        self.one_shot = resolved.mode == LoopMode::OneShot;
        self.pos = resolved.start;
        self.cents = resolved.cents + (f64::from(key) - f64::from(zone.keycenter)) * zone.keytrack;
        self.rate = f64::from(sample.sample_rate()) / frame.sample_rate;
        let v = f64::from(velocity.clamp(1, 127)) / 127.0;
        let track = zone.amp_veltrack / 100.0;
        self.velocity = (1.0 - track * (1.0 - v * v)) as f32;
        self.amp.trigger();
        self.update_control(zone, frame);
        self.coefs_fixed = is_complete(&zone.envelope);
    }

    /// Recomputes pitch and envelope timing for the control interval that starts now.
    pub fn update_control(&mut self, zone: &Zone, frame: &Frame) {
        self.step = ((self.cents + frame.cents + self.trim.cents) / 1200.0).exp2() * self.rate;
        if !self.coefs_fixed {
            self.coefs = envelope(&zone.envelope, frame, self.choked);
        }
    }

    /// The key was let go (or the pedal lifted): releases the voice unless it is a one-shot.
    pub fn release(&mut self) {
        self.gate = false;
        self.sustained = false;
        if !self.one_shot {
            self.amp.release();
        }
    }

    /// Another zone's group stops this voice, one-shot or not.
    pub fn choke(&mut self, zone: &Zone, frame: &Frame) {
        self.gate = false;
        self.sustained = false;
        self.choked = zone.off_mode == OffMode::Fast;
        self.amp.release();
        self.coefs_fixed = false;
        self.update_control(zone, frame);
        self.coefs_fixed = is_complete(&zone.envelope);
    }

    /// Adds `left.len()` frames of this voice into the output; frees the voice at the end of the
    /// sample or of its release.
    pub fn render(
        &mut self,
        sample: &SampleData,
        resolved: &Resolved,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let looped = match resolved.mode {
            LoopMode::Continuous => resolved.looped,
            LoopMode::Sustain if self.gate => resolved.looped,
            _ => None,
        };
        let stereo = sample.channel_count() == 2;
        let (first, second) = (sample.channel(0), sample.channel(1));
        let mut read = Reader {
            looped,
            wrapped: self.wrapped,
            end: resolved.end,
        };
        let [gain_l, gain_r] = [
            resolved.gains[0] * self.trim.gains[0],
            resolved.gains[1] * self.trim.gains[1],
        ];
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            read.wrapped = self.wrapped;
            let base = self.pos.floor();
            let t = (self.pos - base) as f32;
            let at = base as i64;
            let s0 = read.interpolate(first, at, t);
            let s1 = if stereo {
                read.interpolate(second, at, t)
            } else {
                s0
            };
            let gain = self.amp.tick(&self.coefs) * self.velocity;
            let out = [s0 * gain_l * gain, s1 * gain_r * gain];
            *l += out[0];
            *r += out[1];
            self.last = out;
            if self.amp.finished() {
                *self = Self::idle();
                return;
            }
            self.pos += self.step;
            if let Some((ls, le)) = looped {
                if self.pos >= le as f64 {
                    let (ls, len) = (ls as f64, (le - ls) as f64);
                    self.pos = ls + (self.pos - ls) % len;
                    self.wrapped = true;
                }
            } else if self.pos >= resolved.end as f64 {
                *self = Self::idle();
                return;
            }
        }
    }
}

/// True when `overrides` sets every envelope value, so the coefficients depend on the zone
/// (and a choke) alone.
fn is_complete(overrides: &ZoneEnvelope) -> bool {
    overrides.attack.is_some()
        && overrides.decay.is_some()
        && overrides.sustain.is_some()
        && overrides.release.is_some()
}

/// Envelope coefficients for a zone's overrides, the device's envelope and a choke.
fn envelope(overrides: &ZoneEnvelope, frame: &Frame, choked: bool) -> EnvCoefs {
    if !choked && *overrides == ZoneEnvelope::default() {
        return frame.coefs;
    }
    let [attack, decay, sustain, release] = frame.adsr;
    let release = if choked {
        CHOKE_RELEASE
    } else {
        overrides.release.unwrap_or(release)
    };
    EnvCoefs::new(
        overrides.attack.unwrap_or(attack),
        overrides.decay.unwrap_or(decay),
        overrides.sustain.unwrap_or(sustain),
        release,
        frame.sample_rate,
    )
}

/// Reads sample frames for interpolation, wrapping around the loop while it repeats.
#[derive(Debug, Clone, Copy)]
struct Reader {
    looped: Option<(usize, usize)>,
    wrapped: bool,
    end: usize,
}

impl Reader {
    /// Frame `index` as playback sees it: inside a repeating loop, a frame past the loop end is
    /// read from the same distance past the loop start, and, once the position has wrapped, a
    /// frame before the loop start is read from the same distance before the loop end, so the
    /// interpolation is continuous across the join. Outside the played range it is silence.
    #[inline]
    fn frame(&self, data: &[f32], index: i64) -> f32 {
        let mut index = index;
        if let Some((ls, le)) = self.looped {
            let (ls, le) = (ls as i64, le as i64);
            if index >= le {
                index = ls + (index - ls) % (le - ls);
            } else if self.wrapped && index < ls {
                index += le - ls;
            }
        }
        if index < 0 || index >= self.end as i64 {
            0.0
        } else {
            data[index as usize]
        }
    }

    /// The signal at frame `at` plus `t` (0 to 1): 4-point, third-order Hermite interpolation,
    /// exact at whole frames.
    #[inline]
    fn interpolate(&self, data: &[f32], at: i64, t: f32) -> f32 {
        let x0 = self.frame(data, at - 1);
        let x1 = self.frame(data, at);
        let x2 = self.frame(data, at + 1);
        let x3 = self.frame(data, at + 2);
        let c1 = 0.5 * (x2 - x0);
        let c2 = x0 - 2.5 * x1 + 2.0 * x2 - 0.5 * x3;
        let c3 = 0.5 * (x3 - x0) + 1.5 * (x1 - x2);
        ((c3 * t + c2) * t + c1) * t + x1
    }
}
