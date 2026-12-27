//! [`HostedPlugin`]: one plugin instance, whatever its format, as the rest of the app sees it.
//!
//! The split follows the threads. A [`HostedPlugin`] is the control-side object: it is owned by
//! the [`PluginCache`](crate::PluginCache), answers main-thread questions (state, parameter
//! values) through the [`MainThreadExecutor`](crate::MainThreadExecutor) and queues parameter
//! edits. Its [`PluginProcessor`] is the audio-thread side: the engine's device node owns one
//! and calls [`process`](PluginProcessor::process) once per block. Both sides share the same
//! plugin instance, which is why a recompile (a new node) does not re-instantiate anything.
//!
//! CLAP implements both in [`crate::clap`] and VST3 in [`crate::vst3`].

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ow_dsp::Event;

use crate::executor::ExecutorError;
use crate::info::PluginInfo;

/// Why a plugin operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginError {
    /// The main thread could not run the call.
    Executor(ExecutorError),
    /// The plugin or the format layer refused or failed, with a reason.
    Plugin(String),
    /// The plugin was already released.
    Destroyed,
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Executor(error) => error.fmt(f),
            Self::Plugin(message) => f.write_str(message),
            Self::Destroyed => f.write_str("the plugin instance was released"),
        }
    }
}

impl std::error::Error for PluginError {}

impl From<ExecutorError> for PluginError {
    fn from(error: ExecutorError) -> Self {
        Self::Executor(error)
    }
}

/// Where a parameter change made in the plugin's own editor is in its gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditPhase {
    /// The user took hold of the control (VST3 `beginEdit`, CLAP gesture begin).
    Begin,
    /// The value changed.
    Change,
    /// The user let go.
    End,
}

/// A parameter change made in the plugin's own editor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorEdit {
    /// The plugin's parameter id.
    pub param: u32,
    /// Where it is in the gesture.
    pub phase: EditPhase,
    /// The parameter's plain value (the current one for [`EditPhase::Begin`] and
    /// [`EditPhase::End`]).
    pub value: f64,
}

/// Receives the parameter changes made in a plugin's editor. Called on whatever thread the
/// plugin reports them (the plugin main thread, or the thread that calls
/// [`HostedPlugin::service`]), so it must not block on anything the main thread holds: the app's
/// sink hands them to another thread.
pub type EditSink = Arc<dyn Fn(EditorEdit) + Send + Sync>;

/// Longest latency a plugin may report, in seconds of audio: more is a plugin gone wrong (or a
/// hostile one) and would make delay compensation allocate absurd delay lines.
pub const MAX_LATENCY_SECONDS: u32 = 10;

/// `frames` limited to [`MAX_LATENCY_SECONDS`] at `sample_rate`.
pub fn clamp_latency(frames: u32, sample_rate: u32) -> u32 {
    frames.min(sample_rate.saturating_mul(MAX_LATENCY_SECONDS))
}

/// Things a plugin asked the host for since the last [`HostedPlugin::service`] call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Requests {
    /// The plugin's latency changed (already re-read); the graph must be recompiled for delay
    /// compensation to follow.
    pub latency_changed: bool,
    /// The plugin's state changed on its own (an editor gesture, a preset load).
    pub state_dirty: bool,
    /// The plugin's parameter list or values changed on its own.
    pub params_rescanned: bool,
}

impl Requests {
    /// True when anything was requested.
    pub fn any(&self) -> bool {
        self.latency_changed || self.state_dirty || self.params_rescanned
    }
}

/// The audio-thread half of a hosted plugin. Owned by one device node at a time.
pub trait PluginProcessor: Send {
    /// Renders one block in place: `audio` holds the plugin's input (ignored by instruments) on
    /// entry and its output on return. Both slices have the same length. Realtime: no allocation
    /// of this crate's own, no blocking; the plugin's internals are the plugin's business.
    fn process(&mut self, audio: &mut [&mut [f32]; 2], events: &[Event]);

    /// Sets parameter `id` to the plain `value` at the first frame of the next
    /// [`process`](Self::process) call. This is how automation reaches a plugin: the engine renders in
    /// short sub-blocks and sets the lane's value before each. Realtime. Only the ids the
    /// processor was made for ([`HostedPlugin::automation_processor`]) are taken.
    fn set_param(&mut self, id: u32, value: f64);

    /// Forgets sounding notes and tails.
    fn reset(&mut self);

    /// Frames by which the plugin delays its output, as last reported.
    fn latency_frames(&self) -> u32;
}

