//! [`AuPlugin`]: one Audio Unit instance as the rest of the app sees it.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2_audio_toolbox::{
    AUAudioUnit, AUParameter, AUParameterAutomationEvent, AUParameterAutomationEventType,
};

use super::ComponentId;
use super::editor::Editor;
use super::render::{AuProcessor, AudioSide, Slot};
use super::unit;
use crate::executor::{self, MainThreadExecutor};
use crate::hosted::{
    EditPhase, EditSink, EditorEdit, HostedPlugin, Pending, PluginError, PluginProcessor, Releases,
    Requests,
};
use crate::info::PluginInfo;

static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Open editors, on the plugin main thread.
    static EDITORS: RefCell<HashMap<u64, Editor>> = RefCell::new(HashMap::new());
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What the unit's parameter observer and the control side share.
#[derive(Default)]
struct Shared {
    sink: Mutex<Option<EditSink>>,
    /// The last value the host sent or the unit reported: a report of it is not news.
    known: Mutex<HashMap<u32, f64>>,
    gestures: Mutex<HashSet<u32>>,
    /// Parameters a playing lane drives.
    lanes: Mutex<Vec<u32>>,
}

impl Shared {
    fn emit(&self, param: u32, phase: EditPhase, value: f64) {
        let sink = lock(&self.sink).clone();
        if let Some(sink) = sink {
            sink(EditorEdit {
                param,
                phase,
                value,
            });
        }
    }

    /// One event of the parameter tree: what the unit's view (or the unit) did.
    fn report(&self, param: u32, event: AUParameterAutomationEventType, value: f64) {
        if event == AUParameterAutomationEventType::Touch {
            if lock(&self.gestures).insert(param) {
                self.emit(param, EditPhase::Begin, value);
            }
        } else if event == AUParameterAutomationEventType::Release {
            if lock(&self.gestures).remove(&param) {
                self.emit(param, EditPhase::End, value);
            }
        } else {
            // What a lane plays is not an edit, unless the user holds the control.
            if lock(&self.lanes).contains(&param) && !lock(&self.gestures).contains(&param) {
                return;
            }
            if lock(&self.known).insert(param, value) != Some(value) {
                self.emit(param, EditPhase::Change, value);
            }
        }
    }

    /// Ends every open gesture, so the app closes the undo step it opened for it.
    fn close_gestures(&self) {
        let open: Vec<u32> = lock(&self.gestures).drain().collect();
        for param in open {
            let value = lock(&self.known).get(&param).copied().unwrap_or(0.0);
            self.emit(param, EditPhase::End, value);
        }
    }
}

/// The unit and its parameters.
struct Instance {
    unit: Retained<AUAudioUnit>,
    params: Vec<(u32, Retained<AUParameter>)>,
    /// The observer's token, which also marks the host's own writes as not to be reported.
    token: *mut c_void,
}

// SAFETY: `AUAudioUnit` and its parameter tree may be used from any thread; the calls that must
// run on the plugin main thread are sent there by the owner.
unsafe impl Send for Instance {}
// SAFETY: as above.
unsafe impl Sync for Instance {}

impl Instance {
    fn param(&self, id: u32) -> Option<&AUParameter> {
        self.params
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, param)| &**param)
    }

    /// The values the unit holds now.
    fn values(&self) -> HashMap<u32, f64> {
        self.params
            .iter()
            // SAFETY: a plain property of a parameter of a live unit.
            .map(|(id, param)| (*id, f64::from(unsafe { param.value() })))
            .collect()
    }

    fn addresses(&self) -> Vec<(u32, u64)> {
        self.params
            .iter()
            // SAFETY: as above.
            .map(|(id, param)| (*id, unsafe { param.address() }))
            .collect()
    }

    fn observe(&mut self, shared: &Arc<Shared>) {
        // SAFETY: a plain query of a live unit.
        let Some(tree) = (unsafe { self.unit.parameterTree() }) else {
            return;
        };
        let addresses = self.addresses();
        let shared = Arc::clone(shared);
        let observer = RcBlock::new(
            move |count: isize, events: NonNull<AUParameterAutomationEvent>| {
                let count = usize::try_from(count).unwrap_or(0);
                // SAFETY: the tree passes `count` events.
                let events = unsafe { std::slice::from_raw_parts(events.as_ptr(), count) };
                for event in events {
                    let address = event.address;
                    if let Some(&(id, _)) = addresses.iter().find(|(_, known)| *known == address) {
                        shared.report(id, event.eventType, f64::from(event.value));
                    }
                }
            },
        );
        // SAFETY: the tree copies the block.
        self.token = unsafe {
            tree.tokenByAddingParameterAutomationObserver(std::ptr::from_ref(&*observer).cast_mut())
        };
    }

    fn release(&self) {
        if !self.token.is_null()
            // SAFETY: a plain query of a live unit.
            && let Some(tree) = unsafe { self.unit.parameterTree() }
        {
            // SAFETY: the token this tree gave out.
            unsafe { tree.removeParameterObserver(self.token) };
        }
        // SAFETY: the audio side is gone, so nothing renders.
        unsafe { self.unit.deallocateRenderResources() };
    }
}

