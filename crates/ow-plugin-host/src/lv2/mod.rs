//! LV2 hosting on `livi` over `lilv` (Linux).
//!
//! An LV2 instance has no thread of its own: it may be created, saved and restored from any
//! thread, as long as none of that overlaps `run`. So the instance and its buffers sit behind
//! one mutex ([`Slot`]) that the audio thread only ever `try_lock`s (a failed attempt, which
//! means the control side is saving, restoring or replacing the instance, outputs the input
//! unchanged, or silence for an instrument). No plugin UI is shown; the app's generic device
//! panel edits the control ports.
//!
//! Control ports are the parameters, MIDI reaches the plugin as atoms, state is the Turtle text
//! of the LV2 State extension (control values and properties), and a port that reports latency
//! feeds delay compensation.

mod describe;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use livi::event::LV2AtomSequence;
use livi::{EmptyPortConnections, Features, Instance, Plugin, PortIndex, World};
use ow_dsp::{Event, EventKind};

pub use describe::describe_bundle;
use describe::{Ports, features, guarded, load, ports};

use crate::edits::{Edit, EditSender};
use crate::hosted::{
    EditSink, HostedPlugin, Pending, PluginError, PluginProcessor, Releases, Requests,
    clamp_latency,
};
use crate::info::PluginInfo;

/// Parameter values the queue between control and audio thread holds before they wait.
const EDIT_QUEUE: usize = 1024;
/// Bytes of one atom port's buffer: room for some hundreds of MIDI events per block.
const ATOM_CAPACITY: usize = 16 * 1024;
/// The URI a saved state is written under.
const STATE_URI: &str = "urn:openwave-studio:state";
/// Largest saved state that is parsed.
const MAX_STATE: usize = 16 << 20;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn failed(message: impl Into<String>) -> PluginError {
    PluginError::Plugin(message.into())
}

/// An instance with every buffer its ports need.
struct Audio {
    // First, so it is dropped before the world its metadata lives in.
    instance: Instance,
    features: Arc<Features>,
    /// Port index of each parameter id.
    controls: Arc<Vec<(u32, usize, f64)>>,
    latency_port: Option<usize>,
    midi_input: Option<usize>,
    midi: u32,
    audio_in: Vec<Vec<f32>>,
    audio_out: Vec<Vec<f32>>,
    atom_in: Vec<LV2AtomSequence>,
    atom_out: Vec<LV2AtomSequence>,
    cv_in: Vec<Vec<f32>>,
    cv_out: Vec<Vec<f32>>,
    max_block: usize,
    sample_rate: u32,
    _plugin: Plugin,
    world: World,
}

impl Audio {
    /// A new instance of `plugin`, restoring `state` when given one.
    fn new(
        world: World,
        plugin: Plugin,
        ports: &Ports,
        sample_rate: u32,
        max_block: usize,
        state: Option<&[u8]>,
    ) -> Result<Self, String> {
        let max_block = max_block.max(1);
        let features = features(&world, max_block)?;
        // SAFETY: the plugin is the user's own installed native code, which hosting runs by
        // design; the scanner loaded and ran it in a child process first. `sample_rate` is the
        // engine's, finite and positive.
        #[allow(unsafe_code)]
        let instance = unsafe { plugin.instantiate(Arc::clone(&features), f64::from(sample_rate)) }
            .map_err(|error| format!("the plugin could not be instantiated: {error:?}"))?;
        let counts = *plugin.port_counts();
        let buffers = |count: usize| vec![vec![0.0_f32; max_block]; count];
        let atoms = |count: usize| {
            (0..count)
                .map(|_| LV2AtomSequence::new(&features, ATOM_CAPACITY))
                .collect::<Vec<_>>()
        };
        let mut audio = Self {
            instance,
            controls: Arc::new(ports.controls.clone()),
            latency_port: ports.latency,
            midi_input: ports.midi_input,
            midi: features.midi_urid(),
            audio_in: buffers(counts.audio_inputs),
            audio_out: buffers(counts.audio_outputs),
            atom_in: atoms(counts.atom_sequence_inputs),
            atom_out: atoms(counts.atom_sequence_outputs),
            cv_in: buffers(counts.cv_inputs),
            cv_out: buffers(counts.cv_outputs),
            features,
            max_block,
            sample_rate,
            _plugin: plugin,
            world,
        };
        // `livi` starts a port that declares no `lv2:default` at 0, which may be out of its
        // bounds: give every control the default the host shows. A state restores over this.
        for &(_, index, default) in &ports.controls {
            audio
                .instance
                .set_control_input(PortIndex(index), default as f32);
        }
        if let Some(state) = state {
            audio.restore(state)?;
        }
        Ok(audio)
    }

