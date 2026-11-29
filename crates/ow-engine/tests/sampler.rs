//! The built-in sampler through the compiler and the engine: a MIDI clip plays the zone and
//! pitch its program maps, the program survives recompiles without reading its samples again,
//! and a missing sample is reported, not fatal. Run with `cargo test -p ow-engine --test sampler`.

#[path = "support/sampler.rs"]
mod support;

use ow_engine::{
    CompileContext, MAX_BLOCK, Message, OfflineRenderer, TransportCommand, compile_project,
};
use ow_model::{EditCommand, Editor, Project};
use support::{BEAT, RATE, setup, write_sine};

/// The left channel of `frames` frames rendered from the start.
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

fn frequency(signal: &[f32]) -> f64 {
    let mut crossings = Vec::new();
    for n in 1..signal.len() {
        let (a, b) = (f64::from(signal[n - 1]), f64::from(signal[n]));
        if a < 0.0 && b >= 0.0 {
            crossings.push(n as f64 - 1.0 + a / (a - b));
        }
    }
    assert!(crossings.len() > 10, "too few crossings");
    let (first, last) = (crossings[0], crossings[crossings.len() - 1]);
    (crossings.len() - 1) as f64 * f64::from(RATE) / (last - first)
}

fn close(got: f64, want: f64) -> bool {
    (got / want - 1.0).abs() < 2.0e-3
}

#[test]
fn a_midi_clip_plays_the_zone_and_pitch_the_sampler_program_maps() {
    let dir = tempfile::tempdir().unwrap();
    // Beat 0: key 81 on the low zone (an octave above its 440 Hz root); beat 2: key 90 on the
    // high zone at its root.
    let s = setup(dir.path(), &[(0.0, 81), (2.0, 90)]);
    let ctx = CompileContext::new(dir.path());
    let out = render(&s.project, &ctx, 3 * BEAT);
    let octave_up = frequency(&out[2_000..BEAT - 2_000]);
    assert!(close(octave_up, 880.0), "{octave_up}");
    let high = frequency(&out[2 * BEAT + 2_000..3 * BEAT - 2_000]);
    assert!(close(high, 330.0), "{high}");
    let report = ctx.programs.report(s.device).unwrap();
    assert_eq!(report.zones, 2);
    assert!(report.warnings.is_empty() && report.failed.is_empty());
}

#[test]
fn a_recompile_reuses_the_program_without_reading_the_samples_again() {
    let dir = tempfile::tempdir().unwrap();
    let s = setup(dir.path(), &[(0.0, 69)]);
    let ctx = CompileContext::new(dir.path());
    let first = render(&s.project, &ctx, BEAT / 2);
    // The files go away: the next compiles still play the cached program.
    std::fs::remove_dir_all(dir.path().join("audio")).unwrap();
    let edited = {
        let mut editor = Editor::new(s.project.clone());
        editor
            .apply(EditCommand::SetName {
                name: "renamed".into(),
            })
            .unwrap();
        editor.project().clone()
    };
    let compiled = compile_project(&edited, &ctx, RATE, MAX_BLOCK).unwrap();
    assert!(compiled.missing_media.is_empty());
    assert_eq!(render(&edited, &ctx, BEAT / 2), first);
    // An offline context shares the programs too.
    assert_eq!(render(&edited, &ctx.for_offline(), BEAT / 2), first);
}

#[test]
fn a_plan_swapped_mid_playback_plays_the_next_note_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let s = setup(dir.path(), &[(0.0, 69), (1.0, 69)]);
    let ctx = CompileContext::new(dir.path());
    let reference = render(&s.project, &ctx, 2 * BEAT);
    let compiled = compile_project(&s.project, &ctx, RATE, MAX_BLOCK).unwrap();
    let mut renderer = OfflineRenderer::new(compiled.plan, 2);
    assert!(renderer.link().swap_timeline(compiled.timeline).is_ok());
    assert!(renderer.send(Message::Transport(TransportCommand::Play)));
    let mut out: Vec<f32> = renderer
        .render(BEAT / 2, 512)
        .chunks(2)
        .map(|f| f[0])
        .collect();
    // An edit mid-playback: a new plan with a new sampler device carrying the same program.
    let again = compile_project(&s.project, &ctx, RATE, MAX_BLOCK).unwrap();
    assert!(renderer.link().swap_plan(again.plan).is_ok());
    out.extend(
        renderer
            .render(2 * BEAT - BEAT / 2, 512)
            .chunks(2)
            .map(|f| f[0]),
    );
    renderer.link().collect_retired();
    // The note sounding at the swap stops with the old device (every built-in instrument
    // starts fresh in a new plan); the note at beat 1 plays exactly as without the swap.
    let onset = BEAT;
    // (From 200 frames in: the reference still carries the first note's 1 ms release there.)
    assert_eq!(
        &out[onset + 200..onset + 4_000],
        &reference[onset + 200..onset + 4_000]
    );
    assert!(
        out[onset..onset + 200].iter().any(|v| v.abs() > 0.1),
        "no gap after the swap"
    );
}

