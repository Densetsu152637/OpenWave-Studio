//! `builtin.delay`: a stereo delay with tempo sync, feedback filters and a ping-pong mode.
//!
//! The time is either free (seconds) or a note value at the song tempo
//! ([`Device::set_transport`]; 120 BPM until the host says otherwise). The delay length in
//! frames glides toward its target with a one-pole filter, so changing the time or the tempo
//! bends the repeats like tape instead of clicking. Reads interpolate linearly, so a whole
//! number of frames reproduces the input exactly.
//!
//! Each channel has its own line. In the normal mode a channel feeds back on itself; in
//! ping-pong the mono sum of the input enters the left line, the left repeat feeds the right
//! line and the right repeat feeds the left, so repeats alternate left, right, left and each
//! one is quieter by the feedback amount. The low and high cut filters sit in the feedback
//! path only: the first repeat is clean and every further repeat is filtered once more. A cut
//! at the end of its range is bypassed exactly. The longest delay is six seconds; a longer
//! synced time is shortened to it.
//!
//! With the mix at 0 finite input comes out exactly (a sample that is not finite becomes silence).
//! Mix crossfades: the dry level is `1 - mix` and the repeats come in at `mix`.

use crate::device::{Device, DeviceInfo, Event, ParamDescriptor, Unit};
use crate::effects::util::{
    DelayLine, OnePole, Smooth, flush, one_pole_cutoff, sane_rate, sanitize,
};

/// The `Device::kind` of the delay.
pub const KIND: &str = "builtin.delay";

/// Parameter id: time mode, 0 free (seconds) or 1 synced (note value).
pub const PARAM_MODE: u32 = 0;
/// Parameter id: free delay time in seconds.
pub const PARAM_TIME: u32 = 1;
/// Parameter id: synced note value, an index into [`NOTES`].
pub const PARAM_NOTE: u32 = 2;
/// Parameter id: feedback in percent.
pub const PARAM_FEEDBACK: u32 = 3;
/// Parameter id: ping-pong, 0 off or 1 on.
pub const PARAM_PING_PONG: u32 = 4;
/// Parameter id: low cut in the feedback path in hertz (20 is off).
pub const PARAM_LOW_CUT: u32 = 5;
/// Parameter id: high cut in the feedback path in hertz (20000 is off).
pub const PARAM_HIGH_CUT: u32 = 6;
/// Parameter id: dry/wet mix in percent.
pub const PARAM_MIX: u32 = 7;

/// The synced note values, grouped by base note from 1/32 up to a bar and, within a group,
/// triplet (`T`), straight, dotted (trailing dot). Lengths are therefore not strictly ascending
/// across groups (a dotted 1/32 is longer than a 1/16 triplet).
pub const NOTES: &[&str] = &[
    "1/32T", "1/32", "1/32.", "1/16T", "1/16", "1/16.", "1/8T", "1/8", "1/8.", "1/4T", "1/4",
    "1/4.", "1/2T", "1/2", "1/2.", "1 bar",
];

/// Length of each entry of [`NOTES`] in quarter-note beats.
const NOTE_BEATS: [f64; 16] = [
    0.125 * 2.0 / 3.0,
    0.125,
    0.125 * 1.5,
    0.25 * 2.0 / 3.0,
    0.25,
    0.25 * 1.5,
    0.5 * 2.0 / 3.0,
    0.5,
    0.5 * 1.5,
    2.0 / 3.0,
    1.0,
    1.5,
    4.0 / 3.0,
    2.0,
    3.0,
    4.0,
];

const PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor::choice(PARAM_MODE, "Mode", &["Free", "Synced"], 0).group("Time"),
    ParamDescriptor::log(PARAM_TIME, "Time", 0.001, 2.0, 0.35, Unit::Seconds)
        .group("Time")
        .visible_when(PARAM_MODE, &[0])
        .smoothed(60.0),
    ParamDescriptor::choice(PARAM_NOTE, "Note", NOTES, 7)
        .group("Time")
        .visible_when(PARAM_MODE, &[1]),
    ParamDescriptor::linear(PARAM_FEEDBACK, "Feedback", 0.0, 95.0, 35.0, Unit::Percent)
        .group("Feedback")
        .smoothed(20.0),
    ParamDescriptor::choice(PARAM_PING_PONG, "Ping-pong", &["Off", "On"], 0).group("Feedback"),
    ParamDescriptor::log(PARAM_LOW_CUT, "Low cut", 20.0, 2_000.0, 20.0, Unit::Hertz)
        .group("Feedback"),
    ParamDescriptor::log(
        PARAM_HIGH_CUT,
        "High cut",
        1_000.0,
        20_000.0,
        20_000.0,
        Unit::Hertz,
    )
    .group("Feedback"),
    ParamDescriptor::linear(PARAM_MIX, "Mix", 0.0, 100.0, 30.0, Unit::Percent)
        .group("Output")
        .smoothed(20.0),
];

/// Static description and constructor of the delay.
pub const INFO: DeviceInfo =
    DeviceInfo::new(KIND, "Delay", false, PARAMS, || Box::new(Delay::new()));

/// Longest delay in seconds.
const MAX_SECONDS: f64 = 6.0;
/// Tempo assumed until the host calls [`Device::set_transport`].
const DEFAULT_TEMPO: f64 = 120.0;
/// Time constant of the delay-length glide in milliseconds.
const GLIDE_MS: f64 = 60.0;

