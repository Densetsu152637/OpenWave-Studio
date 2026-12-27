//! No built-in device writes subnormal samples, neither while it plays nor in the tail after its
//! input stops. A plugin validator rejects them, and they are slow to process on some machines.

use ow_dsp::registry;
use ow_dsp::{Device, Event, EventKind};

const BLOCK: usize = 512;
/// Seconds of silence after the sound: long enough for filters and feedback to die away.
const SILENT_BLOCKS: usize = 48_000 * 20 / BLOCK;

/// The first subnormal the device writes, as (block, sample).
fn first_subnormal(device: &mut dyn Device, instrument: bool) -> Option<(usize, f32)> {
    let mut seed = 0x2545_f491_u32;
    let mut noise = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed as f32 / u32::MAX as f32) - 0.5
    };
    for block in 0..16 + SILENT_BLOCKS {
        let mut left = [0.0_f32; BLOCK];
        let mut right = [0.0_f32; BLOCK];
        if block < 16 && !instrument {
            left.fill_with(&mut noise);
            right.fill_with(&mut noise);
        }
        let events: &[Event] = match (instrument, block) {
            (true, 0) => &[Event {
                offset: 0,
                kind: EventKind::NoteOn {
                    key: 60,
                    velocity: 100,
                },
            }],
            (true, 16) => &[Event {
                offset: 0,
                kind: EventKind::NoteOff { key: 60 },
            }],
            _ => &[],
        };
        device.process(&mut [&mut left, &mut right], events);
        if let Some(&sample) = left.iter().chain(&right).find(|x| x.is_subnormal()) {
            return Some((block, sample));
        }
    }
    None
}

#[test]
fn no_device_writes_subnormals() {
    let failures: Vec<String> = registry::all()
        .iter()
        .filter_map(|info| {
            let mut device = info.create(48_000.0, BLOCK);
            let found = first_subnormal(device.as_mut(), info.instrument);
            found.map(|(block, sample)| format!("{}: {sample:e} in block {block}", info.kind))
        })
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}
