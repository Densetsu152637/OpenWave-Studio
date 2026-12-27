//! Saving and restoring an instance, in the layout the CLAP and VST3 wrappers write (nice-plug's
//! [`PluginState`]), with the limits the wrappers do not apply.

use nice_plug::params::InternalParamMut;
use nice_plug::plugin::ParamValue;
use nice_plug::prelude::*;

use crate::params::{Control, OwParams, SAMPLES_FIELD, SIDECHAIN_ID, host_id};
use crate::samples::{SampleSpec, SpecError};

/// Largest state [`restore`] reads.
pub const MAX_STATE_BYTES: usize = 256 * 1024;

/// Why [`restore`] refused a state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreError {
    /// Truncated or not a plugin state.
    Malformed,
    /// Larger than [`MAX_STATE_BYTES`].
    TooLarge,
    /// Its sample list was refused.
    Samples(SpecError),
}

impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed => f.write_str("the plugin state is damaged"),
            Self::TooLarge => f.write_str("the plugin state is too large"),
            Self::Samples(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RestoreError {}

/// The state of an instance.
pub fn save(params: &OwParams) -> Vec<u8> {
    let mut values = std::collections::BTreeMap::new();
    for (descriptor, control) in params.info.params.iter().zip(&params.controls) {
        let value = match control {
            Control::Float(p) => ParamValue::F32(p.value()),
            Control::Choice(p) => ParamValue::I32(p.value()),
        };
        values.insert(host_id(descriptor.id), value);
    }
    if let Some(p) = &params.sidechain {
        values.insert(SIDECHAIN_ID.to_owned(), ParamValue::Bool(p.value()));
    }
    let state = PluginState {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        params: values,
        fields: params.serialize_fields(),
    };
    serde_json::to_vec(&state).unwrap_or_default()
}

/// Restores [`save`]'s bytes. On an error the instance is unchanged.
pub fn restore(params: &OwParams, data: &[u8]) -> Result<(), RestoreError> {
    if data.len() > MAX_STATE_BYTES {
        return Err(RestoreError::TooLarge);
    }
    let state: PluginState = serde_json::from_slice(data).map_err(|_| RestoreError::Malformed)?;
    if let Some(slot) = &params.samples
        && let Some(json) = state.fields.get(SAMPLES_FIELD)
    {
        SampleSpec::parse(json, slot.is_drum()).map_err(RestoreError::Samples)?;
    }
    for (descriptor, control) in params.info.params.iter().zip(&params.controls) {
        // SAFETY: the host side of a parameter change; no wrapper is writing at the same time.
        match (control, state.params.get(&host_id(descriptor.id))) {
            (Control::Float(p), Some(ParamValue::F32(v))) if v.is_finite() => unsafe {
                p._internal_set_plain_value(v.clamp(descriptor.min as f32, descriptor.max as f32));
            },
            (Control::Choice(p), Some(ParamValue::I32(v))) => unsafe {
                p._internal_set_plain_value((*v).clamp(0, descriptor.max as i32));
            },
            _ => {}
        }
    }
    if let Some(p) = &params.sidechain
        && let Some(ParamValue::Bool(v)) = state.params.get(SIDECHAIN_ID)
    {
        // SAFETY: as above.
        unsafe { p._internal_set_plain_value(*v) };
    }
    params.deserialize_fields(&state.fields);
    Ok(())
}
