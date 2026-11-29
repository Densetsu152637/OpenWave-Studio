//! A reader for a subset of the SFZ instrument format.
//!
//! [`parse`] takes SFZ text and returns the regions it defines as [`Zone`]s with their sample
//! paths, plus a warning for everything it skipped. It never fails: an opcode it does not
//! support, a value it cannot read or a header it does not know becomes an [`SfzWarning`] with
//! its line, and parsing goes on. It reads no files: `sample=` paths come back as written
//! (prefixed by `default_path`; backslashes kept), and [`SfzMap::into_program`] asks a
//! caller-supplied loader to decode each distinct path once.
//!
//! # Syntax
//!
//! * Headers `<control>`, `<global>`, `<master>`, `<group>` and `<region>`. A region inherits
//!   the opcodes of the global, master and group headers above it, nearer ones winning; a new
//!   `<global>` clears the master and group opcodes, a new `<master>` the group ones. Other
//!   headers (`<curve>`, `<effect>`, `<midi>`, `<sample>`, ...) are warned about and their
//!   opcodes ignored.
//! * `opcode=value` pairs, several per line. A value runs to the next opcode or header on the
//!   line, so `sample=` paths may contain spaces.
//! * `//` line comments and `/* */` block comments (which may span lines).
//! * `#define $NAME value`, substituted in the lines after it. `#include` is warned about and
//!   skipped (it would need file access).
//! * Keys as MIDI numbers or note names (`c4` is 60, `c#4` or `db4` is 61, octaves from -1).
//!
//! # Supported opcodes
//!
//! | Opcode | Meaning | [`Zone`] field |
//! | --- | --- | --- |
//! | `default_path` | prefix of the `sample=` paths after it; usually in `<control>`, accepted under any header | |
//! | `sample` | sample path; `*silence` is a built-in empty sample (other `*` generators are not supported: their regions play silence, with a warning) | (the region's `sample`) |
//! | `lokey`, `hikey` | key range, inclusive; -1 (never key-triggered) skips the region with a warning | `lokey`, `hikey` |
//! | `key` | sets `lokey`, `hikey` and `pitch_keycenter`; -1 as above | |
//! | `pitch_keycenter` | key of the recorded pitch (default 60) | `keycenter` |
//! | `pitch_keytrack` | cents per key, -1200 to 1200 (default 100) | `keytrack` |
//! | `lovel`, `hivel` | velocity range, inclusive | `lovel`, `hivel` |
//! | `transpose` | semitones | `transpose` |
//! | `tune` | cents | `tune` |
//! | `volume` | decibels | `volume` |
//! | `pan` | -100 (left) to 100 (right) | `pan` |
//! | `amp_veltrack` | velocity sensitivity in percent, 0 to 100 | `amp_veltrack` |
//! | `offset`, `end` | first and last frame played; `end=0` or `end=-1` makes a region that plays nothing but still chokes | `offset`, `end`, `silent` |
//! | `loop_mode` (`loopmode`) | `no_loop`, `one_shot`, `loop_continuous`, `loop_sustain` | `loop_mode` |
//! | `loop_start` (`loopstart`), `loop_end` (`loopend`) | loop frames, inclusive | `loop_start`, `loop_end` |
//! | `seq_length`, `seq_position` | round robin; a `seq_position` past `seq_length` is clamped to it with a warning | `seq_length`, `seq_position` |
//! | `ampeg_attack`, `ampeg_decay`, `ampeg_release` | seconds (defaults 0, 0, 0.001) | `envelope` |
//! | `ampeg_sustain` | percent (default 100) | `envelope` |
//! | `group`, `off_by` | choke groups | `group`, `off_by` |
//! | `off_mode` | `fast` or `normal` | `off_mode` |
//! | `trigger` | only `attack` (the default); regions with another trigger are skipped | |
//!
//! A region always carries a complete envelope: what the file leaves out takes the SFZ default
//! ([`SFZ_ENVELOPE`], as sfizz and sforzando play it), so the sampler's own envelope parameters
//! do not reshape SFZ instruments.
//!
//! Every other opcode is reported once per occurrence and ignored. A region with no `sample` is
//! skipped with a warning. Without `loop_mode`, a region loops continuously when its sample
//! carries a loop of its own ([`SampleData::with_loop`]) and plays once otherwise, as SFZ
//! specifies; `loop_start`/`loop_end` alone do not switch looping on.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use crate::program::{LoopMode, OffMode, Program, ProgramError, SampleData, Zone, ZoneEnvelope};