/// One plugin instance.
pub trait HostedPlugin: Send + Sync {
    /// What the scanner learned about the plugin.
    fn info(&self) -> &PluginInfo;

    /// A processor for a device node, sharing this instance. Any number may exist over time (one
    /// per compile) but only the node in the live plan processes.
    fn processor(&self) -> Box<dyn PluginProcessor>;

    /// Like [`processor`](Self::processor), for a node whose automation sets the parameters
    /// `automated`; `lanes` are those of them that a playing lane drives. A parameter whose lane
    /// the node before played, or that it automated and this one does not, goes back once, if no
    /// lane drives it, to the value in `params` (the model's), or to its default when the model
    /// holds none. The new processor sends that
    /// with its first block, after the node it replaces has stopped. Call it on a control
    /// thread.
    fn automation_processor(
        &self,
        automated: &[u32],
        lanes: &[u32],
        params: &BTreeMap<u32, f64>,
    ) -> Box<dyn PluginProcessor>;

    /// The latency the plugin currently reports, in frames.
    fn latency_frames(&self) -> u32;

    /// Brings the instance's parameters in line with `params` (the model's values by plugin
    /// parameter id): every parameter that differs from what was last sent is queued as a
    /// parameter event for the next block, with no re-instantiation. A parameter that was set
    /// before and is now missing returns to its default. Returns how many events were queued.
    /// A CLAP instance takes no main-thread call here (the edits go through a lock-free queue); a
    /// VST3 instance converts plain values to normalised ones through its controller, which is a
    /// main-thread call.
    fn set_params(&self, params: &BTreeMap<u32, f64>) -> usize;

    /// The plugin's own current value of parameter `id` (a main-thread call).
    fn param_value(&self, id: u32) -> Result<Option<f64>, PluginError>;

    /// Serialises the plugin's state (a main-thread call).
    fn save_state(&self) -> Result<Vec<u8>, PluginError>;

    /// Restores a state written by [`save_state`](Self::save_state) (a main-thread call).
    fn load_state(&self, state: &[u8]) -> Result<(), PluginError>;

    /// Serves what the plugin asked of the host (main-thread callbacks, latency re-reads) and
    /// reports it.
    fn service(&self) -> Requests;

    /// Makes the instance ready for `sample_rate` and blocks of up to `max_block` frames
    /// (re-activating it when they changed). Cheap when nothing changed.
    fn configure(&self, sample_rate: u32, max_block: usize) -> Result<(), PluginError>;

    /// Records that the model now holds `value` (plain) for parameter `param`, so the next
    /// [`set_params`](Self::set_params) with that value sends nothing. The app calls it when it
    /// applies a change that came from the plugin's own editor, just before the edit; recording
    /// it earlier (when the plugin reported it) let older values of a gesture, still waiting to
    /// be applied, travel back to the plugin.
    fn note_applied(&self, param: u32, value: f64);

    /// Sets where parameter changes made in the plugin's editor go (replacing an earlier sink).
    /// The values arrive as plain values, the same as `set_params` takes. Changes the host
    /// itself makes through [`set_params`](Self::set_params) are never reported back.
    fn set_edit_sink(&self, sink: EditSink);

    /// Opens the plugin's editor in a window OpenWave creates, or brings it forward when it is
    /// open (a main-thread call). Fails when the plugin has no editor or the platform cannot
    /// show one ([`crate::editor::AVAILABLE`]).
    fn open_editor(&self) -> Result<(), PluginError>;

    /// Closes the editor window and releases the plugin's editor (a main-thread call).
    /// Idempotent; also what removing the device or closing the project does.
    fn close_editor(&self);

    /// True while the editor window is open.
    fn editor_open(&self) -> bool;

    /// The editor window's client size in pixels, when it is open (a main-thread call).
    fn editor_size(&self) -> Option<(u32, u32)>;

    /// Deactivates and destroys the instance. Idempotent. Processors that outlive it output
    /// silence (effects pass their input through).
    fn destroy(&self);
}

// ---------------------------------------------------------------------------------------------
// Automation

/// The automation values a processor has been given for its next block. Preallocated for the
/// parameters of its node, so setting one never allocates.
#[derive(Debug, Default)]
pub(crate) struct Pending {
    values: Vec<(u32, f64)>,
}

impl Pending {
    pub(crate) fn new(parameters: usize) -> Self {
        Self {
            values: Vec::with_capacity(parameters),
        }
    }

