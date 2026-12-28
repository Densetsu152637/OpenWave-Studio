//! The tool catalog: names, descriptions and input schemas, and the typed [`ToolCall`] a request
//! turns into.
//!
//! Every tool is declared once in the `tools!` table below, which generates the [`ToolCall`]
//! enum, the argument parsing and the catalog, so a tool cannot exist without a schema or the
//! other way around. Schemas come from `schemars` over the argument structs; the `edit` tool's
//! schema therefore carries the full `EditCommand` shape from `ow-model`.
//!
//! Argument field names are snake_case, like the model's own edit commands.

use ow_model::midi::{MidiEdit, MidiRecordMode};
use ow_model::{AutomationTarget, EditCommand, MixerRef};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

/// What a tool takes when it takes nothing.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoArgs {}

/// Arguments of `edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditArgs {
    /// The edits, applied in order. One command is one undo step. Several commands are applied
    /// as one transaction (one undo step named `label`): if any command is refused, every
    /// command of the call is reverted and the error names the refused one.
    #[schemars(length(min = 1))]
    pub commands: Vec<EditCommand>,
    /// Undo-menu name of the step when `commands` holds more than one command.
    #[serde(default)]
    pub label: Option<String>,
}

/// Arguments of `alloc_ids`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AllocIdsArgs {
    /// How many ids to reserve (at most 1024).
    pub count: u32,
}

/// What `transport` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransportAction {
    /// Start playback from the current position.
    Play,
    /// Stop playback (also ends a recording and adds the takes); the position holds.
    Stop,
    /// Move the position to `beats`.
    Locate,
    /// Report whether the engine runs, the position and the audio state.
    Status,
}

/// Arguments of `transport`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TransportArgs {
    /// What to do.
    pub action: TransportAction,
    /// Position in beats (quarter notes from the start) for `locate`.
    #[serde(default)]
    pub beats: Option<f64>,
}

/// What `project` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectAction {
    /// Start an empty project.
    New,
    /// Open the `.owave` bundle at `path`.
    Open,
    /// Save to where the project came from.
    Save,
    /// Save to the bundle `path` (`.owave` is added when missing).
    SaveAs,
    /// List the recent projects and the templates.
    StartInfo,
    /// Start an unsaved project from the template with the id `template`.
    NewFromTemplate,
    /// Save the open project as a new template named `template`.
    SaveAsTemplate,
    /// Write a self-contained copy of the project (with all its media) to the new bundle
    /// `path`; the open project stays as it is.
    SaveCopy,
}

/// Arguments of `project`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectArgs {
    /// What to do.
    pub action: ProjectAction,
    /// The bundle path for `open`, `save_as` and `save_copy`.
    #[serde(default)]
    pub path: Option<String>,
    /// For `new_from_template` the template's id from `start_info`, for `save_as_template`
    /// the new template's name.
    #[serde(default)]
    pub template: Option<String>,
    /// Required (true) by `new` and `open` when the open project has unsaved changes, which
    /// they discard.
    #[serde(default)]
    pub discard_changes: bool,
    /// Required (true) by `save_as` when `path` already exists, which it replaces.
    #[serde(default)]
    pub overwrite: bool,
}

/// Arguments of `import_audio`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportAudioArgs {
    /// Absolute path of the audio file (WAV, FLAC, MP3, OGG and the other formats the app reads).
    pub path: String,
}

/// What `library_scan` does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LibraryScanAction {
    /// Start scanning the library folders and answer at once (the default); the scan goes on in
    /// the background, follow it with `status`.
    #[default]
    Scan,
    /// Report the running scan's progress, or the last scan's result.
    Status,
    /// Stop the running scan.
    Cancel,
}

/// Arguments of `library_scan`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibraryScanArgs {
    /// What to do; `scan` when omitted.
    #[serde(default)]
    pub action: LibraryScanAction,
    /// For `scan`: analyse every file again, also those unchanged since the last scan.
    #[serde(default)]
    pub force: bool,
}