/// The `sample=` value of SFZ's built-in silent sample.
pub const SILENCE: &str = "*silence";

/// The SFZ amplitude envelope defaults: attack 0, decay 0, sustain 100 %, release 1 ms.
pub const SFZ_ENVELOPE: ZoneEnvelope = ZoneEnvelope {
    attack: Some(0.0),
    decay: Some(0.0),
    sustain: Some(1.0),
    release: Some(0.001),
};

/// Something [`parse`] skipped, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SfzWarning {
    /// 1-based line of the SFZ text.
    pub line: usize,
    /// What was skipped and why.
    pub message: String,
}

impl fmt::Display for SfzWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

/// One `<region>`, its inherited opcodes applied.
#[derive(Debug, Clone, PartialEq)]
pub struct SfzRegion {
    /// The sample path: `default_path` followed by the `sample=` value, as written.
    pub sample: String,
    /// The playback settings; `zone.sample` is 0 until the sample is resolved.
    pub zone: Zone,
    /// 1-based line of the `<region>` header.
    pub line: usize,
}

/// What [`parse`] read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SfzMap {
    /// The playable regions, in file order.
    pub regions: Vec<SfzRegion>,
    /// Everything skipped, in file order.
    pub warnings: Vec<SfzWarning>,
}

impl SfzMap {
    /// The distinct sample paths [`into_program`](Self::into_program) will load, in order of
    /// first use: silent regions and built-in `*` names are left out.
    pub fn sample_paths(&self) -> Vec<&str> {
        let mut seen = std::collections::HashSet::new();
        self.regions
            .iter()
            .filter(|r| !r.zone.silent && !r.sample.starts_with('*'))
            .map(|r| r.sample.as_str())
            .filter(|path| seen.insert(*path))
            .collect()
    }

    /// Builds a [`Program`]: `load` decodes each distinct sample path once (on the calling
    /// thread; it is where file access belongs). A path that fails to load drops its regions
    /// and adds a warning. Silent regions (`end=0`/`end=-1`) and built-in `*` samples
    /// (`*silence`; other generators warn) never reach the loader: they share one empty sample, so choke-only regions work whatever their
    /// `sample` names. Returns the program and every warning (the parser's first).
    pub fn into_program<F, E>(self, mut load: F) -> Result<(Program, Vec<SfzWarning>), ProgramError>
    where
        F: FnMut(&str) -> Result<Arc<SampleData>, E>,
        E: fmt::Display,
    {
        let mut warnings = self.warnings;
        let mut samples = Vec::new();
        let mut index: HashMap<String, Option<usize>> = HashMap::new();
        let mut zones = Vec::with_capacity(self.regions.len());
        // One shared empty sample for zones that never read audio, added on first use.
        let mut empty = None;
        for region in self.regions {
            let generator = region.sample.starts_with('*');
            if generator && region.sample != SILENCE && !region.zone.silent {
                warnings.push(SfzWarning {
                    line: region.line,
                    message: format!(
                        "built-in sample `{}` is not supported; the region plays silence",
                        region.sample
                    ),
                });
            }
            if region.zone.silent || generator {
                let sample = *empty.get_or_insert_with(|| {
                    samples.push(Arc::new(
                        SampleData::mono(Vec::new(), 48_000.0).unwrap_or_else(|_| {
                            unreachable!("an empty mono sample at 48 kHz is valid")
                        }),
                    ));
                    samples.len() - 1
                });
                zones.push(Zone {
                    sample,
                    ..region.zone
                });
                continue;
            }
            let slot = match index.get(&region.sample) {
                Some(slot) => *slot,
                None => {
                    let slot = match load(&region.sample) {
                        Ok(data) => {
                            samples.push(data);
                            Some(samples.len() - 1)
                        }
                        Err(error) => {
                            warnings.push(SfzWarning {
                                line: region.line,
                                message: format!(
                                    "sample `{}` could not be loaded ({error}); its regions are skipped",
                                    region.sample
                                ),
                            });
                            None
                        }
                    };
                    index.insert(region.sample.clone(), slot);
                    slot
                }
            };
            if let Some(sample) = slot {
                zones.push(Zone {
                    sample,
                    ..region.zone
                });
            }
        }
        Program::new(samples, zones).map(|program| (program, warnings))
    }
}

