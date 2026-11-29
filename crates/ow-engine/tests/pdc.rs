//! Plugin delay compensation (plan stage 6): a 512-sample-latency branch lines up with a
//! zero-latency branch to the sample, whether the branches meet at a sum or at two channels of
//! one node, and whatever the worker count or block size.

use ow_engine::graph::nodes::{GainNode, MasterNode};
use ow_engine::{Graph, Node, OfflineRenderer, ProcessContext, RenderPlan};

const LATENCY: u32 = 512;

/// One 1.0 sample at the very start, then silence.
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
        1
    }
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        let out = ctx.outputs.channel_mut(0);
        out.fill(0.0);
        if !self.fired {
            out[0] = 1.0;
            self.fired = true;
        }
    }
}

/// A "plugin" with a lookahead: delays its input by `latency` samples and reports it.
struct Lookahead {
    line: Vec<f32>,
    position: usize,
}

impl Lookahead {
    fn new(latency: u32) -> Self {
        Self {
            line: vec![0.0; latency as usize],
            position: 0,
        }
    }
}

impl Node for Lookahead {
    fn name(&self) -> &'static str {
        "lookahead"
    }
    fn input_channels(&self) -> usize {
        1
    }
    fn output_channels(&self) -> usize {
        1
    }
    fn latency_samples(&self) -> u32 {
        self.line.len() as u32
    }
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        let input = ctx.inputs.channel(0);
        let output = ctx.outputs.channel_mut(0);
        for (out, &sample) in output.iter_mut().zip(input) {
            *out = self.line[self.position];
            self.line[self.position] = sample;
            self.position = (self.position + 1) % self.line.len();
        }
    }
}

fn impulse(graph: &mut Graph) -> ow_engine::NodeId {
    graph.add_node(Box::new(Impulse { fired: false }))
}

/// Indices of the non-zero samples of channel `channel` in an interleaved stereo render.
fn hits(out: &[f32], channel: usize) -> Vec<(usize, f32)> {
    out.chunks(2)
        .enumerate()
        .filter(|(_, frame)| frame[channel] != 0.0)
        .map(|(index, frame)| (index, frame[channel]))
        .collect()
}

/// Latent branch to the left master channel, plain branch to the right.
fn split_channels() -> RenderPlan {
    let mut graph = Graph::new();
    let source = impulse(&mut graph);
    let latent = graph.add_node(Box::new(Lookahead::new(LATENCY)));
    let plain = graph.add_node(Box::new(GainNode::new(1, 1.0)));
    let master = graph.add_node(Box::new(MasterNode::new()));
    graph.connect(source, 0, latent, 0).unwrap();
    graph.connect(source, 0, plain, 0).unwrap();
    graph.connect(latent, 0, master, 0).unwrap();
    graph.connect(plain, 0, master, 1).unwrap();
    graph.set_master(master).unwrap();
    graph.compile(48_000, 256).unwrap()
}

/// Latent and plain branches summed into the left master channel.
fn summed() -> RenderPlan {
    let mut graph = Graph::new();
    let source = impulse(&mut graph);
    let latent = graph.add_node(Box::new(Lookahead::new(LATENCY)));
    let master = graph.add_node(Box::new(MasterNode::new()));
    graph.connect(source, 0, latent, 0).unwrap();
    graph.connect(latent, 0, master, 0).unwrap();
    graph.connect(source, 0, master, 0).unwrap();
    graph.set_master(master).unwrap();
    graph.compile(48_000, 256).unwrap()
}

#[test]
fn a_512_sample_branch_aligns_with_a_zero_latency_branch_on_two_channels() {
    for (workers, block) in [(0, 128), (0, 100), (4, 128), (4, 1000)] {
        let plan = split_channels();
        assert_eq!(plan.output_latency(), LATENCY);
        let out = OfflineRenderer::with_workers(plan, 2, workers).render(2048, block);
        let label = format!("{workers} workers, block {block}");
        assert_eq!(hits(&out, 0), vec![(512, 1.0)], "{label}: latent branch");
        assert_eq!(
            hits(&out, 1),
            vec![(512, 1.0)],
            "{label}: compensated branch"
        );
    }
}

