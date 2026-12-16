// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Merging the selected clips into one rendered clip: whether Merge can be
//! pressed and what it says, the render on a worker of the open project,
//! and the file put in the clips' place when it is done.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use concat_core::Halt;
use concat_host::consolidate::Consolidation;
use concat_host::export::Progress;

use super::*;

/// The merge being rendered: what stops it, and how far it has got.
pub(super) struct Merging {
    cancel: Arc<AtomicBool>,
    /// Frames drawn over frames to draw, as last told.
    progress: f32,
}

/// What a merge's worker hands back: the file read back for the bin, or
/// why there is none.
type Rendered = Result<model::Media, Halt>;

impl Studio {
    /// Merge's label while nothing blocks it: what it does, or how far the
    /// merge running has got and that pressing it again stops it.
    pub(super) fn merge_label(&self) -> String {
        match &self.merging {
            Some(merging) => {
                let percent = (merging.progress * 100.0).floor() as u32;
                tf("studio.mergeCancelProgress", &[&percent])
            }
            None => t("studio.mergeSelected"),
        }
    }

    /// Why Merge cannot be pressed now, or `None` when it can: the
    /// selection can be merged, or a merge is running and pressing stops
    /// it. Asked at every publish, so it reads no file.
    pub fn merge_blocked(&self) -> Option<String> {
        if self.merging.is_some() {
            return None;
        }
        self.merge_plan(self.doc()).err()
    }

    /// The selection of `doc` captured for a merge, or the first reason it
    /// cannot be merged now, in the order the person is told.
    fn merge_plan(&self, doc: &Doc) -> Result<Consolidation, String> {
        // One export at a time, and a merge is one.
        if self.host.exporter.is_busy() {
            return Err(t("studio.mergeExportBusy"));
        }
        // A lock is the window's, not the document's: the rule cannot see it.
        let locked = self
            .selection
            .iter()
            .any(|id| doc_view::item_by(doc, id).is_some_and(|item| self.lane_locked(item.lane)));
        if locked {
            return Err(t("studio.mergeTrackLocked"));
        }
        Consolidation::new(doc, &self.selected_ids())
    }

