//! Pattern instances as ordinary MIDI clips.
//!
//! A pattern instance ([`ClipContent::Pattern`]) plays the pattern it names, looped from the
//! clip's start over the clip's length. The compiler turns every instance into the MIDI clip
//! it sounds like ([`expand`]) before scheduling, so the clip player, the controller chase and
//! everything else downstream treat patterns exactly like MIDI clips. The instance keeps its
//! id, track, position, length and mute; its notes are, per loop of the pattern:
//!
//! * the pattern's free notes, each cut at the end of its loop (a note starting at or past the
//!   pattern's length never plays), and
//! * the step grid's hits from [`ow_dsp::instruments::drum::sequencer::hits`]: swing,
//!   per-step velocity, pitch and probability, decided from the pattern's seed and the step's
//!   position on the timeline, so the same project always renders the same notes and two
//!   instances at different places vary. On a `builtin.drum` track a channel's key is a pad,
//!   so pitch offsets are ignored there (a pitched step never triggers another pad; the pad's
//!   Tune parameter pitches its sample).
//!
//! The scheduler then cuts notes at the clip's end as it does for MIDI clips. Expansion runs
//! on the control thread at compile; it is bounded ([`MAX_NOTES`]) so a hostile project (a
//! tiny pattern under a very long clip) cannot exhaust memory.

use ow_dsp::instruments::drum;
use ow_dsp::instruments::drum::sequencer::{self, Channel, Grid, Hit, StepSpec};
use ow_model::{Clip, ClipContent, Note, Pattern, Project, TrackId};

/// Most notes one instance expands to; later loops are dropped.
pub const MAX_NOTES: usize = 1 << 18;

/// Most grid cells one instance scans (every cell of every loop, set or not).
const MAX_CELLS: usize = 1 << 24;

/// The MIDI clip pattern instance `clip` sounds like; `None` for a clip that is not a pattern
/// instance (or names a missing pattern).
pub fn expand(project: &Project, clip: &Clip) -> Option<Clip> {
    let ClipContent::Pattern { pattern } = clip.content else {
        return None;
    };
    let pattern = project.patterns.get(&pattern)?;
    let pitched = !plays_drum_machine(project, clip.track);
    Some(Clip {
        content: ClipContent::Midi {
            notes: notes(pattern, clip.start, clip.length, pitched),
            controllers: Vec::new(),
        },
        ..clip.clone()
    })
}

/// Whether `track`'s instrument is a drum machine, whose keys are its pads.
fn plays_drum_machine(project: &Project, track: TrackId) -> bool {
    project
        .tracks
        .iter()
        .find(|t| t.id == track)
        .and_then(|t| t.instrument)
        .and_then(|device| project.devices.get(&device))
        .is_some_and(|device| device.kind == drum::KIND)
}

/// The clips of `track` as the scheduler plays them: MIDI and audio clips as they are,
/// pattern instances expanded into MIDI clips.
pub fn playable(project: &Project, track: TrackId) -> Vec<std::borrow::Cow<'_, Clip>> {
    project
        .clips
        .values()
        .filter(|clip| clip.track == track)
        .filter_map(|clip| match clip.content {
            ClipContent::Pattern { .. } => expand(project, clip).map(std::borrow::Cow::Owned),
            _ => Some(std::borrow::Cow::Borrowed(clip)),
        })
        .collect()
}