/// A new instance on its way from the main thread to the caller.
struct Created {
    instance: Instance,
    side: AudioSide,
    latency: u32,
}

// SAFETY: see `Instance` and `AudioSide`.
unsafe impl Send for Created {}

/// One Audio Unit instance.
pub struct AuPlugin {
    key: u64,
    info: PluginInfo,
    executor: Arc<dyn MainThreadExecutor>,
    instance: Mutex<Option<Arc<Instance>>>,
    slot: Slot,
    shared: Arc<Shared>,
    /// The values this host set, by parameter id.
    applied: Mutex<HashMap<u32, f64>>,
    editor_open: Arc<AtomicBool>,
    latency: Arc<AtomicU32>,
    releases: Arc<Releases>,
    /// (sample rate, max block) the unit is activated for.
    config: Mutex<(u32, usize)>,
    /// Cleared while `configure` activates for `config` and left so when that fails: the same
    /// pair is then tried again instead of being taken for done.
    configured: AtomicBool,
}

fn create_instance(
    id: ComponentId,
    instrument: bool,
    sample_rate: u32,
    max_block: usize,
    state: Option<Vec<u8>>,
    shared: &Arc<Shared>,
) -> Result<Created, String> {
    let unit = unit::instantiate(id)?;
    if let Some(state) = &state {
        // A state the unit cannot read leaves it at its defaults; not fatal.
        let _ = unit::load_state(&unit, state);
    }
    let channels = unit::activate(&unit, sample_rate, max_block, instrument)?;
    let latency = unit::latency_frames(&unit, sample_rate);
    let mut instance = Instance {
        params: unit::parameters(&unit),
        unit,
        token: std::ptr::null_mut(),
    };
    *lock(&shared.known) = instance.values();
    instance.observe(shared);
    let side = AudioSide::new(
        instance.unit.clone(),
        channels,
        max_block,
        instance.addresses(),
    )?;
    Ok(Created {
        instance,
        side,
        latency,
    })
}

impl AuPlugin {
    /// Creates and activates the unit `info` describes, restoring `state` when given.
    pub fn create(
        executor: Arc<dyn MainThreadExecutor>,
        info: PluginInfo,
        sample_rate: u32,
        max_block: usize,
        state: Option<Vec<u8>>,
    ) -> Result<Arc<Self>, PluginError> {
        let id = ComponentId::parse(&info.id).ok_or_else(|| {
            PluginError::Plugin(format!("not an Audio Unit identifier: {}", info.id))
        })?;
        let instrument = info.instrument;
        let shared = Arc::new(Shared::default());
        let observed = Arc::clone(&shared);
        // A caller that gives up drops the answer, and with it the instance.
        let created = executor::call(executor.as_ref(), move || {
            create_instance(id, instrument, sample_rate, max_block, state, &observed)
        })?
        .map_err(PluginError::Plugin)?;
        let slot = Arc::new(Mutex::new(Some(created.side)));
        // macOS allocates a mutex on its first lock: do that here, not on the audio thread.
        drop(lock(&slot));
        Ok(Arc::new(Self {
            key: NEXT_KEY.fetch_add(1, Ordering::Relaxed),
            info,
            executor,
            instance: Mutex::new(Some(Arc::new(created.instance))),
            slot,
            shared,
            applied: Mutex::new(HashMap::new()),
            editor_open: Arc::new(AtomicBool::new(false)),
            latency: Arc::new(AtomicU32::new(created.latency)),
            releases: Releases::new(),
            config: Mutex::new((sample_rate, max_block)),
            configured: AtomicBool::new(true),
        }))
    }

