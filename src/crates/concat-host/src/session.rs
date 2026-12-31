// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The engine-owned editing session.
//!
//! Open a project folder and the engine holds the edit: a
//! [`Document`] of the [`Model`], and the [`History`] of how it got there.
//! Every edit is a [`Command`], made as one transaction
//! ([`concat_doc::commands::run`]) and recorded as one step of undo. The
//! window never keeps a model of its own: it draws the snapshot
//! [`Session::document`] hands it, which costs one pointer to copy.
//!
//! # The project folder
//!
//! A project is a folder holding two files:
//!
//! - **`concat.json`**, the manifest: the project's name and the frame its
//!   first timeline starts with. It is what the recents list and the
//!   launch screen read, and it is written when the project is made and
//!   again whenever the name changes.
//! - **`project.concat`**, the document, in concat-doc's file format
//!   ([`concat_doc::file`]), saved through [`concat_doc::save`]: written
//!   whole beside the old one, flushed, read back, the old save kept as
//!   `.prev`, then swapped in. A folder with a manifest and no document is
//!   a project made moments ago, and opens as one empty timeline in the
//!   manifest's frame.
//!
//! A folder whose manifest holds the edit itself, and no document, is a
//! project of an earlier Concat, and opening it makes its document
//! ([`concat_import`]). The import runs in memory first; one that fails
//! fails the open and writes nothing. Then three writes, in this order:
//! the manifest kept exactly as it was beside it
//! ([`projects::earlier_copy_path`], never replaced), the document saved
//! like every save, and the manifest rewritten to the settings alone, its
//! name and frame kept. A crash before the document is saved leaves the
//! folder for the next open to import again; a crash after it leaves a
//! document, which the next open reads like any other. What the import
//! carried over approximately or could not is in [`Session::imported`].
//!
//! # Gestures
//!
//! A knob dragged through a hundred values is one undo step. Each command
//! of the drag is applied with [`Session::apply_within`] naming the
//! gesture; the history joins each to the step before while the name and
//! its generation are the same, and [`Session::end_gesture`] starts a new
//! generation, so the next drag of the same knob is a step of its own.
//!
//! Each move of a drag takes the place of the one before it. Edits that
//! build on one another and are still one undo step, as the clips of one
//! paste are, go through [`Session::apply_part`] instead. [`Fold`] is the
//! choice between the two.

use std::path::{Path, PathBuf};
use std::time::Duration;

use concat_doc::commands::{self, Applied, Command};
use concat_doc::file::Note;
use std::num::NonZeroU32;

use concat_doc::model::{Color, ColorSpace, Frame, ItemId, Model, ModelChanges, SequenceId};
use concat_doc::{Budget, Document, Entry, History, Origin};

use crate::projects;

/// The name of the document's file in a project folder.
pub const DOCUMENT: &str = "project.concat";

/// How long one gesture may go on and still be one step: a drag held for
/// longer than this is two steps. Long enough for any drag a person makes.
const GESTURE_SPAN: Duration = Duration::from_secs(600);

/// Who writes the edits of this process: the window and the API alike.
const ORIGIN: Origin = Origin(0);

/// Who writes a script's edits to the project open in the window ("live
/// mode", #337): one history with the person's, each step marked as the
/// script's, so the script's undo takes back only steps of its own. See
/// [`Session::apply_from`].
pub const SCRIPT: Origin = Origin(1);

/// What the person selected, as the history keeps it beside each step and
/// gives back on undo and redo.
pub type Selection = Vec<ItemId>;

/// What joins a command to the step before it: the gesture's name and its
/// generation.
type GestureKey = (String, u64);