/// Reads SFZ `text`. Never fails; see the [module documentation](self) for what is supported.
pub fn parse(text: &str) -> SfzMap {
    let mut parser = Parser::default();
    let mut in_comment = false;
    for (number, raw) in text.lines().enumerate() {
        parser.line = number + 1;
        let line = strip_comments(raw, &mut in_comment);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("#define") {
            parser.define(rest);
            continue;
        }
        if trimmed.starts_with("#include") {
            parser.warn("`#include` is not supported; the line is skipped".into());
            continue;
        }
        let line = parser.substitute(&line);
        parser.read_line(&line);
    }
    parser.finish_region();
    SfzMap {
        regions: parser.regions,
        warnings: parser.warnings,
    }
}

/// `raw` without its comments; `in_comment` carries an open `/* */` across lines.
fn strip_comments(raw: &str, in_comment: &mut bool) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    loop {
        if *in_comment {
            match rest.find("*/") {
                Some(end) => {
                    *in_comment = false;
                    rest = &rest[end + 2..];
                    // A comment separates what surrounds it.
                    out.push(' ');
                }
                None => return out,
            }
        } else {
            let block = rest.find("/*");
            let line = rest.find("//");
            match (block, line) {
                (Some(b), l) if l.is_none_or(|l| b < l) => {
                    out.push_str(&rest[..b]);
                    *in_comment = true;
                    rest = &rest[b + 2..];
                }
                (_, Some(l)) => {
                    out.push_str(&rest[..l]);
                    return out;
                }
                _ => {
                    out.push_str(rest);
                    return out;
                }
            }
        }
    }
}

/// Which header the opcodes being read belong to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    /// Before any header, or under `<control>`.
    Control,
    Global,
    Master,
    Group,
    Region,
    /// Under a header this reader does not support.
    Ignored,
}

/// One understood opcode with its value read.
#[derive(Debug, Clone, PartialEq)]
enum Op {
    Sample(String),
    LoKey(u8),
    HiKey(u8),
    Key(u8),
    KeyCenter(u8),
    KeyTrack(f64),
    LoVel(u8),
    HiVel(u8),
    Transpose(i32),
    Tune(f64),
    Volume(f64),
    Pan(f64),
    VelTrack(f64),
    Offset(u64),
    End(u64),
    /// `end=0` or `end=-1`: the region plays nothing but still chokes.
    Silent,
    /// `lokey`, `hikey` or `key` set to -1 (both for `key`).
    NoKey {
        lo: bool,
        hi: bool,
    },
    LoopMode(LoopMode),
    LoopStart(u64),
    LoopEnd(u64),
    SeqLength(u32),
    SeqPosition(u32),
    Attack(f64),
    Decay(f64),
    Sustain(f64),
    Release(f64),
    Group(u32),
    OffBy(u32),
    OffMode(OffMode),
    /// `trigger=attack` (true) or another trigger, which skips the region.
    Trigger(bool),
}

#[derive(Debug, Default)]
struct Parser {
    line: usize,
    level: Option<Level>,
    default_path: String,
    defines: Vec<(String, String)>,
    global: Vec<Op>,
    master: Vec<Op>,
    group: Vec<Op>,
    /// The open region's own opcodes and header line.
    region: Option<(Vec<Op>, usize)>,
    regions: Vec<SfzRegion>,
    warnings: Vec<SfzWarning>,
}

impl Parser {
    fn warn(&mut self, message: String) {
        self.warnings.push(SfzWarning {
            line: self.line,
            message,
        });
    }

    fn define(&mut self, rest: &str) {
        let mut parts = rest.trim().splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or("");
        let value = parts.next().unwrap_or("").trim();
        if name.len() < 2 || !name.starts_with('$') {
            self.warn(format!(
                "`#define {}` needs a `$NAME` and a value",
                rest.trim()
            ));
            return;
        }
        self.defines.retain(|(n, _)| n != name);
        self.defines.push((name.to_owned(), value.to_owned()));
        // Longest names first, so `$AB` is not replaced as `$A` followed by `B`.
        self.defines
            .sort_by_key(|(n, _)| std::cmp::Reverse(n.len()));
    }

    fn substitute(&self, line: &str) -> String {
        let mut line = line.to_owned();
        for (name, value) in &self.defines {
            if line.contains(name.as_str()) {
                line = line.replace(name.as_str(), value);
            }
        }
        line
    }

