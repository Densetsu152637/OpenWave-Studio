//! Project model for OpenWave Studio.
//!
//! This crate never depends on `ow-engine`: the engine depends on the model (the compiler from
//! model to render plan lives in `ow-engine`).
//!
//! * [`time`]: beats, the tempo map with linear ramps, the time-signature map and the
//!   beat/sample conversions.
//! * [`model`]: the [`Project`] and its entities (tracks, buses, clips, patterns, media pool,
//!   devices, automation, markers), with typed [`ids`] and the invariants in [`validate`].
//! * [`command`] and [`history`]: every change is an [`EditCommand`] that returns its inverse; the
//!   [`Editor`] keeps undo and redo and groups gestures into transactions.
//! * [`automation`]: breakpoint curves, automation modes, recording with thinning and MIDI learn
//!   mappings.
//! * [`pattern`]: patterns (shared MIDI phrases and step grids) and their instances.
//! * [`routing`]: the pan law, signal-flow cycles and solo.
//! * [`format`](mod@format), [`migrate`], [`bundle`] and [`owz`]: the versioned `project.json`, forward
//!   migration, the `.owave` bundle with atomic save and rotating autosave, and `.owz` archives.
//!
//! # Format policy
//!
//! Any stage that adds or changes serialized model fields, additive ones included, bumps
//! [`FORMAT_VERSION`], adds a migration step to [`migrate::CHAIN`] and commits a golden fixture
//! `tests/fixtures/vN/project.json`. Older builds refuse newer files ([`FormatError::TooNew`]);
//! newer builds migrate older ones, keeping a copy of the pre-migration file in `backups/` before
//! the first save over it.

pub mod automation;
pub mod bundle;
pub mod command;
pub mod format;
pub mod history;
pub mod ids;
mod keyed;
pub mod midi;
pub mod migrate;
pub mod model;
pub mod owz;
pub mod pattern;
pub mod routing;
pub mod time;
mod time_serde;
pub mod validate;

pub use bundle::{BundleError, PROJECT_FILE};
pub use command::{DeviceBundle, DeviceSlot, EditCommand, EditError, Owned};
pub use format::{FORMAT_VERSION, FormatError, from_json, to_json};
pub use history::Editor;
pub use ids::{BusId, ClipId, DeviceId, LaneId, MarkerId, MediaId, PatternId, TrackId};
pub use model::*;
pub use routing::PanLaw;
pub use validate::ValidationError;

/// JSON shapes of the tempo and time-signature maps, exposed only so `ow-ipc` can generate their
/// TypeScript types.
#[cfg(feature = "ts")]
pub use time_serde::{ChangeRepr as SignatureChangeJson, PointRepr as TempoPointJson};