/// How a command stands to the undo step before it. The name in a fold is
/// its gesture's, which [`Session::end_gesture`] ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fold<'a> {
    /// A step of its own.
    Own,
    /// One move of a drag: it takes the place of the move before it, made
    /// on the document as the gesture found it.
    Move(&'a str),
    /// One of several edits that are a step together: it is made on what
    /// the one before it left.
    Part(&'a str),
}

/// The settings a project's manifest holds: what is not the document.
#[derive(Clone, PartialEq, Debug)]
pub struct ProjectSettings {
    /// The project's name, as the title bar and the recents list show it.
    pub name: String,
    /// The frame a project with no document yet starts its first timeline
    /// in. A document that opens brings each timeline's own frame, and
    /// those are what draws.
    pub frame: Frame,
}

/// What every edit, undo and redo returns: what the edit made, what
/// changed, and whether there is now something to undo or redo, so the
/// window's affordances are never guessing.
#[derive(Clone, Debug)]
pub struct Change {
    /// What the command made and what it would select. On undo and redo,
    /// `selection` is the selection that comes back with the step and
    /// `created` is none.
    pub applied: Applied,
    /// What changed between the document before and the one now current:
    /// what to draw and compile again. `None` when nothing changed.
    pub changes: Option<ModelChanges>,
    /// Whether there is something to undo.
    pub can_undo: bool,
    /// Whether there is something to redo.
    pub can_redo: bool,
}

/// A save captured on the thread that owns the session, to be written on
/// any thread with [`write_save`]: the folder, the name for the manifest,
/// the document as it stood, and its place in this process's write order.
#[derive(Clone, Debug)]
pub struct PendingSave {
    /// The project folder.
    pub folder: PathBuf,
    /// The project's name, for the manifest.
    pub name: String,
    /// The frame the manifest records, the showing timeline's.
    pub frame: Frame,
    /// The document to write.
    pub document: Document<Model>,
    /// Where this save stands in this process's write order: an older
    /// snapshot that reaches the disk after a newer one is skipped.
    pub ticket: projects::Ticket,
}

/// One open project: its folder, its settings, its document and its undo
/// history.
pub struct Session {
    /// The project folder.
    path: String,
    /// The manifest's settings; the name may change under a save.
    settings: ProjectSettings,
    /// The document and its steps.
    history: History<Model, Command, Selection, GestureKey>,
    /// What the open set aside or put right, for the window to say.
    notes: Vec<Note>,
    /// What making the document of an earlier Concat's project carried
    /// over approximately or could not; `None` when the project opened
    /// from a document of its own.
    imported: Option<Vec<Note>>,
    /// The links to retired effects the open rewrote, old package and new.
    upgraded: Vec<(String, String)>,
    /// What the window has selected, kept with the next step.
    selection: Selection,
    /// The generation of every gesture; [`Session::end_gesture`] moves it
    /// on.
    gesture: u64,
}

impl Session {
    /// Opens a project folder as the editing session.
    ///
    /// A folder with a manifest and no document opens as an empty
    /// project: one timeline in `settings.frame`, four lanes. A document
    /// that is there opens through [`concat_doc::save::open`] (a save left
    /// waiting beside it is taken up first); what it sets aside or puts
    /// right is in [`Session::notes`]. A project of an earlier Concat is
    /// made into a document and saved as one (see the module's docs); what
    /// that carried over approximately is in [`Session::imported`]. A
    /// document that cannot be read, or an earlier project that cannot be
    /// imported, is an error: answering with an empty project would let the
    /// next save replace the edit.
    pub fn open(path: &str, settings: ProjectSettings) -> Result<Session, String> {
        let root = Path::new(path);
        let file = document_path(root);
        let mut imported = None;
        let (document, notes) = if file.is_file() || concat_doc::save::pending(&file).is_some() {
            // The file as this open found it, kept before any save of this
            // run can replace it.
            if file.is_file()
                && let Err(error) = std::fs::copy(&file, opened_copy_path(root))
            {
                log::warn!(
                    "project: keeping a copy of the document as opened failed: {error}; it opens all the same"
                );
            }
            let opened = concat_doc::save::open(&file).map_err(|error| error.to_string())?;
            (opened.document, opened.notes)
        } else {
            match projects::read_document_as_stored(path)? {
                Some((manifest, bytes)) if !projects::is_settings_only(&manifest) => {
                    let (document, notes) = import_earlier(path, &settings, &bytes)?;
                    imported = Some(notes);
                    (document, Vec::new())
                }
                // A manifest and no document: a project made moments ago.
                Some(_) | None => (fresh(&settings.frame)?, Vec::new()),
            }
        };
        if !notes.is_empty() {
            log::warn!(
                "project: opened with {} parts set aside or put right, kept in the file",
                notes.len()
            );
            for note in &notes {
                log::warn!("project: {note}");
            }
        }
        let (document, upgraded) = upgrade_links(document);
        Ok(Session {
            path: path.to_owned(),
            settings,
            history: History::new(document, Budget::default()),
            notes,
            imported,
            upgraded,
            selection: Vec::new(),
            gesture: 0,
        })
    }

    /// What making this project's document from an earlier Concat's
    /// project carried over approximately or could not, in plain words,
    /// each naming its clip: `Some` when this open made the document so
    /// (empty when all of it came over as it was), `None` when the project
    /// opened from a document of its own.
    pub fn imported(&self) -> Option<&[Note]> {
        self.imported.as_deref()
    }

    /// Opens the project a [`projects::ProjectInfo`] describes.
    pub fn open_info(info: &projects::ProjectInfo) -> Result<Session, String> {
        Session::open(&info.path, settings_of(info)?)
    }

    /// What this open set aside or put right, in plain words: parts a later
    /// build wrote, parts a damaged file broke, a save that had been left
    /// waiting. Empty for most documents.
    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    /// The links to retired effects this open read as links to the
    /// effects that stand in for them, old package and new. Empty when the
    /// document named none; the change is the document's once it is saved.
    pub fn upgraded(&self) -> &[(String, String)] {
        &self.upgraded
    }

    /// The project folder.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The project's name.
    pub fn name(&self) -> &str {
        &self.settings.name
    }

    /// The sequence showing, if the document has one.
    pub fn showing(&self) -> Option<SequenceId> {
        self.history.current().view.showing
    }

    /// The frame of the sequence showing: what the monitor and an export
    /// draw. The manifest's when the document has no sequence.
    pub fn frame(&self) -> Frame {
        let document = self.history.current();
        document
            .view
            .showing
            .and_then(|showing| document.sequences.get(showing))
            .map_or_else(
                || self.settings.frame.clone(),
                |sequence| sequence.frame.clone(),
            )
    }

    /// The document as it stands: a snapshot, one pointer to copy, that
    /// later edits never change.
    pub fn document(&self) -> Document<Model> {
        self.history.current().clone()
    }

    /// Whether there is something to undo.
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    /// Whether there is something to redo.
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// The label of the step undo would take back, for the menu.
    pub fn undo_label(&self) -> Option<&str> {
        self.history.next_undo().map(|step| step.label())
    }

    /// The label of the step redo would make again.
    pub fn redo_label(&self) -> Option<&str> {
        self.history.next_redo().map(|step| step.label())
    }

    /// Tells the session what is selected, so that the next step keeps it
    /// and undo gives it back.
    pub fn set_selection(&mut self, items: Selection) {
        self.selection = items;
    }

    /// Applies one command as a step of its own.
    ///
    /// A command that changes nothing makes no step and answers with
    /// `changes: None`. A command the model's rules refuse leaves the
    /// document as it was and answers with why, in plain words.
    pub fn apply(&mut self, command: &Command) -> Result<Change, String> {
        self.apply_as(Fold::Own, command)
    }

    /// Applies one command as a move of `gesture`: while the name is the
    /// same and [`Session::end_gesture`] has not been called, each command
    /// takes the place of the one before, so a drag is one undo step that
    /// holds its last move alone.
    pub fn apply_within(&mut self, gesture: &str, command: &Command) -> Result<Change, String> {
        self.apply_as(Fold::Move(gesture), command)
    }

    /// Applies one command as a part of the step `gesture` names: made on
    /// what the part before it left, and undone with it, until
    /// [`Session::end_gesture`]. A part that is refused leaves the ones
    /// before it standing.
    pub fn apply_part(&mut self, gesture: &str, command: &Command) -> Result<Change, String> {
        self.apply_as(Fold::Part(gesture), command)
    }

    /// Applies one command, folded into the step before it as `fold` says.
    pub fn apply_as(&mut self, fold: Fold<'_>, command: &Command) -> Result<Change, String> {
        // A move of a gesture already under way is made on the document
        // as it was when the gesture began, not on the last move: its
        // commands set values, and made one on another they kept what each
        // did on the way. A speed dragged down pushed the next clip along
        // to make room, and dragged back up left it pushed, the lane
        // emptied behind it (#967). Taken back first, the step is made
        // again whole; a move the rules refuse puts it back. A part is
        // made on the parts before it, so nothing is taken back for one:
        // a paste of two clips would lose the first (#1159).
        let rebased = match fold {
            Fold::Own | Fold::Part(_) => false,
            Fold::Move(name) => {
                !self.history.can_redo()
                    && self.history.next_undo().is_some_and(|step| {
                        step.origin() == ORIGIN
                            && step
                                .key()
                                .is_some_and(|(key, at)| key == name && *at == self.gesture)
                    })
            }
        };
        if rebased {
            self.history.undo();
        }
        let outcome = match commands::run(self.history.current(), command, ORIGIN) {
            Ok(outcome) => outcome,
            Err(error) => {
                if rebased {
                    self.history.redo();
                }
                return Err(error.to_string());
            }
        };
        let Some(commit) = outcome.commit else {
            // Back where the gesture began: no step, and not one to redo.
            if rebased {
                self.history.drop_redo();
            }
            return Ok(self.change(outcome.applied, None));
        };
        let changes = commit.changes().clone();
        let after = outcome
            .applied
            .selection
            .clone()
            .unwrap_or_else(|| self.selection.clone());
        let mut entry = Entry::new(vec![command.clone()], self.selection.clone(), after.clone());
        if let Fold::Move(name) | Fold::Part(name) = fold {
            entry = entry.coalescing((name.to_owned(), self.gesture), GESTURE_SPAN);
        }
        self.history
            .record(commit, entry)
            .map_err(|error| error.to_string())?;
        self.selection = after;
        Ok(self.change(outcome.applied, Some(changes)))
    }

    /// Applies one command as a step of its own made by `origin`, leaving
    /// the selection where it is: a script editing the project open in the
    /// window never moves what the person has selected, and its step is
    /// never joined to a gesture of theirs. The step remembers who made it,
    /// for [`Session::undo_from`].
    pub fn apply_from(&mut self, origin: Origin, command: &Command) -> Result<Change, String> {
        let outcome = commands::run(self.history.current(), command, origin)
            .map_err(|error| error.to_string())?;
        let Some(commit) = outcome.commit else {
            return Ok(self.change(outcome.applied, None));
        };
        let changes = commit.changes().clone();
        let entry = Entry::new(
            vec![command.clone()],
            self.selection.clone(),
            self.selection.clone(),
        );
        self.history
            .record(commit, entry)
            .map_err(|error| error.to_string())?;
        let applied = Applied {
            selection: None,
            ..outcome.applied
        };
        Ok(self.change(applied, Some(changes)))
    }

    /// Whether the step undo would take back is `origin`'s.
    pub fn can_undo_from(&self, origin: Origin) -> bool {
        self.history
            .next_undo()
            .is_some_and(|step| step.origin() == origin)
    }

    /// Whether the step redo would make again is `origin`'s.
    pub fn can_redo_from(&self, origin: Origin) -> bool {
        self.history
            .next_redo()
            .is_some_and(|step| step.origin() == origin)
    }

    /// [`Session::undo`] for `origin`: refused, with why, when the latest
    /// step is someone else's, so a script's undo never takes back an
    /// edit the person made after it. `None` when there is nothing to undo.
    pub fn undo_from(&mut self, origin: Origin) -> Result<Option<Change>, String> {
        match self.history.next_undo() {
            None => Ok(None),
            Some(step) if step.origin() != origin => Err(format!(
                "The last edit, {}, was not yours to undo",
                step.label()
            )),
            Some(_) => Ok(self.undo()),
        }
    }

    /// [`Session::redo`] for `origin`, refused the same way as
    /// [`Session::undo_from`].
    pub fn redo_from(&mut self, origin: Origin) -> Result<Option<Change>, String> {
        match self.history.next_redo() {
            None => Ok(None),
            Some(step) if step.origin() != origin => Err(format!(
                "The next edit to redo, {}, was not yours",
                step.label()
            )),
            Some(_) => Ok(self.redo()),
        }
    }

    /// A copy of this session as it stands, with no history: what reads
    /// or renders the project off the thread that owns it, such as an API
    /// caller's export of the project open in the window. One pointer to
    /// copy, since documents share what they have in common.
    pub fn snapshot(&self) -> Session {
        Session {
            path: self.path.clone(),
            settings: self.settings.clone(),
            history: History::new(self.document(), Budget::default()),
            notes: Vec::new(),
            imported: None,
            upgraded: Vec::new(),
            selection: self.selection.clone(),
            gesture: self.gesture,
        }
    }

    fn change(&self, applied: Applied, changes: Option<ModelChanges>) -> Change {
        Change {
            applied,
            changes,
            can_undo: self.history.can_undo(),
            can_redo: self.history.can_redo(),
        }
    }

    fn restored(&mut self, restored: concat_doc::Restored<Model, Selection>) -> Change {
        self.selection.clone_from(&restored.selection);
        let applied = Applied {
            selection: Some(restored.selection),
            ..Applied::default()
        };
        self.change(applied, Some(restored.changes))
    }

    /// Ends the gesture in progress: the next command naming it starts a
    /// new undo step.
    pub fn end_gesture(&mut self) {
        self.gesture = self.gesture.wrapping_add(1);
    }

    /// Steps the history back one step. `None` when there is nothing to
    /// undo.
    pub fn undo(&mut self) -> Option<Change> {
        let restored = self.history.undo()?;
        Some(self.restored(restored))
    }

    /// Steps the history forward one step. `None` when there is nothing to
    /// redo.
    pub fn redo(&mut self) -> Option<Change> {
        let restored = self.history.redo()?;
        Some(self.restored(restored))
    }

    /// Takes a new name, if there is one, and captures what a save must
    /// write. The disk write is [`write_save`]'s, so it can happen off the
    /// thread that owns the session; [`Session::save`] does both.
    pub fn prepare_save(&mut self, name: Option<&str>) -> PendingSave {
        if let Some(name) = name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                self.settings.name = trimmed.to_owned();
            }
        }
        PendingSave {
            folder: PathBuf::from(&self.path),
            name: self.settings.name.clone(),
            frame: self.frame(),
            document: self.document(),
            ticket: projects::ticket(),
        }
    }

    /// Writes the document, and the manifest with the name, to the project
    /// folder.
    pub fn save(&mut self, name: Option<&str>) -> Result<(), String> {
        let pending = self.prepare_save(name);
        write_save(&pending)
    }

    /// The sequence showing, flattened into what the renderer draws: what
    /// export and the monitor consume. See [`concat_export::flatten`].
    pub fn flattened_clips(&self) -> Vec<concat_export::ExportClip> {
        let document = self.history.current();
        match document.view.showing {
            Some(sequence) => {
                concat_export::flatten::clips(document, sequence, Some(Path::new(&self.path)))
            }
            None => Vec::new(),
        }
    }
}

