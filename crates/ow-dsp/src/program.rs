//! Sample programs: decoded sample buffers and the zones that map notes onto them.
//!
//! A control thread builds a [`Program`] from [`SampleData`] buffers (already decoded: this
//! crate reads no files) and [`Zone`]s, wraps it in an [`Arc`], and hands a [`LoadedProgram`]
//! (the shared program plus one device's own playback state) to a device through
//! [`Device::swap_program`](crate::Device::swap_program). Everything here allocates and is for
//! the control thread, except the read-only accessors the audio thread uses while playing.
//!
//! The types live here, outside any one instrument, because the [`Device`](crate::Device) trait
//! carries them: the sampler plays them today and a drum machine can reuse them.

use std::fmt;
use std::sync::Arc;

/// One decoded sample: one (mono) or two (left, right) channels of `f32` frames at the rate the
/// sample was recorded at. The sampler converts that rate to the device's while it plays.
#[derive(Clone)]
pub struct SampleData {
    channels: Vec<Vec<f32>>,
    sample_rate: f32,
    frames: usize,
    loop_points: Option<(u64, u64)>,
}

impl SampleData {
    /// A sample from one or two equally long channels recorded at `sample_rate` hertz. Values
    /// that are not finite are replaced by 0, so a damaged decode cannot poison the mix.
    pub fn new(mut channels: Vec<Vec<f32>>, sample_rate: f32) -> Result<Self, ProgramError> {
        if channels.is_empty() || channels.len() > 2 {
            return Err(ProgramError::Channels(channels.len()));
        }
        if !(sample_rate.is_finite() && sample_rate > 0.0) {
            return Err(ProgramError::SampleRate);
        }
        let frames = channels[0].len();
        if channels.iter().any(|c| c.len() != frames) {
            return Err(ProgramError::ChannelLengths);
        }
        for value in channels.iter_mut().flatten() {
            if !value.is_finite() {
                *value = 0.0;
            }
        }
        Ok(Self {
            channels,
            sample_rate,
            frames,
            loop_points: None,
        })
    }

    /// A mono sample.
    pub fn mono(data: Vec<f32>, sample_rate: f32) -> Result<Self, ProgramError> {
        Self::new(vec![data], sample_rate)
    }

    /// The same sample with the loop stored in its file (for example a WAV `smpl` chunk), first
    /// and last frame inclusive. A zone that names no loop mode or loop points uses it (SFZ
    /// semantics: such a sample loops continuously by default).
    pub fn with_loop(self, start: u64, end: u64) -> Self {
        Self {
            loop_points: Some((start, end)),
            ..self
        }
    }

    /// Frames per channel.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// 1 (mono) or 2 (stereo).
    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    /// Channel `index` (0 left or mono, 1 right).
    pub fn channel(&self, index: usize) -> &[f32] {
        &self.channels[index.min(self.channels.len() - 1)]
    }

    /// The rate the sample was recorded at, in hertz.
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// The loop stored with the sample, first and last frame inclusive.
    pub fn loop_points(&self) -> Option<(u64, u64)> {
        self.loop_points
    }
}

impl fmt::Debug for SampleData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SampleData")
            .field("channels", &self.channels.len())
            .field("frames", &self.frames)
            .field("sample_rate", &self.sample_rate)
            .field("loop_points", &self.loop_points)
            .finish()
    }
}

/// How a zone's sample plays (SFZ `loop_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopMode {
    /// Plays once from the start to the end; a note-off starts the release (`no_loop`).
    NoLoop,
    /// Plays once to the end whatever happens to the key: a note-off and the sustain pedal are
    /// ignored (`one_shot`). Drums. A choke group or a steal still stops it.
    OneShot,
    /// Repeats the loop region for as long as the voice sounds, release included
    /// (`loop_continuous`).
    Continuous,
    /// Repeats the loop region while the note is held (key or sustain pedal), then plays on past
    /// the loop to the end of the sample during the release (`loop_sustain`).
    Sustain,
}

/// How a voice stops when another zone's `group` chokes it (SFZ `off_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffMode {
    /// A fixed release of [`CHOKE_RELEASE`] seconds (`fast`).
    Fast,
    /// The zone's own release (`normal`).
    Normal,
}

/// Release time, in seconds to fall 60 dB, of a voice choked in [`OffMode::Fast`].
pub const CHOKE_RELEASE: f64 = 0.006;