/// Arguments of `library_search`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibrarySearchArgs {
    /// Words that must each appear in the file name, folder or tags.
    #[serde(default)]
    pub text: Option<String>,
    /// Tags that must all be present (tags come from folder and file names).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Lowest tempo in beats per minute.
    #[serde(default)]
    pub bpm_min: Option<f64>,
    /// Highest tempo in beats per minute.
    #[serde(default)]
    pub bpm_max: Option<f64>,
    /// Also accept files at half or double a tempo inside the range.
    #[serde(default)]
    pub include_half_double: bool,
    /// Required key, such as `Am`, `F#`, `C#min` or `Ebmajor` (a bare note is major).
    #[serde(default)]
    pub key: Option<String>,
    /// Most files to list (default 50, at most 500); `matched` always reports the total.
    #[serde(default)]
    pub limit: Option<u32>,
}

/// What `library_preview` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LibraryPreviewAction {
    /// Play the file through the output in the project's tempo.
    Start,
    /// Stop the preview.
    Stop,
}

/// Arguments of `library_preview`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibraryPreviewArgs {
    /// Start or stop.
    pub action: LibraryPreviewAction,
    /// For `start`: the absolute path of a file listed by `library_search`.
    #[serde(default)]
    pub path: Option<String>,
    /// For `start`: pitch shift in semitones (default 0).
    #[serde(default)]
    pub semitones: Option<f64>,
}

/// What `record` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecordAction {
    /// Arm or disarm an audio track for recording.
    Arm,
    /// Start recording on every armed track from the current position.
    Start,
    /// Stop recording (and playback); the takes become clips.
    Stop,
}

/// Arguments of `record`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordArgs {
    /// What to do.
    pub action: RecordAction,
    /// The audio track id for `arm`.
    #[serde(default)]
    pub track: Option<u64>,
    /// For `arm`: true arms the track (the default), false disarms it.
    #[serde(default)]
    pub armed: Option<bool>,
    /// For `start`, what recording on a MIDI track does to the clips already on it: `replace`
    /// (the default), `overdub` or `loop-merge`.
    #[serde(default)]
    pub midi_mode: Option<MidiRecordMode>,
}

/// What `automation` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutomationAction {
    /// Touch, move or release a control (`phase`), as a hand on a fader does.
    Touch,
    /// Arm MIDI learn: the next control change from any MIDI input is mapped to `target`.
    Learn,
    /// Disarm MIDI learn.
    LearnCancel,
    /// Report what is being recorded and whether MIDI learn is armed.
    Status,
}

/// The phase of a touch gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TouchPhase {
    /// The control is grabbed at `value`.
    Begin,
    /// The control moved to `value`.
    Move,
    /// The control is let go.
    End,
}

/// Arguments of `automation`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AutomationArgs {
    /// What to do.
    pub action: AutomationAction,
    /// The parameter, for `touch` and `learn`: `{"type":"strip","strip":{"track":5},"param":"gain"}`
    /// (params `gain` in dB, `pan` -1 to 1, `mute` 0 or 1, `{"send":<bus id>}` in dB) or
    /// `{"type":"device","device":7,"param":2}`.
    #[serde(default)]
    pub target: Option<AutomationTarget>,
    /// For `touch`: `begin`, `move` or `end`.
    #[serde(default)]
    pub phase: Option<TouchPhase>,
    /// For `touch` `begin` and `move`: the value in the target's units.
    #[serde(default)]
    pub value: Option<f64>,
    /// For `learn`: the value at controller value 0 (default: the bottom of the target's
    /// range).
    #[serde(default)]
    pub min: Option<f64>,
    /// For `learn`: the value at controller value 127 (default: the top of the range).
    #[serde(default)]
    pub max: Option<f64>,
}

/// Arguments of `midi_edit`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MidiEditArgs {
    /// The MIDI clip to edit.
    pub clip: u64,
    /// The operation, for example `{"op":"quantize","grid":0.25,"strength":1}`; the schema lists
    /// quantize, legato, humanize, transpose, velocity_scale and velocity_set.
    pub edit: MidiEdit,
    /// Indices into the clip's `notes` array (as `get_project` lists them) to edit; the other
    /// notes stay as they are. Omit for every note.
    #[serde(default)]
    pub notes: Option<Vec<usize>>,
}