/// Writes a save captured by [`Session::prepare_save`]: the document
/// through [`concat_doc::save::save_document`], then the manifest. A
/// snapshot older than one already written is skipped.
pub fn write_save(pending: &PendingSave) -> Result<(), String> {
    projects::save_document_ordered(
        &pending.folder,
        &document_path(&pending.folder),
        &pending.name,
        &pending.frame,
        &pending.document,
        pending.ticket,
    )?;
    // The effects it uses, kept with it: after the document, so a save
    // that failed keeps nothing it does not name.
    crate::carried::carry(
        &pending.folder,
        &pending.document.packages(),
        concat_effects::Catalogue::builtin(),
    );
    Ok(())
}

/// Where the copy of the document as it was last opened is kept, beside
/// it: what the person can go back to whatever this run's saves did.
pub fn opened_copy_path(root: &Path) -> PathBuf {
    root.join("project.opened.concat")
}

/// The settings a recents entry or a manifest gives.
pub fn settings_of(info: &projects::ProjectInfo) -> Result<ProjectSettings, String> {
    let rate = concat_doc::Rate::new(
        u32::try_from(info.rate_num).unwrap_or(0),
        u32::try_from(info.rate_den).unwrap_or(0),
    )
    .map_err(|error| format!("{} has no frame rate it can play at: {error}", info.path))?;
    let (Some(width), Some(height)) = (NonZeroU32::new(info.width), NonZeroU32::new(info.height))
    else {
        return Err(format!("{} has a frame with no size", info.path));
    };
    let [r, g, b, a] = info.canvas;
    Ok(ProjectSettings {
        name: info.name.clone(),
        frame: Frame {
            width,
            height,
            rate,
            canvas: Color { r, g, b, a },
            color: ColorSpace::Sdr,
        },
    })
}

