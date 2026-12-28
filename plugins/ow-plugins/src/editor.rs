//! The plugin editor: one control per device descriptor, generated from the descriptors, plus
//! the file-load controls of the sampler and the drum machine.
//!
//! The text uses a font of the operating system (egui's bundled fonts have licenses this project
//! does not accept). Without one there is no editor and the host shows its generic controls.

use std::sync::Arc;

use nice_plug::context::gui::GuiContext;
use nice_plug::editor::dpi::LogicalSize;
use nice_plug::prelude::*;
use nice_plug_egui::{
    EguiEditor, EguiEditorState, EguiNiceSettings, Frame, NiceEguiApp, RepaintNotifier,
    create_egui_editor,
};
use ow_dsp::instruments::drum::PADS;
use ow_dsp::{ParamKind, Scale};

use crate::params::{Control, OwParams};
use crate::samples::{PadSpec, SampleSlot, SampleSpec};

/// Where a system font is looked for.
const FONTS: &[&str] = &[
    "C:\\Windows\\Fonts\\segoeui.ttf",
    "C:\\Windows\\Fonts\\arial.ttf",
    "/System/Library/Fonts/SFNS.ttf",
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "/System/Library/Fonts/Geneva.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
];

/// The system font the editor draws with.
pub fn system_font() -> Option<egui::FontDefinitions> {
    let bytes = FONTS.iter().find_map(|path| std::fs::read(path).ok())?;
    let mut fonts = egui::FontDefinitions::empty();
    fonts.font_data.insert(
        "system".to_owned(),
        Arc::new(egui::FontData::from_owned(bytes)),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.insert(family, vec!["system".to_owned()]);
    }
    Some(fonts)
}

/// What a control asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Edit {
    /// A gesture on device parameter `index` starts.
    Begin { index: usize },
    /// Device parameter `index` (position in the descriptors) goes to `value`.
    Param { index: usize, value: f64 },
    /// The gesture on device parameter `index` is over.
    End { index: usize },
    /// The sidechain switch.
    Sidechain(bool),
}

/// Text typed into the file fields.
#[derive(Default)]
pub struct Paths {
    sample: String,
    pads: [String; PADS],
}

impl Paths {
    /// Fields showing what is loaded.
    pub fn of(samples: Option<&SampleSlot>) -> Self {
        let mut paths = Self::default();
        if let Some(spec) = samples.map(SampleSlot::spec) {
            paths.sample = spec.sfz.or(spec.sample).unwrap_or_default();
            for pad in spec.pads {
                if let Some(field) = paths.pads.get_mut(usize::from(pad.pad)) {
                    *field = pad.path;
                }
            }
        }
        paths
    }
}

/// What [`draw`] put on screen.
#[derive(Debug, Default)]
pub struct Drawn {
    /// Device parameter ids that got a control.
    pub params: Vec<u32>,
    /// File-load controls: 1 for a sampler, one per pad for a drum machine.
    pub loaders: usize,
    /// Changes the user made.
    pub edits: Vec<Edit>,
}

fn load(slot: &SampleSlot, spec: SampleSpec) -> Option<String> {
    slot.set(spec).err().map(|e| e.to_string())
}

/// The sample list with a sampler's `path` (an `.sfz` file or one audio file; empty unloads).
fn sampler_spec(path: &str) -> SampleSpec {
    let path = path.trim().trim_matches('"');
    let mut spec = SampleSpec::default();
    if path.to_ascii_lowercase().ends_with(".sfz") {
        spec.sfz = Some(path.to_owned());
    } else if !path.is_empty() {
        spec.sample = Some(path.to_owned());
    }
    spec
}

/// The sample list with `path` on `pad` (empty clears it), the other pads as they are.
fn pad_spec(mut spec: SampleSpec, pad: u8, path: &str) -> SampleSpec {
    let path = path.trim().trim_matches('"');
    spec.pads.retain(|p| p.pad != pad);
    if !path.is_empty() {
        spec.pads.push(PadSpec {
            pad,
            path: path.to_owned(),
        });
        spec.pads.sort_by_key(|p| p.pad);
    }
    spec
}

fn loaders(
    ui: &mut egui::Ui,
    slot: &SampleSlot,
    paths: &mut Paths,
    error: &mut Option<String>,
    drawn: &mut Drawn,
) {
    ui.heading("Samples");
    if slot.is_drum() {
        for (pad, path) in paths.pads.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label(format!("Pad {}", pad + 1));
                ui.add(egui::TextEdit::singleline(path).hint_text("Full path of an audio file"));
                if ui.button("Load").clicked() {
                    *error = load(slot, pad_spec(slot.spec(), pad as u8, path));
                }
                if ui.button("Clear").clicked() {
                    path.clear();
                    *error = load(slot, pad_spec(slot.spec(), pad as u8, ""));
                }
            });
            drawn.loaders += 1;
        }
    } else {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut paths.sample)
                    .hint_text("Full path of an SFZ or audio file"),
            );
            if ui.button("Load").clicked() {
                *error = load(slot, sampler_spec(&paths.sample));
            }
            if ui.button("Clear").clicked() {
                paths.sample.clear();
                *error = load(slot, SampleSpec::default());
            }
        });
        drawn.loaders += 1;
    }
    if let Some(error) = error {
        ui.colored_label(egui::Color32::LIGHT_RED, error.as_str());
    }
    for problem in slot.problems().iter().take(8) {
        ui.label(problem);
    }
}