    fn instance(&self) -> Result<Arc<Instance>, PluginError> {
        lock(&self.instance).clone().ok_or(PluginError::Destroyed)
    }

    /// Runs `work` with the instance on the plugin main thread.
    fn call<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Instance) -> T + Send + 'static,
    ) -> Result<T, PluginError> {
        let instance = self.instance()?;
        Ok(executor::call(self.executor.as_ref(), move || {
            work(&instance)
        })?)
    }

    fn au_processor(&self, parameters: usize, generation: u64) -> Box<AuProcessor> {
        Box::new(AuProcessor {
            slot: Arc::clone(&self.slot),
            latency: Arc::clone(&self.latency),
            instrument: self.info.instrument,
            pending: Pending::new(parameters),
            releases: Arc::clone(&self.releases),
            generation,
        })
    }

    fn close_window(&self) {
        if !self.editor_open.swap(false, Ordering::AcqRel) {
            return;
        }
        let key = self.key;
        let _ = executor::call(self.executor.as_ref(), move || {
            let editor = EDITORS.with(|editors| editors.borrow_mut().remove(&key));
            drop(editor);
        });
        self.shared.close_gestures();
    }
}

impl HostedPlugin for AuPlugin {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn processor(&self) -> Box<dyn PluginProcessor> {
        self.au_processor(0, self.releases.generation())
    }

    fn automation_processor(
        &self,
        automated: &[u32],
        lanes: &[u32],
        params: &BTreeMap<u32, f64>,
    ) -> Box<dyn PluginProcessor> {
        lock(&self.shared.lanes).clone_from(&lanes.to_vec());
        if automated.is_empty() && self.releases.idle() {
            return self.processor();
        }
        let mut applied = lock(&self.applied);
        let generation = self.releases.begin(automated, lanes, |id| {
            let param = self.info.param(id).filter(|param| !param.read_only)?;
            let value = params
                .get(&id)
                .map_or(param.default, |value| param.clamp(*value));
            applied.insert(id, value);
            lock(&self.shared.known).insert(id, f64::from(value as f32));
            Some(value)
        });
        self.au_processor(automated.len(), generation)
    }

    fn latency_frames(&self) -> u32 {
        self.latency.load(Ordering::Relaxed)
    }

    fn set_params(&self, params: &BTreeMap<u32, f64>) -> usize {
        let mut applied = lock(&self.applied);
        let mut changes = Vec::new();
        for param in &self.info.params {
            if param.read_only {
                continue;
            }
            let wanted = match params.get(&param.id) {
                Some(value) => param.clamp(*value),
                // Set before, unset now: back to the default.
                None if applied.contains_key(&param.id) => param.default,
                None => continue,
            };
            if applied.get(&param.id) != Some(&wanted) {
                applied.insert(param.id, wanted);
                changes.push((param.id, wanted as f32));
            }
        }
        // Unset parameters that are back at their default need no memory.
        applied.retain(|id, value| {
            params.contains_key(id) || self.info.param(*id).is_none_or(|p| p.default != *value)
        });
        drop(applied);
        if changes.is_empty() {
            return 0;
        }
        let queued = changes.len();
        {
            let mut known = lock(&self.shared.known);
            for &(id, value) in &changes {
                known.insert(id, f64::from(value));
            }
        }
        let _ = self.call(move |instance| {
            for (id, value) in changes {
                if let Some(param) = instance.param(id) {
                    // SAFETY: a parameter of a live unit; the token is its tree's.
                    unsafe { param.setValue_originator(value, instance.token) };
                }
            }
        });
        queued
    }

    fn param_value(&self, id: u32) -> Result<Option<f64>, PluginError> {
        self.call(move |instance| {
            instance
                .param(id)
                // SAFETY: a plain property of a parameter of a live unit.
                .map(|param| f64::from(unsafe { param.value() }))
        })
    }

