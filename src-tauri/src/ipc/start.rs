//! The start screen's side: recent projects, templates and self-contained copies.
//!
//! A shipped template is a project file built into the app; a saved one is an `.owave` bundle
//! under the data directory's `templates/`. Starting from a template gives an unsaved project
//! with its own copy of the media, so saving it never changes the template.

use std::fs;
use std::path::{Path, PathBuf};

use ow_ipc::{Project, RecentProject, Snapshot, StartInfo, TemplateInfo};
use ow_model::{bundle, format};
use tauri::{AppHandle, Manager};

use super::control::PlanTarget;
use super::project::{BUNDLE_EXTENSION, bundle_path};
use super::{IpcState, blocking, lock};
use crate::engine::EngineState;
use crate::prefs::{RECENT_FILE_NAME, RecentProjects};

/// A template shipped with the app.
struct Factory {
    key: &'static str,
    name: &'static str,
    description: &'static str,
    json: &'static str,
}

const FACTORY: &[Factory] = &[
    Factory {
        key: "empty",
        name: "Empty",
        description: "No tracks: build your own.",
        json: include_str!("../../resources/templates/empty.json"),
    },
    Factory {
        key: "beat",
        name: "Beat",
        description: "A drum machine with an empty bar and a synth, ready for samples and notes.",
        json: include_str!("../../resources/templates/beat.json"),
    },
    Factory {
        key: "recording",
        name: "Recording",
        description: "Two audio tracks and a reverb return.",
        json: include_str!("../../resources/templates/recording.json"),
    },
];

/// Longest name of a saved template.
const MAX_TEMPLATE_NAME: usize = 64;

/// Where the recent list and the saved templates live; unset in an `IpcState` without a window
/// until [`IpcState::set_places`].
#[derive(Debug, Clone, Default)]
pub struct Places {
    recent_file: Option<PathBuf>,
    templates_dir: Option<PathBuf>,
}

/// A saved template's name is a single file name.
fn check_template_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_TEMPLATE_NAME
        || name.starts_with('.')
        || name.ends_with('.')
        || name
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\\|?*"#.contains(c))
    {
        return Err(format!(
            "a template name is 1 to {MAX_TEMPLATE_NAME} characters without slashes, colons or other file name symbols"
        ));
    }
    Ok(name)
}

impl IpcState {
    /// Keeps the recent list in `config_dir` and saved templates under `data_dir`.
    pub fn set_places(&self, config_dir: &Path, data_dir: &Path) {
        *lock(&self.places) = Places {
            recent_file: Some(config_dir.join(RECENT_FILE_NAME)),
            templates_dir: Some(data_dir.join("templates")),
        };
    }

    fn recent(&self) -> Option<RecentProjects> {
        lock(&self.places)
            .recent_file
            .clone()
            .map(RecentProjects::at)
    }

    fn templates_dir(&self) -> Result<PathBuf, String> {
        lock(&self.places)
            .templates_dir
            .clone()
            .ok_or_else(|| "there is no folder for templates".to_owned())
    }

    /// Notes that the bundle `path` was opened or saved. A failure costs the shortcut only, so
    /// it never fails the open or save it follows.
    pub(super) fn note_recent(&self, path: &str) {
        if let Some(recent) = self.recent()
            && let Err(error) = recent.record(path)
        {
            eprintln!("[openwave] could not update the recent projects: {error}");
        }
    }