    fn set_control(&mut self, id: u32, value: f64) {
        if let Some(&(_, index, _)) = self.controls.iter().find(|control| control.0 == id) {
            self.instance
                .set_control_input(PortIndex(index), value as f32);
        }
    }

    fn control(&self, id: u32) -> Option<f64> {
        let &(_, index, _) = self.controls.iter().find(|control| control.0 == id)?;
        self.instance.control_input(PortIndex(index)).map(f64::from)
    }

    /// The latency the plugin's port held after its last block.
    fn latency(&self) -> u32 {
        let frames = self
            .latency_port
            .and_then(|port| self.instance.control_output(PortIndex(port)))
            .filter(|frames| frames.is_finite())
            .unwrap_or(0.0);
        // A float to integer cast saturates.
        clamp_latency(frames.round().max(0.0) as u32, self.sample_rate)
    }

    /// The latency after one block of what is in the input buffers: the port only holds a value
    /// once the plugin has run. `None` when the plugin could not run.
    fn probe(&mut self) -> Option<u32> {
        let frames = self.max_block.min(512);
        self.run(frames).then(|| self.latency())
    }

    /// Runs `frames` (at most `max_block`) with what is in the input buffers.
    fn run(&mut self, frames: usize) -> bool {
        let Self {
            instance,
            audio_in,
            audio_out,
            atom_in,
            atom_out,
            cv_in,
            cv_out,
            ..
        } = self;
        let ports = EmptyPortConnections::new()
            .with_audio_inputs(audio_in.iter().map(|buffer| &buffer[..frames]))
            .with_audio_outputs(audio_out.iter_mut().map(|buffer| &mut buffer[..frames]))
            .with_atom_sequence_inputs(atom_in.iter())
            .with_atom_sequence_outputs(atom_out.iter_mut())
            .with_cv_inputs(cv_in.iter().map(|buffer| &buffer[..frames]))
            .with_cv_outputs(cv_out.iter_mut().map(|buffer| &mut buffer[..frames]));
        // The plugin's own allocations are its business; the guard stays on around them.
        assert_no_alloc::permit_alloc(|| {
            // SAFETY: the buffers are the ones made for this instance's ports, each at least
            // `frames` long, the atom buffers use the instance's URID map, and the caller holds
            // the slot lock, so nothing else touches the instance during the call.
            #[allow(unsafe_code)]
            let ran = unsafe { instance.run(frames, ports) };
            ran.is_ok()
        })
    }

    fn save(&self) -> Result<Vec<u8>, String> {
        self.instance
            .state()
            .and_then(|state| state.to_string(STATE_URI))
            .map(String::into_bytes)
            .map_err(|error| format!("the plugin state could not be saved: {error:?}"))
    }

    fn restore(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() > MAX_STATE || bytes.contains(&0) {
            return Err("not an LV2 state".into());
        }
        let text = std::str::from_utf8(bytes).map_err(|_| "not an LV2 state".to_string())?;
        self.world
            .state_from_string(&self.features, text)
            .and_then(|state| self.instance.restore_state(&state))
            .map_err(|error| format!("the plugin state could not be restored: {error:?}"))
    }
}

