//! Patterns through the compiler: a drum machine plays the step grid of every pattern
//! instance, an edit to the pattern reaches every instance, a unique instance keeps its own
//! copy, and swing and probability render the same way on every compile. Run with
//! `cargo test -p ow-engine --test patterns`.

#[path = "support/sampler.rs"]
mod support;

use ow_engine::clips::pattern::playable;
use ow_engine::{
    CompileContext, MAX_BLOCK, Message, OfflineRenderer, TransportCommand, compile_project,
};
use ow_model::{
    ClipContent, ClipId, EditCommand, Editor, Pattern, PatternId, Project, Step, StepChannel,
};
use support::{BEAT, RATE, drum_setup};

fn render(project: &Project, ctx: &CompileContext, frames: usize) -> Vec<f32> {
    let compiled = compile_project(project, ctx, RATE, MAX_BLOCK).unwrap();
    let mut renderer = OfflineRenderer::new(compiled.plan, 2);
    assert!(renderer.link().swap_timeline(compiled.timeline).is_ok());
    assert!(renderer.send(Message::Transport(TransportCommand::Play)));
    renderer
        .render(frames, 512)
        .chunks(2)
        .map(|f| f[0])
        .collect()
}

/// The first frame from `from` on that is not silent.
fn onset(signal: &[f32], from: usize) -> Option<usize> {
    signal[from..]
        .iter()
        .position(|s| s.abs() > 1.0e-4)
        .map(|at| at + from)
}

fn peak(signal: &[f32]) -> f32 {
    signal.iter().fold(0.0, |m, s| m.max(s.abs()))
}

/// Kick (pad 1) on step `kick`, the third pad on step `snare` of a 16-step bar.
fn beat(kick: usize, snare: usize) -> Pattern {
    let mut pattern = Pattern::new(PatternId(0), "Beat", 0xFF_80_00, 4.0);
    let mut k = StepChannel::new("Kick", 36, 16);
    k.steps[kick] = Step::hit(127);
    let mut s = StepChannel::new("Snare", 38, 16);
    s.steps[snare] = Step::hit(127);
    pattern.channels = vec![k, s];
    pattern
}

#[test]
fn pattern_instances_play_the_grid_and_follow_every_edit() {
    let dir = tempfile::tempdir().unwrap();
    let s = drum_setup(dir.path(), beat(0, 8));
    let ctx = CompileContext::new(dir.path());
    let out = render(&s.project, &ctx, 12 * BEAT);
    // Both instances start with the kick on their first sample, nothing plays in between.
    assert!(onset(&out, 0).unwrap() < 8);
    assert!(peak(&out[4 * BEAT + 100..8 * BEAT]) == 0.0);
    let second = onset(&out, 4 * BEAT).unwrap();
    assert!((8 * BEAT..8 * BEAT + 8).contains(&second), "{second}");
    // The two instances sound the same.
    assert_eq!(out[..4 * BEAT], out[8 * BEAT..12 * BEAT]);

    // Moving the kick to step 2 moves it in both instances.
    let mut editor = Editor::new(s.project.clone());
    let mut edited = editor.project().patterns[&s.pattern].clone();
    edited.channels[0].steps[0] = Step::default();
    edited.channels[0].steps[2] = Step::hit(127);
    editor
        .apply(EditCommand::ReplacePattern { pattern: edited })
        .unwrap();
    let out = render(editor.project(), &ctx, 12 * BEAT);
    for start in [0, 8 * BEAT] {
        let at = onset(&out, start).unwrap();
        assert!(
            (start + BEAT / 2..start + BEAT / 2 + 8).contains(&at),
            "{at}"
        );
    }

    // Made unique, the second instance keeps the moved kick while the original changes again.
    let copy: PatternId = editor.alloc_id().unwrap();
    editor
        .apply(EditCommand::MakeUnique {
            clip: s.clips[1],
            pattern: copy,
        })
        .unwrap();
    let mut again = editor.project().patterns[&s.pattern].clone();
    again.channels[0].steps[2] = Step::default();
    again.channels[0].steps[1] = Step::hit(127);
    editor
        .apply(EditCommand::ReplacePattern { pattern: again })
        .unwrap();
    let out = render(editor.project(), &ctx, 12 * BEAT);
    let first = onset(&out, 0).unwrap();
    assert!((BEAT / 4..BEAT / 4 + 8).contains(&first), "{first}");
    let second = onset(&out, 4 * BEAT).unwrap();
    assert!(
        (8 * BEAT + BEAT / 2..8 * BEAT + BEAT / 2 + 8).contains(&second),
        "{second}"
    );
}

