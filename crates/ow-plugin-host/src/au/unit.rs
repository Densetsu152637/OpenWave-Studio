//! One `AUAudioUnit`: instantiating it, its buses, its parameter tree, its state.

#![allow(unsafe_code)]

use std::ptr;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send};
use objc2_audio_toolbox::{AUAudioUnit, AUParameter, AudioComponentInstantiationOptions};
use objc2_core_foundation::{CFRunLoop, CFRunLoopRunResult, kCFRunLoopDefaultMode};
use objc2_foundation::{NSData, NSDictionary, NSError, NSNumber, NSString};

use super::{ComponentId, INSTRUMENT, MUSIC_EFFECT, component, param_ids};
use crate::info::{Format, ParamInfo, PluginInfo, kind_of};

/// How long a unit may take to instantiate (an app extension has a process to start).
const INSTANTIATE_TIMEOUT: Duration = Duration::from_secs(20);

/// Largest state that is read back from a project.
const MAX_STATE: usize = 64 << 20;

/// Most parameters taken from one unit.
const MAX_PARAMS: usize = 10_000;

/// `kAudioUnitParameterFlag_IsWritable`.
const FLAG_WRITABLE: u32 = 1 << 31;

/// `kAudioUnitParameterUnit_Indexed` and `_Boolean`: parameters that take whole values.
const UNIT_INDEXED: u32 = 1;
const UNIT_BOOLEAN: u32 = 2;

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

