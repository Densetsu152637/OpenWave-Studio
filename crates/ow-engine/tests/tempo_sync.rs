//! Tempo plumbing (stage 20b): the engine tells every device the project tempo at the block
//! start and whether the transport plays (`Device::set_transport`), so a synced delay repeats on
//! the project's beat in live cycles, offline renders and exports alike.

use ow_dsp::effects::delay;
use ow_engine::graph::nodes::MasterNode;
use ow_engine::{
    DeviceNode, Graph, MAX_BLOCK, Message, Node, OfflineRenderer, ProcessContext, Timeline,
    TransportCommand,
};
use ow_model::time::{TempoMap, TempoPoint, TimeSignatureMap};

const RATE: u32 = 48_000;

/// A stereo impulse of 1.0 at the first frame, then silence.
struct Impulse {
    fired: bool,
}

impl Node for Impulse {
    fn name(&self) -> &'static str {
        "impulse"
    }
    fn input_channels(&self) -> usize {
        0
    }
    fn output_channels(&self) -> usize {
        2
    }
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        for channel in 0..2 {
            let out = ctx.outputs.channel_mut(channel);
            out.fill(0.0);
            if !self.fired {
                out[0] = 1.0;
            }
        }
        self.fired = true;
    }
}

/// Frames at which the left output is louder than `threshold`, after an impulse through a
/// fully wet, single-repeat delay synced to `note` (an index into `delay::NOTES`), rendered with
/// `tempo` as the project tempo map.
fn repeats(tempo: TempoMap, note: usize, frames: usize, block: usize) -> Vec<usize> {
    let info = ow_dsp::find(delay::KIND).unwrap();
    let mut device = info.create(RATE as f32, MAX_BLOCK);
    device.set_param(delay::PARAM_MODE, 1.0);
    device.set_param(delay::PARAM_NOTE, note as f64);
    device.set_param(delay::PARAM_FEEDBACK, 0.0);
    device.set_param(delay::PARAM_MIX, 100.0);
    let mut graph = Graph::new();
    let source = graph.add_node(Box::new(Impulse { fired: false }));
    let effect = graph.add_node(Box::new(DeviceNode::effect(info, device)));
    let master = graph.add_node(Box::new(MasterNode::new()));
    for channel in 0..2 {
        graph.connect(source, channel, effect, channel).unwrap();
        graph.connect(effect, channel, master, channel).unwrap();
    }
    graph.set_master(master).unwrap();
    let mut renderer = OfflineRenderer::new(graph.compile(RATE, MAX_BLOCK).unwrap(), 2);
    assert!(
        renderer
            .link()
            .swap_timeline(Timeline::new(tempo, TimeSignatureMap::default()))
            .is_ok()
    );
    assert!(renderer.send(Message::Transport(TransportCommand::Play)));
    let out = renderer.render(frames, block);
    out.chunks(2)
        .enumerate()
        .filter(|(_, frame)| frame[0].abs() > 0.1)
        .map(|(index, _)| index)
        .collect()
}

#[test]
fn a_synced_delay_repeats_on_the_project_tempo() {
    // A quarter note (NOTES[10]) is 0.5 s at 120 BPM, 0.6 s at 100 and 0.375 s at 160.
    for (bpm, expected) in [(120.0, 24_000), (100.0, 28_800), (160.0, 18_000)] {
        for block in [64, 512, 1000] {
            let hits = repeats(TempoMap::constant(bpm).unwrap(), 10, 40_000, block);
            assert_eq!(
                hits.len(),
                1,
                "{bpm} BPM, block {block}: one repeat, {hits:?}"
            );
            assert!(
                hits[0].abs_diff(expected) <= 1,
                "{bpm} BPM, block {block}: repeat at {}, wanted {expected}",
                hits[0]
            );
        }
    }
}

#[test]
fn a_synced_delay_takes_the_tempo_at_the_block_start_from_the_tempo_map() {
    // The map starts at 90 BPM and jumps to 180 from beat 64 on; the impulse at frame 0 hears
    // 90 BPM: an eighth note (NOTES[7]) is 1/3 s.
    let map = TempoMap::new(vec![
        TempoPoint::constant(0.0, 90.0),
        TempoPoint::constant(64.0, 180.0),
    ])
    .unwrap();
    let hits = repeats(map, 7, 24_000, 256);
    assert_eq!(hits, vec![16_000]);
}
