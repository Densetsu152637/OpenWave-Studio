//! The component registry, through the C API of AudioToolbox. Nothing here loads a unit.

#![allow(unsafe_code)]

use std::ptr;

use objc2::rc::Retained;
use objc2_audio_toolbox::{AudioComponent, AudioComponentDescription};
use objc2_foundation::NSString;

use super::{ComponentId, TYPES};

/// Most units one listing returns: a registry that never ends must not hang the caller.
const MAX_COMPONENTS: usize = 2000;

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioComponentFindNext(
        after: AudioComponent,
        description: *const AudioComponentDescription,
    ) -> AudioComponent;
    fn AudioComponentGetDescription(
        component: AudioComponent,
        description: *mut AudioComponentDescription,
    ) -> i32;
    fn AudioComponentGetVersion(component: AudioComponent, version: *mut u32) -> i32;
    /// The name is a CFString, which is an NSString, and the caller owns it.
    fn AudioComponentCopyName(component: AudioComponent, name: *mut *mut NSString) -> i32;
}

/// What the registry says about one unit.
pub(super) struct Found {
    /// `Vendor: Name`.
    pub(super) name: String,
    pub(super) version: u32,
}

pub(super) fn description(id: ComponentId) -> AudioComponentDescription {
    AudioComponentDescription {
        componentType: u32::from_be_bytes(id.kind),
        componentSubType: u32::from_be_bytes(id.subtype),
        componentManufacturer: u32::from_be_bytes(id.manufacturer),
        componentFlags: 0,
        componentFlagsMask: 0,
    }
}

pub(super) fn find(id: ComponentId) -> Option<Found> {
    let wanted = description(id);
    // SAFETY: a null start and a description that lives for the call.
    let component = unsafe { AudioComponentFindNext(ptr::null_mut(), &wanted) };
    if component.is_null() {
        return None;
    }
    let mut version = 0;
    let mut name: *mut NSString = ptr::null_mut();
    // SAFETY: `component` came from the registry; both results are written only on success.
    unsafe {
        let _ = AudioComponentGetVersion(component, &mut version);
        let _ = AudioComponentCopyName(component, &mut name);
    }
    // SAFETY: a "Copy" function hands over one reference.
    let name = unsafe { Retained::from_raw(name) }.map_or_else(|| id.id(), |name| name.to_string());
    Some(Found { name, version })
}

/// Every installed unit of the hosted types.
pub(super) fn list() -> Vec<ComponentId> {
    let mut found = Vec::new();
    for kind in TYPES {
        let wanted = AudioComponentDescription {
            componentType: u32::from_be_bytes(kind),
            componentSubType: 0,
            componentManufacturer: 0,
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        let mut after: AudioComponent = ptr::null_mut();
        while found.len() < MAX_COMPONENTS {
            // SAFETY: `after` is null or a component the registry returned.
            after = unsafe { AudioComponentFindNext(after, &wanted) };
            if after.is_null() {
                break;
            }
            let mut description = wanted;
            // SAFETY: `after` is a component; the description is writable.
            if unsafe { AudioComponentGetDescription(after, &mut description) } != 0 {
                continue;
            }
            let id = ComponentId {
                kind,
                subtype: description.componentSubType.to_be_bytes(),
                manufacturer: description.componentManufacturer.to_be_bytes(),
            };
            if !found.contains(&id) {
                found.push(id);
            }
        }
    }
    found
}
