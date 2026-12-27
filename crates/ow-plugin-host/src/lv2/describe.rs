//! What a bundle says about its plugins: the Turtle metadata, read through `lilv`.

use std::fs;
use std::path::Path;

use livi::{Features, FeaturesBuilder, Plugin, World};

use crate::info::{Format, ParamInfo, PluginInfo, kind_of};

const LV2_CORE: &str = "http://lv2plug.in/ns/lv2core#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const MIDI_EVENT: &str = "http://lv2plug.in/ns/ext/midi#MidiEvent";
const ATOM_PORT: &str = "http://lv2plug.in/ns/ext/atom#AtomPort";
const NOT_ON_GUI: &str = "http://lv2plug.in/ns/ext/port-props#notOnGUI";

/// Longest enumeration whose option names are read.
const MAX_CHOICES: usize = 128;
/// Rate and block of the instance the scanner reads the latency from.
const SCAN_RATE: u32 = 48_000;
const SCAN_BLOCK: usize = 512;

/// The port facts the host needs beyond what `livi` keeps.
#[derive(Debug, Clone, Default)]
pub(crate) struct Ports {
    /// Parameter id, port index and default of every control input.
    pub controls: Vec<(u32, usize, f64)>,
    /// The control output that reports the latency in frames.
    pub latency: Option<usize>,
    /// Which of the atom inputs (counted in port order) takes MIDI.
    pub midi_input: Option<usize>,
}

