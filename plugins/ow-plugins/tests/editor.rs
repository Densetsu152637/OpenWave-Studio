//! Every exported plugin's editor has one control per descriptor.

mod common;

use ow_plugins::editor::{Drawn, Paths, draw, system_font};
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