/// Arguments of `import_midi`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportMidiArgs {
    /// Absolute path of a `.mid` or `.midi` file (format 0 or 1, at most 32 MiB).
    pub path: String,
    /// An existing MIDI track to put every clip on. Omit to create a new MIDI track (with a
    /// synth) for each track of the file.
    #[serde(default)]
    pub track: Option<u64>,
    /// Beats to move everything later by (default 0).
    #[serde(default)]
    pub start_beat: Option<f64>,
    /// Replace the project's tempo map with the file's tempo changes (default false).
    #[serde(default)]
    pub apply_tempo: bool,
}

/// What `sampler` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SamplerAction {
    /// Load an SFZ file (`path`); its samples are imported into the media pool.
    LoadSfz,
    /// Load one audio file (`path`) across the keyboard from `root_key`.
    LoadSample,
    /// Remove the program; the sampler is silent.
    Clear,
    /// Load one audio file (`path`) onto drum machine pad `pad` (`builtin.drum` only).
    LoadPad,
    /// Empty drum machine pad `pad` (`builtin.drum` only).
    ClearPad,
}

/// Arguments of `sampler`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SamplerArgs {
    /// The sampler device: a device of kind `builtin.sampler` or `builtin.drum` (for example a
    /// MIDI track's instrument).
    pub device: u64,
    /// What to do.
    pub action: SamplerAction,
    /// Absolute path of the `.sfz` file (`load_sfz`) or the audio file (`load_sample`).
    #[serde(default)]
    pub path: Option<String>,
    /// `load_sample`: the key the sample plays at its recorded pitch (0 to 127). Omitted, the
    /// root key stored in the file (a WAV `smpl` chunk), else 60 (middle C).
    #[serde(default)]
    pub root_key: Option<u8>,
    /// `load_sample` and `load_pad`: play to the end whatever the key does (drum hits).
    /// Otherwise the note-off releases the sample and a loop stored in the file sustains it.
    /// Omitted: false for `load_sample`, true for `load_pad`.
    #[serde(default)]
    pub one_shot: Option<bool>,
    /// `load_pad` and `clear_pad`: the drum machine pad, 0 to 15 (pad 0 plays key 36, the
    /// kick in General MIDI; pad `p` plays key 36 + p).
    #[serde(default)]
    pub pad: Option<u8>,
}

/// Arguments of `export_midi`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportMidiArgs {
    /// Absolute path of the `.mid` or `.midi` file to write.
    pub path: String,
    /// Export only these MIDI clips.
    #[serde(default)]
    pub clips: Vec<u64>,
    /// Export all MIDI clips of these tracks. With neither `clips` nor `tracks`, every MIDI
    /// track is exported.
    #[serde(default)]
    pub tracks: Vec<u64>,
    /// Replace the file when it exists (default false).
    #[serde(default)]
    pub overwrite: bool,
}

/// Arguments of `analyze`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnalyzeArgs {
    /// The strip to hear after its fader: `{"type":"track","id":N}`, a bus, or `{"type":"master"}`.
    /// Omit for the master (the whole mix).
    #[serde(default)]
    pub strip: Option<MixerRef>,
    /// First beat to analyse; omit for the start of the project.
    #[serde(default)]
    pub start_beat: Option<f64>,
    /// Beat to stop at (exclusive); omit for the end of the last clip plus the export tail.
    #[serde(default)]
    pub end_beat: Option<f64>,
}

/// Loudness normalisation of an export.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NormalizeArgs {
    /// Integrated loudness to reach, in LUFS (for example -14).
    pub target_lufs: f64,
    /// True-peak ceiling in dBTP (for example -1): the gain is lowered when reaching the target
    /// would exceed it. It is a plain gain; nothing is limited or clipped.
    pub true_peak_ceiling_db: f64,
}

/// The file format of an audio export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AudioFormat {
    /// 16-bit integer WAV.
    Wav16,
    /// 24-bit integer WAV.
    Wav24,
    /// 32-bit float WAV.
    Wav32f,
    /// 16-bit FLAC.
    Flac16,
    /// 24-bit FLAC.
    Flac24,
}

/// Which part of the project to export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AudioScope {
    /// The whole mix.
    Mix,
    /// One file per track and bus feeding the master, without master processing.
    Stems,
    /// The beats `start_beat` to `end_beat`.
    Selection,
    /// The project's loop range.
    Loop,
}

