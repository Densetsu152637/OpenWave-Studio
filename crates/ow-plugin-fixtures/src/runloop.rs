//! The run-loop plugin (Linux): an editor that asks its host for a timer and for callbacks on a
//! pipe (CLAP `timer-support` and `posix-fd-support`) while it exists, and notes what the host
//! answers to `is_main_thread` in every gui, timer and descriptor callback.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::{CStr, c_void};
use std::io::{PipeReader, PipeWriter, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};

use clack_extensions::audio_ports::{
    AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, AudioPortType, PluginAudioPorts,
    PluginAudioPortsImpl,
};
use clack_extensions::gui::{
    GuiApiType, GuiConfiguration, GuiSize, PluginGui, PluginGuiImpl, Window,
};
use clack_extensions::posix_fd::{FdFlags, HostPosixFd, PluginPosixFd, PluginPosixFdImpl};
use clack_extensions::thread_check::HostThreadCheck;
use clack_extensions::timer::{HostTimer, PluginTimer, PluginTimerImpl, TimerId};
use clack_plugin::clack_export_entry;
use clack_plugin::entry::prelude::*;
use clack_plugin::plugin::features;
use clack_plugin::prelude::*;

use crate::hooks::RunLoopReport;
use crate::view::{ChildView, DEFAULT_SIZE};
use crate::{RUNLOOP_ID, RUNLOOP_PERIOD_MS};

static TIMERS: AtomicU32 = AtomicU32::new(0);
static FDS: AtomicU32 = AtomicU32::new(0);
static FD_BYTES: AtomicU32 = AtomicU32::new(0);
static GUI: AtomicU32 = AtomicU32::new(0);
static OFF_MAIN: AtomicU32 = AtomicU32::new(0);
/// The writing end of the open editor's pipe.
static PIPE: Mutex<Option<PipeWriter>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub struct RunLoopEntry {
    factory: PluginFactoryWrapper<RunLoopFactory>,
}

impl Entry for RunLoopEntry {
    fn new(_bundle_path: Option<&CStr>) -> Result<Self, EntryLoadError> {
        Ok(Self {
            factory: PluginFactoryWrapper::new(RunLoopFactory {
                descriptor: PluginDescriptor::new(RUNLOOP_ID, "OpenWave Fixture Run Loop")
                    .with_vendor("OpenWave Studio tests")
                    .with_version("1.0.0")
                    .with_features([features::AUDIO_EFFECT, features::UTILITY]),
            }),
        })
    }

    fn declare_factories<'a>(&'a self, builder: &mut EntryFactories<'a>) {
        builder.register_factory(&self.factory);
    }
}

pub struct RunLoopFactory {
    descriptor: PluginDescriptor,
}

impl PluginFactoryImpl for RunLoopFactory {
    fn plugin_count(&self) -> u32 {
        1
    }

    fn plugin_descriptor(&self, index: u32) -> Option<&PluginDescriptor> {
        (index == 0).then_some(&self.descriptor)
    }

    fn create_plugin<'a>(
        &'a self,
        host_info: HostInfo<'a>,
        plugin_id: &CStr,
    ) -> Option<PluginInstance<'a>> {
        (plugin_id == self.descriptor.id().unwrap_or_default()).then(|| {
            PluginInstance::new::<RunLoop>(
                host_info,
                &self.descriptor,
                |_| Ok(Shared),
                |host, _| {
                    Ok(Main {
                        host,
                        editor: RefCell::new(Editor::default()),
                    })
                },
            )
        })
    }
}

clack_export_entry!(RunLoopEntry);

pub struct RunLoop;

pub struct Shared;

impl PluginShared<'_> for Shared {}

#[derive(Default)]
struct Editor {
    view: Option<ChildView>,
    timer: Option<TimerId>,
    reader: Option<PipeReader>,
}

pub struct Main<'a> {
    host: HostMainThreadHandle<'a>,
    editor: RefCell<Editor>,
}

impl<'a> PluginMainThread<'a, Shared> for Main<'a> {}

impl Main<'_> {
    /// Counts a callback in which the host does not say "this is the main thread".
    fn check(&self) {
        let shared = self.host.shared();
        let main = shared
            .get_extension::<HostThreadCheck>()
            .and_then(|check| check.is_main_thread(&shared));
        if main != Some(true) {
            OFF_MAIN.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn gui_callback(&self) {
        GUI.fetch_add(1, Ordering::SeqCst);
        self.check();
    }
}

pub struct Audio;

impl<'a> PluginAudioProcessor<'a, Shared, Main<'a>> for Audio {
    fn activate(
        _host: HostAudioProcessorHandle<'a>,
        _main_thread: &Main<'a>,
        _shared: &'a Shared,
        _config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        Ok(Self)
    }

    fn process(
        &mut self,
        _process: Process,
        _audio: clack_plugin::process::Audio,
        _events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        Ok(ProcessStatus::Continue)
    }
}

impl Plugin for RunLoop {
    type AudioProcessor<'a> = Audio;
    type Shared<'a> = Shared;
    type MainThread<'a> = Main<'a>;