/// The document of a project with none yet: one timeline in `frame`,
/// with its lanes, showing.
fn fresh(frame: &Frame) -> Result<Document<Model>, String> {
    let empty = Document::<Model>::new();
    let made =
        commands::run(&empty, &Command::AddTimeline, ORIGIN).map_err(|error| error.to_string())?;
    let mut document = made.commit.map_or(empty, |commit| commit.into_document());
    if let Some(sequence) = document.view.showing {
        let framed = commands::run(
            &document,
            &Command::SetTimelineVideo {
                sequence,
                frame: frame.clone(),
            },
            ORIGIN,
        )
        .map_err(|error| error.to_string())?;
        if let Some(commit) = framed.commit {
            document = commit.into_document();
        }
    }
    Ok(document)
}

/// The document of the earlier Concat's project in `path`, whose manifest
/// `bytes` holds the edit, and what the import carried over approximately
/// or could not. Imported in memory first, so a project that cannot be
/// imported fails here with nothing written; then the manifest is kept as
/// it was beside it, the document saved, and the manifest rewritten to
/// `settings` alone, in that order (see the module's docs for a crash
/// between them).
fn import_earlier(
    path: &str,
    settings: &ProjectSettings,
    bytes: &[u8],
) -> Result<(Document<Model>, Vec<Note>), String> {
    let root = Path::new(path);
    let refused = |why: &dyn std::fmt::Display| {
        format!(
            "{path} could not be opened as a project of an earlier Concat: {why}. Its file was left as it was"
        )
    };
    let text = std::str::from_utf8(bytes).map_err(|error| refused(&error))?;
    let (document, notes) = concat_import::import_project(text).map_err(|error| refused(&error))?;
    let kept = projects::keep_earlier_copy(path, bytes).map_err(|error| {
        refused(&format_args!(
            "a copy of its file could not be kept beside it ({error})"
        ))
    })?;
    projects::save_document_ordered(
        root,
        &document_path(root),
        &settings.name,
        &settings.frame,
        &document,
        projects::ticket(),
    )
    .map_err(|error| {
        format!(
            "{path} was made with an earlier Concat and could not be saved as a project of this one: {error}. A copy of its file is kept at {}",
            kept.display()
        )
    })?;
    if notes.is_empty() {
        log::info!(
            "project: made the document of {path}, a project of an earlier Concat, all of it carried over; its file is kept at {}",
            kept.display()
        );
    } else {
        log::warn!(
            "project: made the document of {path}, a project of an earlier Concat, with {} parts carried over approximately or not at all; its file is kept at {}",
            notes.len(),
            kept.display()
        );
        for note in &notes {
            log::warn!("project: {note}");
        }
    }
    Ok((document, notes))
}

