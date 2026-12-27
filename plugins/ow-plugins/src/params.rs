//! Host parameters built from a device's descriptors.

use std::collections::BTreeMap;
use std::sync::Arc;

use nice_plug::prelude::*;
use ow_dsp::{DeviceInfo, ParamDescriptor, ParamKind, Scale, Unit};

use crate::samples::SampleSlot;

/// Host parameter id of the compressor's key-source switch, the one parameter that is not a
/// device descriptor.
pub const SIDECHAIN_ID: &str = "sidechain";

/// Name of the persisted field that holds the loaded samples.
pub const SAMPLES_FIELD: &str = "samples";

/// The host parameter id of device parameter `id`.
pub fn host_id(id: u32) -> String {
    format!("p{id}")
}

/// One host parameter.
pub enum Control {
    /// A continuous descriptor.
    Float(FloatParam),
    /// A choice descriptor; the value is the option's index.
    Choice(IntParam),
}

impl Control {
    /// The value to give the device. An untouched parameter gives the descriptor's exact default,
    /// not its `f32` rounding.
    pub fn value(&self, descriptor: &ParamDescriptor) -> f64 {
        match self {
            Self::Float(param) => {
                let value = param.value();
                if value == descriptor.default as f32 {
                    descriptor.default
                } else {
                    descriptor.clamp(f64::from(value))
                }
            }
            Self::Choice(param) => descriptor.clamp(f64::from(param.value())),
        }
    }

    /// The pointer the wrappers use.
    pub fn ptr(&self) -> ParamPtr {
        match self {
            Self::Float(param) => param.as_ptr(),
            Self::Choice(param) => param.as_ptr(),
        }
    }
}

/// The parameters and persisted state of one plugin instance.
pub struct OwParams {
    /// The device.
    pub info: &'static DeviceInfo,
    /// One per descriptor, in `info.params` order. Never changed after construction: the
    /// wrappers hold pointers into it.
    pub controls: Vec<Control>,
    /// "External sidechain", for a device with a sidechain input. Off: the device keys from its
    /// own input, as the app does when no sidechain source is chosen.
    pub sidechain: Option<BoolParam>,
    /// The loaded samples, for a device that plays them.
    pub samples: Option<Arc<SampleSlot>>,
}

impl OwParams {
    /// Parameters at their defaults, no samples.
    pub fn new(info: &'static DeviceInfo) -> Self {
        Self {
            info,
            controls: info.params.iter().map(control).collect(),
            sidechain: info
                .sidechain
                .then(|| BoolParam::new("External sidechain", false)),
            samples: info.programs.then(|| {
                Arc::new(SampleSlot::new(
                    info.kind == ow_dsp::instruments::drum::KIND,
                ))
            }),
        }
    }
}

fn suffix(unit: Unit) -> &'static str {
    match unit {
        Unit::None => "",
        Unit::Decibels => " dB",
        Unit::Hertz => " Hz",
        Unit::Seconds => " s",
        Unit::Percent => " %",
        Unit::Semitones => " st",
        Unit::Cents => " ct",
    }
}

/// About four significant digits, so that text to value and back gives the same text.
fn format_value(value: f32) -> String {
    let magnitude = value.abs();
    let decimals = if magnitude >= 1000.0 {
        0
    } else if magnitude >= 100.0 {
        1
    } else if magnitude >= 10.0 {
        2
    } else if magnitude >= 1.0 {
        3
    } else {
        5
    };
    let text = format!("{value:.decimals$}");
    // "-0.00000" reads back as -0.0 and must print the same after a round trip through the range.
    if text.chars().all(|c| matches!(c, '-' | '0' | '.')) {
        text.trim_start_matches('-').to_owned()
    } else {
        text
    }
}

fn parse_value(text: &str, unit: &str) -> Option<f32> {
    let text = text.trim();
    let text = text.strip_suffix(unit.trim()).unwrap_or(text).trim();
    text.parse::<f32>().ok().filter(|v| v.is_finite())
}

/// The skew that puts the geometric middle of a logarithmic parameter at half travel.
fn log_skew(min: f32, max: f32) -> f32 {
    let middle = (min * max).sqrt();
    0.5_f32.ln() / ((middle - min) / (max - min)).ln()
}

fn control(descriptor: &ParamDescriptor) -> Control {
    match descriptor.kind {
        ParamKind::Choice(options) => Control::Choice(
            IntParam::new(
                descriptor.name,
                descriptor.default as i32,
                IntRange::Linear {
                    min: 0,
                    max: options.len().saturating_sub(1) as i32,
                },
            )
            .with_value_to_string(Arc::new(move |index| {
                usize::try_from(index)
                    .ok()
                    .and_then(|i| options.get(i))
                    .map_or_else(String::new, |name| (*name).to_owned())
            }))
            .with_string_to_value(Arc::new(move |text| {
                options
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(text.trim()))
                    .map(|i| i as i32)
            })),
        ),
        ParamKind::Continuous => {
            let (min, max) = (descriptor.min as f32, descriptor.max as f32);
            let range = match descriptor.scale {
                Scale::Log => FloatRange::Skewed {
                    min,
                    max,
                    factor: log_skew(min, max),
                },
                Scale::Linear => FloatRange::Linear { min, max },
            };
            let unit = suffix(descriptor.unit);
            Control::Float(
                FloatParam::new(descriptor.name, descriptor.default as f32, range)
                    .with_unit(unit)
                    .with_value_to_string(Arc::new(format_value))
                    .with_string_to_value(Arc::new(move |text| parse_value(text, unit))),
            )
        }
    }
}

// SAFETY: the pointers point into `controls` and `sidechain`, which live as long as `self` and are
// never moved or replaced while it is shared.
unsafe impl Params for OwParams {
    fn param_map(&self) -> Vec<(String, ParamPtr, String)> {
        let mut map: Vec<_> = self
            .info
            .params
            .iter()
            .zip(&self.controls)
            .map(|(d, c)| (host_id(d.id), c.ptr(), d.group.to_owned()))
            .collect();
        if let Some(param) = &self.sidechain {
            map.push((SIDECHAIN_ID.to_owned(), param.as_ptr(), String::new()));
        }
        map
    }

    fn serialize_fields(&self) -> BTreeMap<String, String> {
        let mut fields = BTreeMap::new();
        if let Some(samples) = &self.samples {
            fields.insert(SAMPLES_FIELD.to_owned(), samples.to_json());
        }
        fields
    }

    fn deserialize_fields(&self, serialized: &BTreeMap<String, String>) {
        let Some(samples) = &self.samples else {
            return;
        };
        match serialized.get(SAMPLES_FIELD) {
            Some(json) => {
                if let Err(error) = samples.load_json(json) {
                    nice_plug::nice_error!("saved samples were not restored: {error}");
                }
            }
            None => samples.clear(),
        }
    }
}
