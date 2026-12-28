//! What the start screen shows: recently used projects and the templates to start from.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A project that was opened or saved lately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct RecentProject {
    /// The bundle folder.
    pub path: String,
    /// The bundle's name without its extension.
    pub name: String,
}

/// A template a new project can start from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct TemplateInfo {
    /// `factory:<key>` for a template shipped with the app, `user:<name>` for a saved one.
    pub id: String,
    /// The name shown.
    pub name: String,
    /// One line on what it holds; empty for a saved template.
    pub description: String,
    /// Shipped with the app (read-only).
    pub factory: bool,
}

/// Everything the start screen lists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct StartInfo {
    /// Newest first; projects that are gone are left out.
    pub recent: Vec<RecentProject>,
    /// The shipped templates, then the saved ones by name.
    pub templates: Vec<TemplateInfo>,
}