/// Arguments of `export_wav`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportWavArgs {
    /// Absolute path of the file to write, ending in `.wav` or `.flac` as `format` says. A stem
    /// export writes its files beside it, named after it.
    pub path: String,
    /// Sample format; omit for 32-bit float WAV.
    #[serde(default)]
    pub format: Option<AudioFormat>,
    /// What to export; omit for the whole mix.
    #[serde(default)]
    pub scope: Option<AudioScope>,
    /// First beat of a `selection` export.
    #[serde(default)]
    pub start_beat: Option<f64>,
    /// Beat a `selection` export stops at (exclusive).
    #[serde(default)]
    pub end_beat: Option<f64>,
    /// Scale the mix to a loudness first; omit to export it as rendered.
    #[serde(default)]
    pub normalize: Option<NormalizeArgs>,
    /// Required (true) when the file already exists, which it replaces.
    #[serde(default)]
    pub overwrite: bool,
}

/// What `audio_settings` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AudioAction {
    /// List the audio backends and devices and the MIDI inputs.
    ListDevices,
    /// Report the stored preferences.
    Get,
    /// Change preferences (`preferences` is merged into the stored ones).
    Set,
    /// Start a new round of reopen attempts after the engine gave up on the audio device.
    Retry,
    /// Turn the 440 Hz test tone on or off (`on`).
    TestTone,
}

/// Arguments of `audio_settings`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudioSettingsArgs {
    /// What to do.
    pub action: AudioAction,
    /// For `set`: the preference fields to change, in the shape `get` reports (camelCase), for
    /// example `{"audio":{"backend":"","outputDevice":"Speakers","sampleRate":48000,"bufferFrames":256}}`.
    /// Objects are merged field by field; `null` clears an optional field. The AI control
    /// setting cannot be changed from here.
    #[serde(default)]
    pub preferences: Option<Value>,
    /// For `test_tone`: true starts it, false stops it.
    #[serde(default)]
    pub on: Option<bool>,
}

/// What `plugin_editor` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorAction {
    /// Open the plugin's own editor window.
    Open,
    /// Close it.
    Close,
}

/// Arguments of `scan_plugins`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScanPluginsArgs {
    /// Scan every plugin file again, also those that did not change since the last scan (and
    /// those that crashed it before). By default unchanged files are answered from the cache.
    #[serde(default)]
    pub force: bool,
}

/// Arguments of `plugin_editor`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginEditorArgs {
    /// Open or close.
    pub action: EditorAction,
    /// The device id of the hosted plugin (a device in the project whose kind starts with
    /// `clap:`, `vst3:`, `au:` or `lv2:`).
    pub device: u64,
}

/// Arguments of `read_device_readout`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeviceReadoutArgs {
    /// The device id of a measuring device in the project (`builtin.tuner`,
    /// `builtin.spectrum`, `builtin.eq`). Leave it out to read every measuring device the
    /// engine runs.
    #[serde(default)]
    pub device: Option<u64>,
}

/// One tool as `tools/list` shows it.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    /// The tool name.
    pub name: &'static str,
    /// What it does, for the model.
    pub description: &'static str,
    /// JSON Schema of its arguments (an object schema).
    pub input_schema: Value,
}

fn schema_of<T: JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T)).unwrap_or(Value::Null)
}

/// Why a request could not become a [`ToolCall`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// No tool has that name.
    Unknown(String),
    /// The arguments do not fit the tool's schema.
    Arguments(String),
}

