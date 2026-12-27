//! [`DeviceNode`]: an `ow-dsp` [`Device`] as a stereo graph node.
//!
//! Instruments and effects share this one node. An *instrument* node has no audio inputs; its
//! events come from the track's [`MidiClipPlayer`], which runs inside the node because graph
//! edges carry audio only. An *effect* node has two inputs (left and right of the signal before
//! it in the chain) and no player. Either way the node has two outputs, and the device processes
//! stereo in place: the node copies the inputs (or silence) into two preallocated buffers, runs
//! the device and copies the result out, so a device never sees the graph's buffer types. Non-finite
//! input samples are replaced with silence on the way in, so one bad sample cannot poison an
//! effect's filter or feedback memory.
//!
//! Sidechain. An effect built with [`DeviceNode::keyed_effect`] (a built-in whose
//! [`DeviceInfo::sidechain`] is set, with a source strip in the model) has two more inputs: 2 and
//! 3 are the left and right of the key signal, copied into their own preallocated buffers and
//! handed to [`Device::process_sidechain`]. The graph aligns every input of a node, so the key is
//! delay-compensated against the main signal like any other edge.
//!
//! Live MIDI input. An instrument built with [`DeviceNode::with_live_input`] also plays the
//! notes a person plays: the plan hands it each input message ([`Node::on_live_midi`]) with the
//! frame of the coming block it belongs to, and it merges them with the clip events in frame
//! order. They sound while its [`LiveGate`] is open (the track is armed, or monitoring is on) and
//! a note that is still held when the gate closes is released. Everything is preallocated, so
//! this adds no allocation or lock to the audio thread.
//!
//! Tempo. Before the device's first block, and whenever the tempo at the block start (from the
//! timeline's tempo map at the transport position) or the playing state changes, the node calls
//! [`Device::set_transport`] between two `process` calls. Offline renders and exports run the
//! same node, so synced timing follows the project tempo there too.
//!
//! Readouts. A node built [`with_readout`](DeviceNode::with_readout) copies the device's
//! [`Device::readout`] into a preallocated buffer after every block and publishes it into its
//! [`Readout`] slot (see [`crate::readout`]). It also tells the device whether to analyse at
//! all ([`Device::set_analysis`]): only for [`WANTED_SECONDS`] of audio after a reader last asked
//! (the slot's request counter changed), off before the first request.
//!
//! Parameters are fixed when the node is built from the model's device; `Node::set_param`
//! forwards a live value (clamped to the descriptor's range) for callers that want to change one
//! without a recompile.
//!
//! Automation. A node built [`with_automation`](DeviceNode::with_automation) renders its block
//! in sub-blocks of at most [`DEVICE_GRAIN`] frames, also cut at every breakpoint of its lanes
//! and at every jump of the position (a loop wrap), and before each sub-block sets every
//! automated parameter to its lane's value (or the held live value) at the sub-block's first
//! frame, clamped to the descriptor's range. Events are handed to the sub-block they fall in
//! with their offsets rebased. The device sees nothing but `set_param` and shorter `process`
//! calls, so `ow-dsp` stays free of engine and app types (see [`crate::automation`]).
//!
//! A hosted third-party plugin is a device too (`ow_plugin_host::PluginDevice`), so it runs in
//! the same node, built with [`DeviceNode::hosted_instrument`] or [`DeviceNode::hosted_effect`].
//! It has no static descriptor, and its live parameter edits do not pass through the node: they
//! go through the plugin instance's own queue, which survives the recompile that replaces this
//! node.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ow_dsp::{Device, DeviceInfo, Event, EventKind};

use crate::automation::{AutoParam, DEVICE_GRAIN};
use crate::clips::midi::MidiClipPlayer;
use crate::graph::{MidiMessage, Node, ProcessContext};
use crate::readout::{Readout, WANTED_SECONDS};

/// Most note events one block can carry into a device; more are dropped.
pub const MAX_EVENTS_PER_BLOCK: usize = 4096;