/// The document with every link to a retired effect read as a link to the
/// effect that stands in for it (its `[[replaces]]`), knobs carried over,
/// and the pairs of package ids that changed, each once. Made as the
/// document's starting point, not as a step of undo; a rewrite the
/// model's rules refuse is left out and the document opens as it was.
pub(crate) fn upgrade_links(document: Document<Model>) -> (Document<Model>, Vec<(String, String)>) {
    use concat_doc::model::{Content, Effect};
    let catalogue = concat_effects::Catalogue::builtin();
    let mut upgraded: Vec<(String, String)> = Vec::new();
    let mut upgrade = |effect: &mut Effect| -> bool {
        // Keys travel at their ticks, written as numbers and read back.
        let mut link = concat_export::flatten::link_of(effect, |at| at.get() as f64);
        let old = link.id.clone();
        if !catalogue.upgrade(&mut link) {
            return false;
        }
        if old != link.id && !upgraded.contains(&(old.clone(), link.id.clone())) {
            upgraded.push((old, link.id.clone()));
        }
        effect.package = link.id;
        effect.enabled = link.enabled;
        effect.params = link
            .params
            .iter()
            .map(|(name, value)| (name.clone(), concat_doc::model::Param::fixed(Some(*value))))
            .collect();
        for (name, keys) in link.keys {
            let param = effect
                .params
                .entry(name)
                .or_insert_with(|| concat_doc::model::Param::fixed(None));
            param.keys = keys
                .into_iter()
                .map(|key| concat_doc::model::Key {
                    at: concat_doc::Tick::new(key.at.round() as i64),
                    value: key.value,
                    ease: concat_doc::model::Ease::Bezier {
                        x1: key.ease.x1,
                        y1: key.ease.y1,
                        x2: key.ease.x2,
                        y2: key.ease.y2,
                    },
                })
                .collect();
        }
        true
    };
    let mut changed = Vec::new();
    for (id, item) in document.items.iter() {
        let mut item = item.as_ref().clone();
        let mut any = false;
        let chains = item.effects.iter_mut().chain(item.filters.iter_mut());
        for effect in chains.filter_map(concat_doc::model::Entry::known_mut) {
            any |= upgrade(effect);
        }
        if let Content::Transition(effect) = &mut item.content {
            any |= upgrade(effect);
        }
        if let Some(cut_in) = &mut item.cut_in {
            any |= upgrade(&mut cut_in.effect);
        }
        if any {
            changed.push((id, item));
        }
    }
    if changed.is_empty() {
        return (document, upgraded);
    }
    let mut draft = document.begin("Upgrade effects", ORIGIN);
    for (id, item) in changed {
        if draft.items.replace(id, item).is_err() {
            return (document, Vec::new());
        }
    }
    match draft.commit() {
        Ok(commit) => (commit.into_document(), upgraded),
        Err(error) => {
            log::warn!(
                "project: the retired effects could not be read as their stand-ins: {error}"
            );
            (document, Vec::new())
        }
    }
}