/// Waits for an answer while running this thread's run loop, which the system may need to
/// deliver it.
pub(super) fn wait_for<T>(receiver: &mpsc::Receiver<T>, timeout: Duration) -> Option<T> {
    let deadline = Instant::now() + timeout;
    loop {
        match receiver.try_recv() {
            Ok(value) => return Some(value),
            Err(mpsc::TryRecvError::Disconnected) => return None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if Instant::now() >= deadline {
            return None;
        }
        // SAFETY: the mode constant is a static of CoreFoundation.
        let mode = unsafe { kCFRunLoopDefaultMode };
        if CFRunLoop::run_in_mode(mode, 0.005, true) == CFRunLoopRunResult::Finished {
            // A run loop with nothing to serve returns at once: do not spin.
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn error_text(error: *mut NSError) -> String {
    // SAFETY: null or an error object that lives for the caller's call.
    unsafe { error.as_ref() }.map_or_else(
        || "no reason given".into(),
        |error| error.localizedDescription().to_string(),
    )
}

/// Instantiates the unit `id`: a v2 component in this process, an app extension in its own.
pub(super) fn instantiate(id: ComponentId) -> Result<Retained<AUAudioUnit>, String> {
    if component::find(id).is_none() {
        return Err(format!("the Audio Unit {} is not installed", id.id()));
    }
    let (sender, receiver) = mpsc::channel::<Result<usize, String>>();
    let completion = RcBlock::new(move |unit: *mut AUAudioUnit, error: *mut NSError| {
        // SAFETY: null or the new unit; retaining it keeps it past this callback.
        let answer = unsafe { Retained::retain(unit) }
            .map(|unit| Retained::into_raw(unit) as usize)
            .ok_or_else(|| error_text(error));
        if let Err(mpsc::SendError(Ok(unit))) = sender.send(answer) {
            // Nobody waits any more: release it.
            // SAFETY: the reference taken above, handed to nobody else.
            drop(unsafe { Retained::from_raw(unit as *mut AUAudioUnit) });
        }
    });
    // SAFETY: the completion block is copied by the framework and called once.
    unsafe {
        AUAudioUnit::instantiateWithComponentDescription_options_completionHandler(
            component::description(id),
            AudioComponentInstantiationOptions(0),
            &completion,
        );
    }
    let unit = wait_for(&receiver, INSTANTIATE_TIMEOUT)
        .ok_or_else(|| format!("the Audio Unit {} did not instantiate in time", id.id()))??;
    // SAFETY: the reference the completion block sent.
    unsafe { Retained::from_raw(unit as *mut AUAudioUnit) }
        .ok_or_else(|| "the Audio Unit went missing".into())
}

/// Sets bus 0 of an array to deinterleaved float at `rate`, stereo if the unit takes it and
/// mono otherwise. Returns the channels, 0 when there is no bus.
fn set_format(
    buses: &objc2_audio_toolbox::AUAudioUnitBusArray,
    rate: u32,
) -> Result<usize, String> {
    // SAFETY: plain queries of the bus array of a live unit.
    if unsafe { buses.count() } == 0 {
        return Ok(0);
    }
    // SAFETY: index 0 exists.
    let bus = unsafe { buses.objectAtIndexedSubscript(0) };
    let mut reason = String::new();
    for channels in [2_u32, 1] {
        let format = class!(AVAudioFormat);
        // SAFETY: `AVAudioFormat initStandardFormatWithSampleRate:channels:` returns a new
        // object or nil.
        let format: Option<Retained<AnyObject>> = unsafe {
            let allocated: objc2::rc::Allocated<AnyObject> = msg_send![format, alloc];
            msg_send![allocated, initStandardFormatWithSampleRate: f64::from(rate), channels: channels]
        };
        let Some(format) = format else {
            continue;
        };
        let mut error: *mut NSError = ptr::null_mut();
        // SAFETY: `setFormat:error:` of AUAudioUnitBus takes an AVAudioFormat.
        let set: Bool = unsafe { msg_send![&*bus, setFormat: &*format, error: &mut error] };
        if set.as_bool() {
            // SAFETY: a plain setter.
            unsafe { bus.setEnabled(true) };
            return Ok(channels as usize);
        }
        reason = error_text(error);
    }
    Err(format!(
        "the Audio Unit takes neither stereo nor mono: {reason}"
    ))
}

/// The channels of the main input and output after activation.
#[derive(Debug, Clone, Copy)]
pub(super) struct Channels {
    pub(super) input: usize,
    pub(super) output: usize,
}

/// Sets `maximumFramesToRender` through key-value coding. The classes behind `AUAudioUnit` do
/// not all declare the same integer width (the bridge for v2 units can take 64 bits where the
/// binding sends 32), and key-value coding converts to the one the unit's class declares.
fn set_maximum_frames(unit: &AUAudioUnit, frames: u32) {
    let value = NSNumber::new_u32(frames);
    let key = NSString::from_str("maximumFramesToRender");
    // SAFETY: `setValue:forKey:` with a number, for a property every `AUAudioUnit` has.
    unsafe {
        let _: () = msg_send![unit, setValue: &*value, forKey: &*key];
    }
}

/// (Re)allocates the unit's render resources for `rate` and blocks of up to `max_block`.
pub(super) fn activate(
    unit: &AUAudioUnit,
    rate: u32,
    max_block: usize,
    instrument: bool,
) -> Result<Channels, String> {
    // SAFETY: calls on a live unit whose render block is not running (the caller holds the
    // audio slot).
    unsafe {
        if unit.renderResourcesAllocated() {
            unit.deallocateRenderResources();
        }
        let output = set_format(&unit.outputBusses(), rate)?;
        if output == 0 {
            return Err("the Audio Unit has no audio output".into());
        }
        let input = if instrument {
            0
        } else {
            set_format(&unit.inputBusses(), rate)?
        };
        set_maximum_frames(unit, u32::try_from(max_block).unwrap_or(u32::MAX));
        unit.allocateRenderResourcesAndReturnError()
            .map_err(|error| error.localizedDescription().to_string())?;
        Ok(Channels { input, output })
    }
}

/// The latency in frames.
pub(super) fn latency_frames(unit: &AUAudioUnit, rate: u32) -> u32 {
    // SAFETY: a plain property of a live unit.
    let seconds = unsafe { unit.latency() };
    let frames = (seconds * f64::from(rate)).round();
    let frames = if frames.is_finite() {
        frames.max(0.0) as u32
    } else {
        0
    };
    crate::hosted::clamp_latency(frames, rate)
}

/// The parameters of the unit's tree with their ids.
pub(super) fn parameters(unit: &AUAudioUnit) -> Vec<(u32, Retained<AUParameter>)> {
    // SAFETY: plain queries of a live unit.
    let Some(tree) = (unsafe { unit.parameterTree() }) else {
        return Vec::new();
    };
    // SAFETY: as above.
    let all = unsafe { tree.allParameters() };
    let found: Vec<Retained<AUParameter>> = all.iter().take(MAX_PARAMS).collect();
    // SAFETY: as above.
    let addresses: Vec<u64> = found.iter().map(|p| unsafe { p.address() }).collect();
    param_ids(&addresses).into_iter().zip(found).collect()
}

fn param_info(id: u32, param: &AUParameter) -> ParamInfo {
    // SAFETY: plain properties of a parameter of a live unit.
    unsafe {
        let min = f64::from(param.minValue());
        let max = f64::from(param.maxValue()).max(min);
        let value = f64::from(param.value());
        let unit = param.unit().0;
        let stepped = unit == UNIT_INDEXED || unit == UNIT_BOOLEAN;
        let choices: Vec<String> = param
            .valueStrings()
            .map(|names| names.iter().map(|name| name.to_string()).collect())
            .unwrap_or_default();
        // A choice's value is its index, so only a list that starts at 0 and covers the range.
        let indexed = stepped && min == 0.0 && choices.len() as f64 == max + 1.0;
        ParamInfo {
            id,
            name: param.displayName().to_string(),
            module: String::new(),
            min,
            max,
            default: if value.is_finite() {
                value.clamp(min, max)
            } else {
                min
            },
            stepped,
            choices: if indexed { choices } else { Vec::new() },
            hidden: false,
            read_only: param.flags().0 & FLAG_WRITABLE == 0,
        }
    }
}

/// What the scanner records about the unit `id`: a fresh instance's values are the defaults.
pub(super) fn describe(id: ComponentId) -> Result<PluginInfo, String> {
    let found = component::find(id)
        .ok_or_else(|| format!("the Audio Unit {} is not installed", id.id()))?;
    let instrument = id.kind == INSTRUMENT;
    let unit = instantiate(id)?;
    let channels = activate(&unit, 48_000, 512, instrument)?;
    let (vendor, name) = match found.name.split_once(':') {
        Some((vendor, name)) => (vendor.trim().to_string(), name.trim().to_string()),
        None => (String::new(), found.name.clone()),
    };
    let params = parameters(&unit)
        .iter()
        .map(|(id, param)| param_info(*id, param))
        .collect();
    let version = found.version;
    let info = PluginInfo {
        format: Format::Au,
        kind: kind_of(Format::Au, &id.id()),
        id: id.id(),
        name,
        vendor,
        version: format!(
            "{}.{}.{}",
            version >> 16,
            (version >> 8) & 0xff,
            version & 0xff
        ),
        features: Vec::new(),
        instrument,
        audio_inputs: channels.input as u32,
        audio_outputs: channels.output as u32,
        note_input: instrument || id.kind == MUSIC_EFFECT,
        latency: latency_frames(&unit, 48_000),
        params,
        editor: true,
        path: format!("{}{}", super::REGISTRY, id.id()),
    };
    // SAFETY: nothing renders this instance.
    unsafe { unit.deallocateRenderResources() };
    Ok(info)
}

/// The unit's `fullState` as a binary property list.
pub(super) fn save_state(unit: &AUAudioUnit) -> Result<Vec<u8>, String> {
    // SAFETY: a plain property of a live unit.
    let state = unsafe { unit.fullState() }.ok_or("the Audio Unit has no saveable state")?;
    let mut error: *mut NSError = ptr::null_mut();
    // SAFETY: `dataWithPropertyList:format:options:error:`; 200 is the binary format.
    let data: Option<Retained<NSData>> = unsafe {
        msg_send![
            class!(NSPropertyListSerialization),
            dataWithPropertyList: &*state,
            format: 200_usize,
            options: 0_usize,
            error: &mut error
        ]
    };
    data.map(|data| data.to_vec())
        .ok_or_else(|| format!("the state is not a property list: {}", error_text(error)))
}

/// Restores what [`save_state`] wrote.
pub(super) fn load_state(unit: &AUAudioUnit, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_STATE {
        return Err("the saved state is too large".into());
    }
    let data = NSData::with_bytes(bytes);
    let mut error: *mut NSError = ptr::null_mut();
    // SAFETY: `propertyListWithData:options:format:error:` with no format result wanted.
    let list: Option<Retained<AnyObject>> = unsafe {
        msg_send![
            class!(NSPropertyListSerialization),
            propertyListWithData: &*data,
            options: 0_usize,
            format: ptr::null_mut::<usize>(),
            error: &mut error
        ]
    };
    let dictionary = list
        .ok_or_else(|| format!("the saved state cannot be read: {}", error_text(error)))?
        .downcast::<NSDictionary>()
        .map_err(|_| "the saved state is not a dictionary".to_string())?;
    // SAFETY: a property list's dictionary keys are strings.
    let dictionary: Retained<NSDictionary<NSString, AnyObject>> =
        unsafe { Retained::cast_unchecked(dictionary) };
    // SAFETY: a plain property of a live unit.
    unsafe { unit.setFullState(Some(&dictionary)) };
    Ok(())
}