/// The delay. Build it through [`INFO`] (or [`Delay::new`] and [`Device::prepare`]).
#[derive(Debug, Clone)]
pub struct Delay {
    sample_rate: f64,
    synced: bool,
    time_s: f64,
    note: usize,
    tempo: f64,
    ping_pong: bool,
    low_cut: f64,
    high_cut: f64,
    /// Delay length in frames.
    length: Smooth,
    feedback: Smooth,
    mix: Smooth,
    lines: [DelayLine; 2],
    low_state: [OnePole; 2],
    high_state: [OnePole; 2],
    low_coef: f32,
    high_coef: f32,
    low_on: bool,
    high_on: bool,
}

impl Delay {
    /// A delay with the default settings at 48 kHz. Its lines are empty (so there are no
    /// repeats) until [`Device::prepare`] has sized them.
    pub fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            synced: false,
            time_s: 0.35,
            note: 7,
            tempo: DEFAULT_TEMPO,
            ping_pong: false,
            low_cut: 20.0,
            high_cut: 20_000.0,
            length: Smooth::new(16_800.0),
            feedback: Smooth::new(0.35),
            mix: Smooth::new(0.3),
            lines: [DelayLine::default(), DelayLine::default()],
            low_state: [OnePole::default(); 2],
            high_state: [OnePole::default(); 2],
            low_coef: 0.0,
            high_coef: 0.0,
            low_on: false,
            high_on: false,
        }
    }

    /// The delay in frames for the current time settings.
    fn wanted_length(&self) -> f64 {
        let seconds = if self.synced {
            NOTE_BEATS[self.note] * 60.0 / self.tempo
        } else {
            self.time_s
        };
        let frames = seconds * self.sample_rate;
        // A time that is a whole number of frames up to rounding error is made exact, so the
        // repeat lands on the frame instead of leaking a hair into the next.
        let frames = if (frames - frames.round()).abs() < 1.0e-6 {
            frames.round()
        } else {
            frames
        };
        frames.clamp(1.0, MAX_SECONDS * self.sample_rate)
    }

    fn update_length(&mut self) {
        let wanted = self.wanted_length();
        self.length.set(wanted);
    }

    fn update_filters(&mut self) {
        self.low_on = self.low_cut > 20.0 + 1.0e-6;
        self.high_on = self.high_cut < 20_000.0 - 1.0e-6;
        self.low_coef = one_pole_cutoff(self.low_cut, self.sample_rate);
        self.high_coef =
            one_pole_cutoff(self.high_cut.min(self.sample_rate * 0.45), self.sample_rate);
    }

    /// The feedback-path filter for channel `c`.
    fn filter(&mut self, c: usize, x: f32) -> f32 {
        let mut y = x;
        if self.high_on {
            y = self.high_state[c].lowpass(y, self.high_coef);
        }
        if self.low_on {
            y -= self.low_state[c].lowpass(y, self.low_coef);
        }
        y
    }
}

impl Default for Delay {
    fn default() -> Self {
        Self::new()
    }
}

impl Device for Delay {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sane_rate(sample_rate);
        let max = (MAX_SECONDS * self.sample_rate).ceil() as usize + 2;
        self.lines = [DelayLine::new(max), DelayLine::new(max)];
        self.length.set_time(GLIDE_MS, self.sample_rate);
        self.feedback.set_time(20.0, self.sample_rate);
        self.mix.set_time(20.0, self.sample_rate);
        self.update_length();
        self.update_filters();
        self.reset();
    }

    fn set_param(&mut self, id: u32, value: f64) {
        let Some(descriptor) = PARAMS.iter().find(|p| p.id == id) else {
            return;
        };
        let value = descriptor.clamp(value);
        match id {
            PARAM_MODE => {
                self.synced = value >= 0.5;
                self.update_length();
            }
            PARAM_TIME => {
                self.time_s = value;
                self.update_length();
            }
            PARAM_NOTE => {
                self.note = value as usize;
                self.update_length();
            }
            PARAM_FEEDBACK => self.feedback.set(value / 100.0),
            PARAM_PING_PONG => self.ping_pong = value >= 0.5,
            PARAM_LOW_CUT => {
                self.low_cut = value;
                self.update_filters();
            }
            PARAM_HIGH_CUT => {
                self.high_cut = value;
                self.update_filters();
            }
            PARAM_MIX => self.mix.set(value / 100.0),
            _ => {}
        }
    }

    fn set_transport(&mut self, tempo_bpm: f64, _playing: bool) {
        if tempo_bpm.is_finite() && tempo_bpm > 0.0 {
            self.tempo = tempo_bpm.clamp(20.0, 999.0);
            self.update_length();
        }
    }

    fn reset(&mut self) {
        for line in &mut self.lines {
            line.clear();
        }
        for state in self.low_state.iter_mut().chain(&mut self.high_state) {
            state.reset();
        }
        self.length.snap();
        self.feedback.snap();
        self.mix.snap();
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], _events: &[Event]) {
        sanitize(audio);
        let [left, right] = audio;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let length = self.length.next();
            let feedback = self.feedback.next() as f32;
            let wet = self.mix.next() as f32;
            let dry = 1.0 - wet;
            let (inl, inr) = (*l, *r);
            let (wl, wr) = (self.lines[0].read(length), self.lines[1].read(length));
            let (fl, fr) = (self.filter(0, wl), self.filter(1, wr));
            if self.ping_pong {
                let mono = 0.5 * (inl + inr);
                self.lines[0].push(flush(mono + feedback * fr));
                self.lines[1].push(flush(feedback * fl));
            } else {
                self.lines[0].push(flush(inl + feedback * fl));
                self.lines[1].push(flush(inr + feedback * fr));
            }
            *l = inl * dry + wl * wet;
            *r = inr * dry + wr * wet;
        }
    }
}
