//! An AUv3 unit of our own: an `AUAudioUnit` subclass a test registers in its process with
//! [`register`]. It is a gain effect with a polarity switch that delays its output by
//! [`AU_LATENCY`](crate::AU_LATENCY) frames and says so, and whose `fullState` carries one value
//! that is not a parameter (the marker).
//!
//! [`simulate_edit`] and [`set_marker`] act on the instance made last, as its view would.

use std::cell::{OnceCell, UnsafeCell};
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};

use block2::{DynBlock, RcBlock};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, Bool};
use objc2::{AllocAnyThread, ClassType, DefinedClass, class, define_class, msg_send};
use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitBus, AUAudioUnitBusArray, AUAudioUnitBusType, AUParameter,
    AUParameterAutomationEventType, AUParameterNode, AUParameterTree, AudioComponentDescription,
    AudioComponentInstantiationOptions, AudioUnitParameterOptions, AudioUnitParameterUnit,
    AudioUnitRenderActionFlags,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp};
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSMutableDictionary, NSNumber, NSString, ns_string,
};

use crate::{AU_LATENCY, AU_PARAM_GAIN, AU_PARAM_POLARITY};

const LATENCY: usize = AU_LATENCY as usize;
/// Longest block the unit renders.
const MAX_FRAMES: usize = 8192;
/// Readable and writable.
const FLAGS: u32 = (1 << 30) | (1 << 31);

type PullFn = dyn Fn(
    NonNull<AudioUnitRenderActionFlags>,
    NonNull<AudioTimeStamp>,
    u32,
    isize,
    NonNull<AudioBufferList>,
) -> i32;
type RenderFn = dyn Fn(
    NonNull<AudioUnitRenderActionFlags>,
    NonNull<AudioTimeStamp>,
    u32,
    isize,
    NonNull<AudioBufferList>,
    *const c_void,
    *mut DynBlock<PullFn>,
) -> i32;

/// The head of an `AURenderEvent` and the fields of its parameter member.
#[repr(C)]
struct ParameterEvent {
    next: *const ParameterEvent,
    sample_time: i64,
    kind: u8,
    reserved: [u8; 3],
    ramp: u32,
    address: u64,
    value: f32,
}

#[repr(C)]
struct StereoList {
    count: u32,
    buffers: [AudioBuffer; 2],
}

struct Delay {
    line: [[f32; LATENCY]; 2],
    at: usize,
    scratch: [Vec<f32>; 2],
}

struct Kernel {
    gain: AtomicU32,
    polarity: AtomicU32,
    marker: AtomicU64,
    rate: AtomicU32,
    /// Only the render block touches it.
    delay: UnsafeCell<Delay>,
}

// SAFETY: the atomics are shared; `delay` is used by the render thread alone.
unsafe impl Send for Kernel {}
// SAFETY: as above.
unsafe impl Sync for Kernel {}

impl Kernel {
    fn new() -> Self {
        Self {
            gain: AtomicU32::new(1.0_f32.to_bits()),
            polarity: AtomicU32::new(0.0_f32.to_bits()),
            marker: AtomicU64::new(0.0_f64.to_bits()),
            rate: AtomicU32::new(48_000),
            delay: UnsafeCell::new(Delay {
                line: [[0.0; LATENCY]; 2],
                at: 0,
                scratch: [vec![0.0; MAX_FRAMES], vec![0.0; MAX_FRAMES]],
            }),
        }
    }

    fn set(&self, address: u64, value: f32) {
        let target = if address == u64::from(AU_PARAM_GAIN) {
            &self.gain
        } else if address == u64::from(AU_PARAM_POLARITY) {
            &self.polarity
        } else {
            return;
        };
        target.store(value.to_bits(), Ordering::Release);
    }

    fn get(&self, address: u64) -> f32 {
        let source = if address == u64::from(AU_PARAM_POLARITY) {
            &self.polarity
        } else {
            &self.gain
        };
        f32::from_bits(source.load(Ordering::Acquire))
    }
}

/// The instance made last: its kernel and its parameter tree (leaked so the hooks stay valid).
static LAST_KERNEL: Mutex<Option<Arc<Kernel>>> = Mutex::new(None);
static LAST_TREE: AtomicUsize = AtomicUsize::new(0);

struct Ivars {
    kernel: Arc<Kernel>,
    input: OnceCell<Retained<AUAudioUnitBusArray>>,
    output: OnceCell<Retained<AUAudioUnitBusArray>>,
    render: OnceCell<RcBlock<RenderFn>>,
}