/// Draws the controls of `params` and returns what was drawn and changed.
pub fn draw(
    ui: &mut egui::Ui,
    params: &OwParams,
    paths: &mut Paths,
    error: &mut Option<String>,
) -> Drawn {
    let mut drawn = Drawn::default();
    if let Some(slot) = &params.samples {
        loaders(ui, slot, paths, error, &mut drawn);
    }
    let mut group = "";
    for (index, (descriptor, control)) in
        params.info.params.iter().zip(&params.controls).enumerate()
    {
        if descriptor.group != group {
            group = descriptor.group;
            ui.heading(group);
        }
        let mut value = control.value(descriptor);
        let before = value;
        // Whether the pointer still holds the control: one drag is one gesture for the host.
        let mut held = false;
        let added = ui.horizontal(|ui| {
            ui.label(descriptor.name);
            match (descriptor.kind, control) {
                (ParamKind::Choice(options), _) => {
                    let mut selected = value as usize;
                    egui::ComboBox::from_id_salt(descriptor.id)
                        .selected_text(options.get(selected).copied().unwrap_or_default())
                        .show_ui(ui, |ui| {
                            for (i, name) in options.iter().enumerate() {
                                ui.selectable_value(&mut selected, i, *name);
                            }
                        });
                    value = selected as f64;
                    true
                }
                (ParamKind::Continuous, Control::Float(param)) => {
                    let slider = ui.add(
                        egui::Slider::new(&mut value, descriptor.min..=descriptor.max)
                            .logarithmic(descriptor.scale == Scale::Log)
                            .suffix(param.unit()),
                    );
                    held = slider.is_pointer_button_down_on() || slider.dragged();
                    true
                }
                (ParamKind::Continuous, Control::Choice(_)) => false,
            }
        });
        if added.inner {
            drawn.params.push(descriptor.id);
        }
        let gesture = ui.scope_id().with(("gesture", descriptor.id));
        let mut open = ui.data(|data| data.get_temp::<bool>(gesture).unwrap_or(false));
        if value != before {
            if !open {
                drawn.edits.push(Edit::Begin { index });
                open = true;
            }
            drawn.edits.push(Edit::Param { index, value });
        }
        // A click or a typed value is not held: its gesture ends at once.
        if open && !held {
            drawn.edits.push(Edit::End { index });
            open = false;
        }
        ui.data_mut(|data| data.insert_temp(gesture, open));
    }
    if let Some(param) = &params.sidechain {
        let mut on = param.value();
        if ui.checkbox(&mut on, "External sidechain").changed() {
            drawn.edits.push(Edit::Sidechain(on));
        }
    }
    drawn
}

/// Sends `edit` to the host, which sets the parameter.
fn send(params: &OwParams, setter: &ParamSetter, edit: Edit) {
    match edit {
        Edit::Begin { index } => match &params.controls[index] {
            Control::Float(p) => setter.begin_set_parameter(p),
            Control::Choice(p) => setter.begin_set_parameter(p),
        },
        Edit::Param { index, value } => match &params.controls[index] {
            Control::Float(p) => setter.set_parameter(p, value as f32),
            Control::Choice(p) => setter.set_parameter(p, value as i32),
        },
        Edit::End { index } => match &params.controls[index] {
            Control::Float(p) => setter.end_set_parameter(p),
            Control::Choice(p) => setter.end_set_parameter(p),
        },
        Edit::Sidechain(on) => {
            if let Some(p) = &params.sidechain {
                setter.begin_set_parameter(p);
                setter.set_parameter(p, on);
                setter.end_set_parameter(p);
            }
        }
    }
}

/// The egui application of one editor window.
pub struct OwEditor {
    params: Arc<OwParams>,
    fonts: egui::FontDefinitions,
    context: Option<GuiContext>,
    paths: Paths,
    error: Option<String>,
}

impl NiceEguiApp for OwEditor {
    fn build(
        &mut self,
        egui_ctx: egui::Context,
        nice_gui_ctx: GuiContext,
        _frame: &mut Frame,
    ) -> Result<(), nice_plug_egui::baseview::HandlerError> {
        egui_ctx.set_fonts(self.fonts.clone());
        self.context = Some(nice_gui_ctx);
        self.paths = Paths::of(self.params.samples.as_deref());
        Ok(())
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut Frame) {
        let params = self.params.clone();
        let drawn = egui::ScrollArea::vertical()
            .show(ui, |ui| draw(ui, &params, &mut self.paths, &mut self.error))
            .inner;
        if let Some(context) = &self.context {
            let setter = context.param_setter();
            for edit in drawn.edits {
                send(&params, &setter, edit);
            }
        }
    }
}

/// The editor of a plugin, if the system has a font to draw it with.
pub fn create(title: &str, params: Arc<OwParams>) -> Option<EguiEditor<OwEditor>> {
    let fonts = system_font()?;
    create_egui_editor(
        EguiEditorState::from_size(LogicalSize::new(460.0, 600.0), 1.0),
        RepaintNotifier::new(),
        EguiNiceSettings {
            title: title.to_owned(),
            ..EguiNiceSettings::default()
        },
        OwEditor {
            params,
            fonts,
            context: None,
            paths: Paths::default(),
            error: None,
        },
    )
}