    fn read_line(&mut self, line: &str) {
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if bytes[i] == b'<' {
                let Some(close) = line[i..].find('>') else {
                    self.warn(format!("unclosed header `{}` is skipped", &line[i..]));
                    return;
                };
                let name = line[i + 1..i + close].trim().to_owned();
                self.header(&name);
                i += close + 1;
                continue;
            }
            let start = i;
            while i < bytes.len() && is_ident(bytes[i]) {
                i += 1;
            }
            if i > start && i < bytes.len() && bytes[i] == b'=' {
                let name = &line[start..i];
                let value_start = i + 1;
                let value_end = value_end(bytes, value_start);
                let value = line[value_start..value_end].trim();
                self.opcode(name, value);
                i = value_end;
            } else {
                let end = (i..bytes.len())
                    .find(|&k| bytes[k].is_ascii_whitespace())
                    .unwrap_or(bytes.len())
                    .max(start + 1);
                self.warn(format!(
                    "unexpected text `{}` is skipped",
                    &line[start..end]
                ));
                i = end;
            }
        }
    }

    fn header(&mut self, name: &str) {
        self.finish_region();
        let level = match name {
            "control" => Level::Control,
            "global" => {
                self.global.clear();
                self.master.clear();
                self.group.clear();
                Level::Global
            }
            "master" => {
                self.master.clear();
                self.group.clear();
                Level::Master
            }
            "group" => {
                self.group.clear();
                Level::Group
            }
            "region" => {
                self.region = Some((Vec::new(), self.line));
                Level::Region
            }
            other => {
                self.warn(format!(
                    "unsupported header `<{other}>`; its opcodes are ignored"
                ));
                Level::Ignored
            }
        };
        self.level = Some(level);
    }

    fn opcode(&mut self, name: &str, value: &str) {
        let level = self.level.unwrap_or(Level::Control);
        if level == Level::Ignored {
            return;
        }
        if name == "default_path" {
            self.default_path = value.to_owned();
            return;
        }
        let op = match read_op(name, value, &self.default_path) {
            Ok(op) => op,
            Err(message) => {
                self.warn(message);
                return;
            }
        };
        if let Op::Trigger(false) = op {
            self.warn(format!(
                "`trigger={value}` is not supported; regions using it are skipped"
            ));
        }
        match level {
            Level::Control => self.warn(format!(
                "`{name}` outside a <global>, <master>, <group> or <region> is ignored"
            )),
            Level::Global => self.global.push(op),
            Level::Master => self.master.push(op),
            Level::Group => self.group.push(op),
            Level::Region => {
                if let Some((ops, _)) = self.region.as_mut() {
                    ops.push(op);
                }
            }
            Level::Ignored => {}
        }
    }

    fn finish_region(&mut self) {
        let Some((ops, line)) = self.region.take() else {
            return;
        };
        let mut zone = Zone {
            envelope: SFZ_ENVELOPE,
            ..Zone::default()
        };
        let mut sample = None;
        let mut playable = true;
        // Which of `lokey`/`hikey` was last set to -1 ("never triggered by a key").
        let mut keyless = [false; 2];
        let all = self.global.iter().chain(&self.master).chain(&self.group);
        for op in all.chain(&ops) {
            match op {
                Op::Sample(path) => sample = Some(path.clone()),
                Op::Trigger(attack) => playable = *attack,
                Op::NoKey { lo, hi } => {
                    keyless[0] |= *lo;
                    keyless[1] |= *hi;
                }
                op => {
                    match op {
                        Op::LoKey(_) => keyless[0] = false,
                        Op::HiKey(_) => keyless[1] = false,
                        Op::Key(_) => keyless = [false; 2],
                        _ => {}
                    }
                    apply(&mut zone, op);
                }
            }
        }
        if !playable {
            return;
        }
        if keyless != [false; 2] {
            self.warnings.push(SfzWarning {
                line,
                message:
                    "region is never triggered by a key (`lokey`/`hikey`/`key` -1) and is skipped"
                        .into(),
            });
            return;
        }
        if zone.seq_position > zone.seq_length.max(1) {
            self.warnings.push(SfzWarning {
                line,
                message: format!(
                    "`seq_position={}` is past `seq_length={}`; it is clamped to {}",
                    zone.seq_position,
                    zone.seq_length.max(1),
                    zone.seq_length.max(1)
                ),
            });
            zone.seq_position = zone.seq_length.max(1);
        }
        match sample {
            Some(sample) => self.regions.push(SfzRegion { sample, zone, line }),
            None => self.warnings.push(SfzWarning {
                line,
                message: "region has no `sample` and is skipped".into(),
            }),
        }
    }
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Where the value starting at `start` ends: at a header, or at whitespace followed by the next
/// `opcode=`.
fn value_end(bytes: &[u8], start: usize) -> usize {
    let mut k = start;
    while k < bytes.len() {
        if bytes[k] == b'<' {
            return k;
        }
        if bytes[k].is_ascii_whitespace() {
            let mut m = k;
            while m < bytes.len() && bytes[m].is_ascii_whitespace() {
                m += 1;
            }
            let mut p = m;
            while p < bytes.len() && is_ident(bytes[p]) {
                p += 1;
            }
            if p > m && p < bytes.len() && bytes[p] == b'=' {
                return k;
            }
        }
        k += 1;
    }
    bytes.len()
}