fn render_block(kernel: Arc<Kernel>) -> RcBlock<RenderFn> {
    RcBlock::new(
        move |flags: NonNull<AudioUnitRenderActionFlags>,
              time: NonNull<AudioTimeStamp>,
              frames: u32,
              _bus: isize,
              data: NonNull<AudioBufferList>,
              events: *const c_void,
              pull: *mut DynBlock<PullFn>|
              -> i32 {
            let count = frames as usize;
            // SAFETY: the host passes a block or null.
            let Some(pull) = (unsafe { pull.as_ref() }) else {
                return -10876; // kAudioUnitErr_NoConnection
            };
            if count > MAX_FRAMES {
                return -10874; // kAudioUnitErr_TooManyFramesToProcess
            }
            let mut event = events.cast::<ParameterEvent>();
            // SAFETY: a list of render events that lives for this call.
            while let Some(current) = unsafe { event.as_ref() } {
                if current.kind == 1 || current.kind == 2 {
                    kernel.set(current.address, current.value);
                }
                event = current.next;
            }
            // SAFETY: only the render thread uses the delay state.
            let delay = unsafe { &mut *kernel.delay.get() };
            let [left, right] = &mut delay.scratch;
            let mut list = StereoList {
                count: 2,
                buffers: [left, right].map(|buffer| AudioBuffer {
                    mNumberChannels: 1,
                    mDataByteSize: (count * size_of::<f32>()) as u32,
                    mData: buffer.as_mut_ptr().cast::<c_void>(),
                }),
            };
            let status = pull.call((
                flags,
                time,
                frames,
                0,
                NonNull::from(&mut list).cast::<AudioBufferList>(),
            ));
            if status != 0 {
                return status;
            }
            let mut gain = kernel.get(u64::from(AU_PARAM_GAIN));
            if kernel.get(u64::from(AU_PARAM_POLARITY)) >= 0.5 {
                gain = -gain;
            }
            let out = data.as_ptr();
            // SAFETY: the host's list holds `mNumberBuffers` buffers of `count` frames or null.
            unsafe {
                let channels = ((*out).mNumberBuffers as usize).min(2);
                let first = ptr::addr_of_mut!((*out).mBuffers).cast::<AudioBuffer>();
                for channel in 0..channels {
                    let buffer = &mut *first.add(channel);
                    let source = list.buffers[channel].mData.cast::<f32>();
                    if buffer.mData.is_null() {
                        buffer.mData = source.cast::<c_void>();
                    }
                    let target = buffer.mData.cast::<f32>();
                    let mut at = delay.at;
                    for frame in 0..count {
                        let sample = *source.add(frame);
                        *target.add(frame) = delay.line[channel][at] * gain;
                        delay.line[channel][at] = sample;
                        at = (at + 1) % LATENCY;
                    }
                }
                delay.at = (delay.at + count) % LATENCY;
            }
            0
        },
    )
}

fn parameter(
    identifier: &str,
    name: &str,
    address: u32,
    (min, max): (f32, f32),
    choices: Option<&NSArray<NSString>>,
) -> Retained<AUParameterNode> {
    let unit = AudioUnitParameterUnit(u32::from(choices.is_some()));
    // SAFETY: valid strings and ranges.
    let parameter = unsafe {
        AUParameterTree::createParameterWithIdentifier_name_address_min_max_unit_unitName_flags_valueStrings_dependentParameters(
            &NSString::from_str(identifier),
            &NSString::from_str(name),
            u64::from(address),
            min,
            max,
            unit,
            None,
            AudioUnitParameterOptions(FLAGS),
            choices,
            None,
        )
    };
    Retained::into_super(parameter)
}

fn bus_array(
    owner: &AUAudioUnit,
    kind: AUAudioUnitBusType,
) -> Option<Retained<AUAudioUnitBusArray>> {
    let class = class!(AVAudioFormat);
    // SAFETY: `initStandardFormatWithSampleRate:channels:` returns a format or nil.
    let format: Option<Retained<AnyObject>> = unsafe {
        let allocated: Allocated<AnyObject> = msg_send![class, alloc];
        msg_send![allocated, initStandardFormatWithSampleRate: 48_000.0_f64, channels: 2_u32]
    };
    let mut error: *mut NSError = ptr::null_mut();
    // SAFETY: `AUAudioUnitBus initWithFormat:error:`.
    let bus: Option<Retained<AUAudioUnitBus>> =
        unsafe { msg_send![AUAudioUnitBus::alloc(), initWithFormat: &*format?, error: &mut error] };
    let buses = NSArray::from_retained_slice(&[bus?]);
    // SAFETY: the owner is the unit being initialised.
    Some(unsafe {
        AUAudioUnitBusArray::initWithAudioUnit_busType_busses(
            AUAudioUnitBusArray::alloc(),
            owner,
            kind,
            &buses,
        )
    })
}