/// Per-zone amplitude envelope overrides (SFZ `ampeg_*`). `None` uses the device's envelope
/// parameter.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ZoneEnvelope {
    /// Attack time in seconds.
    pub attack: Option<f64>,
    /// Decay time in seconds (to fall 60 dB toward the sustain level).
    pub decay: Option<f64>,
    /// Sustain level, 0 to 1.
    pub sustain: Option<f64>,
    /// Release time in seconds (to fall 60 dB).
    pub release: Option<f64>,
}

/// One mapping from a key and velocity range to a sample, with how to play it. Field meanings
/// follow the SFZ opcodes of the same names; see [`sfz`](crate::instruments::sampler::sfz) for the opcode list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Zone {
    /// Index of the sample in the program's sample list.
    pub sample: usize,
    /// Lowest key, inclusive (`lokey`).
    pub lokey: u8,
    /// Highest key, inclusive (`hikey`).
    pub hikey: u8,
    /// Lowest velocity, inclusive (`lovel`).
    pub lovel: u8,
    /// Highest velocity, inclusive (`hivel`).
    pub hivel: u8,
    /// The key at which the sample plays at its recorded pitch (`pitch_keycenter`).
    pub keycenter: u8,
    /// Cents of pitch per key away from `keycenter` (`pitch_keytrack`; 100 follows the keyboard,
    /// 0 plays every key at one pitch).
    pub keytrack: f64,
    /// Transposition in semitones (`transpose`).
    pub transpose: i32,
    /// Fine tuning in cents (`tune`).
    pub tune: f64,
    /// Level in decibels (`volume`).
    pub volume: f64,
    /// Stereo position, -100 (left) to 100 (right) (`pan`). A mono sample is panned with an
    /// equal-power law scaled so the centre plays at full level on both channels (+3 dB at the
    /// sides, like the synth's unison spread); a stereo sample is balanced (the far channel
    /// fades, the near one stays at full level).
    pub pan: f64,
    /// Velocity sensitivity in percent, 0 to 100 (`amp_veltrack`): at 100 the gain is
    /// `(velocity / 127)²`, at 0 every velocity plays at full level.
    pub amp_veltrack: f64,
    /// First frame played (`offset`).
    pub offset: u64,
    /// Last frame played, inclusive (`end`); `None` for the end of the sample.
    pub end: Option<u64>,
    /// The zone plays no audio (SFZ `end=0` or `end=-1`), but its notes still choke the voices
    /// that are `off_by` its `group`.
    pub silent: bool,
    /// How the sample plays; `None` loops continuously when the sample carries its own loop
    /// ([`SampleData::with_loop`]) and plays once otherwise.
    pub loop_mode: Option<LoopMode>,
    /// First frame of the loop (`loop_start`); `None` for the sample's own loop start, else 0.
    pub loop_start: Option<u64>,
    /// Last frame of the loop, inclusive (`loop_end`); `None` for the sample's own loop end,
    /// else the last frame played.
    pub loop_end: Option<u64>,
    /// Length of the round-robin cycle the zone belongs to (`seq_length`, at least 1).
    pub seq_length: u32,
    /// Position of the zone in its round-robin cycle, 1-based (`seq_position`).
    pub seq_position: u32,
    /// Amplitude envelope overrides.
    pub envelope: ZoneEnvelope,
    /// Choke group the zone's notes belong to, 0 for none (`group`).
    pub group: u32,
    /// The zone's voices stop when a note of this group starts, 0 for never (`off_by`).
    pub off_by: u32,
    /// How a choked voice stops (`off_mode`).
    pub off_mode: OffMode,
}

impl Default for Zone {
    /// Every key and velocity, sample 0 at its recorded pitch on middle C (60), full level,
    /// centred, played once.
    fn default() -> Self {
        Self {
            sample: 0,
            lokey: 0,
            hikey: 127,
            lovel: 1,
            hivel: 127,
            keycenter: 60,
            keytrack: 100.0,
            transpose: 0,
            tune: 0.0,
            volume: 0.0,
            pan: 0.0,
            amp_veltrack: 100.0,
            offset: 0,
            end: None,
            silent: false,
            loop_mode: None,
            loop_start: None,
            loop_end: None,
            seq_length: 1,
            seq_position: 1,
            envelope: ZoneEnvelope::default(),
            group: 0,
            off_by: 0,
            off_mode: OffMode::Fast,
        }
    }
}

impl Zone {
    /// True when a note on `key` at `velocity` falls inside the zone's ranges (round robin
    /// aside).
    pub fn contains(&self, key: u8, velocity: u8) -> bool {
        (self.lokey..=self.hikey).contains(&key) && (self.lovel..=self.hivel).contains(&velocity)
    }

