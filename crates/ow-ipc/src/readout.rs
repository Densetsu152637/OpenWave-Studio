//! The wire shape of a device readout (`device_readout` command, `read_device_readout` MCP
//! tool): the raw words a measuring device published plus, for the kinds this build knows, the
//! same values decoded (a tuner's note and cents, an analyzer's band frequencies and levels).
//!
//! The words come from the engine's readout slot (`ow_engine::readout`); their layout is fixed
//! per device kind in `ow-dsp` (`effects::tuner`, `effects::spectrum`, `effects::eq`).

use ow_dsp::effects::{eq, spectrum, tuner};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What a tuner hears.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct TunerReadout {
    /// True when the last analysis found a pitch; the other fields keep the last detection.
    pub detected: bool,
    /// Frequency in hertz (0 before the first detection).
    pub frequency_hz: f32,
    /// Nearest MIDI note number (69 is A4).
    pub note: i32,
    /// The note's name with its octave, for example `A4` or `C#3`.
    pub note_name: String,
    /// Cents from that note, -50 to 50.
    pub cents: f32,
    /// Clarity 0 to 1.
    pub clarity: f32,
    /// Level of the analysed audio in dBFS (RMS).
    pub level_db: f32,
}

/// What a spectrum analyzer (or the EQ's analyzer) shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct SpectrumReadout {
    /// Centre frequency of each band in hertz, ascending (log spaced, 20 Hz to 20 kHz).
    pub band_hz: Vec<f32>,
    /// Level of each band in dBFS (a full-scale sine reads 0), `floor_db` at the lowest.
    pub levels_db: Vec<f32>,
    /// The lowest level a band reads.
    pub floor_db: f32,
}

/// One device's latest readout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct DeviceReadout {
    /// The device id.
    #[ts(type = "number")]
    pub device: u64,
    /// The device kind.
    pub kind: String,
    /// How many times the engine published it; it grows while the device runs, so an unchanged
    /// value means the readout is stale (the device is bypassed or audio is stopped).
    pub generation: u32,
    /// The raw words, as the device kind documents them.
    pub values: Vec<f32>,
    /// The words decoded, for `builtin.tuner`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tuner: Option<TunerReadout>,
    /// The words decoded, for `builtin.spectrum` and `builtin.eq`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub spectrum: Option<SpectrumReadout>,
}

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// The name of MIDI note `note` with its octave (60 is `C4`).
pub fn note_name(note: i32) -> String {
    let name = NOTE_NAMES[note.rem_euclid(12) as usize];
    format!("{name}{}", note.div_euclid(12) - 1)
}

/// The readout of `device`, of `kind`, published `generation` times with `values`, decoded
/// where the kind is known.
pub fn decode(device: u64, kind: &str, generation: u32, values: Vec<f32>) -> DeviceReadout {
    let word = |i: usize| values.get(i).copied().unwrap_or(0.0);
    let tuner = (kind == tuner::KIND).then(|| {
        let note = word(2).round() as i32;
        TunerReadout {
            detected: word(0) >= 0.5,
            frequency_hz: word(1),
            note,
            note_name: note_name(note),
            cents: word(3),
            clarity: word(4),
            level_db: word(5),
        }
    });
    let spectrum = (kind == spectrum::KIND || kind == eq::KIND).then(|| SpectrumReadout {
        band_hz: (0..spectrum::BANDS)
            .map(|k| spectrum::band_centre(k) as f32)
            .collect(),
        levels_db: (0..spectrum::BANDS).map(word).collect(),
        floor_db: spectrum::FLOOR_DB,
    });
    DeviceReadout {
        device,
        kind: kind.to_string(),
        generation,
        values,
        tuner,
        spectrum,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_names_carry_their_octave() {
        assert_eq!(note_name(69), "A4");
        assert_eq!(note_name(60), "C4");
        assert_eq!(note_name(61), "C#4");
        assert_eq!(note_name(0), "C-1");
        assert_eq!(note_name(28), "E1");
    }

    #[test]
    fn tuner_and_spectrum_words_decode() {
        let tuner = decode(
            5,
            "builtin.tuner",
            3,
            vec![1.0, 441.0, 69.0, 3.9, 0.98, -12.0],
        );
        let reading = tuner.tuner.unwrap();
        assert!(reading.detected);
        assert_eq!((reading.note, reading.note_name.as_str()), (69, "A4"));
        assert!(tuner.spectrum.is_none());
        let eq = decode(6, "builtin.eq", 1, vec![-30.0; 64]);
        let bands = eq.spectrum.unwrap();
        assert_eq!(bands.band_hz.len(), 64);
        assert!(bands.band_hz.windows(2).all(|w| w[0] < w[1]));
        assert!(decode(7, "builtin.other", 0, vec![]).tuner.is_none());
    }
}
