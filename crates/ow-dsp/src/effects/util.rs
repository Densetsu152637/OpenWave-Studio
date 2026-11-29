//! Small building blocks shared by the modulation, delay and dynamics effects: a per-sample
//! parameter smoother, an interpolating delay line, a sine LFO and a few helpers.
//!
//! Everything here is allocation-free after construction (the delay line is sized in `prepare`).
//! Smoothing runs per sample, never per block, so a render is bit-identical whatever the block
//! size.

use std::f64::consts::TAU;

/// A sample rate a device can use: finite and at least 8 kHz, otherwise 48 kHz.
pub fn sane_rate(sample_rate: f32) -> f64 {
    if sample_rate.is_finite() && sample_rate >= 8_000.0 {
        f64::from(sample_rate)
    } else {
        48_000.0
    }
}

/// A different fraction 0 to 1 for every call (the golden-ratio sequence over a global
/// counter): where in its hop an analyzing instance runs, so several instances spread their
/// FFTs over different blocks. Allocation-free; called on a control thread at construction.
pub fn instance_phase() -> f64 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    (f64::from(n) * 0.618_033_988_749_894_8).fract()
}

/// Decibels to a linear gain.
pub fn db_to_gain(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}

/// Flushes values too small to matter, and any that are not finite, to zero, so feedback loops
/// never reach denormals and one NaN or infinity cannot poison a loop.
pub fn flush(x: f32) -> f32 {
    if x.is_finite() && x.abs() >= 1.0e-20 {
        x
    } else {
        0.0
    }
}

/// Replaces every sample of `audio` that is not finite with silence, so one bad sample from
/// upstream cannot enter an effect's state.
pub fn sanitize(audio: &mut [&mut [f32]; 2]) {
    for sample in audio.iter_mut().flat_map(|channel| channel.iter_mut()) {
        if !sample.is_finite() {
            *sample = 0.0;
        }
    }
}

/// The one-pole coefficient that settles about 63 % of the way in `ms` milliseconds.
pub fn one_pole_coef(ms: f64, sample_rate: f64) -> f64 {
    if ms > 0.0 {
        (-1.0 / (ms * 0.001 * sample_rate)).exp()
    } else {
        0.0
    }
}

/// A value that glides toward its target with a one-pole filter, advanced once per sample.
///
/// Until the first [`next`](Self::next) after construction or [`snap`](Self::snap), a change
/// applies at once, so a project's saved values never glide in from the defaults.
#[derive(Debug, Clone, Copy)]
pub struct Smooth {
    current: f64,
    target: f64,
    coef: f64,
    live: bool,
}

impl Smooth {
    /// A smoother at `value` with no glide until [`set_time`](Self::set_time).
    pub const fn new(value: f64) -> Self {
        Self {
            current: value,
            target: value,
            coef: 0.0,
            live: false,
        }
    }

    /// Glide time constant in milliseconds (0 for none), then jumps to the target.
    pub fn set_time(&mut self, ms: f64, sample_rate: f64) {
        self.coef = one_pole_coef(ms, sample_rate);
        self.snap();
    }

    /// Sets a new target.
    pub fn set(&mut self, value: f64) {
        self.target = value;
        if !self.live || self.coef == 0.0 {
            self.current = value;
        }
    }

    /// Jumps to the target.
    pub fn snap(&mut self) {
        self.current = self.target;
        self.live = false;
    }

    /// True when the value has reached its target.
    pub fn settled(&self) -> bool {
        self.current == self.target
    }

    /// Advances one sample and returns the value.
    pub fn next(&mut self) -> f64 {
        self.live = true;
        if self.current != self.target {
            let next = self.target + (self.current - self.target) * self.coef;
            self.current = if (next - self.target).abs() < 1.0e-9 * (1.0 + self.target.abs()) {
                self.target
            } else {
                next
            };
        }
        self.current
    }
}

/// A mono delay line read with linear interpolation.
///
/// [`read`](Self::read) is taken before [`push`](Self::push) for the same frame, so a delay of
/// `d` frames returns the sample pushed `d` pushes ago (`d` of at least 1).
#[derive(Debug, Clone, Default)]
pub struct DelayLine {
    buffer: Vec<f32>,
    mask: usize,
    write: usize,
}