/// The document's file in the project folder `root`.
pub fn document_path(root: &Path) -> PathBuf {
    root.join(DOCUMENT)
}

/// The document of the project folder `root`, read for a look and not
/// for editing (the launch screen's poster and length): `None` when the
/// folder has no document yet. Nothing is written, a save left waiting
/// included.
pub fn read_document(root: &Path) -> Result<Option<Document<Model>>, String> {
    let file = document_path(root);
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("could not read {}: {error}", file.display())),
    };
    concat_doc::file::read(&bytes)
        .map(|opened| Some(opened.document))
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use concat_doc::commands::LaneFlag;

    fn made(scratch: &Path) -> projects::ProjectInfo {
        projects::create(
            &scratch.to_string_lossy(),
            "Fresh",
            1280,
            720,
            25,
            1,
            [0, 0, 0, 255],
        )
        .expect("creates")
    }

    fn a_lane(session: &Session) -> concat_doc::model::LaneId {
        let document = session.document();
        let showing = session.showing().expect("a timeline shows");
        let lane = document.lanes.index().of(showing).next();
        lane.expect("a lane").0
    }

    #[test]
    fn a_fresh_project_opens_as_one_timeline_in_its_frame_and_saves_and_reopens() {
        let scratch = tempfile::tempdir().expect("scratch");
        let info = made(scratch.path());
        let mut session = Session::open_info(&info).expect("opens the manifest alone");
        assert!(!session.can_undo());
        assert_eq!(session.frame().width.get(), 1280);
        assert_eq!(session.frame().rate.num(), 25);
        let change = session
            .apply(&Command::AddTrack { bottom: false })
            .expect("adds a lane");
        assert!(change.can_undo && change.changes.is_some());
        assert!(change.applied.created.is_some());
        session.save(Some("Renamed")).expect("saves");
        assert!(document_path(Path::new(&info.path)).is_file());

        let reopened = Session::open_info(&projects::open(&info.path).expect("reads the manifest"))
            .expect("reopens");
        assert_eq!(reopened.name(), "Renamed", "the manifest took the new name");
        assert!(reopened.notes().is_empty());
        assert!(reopened.document().same_content(&session.document()));
        assert!(
            !reopened.can_undo(),
            "history is the session's, not the file's"
        );
    }

    #[test]
    fn undo_and_redo_step_through_edits_and_say_what_changed() {
        let scratch = tempfile::tempdir().expect("scratch");
        let mut session = Session::open_info(&made(scratch.path())).expect("opens");
        let before = session.document();
        session
            .apply(&Command::AddTrack { bottom: true })
            .expect("adds");
        let undone = session.undo().expect("undoes");
        assert!(!undone.can_undo && undone.can_redo);
        assert!(session.document().same_content(&before));
        let redone = session.redo().expect("redoes");
        assert!(redone.can_undo && !redone.can_redo);
        assert!(session.undo().is_some() && session.undo().is_none());
    }

    #[test]
    fn a_gesture_is_one_step_until_it_ends() {
        let scratch = tempfile::tempdir().expect("scratch");
        let mut session = Session::open_info(&made(scratch.path())).expect("opens");
        let lane = a_lane(&session);
        for value in [true, false, true] {
            session
                .apply_within(
                    "mute",
                    &Command::SetTrackFlag {
                        lane,
                        flag: LaneFlag::Muted,
                        value,
                    },
                )
                .expect("mutes");
        }
        session.end_gesture();
        session
            .apply_within(
                "mute",
                &Command::SetTrackFlag {
                    lane,
                    flag: LaneFlag::Muted,
                    value: false,
                },
            )
            .expect("unmutes");
        assert!(session.undo().is_some(), "the second gesture");
        assert!(session.undo().is_some(), "the first, whole");
        assert!(session.undo().is_none());
    }

    /// A gesture's moves are each made on the document as the gesture
    /// found it: a lane muted and unmuted in one drag is no step at all,
    /// with nothing to redo, and the last move is the only one kept
    /// (#967). The second gesture, one step of its own, leaves the first's
    /// intact beneath it.
    #[test]
    fn a_gesture_ends_as_its_last_move_made_once() {
        let scratch = tempfile::tempdir().expect("scratch");
        let mut session = Session::open_info(&made(scratch.path())).expect("opens");
        let lane = a_lane(&session);
        let before = session.document();
        let mute = |session: &mut Session, value: bool| {
            session
                .apply_within(
                    "mute",
                    &Command::SetTrackFlag {
                        lane,
                        flag: LaneFlag::Muted,
                        value,
                    },
                )
                .expect("mutes")
        };
        mute(&mut session, true);
        let back = mute(&mut session, false);
        assert!(!back.can_undo && !back.can_redo, "no step, none to redo");
        assert!(session.document().same_content(&before));
        mute(&mut session, true);
        session.end_gesture();
        session
            .apply_within("track", &Command::AddTrack { bottom: true })
            .expect("adds a lane");
        assert!(session.undo().is_some(), "the lane");
        assert!(session.undo().is_some(), "the mute");
        assert!(session.document().same_content(&before));
        assert!(session.undo().is_none());
    }

    /// Two keys eased one after the other both keep their ease, when each
    /// is a gesture of its own; under one name the second took the place
    /// of the first, which went back to what it was.
    #[test]
    fn easing_one_key_leaves_the_ease_of_another() {
        use crate::test_doc::at;
        use concat_doc::commands::KeyProperty;
        use concat_doc::model::{Ease, ItemId};
        let scratch = tempfile::tempdir().expect("scratch");
        let mut session = Session::open_info(&made(scratch.path())).expect("opens");
        let added = session
            .apply(&Command::AddTextClip {
                start: at(0.0),
                len: None,
                lane: None,
                above: true,
                offset_y: None,
                title: None,
            })
            .expect("adds a title");
        let created = added.applied.created.expect("a title");
        let item: ItemId = created.typed().expect("an item");
        let key = |seconds: f64, ease: Ease| Command::SetClipKey {
            item,
            property: KeyProperty::Scale,
            at: at(seconds),
            value: 1.0 + seconds,
            ease,
        };
        for seconds in [0.0, 1.0, 2.0] {
            session.apply(&key(seconds, Ease::LINEAR)).expect("keys");
        }
        let soft = Ease::Bezier {
            x1: 0.42,
            y1: 0.0,
            x2: 1.0,
            y2: 1.0,
        };
        let eases = |session: &Session| -> Vec<Ease> {
            let document = session.document();
            let held = document.items.get(item).expect("the title");
            let keys = &held.picture.scale.keys;
            keys.iter().map(|key| key.ease.clone()).collect()
        };
        for (name, seconds) in [("ease:1", 1.0), ("ease:2", 2.0)] {
            session.end_gesture();
            session
                .apply_within(name, &key(seconds, soft.clone()))
                .expect("eases");
        }
        assert_eq!(eases(&session)[1..], [soft.clone(), soft.clone()]);
        session.undo().expect("a step each");
        assert_eq!(eases(&session)[1..], [soft, Ease::LINEAR]);
    }

    /// Parts of a step build on one another: every lane added is there, a
    /// refused part leaves the ones before it, a later part can change
    /// what an earlier one made, and one undo takes back the lot (#1159).
    #[test]
    fn the_parts_of_a_step_all_stand_and_are_undone_together() {
        let scratch = tempfile::tempdir().expect("scratch");
        let mut session = Session::open_info(&made(scratch.path())).expect("opens");
        let before = session.document();
        let lanes = before.lanes.iter().count();
        let mut last = None;
        for _ in 0..3 {
            last = session
                .apply_part("paste", &Command::AddTrack { bottom: false })
                .expect("adds a lane")
                .applied
                .created;
        }
        assert_eq!(session.document().lanes.iter().count(), lanes + 3);
        let empty = Command::DuplicateClips { items: Vec::new() };
        let _ = session.apply_part("paste", &empty);
        assert_eq!(session.document().lanes.iter().count(), lanes + 3);
        let lane = last.and_then(|id| id.typed()).expect("the lane's id");
        session
            .apply_part(
                "paste",
                &Command::SetTrackFlag {
                    lane,
                    flag: LaneFlag::Muted,
                    value: true,
                },
            )
            .expect("the lane an earlier part made is there to mute");
        session.end_gesture();
        session
            .apply_part("paste", &Command::AddTrack { bottom: false })
            .expect("a second paste");
        assert!(session.undo().is_some(), "the second paste");
        assert_eq!(session.document().lanes.iter().count(), lanes + 3);
        assert!(session.undo().is_some(), "the first, whole");
        assert!(session.document().same_content(&before));
        assert!(session.undo().is_none());
    }

    #[test]
    fn a_script_undoes_only_its_own_steps() {
        let scratch = tempfile::tempdir().expect("scratch");
        let mut session = Session::open_info(&made(scratch.path())).expect("opens");
        session
            .apply_from(SCRIPT, &Command::AddTrack { bottom: true })
            .expect("the script adds a lane");
        assert!(session.can_undo_from(SCRIPT));
        session
            .apply(&Command::AddTrack { bottom: true })
            .expect("the person adds one after it");
        assert!(!session.can_undo_from(SCRIPT), "the latest is the person's");
        let refused = session.undo_from(SCRIPT).expect_err("not the script's");
        assert!(refused.contains("not yours"), "{refused}");
        assert!(session.can_undo(), "the person's step still there");

        session.undo().expect("the person undoes their own");
        assert!(session.can_undo_from(SCRIPT), "now the script's is next");
        assert!(
            session.redo_from(SCRIPT).is_err(),
            "and the person's undone step is theirs to redo"
        );
        let undone = session.undo_from(SCRIPT).expect("its own").expect("a step");
        assert!(!undone.can_undo);
        assert!(session.undo_from(SCRIPT).expect("nothing").is_none());
    }

    #[test]
    fn a_script_s_edit_leaves_the_selection_and_the_gesture_alone() {
        let scratch = tempfile::tempdir().expect("scratch");
        let mut session = Session::open_info(&made(scratch.path())).expect("opens");
        let lane = a_lane(&session);
        let mute = |value| Command::SetTrackFlag {
            lane,
            flag: LaneFlag::Muted,
            value,
        };
        session
            .apply_within("mute", &mute(true))
            .expect("mutes");
        let change = session
            .apply_from(SCRIPT, &Command::AddTrack { bottom: true })
            .expect("adds");
        assert!(change.applied.selection.is_none(), "nothing to select");
        assert!(change.applied.created.is_some(), "still says what it made");
        session
            .apply_within("mute", &mute(false))
            .expect("unmutes");
        assert!(session.undo().is_some(), "the person's second move");
        assert!(session.undo_from(SCRIPT).expect("its own").is_some());
        assert!(
            session.undo().is_some() && session.undo().is_none(),
            "the person's first move, a step of its own: a script's step between two moves is never folded into them"
        );
    }

    #[test]
    fn a_snapshot_is_the_document_as_it_stands_with_no_history() {
        let scratch = tempfile::tempdir().expect("scratch");
        let mut session = Session::open_info(&made(scratch.path())).expect("opens");
        session
            .apply(&Command::AddTrack { bottom: true })
            .expect("adds");
        let mut snapshot = session.snapshot();
        assert!(snapshot.document().same_content(&session.document()));
        assert_eq!(snapshot.path(), session.path());
        assert!(!snapshot.can_undo(), "no history of its own");
        snapshot
            .apply(&Command::AddTrack { bottom: true })
            .expect("a snapshot edits like any session");
        assert!(
            !snapshot.document().same_content(&session.document()),
            "without reaching the session it was taken from"
        );
    }

    #[test]
    fn a_command_that_changes_nothing_is_no_step() {
        let scratch = tempfile::tempdir().expect("scratch");
        let mut session = Session::open_info(&made(scratch.path())).expect("opens");
        let lane = a_lane(&session);
        let change = session
            .apply(&Command::SetTrackFlag {
                lane,
                flag: LaneFlag::Visible,
                value: true,
            })
            .expect("applies");
        assert!(change.changes.is_none() && !change.can_undo);
    }

    #[test]
    fn a_damaged_document_is_refused_rather_than_replaced() {
        let scratch = tempfile::tempdir().expect("scratch");
        let info = made(scratch.path());
        let file = document_path(Path::new(&info.path));
        std::fs::write(&file, br#"{"concat-project":1,"items":{"#).expect("writes");
        assert!(Session::open_info(&info).is_err());
        assert_eq!(
            std::fs::read(&file).expect("reads"),
            br#"{"concat-project":1,"items":{"#
        );
    }
}