/// Most live events one block holds for a device.
///
/// Note-ons and controller changes stop at [`LIVE_SOFT_LIMIT`]; the rest is reserved for
/// note-offs, which are never dropped: a block holds at most `LIVE_SOFT_LIMIT` note-ons, so at
/// most that many offs plus the 128 keys held from earlier blocks, 128 deferred offs due now,
/// and 128 offs of a gate closing, all below this size.
const MAX_LIVE_EVENTS: usize = 1024;

/// Live note-ons and controller changes are accepted while fewer than this many events wait.
const LIVE_SOFT_LIMIT: usize = 512;

/// When an instrument plays live MIDI input.
#[derive(Debug, Clone)]
pub enum LiveGate {
    /// Always.
    Always,
    /// While the flag is set (the track is armed for recording).
    Armed(Arc<AtomicBool>),
}

impl LiveGate {
    fn is_open(&self) -> bool {
        match self {
            Self::Always => true,
            Self::Armed(flag) => flag.load(Ordering::Relaxed),
        }
    }
}

/// A built-in device running as a node.
pub struct DeviceNode {
    /// The built-in device's descriptor; `None` for a hosted plugin.
    info: Option<&'static DeviceInfo>,
    device: Box<dyn Device>,
    player: Option<MidiClipPlayer>,
    inputs: usize,
    left: Vec<f32>,
    right: Vec<f32>,
    /// The key signal of a keyed effect (inputs 2 and 3); empty otherwise.
    key_left: Vec<f32>,
    key_right: Vec<f32>,
    events: Vec<Event>,
    /// Keyed copies of `events` for the allocation-free sort.
    sort_scratch: Vec<(u64, Event)>,
    live: Option<LiveGate>,
    live_events: Vec<Event>,
    /// Keys the live input holds down.
    live_held: [bool; 128],
    live_held_count: u32,
    /// The live input has sent a sustain pedal down that no lift has followed.
    live_pedal: bool,
    /// Keys whose live note-off arrived on the frame of their own note-on: the off is sent at
    /// frame 0 of the next block, so the note sounds for a moment instead of sticking.
    live_deferred: [bool; 128],
    /// Deferred offs that were set in an earlier block and go out in this one.
    live_due: [bool; 128],
    /// Automated parameters by parameter id.
    automation: Vec<(u32, AutoParam)>,
    /// The events of one sub-block, rebased.
    sub_events: Vec<Event>,
    /// The tempo and playing state last given to the device; `None` before the first block.
    transport_sent: Option<(f64, bool)>,
    /// Where the device's readout is published, with the buffer it is copied into.
    readout: Option<(Arc<Readout>, Vec<f32>)>,
    /// The slot's request counter last seen, frames since it changed, and the analysis state
    /// last given to the device (`None` before the first block).
    wanted: (u32, u64, Option<bool>),
}

impl DeviceNode {
    /// An instrument node: no audio inputs, notes from `player`.
    pub fn instrument(
        info: &'static DeviceInfo,
        device: Box<dyn Device>,
        player: MidiClipPlayer,
    ) -> Self {
        Self::build(Some(info), device, Some(player), 0)
    }

    /// An effect node: stereo in, stereo out, no events.
    pub fn effect(info: &'static DeviceInfo, device: Box<dyn Device>) -> Self {
        Self::build(Some(info), device, None, 2)
    }

    /// An effect node with a sidechain: stereo main input (0, 1), stereo key input (2, 3), stereo
    /// out. The device receives the key through [`Device::process_sidechain`].
    pub fn keyed_effect(info: &'static DeviceInfo, device: Box<dyn Device>) -> Self {
        Self::build(Some(info), device, None, 4)
    }

    /// An instrument node over a hosted plugin: no audio inputs, notes from `player`.
    pub fn hosted_instrument(device: Box<dyn Device>, player: MidiClipPlayer) -> Self {
        Self::build(None, device, Some(player), 0)
    }

