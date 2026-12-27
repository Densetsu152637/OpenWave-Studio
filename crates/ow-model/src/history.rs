//! The editor: the authoritative project plus its undo and redo stacks.

use crate::command::{EditCommand, EditError};
use crate::ids::{BusId, ClipId, DeviceId, TrackId};
use crate::model::{IdExhausted, Project};

/// Undo steps kept; older ones are dropped.
pub const DEFAULT_HISTORY_LIMIT: usize = 1000;

#[derive(Debug, Clone)]
struct Step {
    label: String,
    /// Applying it reverses the step (and yields the command that redoes it).
    inverse: EditCommand,
    /// Set for a step made by [`Editor::apply_coalesced`]: later commands with the same key
    /// merge into it while nothing else happened in between.
    coalesce: Option<u64>,
    /// Inverses of the commands merged into a coalesced step, oldest first. Undo applies them
    /// newest first and then `inverse`, as one flat batch, so a long burst neither nests
    /// batches nor costs more than a push per merge.
    merged: Vec<EditCommand>,
}

impl Step {
    fn new(label: String, inverse: EditCommand, coalesce: Option<u64>) -> Self {
        Self {
            label,
            inverse,
            coalesce,
            merged: Vec::new(),
        }
    }

    /// The command that reverses the whole step.
    fn into_inverse(self) -> (String, EditCommand) {
        let Self {
            label,
            inverse,
            mut merged,
            ..
        } = self;
        if merged.is_empty() {
            return (label, inverse);
        }
        merged.reverse();
        merged.push(inverse);
        (label, EditCommand::Batch { commands: merged })
    }
}

#[derive(Debug)]
struct Transaction {
    label: String,
    depth: u32,
    /// Inverses of the commands applied so far, oldest first.
    inverses: Vec<EditCommand>,
}

/// The control thread's handle on the project: applies [`EditCommand`]s, keeps undo and redo,
/// and groups gestures into transactions.
///
/// A drag is `begin("Move clip")`, many `apply`s, `end()`: one undo step. `begin` nests; only the
/// outermost `end` closes the step. While a transaction is open undo and redo are refused.
#[derive(Debug)]
pub struct Editor {
    project: Project,
    undo: Vec<Step>,
    redo: Vec<Step>,
    open: Option<Transaction>,
    limit: usize,
    revision: u64,
    saved_revision: u64,
    /// The revision right after the last coalesced command; a coalesced command merges into the
    /// top step only while the revision is still this (no other edit, undo or redo since).
    coalesce_revision: Option<u64>,
}

impl Editor {
    /// An editor over `project` with an empty history.
    pub fn new(project: Project) -> Self {
        Self {
            project,
            undo: Vec::new(),
            redo: Vec::new(),
            open: None,
            limit: DEFAULT_HISTORY_LIMIT,
            revision: 0,
            saved_revision: 0,
            coalesce_revision: None,
        }
    }

    /// Sets how many undo steps are kept (at least 1).
    pub fn set_history_limit(&mut self, limit: usize) {
        self.limit = limit.max(1);
        self.trim();
    }

    /// The project (read-only: all changes go through [`apply`](Self::apply)).
    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Gives the project back, discarding the history.
    pub fn into_project(self) -> Project {
        self.project
    }

    /// A fresh track id.
    pub fn alloc_track_id(&mut self) -> Result<TrackId, IdExhausted> {
        self.project.alloc_id()
    }

    /// A fresh bus id.
    pub fn alloc_bus_id(&mut self) -> Result<BusId, IdExhausted> {
        self.project.alloc_id()
    }

    /// A fresh clip id.
    pub fn alloc_clip_id(&mut self) -> Result<ClipId, IdExhausted> {
        self.project.alloc_id()
    }

    /// A fresh device id.
    pub fn alloc_device_id(&mut self) -> Result<DeviceId, IdExhausted> {
        self.project.alloc_id()
    }

    /// A fresh id of any kind.
    pub fn alloc_id<I: From<u64>>(&mut self) -> Result<I, IdExhausted> {
        self.project.alloc_id()
    }

    /// Counts every applied change, undo and redo; changes whenever the project does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// True when the project changed since [`mark_saved`](Self::mark_saved) (or creation).
    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    /// Records that the current state is what is on disk.
    pub fn mark_saved(&mut self) {
        self.saved_revision = self.revision;
    }

    /// Applies a command. Inside a transaction its inverse joins the transaction; otherwise it
    /// becomes one undo step and clears the redo stack. On error nothing changed.
    pub fn apply(&mut self, command: EditCommand) -> Result<(), EditError> {
        let label = command.label();
        let inverse = self.project.apply(command)?;
        self.revision += 1;
        match &mut self.open {
            Some(transaction) => transaction.inverses.push(inverse),
            None => self.push_step(Step::new(label.to_owned(), inverse, None)),
        }
        Ok(())
    }

