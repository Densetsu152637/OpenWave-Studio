//! The VST3 run-loop plugin (Linux): an editor that asks its `IPlugFrame` for `IRunLoop` and
//! registers a 10 ms timer and a handler for a pipe, and notes on which thread it is called.
//!
//! Its `removed` unregisters the descriptor and a second timer, but leaves the first timer
//! registered, as a careless plugin would: the host has to end it with the editor.

// The SDK's enumeration constants are `c_int` on Windows and `c_uint` elsewhere.
#![allow(
    unsafe_code,
    non_snake_case,
    non_upper_case_globals,
    clippy::unnecessary_cast
)]

use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_void};
use std::io::{PipeReader, PipeWriter, Read, Write};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::thread::{self, ThreadId};

use vst3::Steinberg::Linux::{
    FileDescriptor, IEventHandler, IEventHandlerTrait, IRunLoop, IRunLoopTrait, ITimerHandler,
    ITimerHandlerTrait,
};
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper, uid};

use crate::RUNLOOP_PERIOD_MS;
use crate::hooks::RunLoopReport;
use crate::view::{ChildView, DEFAULT_SIZE};

/// Its text form is `crate::VST3_RUNLOOP_ID`.
const CID: TUID = uid(0x4F57_4658, 0x5653_5433, 0x4C4F_4F50, 0x5052_4F43);
const NAME: &str = "OpenWave Fixture Run Loop VST3";

static TIMERS: AtomicU32 = AtomicU32::new(0);
static FDS: AtomicU32 = AtomicU32::new(0);
static FD_BYTES: AtomicU32 = AtomicU32::new(0);
static GUI: AtomicU32 = AtomicU32::new(0);
static OFF_MAIN: AtomicU32 = AtomicU32::new(0);
/// The writing end of the open editor's pipe.
static PIPE: Mutex<Option<PipeWriter>> = Mutex::new(None);
/// The thread the plugin was created on: the plugin main thread.
static MAIN: Mutex<Option<ThreadId>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Counts a callback that does not run on the plugin main thread.
fn check_thread() {
    if *lock(&MAIN) != Some(thread::current().id()) {
        OFF_MAIN.fetch_add(1, Ordering::SeqCst);
    }
}

fn gui_callback() {
    GUI.fetch_add(1, Ordering::SeqCst);
    check_thread();
}

/// The editor's timer and descriptor handler.
struct Handler {
    reader: RefCell<PipeReader>,
}

impl Class for Handler {
    type Interfaces = (IEventHandler, ITimerHandler);
}

impl IEventHandlerTrait for Handler {
    unsafe fn onFDIsSet(&self, _fd: FileDescriptor) {
        FDS.fetch_add(1, Ordering::SeqCst);
        check_thread();
        let mut bytes = [0_u8; 64];
        if let Ok(read) = self.reader.borrow_mut().read(&mut bytes) {
            FD_BYTES.fetch_add(read as u32, Ordering::SeqCst);
        }
    }
}

impl ITimerHandlerTrait for Handler {
    unsafe fn onTimer(&self) {
        TIMERS.fetch_add(1, Ordering::SeqCst);
        check_thread();
    }
}

/// A timer the editor unregisters at once: a host that calls it anyway is counted as broken.
struct Unregistered;

impl Class for Unregistered {
    type Interfaces = (ITimerHandler,);
}

impl ITimerHandlerTrait for Unregistered {
    unsafe fn onTimer(&self) {
        OFF_MAIN.fetch_add(1, Ordering::SeqCst);
    }
}

/// What the attached editor holds.
struct Attached {
    _child: ChildView,
    run_loop: ComPtr<IRunLoop>,
    handler: ComPtr<IEventHandler>,
}

#[derive(Default)]
struct View {
    frame: RefCell<Option<ComPtr<IPlugFrame>>>,
    attached: RefCell<Option<Attached>>,
}

impl Class for View {
    type Interfaces = (IPlugView,);
}