    fn save_state(&self) -> Result<Vec<u8>, PluginError> {
        self.call(|instance| unit::save_state(&instance.unit))?
            .map_err(PluginError::Plugin)
    }

    fn load_state(&self, state: &[u8]) -> Result<(), PluginError> {
        let state = state.to_vec();
        let shared = Arc::clone(&self.shared);
        self.call(move |instance| {
            unit::load_state(&instance.unit, &state)?;
            // The values the state brought are not edits.
            *lock(&shared.known) = instance.values();
            Ok(())
        })?
        .map_err(PluginError::Plugin)
    }

    fn service(&self) -> Requests {
        let Ok(instance) = self.instance() else {
            return Requests::default();
        };
        if self.editor_open.load(Ordering::Acquire) {
            let key = self.key;
            let open = executor::call(self.executor.as_ref(), move || {
                EDITORS.with(|editors| editors.borrow().get(&key).is_some_and(Editor::poll))
            });
            if open == Ok(false) {
                self.close_window();
            }
        }
        let rate = lock(&self.config).0;
        let latency = unit::latency_frames(&instance.unit, rate);
        Requests {
            latency_changed: self.latency.swap(latency, Ordering::AcqRel) != latency,
            ..Requests::default()
        }
    }

    fn configure(&self, sample_rate: u32, max_block: usize) -> Result<(), PluginError> {
        {
            let mut config = lock(&self.config);
            if *config == (sample_rate, max_block) && self.configured.load(Ordering::Acquire) {
                return Ok(());
            }
            *config = (sample_rate, max_block);
            self.configured.store(false, Ordering::Release);
        }
        let slot = Arc::clone(&self.slot);
        let latency = Arc::clone(&self.latency);
        let instrument = self.info.instrument;
        let done = self
            .call(move |instance| {
                let mut side = lock(&slot);
                *side = None;
                let channels = unit::activate(&instance.unit, sample_rate, max_block, instrument)?;
                *side = Some(AudioSide::new(
                    instance.unit.clone(),
                    channels,
                    max_block,
                    instance.addresses(),
                )?);
                drop(side);
                latency.store(
                    unit::latency_frames(&instance.unit, sample_rate),
                    Ordering::Release,
                );
                Ok(())
            })?
            .map_err(PluginError::Plugin);
        self.configured.store(done.is_ok(), Ordering::Release);
        done
    }

    fn note_applied(&self, param: u32, value: f64) {
        lock(&self.applied).insert(param, value);
    }

    fn set_edit_sink(&self, sink: EditSink) {
        *lock(&self.shared.sink) = Some(sink);
    }

    fn open_editor(&self) -> Result<(), PluginError> {
        let key = self.key;
        let title = self.info.name.clone();
        self.call(move |instance| {
            let shown = EDITORS.with(|editors| editors.borrow().get(&key).map(Editor::show));
            if shown.is_none() {
                // Made outside the borrow: opening runs the run loop.
                let editor = Editor::open(&instance.unit, &title)?;
                EDITORS.with(|editors| editors.borrow_mut().insert(key, editor));
            }
            Ok(())
        })?
        .map_err(PluginError::Plugin)?;
        self.editor_open.store(true, Ordering::Release);
        Ok(())
    }

    fn close_editor(&self) {
        self.close_window();
    }

    fn editor_open(&self) -> bool {
        self.editor_open.load(Ordering::Acquire)
    }

    fn editor_size(&self) -> Option<(u32, u32)> {
        let key = self.key;
        executor::call(self.executor.as_ref(), move || {
            EDITORS.with(|editors| editors.borrow().get(&key).map(Editor::size))
        })
        .ok()
        .flatten()
    }

    fn destroy(&self) {
        self.close_window();
        let Some(instance) = lock(&self.instance).take() else {
            return;
        };
        // Waits for a block in progress; processors that remain find nothing.
        let side = lock(&self.slot).take();
        self.shared.close_gestures();
        let _ = executor::call(self.executor.as_ref(), move || {
            drop(side);
            instance.release();
        });
    }
}