    /// The zone with every number made usable: non-finite values back to their defaults,
    /// ranges clamped.
    fn sanitized(mut self) -> Self {
        let finite_or = |value: f64, default: f64| if value.is_finite() { value } else { default };
        self.lokey = self.lokey.min(127);
        self.hikey = self.hikey.min(127);
        self.lovel = self.lovel.min(127);
        self.hivel = self.hivel.min(127);
        self.keycenter = self.keycenter.min(127);
        self.keytrack = finite_or(self.keytrack, 100.0).clamp(-1200.0, 1200.0);
        self.transpose = self.transpose.clamp(-127, 127);
        self.tune = finite_or(self.tune, 0.0).clamp(-9600.0, 9600.0);
        self.volume = finite_or(self.volume, 0.0).clamp(-144.0, 24.0);
        self.pan = finite_or(self.pan, 0.0).clamp(-100.0, 100.0);
        self.amp_veltrack = finite_or(self.amp_veltrack, 100.0).clamp(0.0, 100.0);
        self.seq_length = self.seq_length.max(1);
        let time = |t: Option<f64>| t.filter(|t| t.is_finite()).map(|t| t.clamp(0.0, 100.0));
        self.envelope = ZoneEnvelope {
            attack: time(self.envelope.attack),
            decay: time(self.envelope.decay),
            sustain: time(self.envelope.sustain).map(|s| s.min(1.0)),
            release: time(self.envelope.release),
        };
        self
    }
}

/// What the voices need of a zone, worked out once when the program is built.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Resolved {
    /// The effective playback mode.
    pub mode: LoopMode,
    /// First frame played.
    pub start: f64,
    /// One past the last frame played; at or before `start` for a zone that plays nothing.
    pub end: usize,
    /// The loop region, first frame and one past the last; `None` when the zone does not loop
    /// (or its loop points do not make a region).
    pub looped: Option<(usize, usize)>,
    /// Gains of the left and right output.
    pub gains: [f32; 2],
    /// Pitch offset in cents at the key centre (transpose and tune).
    pub cents: f64,
}

impl Resolved {
    /// True when the zone has no frame to play (silent, or an offset past its end).
    pub(crate) fn is_empty(&self) -> bool {
        self.start >= self.end as f64
    }

    fn new(zone: &Zone, sample: &SampleData) -> Self {
        let frames = sample.frames();
        let end = zone
            .end
            .map_or(frames, |e| {
                usize::try_from(e).map_or(frames, |e| e.saturating_add(1))
            })
            .min(frames);
        let end = if zone.silent { 0 } else { end };
        let start = usize::try_from(zone.offset).unwrap_or(usize::MAX).min(end);
        let own_loop = sample.loop_points();
        let mode = zone.loop_mode.unwrap_or(if own_loop.is_some() {
            LoopMode::Continuous
        } else {
            LoopMode::NoLoop
        });
        let looped = matches!(mode, LoopMode::Continuous | LoopMode::Sustain)
            .then(|| {
                let ls = zone.loop_start.or(own_loop.map(|l| l.0)).unwrap_or(0);
                let le = zone
                    .loop_end
                    .or(own_loop.map(|l| l.1))
                    .map_or(end, |e| {
                        usize::try_from(e).map_or(end, |e| e.saturating_add(1))
                    })
                    .min(end);
                let ls = usize::try_from(ls).unwrap_or(usize::MAX);
                (ls < le).then_some((ls, le))
            })
            .flatten();
        let p = zone.pan / 100.0;
        let gains = if sample.channel_count() == 1 {
            let angle = (p + 1.0) * std::f64::consts::FRAC_PI_4;
            let root_two = std::f64::consts::SQRT_2;
            [angle.cos() * root_two, angle.sin() * root_two]
        } else {
            [(1.0 - p).min(1.0), (1.0 + p).min(1.0)]
        };
        let level = 10.0_f64.powf(zone.volume / 20.0);
        Self {
            mode,
            start: start as f64,
            end,
            looped,
            gains: [(gains[0] * level) as f32, (gains[1] * level) as f32],
            cents: f64::from(zone.transpose) * 100.0 + zone.tune,
        }
    }
}

/// An immutable set of samples and the zones that play them. Build it on a control thread,
/// share it through an [`Arc`] (several devices may play one program), and install it in a
/// device as a [`LoadedProgram`].
#[derive(Debug)]
pub struct Program {
    samples: Vec<Arc<SampleData>>,
    zones: Vec<Zone>,
    resolved: Vec<Resolved>,
}