impl View {
    fn attach(&self, parent: *mut c_void) -> Option<Attached> {
        let run_loop = self.frame.borrow().as_ref()?.cast::<IRunLoop>()?;
        let (reader, writer) = std::io::pipe().ok()?;
        let fd = reader.as_raw_fd();
        let object = ComWrapper::new(Handler {
            reader: RefCell::new(reader),
        });
        let handler = object.to_com_ptr::<IEventHandler>()?;
        let timer = object.to_com_ptr::<ITimerHandler>()?;
        let unwanted = ComWrapper::new(Unregistered).to_com_ptr::<ITimerHandler>()?;
        let period = u64::from(RUNLOOP_PERIOD_MS);
        // SAFETY: a live run loop and live handlers.
        unsafe {
            if run_loop.registerEventHandler(handler.as_ptr(), fd) != kResultOk
                || run_loop.registerTimer(timer.as_ptr(), period) != kResultOk
                || run_loop.registerTimer(unwanted.as_ptr(), 1) != kResultOk
                || run_loop.unregisterTimer(unwanted.as_ptr()) != kResultOk
            {
                return None;
            }
        }
        let (width, height) = DEFAULT_SIZE;
        let child = ChildView::create(parent, width, height)?;
        *lock(&PIPE) = Some(writer);
        Some(Attached {
            _child: child,
            run_loop,
            handler,
        })
    }
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, r#type: FIDString) -> tresult {
        gui_callback();
        // SAFETY: a NUL-terminated platform name.
        if !r#type.is_null() && unsafe { CStr::from_ptr(r#type) } == c"X11EmbedWindowID" {
            kResultTrue
        } else {
            kResultFalse
        }
    }

    unsafe fn attached(&self, parent: *mut c_void, _type: FIDString) -> tresult {
        gui_callback();
        let attached = self.attach(parent);
        let result = if attached.is_some() {
            kResultOk
        } else {
            kResultFalse
        };
        *self.attached.borrow_mut() = attached;
        result
    }

    unsafe fn removed(&self) -> tresult {
        gui_callback();
        if let Some(attached) = self.attached.borrow_mut().take() {
            // SAFETY: the live run loop the handler was registered with.
            unsafe {
                attached
                    .run_loop
                    .unregisterEventHandler(attached.handler.as_ptr())
            };
        }
        *lock(&PIPE) = None;
        kResultOk
    }

    unsafe fn onWheel(&self, _distance: f32) -> tresult {
        kResultFalse
    }

    unsafe fn onKeyDown(&self, _key: char16, _key_code: i16, _modifiers: i16) -> tresult {
        kResultFalse
    }

    unsafe fn onKeyUp(&self, _key: char16, _key_code: i16, _modifiers: i16) -> tresult {
        kResultFalse
    }

    unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
        gui_callback();
        let (width, height) = DEFAULT_SIZE;
        // SAFETY: a valid out pointer.
        unsafe {
            *size = ViewRect {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            };
        }
        kResultOk
    }

    unsafe fn onSize(&self, _new_size: *mut ViewRect) -> tresult {
        gui_callback();
        kResultOk
    }

    unsafe fn onFocus(&self, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
        gui_callback();
        // SAFETY: a live frame, or null to release it.
        *self.frame.borrow_mut() =
            unsafe { ComRef::from_raw(frame) }.map(|frame| frame.to_com_ptr());
        kResultOk
    }

    unsafe fn canResize(&self) -> tresult {
        kResultFalse
    }

    unsafe fn checkSizeConstraint(&self, _rect: *mut ViewRect) -> tresult {
        kResultOk
    }
}

/// A silent stereo effect that is its own controller.
struct Plugin;

impl Class for Plugin {
    type Interfaces = (IComponent, IAudioProcessor, IEditController);
}

impl IPluginBaseTrait for Plugin {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        *lock(&MAIN) = Some(thread::current().id());
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Plugin {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kNotImplemented
    }

    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }

    unsafe fn getBusCount(&self, _media_type: MediaType, _dir: BusDirection) -> i32 {
        0
    }

    unsafe fn getBusInfo(
        &self,
        _media_type: MediaType,
        _dir: BusDirection,
        _index: i32,
        _bus: *mut BusInfo,
    ) -> tresult {
        kInvalidArgument
    }

    unsafe fn getRoutingInfo(
        &self,
        _in_info: *mut RoutingInfo,
        _out_info: *mut RoutingInfo,
    ) -> tresult {
        kNotImplemented
    }

    unsafe fn activateBus(
        &self,
        _media_type: MediaType,
        _dir: BusDirection,
        _index: i32,
        _state: TBool,
    ) -> tresult {
        kResultOk
    }

    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }

    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
}

impl IAudioProcessorTrait for Plugin {
    unsafe fn setBusArrangements(
        &self,
        _inputs: *mut SpeakerArrangement,
        _num_ins: i32,
        _outputs: *mut SpeakerArrangement,
        _num_outs: i32,
    ) -> tresult {
        kResultOk
    }

    unsafe fn getBusArrangement(
        &self,
        _dir: BusDirection,
        _index: i32,
        _arr: *mut SpeakerArrangement,
    ) -> tresult {
        kInvalidArgument
    }

    unsafe fn canProcessSampleSize(&self, symbolic_sample_size: i32) -> tresult {
        if symbolic_sample_size == SymbolicSampleSizes_::kSample32 as i32 {
            kResultOk
        } else {
            kNotImplemented
        }
    }

    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }

    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }

    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn process(&self, _data: *mut ProcessData) -> tresult {
        kResultOk
    }

    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