/// The notes, relative to `start`, of `pattern` looped from timeline beat `start` for `length`
/// beats: its free notes and its step grid's hits. The steps' pitch offsets apply when
/// `pitched`; on a drum machine, where another key is another pad, they are ignored.
pub fn notes(pattern: &Pattern, start: f64, length: f64, pitched: bool) -> Vec<Note> {
    if !(pattern.length.is_finite() && pattern.length > 0.0 && length.is_finite() && length > 0.0) {
        return Vec::new();
    }
    // Notes per loop, to bound how many loops are expanded.
    let steps_on = pattern
        .channels
        .iter()
        .filter(|c| !c.muted)
        .flat_map(|c| c.steps.iter().take(usize::from(pattern.steps)))
        .filter(|s| s.on)
        .count();
    let per_loop = pattern.notes.len() + steps_on;
    if per_loop == 0 {
        return Vec::new();
    }
    let cells = (pattern.channels.len() * usize::from(pattern.steps)).max(1);
    let max_loops = (MAX_NOTES / per_loop).min(MAX_CELLS / cells).max(1) as f64;
    let span = length.min(max_loops * pattern.length);
    let loops = (span / pattern.length).ceil().max(1.0) as usize;
    let mut out = Vec::with_capacity(per_loop.saturating_mul(loops).min(MAX_NOTES));
    for lap in 0..loops {
        let offset = lap as f64 * pattern.length;
        if offset >= span {
            break;
        }
        for note in &pattern.notes {
            if note.start >= pattern.length || offset + note.start >= span {
                continue;
            }
            out.push(Note {
                start: offset + note.start,
                length: note.length.min(pattern.length - note.start),
                ..*note
            });
        }
    }
    let grid = Grid {
        steps: usize::from(pattern.steps),
        step_length: pattern.step_length,
        length: pattern.length,
        swing: pattern.swing,
        seed: pattern.seed,
    };
    let specs: Vec<Vec<StepSpec>> = pattern
        .channels
        .iter()
        .map(|channel| {
            channel
                .steps
                .iter()
                .map(|step| StepSpec {
                    on: step.on,
                    velocity: step.velocity,
                    probability: step.probability,
                    pitch: if pitched { step.pitch } else { 0 },
                })
                .collect()
        })
        .collect();
    let channels: Vec<Channel<'_>> = pattern
        .channels
        .iter()
        .zip(&specs)
        .map(|(channel, steps)| Channel {
            key: channel.key,
            gate: channel.gate,
            muted: channel.muted,
            steps,
        })
        .collect();
    let mut hits: Vec<Hit> = Vec::new();
    sequencer::hits(&grid, &channels, start, span, &mut hits);
    out.extend(hits.into_iter().map(|hit| Note {
        start: hit.beat - start,
        length: hit.length,
        key: hit.key,
        velocity: hit.velocity,
    }));
    out.truncate(MAX_NOTES);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_model::{PatternId, Step, StepChannel};

    fn pattern() -> Pattern {
        let mut pattern = Pattern::new(PatternId(1), "Beat", 0, 2.0);
        pattern.notes.push(Note {
            start: 1.5,
            length: 1.0,
            key: 60,
            velocity: 80,
        });
        pattern.steps = 8;
        let mut kick = StepChannel::new("Kick", 36, 8);
        kick.steps[0] = Step::hit(100);
        kick.steps[3] = Step::hit(90);
        pattern.channels.push(kick);
        pattern
    }

    #[test]
    fn a_tiny_pattern_with_a_full_grid_scans_a_bounded_number_of_cells() {
        let mut pattern = Pattern::new(PatternId(1), "Tiny", 0, 0.000_01);
        pattern.steps = 64;
        for key in 0..64 {
            pattern.channels.push(StepChannel::new("x", key, 64));
        }
        pattern.channels[0].steps[0] = Step::hit(100);
        // One hit a loop: one note for each loop that was laid out, 4096 cells each.
        let laid = notes(&pattern, 0.0, 4.0, true).len();
        assert!(laid > 0 && laid <= MAX_CELLS / 4096, "{laid} loops");
    }

    #[test]
    fn pattern_instances_loop_their_notes_and_steps() {
        let notes = notes(&pattern(), 4.0, 5.0, true);
        let mut starts: Vec<(f64, u8)> = notes.iter().map(|n| (n.start, n.key)).collect();
        starts.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Three loops start within 5 beats (0, 2, 4); the third holds only its two kicks.
        assert_eq!(
            starts,
            vec![
                (0.0, 36),
                (0.75, 36),
                (1.5, 60),
                (2.0, 36),
                (2.75, 36),
                (3.5, 60),
                (4.0, 36),
                (4.75, 36),
            ]
        );
        // A free note is cut at its loop's end.
        assert!(
            notes
                .iter()
                .filter(|n| n.key == 60)
                .all(|n| n.length == 0.5)
        );
    }

    #[test]
    fn pattern_expansion_is_bounded() {
        let mut tiny = pattern();
        tiny.length = 1.0e-6;
        tiny.notes[0].start = 0.0;
        let expanded = notes(&tiny, 0.0, 1.0e9, true);
        assert!(expanded.len() <= MAX_NOTES);
        let mut empty = pattern();
        empty.notes.clear();
        empty.channels.clear();
        assert!(notes(&empty, 0.0, 1.0e9, true).is_empty());
    }
}
