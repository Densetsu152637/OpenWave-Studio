//! LV2 fixture plugins written against the raw C interface (no dependencies):
//!
//! * `urn:openwave:test:gain`: a stereo gain that delays by 64 frames and reports it on a
//!   latency port. A note on flips its polarity, which is kept in the LV2 State, not in a port.
//! * `urn:openwave:test:tone`: an instrument with a MIDI atom input that holds a constant level
//!   of `level * velocity / 127` while a note is held.
//! * `urn:openwave:test:ratelatency`: the gain, delaying by its sample rate over 750 frames.
//! * `urn:openwave:test:crash`: aborts the process while being instantiated.

use std::ffi::{CStr, c_char, c_void};

/// Frames the gain delays its input by.
const LATENCY: usize = 64;
/// Longest delay the gain can be given.
const MAX_LATENCY: usize = 256;

#[repr(C)]
pub struct Feature {
    uri: *const c_char,
    data: *mut c_void,
}

#[repr(C)]
struct UridMap {
    handle: *mut c_void,
    map: unsafe extern "C" fn(*mut c_void, *const c_char) -> u32,
}

#[repr(C)]
pub struct Descriptor {
    uri: *const c_char,
    instantiate: unsafe extern "C" fn(
        *const Descriptor,
        f64,
        *const c_char,
        *const *const Feature,
    ) -> *mut c_void,
    connect_port: unsafe extern "C" fn(*mut c_void, u32, *mut c_void),
    activate: Option<unsafe extern "C" fn(*mut c_void)>,
    run: unsafe extern "C" fn(*mut c_void, u32),
    deactivate: Option<unsafe extern "C" fn(*mut c_void)>,
    cleanup: unsafe extern "C" fn(*mut c_void),
    extension_data: unsafe extern "C" fn(*const c_char) -> *const c_void,
}

// SAFETY: the descriptors only hold pointers to static data and functions.
unsafe impl Sync for Descriptor {}

struct Plugin {
    tone: bool,
    ports: [*mut c_void; 8],
    midi: u32,
    int: u32,
    polarity_key: u32,
    /// Gain: 1 or -1.
    polarity: i32,
    /// Gain: the delay lines.
    delay: [[f32; MAX_LATENCY]; 2],
    latency: usize,
    at: usize,
    /// Tone: velocity of the held note, 0 when none.
    velocity: u8,
}

unsafe fn urid_map(features: *const *const Feature) -> Option<*const UridMap> {
    let mut at = features;
    unsafe {
        while !at.is_null() && !(*at).is_null() {
            if CStr::from_ptr((**at).uri) == c"http://lv2plug.in/ns/ext/urid#map" {
                return Some((**at).data.cast());
            }
            at = at.add(1);
        }
    }
    None
}

unsafe fn create(tone: bool, features: *const *const Feature) -> *mut c_void {
    let Some(map) = (unsafe { urid_map(features) }) else {
        return std::ptr::null_mut();
    };
    let id = |uri: &CStr| unsafe { ((*map).map)((*map).handle, uri.as_ptr()) };
    Box::into_raw(Box::new(Plugin {
        tone,
        ports: [std::ptr::null_mut(); 8],
        midi: id(c"http://lv2plug.in/ns/ext/midi#MidiEvent"),
        int: id(c"http://lv2plug.in/ns/ext/atom#Int"),
        polarity_key: id(c"urn:openwave:test:polarity"),
        polarity: 1,
        delay: [[0.0; MAX_LATENCY]; 2],
        latency: LATENCY,
        at: 0,
        velocity: 0,
    }))
    .cast()
}

unsafe extern "C" fn instantiate_gain(
    _: *const Descriptor,
    _: f64,
    _: *const c_char,
    features: *const *const Feature,
) -> *mut c_void {
    unsafe { create(false, features) }
}

unsafe extern "C" fn instantiate_rate_latency(
    _: *const Descriptor,
    rate: f64,
    _: *const c_char,
    features: *const *const Feature,
) -> *mut c_void {
    let handle = unsafe { create(false, features) };
    if !handle.is_null() {
        unsafe {
            (*handle.cast::<Plugin>()).latency = ((rate / 750.0) as usize).clamp(1, MAX_LATENCY)
        };
    }
    handle
}