#[test]
fn a_512_sample_branch_aligns_with_a_zero_latency_branch_at_a_sum() {
    for workers in [0, 4] {
        let plan = summed();
        assert_eq!(plan.output_latency(), LATENCY);
        let out = OfflineRenderer::with_workers(plan, 2, workers).render(2048, 128);
        // Both copies of the impulse land on the same sample: one hit of 2.0, not two of 1.0.
        assert_eq!(hits(&out, 0), vec![(512, 2.0)], "{workers} workers");
    }
}

#[test]
fn chained_latencies_add_up_and_only_the_shorter_path_is_delayed() {
    let mut graph = Graph::new();
    let source = impulse(&mut graph);
    let long = graph.add_node(Box::new(Lookahead::new(LATENCY)));
    let short_a = graph.add_node(Box::new(Lookahead::new(128)));
    let short_b = graph.add_node(Box::new(Lookahead::new(128)));
    let master = graph.add_node(Box::new(MasterNode::new()));
    graph.connect(source, 0, long, 0).unwrap();
    graph.connect(source, 0, short_a, 0).unwrap();
    graph.connect(short_a, 0, short_b, 0).unwrap();
    graph.connect(long, 0, master, 0).unwrap();
    graph.connect(short_b, 0, master, 1).unwrap();
    graph.set_master(master).unwrap();
    let plan = graph.compile(48_000, 256).unwrap();
    // Five user nodes plus one 256-sample compensation delay on the short path.
    assert_eq!(plan.node_count(), 6);
    assert_eq!(plan.output_latency(), LATENCY);
    let out = OfflineRenderer::new(plan, 2).render(2048, 64);
    assert_eq!(hits(&out, 0), vec![(512, 1.0)]);
    assert_eq!(hits(&out, 1), vec![(512, 1.0)]);
}

#[test]
fn graphs_without_latency_get_no_delay_nodes() {
    let mut graph = Graph::new();
    let source = impulse(&mut graph);
    let gain = graph.add_node(Box::new(GainNode::new(1, 1.0)));
    let master = graph.add_node(Box::new(MasterNode::new()));
    graph.connect(source, 0, gain, 0).unwrap();
    graph.connect(gain, 0, master, 0).unwrap();
    graph.connect(source, 0, master, 1).unwrap();
    graph.set_master(master).unwrap();
    let plan = graph.compile(48_000, 256).unwrap();
    assert_eq!(plan.node_count(), 3);
    assert_eq!(plan.output_latency(), 0);
}

// Stage 20: the built-in lookahead effects through the project compiler. Two audio tracks play
// the same impulse; one has a lookahead effect inserted. The strips meet at the master, so the
// dry strip must be delayed by the effect's latency and both copies land on one frame.

mod lookahead_effects {
    use std::path::Path;

    use ow_dsp::effects::{gate, limiter};
    use ow_engine::{CompileContext, MAX_BLOCK, Message, OfflineRenderer, TransportCommand};
    use ow_model::{
        Clip, ClipContent, Device, DeviceId, EditCommand, Editor, MediaItem, Owned, Project, Strip,
        Track, TrackId, TrackKind,
    };

    const RATE: u32 = 48_000;
    /// Frame of the impulse in the media file.
    const AT: usize = 1_000;

    fn write_impulse(root: &Path) {
        std::fs::create_dir_all(root.join("audio")).unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(root.join("audio/click.wav"), spec).unwrap();
        for i in 0..RATE as usize {
            writer
                .write_sample(if i == AT { 0.5_f32 } else { 0.0 })
                .unwrap();
        }
        writer.finalize().unwrap();
    }

