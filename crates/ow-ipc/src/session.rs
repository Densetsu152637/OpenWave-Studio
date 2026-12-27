//! The control-thread side of the state mirror: the authoritative [`Editor`] plus the patch
//! sequence.
//!
//! A [`Session`] turns each [`UiCommand`] into at most one [`ModelPatch`], numbered one higher
//! than the last. The caller (the Tauri layer) sends the patch to the UI in the order
//! [`handle`](Session::handle) returns them, which is what keeps the stream ordered. A UI that
//! sees a gap (or just attached) asks for a [`snapshot`](Session::snapshot) and continues from
//! its `seq`.

use ow_model::{EditCommand, EditError, Editor, Project};

use crate::dto::{HistoryState, MAX_ALLOC_IDS, ModelPatch, PatchOp, Snapshot, UiCommand};
use crate::mirror::diff;

/// What a command did.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// The patch to send to the UI, when the model or the undo state changed. A refused command
    /// changes nothing and yields none, except after a corrupt history (which discards it).
    pub patch: Option<ModelPatch>,
    /// Why the command was refused, if it was.
    pub error: Option<EditError>,
    /// Ids reserved by [`UiCommand::AllocIds`].
    pub ids: Vec<u64>,
}

/// The project, its history and the patch counter.
#[derive(Debug)]
pub struct Session {
    editor: Editor,
    seq: u64,
    history: HistoryState,
    engine_error: Option<String>,
    missing_media: Vec<u64>,
    armed_tracks: Vec<u64>,
    project_path: Option<String>,
}

impl Session {
    /// A session over `project`, at sequence 0.
    pub fn new(project: Project) -> Self {
        let editor = Editor::new(project);
        let history = history_of(&editor, None, &[], &[]);
        Self {
            editor,
            seq: 0,
            history,
            engine_error: None,
            missing_media: Vec::new(),
            armed_tracks: Vec::new(),
            project_path: None,
        }
    }

    /// Sequence number of the latest patch.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// The editor (read-only).
    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    /// The project (read-only).
    pub fn project(&self) -> &Project {
        self.editor.project()
    }

