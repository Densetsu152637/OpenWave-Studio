//! Patterns: shared MIDI phrases and step-sequencer grids that the playlist places as instances.
//!
//! A [`Pattern`] holds what an FL-style channel rack edits: free MIDI [`Note`]s (piano roll)
//! and a step grid of [`StepChannel`]s, one per sound (a drum pad, a synth note), each with
//! one [`Step`] per grid position. A pattern is placed on a MIDI track as an instance: a clip
//! whose content is [`ClipContent::Pattern`] naming the pattern. Every instance plays the
//! pattern it names, so replacing the pattern ([`EditCommand::ReplacePattern`]) changes every
//! instance at once; [`EditCommand::MakeUnique`] gives one instance its own copy, after which
//! edits to either no longer reach the other. An instance loops its pattern over the clip's
//! length, from the clip's start.
//!
//! Patterns are ordinary clips to the compiler: the engine expands an instance into the notes
//! it plays (the step grid through the sequencer in `ow_dsp::instruments::drum::sequencer`,
//! which applies swing and decides each step's probability deterministically from the
//! pattern's [`seed`](Pattern::seed) and the step's position on the timeline) and schedules
//! them like a MIDI clip's.
//!
//! Format version 6 added the step grid (`steps`, `step_length`, `swing`, `seed`,
//! `channels`); a version 5 pattern migrates to an empty 16-step grid of sixteenth notes.
//!
//! [`ClipContent::Pattern`]: crate::ClipContent::Pattern
//! [`EditCommand::ReplacePattern`]: crate::EditCommand::ReplacePattern
//! [`EditCommand::MakeUnique`]: crate::EditCommand::MakeUnique

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

use crate::ids::{ClipId, PatternId};
use crate::model::{Clip, ClipContent, Note, Project};

/// Most steps a pattern's grid may have.
pub const MAX_STEPS: u8 = 64;
/// Most channels a pattern's grid may have.
pub const MAX_CHANNELS: usize = 64;
/// Shortest and longest step, in beats.
pub const MIN_STEP_LENGTH: f64 = 1.0 / 64.0;
/// See [`MIN_STEP_LENGTH`].
pub const MAX_STEP_LENGTH: f64 = 4.0;
/// Largest per-step pitch offset, in semitones either way.
pub const MAX_STEP_PITCH: i8 = 48;
/// Steps of a new grid.
pub const DEFAULT_STEPS: u8 = 16;
/// Step length of a new grid: a sixteenth note.
pub const DEFAULT_STEP_LENGTH: f64 = 0.25;
/// Velocity of a new step.
pub const DEFAULT_VELOCITY: u8 = 100;
/// Gate of a new channel: half a step.
pub const DEFAULT_GATE: f64 = 0.5;

fn default_steps() -> u8 {
    DEFAULT_STEPS
}

fn default_step_length() -> f64 {
    DEFAULT_STEP_LENGTH
}

fn default_velocity() -> u8 {
    DEFAULT_VELOCITY
}

fn default_probability() -> f64 {
    1.0
}

fn default_gate() -> f64 {
    DEFAULT_GATE
}

/// A pattern shared by its instances: editing it changes every instance.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pattern {
    /// Id.
    pub id: PatternId,
    /// Display name.
    pub name: String,
    /// Color as `0xRRGGBB`.
    pub color: u32,
    /// Length in beats (the instance loops it).
    pub length: f64,
    /// Notes, relative to the pattern start.
    #[serde(default)]
    pub notes: Vec<Note>,
    /// Steps in the grid, 1 to [`MAX_STEPS`] (format version 6). Every channel has exactly
    /// this many steps.
    #[serde(default = "default_steps")]
    pub steps: u8,
    /// Length of one step in beats, [`MIN_STEP_LENGTH`] to [`MAX_STEP_LENGTH`] (format version
    /// 6; 0.25 is a sixteenth note). Steps past the pattern's `length` do not play.
    #[serde(default = "default_step_length")]
    pub step_length: f64,
    /// Swing, 0 (straight) to 1: every second step is delayed by `swing` half steps (0.5 is
    /// a 62.5 % shuffle, 2/3 a triplet feel, 1 the hardest, 75 %). Format version 6.
    #[serde(default)]
    pub swing: f64,
    /// Seed of the probability decisions (format version 6): with the same seed a step at the
    /// same timeline position always makes the same decision.
    #[serde(default)]
    pub seed: u32,
    /// The step grid's channels, top to bottom (format version 6).
    #[serde(default)]
    pub channels: Vec<StepChannel>,
}