#[test]
fn a_missing_sample_is_reported_and_the_other_zones_still_play() {
    let dir = tempfile::tempdir().unwrap();
    let s = setup(dir.path(), &[(0.0, 69), (1.0, 90)]);
    std::fs::remove_file(dir.path().join("audio/bbb2.wav")).unwrap();
    let ctx = CompileContext::new(dir.path());
    let compiled = compile_project(&s.project, &ctx, RATE, MAX_BLOCK).unwrap();
    assert_eq!(compiled.missing_media, [s.media[1]]);
    let out = render(&s.project, &ctx, 2 * BEAT);
    assert!(close(frequency(&out[2_000..BEAT - 2_000]), 440.0));
    assert!(
        out[BEAT + 2_000..].iter().all(|v| v.abs() < 1.0e-3),
        "the missing zone is silent"
    );
    let report = ctx.programs.report(s.device).unwrap();
    assert_eq!(
        (report.zones, report.failed.as_slice()),
        (1, &[s.media[1]][..])
    );
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);

    // The file comes back: the next compile rebuilds the program and the zone plays again.
    write_sine(&dir.path().join("audio/bbb2.wav"), 330.0);
    let compiled = compile_project(&s.project, &ctx, RATE, MAX_BLOCK).unwrap();
    assert!(compiled.missing_media.is_empty());
    assert_eq!(ctx.programs.report(s.device).unwrap().zones, 2);
}

#[test]
fn an_undecodable_sample_is_not_built_again_on_every_compile() {
    let dir = tempfile::tempdir().unwrap();
    let s = setup(dir.path(), &[(0.0, 69)]);
    std::fs::write(dir.path().join("audio/bbb2.wav"), b"not audio at all").unwrap();
    let ctx = CompileContext::new(dir.path());
    for _ in 0..2 {
        let compiled = compile_project(&s.project, &ctx, RATE, MAX_BLOCK).unwrap();
        assert_eq!(compiled.missing_media, [s.media[1]]);
    }
    assert_eq!(
        ctx.programs.builds(),
        1,
        "the unchanged bad file is not decoded again"
    );
    // Replaced by a good file: built again, and the zone plays.
    write_sine(&dir.path().join("audio/bbb2.wav"), 330.0);
    let compiled = compile_project(&s.project, &ctx, RATE, MAX_BLOCK).unwrap();
    assert!(compiled.missing_media.is_empty());
    assert_eq!(ctx.programs.builds(), 2);
}

#[test]
fn a_prepared_program_makes_the_compile_a_cache_hit() {
    let dir = tempfile::tempdir().unwrap();
    let s = setup(dir.path(), &[(0.0, 69)]);
    let ctx = CompileContext::new(dir.path());
    // Prepared on a clone (as the app does before taking its lock): the clone shares the cache.
    let early = ctx.clone();
    let device = &s.project.devices[&s.device];
    let failed = early
        .programs
        .prepare(device, &s.project, dir.path(), &early.sources, RATE);
    assert!(failed.is_empty());
    assert_eq!(ctx.programs.builds(), 1);
    compile_project(&s.project, &ctx, RATE, MAX_BLOCK).unwrap();
    assert_eq!(ctx.programs.builds(), 1, "the compile found it");
    // Another rate builds again.
    compile_project(&s.project, &ctx, 44_100, MAX_BLOCK).unwrap();
    assert_eq!(ctx.programs.builds(), 2);
}

#[test]
fn a_sampler_without_a_program_chunk_is_silent() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = setup(dir.path(), &[(0.0, 69)]);
    s.project.devices.get_mut(&s.device).unwrap().state.clear();
    let ctx = CompileContext::new(dir.path());
    assert!(render(&s.project, &ctx, BEAT / 2).iter().all(|v| *v == 0.0));
    assert!(ctx.programs.report(s.device).is_none());
}
