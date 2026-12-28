//! Audio Units (AUv2 components and AUv3 app extensions), hosted through `AUAudioUnit`.
//!
//! An Audio Unit is not a file OpenWave loads: macOS keeps a component registry and each unit is
//! named by three four-character codes, its type, subtype and manufacturer. This module spells
//! that triple as the plugin id (`au:aufx:lpas:appl` is Apple's low-pass filter). The scanner is
//! given the pseudo path [`REGISTRY`] to list the registry and one `au:` kind per unit to read it
//! in a child process (see [`crate::scan`]).
//!
//! `AUAudioUnit` is the one API for both generations: macOS wraps a v2 component in it, so
//! processing (the render block), parameters (the parameter tree), state (`fullState`), latency
//! and editor view controllers go the same way for v2 and v3.
//!
//! The ids below are plain code and compile everywhere, so a project made on a Mac opens on
//! other systems with a silent device; the rest exists on macOS only.

#[cfg(target_os = "macos")]
mod component;
#[cfg(target_os = "macos")]
mod editor;
#[cfg(target_os = "macos")]
mod plugin;
#[cfg(target_os = "macos")]
mod render;
#[cfg(target_os = "macos")]
mod unit;

#[cfg(target_os = "macos")]
pub use plugin::AuPlugin;

use std::collections::HashSet;
use std::path::PathBuf;

/// The scan root that stands for the Audio Unit component registry.
pub const REGISTRY: &str = "au:";

/// The component types that are hosted: effects, music effects and instruments.
pub const TYPES: [[u8; 4]; 3] = [*b"aufx", *b"aumf", *b"aumu"];

/// The type of an instrument (music device).
pub const INSTRUMENT: [u8; 4] = *b"aumu";

/// The type of an effect that also takes notes.
pub const MUSIC_EFFECT: [u8; 4] = *b"aumf";

/// The three codes that name an Audio Unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ComponentId {
    /// The component type (`aufx`, `aumu`, ...).
    pub kind: [u8; 4],
    /// The subtype.
    pub subtype: [u8; 4],
    /// The manufacturer.
    pub manufacturer: [u8; 4],
}

/// A four-character code as text: itself when every byte can be read in a kind string, else
/// eight hexadecimal digits.
fn code_text(code: [u8; 4]) -> String {
    let plain = code
        .iter()
        .all(|&byte| (byte.is_ascii_graphic() && byte != b':') || byte == b' ');
    if plain {
        code.iter().map(|&byte| char::from(byte)).collect()
    } else {
        format!("{:08x}", u32::from_be_bytes(code))
    }
}

fn parse_code(text: &str) -> Option<[u8; 4]> {
    match text.len() {
        4 if text.is_ascii() => text.as_bytes().try_into().ok(),
        8 if text.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
            u32::from_str_radix(text, 16).ok().map(u32::to_be_bytes)
        }
        _ => None,
    }
}

impl ComponentId {
    /// The plugin id: `type:subtype:manufacturer`.
    pub fn id(&self) -> String {
        format!(
            "{}:{}:{}",
            code_text(self.kind),
            code_text(self.subtype),
            code_text(self.manufacturer)
        )
    }

    /// Reads [`id`](Self::id) back.
    pub fn parse(id: &str) -> Option<Self> {
        let mut parts = id.split(':');
        let kind = parse_code(parts.next()?)?;
        let subtype = parse_code(parts.next()?)?;
        let manufacturer = parse_code(parts.next()?)?;
        parts.next().is_none().then_some(Self {
            kind,
            subtype,
            manufacturer,
        })
    }

    /// Reads a scan path, `au:type:subtype:manufacturer`.
    pub fn parse_path(path: &str) -> Option<Self> {
        Self::parse(path.strip_prefix(REGISTRY)?)
    }
}

/// The installed Audio Units of the hosted [`TYPES`], as scan paths. Listing them runs none of
/// their code. Empty on other systems than macOS.
pub fn registry_paths() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        component::list()
            .into_iter()
            .map(|id| PathBuf::from(format!("{REGISTRY}{}", id.id())))
            .collect()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

/// The version of the installed unit `id`, which is what tells the scan cache it changed.
pub(crate) fn version_of(id: ComponentId) -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        component::find(id).map(|found| found.version)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = id;
        None
    }
}

/// Reads the unit a scan path names, in this process (what the scanner child does).
pub(crate) fn describe(path: &str) -> Result<Vec<crate::info::PluginInfo>, String> {
    let id = ComponentId::parse_path(path)
        .ok_or_else(|| format!("not an Audio Unit identifier: {path}"))?;
    #[cfg(target_os = "macos")]
    {
        unit::describe(id).map(|info| vec![info])
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = id;
        Err("Audio Units are only hosted on macOS".into())
    }
}

/// Parameter ids for the parameter tree's addresses, in tree order. An address that fits an id is
/// the id (for a v2 unit it is the unit's own parameter id); a wider one is folded, and a clash
/// takes the next free id.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn param_ids(addresses: &[u64]) -> Vec<u32> {
    let mut taken: HashSet<u32> = addresses
        .iter()
        .filter_map(|&address| u32::try_from(address).ok())
        .collect();
    addresses
        .iter()
        .map(|&address| {
            u32::try_from(address).unwrap_or_else(|_| {
                let mut id = (address ^ (address >> 32)) as u32;
                while !taken.insert(id) {
                    id = id.wrapping_add(1);
                }
                id
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_component_id_round_trips_as_text() {
        let lowpass = ComponentId {
            kind: *b"aufx",
            subtype: *b"lpas",
            manufacturer: *b"appl",
        };
        assert_eq!(lowpass.id(), "aufx:lpas:appl");
        assert_eq!(ComponentId::parse("aufx:lpas:appl"), Some(lowpass));
        assert_eq!(ComponentId::parse_path("au:aufx:lpas:appl"), Some(lowpass));
    }

    #[test]
    fn a_code_that_cannot_be_read_is_written_in_hexadecimal() {
        let odd = ComponentId {
            kind: *b"aumu",
            subtype: *b"a:b ",
            manufacturer: [0, 1, 2, 0xff],
        };
        assert_eq!(odd.id(), "aumu:613a6220:000102ff");
        assert_eq!(ComponentId::parse(&odd.id()), Some(odd));
    }

    #[test]
    fn text_that_is_not_three_codes_is_refused() {
        for text in ["", "aufx", "aufx:lpas", "aufx:lpas:appl:x", "aufx:lp:appl"] {
            assert_eq!(ComponentId::parse(text), None, "{text:?}");
        }
        assert_eq!(ComponentId::parse_path("aufx:lpas:appl"), None);
    }

    #[test]
    fn parameter_addresses_become_distinct_ids() {
        assert_eq!(param_ids(&[0, 7]), [0, 7]);
        let wide = (1_u64 << 32) | 1;
        let ids = param_ids(&[0, wide, 1_u64 << 32]);
        assert_eq!(ids[0], 0);
        assert_eq!(ids.len(), 3);
        assert!(ids[1] != ids[2] && ids[1] != 0 && ids[2] != 0, "{ids:?}");
    }
}
