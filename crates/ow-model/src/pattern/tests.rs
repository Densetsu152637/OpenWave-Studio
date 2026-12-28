use super::*;
use crate::format::{from_json, to_json};
use crate::ids::TrackId;
use crate::model::{Strip, Track, TrackKind};
use crate::{EditCommand, Editor, migrate};

fn track(ed: &mut Editor) -> TrackId {
    let id: TrackId = ed.alloc_id().unwrap();
    ed.apply(EditCommand::InsertTrack {
        index: ed.project().tracks.len(),
        bundle: Box::new(crate::Owned {
            item: Track {
                id,
                name: "Drums".into(),
                color: 0x33_66_99,
                kind: TrackKind::Midi,
                strip: Strip::default(),
                instrument: None,
                input: None,
                monitor: Default::default(),
            },
            clips: vec![],
            devices: vec![],
            lanes: vec![],
        }),
    })
    .unwrap();
    id
}

fn beat_pattern(id: PatternId) -> Pattern {
    let mut pattern = Pattern::new(id, "Beat", 0xCC_44_22, 4.0);
    let mut kick = StepChannel::new("Kick", 36, 16);
    for at in [0, 4, 8, 12] {
        kick.steps[at] = Step::hit(110);
    }
    pattern.channels.push(kick);
    pattern
}

fn instance(ed: &mut Editor, track: TrackId, pattern: PatternId, start: f64) -> ClipId {
    let id: ClipId = ed.alloc_id().unwrap();
    ed.apply(EditCommand::AddClip {
        clip: Box::new(Clip {
            id,
            track,
            name: "Beat".into(),
            start,
            length: 4.0,
            muted: false,
            content: ClipContent::Pattern { pattern },
            take: None,
        }),
    })
    .unwrap();
    id
}

/// Two instances of one pattern, and the pattern.
fn setup() -> (Editor, PatternId, ClipId, ClipId) {
    let mut ed = Editor::new(Project::new("Patterns"));
    let t = track(&mut ed);
    let p: PatternId = ed.alloc_id().unwrap();
    ed.apply(EditCommand::AddPattern {
        pattern: beat_pattern(p),
    })
    .unwrap();
    let a = instance(&mut ed, t, p, 0.0);
    let b = instance(&mut ed, t, p, 8.0);
    (ed, p, a, b)
}

fn played(project: &Project, clip: ClipId) -> &Pattern {
    pattern_of(project, &project.clips[&clip]).expect("an instance")
}

#[test]
fn pattern_edit_changes_every_instance() {
    let (mut ed, p, a, b) = setup();
    assert_eq!(instance_ids(ed.project(), p), vec![a, b]);
    let mut edited = ed.project().patterns[&p].clone();
    edited.channels[0].steps[2] = Step::hit(64);
    edited.swing = 0.5;
    edited.color = 0x11_22_33;
    ed.apply(EditCommand::ReplacePattern {
        pattern: edited.clone(),
    })
    .unwrap();
    assert_eq!(played(ed.project(), a), &edited);
    assert_eq!(played(ed.project(), b), &edited);
    // Undo brings every instance back.
    ed.undo().unwrap();
    assert_eq!(played(ed.project(), a), &beat_pattern(p));
    assert_eq!(played(ed.project(), b), &beat_pattern(p));
}

#[test]
fn pattern_make_unique_detaches_one_instance() {
    let (mut ed, p, a, b) = setup();
    let copy: PatternId = ed.alloc_id().unwrap();
    ed.apply(EditCommand::MakeUnique {
        clip: b,
        pattern: copy,
    })
    .unwrap();
    assert_eq!(instance_ids(ed.project(), p), vec![a]);
    assert_eq!(instance_ids(ed.project(), copy), vec![b]);
    let mut detached = beat_pattern(p);
    detached.id = copy;
    assert_eq!(played(ed.project(), b), &detached);
    // Editing the original no longer reaches the detached instance, and the other way round.
    let mut edited = ed.project().patterns[&p].clone();
    edited.channels[0].steps[1] = Step::hit(90);
    edited.length = 8.0;
    ed.apply(EditCommand::ReplacePattern {
        pattern: edited.clone(),
    })
    .unwrap();
    assert_eq!(played(ed.project(), a), &edited);
    assert_eq!(played(ed.project(), b), &detached);
    let mut own = detached.clone();
    own.channels[0].muted = true;
    ed.apply(EditCommand::ReplacePattern {
        pattern: own.clone(),
    })
    .unwrap();
    assert_eq!(played(ed.project(), a), &edited);
    assert_eq!(played(ed.project(), b), &own);
    // Undoing all three steps re-attaches the instance and drops the copy.
    for _ in 0..3 {
        ed.undo().unwrap();
    }
    assert_eq!(instance_ids(ed.project(), p), vec![a, b]);
    assert!(!ed.project().patterns.contains_key(&copy));
    // An instance that is not a pattern clip cannot be made unique.
    let refused = ed.apply(EditCommand::MakeUnique {
        clip: ClipId(9_999),
        pattern: copy,
    });
    assert!(refused.is_err());
}