define_class!(
    // SAFETY: `AUAudioUnit` is made to be subclassed; the overrides have its signatures.
    #[unsafe(super(AUAudioUnit, objc2::runtime::NSObject))]
    #[name = "OWFixtureAudioUnit"]
    #[ivars = Ivars]
    struct FixtureUnit;

    impl FixtureUnit {
        #[unsafe(method_id(initWithComponentDescription:options:error:))]
        fn init_with(
            this: Allocated<Self>,
            description: AudioComponentDescription,
            options: AudioComponentInstantiationOptions,
            error: *mut *mut NSError,
        ) -> Option<Retained<Self>> {
            let this = this.set_ivars(Ivars {
                kernel: Arc::new(Kernel::new()),
                input: OnceCell::new(),
                output: OnceCell::new(),
                render: OnceCell::new(),
            });
            // SAFETY: the designated initialiser of the superclass.
            let this: Option<Retained<Self>> = unsafe {
                msg_send![
                    super(this),
                    initWithComponentDescription: description,
                    options: options,
                    error: error
                ]
            };
            this.and_then(|this| this.build().map(|()| this))
        }

        #[unsafe(method_id(inputBusses))]
        fn input_buses(&self) -> Option<Retained<AUAudioUnitBusArray>> {
            self.ivars().input.get().cloned()
        }

        #[unsafe(method_id(outputBusses))]
        fn output_buses(&self) -> Option<Retained<AUAudioUnitBusArray>> {
            self.ivars().output.get().cloned()
        }

        #[unsafe(method(internalRenderBlock))]
        fn internal_render_block(&self) -> *mut DynBlock<RenderFn> {
            self.ivars()
                .render
                .get()
                .map_or(ptr::null_mut(), |block| {
                    let block: *const DynBlock<RenderFn> = &**block;
                    block.cast_mut()
                })
        }

        #[unsafe(method(allocateRenderResourcesAndReturnError:))]
        fn allocate(&self, error: *mut *mut NSError) -> Bool {
            // SAFETY: the superclass method with the same signature.
            let done: Bool = unsafe {
                msg_send![super(self), allocateRenderResourcesAndReturnError: error]
            };
            if done.as_bool()
                && let Some(buses) = self.ivars().output.get()
            {
                // SAFETY: the bus exists; its format is an AVAudioFormat.
                let rate: f64 = unsafe {
                    let bus = buses.objectAtIndexedSubscript(0);
                    let format: Retained<AnyObject> = msg_send![&*bus, format];
                    msg_send![&*format, sampleRate]
                };
                self.ivars().kernel.rate.store(rate as u32, Ordering::Release);
            }
            done
        }

        #[unsafe(method(latency))]
        fn latency(&self) -> f64 {
            f64::from(AU_LATENCY) / f64::from(self.ivars().kernel.rate.load(Ordering::Acquire).max(1))
        }

        #[unsafe(method_id(fullState))]
        fn full_state(&self) -> Option<Retained<NSDictionary<NSString, AnyObject>>> {
            // SAFETY: the superclass getter.
            let base: Option<Retained<NSDictionary<NSString, AnyObject>>> =
                unsafe { msg_send![super(self), fullState] };
            let state = NSMutableDictionary::<NSString, AnyObject>::new();
            if let Some(base) = base {
                state.addEntriesFromDictionary(&base);
            }
            let kernel = &self.ivars().kernel;
            let values = [
                (ns_string!("owGain"), f64::from(kernel.get(u64::from(AU_PARAM_GAIN)))),
                (ns_string!("owPolarity"), f64::from(kernel.get(u64::from(AU_PARAM_POLARITY)))),
                (ns_string!("owMarker"), f64::from_bits(kernel.marker.load(Ordering::Acquire))),
            ];
            for (key, value) in values {
                let value = NSNumber::new_f64(value);
                // SAFETY: a string key and an object value.
                unsafe {
                    let _: () = msg_send![&*state, setObject: &*value, forKey: key];
                }
            }
            Some(Retained::into_super(state))
        }

        #[unsafe(method(setFullState:))]
        fn set_full_state(&self, state: Option<&NSDictionary<NSString, AnyObject>>) {
            let Some(state) = state else {
                return;
            };
            let read = |key: &NSString| {
                state
                    .objectForKey(key)
                    .and_then(|value| value.downcast::<NSNumber>().ok())
                    .map(|value| value.as_f64())
            };
            let kernel = &self.ivars().kernel;
            // SAFETY: a plain property of this unit.
            let tree = unsafe { self.parameterTree() };
            for (key, address) in [
                (ns_string!("owGain"), AU_PARAM_GAIN),
                (ns_string!("owPolarity"), AU_PARAM_POLARITY),
            ] {
                let Some(value) = read(key) else {
                    continue;
                };
                kernel.set(u64::from(address), value as f32);
                // The host reads the tree's parameters: a value written behind their back leaves
                // them at what was last set on them.
                if let Some(tree) = &tree
                    // SAFETY: a plain query and a plain setter of the unit's own tree.
                    && let Some(parameter) = unsafe { tree.parameterWithAddress(u64::from(address)) }
                {
                    unsafe { parameter.setValue(value as f32) };
                }
            }
            if let Some(value) = read(ns_string!("owMarker")) {
                kernel.marker.store(value.to_bits(), Ordering::Release);
            }
        }
    }
);

