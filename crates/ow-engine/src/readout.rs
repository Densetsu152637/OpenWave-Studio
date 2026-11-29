//! Device readouts: fixed-size analysis data (a tuner's pitch, an analyzer's spectrum) from
//! the audio thread to the UI and MCP.
//!
//! A built-in device that measures something declares a readout of `n` `f32` words
//! ([`ow_dsp::DeviceInfo::readout`]). When the compiler builds its node it takes the device's
//! [`Readout`] slot from the context's [`ReadoutBank`] (created on first use, kept by device id
//! across recompiles, so a reader holding the slot keeps reading across edits) and gives it to
//! the node. After every `process` the node asks the device to copy its latest values into a
//! preallocated scratch buffer ([`ow_dsp::Device::readout`]) and publishes them into the slot.
//!
//! The slot is a seqlock over `AtomicU32` words: the audio thread is its only writer and never
//! waits; readers (the control side) copy the words and retry if a write overlapped. Nothing on
//! the audio side allocates or locks; the bank's mutex is taken only by the compiler and by
//! readers, both on control threads. The sequence number doubles as a generation counter: it
//! grows by 2 with every publish, so a reader can tell fresh data from a stale slot (the device
//! was bypassed, or the stream is stopped).
//!
//! Analysis only while someone looks: every read ([`ReadoutBank::read`], [`Readout::read`])
//! also bumps the slot's request counter. The node sees the counter change and keeps its device
//! analysing for [`WANTED_SECONDS`] of audio after the last request; past that it calls
//! `Device::set_analysis(false)` and the device skips its FFTs (the audio is the same). A slot
//! nobody has read yet is not analysed. Polling panels and MCP calls therefore turn analysis on
//! simply by reading.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering, fence};
use std::sync::{Arc, Mutex};

/// One device's published readout.
#[derive(Debug)]
pub struct Readout {
    kind: &'static str,
    seq: AtomicU32,
    /// Bumped by every read: someone wants the readout.
    requests: AtomicU32,
    words: Box<[AtomicU32]>,
}

/// A consistent copy of a [`Readout`].
#[derive(Debug, Clone, PartialEq)]
pub struct ReadoutValues {
    /// The device kind that wrote it (`builtin.tuner`, ...).
    pub kind: &'static str,
    /// How many times it was published (0: never; the values are zeros).
    pub generation: u32,
    /// The words, as the device kind documents them.
    pub values: Vec<f32>,
}

/// Seconds of audio a device keeps analysing after the last read of its readout.
pub const WANTED_SECONDS: f64 = 1.0;

/// How often a reader retries a copy that a write overlapped before giving up.
const READ_TRIES: usize = 64;

impl Readout {
    /// A slot of `len` words for a device of `kind`, all 0, never published.
    pub fn new(kind: &'static str, len: usize) -> Self {
        Self {
            kind,
            seq: AtomicU32::new(0),
            requests: AtomicU32::new(0),
            words: (0..len).map(|_| AtomicU32::new(0)).collect(),
        }
    }

    /// Number of words.
    pub fn len(&self) -> usize {
        self.words.len()
    }

    /// True for a slot of no words.
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// The device kind the slot belongs to.
    pub fn kind(&self) -> &'static str {
        self.kind
    }

    /// Publishes `values` (the leading words; extra values are ignored). Wait-free and
    /// allocation-free; only one thread may publish into a slot (its node).
    pub fn publish(&self, values: &[f32]) {
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (word, value) in self.words.iter().zip(values) {
            word.store(value.to_bits(), Ordering::Relaxed);
        }
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// Asks for the readout to be kept up to date for the next [`WANTED_SECONDS`] (what every
    /// read does). Wait-free.
    pub fn request(&self) {
        self.requests.fetch_add(1, Ordering::Relaxed);
    }

    /// The request counter (the node compares it with the value it saw last).
    pub fn requests(&self) -> u32 {
        self.requests.load(Ordering::Relaxed)
    }

    /// A consistent copy, or `None` if writes kept overlapping the copy; also a
    /// [`request`](Self::request). Control threads only (allocates the copy).
    pub fn read(&self) -> Option<ReadoutValues> {
        self.request();
        let mut values = vec![0.0; self.words.len()];
        for _ in 0..READ_TRIES {
            let before = self.seq.load(Ordering::Acquire);
            if before & 1 == 1 {
                std::hint::spin_loop();
                continue;
            }
            for (value, word) in values.iter_mut().zip(self.words.iter()) {
                *value = f32::from_bits(word.load(Ordering::Relaxed));
            }
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == before {
                return Some(ReadoutValues {
                    kind: self.kind,
                    generation: before / 2,
                    values,
                });
            }
        }
        None
    }
}