    fn declare_extensions(builder: &mut PluginExtensions<Self>, _shared: Option<&Shared>) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginGui>()
            .register::<PluginTimer>()
            .register::<PluginPosixFd>();
    }
}

impl PluginAudioPortsImpl for Main<'_> {
    fn count(&self, _is_input: bool) -> u32 {
        1
    }

    fn get(&self, index: u32, _is_input: bool, writer: &mut AudioPortInfoWriter) {
        if index == 0 {
            writer.set(&AudioPortInfo {
                id: ClapId::new(0),
                name: b"main",
                channel_count: 2,
                flags: AudioPortFlags::IS_MAIN,
                port_type: Some(AudioPortType::STEREO),
                in_place_pair: None,
            });
        }
    }
}

impl PluginTimerImpl for Main<'_> {
    fn on_timer(&self, _timer_id: TimerId) {
        TIMERS.fetch_add(1, Ordering::SeqCst);
        self.check();
    }
}

impl PluginPosixFdImpl for Main<'_> {
    fn on_fd(&self, _fd: RawFd, _flags: FdFlags) {
        FDS.fetch_add(1, Ordering::SeqCst);
        self.check();
        let mut bytes = [0_u8; 64];
        if let Some(reader) = &mut self.editor.borrow_mut().reader
            && let Ok(read) = reader.read(&mut bytes)
        {
            FD_BYTES.fetch_add(read as u32, Ordering::SeqCst);
        }
    }
}

impl PluginGuiImpl for Main<'_> {
    fn is_api_supported(&self, configuration: GuiConfiguration) -> bool {
        self.gui_callback();
        !configuration.is_floating && configuration.api_type == GuiApiType::X11
    }

    fn get_preferred_api(&self) -> Option<GuiConfiguration<'_>> {
        self.gui_callback();
        Some(GuiConfiguration {
            api_type: GuiApiType::X11,
            is_floating: false,
        })
    }

    fn create(&self, _configuration: GuiConfiguration) -> Result<(), PluginError> {
        self.gui_callback();
        let shared = self.host.shared();
        let (Some(timers), Some(fds)) = (
            shared.get_extension::<HostTimer>(),
            shared.get_extension::<HostPosixFd>(),
        ) else {
            return Err(PluginError::Message("the host has no run loop"));
        };
        let (reader, writer) =
            std::io::pipe().map_err(|_| PluginError::Message("could not make a pipe"))?;
        let timer = timers
            .register_timer(&self.host, RUNLOOP_PERIOD_MS)
            .map_err(|_| PluginError::Message("the timer was refused"))?;
        fds.register_fd(&self.host, reader.as_raw_fd(), FdFlags::READ)
            .map_err(|_| PluginError::Message("the descriptor was refused"))?;
        *lock(&PIPE) = Some(writer);
        let mut editor = self.editor.borrow_mut();
        editor.timer = Some(timer);
        editor.reader = Some(reader);
        Ok(())
    }

    fn destroy(&self) {
        self.gui_callback();
        let shared = self.host.shared();
        let mut editor = self.editor.borrow_mut();
        if let (Some(timer), Some(timers)) =
            (editor.timer.take(), shared.get_extension::<HostTimer>())
        {
            let _ = timers.unregister_timer(&self.host, timer);
        }
        if let (Some(reader), Some(fds)) =
            (editor.reader.take(), shared.get_extension::<HostPosixFd>())
        {
            let _ = fds.unregister_fd(&self.host, reader.as_raw_fd());
        }
        editor.view = None;
        *lock(&PIPE) = None;
    }

    fn set_scale(&self, _scale: f64) -> Result<(), PluginError> {
        self.gui_callback();
        Ok(())
    }

    fn get_size(&self) -> Option<GuiSize> {
        self.gui_callback();
        let (width, height) = DEFAULT_SIZE;
        Some(GuiSize { width, height })
    }

    fn can_resize(&self) -> bool {
        self.gui_callback();
        false
    }

    fn set_size(&self, _size: GuiSize) -> Result<(), PluginError> {
        self.gui_callback();
        Ok(())
    }

    fn set_parent(&self, window: Window) -> Result<(), PluginError> {
        self.gui_callback();
        let parent = window
            .as_x11_handle()
            .ok_or(PluginError::Message("no X11 parent window"))?;
        let (width, height) = DEFAULT_SIZE;
        let view = ChildView::create(parent as usize as *mut c_void, width, height)
            .ok_or(PluginError::Message("could not create the editor view"))?;
        self.editor.borrow_mut().view = Some(view);
        Ok(())
    }

    fn set_transient(&self, _window: Window) -> Result<(), PluginError> {
        Err(PluginError::Message("the editor is embedded, not floating"))
    }

    fn show(&self) -> Result<(), PluginError> {
        self.gui_callback();
        Ok(())
    }

    fn hide(&self) -> Result<(), PluginError> {
        self.gui_callback();
        Ok(())
    }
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
