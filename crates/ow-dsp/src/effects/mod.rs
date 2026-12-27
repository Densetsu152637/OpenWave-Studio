//! Effects: devices that process the audio of the track they are inserted on.
//!
//! An effect reads its input from the buffers it is given, overwrites them with its output and
//! ignores note events. The built-in effects treat a sample that is not finite (NaN or an
//! infinity) as silence, so one bad sample cannot poison their state.

pub mod bitcrusher;
pub mod chorus;
pub mod compressor;
pub mod delay;
pub mod eq;
pub mod filter;
pub mod flanger;
pub mod gate;
pub mod limiter;
pub mod phaser;
pub mod reverb;
pub mod saturation;
pub mod spectrum;
pub mod tuner;
mod util;
pub mod utility;
