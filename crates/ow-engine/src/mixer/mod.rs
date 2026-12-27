//! The mixer as the compiler applies it: fader and send gains with mute, solo, solo-safe and
//! polarity, the pan laws, and the master's loudness meter.
//!
//! * **Fader.** A strip's fader is a [`GainNode`](crate::GainNode) at [`fader_gain`]: the fader
//!   level, negated when the strip's polarity is inverted, zero when the strip is muted or
//!   silenced by solo.
//! * **Solo.** The rules are [`ow_model::routing::solo_cleared`]: when any track or bus is soloed,
//!   a strip sounds only if it is soloed, solo-safe, downstream of a soloed strip (outputs and
//!   sends) or routes into one (a group's members, with their own returns).
//! * **Sends.** A send is a gain node at [`send_gain`] tapped after the fader (post) or before it
//!   (pre: after the inserts and pan). Both follow the sending strip's mute and solo; only the
//!   post-fader tap follows its fader and polarity.
//! * **Pan.** [`pan_gains`]: mono sources follow the project's [`PanLaw`](ow_model::PanLaw),
//!   stereo sources (and buses and the master) use balance.
//! * **Sidechain.** A built-in effect whose info takes a sidechain and whose device names a source
//!   strip gets two more inputs (2 and 3) fed from the source's pre-fader tap. The graph's delay
//!   compensation aligns every input of a node, so the key arrives sample-aligned with the main
//!   signal even when one of them passes a latent device. Hosted plugins get no key yet.
//! * **Meters.** In a metered compile each fader publishes peak and RMS; the master's output also
//!   passes a [`LoudnessNode`] that publishes momentary, short-term and integrated loudness
//!   (BS.1770-4) to the telemetry bank.

mod loudness;
mod pan;

use std::collections::BTreeSet;

use ow_model::routing::solo_cleared;
use ow_model::{AuxSend, MixerRef, Project};

pub use loudness::{LoudnessMeter, LoudnessNode, LoudnessState};
pub use pan::{balance_gains, pan_gains};

/// Solo and mute resolved once for a project, so a compile asks per strip without rescanning.
#[derive(Debug, Clone)]
pub struct MixState<'a> {
    project: &'a Project,
    cleared: BTreeSet<MixerRef>,
}

impl<'a> MixState<'a> {
    /// Resolves solo for `project`.
    pub fn new(project: &'a Project) -> Self {
        Self {
            project,
            cleared: solo_cleared(project),
        }
    }

    /// False when the strip is muted, silenced by solo, or not in the project.
    pub fn audible(&self, strip: MixerRef) -> bool {
        self.project
            .strip(strip)
            .is_some_and(|s| !s.settings.mute && self.cleared.contains(&strip))
    }

    /// False when the strip is silenced by another strip's solo (its own mute aside).
    pub fn solo_cleared(&self, strip: MixerRef) -> bool {
        self.cleared.contains(&strip)
    }

    /// Linear gain of a strip's fader: level and polarity, zero when not audible.
    pub fn fader_gain(&self, strip: MixerRef) -> f32 {
        let Some(s) = self.project.strip(strip) else {
            return 0.0;
        };
        if !self.audible(strip) {
            return 0.0;
        }
        let linear = db_to_linear(s.settings.gain_db);
        if s.settings.invert_phase {
            -linear
        } else {
            linear
        }
    }

    /// Linear gain of one of a strip's sends: the send level, zero when the strip is not audible.
    pub fn send_gain(&self, strip: MixerRef, send: &AuxSend) -> f32 {
        if self.audible(strip) {
            db_to_linear(send.level_db)
        } else {
            0.0
        }
    }
}

/// Linear gain of a strip's fader as compiled: the fader level and polarity, zero when muted or
/// silenced by solo. Use it to update a fader with a [`Message::SetParam`](crate::Message::SetParam)
/// (parameter [`GAIN_PARAM`](crate::graph::nodes::GAIN_PARAM)) without recompiling.
pub fn fader_gain(project: &Project, strip: MixerRef) -> f32 {
    MixState::new(project).fader_gain(strip)
}

/// False when the strip is muted or silenced by solo.
pub fn strip_audible(project: &Project, strip: MixerRef) -> bool {
    MixState::new(project).audible(strip)
}

/// Linear gain of one of a strip's sends as compiled: the send level, zero when the strip is not
/// audible (pre-fader sends respect mute and solo too).
pub fn send_gain(project: &Project, strip: MixerRef, send: &AuxSend) -> f32 {
    MixState::new(project).send_gain(strip, send)
}

/// Decibels to a linear amplitude factor.
pub(crate) fn db_to_linear(db: f64) -> f32 {
    10.0_f64.powf(db / 20.0) as f32
}

#[cfg(test)]
mod tests;