macro_rules! tools {
    ($($variant:ident($args:ty) = $name:literal, $description:literal;)*) => {
        /// A tool call with typed arguments.
        #[derive(Debug, Clone)]
        pub enum ToolCall {
            $(
                #[doc = $description]
                $variant($args),
            )*
        }

        /// Every tool name, in catalog order.
        pub const TOOL_NAMES: &[&str] = &[$($name),*];

        impl ToolCall {
            /// Turns a `tools/call` request into a typed call.
            pub fn parse(name: &str, arguments: Value) -> Result<Self, ParseError> {
                let arguments = if arguments.is_null() {
                    Value::Object(serde_json::Map::new())
                } else {
                    arguments
                };
                match name {
                    $(
                        $name => serde_json::from_value::<$args>(arguments)
                            .map(Self::$variant)
                            .map_err(|error| ParseError::Arguments(error.to_string())),
                    )*
                    other => Err(ParseError::Unknown(other.to_owned())),
                }
            }

            /// The tool's name.
            pub fn name(&self) -> &'static str {
                match self {
                    $(Self::$variant(_) => $name,)*
                }
            }
        }

        /// The catalog `tools/list` answers with.
        pub fn catalog() -> Vec<ToolSpec> {
            vec![$(
                ToolSpec {
                    name: $name,
                    description: $description,
                    input_schema: schema_of::<$args>(),
                },
            )*]
        }
    };
}