/// Runs one silent block and reads the latency port.
fn probe_latency(
    world: &World,
    plugin: &Plugin,
    ports: &Ports,
    sample_rate: u32,
    block: usize,
) -> Result<u32, String> {
    // The instance borrows nothing from `world`, but keeps its own handles on the same data.
    let features = features(world, block)?;
    // SAFETY: as in `Audio::new`; this runs in the scanner's child process.
    #[allow(unsafe_code)]
    let mut instance = unsafe { plugin.instantiate(Arc::clone(&features), f64::from(sample_rate)) }
        .map_err(|error| format!("the plugin could not be instantiated: {error:?}"))?;
    let counts = *plugin.port_counts();
    let input = vec![0.0_f32; block];
    let mut audio_out = vec![vec![0.0_f32; block]; counts.audio_outputs];
    let atom_in: Vec<_> = (0..counts.atom_sequence_inputs)
        .map(|_| LV2AtomSequence::new(&features, ATOM_CAPACITY))
        .collect();
    let mut atom_out: Vec<_> = (0..counts.atom_sequence_outputs)
        .map(|_| LV2AtomSequence::new(&features, ATOM_CAPACITY))
        .collect();
    let mut cv_out = vec![vec![0.0_f32; block]; counts.cv_outputs];
    let connections = EmptyPortConnections::new()
        .with_audio_inputs((0..counts.audio_inputs).map(|_| input.as_slice()))
        .with_audio_outputs(audio_out.iter_mut().map(Vec::as_mut_slice))
        .with_atom_sequence_inputs(atom_in.iter())
        .with_atom_sequence_outputs(atom_out.iter_mut())
        .with_cv_inputs((0..counts.cv_inputs).map(|_| input.as_slice()))
        .with_cv_outputs(cv_out.iter_mut().map(Vec::as_mut_slice));
    // SAFETY: every port has a buffer of `block` frames and nothing else uses the instance.
    #[allow(unsafe_code)]
    let ran = unsafe { instance.run(block, connections) };
    ran.map_err(|error| format!("the plugin could not run: {error:?}"))?;
    let frames = ports
        .latency
        .and_then(|port| instance.control_output(PortIndex(port)))
        .filter(|frames| frames.is_finite())
        .unwrap_or(0.0);
    Ok(clamp_latency(frames.round().max(0.0) as u32, sample_rate))
}

/// What the control side and the processors share.
struct Slot {
    /// `None` once the instance was released.
    audio: Option<Audio>,
    edits: rtrb::Consumer<Edit>,
    /// Forget sounding notes with the next block.
    reset: bool,
}

impl Slot {
    fn apply_edits(&mut self) {
        let Some(audio) = self.audio.as_mut() else {
            return;
        };
        while let Ok(edit) = self.edits.pop() {
            audio.set_control(edit.id, edit.value);
        }
    }
}

struct Lv2Processor {
    slot: Arc<Mutex<Slot>>,
    latency: Arc<AtomicU32>,
    releases: Arc<Releases>,
    generation: u64,
    pending: Pending,
    instrument: bool,
}

impl Lv2Processor {
    fn render(&mut self, slot: &mut Slot, audio: &mut [&mut [f32]; 2], events: &[Event]) -> bool {
        slot.apply_edits();
        let reset = std::mem::take(&mut slot.reset);
        let Some(side) = slot.audio.as_mut() else {
            return false;
        };
        self.releases
            .take(self.generation, |id, value| side.set_control(id, value));
        self.pending.drain(|id, value| side.set_control(id, value));
        let [left, right] = audio;
        let total = left.len().min(right.len());
        let mut start = 0;
        while start < total {
            let frames = (total - start).min(side.max_block);
            let range = start..start + frames;
            match side.audio_in.as_mut_slice() {
                [] => {}
                [mono] => {
                    for (out, at) in mono.iter_mut().zip(range.clone()) {
                        *out = 0.5 * (left[at] + right[at]);
                    }
                }
                [first, second, ..] => {
                    first[..frames].copy_from_slice(&left[range.clone()]);
                    second[..frames].copy_from_slice(&right[range.clone()]);
                }
            }
            for atoms in &mut side.atom_in {
                atoms.clear();
            }
            if let Some(atoms) = side.midi_input.and_then(|at| side.atom_in.get_mut(at)) {
                let mut push = |time: usize, data: [u8; 3]| {
                    // A full buffer drops the newest events.
                    let _ = atoms.push_midi_event::<3>(time as i64, side.midi, &data);
                };
                if reset && start == 0 {
                    push(0, [0xB0, 120, 0]);
                    push(0, [0xB0, 123, 0]);
                }
                for event in events {
                    // Late offsets belong to the last frame of the whole block.
                    let at = (event.offset as usize).min(total - 1);
                    if !range.contains(&at) {
                        continue;
                    }
                    let data = match event.kind {
                        EventKind::NoteOn { key, velocity } => [0x90, key, velocity],
                        EventKind::NoteOff { key } => [0x80, key, 0],
                        EventKind::ControlChange { controller, value } => [0xB0, controller, value],
                    };
                    push(at - start, data);
                }
            }
            if !side.run(frames) {
                return false;
            }
            match side.audio_out.as_slice() {
                [] => {}
                [mono] => {
                    left[range.clone()].copy_from_slice(&mono[..frames]);
                    right[range].copy_from_slice(&mono[..frames]);
                }
                [first, second, ..] => {
                    left[range.clone()].copy_from_slice(&first[..frames]);
                    right[range].copy_from_slice(&second[..frames]);
                }
            }
            start += frames;
        }
        self.latency.store(side.latency(), Ordering::Release);
        true
    }
}