/// Reads one opcode, or says why it is skipped.
fn read_op(name: &str, value: &str, default_path: &str) -> Result<Op, String> {
    let bad = || format!("invalid value `{value}` for `{name}` is ignored");
    let number = || value.parse::<f64>().ok().filter(|v| v.is_finite());
    let ranged = |min: f64, max: f64| number().filter(|v| (min..=max).contains(v)).ok_or_else(bad);
    let count = |min: f64| {
        number()
            .filter(|v| *v >= min && *v <= u32::MAX as f64)
            .map(|v| v.round() as u32)
            .ok_or_else(bad)
    };
    let frames = || {
        number()
            .filter(|v| *v >= 0.0)
            .map(|v| v.round() as u64)
            .ok_or_else(bad)
    };
    let key = || parse_key(value).ok_or_else(bad);
    let velocity = || ranged(0.0, 127.0).map(|v| v.round() as u8);
    Ok(match name {
        "sample" => {
            if value.is_empty() {
                return Err(bad());
            }
            // `*silence` and the other built-in generators are names, not paths.
            if value.starts_with('*') {
                Op::Sample(value.to_owned())
            } else {
                Op::Sample(format!("{default_path}{value}"))
            }
        }
        "lokey" | "hikey" | "key" if number() == Some(-1.0) => Op::NoKey {
            lo: name != "hikey",
            hi: name != "lokey",
        },
        "lokey" => Op::LoKey(key()?),
        "hikey" => Op::HiKey(key()?),
        "key" => Op::Key(key()?),
        "pitch_keycenter" => Op::KeyCenter(key()?),
        "pitch_keytrack" => Op::KeyTrack(ranged(-1200.0, 1200.0)?),
        "lovel" => Op::LoVel(velocity()?),
        "hivel" => Op::HiVel(velocity()?),
        "transpose" => Op::Transpose(ranged(-127.0, 127.0)?.round() as i32),
        "tune" => Op::Tune(ranged(-9600.0, 9600.0)?),
        "volume" => Op::Volume(ranged(-144.0, 24.0)?),
        "pan" => Op::Pan(ranged(-100.0, 100.0)?),
        "amp_veltrack" => Op::VelTrack(ranged(0.0, 100.0)?),
        "offset" => Op::Offset(frames()?),
        "end" if number().is_some_and(|v| v <= 0.0) => Op::Silent,
        "end" => Op::End(frames()?),
        "loop_mode" | "loopmode" => Op::LoopMode(match value {
            "no_loop" => LoopMode::NoLoop,
            "one_shot" => LoopMode::OneShot,
            "loop_continuous" => LoopMode::Continuous,
            "loop_sustain" => LoopMode::Sustain,
            _ => return Err(bad()),
        }),
        "loop_start" | "loopstart" => Op::LoopStart(frames()?),
        "loop_end" | "loopend" => Op::LoopEnd(frames()?),
        "seq_length" => Op::SeqLength(count(1.0)?),
        "seq_position" => Op::SeqPosition(count(1.0)?),
        "ampeg_attack" => Op::Attack(ranged(0.0, 100.0)?),
        "ampeg_decay" => Op::Decay(ranged(0.0, 100.0)?),
        "ampeg_sustain" => Op::Sustain(ranged(0.0, 100.0)? / 100.0),
        "ampeg_release" => Op::Release(ranged(0.0, 100.0)?),
        "group" => Op::Group(count(0.0)?),
        "off_by" => Op::OffBy(count(0.0)?),
        "off_mode" => Op::OffMode(match value {
            "fast" => OffMode::Fast,
            "normal" => OffMode::Normal,
            _ => return Err(bad()),
        }),
        "trigger" => Op::Trigger(value == "attack"),
        _ => return Err(format!("unsupported opcode `{name}` is ignored")),
    })
}