tools! {
    GetProject(NoArgs) = "get_project",
        "Read the whole open project as the UI shows it: settings, tempo and time-signature maps, tracks (with their strip settings: volume, pan, mute, solo, output routing, sends), buses, the master strip, clips (MIDI clips with their notes), patterns, the media pool, devices with their current parameter values, automation lanes, markers. Also the history state (can_undo, can_redo, dirty, armed_tracks, missing_media, engine_error) and the saved project path. All ids are numbers, unique across every kind of entity.";
    GetDeviceTypes(NoArgs) = "get_device_types",
        "List the device kinds that can be added as a track's instrument or as an insert effect: each kind's id (the `kind` of a Device), its name and its parameters (id, name, range, default, unit, scale, choice labels). Parameter values are set with the edit tool's set_device_param command, for built-in devices and third-party plugins alike. `builtin` lists the built-in devices and `plugins` the scanned CLAP, VST3, (macOS) Audio Unit and (Linux) LV2 plugins (kind `clap:<plugin id>`, `vst3:<class id>`, `au:<type>:<subtype>:<maker>` or `lv2:<plugin URI>`; instruments are added as a MIDI track's instrument, effects as inserts). A plugin's state is saved with the project.";
    Edit(EditArgs) = "edit",
        "Change the project with edit commands, exactly as the UI does (the UI updates live and every call is an undo step). Anything a user can do to the project is an edit command: add, remove and move tracks and buses, add and move clips, notes, devices and sends, set volume, pan, mute, solo, output routing, tempo, markers and project settings. New entities need ids: reserve them with alloc_ids first and use them in the command (insert_track takes a bundle with the track, its clips and its devices). Read get_project to see ids and current values. Pass several commands to apply them atomically as one undo step.";
    AllocIds(AllocIdsArgs) = "alloc_ids",
        "Reserve fresh entity ids for the entities that your next edit commands create (tracks, buses, clips, devices, patterns, markers, lanes). Ids are unique across all kinds and never reused.";
    Undo(NoArgs) = "undo",
        "Revert the latest undo step (an edit call, or a UI action). Fails when there is nothing to undo or a transaction is open.";
    Redo(NoArgs) = "redo",
        "Reapply the latest undone step.";
    Transport(TransportArgs) = "transport",
        "Control playback: play, stop, locate to a position in beats, or status (engine and audio device state, position in frames and beats, `moving`, true while playing or counting in; `counting_in` and `recording` tell them apart). Playback is audible on the user's audio device.";
    Project(ProjectArgs) = "project",
        "Project files: new, open and save, or save_as (a project is a `.owave` bundle directory); start_info lists recent projects and templates, new_from_template and save_as_template use templates, save_copy writes a self-contained copy to a new bundle. new and open discard unsaved changes, so they need discard_changes=true when the project is dirty (get_project shows dirty). save_as onto an existing path needs overwrite=true. This reads and writes the user's files with the user's own file access.";
    ImportAudio(ImportAudioArgs) = "import_audio",
        "Decode an audio file, convert it to the project's sample rate and add it to the media pool. Answers the media id; place it on the timeline by adding an audio clip that references the media id with the edit tool. The same content is not added twice.";
    LibraryScan(LibraryScanArgs) = "library_scan",
        "Scan the loop and sample library (the call starts the scan and answers at once with `scanning: true`; poll with action `status` until `scanning` is false): the folders listed in the preferences (audio_settings set `{\"paths\":{\"libraryDirs\":[\"/absolute/folder\"]}}`) are read recursively and every WAV, AIFF, FLAC, Ogg and MP3 file is analysed for tempo, key and length (unchanged files come from a cache unless force is true). Tags come from folder and file names. action `status` reports a running scan's progress or the last result, `cancel` stops it. Search the result with library_search.";
    LibrarySearch(LibrarySearchArgs) = "library_search",
        "Search the scanned loop and sample library by words, tags, tempo range (bpm_min, bpm_max, optionally also half and double time) and key. Answers each file's absolute path, tempo (`bpm`, from the file name or detected), key, length and tags. Add a file to the project with import_audio (answers the media with its detected tempo) and an edit that adds a clip whose audio content has `warp` {mode: follow_tempo, source_bpm, markers: [], transpose_semitones: 0}.";
    LibraryPreview(LibraryPreviewArgs) = "library_preview",
        "Play a file of the library through the audio output, stretched to the project's tempo, so the user hears it in time with the project (start with a path from library_search, stop ends it). One preview plays at a time; a new one replaces it.";
    Record(RecordArgs) = "record",
        "Record audio and MIDI: arm or disarm a track, start recording on the armed tracks from the current position, stop. The takes become clips when recording stops (one undo step). Audio tracks need an audio input device (see audio_settings); MIDI tracks record the connected MIDI inputs (audio_settings lists and sets them) and need none. An armed MIDI track also plays what is played through its instrument. `midi_mode` on `start` says what recording on a MIDI track does to the clips there: `replace` (default: the new clip replaces what is under its range; with a loop each pass is a clip of its own over the loop, the last unmuted and the earlier ones muted), `overdub` (the notes join the clip they fall in, every pass adds) or `loop-merge` (every pass of a loop is merged into one clip that replaces the loop range). A MIDI take is positioned by when the message arrived, with no latency compensation. The project decides the rest: for audio the settings' loop_range makes every loop pass a take (clips with `take` set; the last pass plays, choose another with the edit set_active_take), punch_enabled with punch_range records only inside the range, and count_in_bars counts in first. A track records the input channels of its `input` (edit set_track_input) and can be heard while it records (edit set_track_monitor).";
    MidiEdit(MidiEditArgs) = "midi_edit",
        "Change the notes of a MIDI clip with a note operation computed by OpenWave, so the result is exactly what the piano roll gives (one undo step): quantize (grid in beats, strength 0 to 1, optionally lengths), legato (each note up to the next note start, on any key or the same key), humanize (seeded, repeatable timing and velocity jitter), transpose (semitones; notes leaving 0 to 127 are removed), velocity_scale and velocity_set. `notes` limits it to some notes by index. The answer gives the note counts before and after.";
    ImportMidi(ImportMidiArgs) = "import_midi",
        "Read a Standard MIDI File (format 0 or 1) and add one MIDI clip per file track that holds notes or control changes, onto new MIDI tracks with a synth (or all onto the MIDI track `track`). Clips start where the file's music starts (rounded down to a beat) plus `start_beat`; the file's tempo changes are used only with `apply_tempo`. One undo step. Reads a file with the user's own file access.";
    ExportMidi(ExportMidiArgs) = "export_midi",
        "Write MIDI clips to a Standard MIDI File (format 1: a tempo track, then one track per MIDI track, at the clips' positions). Export chosen `clips`, all clips of chosen `tracks`, or every MIDI track. Only `.mid` and `.midi` paths are written, and an existing file needs overwrite=true.";
    Analyze(AnalyzeArgs) = "analyze",
        "Render the project offline (the master, or one strip after its fader; the whole project or a beat range) and measure it: integrated, short-term maximum and momentary maximum loudness (LUFS, ITU-R BS.1770-4), true peak (dBTP), sample peak, RMS, crest factor, stereo correlation and eight frequency-band energies. Use it to check a mix and to find how far to move the levels.";
    ExportWav(ExportWavArgs) = "export_wav",
        "Render the project (the mix, stems, a beat selection or the loop range) to a stereo WAV (16, 24 or 32-bit float) or FLAC file, optionally normalised to a target integrated loudness with a true-peak ceiling (a plain gain). Answers the file written, what normalisation did and the measurements of what was written. Writes a file with the user's own file access; an existing file needs overwrite=true.";
    AudioSettings(AudioSettingsArgs) = "audio_settings",
        "Audio and MIDI device settings: list the backends, devices and MIDI inputs; get or set the preferences (audio backend, output and input device, sample rate, buffer size, MIDI inputs); retry a failed audio device; toggle the test tone.";
    ScanPlugins(ScanPluginsArgs) = "scan_plugins",
        "Scan for third-party CLAP, VST3, (macOS) Audio Unit and (Linux) LV2 plugins: the standard plugin folders of this OS, the CLAP_PATH, VST3_PATH and LV2_PATH folders, the extra plugin folders of the preferences (Audio Units come from the macOS component registry, not from folders) (audio_settings set `{\"paths\":{\"pluginDirs\":[\"/absolute/folder\"]}}`). Each plugin file or Audio Unit is loaded in a separate process, so a plugin that crashes or hangs is skipped and reported, not fatal; files that did not change are answered from the cache unless force is true. Answers the usable plugins (their `kind` is what a device's kind is set to) and the files that failed.";
    ListPlugins(NoArgs) = "list_plugins",
        "List the plugins the last scan found and the plugin files it had to skip (crashed, timed out or failed to load), without scanning again.";
    Automation(AutomationArgs) = "automation",
        "Automation recording and MIDI learn. Lanes themselves are edit commands: add_lane, replace_lane and remove_lane (a lane's target is a device parameter by device id and parameter id, or a strip's gain, pan, mute or the level of its sends to one bus; its points are {beat, value, curve -1..1, shape curve|s_curve|hold} in beat order), set_automation_mode on a strip (off: lanes ignored; read: lanes play, the default; touch, latch, write: lanes play and controls record while the transport plays) and set_midi_mappings. This tool does what a hand on a control does: action touch with phase begin, move (with value) and end, while playing on a strip in touch, latch or write mode, overrides the lane and records; when playback stops the recording is thinned and merged into the lane as one undo step (touch glides back to the lane on release, latch holds the last value until stop, write records the whole pass). Answers recording=false when nothing records (stopped, or a read or off strip); then set the value with an edit instead. learn arms MIDI learn for target: the next control change from a MIDI input becomes a mapping (set_midi_mappings edit), and later changes of that controller move the parameter (recorded like a touch while playing in a recording mode). learn_cancel disarms it; status reports the targets being recorded and the armed learn target.";
    ReadDeviceReadout(DeviceReadoutArgs) = "read_device_readout",
        "Read what a measuring device hears right now, as its panel shows it: a tuner (`builtin.tuner`: detected, frequency_hz, note, note_name such as A4, cents -50 to 50, clarity, level_db), a spectrum analyzer (`builtin.spectrum`) or the analyzer of the EQ (`builtin.eq`): `spectrum.band_hz` (64 band centres, 20 Hz to 20 kHz) and `spectrum.levels_db` (dBFS, a full-scale sine reads 0, floor -120). Values come from the live engine while audio runs (play the project, or monitor an input); `generation` grows with every update, so an unchanged value means the device is not running (bypassed, or audio stopped). A device analyses only while its readout is read; when nobody read it in the last second this tool switches it on and answers about 200 ms later, so one call returns current values. Without `device` every measuring device is read.";
    Sampler(SamplerArgs) = "sampler",
        "Give a sampler device (kind `builtin.sampler`, a MIDI track's instrument added with the edit tool) something to play: `load_sfz` reads an SFZ instrument file (the SFZ subset the sampler supports: key and velocity zones, round robin, loops, envelopes, choke groups) and imports every sample it names into the media pool (relative sample paths, after the file's default_path, are resolved from the folder the .sfz file is in; backslashes work); `load_sample` maps one audio file across the keyboard from `root_key` (`one_shot` for drum hits); `clear` removes the program. A drum machine (kind `builtin.drum`: 16 pads on keys 36 to 51, each pad's level, pan, tune and choke group are device parameters 100 + 4 * pad + 0..3) loads one pad at a time: `load_pad` puts one audio file on `pad` (one-shot unless `one_shot` is false) and keeps the other pads, `clear_pad` empties one. Patterns and their step grids, which a drum machine plays, are edit commands (add_pattern, replace_pattern, make_unique and pattern clips). One undo step; the program is saved with the project, and its media cannot be removed from the pool while it uses them. Answers the count of zones that play (regions whose sample is missing are left out), the sample count, the key range, the samples that could not be found (their zones are silent) and what the SFZ reader skipped. Reads files with the user's own file access. The sampler's Attack, Decay, Sustain and Release parameters shape single samples, not SFZ programs, which carry their own envelopes.";
    PluginEditor(PluginEditorArgs) = "plugin_editor",
        "Open or close a hosted plugin's own editor window (CLAP and VST3 on Windows, macOS and Linux; Audio Units on macOS). `device` is the id of a plugin device in the project. Changes made in the window arrive as set_device_param edits (one undo step per gesture). Where this platform cannot show plugin editors the answer says it is unavailable. LV2 plugin windows are not shown, so an LV2 device also answers unavailable. In both cases set the plugin's parameters with the edit tool instead.";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_catalog_entry_has_an_object_schema() {
        let catalog = catalog();
        assert_eq!(catalog.len(), TOOL_NAMES.len());
        for tool in &catalog {
            assert_eq!(
                tool.input_schema["type"], "object",
                "{} must take an object",
                tool.name
            );
            assert!(!tool.description.is_empty());
        }
    }

    #[test]
    fn the_plugin_editor_description_names_no_platform_without_vst3_editors() {
        let catalog = catalog();
        let tool = catalog
            .iter()
            .find(|tool| tool.name == "plugin_editor")
            .unwrap();
        for stale in ["CLAP only on Linux", "Linux shows CLAP", "VST3 on Linux"] {
            assert!(
                !tool.description.contains(stale),
                "plugin_editor still says `{stale}`: {}",
                tool.description
            );
        }
    }

    #[test]
    fn the_scan_and_editor_descriptions_name_audio_units() {
        for tool in catalog() {
            if ["scan_plugins", "plugin_editor"].contains(&tool.name) {
                assert!(
                    tool.description.contains("Audio Unit"),
                    "{}: {}",
                    tool.name,
                    tool.description
                );
            }
        }
        let docs = include_str!("../../../docs/plugins.md");
        let automation = docs
            .lines()
            .find(|line| line.starts_with("- **Automation.**"))
            .expect("the automation line");
        for format in ["CLAP", "VST3", "Audio Unit", "LV2"] {
            assert!(automation.contains(format), "{format}: {automation}");
        }
    }

    #[test]
    fn arguments_parse_and_unknown_fields_are_refused() {
        let call = ToolCall::parse(
            "transport",
            serde_json::json!({"action": "locate", "beats": 4}),
        )
        .unwrap();
        assert_eq!(call.name(), "transport");
        assert!(matches!(
            ToolCall::parse(
                "transport",
                serde_json::json!({"action": "play", "bogus": 1})
            ),
            Err(ParseError::Arguments(_))
        ));
        assert!(matches!(
            ToolCall::parse("get_project", Value::Null),
            Ok(ToolCall::GetProject(_))
        ));
        assert_eq!(
            ToolCall::parse("nope", Value::Null).unwrap_err(),
            ParseError::Unknown("nope".into())
        );
    }

    #[test]
    fn the_scan_plugins_row_of_the_docs_names_lv2() {
        let row = include_str!("../../../docs/mcp.md")
            .lines()
            .find(|line| line.starts_with("| `scan_plugins` |"))
            .expect("docs/mcp.md has no scan_plugins row");
        for text in ["LV2", "`*.lv2` bundle", "`LV2_PATH`"] {
            assert!(row.contains(text), "the scan_plugins row lacks {text}");
        }
    }

    #[test]
    fn the_edit_schema_lists_every_edit_command() {
        use strum::VariantNames as _;
        let edit = catalog()
            .into_iter()
            .find(|tool| tool.name == "edit")
            .unwrap();
        let text = edit.input_schema.to_string();
        for variant in EditCommand::VARIANTS {
            assert!(
                text.contains(&format!("\"{variant}\"")),
                "the edit schema lacks `{variant}`"
            );
        }
    }
}