#[test]
fn pattern_swing_and_probability_render_identically_on_every_compile() {
    let dir = tempfile::tempdir().unwrap();
    // Kick on step 1 (an off-beat): full swing delays it by half a step.
    let mut pattern = beat(1, 9);
    pattern.swing = 1.0;
    pattern.seed = 99;
    for step in pattern.channels[1].steps.iter_mut() {
        *step = Step {
            on: true,
            velocity: 100,
            probability: 0.5,
            pitch: 0,
        };
    }
    let s = drum_setup(dir.path(), pattern);
    let ctx = CompileContext::new(dir.path());
    let a = render(&s.project, &ctx, 12 * BEAT);
    let b = render(&s.project, &ctx, 12 * BEAT);
    assert_eq!(a, b, "the same seed renders the same hits");
    // The kick alone: silence the snare channel and look for the swung onset.
    let mut editor = Editor::new(s.project.clone());
    let mut kick_only = editor.project().patterns[&s.pattern].clone();
    kick_only.channels[1].muted = true;
    editor
        .apply(EditCommand::ReplacePattern { pattern: kick_only })
        .unwrap();
    let out = render(editor.project(), &ctx, 4 * BEAT);
    let at = onset(&out, 0).unwrap();
    let swung = BEAT / 4 + BEAT / 8;
    assert!((swung..swung + 8).contains(&at), "{at}");
    // Another seed decides the snare's steps differently.
    let mut editor = Editor::new(s.project.clone());
    let mut reseeded = editor.project().patterns[&s.pattern].clone();
    reseeded.seed = 100;
    editor
        .apply(EditCommand::ReplacePattern { pattern: reseeded })
        .unwrap();
    assert_ne!(render(editor.project(), &ctx, 12 * BEAT), a);
}

/// The keys the first instance of `project`'s track plays.
fn keys(project: &Project, clip: ClipId) -> Vec<u8> {
    let track = project.clips[&clip].track;
    let clips = playable(project, track);
    let first = clips.iter().find(|c| c.id == clip).unwrap();
    let ClipContent::Midi { notes, .. } = &first.content else {
        panic!("a pattern instance expands to MIDI")
    };
    notes.iter().map(|n| n.key).collect()
}

#[test]
fn pattern_step_pitch_moves_the_key_but_never_the_drum_pad() {
    let dir = tempfile::tempdir().unwrap();
    let mut pattern = beat(0, 8);
    pattern.channels[0].steps[0].pitch = 2;
    let s = drum_setup(dir.path(), pattern);
    // On the drum machine key 38 is another pad: the pitched kick stays the kick.
    assert_eq!(keys(&s.project, s.clips[0]), vec![36, 38]);
    let mut melodic = s.project.clone();
    for device in melodic.devices.values_mut() {
        device.kind = "builtin.synth".into();
    }
    assert_eq!(keys(&melodic, s.clips[0]), vec![38, 38]);
}

#[test]
fn pattern_length_stops_the_steps_past_it() {
    let dir = tempfile::tempdir().unwrap();
    let s = drum_setup(dir.path(), beat(0, 8));
    assert_eq!(keys(&s.project, s.clips[0]), vec![36, 38]);
    let mut editor = Editor::new(s.project.clone());
    let mut short = editor.project().patterns[&s.pattern].clone();
    // Two beats: step 8 starts at beat 2, past the pattern's end; the kick loops.
    short.length = 2.0;
    editor
        .apply(EditCommand::ReplacePattern { pattern: short })
        .unwrap();
    assert_eq!(keys(editor.project(), s.clips[0]), vec![36, 36]);
}