impl IEditControllerTrait for Plugin {
    unsafe fn setComponentState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }

    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }

    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }

    unsafe fn getParameterCount(&self) -> i32 {
        0
    }

    unsafe fn getParameterInfo(&self, _param_index: i32, _info: *mut ParameterInfo) -> tresult {
        kInvalidArgument
    }

    unsafe fn getParamStringByValue(
        &self,
        _id: u32,
        _value_normalized: f64,
        _string: *mut String128,
    ) -> tresult {
        kInvalidArgument
    }

    unsafe fn getParamValueByString(
        &self,
        _id: u32,
        _string: *mut TChar,
        _value_normalized: *mut f64,
    ) -> tresult {
        kInvalidArgument
    }

    unsafe fn normalizedParamToPlain(&self, _id: u32, value_normalized: f64) -> f64 {
        value_normalized
    }

    unsafe fn plainParamToNormalized(&self, _id: u32, plain_value: f64) -> f64 {
        plain_value
    }

    unsafe fn getParamNormalized(&self, _id: u32) -> f64 {
        0.0
    }

    unsafe fn setParamNormalized(&self, _id: u32, _value: f64) -> tresult {
        kInvalidArgument
    }

    unsafe fn setComponentHandler(&self, _handler: *mut IComponentHandler) -> tresult {
        kResultOk
    }

    unsafe fn createView(&self, _name: *const c_char) -> *mut IPlugView {
        ComWrapper::new(View::default())
            .to_com_ptr::<IPlugView>()
            .map_or(std::ptr::null_mut(), ComPtr::into_raw)
    }
}

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory,);
}

fn copy_cstring(src: &str, dst: &mut [c_char]) {
    let length = src.len().min(dst.len().saturating_sub(1));
    for (slot, byte) in dst.iter_mut().zip(&src.as_bytes()[..length]) {
        *slot = *byte as c_char;
    }
    if let Some(end) = dst.get_mut(length) {
        *end = 0;
    }
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        // SAFETY: a valid out pointer.
        let info = unsafe { &mut *info };
        copy_cstring("OpenWave Studio tests", &mut info.vendor);
        copy_cstring("", &mut info.url);
        copy_cstring("", &mut info.email);
        info.flags = PFactoryInfo_::FactoryFlags_::kUnicode as i32;
        kResultOk
    }

    unsafe fn countClasses(&self) -> i32 {
        1
    }

    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        // SAFETY: a valid out pointer.
        let info = unsafe { &mut *info };
        info.cid = CID;
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as i32;
        copy_cstring("Audio Module Class", &mut info.category);
        copy_cstring(NAME, &mut info.name);
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: FIDString,
        iid: FIDString,
        obj: *mut *mut c_void,
    ) -> tresult {
        // SAFETY: the host passes 16-byte ids.
        if unsafe { *(cid as *const TUID) } != CID {
            return kInvalidArgument;
        }
        let Some(instance) = ComWrapper::new(Plugin).to_com_ptr::<FUnknown>() else {
            return kInvalidArgument;
        };
        let pointer = instance.as_ptr();
        // SAFETY: a live object; the new reference goes to the host.
        unsafe { ((*(*pointer).vtbl).queryInterface)(pointer, iid as *mut TUID, obj) }
    }
}

#[unsafe(no_mangle)]
extern "system" fn ModuleEntry(_library_handle: *mut c_void) -> bool {
    true
}

#[unsafe(no_mangle)]
extern "system" fn ModuleExit() -> bool {
    true
}

#[unsafe(no_mangle)]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory)
        .to_com_ptr::<IPluginFactory>()
        .map_or(std::ptr::null_mut(), ComPtr::into_raw)
}

/// Test hook: what the plugin's callbacks saw.
///
/// # Safety
/// `out` must be null or point at a `RunLoopReport`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ow_fixture_runloop_report(out: *mut RunLoopReport) {
    if out.is_null() {
        return;
    }
    let report = RunLoopReport {
        timers: TIMERS.load(Ordering::SeqCst),
        fds: FDS.load(Ordering::SeqCst),
        fd_bytes: FD_BYTES.load(Ordering::SeqCst),
        gui: GUI.load(Ordering::SeqCst),
        off_main: OFF_MAIN.load(Ordering::SeqCst),
    };
    // SAFETY: the caller passes a valid pointer.
    unsafe { out.write(report) };
}

/// Test hook: writes one byte into the pipe of the open editor.
#[unsafe(no_mangle)]
pub extern "C" fn ow_fixture_runloop_write() {
    if let Some(writer) = &mut *lock(&PIPE) {
        let _ = writer.write_all(&[1]);
    }
}

/// Test hook: zeroes the counts.
#[unsafe(no_mangle)]
pub extern "C" fn ow_fixture_runloop_reset() {
    for count in [&TIMERS, &FDS, &FD_BYTES, &GUI, &OFF_MAIN] {
        count.store(0, Ordering::SeqCst);
    }
}
