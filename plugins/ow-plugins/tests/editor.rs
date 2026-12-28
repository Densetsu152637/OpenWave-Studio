//! Every exported plugin's editor has one control per descriptor.

mod common;

use ow_plugins::editor::{Drawn, Edit, Paths, draw, system_font};
use ow_plugins::{EXPORTS, OwPlugin};

fn editor<const K: usize>() {
    let plugin = OwPlugin::<K>::default();
    let params = plugin.parameters();
    let context = egui::Context::default();
    context.set_fonts(system_font().expect("this machine has one of the listed system fonts"));
    let mut paths = Paths::of(params.samples.as_deref());
    let mut error = None;
    let mut drawn = Drawn::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(460.0, 4000.0),
        )),
        ..Default::default()
    };
    let mut output = context.run_ui(input, |ui| {
        drawn = draw(ui, params, &mut paths, &mut error);
    });
    output.textures_delta.clear();
    let descriptors: Vec<u32> = params.info.params.iter().map(|p| p.id).collect();
    assert_eq!(drawn.params, descriptors, "{}", EXPORTS[K].name);
    let loaders = match params.info.kind {
        "builtin.sampler" => 1,
        "builtin.drum" => 16,
        _ => 0,
    };
    assert_eq!(drawn.loaders, loaders, "{}", EXPORTS[K].name);
    assert!(drawn.edits.is_empty(), "drawing alone changes nothing");
}

#[test]
fn every_editor_has_one_control_per_descriptor() {
    for_each_plugin!(editor);
}

// A drag is one gesture for the host, however many frames change the value.
#[test]
fn a_slider_drag_is_one_gesture() {
    let plugin = OwPlugin::<0>::default();
    let params = plugin.parameters();
    let context = egui::Context::default();
    context.set_fonts(system_font().expect("this machine has one of the listed system fonts"));
    let mut paths = Paths::of(params.samples.as_deref());
    let mut error = None;
    let mut frame = |events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(460.0, 4000.0),
            )),
            events,
            ..Default::default()
        };
        let mut drawn = Drawn::default();
        let mut output = context.run_ui(input, |ui| {
            drawn = draw(ui, params, &mut paths, &mut error);
        });
        output.textures_delta.clear();
        drawn.edits
    };
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };

    // Find a slider: the first point of a grid at which pressing changes a value.
    frame(vec![]);
    let start = (20..400)
        .step_by(4)
        .flat_map(|y| (90..220).step_by(10).map(move |x| (x, y)))
        .map(|(x, y)| egui::pos2(x as f32, y as f32))
        .find(|&pos| {
            let mut edits = frame(vec![egui::Event::PointerMoved(pos), button(pos, true)]);
            edits.extend(frame(vec![]));
            let found = edits.iter().any(|edit| matches!(edit, Edit::Param { .. }));
            if !found {
                frame(vec![button(pos, false)]);
            }
            found
        })
        .expect("a slider under the grid");
    frame(vec![button(start, false)]);
    frame(vec![]);

    let from = start + egui::vec2(20.0, 0.0);
    let mut edits = frame(vec![egui::Event::PointerMoved(from), button(from, true)]);
    for step in 1..=3 {
        let to = from + egui::vec2(12.0 * step as f32, 0.0);
        edits.extend(frame(vec![egui::Event::PointerMoved(to)]));
    }
    let end = from + egui::vec2(36.0, 0.0);
    edits.extend(frame(vec![button(end, false)]));
    edits.extend(frame(vec![]));

    let count = |wanted: fn(&Edit) -> bool| edits.iter().filter(|edit| wanted(edit)).count();
    assert_eq!(count(|e| matches!(e, Edit::Begin { .. })), 1, "{edits:?}");
    assert_eq!(count(|e| matches!(e, Edit::End { .. })), 1, "{edits:?}");
    assert!(count(|e| matches!(e, Edit::Param { .. })) >= 3, "{edits:?}");
    assert!(
        matches!(edits.first(), Some(Edit::Begin { .. })),
        "{edits:?}"
    );
    assert!(matches!(edits.last(), Some(Edit::End { .. })), "{edits:?}");
}