impl PluginProcessor for Lv2Processor {
    fn process(&mut self, audio: &mut [&mut [f32]; 2], events: &[Event]) {
        let slot = Arc::clone(&self.slot);
        let processed = match slot.try_lock() {
            Ok(mut slot) => self.render(&mut slot, audio, events),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                self.render(&mut poisoned.into_inner(), audio, events)
            }
            Err(std::sync::TryLockError::WouldBlock) => false,
        };
        if !processed && self.instrument {
            audio[0].fill(0.0);
            audio[1].fill(0.0);
        }
    }

    fn set_param(&mut self, id: u32, value: f64) {
        self.pending.set(id, value);
    }

    /// LV2 has no reset call short of re-activating: notes are stopped with MIDI "all sound
    /// off" and "all notes off"; an effect's tail rings out.
    fn reset(&mut self) {
        if let Ok(mut slot) = self.slot.try_lock() {
            slot.reset = true;
        }
    }

    fn latency_frames(&self) -> u32 {
        self.latency.load(Ordering::Acquire)
    }
}

/// An LV2 plugin instance.
pub struct Lv2Plugin {
    info: PluginInfo,
    slot: Arc<Mutex<Slot>>,
    edits: Mutex<EditSender>,
    /// The values last queued by `set_params`.
    sent: Mutex<BTreeMap<u32, f64>>,
    /// The latency after the last block, written by the audio side.
    latency: Arc<AtomicU32>,
    /// The latency last reported by `service`.
    reported: AtomicU32,
    releases: Arc<Releases>,
}

/// A world, plugin and ports for the bundle and URI the scanner recorded.
fn find(info: &PluginInfo) -> Result<(World, Plugin, Ports), PluginError> {
    let world = load(std::path::Path::new(&info.path)).map_err(failed)?;
    let plugin = world
        .plugin_by_uri(&info.id)
        .ok_or_else(|| failed(format!("{} is no longer in {}", info.id, info.path)))?;
    let (ports, _) = guarded(|| ports(&world, &plugin))
        .and_then(|described| described)
        .map_err(failed)?;
    Ok((world, plugin, ports))
}

impl Lv2Plugin {
    /// Creates the instance of `info` and restores `state`.
    pub fn create(
        info: PluginInfo,
        sample_rate: u32,
        max_block: usize,
        state: Option<Vec<u8>>,
    ) -> Result<Arc<dyn HostedPlugin>, PluginError> {
        let (world, plugin, found) = find(&info)?;
        // A state the plugin refuses must not take the device away: it starts from its
        // defaults, and the model's values still apply.
        let audio =
            Audio::new(world, plugin, &found, sample_rate, max_block, None).map_err(failed)?;
        let (producer, consumer) = rtrb::RingBuffer::new(EDIT_QUEUE);
        let mut slot = Slot {
            audio: Some(audio),
            edits: consumer,
            reset: false,
        };
        let mut latency = info.latency;
        if let Some(audio) = slot.audio.as_mut() {
            if let Some(state) = state.as_deref() {
                let _ = audio.restore(state);
            }
            latency = audio.probe().unwrap_or(latency);
        }
        Ok(Arc::new(Self {
            info,
            slot: Arc::new(Mutex::new(slot)),
            edits: Mutex::new(EditSender::new(producer)),
            sent: Mutex::new(BTreeMap::new()),
            latency: Arc::new(AtomicU32::new(latency)),
            reported: AtomicU32::new(latency),
            releases: Releases::new(),
        }))
    }

    /// The instance with every queued value applied to it.
    fn settled<T>(&self, work: impl FnOnce(&mut Audio) -> T) -> Result<T, PluginError> {
        let mut edits = lock(&self.edits);
        let mut slot = lock(&self.slot);
        loop {
            slot.apply_edits();
            edits.flush();
            if slot.edits.is_empty() || slot.audio.is_none() {
                break;
            }
        }
        slot.audio.as_mut().map(work).ok_or(PluginError::Destroyed)
    }