unsafe extern "C" fn instantiate_tone(
    _: *const Descriptor,
    _: f64,
    _: *const c_char,
    features: *const *const Feature,
) -> *mut c_void {
    unsafe { create(true, features) }
}

unsafe extern "C" fn instantiate_crash(
    _: *const Descriptor,
    _: f64,
    _: *const c_char,
    _: *const *const Feature,
) -> *mut c_void {
    std::process::abort()
}

unsafe extern "C" fn connect_port(handle: *mut c_void, port: u32, data: *mut c_void) {
    let plugin = unsafe { &mut *handle.cast::<Plugin>() };
    if let Some(slot) = plugin.ports.get_mut(port as usize) {
        *slot = data;
    }
}

/// The MIDI events of the atom sequence at `sequence`, as (frame, bytes).
unsafe fn midi_events(sequence: *const c_void, midi: u32, mut each: impl FnMut(u32, [u8; 3])) {
    if sequence.is_null() {
        return;
    }
    // An atom header (size, type), the body header (unit, pad), then events: time (i64), an
    // atom header and the data, padded to 8 bytes.
    let base = sequence.cast::<u8>();
    unsafe {
        let size = base.cast::<u32>().read_unaligned() as usize;
        let mut at = 16;
        while at + 16 <= 8 + size {
            let time = base.add(at).cast::<i64>().read_unaligned();
            let bytes = base.add(at + 8).cast::<u32>().read_unaligned() as usize;
            let kind = base.add(at + 12).cast::<u32>().read_unaligned();
            if kind == midi && bytes == 3 {
                each(time as u32, base.add(at + 16).cast::<[u8; 3]>().read());
            }
            at += 16 + bytes.next_multiple_of(8);
        }
    }
}

/// Gain ports: 0 in L, 1 in R, 2 out L, 3 out R, 4 gain, 5 latency, 6 MIDI.
unsafe fn run_gain(plugin: &mut Plugin, frames: usize) {
    let ports = plugin.ports;
    unsafe {
        let mut flip = false;
        midi_events(ports[6], plugin.midi, |_, data| {
            flip |= data[0] & 0xF0 == 0x90 && data[2] > 0;
        });
        if flip {
            plugin.polarity = -plugin.polarity;
        }
        let gain = *ports[4].cast::<f32>() * plugin.polarity as f32;
        *ports[5].cast::<f32>() = plugin.latency as f32;
        let mut at = plugin.at;
        for frame in 0..frames {
            for channel in 0..2 {
                let input = *ports[channel].cast::<f32>().add(frame);
                let delayed = std::mem::replace(&mut plugin.delay[channel][at], input);
                *ports[2 + channel].cast::<f32>().add(frame) = delayed * gain;
            }
            at = (at + 1) % plugin.latency;
        }
        plugin.at = at;
    }
}

/// Tone ports: 0 MIDI, 1 out, 2 level.
unsafe fn run_tone(plugin: &mut Plugin, frames: usize) {
    let ports = plugin.ports;
    unsafe {
        let level = *ports[2].cast::<f32>();
        let out = ports[1].cast::<f32>();
        let mut done = 0;
        let mut velocity = plugin.velocity;
        let mut fill = |to: usize, velocity: u8| {
            while done < to.min(frames) {
                *out.add(done) = level * f32::from(velocity) / 127.0;
                done += 1;
            }
        };
        midi_events(ports[0], plugin.midi, |time, data| {
            fill(time as usize, velocity);
            match data[0] & 0xF0 {
                0x90 if data[2] > 0 => velocity = data[2],
                0x80 | 0x90 => velocity = 0,
                0xB0 if data[1] == 120 || data[1] == 123 => velocity = 0,
                _ => {}
            }
        });
        fill(frames, velocity);
        plugin.velocity = velocity;
    }
}