impl Pattern {
    /// An empty pattern of `length` beats with an empty grid of [`DEFAULT_STEPS`] sixteenths.
    pub fn new(id: PatternId, name: impl Into<String>, color: u32, length: f64) -> Self {
        Self {
            id,
            name: name.into(),
            color,
            length,
            notes: Vec::new(),
            steps: DEFAULT_STEPS,
            step_length: DEFAULT_STEP_LENGTH,
            swing: 0.0,
            seed: 0,
            channels: Vec::new(),
        }
    }

    /// The grid's length in beats (`steps * step_length`).
    pub fn grid_length(&self) -> f64 {
        f64::from(self.steps) * self.step_length
    }
}

/// One row of a pattern's step grid: a sound and the steps that trigger it.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepChannel {
    /// Display name.
    #[serde(default)]
    pub name: String,
    /// The MIDI key the channel plays (on a drum machine, the pad's key: pad 1 is 36).
    pub key: u8,
    /// Silent.
    #[serde(default)]
    pub muted: bool,
    /// Note length as a fraction of a step, above 0 and at most 1 (drum pads play their
    /// one-shots to the end whatever it is).
    #[serde(default = "default_gate")]
    pub gate: f64,
    /// One entry per grid step.
    #[serde(default)]
    pub steps: Vec<Step>,
}

impl StepChannel {
    /// A channel on `key` with `steps` empty steps.
    pub fn new(name: impl Into<String>, key: u8, steps: u8) -> Self {
        Self {
            name: name.into(),
            key,
            muted: false,
            gate: DEFAULT_GATE,
            steps: vec![Step::default(); usize::from(steps)],
        }
    }
}

/// One cell of the step grid.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// The step triggers its channel.
    #[serde(default)]
    pub on: bool,
    /// Note velocity, 1 to 127.
    #[serde(default = "default_velocity")]
    pub velocity: u8,
    /// Chance the step plays, 0 to 1 (1 always).
    #[serde(default = "default_probability")]
    pub probability: f64,
    /// Semitones from the channel's key, -[`MAX_STEP_PITCH`] to [`MAX_STEP_PITCH`]; the played
    /// key is kept within 0 to 127.
    #[serde(default)]
    pub pitch: i8,
}

impl Default for Step {
    /// Off, at [`DEFAULT_VELOCITY`], always plays, no pitch offset.
    fn default() -> Self {
        Self {
            on: false,
            velocity: DEFAULT_VELOCITY,
            probability: 1.0,
            pitch: 0,
        }
    }
}

impl Step {
    /// An enabled step at `velocity`.
    pub fn hit(velocity: u8) -> Self {
        Self {
            on: true,
            velocity,
            ..Self::default()
        }
    }
}

/// The pattern `clip` is an instance of; `None` for other clips (or a dangling reference,
/// which validation rules out).
pub fn pattern_of<'a>(project: &'a Project, clip: &Clip) -> Option<&'a Pattern> {
    match clip.content {
        ClipContent::Pattern { pattern } => project.patterns.get(&pattern),
        _ => None,
    }
}

/// The instance clips of `pattern`, in id order.
pub fn instances(project: &Project, pattern: PatternId) -> impl Iterator<Item = &Clip> + '_ {
    project.clips.values().filter(
        move |clip| matches!(clip.content, ClipContent::Pattern { pattern: p } if p == pattern),
    )
}

/// How many instances `pattern` has.
pub fn instance_count(project: &Project, pattern: PatternId) -> usize {
    instances(project, pattern).count()
}

/// The ids of `pattern`'s instance clips, in id order.
pub fn instance_ids(project: &Project, pattern: PatternId) -> Vec<ClipId> {
    instances(project, pattern).map(|clip| clip.id).collect()
}