fn apply(zone: &mut Zone, op: &Op) {
    match *op {
        Op::LoKey(k) => zone.lokey = k,
        Op::HiKey(k) => zone.hikey = k,
        Op::Key(k) => {
            zone.lokey = k;
            zone.hikey = k;
            zone.keycenter = k;
        }
        Op::KeyCenter(k) => zone.keycenter = k,
        Op::KeyTrack(t) => zone.keytrack = t,
        Op::LoVel(v) => zone.lovel = v,
        Op::HiVel(v) => zone.hivel = v,
        Op::Transpose(t) => zone.transpose = t,
        Op::Tune(t) => zone.tune = t,
        Op::Volume(v) => zone.volume = v,
        Op::Pan(p) => zone.pan = p,
        Op::VelTrack(t) => zone.amp_veltrack = t,
        Op::Offset(o) => zone.offset = o,
        Op::End(e) => {
            zone.end = Some(e);
            zone.silent = false;
        }
        Op::Silent => zone.silent = true,
        Op::LoopMode(m) => zone.loop_mode = Some(m),
        Op::LoopStart(s) => zone.loop_start = Some(s),
        Op::LoopEnd(e) => zone.loop_end = Some(e),
        Op::SeqLength(n) => zone.seq_length = n,
        Op::SeqPosition(n) => zone.seq_position = n,
        Op::Attack(t) => zone.envelope.attack = Some(t),
        Op::Decay(t) => zone.envelope.decay = Some(t),
        Op::Sustain(s) => zone.envelope.sustain = Some(s),
        Op::Release(t) => zone.envelope.release = Some(t),
        Op::Group(g) => zone.group = g,
        Op::OffBy(g) => zone.off_by = g,
        Op::OffMode(m) => zone.off_mode = m,
        Op::Sample(_) | Op::Trigger(_) | Op::NoKey { .. } => {}
    }
}

/// A key as a MIDI number (0 to 127) or a note name (`c4` = 60, `f#3`, `eb-1`).
fn parse_key(value: &str) -> Option<u8> {
    if let Ok(number) = value.parse::<f64>() {
        return (number.is_finite() && (0.0..=127.0).contains(&number))
            .then(|| number.round() as u8);
    }
    let mut chars = value.chars();
    let letter = chars.next()?.to_ascii_lowercase();
    let mut class: i32 = match letter {
        'c' => 0,
        'd' => 2,
        'e' => 4,
        'f' => 5,
        'g' => 7,
        'a' => 9,
        'b' => 11,
        _ => return None,
    };
    let rest = chars.as_str();
    let rest = if let Some(r) = rest.strip_prefix('#') {
        class += 1;
        r
    } else if let Some(r) = rest.strip_prefix('b') {
        class -= 1;
        r
    } else {
        rest
    };
    let octave: i32 = rest.parse().ok()?;
    let key = (octave + 1) * 12 + class;
    u8::try_from(key).ok().filter(|k| *k <= 127)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sfz_reads_note_names() {
        assert_eq!(parse_key("c4"), Some(60));
        assert_eq!(parse_key("C#4"), Some(61));
        assert_eq!(parse_key("db4"), Some(61));
        assert_eq!(parse_key("b3"), Some(59));
        assert_eq!(parse_key("bb3"), Some(58));
        assert_eq!(parse_key("c-1"), Some(0));
        assert_eq!(parse_key("g9"), Some(127));
        assert_eq!(parse_key("g#9"), None);
        assert_eq!(parse_key("h4"), None);
        assert_eq!(parse_key("64"), Some(64));
    }

    #[test]
    fn sfz_strips_line_and_block_comments() {
        let mut open = false;
        assert_eq!(strip_comments("a=1 // b=2", &mut open).trim(), "a=1");
        assert_eq!(strip_comments("a=1 /* b=2", &mut open).trim(), "a=1");
        assert!(open);
        assert_eq!(strip_comments("still */ c=3", &mut open).trim(), "c=3");
        assert!(!open);
    }

    #[test]
    fn sfz_values_run_to_the_next_opcode() {
        let map = parse("<region> sample=My Piano/C 4.wav lokey=60 hikey=c5<region>sample=x.wav");
        assert_eq!(map.warnings, []);
        assert_eq!(map.regions[0].sample, "My Piano/C 4.wav");
        assert_eq!(
            (map.regions[0].zone.lokey, map.regions[0].zone.hikey),
            (60, 72)
        );
        assert_eq!(map.regions[1].sample, "x.wav");
    }
}