    fn processor_for(&self, parameters: usize, generation: u64) -> Box<dyn PluginProcessor> {
        Box::new(Lv2Processor {
            slot: Arc::clone(&self.slot),
            latency: Arc::clone(&self.latency),
            releases: Arc::clone(&self.releases),
            generation,
            pending: Pending::new(parameters),
            instrument: self.info.instrument,
        })
    }

    /// The model's value of parameter `id`, or its default.
    fn wanted(&self, id: u32, params: &BTreeMap<u32, f64>) -> Option<f64> {
        let param = self.info.param(id)?;
        Some(param.clamp(params.get(&id).copied().unwrap_or(param.default)))
    }
}

impl HostedPlugin for Lv2Plugin {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn processor(&self) -> Box<dyn PluginProcessor> {
        self.processor_for(0, self.releases.generation())
    }

    fn automation_processor(
        &self,
        automated: &[u32],
        lanes: &[u32],
        params: &BTreeMap<u32, f64>,
    ) -> Box<dyn PluginProcessor> {
        if automated.is_empty() && self.releases.idle() {
            return self.processor();
        }
        let generation = self
            .releases
            .begin(automated, lanes, |id| self.wanted(id, params));
        self.processor_for(automated.len(), generation)
    }

    fn latency_frames(&self) -> u32 {
        self.latency.load(Ordering::Acquire)
    }

    fn set_params(&self, params: &BTreeMap<u32, f64>) -> usize {
        let mut sent = lock(&self.sent);
        let mut edits = lock(&self.edits);
        let mut queued = 0;
        let gone: Vec<u32> = sent
            .keys()
            .filter(|id| !params.contains_key(id))
            .copied()
            .collect();
        for id in gone {
            sent.remove(&id);
            if let Some(value) = self.wanted(id, params) {
                edits.send(Edit { id, value });
                queued += 1;
            }
        }
        for (&id, &value) in params {
            let Some(param) = self.info.param(id) else {
                continue;
            };
            let value = param.clamp(value);
            if sent.insert(id, value) != Some(value) {
                edits.send(Edit { id, value });
                queued += 1;
            }
        }
        queued
    }

    fn param_value(&self, id: u32) -> Result<Option<f64>, PluginError> {
        self.settled(|audio| audio.control(id))
    }

    fn save_state(&self) -> Result<Vec<u8>, PluginError> {
        self.settled(|audio| audio.save())?.map_err(failed)
    }

    fn load_state(&self, state: &[u8]) -> Result<(), PluginError> {
        self.settled(|audio| audio.restore(state))?
            .map_err(failed)?;
        // The values came from the state now; `set_params` sends the model's again.
        lock(&self.sent).clear();
        Ok(())
    }

    fn service(&self) -> Requests {
        lock(&self.edits).flush();
        let now = self.latency.load(Ordering::Acquire);
        Requests {
            latency_changed: self.reported.swap(now, Ordering::AcqRel) != now,
            ..Requests::default()
        }
    }

    fn configure(&self, sample_rate: u32, max_block: usize) -> Result<(), PluginError> {
        let state = {
            let slot = lock(&self.slot);
            let audio = slot.audio.as_ref().ok_or(PluginError::Destroyed)?;
            if audio.sample_rate == sample_rate && audio.max_block == max_block.max(1) {
                return Ok(());
            }
            drop(slot);
            self.save_state()?
        };
        // The rate and the block bounds are fixed for the life of an LV2 instance.
        let (world, plugin, found) = find(&self.info)?;
        let mut audio = Audio::new(world, plugin, &found, sample_rate, max_block, Some(&state))
            .map_err(failed)?;
        let latency = audio.probe();
        let mut slot = lock(&self.slot);
        let old = slot.audio.replace(audio);
        // Under the lock, so a processor still running the old instance cannot write after it.
        if let Some(latency) = latency {
            self.latency.store(latency, Ordering::Release);
        }
        drop(slot);
        drop(old);
        Ok(())
    }

    /// Without a plugin editor nothing changes a value behind the model's back.
    fn note_applied(&self, param: u32, value: f64) {
        lock(&self.sent).insert(param, value);
    }

    fn set_edit_sink(&self, _sink: EditSink) {}

    fn open_editor(&self) -> Result<(), PluginError> {
        Err(failed("LV2 plugin editors are not supported"))
    }

    fn close_editor(&self) {}

    fn editor_open(&self) -> bool {
        false
    }

    fn editor_size(&self) -> Option<(u32, u32)> {
        None
    }

    fn destroy(&self) {
        let old = lock(&self.slot).audio.take();
        drop(old);
    }
}