    /// An effect node over a hosted plugin: stereo in, stereo out.
    pub fn hosted_effect(device: Box<dyn Device>) -> Self {
        Self::build(None, device, None, 2)
    }

    fn build(
        info: Option<&'static DeviceInfo>,
        device: Box<dyn Device>,
        player: Option<MidiClipPlayer>,
        inputs: usize,
    ) -> Self {
        Self {
            info,
            device,
            player,
            inputs,
            left: Vec::new(),
            right: Vec::new(),
            key_left: Vec::new(),
            key_right: Vec::new(),
            events: Vec::new(),
            sort_scratch: Vec::new(),
            live: None,
            live_events: Vec::new(),
            live_held: [false; 128],
            live_held_count: 0,
            live_pedal: false,
            live_deferred: [false; 128],
            live_due: [false; 128],
            automation: Vec::new(),
            sub_events: Vec::new(),
            transport_sent: None,
            readout: None,
            wanted: (0, u64::MAX, None),
        }
    }

    /// Publishes the device's readout into `slot` after every block (allocates the copy
    /// buffer here, on the control thread).
    pub fn with_readout(mut self, slot: Arc<Readout>) -> Self {
        let buffer = vec![0.0; slot.len()];
        // Requests made before this node existed (a recompile) do not count again.
        self.wanted = (slot.requests(), u64::MAX, None);
        self.readout = Some((slot, buffer));
        self
    }

    /// Switches the device's analysis on while someone reads its readout (see the module docs).
    fn send_analysis(&mut self, frames: usize, sample_rate: u32) {
        let Some((slot, _)) = &self.readout else {
            return;
        };
        let requests = slot.requests();
        let (seen, since, sent) = &mut self.wanted;
        if requests != *seen {
            *seen = requests;
            *since = 0;
        }
        let active = (*since as f64) < WANTED_SECONDS * f64::from(sample_rate);
        *since = since.saturating_add(frames as u64);
        if *sent != Some(active) {
            *sent = Some(active);
            self.device.set_analysis(active);
        }
    }

    /// Tells the device the tempo at the block start and whether the transport plays, when
    /// either changed since the last block (and before the first one).
    fn send_transport(&mut self, ctx: &ProcessContext<'_>) {
        let playing = ctx.transport.playing;
        let timeline = ctx.timing.timeline();
        let beat = timeline.sample_to_beat(ctx.transport.position, ctx.sample_rate);
        let tempo = timeline.tempo().bpm_at(beat);
        if self.transport_sent != Some((tempo, playing)) {
            self.transport_sent = Some((tempo, playing));
            self.device.set_transport(tempo, playing);
        }
    }

    /// Makes the node follow automation for these parameters (by parameter id).
    pub fn with_automation(mut self, params: Vec<(u32, AutoParam)>) -> Self {
        self.automation = params;
        self
    }

    /// Runs the device over block frames `range` of the prepared buffers, with the block's
    /// events (or, for a sub-block, the rebased ones in `sub_events`).
    fn render(&mut self, range: std::ops::Range<usize>, keyed: bool, sub: bool) {
        let events = if sub { &self.sub_events } else { &self.events };
        let audio = &mut [
            &mut self.left[range.clone()],
            &mut self.right[range.clone()],
        ];
        if keyed {
            self.device.process_sidechain(
                audio,
                &[&self.key_left[range.clone()], &self.key_right[range]],
                events,
            );
        } else {
            self.device.process(audio, events);
        }
    }

    /// Makes an instrument node play live MIDI input while `gate` is open.
    pub fn with_live_input(mut self, gate: LiveGate) -> Self {
        self.live = Some(gate);
        self
    }