    /// The whole state, for a UI that attaches or resynchronizes.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            seq: self.seq,
            project: self.editor.project().clone(),
            history: self.history.clone(),
            project_path: self.project_path.clone(),
        }
    }

    /// Where the project is saved, if it is.
    pub fn project_path(&self) -> Option<&str> {
        self.project_path.as_deref()
    }

    /// Records where the project is saved; yields a patch only when the path changed.
    pub fn set_project_path(&mut self, path: Option<String>) -> Option<ModelPatch> {
        if self.project_path == path {
            return None;
        }
        self.project_path = path.clone();
        self.finish(vec![PatchOp::SetProjectPath { project_path: path }])
    }

    /// Records which media items the engine could not load (ascending ids); yields a patch
    /// (no operations, new history) only when the list changed.
    pub fn set_missing_media(&mut self, missing: Vec<u64>) -> Option<ModelPatch> {
        if self.missing_media == missing {
            return None;
        }
        self.missing_media = missing;
        self.finish(Vec::new())
    }

    /// The tracks armed for recording (ascending ids).
    pub fn armed_tracks(&self) -> &[u64] {
        &self.armed_tracks
    }

    /// Records which tracks are armed for recording (the caller passes ascending, de-duplicated
    /// ids); yields a patch (no operations, new history) only when the set changed. Arming is
    /// session state, not an edit: no undo step, no dirty flag.
    pub fn set_armed_tracks(&mut self, armed: Vec<u64>) -> Option<ModelPatch> {
        if self.armed_tracks == armed {
            return None;
        }
        self.armed_tracks = armed;
        self.finish(Vec::new())
    }

    /// Records that the current state is what is on disk, and reports the dirty flag change.
    pub fn mark_saved(&mut self) -> Option<ModelPatch> {
        self.editor.mark_saved();
        self.finish(Vec::new())
    }

    /// Records whether the engine plays the current project (`None`) or why it does not. Yields a
    /// patch (no operations, new history) only when the state changed, so the UI hears about a
    /// failed swap right away and about its recovery.
    pub fn set_engine_error(&mut self, error: Option<String>) -> Option<ModelPatch> {
        if self.engine_error == error {
            return None;
        }
        self.engine_error = error;
        self.finish(Vec::new())
    }

    /// Swaps in another project (one was opened or created, saved at `project_path` if it
    /// came from a file): the history is discarded and the UI receives one patch holding a
    /// `Reset` and a `SetProjectPath`. The missing-media list is cleared; the caller reports
    /// the new project's once it is compiled.
    pub fn replace_project(
        &mut self,
        project: Project,
        project_path: Option<String>,
    ) -> ModelPatch {
        self.editor = Editor::new(project);
        self.project_path = project_path.clone();
        self.missing_media.clear();
        self.armed_tracks.clear();
        self.seq += 1;
        self.history = history_of(
            &self.editor,
            self.engine_error.clone(),
            &self.missing_media,
            &self.armed_tracks,
        );
        ModelPatch {
            seq: self.seq,
            ops: vec![
                PatchOp::Reset {
                    project: Box::new(self.editor.project().clone()),
                },
                PatchOp::SetProjectPath { project_path },
            ],
            history: self.history.clone(),
        }
    }

    /// Runs one command.
    pub fn handle(&mut self, command: UiCommand) -> Outcome {
        let mutates = !matches!(command, UiCommand::Begin { .. } | UiCommand::End);
        self.run(mutates, |session, ids| match command {
            UiCommand::Edit { edit } => session.editor.apply(edit),
            UiCommand::Undo => session.editor.undo(),
            UiCommand::Redo => session.editor.redo(),
            UiCommand::Begin { label } => {
                session.editor.begin(label);
                Ok(())
            }
            UiCommand::End => session.editor.end(),
            UiCommand::Cancel => session.editor.cancel(),
            UiCommand::AllocIds { count } => session.alloc_ids(count, ids),
        })
    }

    /// Applies an edit that merges into the previous undo step when that step came from the same
    /// burst (`key`) with nothing in between ([`Editor::apply_coalesced`]): a controller's moves
    /// undo as one step without a transaction spanning calls.
    pub fn edit_coalesced(&mut self, edit: EditCommand, key: u64) -> Outcome {
        self.run(true, |session, _| session.editor.apply_coalesced(edit, key))
    }

    fn run(
        &mut self,
        mutates: bool,
        op: impl FnOnce(&mut Self, &mut Vec<u64>) -> Result<(), EditError>,
    ) -> Outcome {
        let mut ids = Vec::new();
        let before = mutates.then(|| self.editor.project().clone());
        let revision = self.editor.revision();
        let result = op(self, &mut ids);
        // A refused command normally changes nothing; `cancel` and a corrupt history can change
        // the project before failing, so the diff is taken either way.
        let ops = match &before {
            Some(before) if self.editor.revision() != revision => {
                diff(before, self.editor.project())
            }
            _ => Vec::new(),
        };
        // Reserving ids moves the counter without an edit, so it is diffed separately.
        let ops = if ops.is_empty() && !ids.is_empty() {
            vec![PatchOp::SetNextId {
                next_id: self.editor.project().next_id,
            }]
        } else {
            ops
        };
        Outcome {
            patch: self.finish(ops),
            error: result.err(),
            ids,
        }
    }

    fn alloc_ids(&mut self, count: u32, ids: &mut Vec<u64>) -> Result<(), EditError> {
        if count > MAX_ALLOC_IDS {
            return Err(EditError::WrongTarget("too many ids requested"));
        }
        for _ in 0..count {
            match self.editor.alloc_id::<u64>() {
                Ok(id) => ids.push(id),
                Err(_) => {
                    return Err(EditError::WrongTarget("the project has run out of ids"));
                }
            }
        }
        Ok(())
    }

    /// Wraps `ops` into the next patch when there is anything to report.
    fn finish(&mut self, ops: Vec<PatchOp>) -> Option<ModelPatch> {
        let history = history_of(
            &self.editor,
            self.engine_error.clone(),
            &self.missing_media,
            &self.armed_tracks,
        );
        if ops.is_empty() && history == self.history {
            return None;
        }
        self.seq += 1;
        self.history = history;
        Some(ModelPatch {
            seq: self.seq,
            ops,
            history: self.history.clone(),
        })
    }
}

fn history_of(
    editor: &Editor,
    engine_error: Option<String>,
    missing_media: &[u64],
    armed_tracks: &[u64],
) -> HistoryState {
    HistoryState {
        can_undo: editor.can_undo(),
        can_redo: editor.can_redo(),
        undo_label: editor.undo_label().map(str::to_owned),
        redo_label: editor.redo_label().map(str::to_owned),
        in_transaction: editor.in_transaction(),
        dirty: editor.is_dirty(),
        engine_error,
        missing_media: missing_media.to_vec(),
        armed_tracks: armed_tracks.to_vec(),
    }
}