impl FixtureUnit {
    /// Buses, parameters and the render block of a freshly initialised unit.
    fn build(&self) -> Option<()> {
        let ivars = self.ivars();
        let _ = ivars.input.set(bus_array(self, AUAudioUnitBusType::Input)?);
        let _ = ivars
            .output
            .set(bus_array(self, AUAudioUnitBusType::Output)?);
        let choices = NSArray::from_retained_slice(&[
            NSString::from_str("Normal"),
            NSString::from_str("Inverted"),
        ]);
        let children = NSArray::from_retained_slice(&[
            parameter("gain", "Gain", AU_PARAM_GAIN, (0.0, 2.0), None),
            parameter(
                "polarity",
                "Polarity",
                AU_PARAM_POLARITY,
                (0.0, 1.0),
                Some(&choices),
            ),
        ]);
        // SAFETY: the children are parameters just made.
        let tree = unsafe { AUParameterTree::createTreeWithChildren(&children) };
        let observed = Arc::clone(&ivars.kernel);
        let observer = RcBlock::new(move |parameter: NonNull<AUParameter>, value: f32| {
            // SAFETY: the tree passes a live parameter.
            observed.set(unsafe { parameter.as_ref().address() }, value);
        });
        let provided = Arc::clone(&ivars.kernel);
        let provider = RcBlock::new(move |parameter: NonNull<AUParameter>| -> f32 {
            // SAFETY: as above.
            provided.get(unsafe { parameter.as_ref().address() })
        });
        // SAFETY: the tree copies both blocks.
        unsafe {
            tree.setImplementorValueObserver(ptr::from_ref(&*observer).cast_mut());
            tree.setImplementorValueProvider(ptr::from_ref(&*provider).cast_mut());
            tree.parameterWithAddress(u64::from(AU_PARAM_GAIN))?
                .setValue(1.0);
            self.setParameterTree(Some(&tree));
        }
        let _ = ivars.render.set(render_block(Arc::clone(&ivars.kernel)));
        *LAST_KERNEL.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::clone(&ivars.kernel));
        LAST_TREE.store(Retained::into_raw(tree) as usize, Ordering::Release);
        Some(())
    }
}

/// Registers the unit in this process, once, as [`AU_FIXTURE_ID`](crate::AU_FIXTURE_ID).
pub fn register() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let description = AudioComponentDescription {
            componentType: u32::from_be_bytes(*b"aufx"),
            componentSubType: u32::from_be_bytes(*b"owlt"),
            componentManufacturer: u32::from_be_bytes(*b"OwFx"),
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        // SAFETY: a subclass of AUAudioUnit under a description of its own.
        unsafe {
            AUAudioUnit::registerSubclass_asComponentDescription_name_version(
                FixtureUnit::class(),
                description,
                ns_string!("OpenWave: Fixture Latency"),
                0x0001_0000,
            );
        }
    });
}

/// The user's gesture on a parameter in the unit's view: `phase` 0 takes hold of the control, 1
/// changes it to `value`, 2 lets go.
pub fn simulate_edit(param: u32, value: f32, phase: u32) {
    let tree = LAST_TREE.load(Ordering::Acquire) as *const AUParameterTree;
    // SAFETY: null or a tree that was leaked when its unit was made.
    let Some(tree) = (unsafe { tree.as_ref() }) else {
        return;
    };
    // SAFETY: plain calls on the tree and its parameter; a null originator tells every observer.
    unsafe {
        let Some(parameter) = tree.parameterWithAddress(u64::from(param)) else {
            return;
        };
        let (value, event) = match phase {
            0 => (parameter.value(), AUParameterAutomationEventType::Touch),
            1 => (value, AUParameterAutomationEventType::Value),
            _ => (parameter.value(), AUParameterAutomationEventType::Release),
        };
        parameter.setValue_originator_atHostTime_eventType(value, ptr::null_mut(), 0, event);
    }
}

fn last_kernel() -> Option<Arc<Kernel>> {
    LAST_KERNEL
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

/// Sets the marker of the instance made last.
pub fn set_marker(value: f64) {
    if let Some(kernel) = last_kernel() {
        kernel.marker.store(value.to_bits(), Ordering::Release);
    }
}

/// The marker of the instance made last.
pub fn marker() -> Option<f64> {
    last_kernel().map(|kernel| f64::from_bits(kernel.marker.load(Ordering::Acquire)))
}