    /// The latest value of a parameter wins.
    pub(crate) fn set(&mut self, id: u32, value: f64) {
        if let Some(entry) = self.values.iter_mut().find(|(known, _)| *known == id) {
            entry.1 = value;
        } else if self.values.len() < self.values.capacity() {
            self.values.push((id, value));
        }
    }

    /// Hands every value to `send` and forgets it.
    pub(crate) fn drain(&mut self, mut send: impl FnMut(u32, f64)) {
        for (id, value) in self.values.drain(..) {
            send(id, value);
        }
    }
}

#[derive(Debug, Default)]
struct Released {
    /// Counts the nodes that changed what is automated; only the newest node sends.
    generation: u64,
    /// The parameters the newest node automates.
    automated: Vec<u32>,
    /// Those of `automated` that a playing lane drives.
    lanes: Vec<u32>,
    /// Values (as the format's processor takes them) still to be sent back to the plugin.
    waiting: Vec<(u32, f64)>,
}

/// Parameters that automation has let go of, on their way back to the plugin. Shared by one
/// instance's control side and its processors. They travel with the newest node's processor
/// rather than through the edit queue: the node being replaced still drains that queue and
/// would write its last automation value over them.
#[derive(Debug, Default)]
pub(crate) struct Releases {
    state: Mutex<Released>,
    waiting: AtomicBool,
}

impl Releases {
    pub(crate) fn new() -> Arc<Self> {
        let releases = Arc::new(Self::default());
        // macOS allocates a mutex on its first lock: do that here, not on the audio thread.
        drop(releases.state.lock());
        releases
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Released> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The generation a processor made now belongs to.
    pub(crate) fn generation(&self) -> u64 {
        self.lock().generation
    }

    /// True when a node that automates nothing changes nothing.
    pub(crate) fn idle(&self) -> bool {
        self.lock().automated.is_empty()
    }

    /// Notes what a new node automates (`automated`, of which lanes drive `lanes`) and returns
    /// its generation. `wanted` gives the value to send back for a parameter that has no lane
    /// now and, in the node before, either had one or was automated and is not any more. A
    /// live slot that stays without a lane releases nothing.
    pub(crate) fn begin(
        &self,
        automated: &[u32],
        lanes: &[u32],
        mut wanted: impl FnMut(u32) -> Option<f64>,
    ) -> u64 {
        let mut state = self.lock();
        let Released {
            generation,
            automated: before,
            lanes: driven,
            waiting,
        } = &mut *state;
        waiting.retain(|(id, _)| !lanes.contains(id));
        let let_go = before
            .iter()
            .filter(|id| !lanes.contains(id) && (driven.contains(id) || !automated.contains(id)));
        for &id in let_go {
            if let Some(value) = wanted(id) {
                waiting.retain(|(known, _)| *known != id);
                waiting.push((id, value));
            }
        }
        before.clear();
        before.extend_from_slice(automated);
        driven.clear();
        driven.extend_from_slice(lanes);
        *generation += 1;
        self.waiting.store(!waiting.is_empty(), Ordering::Release);
        *generation
    }

    /// The audio thread of the processor of `generation` takes what waits. It never blocks: a
    /// held lock leaves the values for the next block.
    pub(crate) fn take(&self, generation: u64, mut send: impl FnMut(u32, f64)) {
        if !self.waiting.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut state) = self.state.try_lock() else {
            return;
        };
        if state.generation != generation {
            return;
        }
        for (id, value) in state.waiting.drain(..) {
            send(id, value);
        }
        self.waiting.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::Releases;

    fn taken(releases: &Releases, generation: u64) -> Vec<(u32, f64)> {
        let mut sent = Vec::new();
        releases.take(generation, |id, value| sent.push((id, value)));
        sent
    }

    #[test]
    fn a_parameter_is_released_once_when_its_lane_goes_and_its_slot_stays() {
        let releases = Releases::new();
        releases.begin(&[7], &[7], |_| Some(0.5));

        let released = releases.begin(&[7], &[], |_| Some(0.5));
        assert_eq!(taken(&releases, released), [(7, 0.5)]);

        // The slot outlives the lane: a recompile must not send the value again.
        let recompiled = releases.begin(&[7], &[], |_| Some(0.5));
        assert_eq!(taken(&releases, recompiled), []);

        // The slot goes too: the parameter is no longer automated, so it returns once more.
        let gone = releases.begin(&[], &[], |_| Some(0.25));
        assert_eq!(taken(&releases, gone), [(7, 0.25)]);
        let after = releases.begin(&[], &[], |_| Some(0.25));
        assert_eq!(taken(&releases, after), []);
    }
}