    /// The gate is closed for this block. Live events accepted earlier in the cycle, while it
    /// was open, are moot: everything but note-offs is dropped (a note-on or a pedal-down at
    /// frame 50 would otherwise sort after the release at frame 0 and leave its note or the
    /// pedal stuck). A pending pedal event means the device's pedal may be down, so the release
    /// always ends with a lift at frame 0.
    fn close_live_gate(&mut self) {
        if self
            .live_events
            .iter()
            .any(|event| matches!(event.kind, EventKind::ControlChange { controller: 64, .. }))
        {
            self.live_pedal = true;
        }
        self.live_events
            .retain(|event| matches!(event.kind, EventKind::NoteOff { .. }));
        if self.live_held_count > 0 || self.live_pedal {
            self.release_live();
        }
    }

    /// Releases every key the live input holds, and lifts a forwarded sustain pedal, at frame 0.
    fn release_live(&mut self) {
        if self.live_pedal {
            self.live_pedal = false;
            if self.live_events.len() < MAX_LIVE_EVENTS {
                self.live_events.push(Event::control_change(0, 64, 0));
            }
        }
        for key in 0..128_u8 {
            if self.live_held[usize::from(key)] {
                self.live_held[usize::from(key)] = false;
                if self.live_events.len() < MAX_LIVE_EVENTS {
                    self.live_events.push(Event::note_off(0, key));
                }
            }
        }
        self.live_held_count = 0;
    }
}

/// Orders events by frame, in place and without allocating: at one frame control changes and
/// note-offs come first, in arrival order (so a pedal lift, the note-offs of a locate and the
/// pedal-down chased after them stay in that order, and a pedal down then up at one frame ends
/// up), then note-ons (so a key retriggers); note-ons are fixed by key and velocity, so their
/// order never depends on arrival.
///
/// `scratch` holds a keyed copy of the events; the node's is as large as its event buffer. Should
/// it be smaller than `events` (it never is for the node) the surplus is trimmed first, as
/// [`trim_events`] does, rather than panicking. The sort is `O(n log n)`.
pub fn order_events(events: &mut Vec<Event>, scratch: &mut Vec<(u64, Event)>) {
    let excess = events.len().saturating_sub(scratch.capacity());
    trim_events(events, excess);
    scratch.clear();
    for (index, event) in events.iter().enumerate() {
        // Key bits: offset (32), class (2: control or off, on), then arrival or key and velocity.
        let (class, low) = match event.kind {
            EventKind::ControlChange { .. } | EventKind::NoteOff { .. } => {
                (0_u64, index as u64 & 0x3FFF_FFFF)
            }
            EventKind::NoteOn { key, velocity } => (1, u64::from(key) << 8 | u64::from(velocity)),
        };
        scratch.push((u64::from(event.offset) << 32 | class << 30 | low, *event));
    }
    scratch.sort_unstable_by_key(|(key, _)| *key);
    for (slot, (_, event)) in events.iter_mut().zip(scratch.iter()) {
        *slot = *event;
    }
}

/// Removes `excess` events from the tail, allocation-free: first note-ons and controller
/// changes (latest first), then, only if that is not enough, note-offs, so a trimmed block never
/// leaves a sounding note without its release.
pub fn trim_events(events: &mut Vec<Event>, excess: usize) {
    let mut remaining = excess.min(events.len());
    for pass in 0..2 {
        if remaining == 0 {
            break;
        }
        let len = events.len();
        let mut write = len;
        for read in (0..len).rev() {
            let event = events[read];
            let droppable = pass == 1 || !matches!(event.kind, EventKind::NoteOff { .. });
            if remaining > 0 && droppable {
                remaining -= 1;
            } else {
                write -= 1;
                events[write] = event;
            }
        }
        events.drain(..write);
    }
}