/// The parameter id of a port: a hash (FNV-1a) of its symbol, which LV2 keeps stable between
/// versions of a plugin while port indices may move.
pub(crate) fn param_id(symbol: &str) -> u32 {
    symbol.bytes().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

/// The `file://` URI of a bundle folder.
fn bundle_uri(path: &Path) -> Result<String, String> {
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    let text = path
        .to_str()
        .ok_or_else(|| "the bundle path is not valid UTF-8".to_string())?;
    let mut uri = String::from("file://");
    for byte in text.trim_end_matches('/').bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri.push('/');
    Ok(uri)
}

/// A `lilv` world that holds only this bundle.
pub(crate) fn load(path: &Path) -> Result<World, String> {
    if !path.join("manifest.ttl").is_file() {
        return Err("the bundle has no manifest.ttl".into());
    }
    let uri = bundle_uri(path)?;
    guarded(|| World::with_load_bundle(&uri))
}

/// `work` with a panic turned into an error: the `lilv` crate panics on metadata that lacks what
/// it expects (a plugin without a name), and a bundle may have changed since it was scanned.
pub(crate) fn guarded<T>(work: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .map_err(|_| "bad plugin metadata".to_string())
}

pub(crate) fn features(
    world: &World,
    max_block: usize,
) -> Result<std::sync::Arc<Features>, String> {
    world
        .try_build_features(FeaturesBuilder {
            min_block_length: 1,
            max_block_length: max_block,
        })
        .map_err(|error| format!("{error:?}"))
}

fn number(node: Option<&lilv::node::Node>) -> Option<f64> {
    let node = node?;
    node.as_float()
        .or_else(|| node.as_int().map(|value| value as f32))
        .map(f64::from)
        .filter(|value| value.is_finite())
}

/// The plugin's ports, and its parameters in port order. An error says why OpenWave cannot host
/// them.
pub(crate) fn ports(world: &World, plugin: &Plugin) -> Result<(Ports, Vec<ParamInfo>), String> {
    let lilv = world.raw();
    let uri = |text: &str| lilv.new_uri(text);
    let core = |name: &str| lilv.new_uri(&format!("{LV2_CORE}{name}"));
    let (input, control, atom) = (core("InputPort"), core("ControlPort"), uri(ATOM_PORT));
    let (toggled, integer, enumeration) = (core("toggled"), core("integer"), core("enumeration"));
    let (per_rate, not_on_gui, midi) = (core("sampleRate"), uri(NOT_ON_GUI), uri(MIDI_EVENT));

    let raw = plugin.raw();
    let mut ports = Ports {
        latency: raw.latency_port_index(),
        ..Ports::default()
    };
    let mut params: Vec<ParamInfo> = Vec::new();
    let mut atom_inputs = 0;
    for port in raw.iter_ports() {
        if !port.is_a(&input) {
            continue;
        }
        if port.is_a(&atom) {
            if ports.midi_input.is_none() && port.supports_event(&midi) {
                ports.midi_input = Some(atom_inputs);
            }
            atom_inputs += 1;
            continue;
        }
        if !port.is_a(&control) {
            continue;
        }
        let symbol = port.symbol();
        let Some(symbol) = symbol.as_ref().and_then(|node| node.as_str()) else {
            continue;
        };
        let id = param_id(symbol);
        if params.iter().any(|param| param.id == id) {
            continue;
        }
        let name = port.name();
        let name = name.as_ref().and_then(|node| node.as_str());
        // `livi` clamps a value to the bounds as written, so it cannot hold one of a port whose
        // bounds are multiples of the sample rate.
        if port.has_property(&per_rate) {
            return Err(format!(
                "control port \"{symbol}\" has lv2:sampleRate bounds, which OpenWave does not \
                 support"
            ));
        }
        let range = port.range();
        let is_toggle = port.has_property(&toggled);
        let min = number(range.minimum.as_ref()).unwrap_or(0.0);
        let max = number(range.maximum.as_ref()).unwrap_or(1.0).max(min);
        let default = number(range.default.as_ref())
            .unwrap_or(min)
            .clamp(min, max);
        let mut choices = Vec::new();
        if port.has_property(&enumeration) {
            let mut points: Vec<(f64, String)> = port
                .scale_points()
                .iter()
                .take(MAX_CHOICES)
                .filter_map(|point| {
                    let value = number(Some(&point.value()))?;
                    Some((value, point.label().as_str()?.to_string()))
                })
                .collect();
            points.sort_by(|a, b| a.0.total_cmp(&b.0));
            // The value of a choice is its index; other scales keep a plain number.
            if points.iter().enumerate().all(|(at, p)| p.0 == at as f64) {
                choices = points.into_iter().map(|point| point.1).collect();
            }
        }
        ports.controls.push((id, port.index(), default));
        params.push(ParamInfo {
            id,
            name: name.unwrap_or(symbol).to_string(),
            module: String::new(),
            min,
            max,
            default,
            stepped: is_toggle || port.has_property(&integer) || !choices.is_empty(),
            choices,
            hidden: port.has_property(&not_on_gui),
            read_only: false,
        });
    }
    Ok((ports, params))
}

/// The plugins of the bundle at `path`. Each one is instantiated and run once, so a library that
/// is missing, broken or crashing shows here (in the scanner's child process), not in the app.
pub fn describe_bundle(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let world = load(path)?;
    let mut found = Vec::new();
    let mut failed = None;
    for plugin in world.iter_plugins() {
        match guarded(|| describe(&world, &plugin, path)).and_then(|described| described) {
            Ok(info) => found.push(info),
            Err(error) => failed = Some(format!("{}: {error}", plugin.uri())),
        }
    }
    if found.is_empty() {
        if let Some(error) = failed {
            return Err(error);
        }
        // Specification and preset bundles hold no plugin and are no failure. A manifest that
        // declares one and yields none has bad data or needs a feature OpenWave does not have.
        let manifest = fs::read(path.join("manifest.ttl")).map_err(|error| error.to_string())?;
        let manifest = String::from_utf8_lossy(&manifest);
        if manifest.contains("lv2:Plugin") || manifest.contains("lv2core#Plugin") {
            return Err(
                "no usable plugin: bad Turtle data, or a port type or required feature OpenWave \
                 does not support"
                    .into(),
            );
        }
    }
    Ok(found)
}

fn describe(world: &World, plugin: &Plugin, path: &Path) -> Result<PluginInfo, String> {
    let lilv = world.raw();
    let raw = plugin.raw();
    let (ports, params) = ports(world, plugin)?;
    let latency = super::probe_latency(world, plugin, &ports, SCAN_RATE, SCAN_BLOCK)?;
    let counts = plugin.port_counts();
    let classes = raw.value(&lilv.new_uri(RDF_TYPE));
    let instrument = classes.contains(&lilv.new_uri(&format!("{LV2_CORE}InstrumentPlugin")))
        || (counts.audio_inputs == 0 && ports.midi_input.is_some());
    let version = |name: &str| {
        raw.value(&lilv.new_uri(&format!("{LV2_CORE}{name}")))
            .iter()
            .next()
            .and_then(|node| node.as_int())
    };
    let version = match (version("minorVersion"), version("microVersion")) {
        (Some(minor), Some(micro)) => format!("{minor}.{micro}"),
        _ => String::new(),
    };
    let id = plugin.uri();
    Ok(PluginInfo {
        format: Format::Lv2,
        kind: kind_of(Format::Lv2, &id),
        name: plugin.name(),
        vendor: raw
            .author_name()
            .and_then(|node| node.as_str().map(str::to_string))
            .unwrap_or_default(),
        version,
        features: if instrument {
            vec!["instrument".into()]
        } else {
            vec!["audio-effect".into()]
        },
        instrument,
        audio_inputs: u32::try_from(counts.audio_inputs).unwrap_or(0),
        audio_outputs: u32::try_from(counts.audio_outputs).unwrap_or(0),
        note_input: ports.midi_input.is_some(),
        latency,
        params,
        editor: false,
        path: path.to_string_lossy().into_owned(),
        id,
    })
}