impl Program {
    /// A program of `zones` over `samples` (a zone's `sample` indexes this list). Zone numbers
    /// are sanitised: ranges clamped, non-finite values back to their defaults, loop and end
    /// points limited to the sample. A zone naming a missing sample is an error.
    pub fn new(samples: Vec<Arc<SampleData>>, zones: Vec<Zone>) -> Result<Self, ProgramError> {
        let zones: Vec<Zone> = zones.into_iter().map(Zone::sanitized).collect();
        let mut resolved = Vec::with_capacity(zones.len());
        for (index, zone) in zones.iter().enumerate() {
            let sample = samples
                .get(zone.sample)
                .ok_or(ProgramError::MissingSample {
                    zone: index,
                    sample: zone.sample,
                })?;
            resolved.push(Resolved::new(zone, sample));
        }
        Ok(Self {
            samples,
            zones,
            resolved,
        })
    }

    /// A program with no zones: installed, it plays nothing.
    pub fn empty() -> Self {
        Self {
            samples: Vec::new(),
            zones: Vec::new(),
            resolved: Vec::new(),
        }
    }

    /// The samples, in index order.
    pub fn samples(&self) -> &[Arc<SampleData>] {
        &self.samples
    }

    /// The zones (sanitised), in the order they were given.
    pub fn zones(&self) -> &[Zone] {
        &self.zones
    }

    /// Indexes of the zones a note on `key` at `velocity` falls into, round robin aside.
    pub fn zones_at(&self, key: u8, velocity: u8) -> impl Iterator<Item = usize> + '_ {
        self.zones
            .iter()
            .enumerate()
            .filter(move |(_, z)| z.contains(key, velocity))
            .map(|(i, _)| i)
    }

    pub(crate) fn resolved(&self, zone: usize) -> &Resolved {
        &self.resolved[zone]
    }
}

/// A [`Program`] prepared for one device: the shared program plus that device's own playback
/// state (round-robin counters). Build it on a control thread (it allocates) and pass it, boxed,
/// to [`Device::swap_program`](crate::Device::swap_program); the box is what travels to the
/// audio thread and back, so moving it costs one pointer.
#[derive(Debug, Clone)]
pub struct LoadedProgram {
    program: Arc<Program>,
    /// Note-ons each zone has matched since the last reset, for round robin.
    sequence: Box<[u32]>,
}

impl LoadedProgram {
    /// `program` ready to install, its round robin at the start.
    pub fn new(program: Arc<Program>) -> Self {
        let sequence = vec![0; program.zones.len()].into_boxed_slice();
        Self { program, sequence }
    }

    /// The program, boxed for [`Device::swap_program`](crate::Device::swap_program).
    pub fn boxed(program: Arc<Program>) -> Box<Self> {
        Box::new(Self::new(program))
    }

    /// The shared program.
    pub fn program(&self) -> &Arc<Program> {
        &self.program
    }

    /// Restarts every round-robin cycle (allocation-free).
    pub(crate) fn reset_sequence(&mut self) {
        self.sequence.fill(0);
    }

    /// Counts a note-on that matched `zone` and says whether the zone's turn has come.
    pub(crate) fn take_turn(&mut self, zone: usize) -> bool {
        let z = &self.program.zones[zone];
        let count = self.sequence[zone];
        self.sequence[zone] = count.wrapping_add(1);
        count % z.seq_length == z.seq_position.wrapping_sub(1)
    }
}

/// Why a [`SampleData`] or [`Program`] could not be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramError {
    /// A sample needs one or two channels; it had this many.
    Channels(usize),
    /// The sample rate is not a positive number.
    SampleRate,
    /// The channels of a sample differ in length.
    ChannelLengths,
    /// Zone `zone` names sample `sample`, which the program does not have.
    MissingSample {
        /// Index of the zone.
        zone: usize,
        /// The sample index it names.
        sample: usize,
    },
}

impl fmt::Display for ProgramError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Channels(n) => write!(f, "a sample needs one or two channels, not {n}"),
            Self::SampleRate => f.write_str("the sample rate is not a positive number"),
            Self::ChannelLengths => f.write_str("the sample's channels differ in length"),
            Self::MissingSample { zone, sample } => {
                write!(f, "zone {zone} names sample {sample}, which does not exist")
            }
        }
    }
}

impl std::error::Error for ProgramError {}