    /// The recent projects and the templates.
    pub fn start_info(&self) -> StartInfo {
        let recent = self
            .recent()
            .map(|recent| recent.list())
            .unwrap_or_default()
            .into_iter()
            .map(|path| RecentProject {
                name: Path::new(&path)
                    .file_stem()
                    .map_or_else(|| path.clone(), |s| s.to_string_lossy().into_owned()),
                path,
            })
            .collect();
        let mut templates: Vec<TemplateInfo> = FACTORY
            .iter()
            .map(|factory| TemplateInfo {
                id: format!("factory:{}", factory.key),
                name: factory.name.into(),
                description: factory.description.into(),
                factory: true,
            })
            .collect();
        let mut saved: Vec<String> = self
            .templates_dir()
            .ok()
            .and_then(|dir| fs::read_dir(dir).ok())
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension().is_some_and(|e| e == BUNDLE_EXTENSION)
                    && path.join(ow_model::PROJECT_FILE).is_file()
            })
            .filter_map(|path| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .collect();
        saved.sort_by_key(|name| name.to_lowercase());
        templates.extend(saved.into_iter().map(|name| TemplateInfo {
            id: format!("user:{name}"),
            name,
            description: String::new(),
            factory: false,
        }));
        StartInfo { recent, templates }
    }

    /// Starts an unsaved project from the template `id` of [`start_info`](Self::start_info).
    /// Nothing changes when the template cannot be loaded.
    pub fn template_new(&self, id: &str, target: &dyn PlanTarget) -> Result<Snapshot, String> {
        self.refuse_while_recording()?;
        let damaged = |error: &dyn std::fmt::Display| format!("the template is damaged: {error}");
        let (mut project, source) = match id.split_once(':') {
            Some(("factory", key)) => {
                let factory = FACTORY
                    .iter()
                    .find(|f| f.key == key)
                    .ok_or_else(|| format!("there is no template {id}"))?;
                let project =
                    format::from_json(factory.json.as_bytes()).map_err(|e| damaged(&e))?;
                (project, None)
            }
            Some(("user", name)) => {
                let name = check_template_name(name)?;
                let dir = self
                    .templates_dir()?
                    .join(format!("{name}.{BUNDLE_EXTENSION}"));
                let project = bundle::load(&dir).map_err(|e| damaged(&e))?;
                (project, Some(dir))
            }
            _ => return Err(format!("there is no template {id}")),
        };
        project.name = "Untitled".into();
        // The new project's own media folder, filled before anything is replaced.
        let media = match &source {
            Some(source) if !project.media_pool.is_empty() => {
                let dir = tempfile::Builder::new()
                    .prefix("openwave-media-")
                    .tempdir()
                    .map_err(|e| format!("could not create a temporary media folder: {e}"))?;
                copy_pool(&project, source, dir.path())?;
                Some(dir)
            }
            _ => None,
        };
        let mut control = lock(&self.control);
        let old_temp = control.temp.take();
        control.ctx.media_root = media
            .as_ref()
            .map_or_else(PathBuf::new, |dir| dir.path().to_path_buf());
        control.ctx.sources.clear();
        if let Some(plugins) = control.plugins() {
            plugins.clear();
        }
        let root = control.ctx.media_root.clone();
        self.prepare_peaks(&root, &project);
        control.temp = media;
        control.replace_project(project, None, target);
        drop(old_temp);
        Ok(control.snapshot())
    }

    /// Saves the open project as the template `name`; an existing one is never replaced.
    /// Returns the template's id.
    pub fn template_save(&self, name: &str) -> Result<String, String> {
        let name = check_template_name(name)?;
        let dir = self.templates_dir()?;
        fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        self.write_copy(&dir.join(format!("{name}.{BUNDLE_EXTENSION}")))?;
        Ok(format!("user:{name}"))
    }

    /// Writes a self-contained copy of the open project to the new bundle `path`: the project
    /// and every media pool file it references. The open project stays where it is, unchanged.
    /// Returns the bundle's path.
    pub fn project_consolidate(&self, path: &Path) -> Result<String, String> {
        let dest = bundle_path(path);
        self.write_copy(&dest)?;
        Ok(dest.to_string_lossy().into_owned())
    }

    /// Writes the project and its media to `dest`, which must not exist, through a folder beside
    /// it, so a bundle under the real name is always complete.
    fn write_copy(&self, dest: &Path) -> Result<(), String> {
        self.refuse_while_recording()?;
        // Held throughout: the media folder of an unsaved project must not go away meanwhile.
        let control = lock(&self.control);
        if let Some(current) = control.session().project_path()
            && dest.starts_with(current)
        {
            return Err("choose a place outside the open project".into());
        }
        if dest.exists() {
            return Err(format!(
                "{} already exists; choose another name",
                dest.display()
            ));
        }
        let mut project = control.session().project().clone();
        control.embed_plugin_states(&mut project);
        let mut staging = dest.as_os_str().to_owned();
        staging.push(".copying");
        let staging = PathBuf::from(staging);
        // Fails when the folder exists, so only a folder made here is ever removed.
        fs::create_dir(&staging)
            .map_err(|e| format!("could not create {}: {e}", staging.display()))?;
        let copied = bundle::create_dirs(&staging)
            .map_err(|e| format!("could not create {}: {e}", staging.display()))
            .and_then(|()| copy_pool(&project, &control.ctx.media_root, &staging))
            .and_then(|()| {
                bundle::save(&staging, &project)
                    .map_err(|e| format!("could not save {}: {e}", dest.display()))
            })
            .and_then(|()| {
                fs::rename(&staging, dest)
                    .map_err(|e| format!("could not create {}: {e}", dest.display()))
            });
        if copied.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        copied
    }
}

/// Copies every media pool file from the bundle `from` into `to`; a missing one is an error.
fn copy_pool(project: &Project, from: &Path, to: &Path) -> Result<(), String> {
    for item in project.media_pool.values() {
        let target = to.join(&item.path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
        }
        fs::copy(from.join(&item.path), &target)
            .map_err(|e| format!("could not copy {} ({}): {e}", item.name, item.path))?;
    }
    Ok(())
}

/// The recent projects and the templates.
#[tauri::command]
pub async fn start_info(app: AppHandle) -> Result<StartInfo, String> {
    blocking(move || Ok(app.state::<IpcState>().start_info())).await
}

/// Starts an unsaved project from a template.
#[tauri::command]
pub async fn template_new(app: AppHandle, id: String) -> Result<Snapshot, String> {
    blocking(move || {
        let engine = app.state::<EngineState>();
        app.state::<IpcState>().template_new(&id, engine.engine())
    })
    .await
}

/// Saves the open project as a template; returns its id.
#[tauri::command]
pub async fn template_save(app: AppHandle, name: String) -> Result<String, String> {
    blocking(move || app.state::<IpcState>().template_save(&name)).await
}

/// Writes a self-contained copy of the project to a new bundle; returns its path.
#[tauri::command]
pub async fn project_consolidate(app: AppHandle, path: String) -> Result<String, String> {
    blocking(move || {
        app.state::<IpcState>()
            .project_consolidate(Path::new(&path))
    })
    .await
}

#[cfg(test)]
mod tests;
