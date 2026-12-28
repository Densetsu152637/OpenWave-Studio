//! CLAP lets a plugin change its latency only while it is being activated. A parameter that
//! changes the latency has to ask the host for a restart and report the new value there.

use std::cell::Cell;

use nice_plug::context::process::SendEventError;
use nice_plug::params::InternalParamMut;
use nice_plug::prelude::*;
use ow_plugins::params::Control;
use ow_plugins::{EXPORTS, OwPlugin};

const FRAMES: usize = 64;

/// What the plugin told the host.
struct Host {
    api: PluginApi,
    transport: Transport,
    reported: Cell<Option<u32>>,
    restarts: Cell<u32>,
}

impl Host {
    fn new(api: PluginApi) -> Self {
        Self {
            api,
            transport: Transport::new(48_000.0),
            reported: Cell::new(None),
            restarts: Cell::new(0),
        }
    }
}

impl<const K: usize> ProcessContext<OwPlugin<K>> for Host {
    fn plugin_api(&self) -> PluginApi {
        self.api
    }
    fn execute_background(&self, _task: ()) {}
    fn execute_gui(&self, _task: ()) {}
    fn transport(&self) -> &Transport {
        &self.transport
    }
    fn next_event(&mut self) -> Option<NoteEvent<()>> {
        None
    }
    fn try_send_event(
        &mut self,
        _event: NoteEvent<()>,
    ) -> Result<(), (NoteEvent<()>, SendEventError)> {
        Ok(())
    }
    fn set_latency_samples(&self, samples: u32) {
        self.reported.set(Some(samples));
    }
    fn request_restart(&self) {
        self.restarts.set(self.restarts.get() + 1);
    }
    fn set_current_voice_capacity(&self, _capacity: u32) {}
}

impl<const K: usize> ActivateContext<OwPlugin<K>> for Host {
    fn plugin_api(&self) -> PluginApi {
        self.api
    }
    fn execute(&self, _task: ()) {}
    fn set_latency_samples(&self, samples: u32) {
        self.reported.set(Some(samples));
    }
    fn set_current_voice_capacity(&self, _capacity: u32) {}
}

/// Activates and answers the latency reported there.
fn activate<const K: usize>(plugin: &mut OwPlugin<K>, api: PluginApi) -> u32 {
    let config = BufferConfig {
        sample_rate: 48_000.0,
        min_buffer_size: None,
        max_buffer_size: FRAMES as u32,
        process_mode: ProcessMode::Realtime,
    };
    let mut host = Host::new(api);
    assert!(plugin.activate(&OwPlugin::<K>::AUDIO_IO_LAYOUTS[0], &config, &mut host));
    plugin.reset();
    host.reported.get().expect("activation reports the latency")
}

fn process<const K: usize>(plugin: &mut OwPlugin<K>, host: &mut Host) {
    let (mut left, mut right) = ([0.0_f32; FRAMES], [0.0_f32; FRAMES]);
    let mut buffer = Buffer::default();
    let (l, r) = (&mut left[..], &mut right[..]);
    // SAFETY: both slices have `FRAMES` samples and outlive the buffer.
    unsafe {
        buffer.set_slices(FRAMES, move |slices| {
            slices.push(l);
            slices.push(r);
        });
    }
    let mut aux = AuxiliaryBuffers {
        inputs: &mut [],
        outputs: &mut [],
    };
    plugin.process(&mut buffer, &mut aux, host);
}

/// Sets every parameter to one end of its range.
fn set_all<const K: usize>(plugin: &OwPlugin<K>, travel: f32) {
    for control in &plugin.parameters().controls {
        // SAFETY: nothing else touches the parameters.
        unsafe {
            match control {
                Control::Float(param) => {
                    param._internal_set_plain_value(param.as_ptr().preview_plain(travel));
                }
                Control::Choice(param) => {
                    let end = param.as_ptr().preview_plain(travel);
                    param._internal_set_plain_value(end as i32);
                }
            }
        }
    }
}

/// Moves the parameters while active; true when that changed the plugin's latency.
fn check<const K: usize>(api: PluginApi) -> bool {
    let name = EXPORTS[K].name;
    let mut plugin = OwPlugin::<K>::default();
    let mut changed = false;
    let mut latency = activate(&mut plugin, api);
    for travel in [1.0, 0.0] {
        set_all(&plugin, travel);
        let mut host = Host::new(api);
        process(&mut plugin, &mut host);
        process(&mut plugin, &mut host);
        let (reported, restarts) = (host.reported.get(), host.restarts.get());
        let next = activate(&mut plugin, api);
        if api == PluginApi::Clap {
            assert_eq!(reported, None, "{name}: latency reported while processing");
            assert_eq!(restarts, u32::from(next != latency), "{name}: restarts");
        } else {
            // VST3 announces the change itself and then restarts the plugin.
            assert_eq!(reported, (next != latency).then_some(next), "{name}");
            assert_eq!(restarts, 0, "{name}: restarts");
        }
        changed |= next != latency;
        latency = next;
    }
    changed
}

macro_rules! check_all {
    ($api:expr, $($k:literal)+) => {{
        assert_eq!([$($k),+].len(), EXPORTS.len(), "a plugin is not tested");
        [$(check::<$k>($api)),+].into_iter().filter(|changed| *changed).count()
    }};
}

#[test]
fn a_latency_change_while_active_waits_for_activation() {
    for api in [PluginApi::Clap, PluginApi::Vst3] {
        let changed = check_all!(api, 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16);
        // At least the limiter and the gate have a lookahead.
        assert!(changed >= 2, "only {changed} plugins changed their latency");
    }
}