impl Node for DeviceNode {
    fn name(&self) -> &'static str {
        "device"
    }

    fn input_channels(&self) -> usize {
        self.inputs
    }

    fn output_channels(&self) -> usize {
        2
    }

    /// The device's own latency, so delay compensation lines its path up with the others. It is
    /// read when a graph is compiled, from the device built with the model's parameters.
    fn latency_samples(&self) -> u32 {
        self.device.latency_frames()
    }

    fn prepare(&mut self, sample_rate: u32, max_block: usize) {
        self.left = vec![0.0; max_block];
        self.right = vec![0.0; max_block];
        if self.inputs == 4 {
            self.key_left = vec![0.0; max_block];
            self.key_right = vec![0.0; max_block];
        }
        self.events = Vec::with_capacity(MAX_EVENTS_PER_BLOCK);
        self.sort_scratch = Vec::with_capacity(self.events.capacity());
        if !self.automation.is_empty() {
            self.sub_events = Vec::with_capacity(MAX_EVENTS_PER_BLOCK + MAX_LIVE_EVENTS);
        }
        self.live_events = Vec::with_capacity(MAX_LIVE_EVENTS);
        self.device.prepare(sample_rate as f32, max_block);
    }

    fn accepts_live_midi(&self) -> bool {
        self.live.is_some()
    }

    fn on_live_midi(&mut self, offset: u32, message: MidiMessage) {
        let Some(gate) = &self.live else {
            return;
        };
        let open = gate.is_open();
        let key = message.data1 & 0x7F;
        match message.status & 0xF0 {
            0x90 if message.data2 > 0 => {
                if open && self.live_events.len() < LIVE_SOFT_LIMIT {
                    if !self.live_held[usize::from(key)] {
                        self.live_held[usize::from(key)] = true;
                        self.live_held_count += 1;
                    }
                    self.live_events
                        .push(Event::note_on(offset, key, message.data2));
                }
            }
            // A note-off always passes for a key the input holds, gate or not.
            0x80 | 0x90 if self.live_held[usize::from(key)] => {
                self.live_held[usize::from(key)] = false;
                self.live_held_count -= 1;
                let same_frame = self.live_events.iter().any(|e| {
                    e.offset >= offset
                        && matches!(e.kind, EventKind::NoteOn { key: k, .. } if k == key)
                });
                if same_frame {
                    self.live_deferred[usize::from(key)] = true;
                } else if self.live_events.len() < MAX_LIVE_EVENTS {
                    self.live_events.push(Event::note_off(offset, key));
                }
            }
            // A control change (mod wheel, pedal) plays while the gate is open; a pedal lift
            // always passes so a pedal held when the gate closed cannot stick.
            0xB0 => {
                let value = message.data2 & 0x7F;
                // A lift of a pedal this input holds down is a state change that must get through
                // (even with the gate closed or the soft limit reached); any other CC is not.
                let lift = key == 64 && value < 64 && self.live_pedal;
                let room = if lift {
                    MAX_LIVE_EVENTS
                } else {
                    LIVE_SOFT_LIMIT
                };
                if (open || lift) && self.live_events.len() < room {
                    if key == 64 {
                        self.live_pedal = value >= 64;
                    }
                    self.live_events
                        .push(Event::control_change(offset, key, value));
                }
            }
            _ => {}
        }
    }

    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        let frames = ctx.frames;
        self.send_transport(ctx);
        self.send_analysis(frames, ctx.sample_rate);
        self.events.clear();
        if let Some(player) = &mut self.player {
            player.generate(&ctx.timing, &mut self.events);
        }
        // Ordering contract: offs that fell due from an earlier block are pushed here, before
        // the merge and sort below, so at frame 0 they come before any note-on of the same key.
        for key in 0..128_u8 {
            if self.live_due[usize::from(key)] && self.live_events.len() < MAX_LIVE_EVENTS {
                self.live_events.push(Event::note_off(0, key));
            }
        }
        // What was deferred while this block was being prepared is due in the next one.
        self.live_due = self.live_deferred;
        self.live_deferred = [false; 128];
        // The gate is read once per block.
        if self.live.as_ref().is_some_and(|gate| !gate.is_open()) {
            self.close_live_gate();
        }
        if !self.live_events.is_empty() {
            // Live events always fit: if the clip events leave too little room, the tail of the
            // block's clip events gives way, note-ons and controllers before note-offs.
            let needed = self.events.len() + self.live_events.len();
            let excess = needed.saturating_sub(self.events.capacity());
            trim_events(&mut self.events, excess);
            for event in self.live_events.drain(..) {
                if self.events.len() < self.events.capacity() {
                    self.events.push(event);
                }
            }
            order_events(&mut self.events, &mut self.sort_scratch);
        }
        // A NaN or infinity would stay in an effect's feedback state for good, so a non-finite
        // input sample reaches the device as silence.
        let finite = |s: &f32| if s.is_finite() { *s } else { 0.0 };
        if self.inputs >= 2 {
            for (dst, src) in self.left[..frames].iter_mut().zip(ctx.inputs.channel(0)) {
                *dst = finite(src);
            }
            for (dst, src) in self.right[..frames].iter_mut().zip(ctx.inputs.channel(1)) {
                *dst = finite(src);
            }
        } else {
            self.left[..frames].fill(0.0);
            self.right[..frames].fill(0.0);
        }
        let keyed = self.inputs == 4;
        if keyed {
            for (dst, src) in self.key_left[..frames]
                .iter_mut()
                .zip(ctx.inputs.channel(2))
            {
                *dst = finite(src);
            }
            for (dst, src) in self.key_right[..frames]
                .iter_mut()
                .zip(ctx.inputs.channel(3))
            {
                *dst = finite(src);
            }
        }
        if self.automation.is_empty() {
            self.render(0..frames, keyed, false);
        } else {
            let mut start = 0;
            let mut next_event = 0;
            while start < frames {
                let mut end = (start + DEVICE_GRAIN).min(frames);
                for (id, param) in &mut self.automation {
                    let (value, run) = param.value_for_sub_block(&ctx.timing, start, end - start);
                    end = end.min(start + run);
                    if let Some(value) = value {
                        let value = match self.info.and_then(|info| info.param(*id)) {
                            Some(descriptor) => descriptor.clamp(value),
                            None => value,
                        };
                        self.device.set_param(*id, value);
                    }
                }
                self.sub_events.clear();
                while let Some(event) = self.events.get(next_event)
                    && (event.offset as usize) < end
                {
                    if self.sub_events.len() < self.sub_events.capacity() {
                        self.sub_events.push(Event {
                            offset: (event.offset as usize).saturating_sub(start) as u32,
                            kind: event.kind,
                        });
                    }
                    next_event += 1;
                }
                self.render(start..end, keyed, true);
                start = end;
            }
        }
        ctx.outputs
            .channel_mut(0)
            .copy_from_slice(&self.left[..frames]);
        ctx.outputs
            .channel_mut(1)
            .copy_from_slice(&self.right[..frames]);
        if let Some((slot, buffer)) = &mut self.readout {
            self.device.readout(buffer);
            slot.publish(buffer);
        }
    }

    fn set_param(&mut self, param: u32, value: f32) {
        if let Some(descriptor) = self.info.and_then(|info| info.param(param)) {
            self.device
                .set_param(param, descriptor.clamp(f64::from(value)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    struct Silent;

    impl ow_dsp::Device for Silent {
        fn prepare(&mut self, _rate: f32, _max_block: usize) {}
        fn set_param(&mut self, _id: u32, _value: f64) {}
        fn reset(&mut self) {}
        fn process(&mut self, _audio: &mut [&mut [f32]; 2], _events: &[Event]) {}
    }

    static SILENT_INFO: DeviceInfo =
        DeviceInfo::new("test.silent", "Silent", true, &[], || Box::new(Silent));

    /// An armed live instrument node, and the flag that arms it.
    fn live_node() -> (DeviceNode, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(true));
        let mut node =
            DeviceNode::instrument(&SILENT_INFO, Box::new(Silent), MidiClipPlayer::new(vec![]))
                .with_live_input(LiveGate::Armed(Arc::clone(&flag)));
        node.prepare(48_000, 64);
        (node, flag)
    }

    fn message(status: u8, data1: u8, data2: u8) -> MidiMessage {
        MidiMessage {
            status,
            data1,
            data2,
        }
    }

    /// The pedal value the device ends up with after the node orders its pending live events.
    fn final_pedal(node: &mut DeviceNode) -> Option<u8> {
        let mut events = std::mem::take(&mut node.live_events);
        order_events(&mut events, &mut Vec::with_capacity(64));
        events.iter().rev().find_map(|e| match e.kind {
            EventKind::ControlChange {
                controller: 64,
                value,
            } => Some(value),
            _ => None,
        })
    }

    #[test]
    fn a_pedal_down_accepted_before_the_gate_closed_is_lifted() {
        use std::sync::atomic::Ordering;
        let (mut node, flag) = live_node();
        node.on_live_midi(50, message(0xB0, 64, 127));
        node.on_live_midi(60, message(0x90, 61, 90));
        flag.store(false, Ordering::Relaxed);
        node.close_live_gate();
        assert_eq!(final_pedal(&mut node), Some(0), "the pedal ends up");
        assert!(!node.live_pedal);
        // The note-on is gone and nothing is held.
        assert!(node.live_events.is_empty() && node.live_held_count == 0);
    }

    #[test]
    fn a_pedal_down_from_an_earlier_block_that_lifts_this_cycle_ends_up() {
        use std::sync::atomic::Ordering;
        let (mut node, flag) = live_node();
        node.on_live_midi(10, message(0xB0, 64, 127));
        node.live_events.clear(); // that block was delivered: the device's pedal is down
        node.on_live_midi(30, message(0xB0, 64, 0)); // lifted in this cycle, not yet delivered
        flag.store(false, Ordering::Relaxed);
        node.close_live_gate();
        assert_eq!(final_pedal(&mut node), Some(0));
    }

    #[test]
    fn a_gate_that_closes_with_a_pedal_held_and_no_events_pending_lifts_it() {
        use std::sync::atomic::Ordering;
        let (mut node, flag) = live_node();
        node.on_live_midi(10, message(0xB0, 64, 127));
        node.live_events.clear();
        flag.store(false, Ordering::Relaxed);
        node.close_live_gate();
        assert_eq!(final_pedal(&mut node), Some(0));
    }

    #[test]
    fn trimming_drops_note_ons_and_controllers_before_note_offs() {
        let mut events = vec![
            Event::note_on(1, 60, 100),
            Event::note_off(2, 60),
            Event::control_change(3, 1, 5),
            Event::note_on(4, 62, 100),
            Event::note_off(5, 62),
        ];
        // Two to drop: the latest note-on and the controller before it go; both offs stay.
        trim_events(&mut events, 2);
        assert_eq!(
            events,
            [
                Event::note_on(1, 60, 100),
                Event::note_off(2, 60),
                Event::note_off(5, 62),
            ]
        );
        // More than there are note-ons and controllers: offs go, latest first.
        trim_events(&mut events, 2);
        assert_eq!(events, [Event::note_off(2, 60)]);
        trim_events(&mut events, 10);
        assert!(events.is_empty());
    }

    #[test]
    fn an_undersized_scratch_trims_instead_of_panicking() {
        let mut events = vec![
            Event::note_on(1, 60, 100),
            Event::note_off(2, 60),
            Event::note_on(3, 61, 100),
        ];
        let mut scratch = Vec::with_capacity(2);
        let cap = scratch.capacity();
        order_events(&mut events, &mut scratch);
        assert_eq!(events.len(), 3.min(cap));
        assert!(events.contains(&Event::note_off(2, 60)));
    }

    fn cc(offset: u32, controller: u8, value: u8) -> Event {
        Event::control_change(offset, controller, value)
    }

    #[test]
    fn same_frame_control_changes_keep_their_arrival_order() {
        // Pedal down then up at one frame stays down-then-up, however the values compare.
        let mut events = vec![cc(10, 64, 127), cc(10, 64, 0)];
        order_events(&mut events, &mut Vec::with_capacity(16));
        assert_eq!(events, [cc(10, 64, 127), cc(10, 64, 0)]);
        let mut events = vec![cc(10, 64, 0), cc(10, 64, 127)];
        order_events(&mut events, &mut Vec::with_capacity(16));
        assert_eq!(events, [cc(10, 64, 0), cc(10, 64, 127)]);
        // Repeated CC1 at one frame: the last arrival stays last.
        let mut events = vec![cc(5, 1, 100), cc(5, 1, 20), cc(5, 1, 60)];
        order_events(&mut events, &mut Vec::with_capacity(16));
        assert_eq!(events, [cc(5, 1, 100), cc(5, 1, 20), cc(5, 1, 60)]);
    }

    #[test]
    fn a_frame_orders_control_changes_and_note_offs_by_arrival_then_note_ons() {
        let mut events = vec![
            Event::note_on(7, 60, 100),
            Event::note_off(7, 60),
            cc(7, 64, 127),
            Event::note_on(3, 61, 90),
            Event::note_on(7, 59, 80),
        ];
        order_events(&mut events, &mut Vec::with_capacity(16));
        assert_eq!(
            events,
            [
                Event::note_on(3, 61, 90),
                Event::note_off(7, 60),
                cc(7, 64, 127),
                Event::note_on(7, 59, 80),
                Event::note_on(7, 60, 100),
            ]
        );
    }

    #[test]
    fn a_release_then_a_chased_pedal_down_keeps_that_order_at_one_frame() {
        // What the clip player sends at a loop wrap: lift, note-offs, then the chased pedal.
        let mut events = vec![
            Event::note_on(0, 72, 90), // a live note-on in the same block
            cc(0, 64, 0),
            Event::note_off(0, 60),
            Event::note_off(0, 64),
            cc(0, 64, 127),
        ];
        order_events(&mut events, &mut Vec::with_capacity(16));
        assert_eq!(
            events,
            [
                cc(0, 64, 0),
                Event::note_off(0, 60),
                Event::note_off(0, 64),
                cc(0, 64, 127),
                Event::note_on(0, 72, 90),
            ]
        );
    }

    /// Records what the node tells it about analysis.
    struct Meter(Arc<std::sync::Mutex<Vec<bool>>>);

    impl ow_dsp::Device for Meter {
        fn prepare(&mut self, _rate: f32, _max_block: usize) {}
        fn set_param(&mut self, _id: u32, _value: f64) {}
        fn reset(&mut self) {}
        fn process(&mut self, _audio: &mut [&mut [f32]; 2], _events: &[Event]) {}
        fn set_analysis(&mut self, active: bool) {
            self.0.lock().unwrap().push(active);
        }
    }

    static METER_INFO: DeviceInfo =
        DeviceInfo::new("test.meter", "Meter", false, &[], || Box::new(Silent)).with_readout(2);

    #[test]
    fn a_device_analyses_only_for_a_second_after_its_readout_was_read() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let slot = Arc::new(Readout::new("test.meter", 2));
        let mut node = DeviceNode::effect(&METER_INFO, Box::new(Meter(Arc::clone(&calls))))
            .with_readout(Arc::clone(&slot));
        // Nobody asked: off, told once.
        node.send_analysis(512, 48_000);
        node.send_analysis(512, 48_000);
        assert_eq!(*calls.lock().unwrap(), [false]);
        // A read turns it on for 48 000 frames of audio.
        slot.request();
        for _ in 0..94 {
            node.send_analysis(512, 48_000);
        }
        assert_eq!(*calls.lock().unwrap(), [false, true]);
        node.send_analysis(512, 48_000);
        assert_eq!(
            *calls.lock().unwrap(),
            [false, true, false],
            "expired after a second"
        );
        // A request made before a recompile does not switch the new node on.
        let mut rebuilt = DeviceNode::effect(&METER_INFO, Box::new(Meter(Arc::clone(&calls))))
            .with_readout(Arc::clone(&slot));
        rebuilt.send_analysis(512, 48_000);
        assert_eq!(calls.lock().unwrap().last(), Some(&false));
    }
}