#[test]
fn pattern_length_and_color_reach_every_instance_and_removal_waits_for_them() {
    let (mut ed, p, a, b) = setup();
    let mut edited = ed.project().patterns[&p].clone();
    edited.length = 2.0;
    edited.color = 0x00_FF_00;
    ed.apply(EditCommand::ReplacePattern { pattern: edited })
        .unwrap();
    for clip in [a, b] {
        assert_eq!(played(ed.project(), clip).length, 2.0);
        assert_eq!(played(ed.project(), clip).color, 0x00_FF_00);
    }
    assert!(ed.apply(EditCommand::RemovePattern { id: p }).is_err());
    ed.apply(EditCommand::RemoveClip { id: a }).unwrap();
    ed.apply(EditCommand::RemoveClip { id: b }).unwrap();
    ed.apply(EditCommand::RemovePattern { id: p }).unwrap();
    assert_eq!(instance_count(ed.project(), p), 0);
}

#[test]
fn pattern_grid_is_validated() {
    let (mut ed, p, ..) = setup();
    let base = ed.project().patterns[&p].clone();
    let edits: [fn(&mut Pattern); 10] = [
        |p| p.steps = 0,
        |p| p.steps = 65,
        |p| p.step_length = 0.0,
        |p| p.step_length = f64::NAN,
        |p| p.swing = 1.5,
        |p| p.channels[0].steps.pop().map(drop).unwrap_or(()),
        |p| p.channels[0].steps[0].velocity = 0,
        |p| p.channels[0].steps[0].probability = -0.1,
        |p| p.channels[0].steps[0].pitch = 49,
        |p| p.channels[0].gate = 0.0,
    ];
    for edit in edits {
        let mut bad = base.clone();
        edit(&mut bad);
        assert!(
            ed.apply(EditCommand::ReplacePattern {
                pattern: bad.clone()
            })
            .is_err(),
            "{bad:?}"
        );
    }
    let mut channels = base.clone();
    channels.channels = vec![StepChannel::new("x", 40, 16); MAX_CHANNELS + 1];
    assert!(
        ed.apply(EditCommand::ReplacePattern { pattern: channels })
            .is_err()
    );
    let mut ok = base;
    ok.steps = 64;
    ok.step_length = 1.0 / 64.0;
    ok.channels[0].steps.resize(64, Step::default());
    ok.channels[0].steps[63] = Step {
        on: true,
        velocity: 127,
        probability: 0.0,
        pitch: -48,
    };
    ok.swing = 1.0;
    ed.apply(EditCommand::ReplacePattern { pattern: ok })
        .unwrap();

    // An instance of a pattern that does not exist.
    let id: ClipId = ed.alloc_id().unwrap();
    let track = ed.project().tracks[0].id;
    let refused = ed.apply(EditCommand::AddClip {
        clip: Box::new(Clip {
            id,
            track,
            name: "Lost".into(),
            start: 16.0,
            length: 4.0,
            muted: false,
            content: ClipContent::Pattern {
                pattern: PatternId(9_999),
            },
            take: None,
        }),
    });
    assert!(refused.is_err());

    // The same refusals when a file is loaded.
    let saved: serde_json::Value = serde_json::from_slice(&to_json(ed.project()).unwrap()).unwrap();
    let load = |edit: fn(&mut serde_json::Value)| {
        let mut doc = saved.clone();
        edit(&mut doc);
        from_json(&serde_json::to_vec(&doc).unwrap())
    };
    assert!(load(|_| ()).is_ok());
    type Edit = fn(&mut serde_json::Value);
    let bad: [(&str, Edit); 4] = [
        ("velocity", |doc| {
            doc["patterns"][0]["channels"][0]["steps"][0]["velocity"] = 0.into();
        }),
        ("pitch", |doc| {
            doc["patterns"][0]["channels"][0]["steps"][0]["pitch"] = 49.into();
        }),
        ("pattern.steps", |doc| {
            doc["patterns"][0]["steps"] = 65.into();
        }),
        ("unknown pattern", |doc| {
            doc["patterns"] = serde_json::json!([]);
        }),
    ];
    for (named, edit) in bad {
        let error = load(edit).unwrap_err().to_string();
        assert!(error.contains(named), "{named}: {error}");
    }
}

#[test]
fn pattern_v5_files_migrate_to_an_empty_grid() {
    let mut doc = serde_json::json!({
        "format_version": 5,
        "patterns": [{"id": 3, "name": "Old", "color": 0, "length": 4.0, "notes": []}],
    });
    migrate::migrate_chain(&mut doc, 5, 6, migrate::FIRST_VERSION, migrate::CHAIN).unwrap();
    let pattern = &doc["patterns"][0];
    assert_eq!(doc["format_version"], 6);
    assert_eq!(pattern["steps"], 16);
    assert_eq!(pattern["step_length"], 0.25);
    assert_eq!(pattern["swing"], 0.0);
    assert_eq!(pattern["seed"], 0);
    assert_eq!(pattern["channels"], serde_json::json!([]));
    let parsed: Pattern = serde_json::from_value(pattern.clone()).unwrap();
    assert_eq!(parsed, Pattern::new(PatternId(3), "Old", 0, 4.0));
    // The serde defaults agree with the step.
    let bare: Pattern = serde_json::from_value(
        serde_json::json!({"id": 3, "name": "Old", "color": 0, "length": 4.0}),
    )
    .unwrap();
    assert_eq!(bare, parsed);
    let step: Step = serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(step, Step::default());
}