unsafe extern "C" fn run(handle: *mut c_void, frames: u32) {
    let plugin = unsafe { &mut *handle.cast::<Plugin>() };
    unsafe {
        if plugin.tone {
            run_tone(plugin, frames as usize);
        } else {
            run_gain(plugin, frames as usize);
        }
    }
}

unsafe extern "C" fn cleanup(handle: *mut c_void) {
    drop(unsafe { Box::from_raw(handle.cast::<Plugin>()) });
}

#[repr(C)]
struct StateInterface {
    save: unsafe extern "C" fn(
        *mut c_void,
        unsafe extern "C" fn(*mut c_void, u32, *const c_void, usize, u32, u32) -> u32,
        *mut c_void,
        u32,
        *const *const Feature,
    ) -> u32,
    restore: unsafe extern "C" fn(
        *mut c_void,
        unsafe extern "C" fn(*mut c_void, u32, *mut usize, *mut u32, *mut u32) -> *const c_void,
        *mut c_void,
        u32,
        *const *const Feature,
    ) -> u32,
}

unsafe extern "C" fn save(
    handle: *mut c_void,
    store: unsafe extern "C" fn(*mut c_void, u32, *const c_void, usize, u32, u32) -> u32,
    state: *mut c_void,
    _: u32,
    _: *const *const Feature,
) -> u32 {
    let plugin = unsafe { &*handle.cast::<Plugin>() };
    // Flags: plain old data and portable.
    unsafe {
        store(
            state,
            plugin.polarity_key,
            (&raw const plugin.polarity).cast(),
            size_of::<i32>(),
            plugin.int,
            3,
        )
    }
}

unsafe extern "C" fn restore(
    handle: *mut c_void,
    retrieve: unsafe extern "C" fn(
        *mut c_void,
        u32,
        *mut usize,
        *mut u32,
        *mut u32,
    ) -> *const c_void,
    state: *mut c_void,
    _: u32,
    _: *const *const Feature,
) -> u32 {
    let plugin = unsafe { &mut *handle.cast::<Plugin>() };
    let (mut size, mut kind, mut flags) = (0, 0, 0);
    let value = unsafe { retrieve(state, plugin.polarity_key, &mut size, &mut kind, &mut flags) };
    if !value.is_null() && size == size_of::<i32>() && kind == plugin.int {
        plugin.polarity = unsafe { value.cast::<i32>().read_unaligned() };
    }
    0
}

static STATE: StateInterface = StateInterface { save, restore };

unsafe extern "C" fn gain_extension(uri: *const c_char) -> *const c_void {
    if unsafe { CStr::from_ptr(uri) } == c"http://lv2plug.in/ns/ext/state#interface" {
        (&raw const STATE).cast()
    } else {
        std::ptr::null()
    }
}

unsafe extern "C" fn no_extension(_: *const c_char) -> *const c_void {
    std::ptr::null()
}

const fn descriptor(
    uri: &'static CStr,
    instantiate: unsafe extern "C" fn(
        *const Descriptor,
        f64,
        *const c_char,
        *const *const Feature,
    ) -> *mut c_void,
    extension_data: unsafe extern "C" fn(*const c_char) -> *const c_void,
) -> Descriptor {
    Descriptor {
        uri: uri.as_ptr(),
        instantiate,
        connect_port,
        activate: None,
        run,
        deactivate: None,
        cleanup,
        extension_data,
    }
}

static DESCRIPTORS: [Descriptor; 4] = [
    descriptor(c"urn:openwave:test:gain", instantiate_gain, gain_extension),
    descriptor(c"urn:openwave:test:tone", instantiate_tone, no_extension),
    descriptor(c"urn:openwave:test:crash", instantiate_crash, no_extension),
    descriptor(
        c"urn:openwave:test:ratelatency",
        instantiate_rate_latency,
        gain_extension,
    ),
];

#[unsafe(no_mangle)]
pub extern "C" fn lv2_descriptor(index: u32) -> *const Descriptor {
    DESCRIPTORS
        .get(index as usize)
        .map_or(std::ptr::null(), std::ptr::from_ref)
}