/// The readout slots of a compile context, by model device id. Cloning shares the bank.
#[derive(Debug, Clone, Default)]
pub struct ReadoutBank {
    slots: Arc<Mutex<BTreeMap<u64, Arc<Readout>>>>,
}

impl ReadoutBank {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, Arc<Readout>>> {
        self.slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The slot of device `device`, created when it has none or one of another kind or size.
    /// Control thread (the compiler).
    pub fn slot(&self, device: u64, kind: &'static str, len: usize) -> Arc<Readout> {
        let mut slots = self.lock();
        match slots.get(&device) {
            Some(slot) if slot.kind == kind && slot.len() == len => Arc::clone(slot),
            _ => {
                let slot = Arc::new(Readout::new(kind, len));
                slots.insert(device, Arc::clone(&slot));
                slot
            }
        }
    }

    /// Forgets the slots of every device not in `live` (removed, disabled or no longer
    /// measuring).
    pub fn retain(&self, live: &std::collections::BTreeSet<u64>) {
        self.lock().retain(|device, _| live.contains(device));
    }

    /// The latest readout of device `device`; `None` when it has no slot (it is not a measuring
    /// device that the live plan runs) or the copy kept being overwritten.
    pub fn read(&self, device: u64) -> Option<ReadoutValues> {
        let slot = self.lock().get(&device).cloned()?;
        slot.read()
    }

    /// The device ids that have a slot, ascending.
    pub fn devices(&self) -> Vec<u64> {
        self.lock().keys().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_published_readout_reads_back_with_its_generation() {
        let slot = Readout::new("test.meter", 3);
        assert_eq!(slot.read().unwrap().generation, 0);
        slot.publish(&[1.0, -2.5, 3.0, 99.0]);
        slot.publish(&[4.0, 5.0]);
        let copy = slot.read().unwrap();
        assert_eq!(copy.generation, 2);
        assert_eq!(copy.values, [4.0, 5.0, 3.0]);
        assert_eq!(copy.kind, "test.meter");
    }

    #[test]
    fn readers_never_see_a_torn_write() {
        let slot = Arc::new(Readout::new("test.meter", 64));
        let writer = {
            let slot = Arc::clone(&slot);
            std::thread::spawn(move || {
                let mut values = [0.0_f32; 64];
                for n in 0..20_000 {
                    values.fill(n as f32);
                    slot.publish(&values);
                }
            })
        };
        let mut seen = 0;
        while !writer.is_finished() {
            if let Some(copy) = slot.read() {
                assert!(copy.values.iter().all(|v| *v == copy.values[0]), "torn");
                seen += 1;
            }
        }
        writer.join().unwrap();
        assert!(seen > 0);
    }

    #[test]
    fn the_bank_keeps_a_slot_per_device_until_it_is_dropped() {
        let bank = ReadoutBank::default();
        let a = bank.slot(7, "builtin.tuner", 6);
        assert!(Arc::ptr_eq(&a, &bank.slot(7, "builtin.tuner", 6)));
        // Another kind or size replaces it.
        let b = bank.slot(7, "builtin.spectrum", 64);
        assert!(!Arc::ptr_eq(&a, &b));
        a.publish(&[1.0]);
        assert_eq!(bank.read(7).unwrap().kind, "builtin.spectrum");
        bank.retain(&[8].into_iter().collect());
        assert!(bank.read(7).is_none());
        assert!(bank.devices().is_empty());
    }
}