impl DelayLine {
    /// A line that can delay by up to `max_frames`. Allocates.
    pub fn new(max_frames: usize) -> Self {
        let len = (max_frames + 3).next_power_of_two();
        Self {
            buffer: vec![0.0; len],
            mask: len - 1,
            write: 0,
        }
    }

    /// The longest delay in frames [`read`](Self::read) honours.
    pub fn max_delay(&self) -> f64 {
        self.buffer.len().saturating_sub(2) as f64
    }

    /// Silences the line.
    pub fn clear(&mut self) {
        self.buffer.fill(0.0);
        self.write = 0;
    }

    /// Stores the next frame.
    pub fn push(&mut self, x: f32) {
        if self.buffer.is_empty() {
            return;
        }
        self.buffer[self.write] = x;
        self.write = (self.write + 1) & self.mask;
    }

    /// The signal `delay` frames ago, limited to `1..=max_delay`.
    pub fn read(&self, delay: f64) -> f32 {
        if self.buffer.is_empty() {
            return 0.0;
        }
        let delay = delay.clamp(1.0, self.max_delay());
        let whole = delay as usize;
        let frac = (delay - whole as f64) as f32;
        let a = self.buffer[self.write.wrapping_sub(whole) & self.mask];
        if frac == 0.0 {
            return a;
        }
        let b = self.buffer[self.write.wrapping_sub(whole + 1) & self.mask];
        a + (b - a) * frac
    }
}

/// A sine low-frequency oscillator.
#[derive(Debug, Clone, Copy, Default)]
pub struct Lfo {
    phase: f64,
}

impl Lfo {
    /// Back to phase zero.
    pub fn reset(&mut self) {
        self.phase = 0.0;
    }

    /// Captures the current phase, then advances by `inc` cycles.
    pub fn tick(&mut self, inc: f64) -> Phase {
        let now = self.phase;
        self.phase += inc;
        if self.phase >= 1.0 {
            self.phase -= self.phase.floor();
        }
        Phase(now)
    }
}

/// An LFO phase captured by [`Lfo::tick`], readable at any offset.
#[derive(Debug, Clone, Copy)]
pub struct Phase(f64);

impl Phase {
    /// Sine, -1 to 1, at `offset` cycles ahead.
    pub fn sine(self, offset: f64) -> f64 {
        (TAU * (self.0 + offset)).sin()
    }
}

/// A one-pole low-pass filter state, one channel.
#[derive(Debug, Clone, Copy, Default)]
pub struct OnePole {
    state: f32,
}

impl OnePole {
    /// Clears the state.
    pub fn reset(&mut self) {
        self.state = 0.0;
    }

    /// Low-pass of `x` with coefficient `a` (see [`one_pole_cutoff`]).
    pub fn lowpass(&mut self, x: f32, a: f32) -> f32 {
        self.state = flush(self.state + a * (x - self.state));
        self.state
    }
}

/// The one-pole coefficient `a` for a cutoff of `hz`.
pub fn one_pole_cutoff(hz: f64, sample_rate: f64) -> f32 {
    (1.0 - (-TAU * hz / sample_rate).exp()) as f32
}

/// A first-order DC blocker (high-pass), one channel.
#[derive(Debug, Clone, Copy, Default)]
pub struct DcBlock {
    x1: f64,
    y1: f64,
}

impl DcBlock {
    /// Clears the state.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Filters one sample; `r` comes from [`dc_pole`].
    pub fn tick(&mut self, x: f32, r: f64) -> f32 {
        let x = f64::from(x);
        let y = x - self.x1 + r * self.y1;
        self.x1 = x;
        self.y1 = if y.is_finite() && y.abs() >= 1.0e-24 {
            y
        } else {
            0.0
        };
        y as f32
    }
}

/// The DC blocker pole for a corner of `hz`.
pub fn dc_pole(hz: f64, sample_rate: f64) -> f64 {
    1.0 - TAU * hz / sample_rate
}