    /// Applies a command that merges into the previous undo step when that step was made by
    /// this method with the same `key` and nothing else changed the project or the history
    /// since (a burst of controller moves becomes one undo step). Inside a transaction it is a
    /// plain [`apply`](Self::apply): transactions are never opened, closed or joined across
    /// calls, so they cannot interfere. Undoing the merged step reverts the whole burst.
    pub fn apply_coalesced(&mut self, command: EditCommand, key: u64) -> Result<(), EditError> {
        if self.open.is_some() {
            return self.apply(command);
        }
        let label = command.label();
        let mergeable = self.coalesce_revision == Some(self.revision)
            && self
                .undo
                .last()
                .is_some_and(|step| step.coalesce == Some(key));
        let inverse = self.project.apply(command)?;
        self.revision += 1;
        if mergeable && let Some(step) = self.undo.last_mut() {
            step.merged.push(inverse);
            self.redo.clear();
        } else {
            self.push_step(Step::new(label.to_owned(), inverse, Some(key)));
        }
        self.coalesce_revision = Some(self.revision);
        Ok(())
    }

    /// Opens a transaction (or deepens the open one); its commands undo as one step named
    /// `label`.
    pub fn begin(&mut self, label: impl Into<String>) {
        match &mut self.open {
            Some(transaction) => transaction.depth += 1,
            None => {
                self.open = Some(Transaction {
                    label: label.into(),
                    depth: 1,
                    inverses: Vec::new(),
                });
            }
        }
    }

    /// Closes the innermost transaction; the outermost close pushes one undo step (nothing if
    /// no command was applied).
    pub fn end(&mut self) -> Result<(), EditError> {
        let transaction = self.open.as_mut().ok_or(EditError::NoTransaction)?;
        transaction.depth -= 1;
        if transaction.depth > 0 {
            return Ok(());
        }
        let Transaction {
            label,
            mut inverses,
            ..
        } = self.open.take().expect("checked above");
        if !inverses.is_empty() {
            inverses.reverse();
            self.push_step(Step::new(
                label,
                EditCommand::Batch { commands: inverses },
                None,
            ));
        }
        Ok(())
    }

    /// Abandons the open transaction, reverting everything applied inside it.
    pub fn cancel(&mut self) -> Result<(), EditError> {
        let transaction = self.open.take().ok_or(EditError::NoTransaction)?;
        for inverse in transaction.inverses.into_iter().rev() {
            self.revision += 1;
            if let Err(error) = self.project.apply(inverse) {
                self.discard_history();
                return Err(EditError::Corrupt(error.to_string()));
            }
        }
        Ok(())
    }

    /// True while a transaction is open.
    pub fn in_transaction(&self) -> bool {
        self.open.is_some()
    }

    /// True when an undo step exists.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// True when a redo step exists.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Label of the step [`undo`](Self::undo) would revert.
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|s| s.label.as_str())
    }

    /// Label of the step [`redo`](Self::redo) would reapply.
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|s| s.label.as_str())
    }

    /// Reverts the latest step.
    pub fn undo(&mut self) -> Result<(), EditError> {
        if self.open.is_some() {
            return Err(EditError::TransactionOpen);
        }
        let (label, inverse) = self
            .undo
            .pop()
            .ok_or(EditError::NothingToUndo)?
            .into_inverse();
        match self.project.apply(inverse) {
            Ok(redo) => {
                self.revision += 1;
                self.redo.push(Step::new(label, redo, None));
                Ok(())
            }
            Err(error) => {
                self.discard_history();
                Err(EditError::Corrupt(error.to_string()))
            }
        }
    }

    /// Reapplies the latest undone step.
    pub fn redo(&mut self) -> Result<(), EditError> {
        if self.open.is_some() {
            return Err(EditError::TransactionOpen);
        }
        let (label, inverse) = self
            .redo
            .pop()
            .ok_or(EditError::NothingToRedo)?
            .into_inverse();
        match self.project.apply(inverse) {
            Ok(undo) => {
                self.revision += 1;
                self.undo.push(Step::new(label, undo, None));
                Ok(())
            }
            Err(error) => {
                self.discard_history();
                Err(EditError::Corrupt(error.to_string()))
            }
        }
    }

    fn push_step(&mut self, step: Step) {
        self.redo.clear();
        self.undo.push(step);
        self.trim();
    }

    fn trim(&mut self) {
        if self.undo.len() > self.limit {
            let excess = self.undo.len() - self.limit;
            self.undo.drain(..excess);
        }
    }

    fn discard_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}