    /// Two tracks playing the click; the first has `insert` (kind and parameters).
    fn project(insert: (&str, &[(u32, f64)])) -> Project {
        let mut editor = Editor::new(Project::new("pdc"));
        let media = editor.alloc_id().unwrap();
        editor
            .apply(EditCommand::AddMedia {
                item: MediaItem {
                    id: media,
                    name: "click".into(),
                    path: "audio/click.wav".into(),
                    hash: "00".into(),
                    sample_rate: RATE,
                    channels: 1,
                    frames: u64::from(RATE),
                    tempo: None,
                    key: None,
                },
            })
            .unwrap();
        for index in 0..2 {
            let track: TrackId = editor.alloc_id().unwrap();
            let device: DeviceId = editor.alloc_id().unwrap();
            let clip = editor.alloc_id().unwrap();
            let (inserts, devices) = if index == 0 {
                (
                    vec![device],
                    vec![Device {
                        id: device,
                        kind: insert.0.into(),
                        name: insert.0.into(),
                        enabled: true,
                        params: insert.1.iter().copied().collect(),
                        state: vec![],
                        sidechain: None,
                    }],
                )
            } else {
                (vec![], vec![])
            };
            editor
                .apply(EditCommand::InsertTrack {
                    index,
                    bundle: Box::new(Owned {
                        item: Track {
                            id: track,
                            name: format!("Track {index}"),
                            color: 0,
                            kind: TrackKind::Audio,
                            strip: Strip {
                                inserts,
                                ..Strip::default()
                            },
                            instrument: None,
                            input: None,
                            monitor: Default::default(),
                        },
                        clips: vec![Clip {
                            id: clip,
                            track,
                            name: "click".into(),
                            start: 0.0,
                            length: 2.0,
                            muted: false,
                            content: ClipContent::Audio {
                                media,
                                source_offset: 0,
                                gain_db: 0.0,
                                fade_in: 0.0,
                                fade_out: 0.0,
                                warp: None,
                            },
                            take: None,
                        }],
                        devices,
                        lanes: vec![],
                    }),
                })
                .unwrap();
        }
        editor.project().clone()
    }

    /// The plan's output latency and the frames where the left master channel is not silent.
    fn render(root: &Path, project: &Project, block: usize) -> (u32, Vec<usize>) {
        let compiled =
            ow_engine::compile_project(project, &CompileContext::new(root), RATE, MAX_BLOCK)
                .unwrap();
        let latency = compiled.plan.output_latency();
        let mut renderer = OfflineRenderer::new(compiled.plan, 2);
        assert!(renderer.link().swap_timeline(compiled.timeline).is_ok());
        assert!(renderer.send(Message::Transport(TransportCommand::Play)));
        let out = renderer.render(4_000, block);
        let hits = out
            .chunks(2)
            .enumerate()
            .filter(|(_, frame)| frame[0].abs() > 1.0e-4)
            .map(|(index, _)| index)
            .collect();
        (latency, hits)
    }

    #[test]
    fn the_limiters_lookahead_is_compensated_against_a_dry_strip() {
        let root = tempfile::tempdir().unwrap();
        write_impulse(root.path());
        for (lookahead, frames) in [(0.001, 48), (0.002, 96), (0.005, 240)] {
            // A 0 dB ceiling leaves the 0.5 click alone: the limiter is a pure delay here.
            let project = project((
                limiter::KIND,
                &[
                    (limiter::PARAM_CEILING, 0.0),
                    (limiter::PARAM_LOOKAHEAD, lookahead),
                ],
            ));
            for block in [64, 333, 512] {
                let (latency, hits) = render(root.path(), &project, block);
                assert_eq!(latency, frames, "{lookahead} s");
                assert_eq!(
                    hits,
                    vec![AT + frames as usize],
                    "{lookahead} s, block {block}: both strips on one frame"
                );
            }
        }
    }

    #[test]
    fn every_gate_lookahead_choice_is_compensated_against_a_dry_strip() {
        let root = tempfile::tempdir().unwrap();
        write_impulse(root.path());
        for (choice, seconds) in gate::LOOKAHEADS.iter().enumerate() {
            let frames = (seconds * f64::from(RATE)).round() as u32;
            // A ratio of 1 never attenuates: the gate is a pure delay of its lookahead.
            let project = project((
                gate::KIND,
                &[
                    (gate::PARAM_RATIO, 1.0),
                    (gate::PARAM_LOOKAHEAD, choice as f64),
                ],
            ));
            let (latency, hits) = render(root.path(), &project, 128);
            assert_eq!(latency, frames, "choice {choice}");
            assert_eq!(hits, vec![AT + frames as usize], "choice {choice}");
        }
    }
}