    /// Merge, from the tray, its More menu or the clip menu: the selected
    /// clips rendered into one file in the project's media folder, on a
    /// worker, and put in their place as one edit when it is written.
    /// Pressed while a merge runs, it stops that merge instead.
    pub fn merge(&mut self) {
        if let Some(merging) = &self.merging {
            log::info!("merge: cancel asked");
            merging.cancel.store(true, Ordering::Relaxed);
            return;
        }
        // A value still being typed is part of what is merged.
        self.flush_commit();
        let plan = match self.merge_plan(self.committed()) {
            Ok(plan) => plan,
            Err(why) => {
                self.notify(&why, true);
                return;
            }
        };
        let Some(root) = self
            .session
            .as_ref()
            .map(|session| PathBuf::from(session.path()))
        else {
            return;
        };
        let job = match self.host.exporter.begin() {
            Ok(job) => job,
            Err(error) => {
                self.notify(&error, true);
                return;
            }
        };
        let file = match MergedFile::make(&root) {
            Ok(file) => file,
            Err(error) => {
                log::warn!(
                    "merge: no folder for the file under {}: {error}",
                    root.display()
                );
                self.notify(&tf("studio.mergeFailed", &[&error]), true);
                return;
            }
        };
        let request = plan.request(self.committed(), &root, &file.path);
        log::info!(
            "merge: rendering {} clip(s) into {}",
            self.selection.len(),
            file.path.display()
        );
        let cancel = job.cancel_handle();
        let monitor = self.host.monitor.clone();
        let epoch = crate::host::project_epoch();
        self.pause();
        self.merging = Some(Merging {
            cancel: Arc::clone(&cancel),
            progress: 0.0,
        });
        self.notify(&t("studio.mergeStarted"), false);
        spawn_long_in_project(
            move || {
                let mut told = 0.0f32;
                let report = |progress: Progress| {
                    // Mixing comes after the picture and counts frames of
                    // its own; the label stays where the picture left it.
                    if progress.stage == "mixing audio" {
                        return;
                    }
                    let fraction = if progress.total > 0 {
                        (progress.frame as f32 / progress.total as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    // Down as well as up: an export whose hardware encoder
                    // stopped starts again from its first frame in software.
                    if fraction - told >= 0.02 || fraction < told {
                        told = fraction;
                        on_ui_in_project(epoch, move |studio, _, _| {
                            if let Some(merging) = studio.merging.as_mut() {
                                merging.progress = fraction;
                            }
                        });
                    }
                };
                // The monitor's idle readers let go first: a phone's chip has
                // few decoder sessions, and the render's own need them.
                concat_host::scheduler()
                    .pool()
                    .close_idle(std::time::Duration::ZERO);
                // On the window's own device where it lends one, as an
                // export draws (see `Monitor::off_thread`).
                let drawn = concat_host::export::run_on(
                    &request,
                    monitor.off_thread(),
                    job.cancel_flag(),
                    report,
                );
                let rendered = drawn.and_then(|_| read_back(&file.path, job.cancel_flag()));
                (file, rendered)
            },
            move |studio, _, _, (file, rendered)| {
                studio.merge_landed(&plan, file, &cancel, rendered)
            },
        );
    }

    /// A merge's render come back, on the window: the file put in the
    /// clips' place if it was written and nothing it drew has changed, and
    /// said either way. The file and its folder go with `file` unless the
    /// edit took it.
    fn merge_landed(
        &mut self,
        plan: &Consolidation,
        file: MergedFile,
        cancel: &AtomicBool,
        rendered: Rendered,
    ) {
        self.merging = None;
        // Cancelled is the render's own word for it. One asked to stop as
        // it wrote its last frame comes back whole, and is a cancel all the
        // same: the person asked for the clips to stay as they are. A
        // failure is said as one, whenever Cancel was pressed.
        let outcome = match rendered {
            Err(Halt::Cancelled) => None,
            Ok(_) if cancel.load(Ordering::Relaxed) => None,
            Ok(media) => Some(self.adopt_merged(plan, media)),
            Err(Halt::Failed(error)) => Some(Err(error)),
        };
        match outcome {
            None => {
                log::info!("merge: cancelled; the clips are as they were");
                self.notify(&t("studio.mergeCancelled"), false);
            }
            Some(Ok(())) => {
                log::info!("merge: done, as {}", file.path.display());
                file.keep();
                self.selection = vec![plan.kept().to_string()];
                self.transition_selected = None;
                self.notify(&t("studio.mergeFinished"), false);
            }
            Some(Err(error)) => {
                log::warn!("merge: {error}");
                self.notify(&tf("studio.mergeFailed", &[&error]), true);
            }
        }
    }

    /// Puts the rendered `media` in the place of the clips `plan` drew,
    /// when they and the lane allow it.
    fn adopt_merged(
        &mut self,
        plan: &Consolidation,
        mut media: model::Media,
    ) -> Result<(), String> {
        media.name = t("studio.mergedClips");
        media.origin = Some(model::MediaOrigin::Processed);
        let path = media.path.clone();
        // A value still being typed lands first, and counts as a change if
        // it is to one of the clips.
        self.flush_commit();
        let command = plan.replacement(self.committed(), media)?;
        if self.lane_locked(plan.lane()) {
            return Err(t("studio.mergeTrackLocked"));
        }
        let toast = self.toast.token;
        self.apply(command);
        let doc = self.committed();
        let landed = doc
            .items
            .get(plan.kept())
            .is_some_and(|item| match &item.content {
                Content::Media(cut) => doc
                    .media
                    .get(cut.media)
                    .is_some_and(|file| file.path == path),
                _ => false,
            });
        if landed {
            Ok(())
        } else if self.toast.token != toast && self.toast.kind == ToastKind::Failed {
            // Refused, and the refusal said why: said once, as the merge's.
            Err(self.toast.message.clone())
        } else {
            Err(t("studio.mergeCouldNotReplace"))
        }
    }

    /// Stops the merge running, if one is, as its project is let go: what
    /// it brings back is dropped, and its file with it.
    pub(super) fn let_merge_go(&mut self) {
        if let Some(merging) = self.merging.take() {
            log::info!("merge: cancelled with its project");
            merging.cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// The written file at `path` read back as an entry for the bin, on the
/// worker rather than the window. Not when a cancel came as it finished:
/// the file is let go then.
fn read_back(path: &Path, cancel: &AtomicBool) -> Rendered {
    if cancel.load(Ordering::Relaxed) {
        return Err(Halt::Cancelled);
    }
    concat_host::media::probe(&path.to_string_lossy())
        .map(|summary| summary.to_new_media())
        .map_err(Halt::Failed)
}

/// The file a merge is written to, in a folder made for it alone under the
/// project's media folder. The file, then the folder if nothing else is in
/// it, are removed when this is dropped - cancelled, failed, turned away,
/// its project let go, its job dropped before it ran - unless the edit
/// took the file and it was kept.
struct MergedFile {
    path: PathBuf,
    kept: bool,
}

impl MergedFile {
    /// `merged.mp4` in a new `media/merged-<nanoseconds>` folder of the
    /// project at `root`. The folder is made only if it is not there: two
    /// merges never share one, and the edit never finds a file of that
    /// name already in the bin.
    fn make(root: &Path) -> std::io::Result<MergedFile> {
        let media = root.join("media");
        std::fs::create_dir_all(&media)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let folder = media.join(format!("merged-{stamp}"));
        std::fs::create_dir(&folder)?;
        Ok(MergedFile {
            path: folder.join("merged.mp4"),
            kept: false,
        })
    }

    fn keep(mut self) {
        self.kept = true;
    }
}

impl Drop for MergedFile {
    fn drop(&mut self) {
        if self.kept {
            return;
        }
        let gone = |result: std::io::Result<()>, what: &Path| {
            if let Err(error) = result
                && error.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!("merge: could not remove {}: {error}", what.display());
            }
        };
        gone(std::fs::remove_file(&self.path), &self.path);
        if let Some(folder) = self.path.parent() {
            // Refused while anything else is in it, which is not ours.
            gone(std::fs::remove_dir(folder), folder);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::MergedFile;

    /// A project folder of its own under the system's temporary one.
    fn project(name: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "concat-merge-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("makes the project folder");
        root
    }

    #[test]
    fn a_file_the_edit_did_not_take_goes_with_its_folder() {
        let root = project("dropped");
        let file = MergedFile::make(&root).expect("makes the folder");
        std::fs::write(&file.path, b"frames").expect("writes the file");
        let folder = file.path.parent().expect("a folder").to_path_buf();
        assert!(folder.starts_with(root.join("media")));
        drop(file);
        assert!(!folder.exists(), "the file and its folder are gone");
        assert!(root.join("media").exists(), "the media folder stays");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_kept_file_stays_and_each_merge_has_a_folder_of_its_own() {
        let root = project("kept");
        let first = MergedFile::make(&root).expect("makes a folder");
        let second = MergedFile::make(&root).expect("makes another");
        assert_ne!(first.path.parent(), second.path.parent());
        std::fs::write(&first.path, b"frames").expect("writes the file");
        let path = first.path.clone();
        first.keep();
        assert!(path.exists(), "a file the edit took stays");
        drop(second);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_with_something_else_in_it_is_left() {
        let root = project("shared");
        let file = MergedFile::make(&root).expect("makes the folder");
        let folder = file.path.parent().expect("a folder").to_path_buf();
        let other = folder.join("notes.txt");
        std::fs::write(&other, b"not the merge's").expect("writes");
        drop(file);
        assert!(other.exists(), "what is not the merge's is not removed");
        let _ = std::fs::remove_dir_all(&root);
    }
}
