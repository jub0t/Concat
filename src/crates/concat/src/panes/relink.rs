// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The missing media dialog: what a project cannot find, and one folder
//! to look for it in.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use concat_doc::commands::Command;
use concat_doc::model::{MediaId, MediaKind, Model};
use slint::VecModel;

use crate::i18n::{t, tf};
use crate::platform;
use crate::studio::Studio;
use crate::ui::{MissingMediaItem, RelinkData};

/// A file of the bin that is not where the project says it is: its id as
/// the panels hold it, what the bin calls it, and the path it had.
#[derive(Clone, Debug, PartialEq)]
pub struct MissingMedia {
    pub id: String,
    pub name: String,
    pub path: String,
}

/// Every file of the bin whose path names nothing on disk, in the bin's
/// order. A template's slot, which has no path of its own, is not missing.
pub fn missing_media(doc: &Model) -> Vec<MissingMedia> {
    not_on_disk(files_to_look_for(doc))
}

/// Every file of the bin that can go missing - one with a path of its own,
/// so not a template's slot - in the bin's order, read from the document
/// alone: what a look for lost files takes to a worker.
pub fn files_to_look_for(doc: &Model) -> Vec<MissingMedia> {
    crate::doc_view::bin(doc)
        .filter(|(_, media)| !media.placeholder && !media.path.is_empty())
        .map(|(id, media)| MissingMedia {
            id: id.to_string(),
            name: media.name.clone(),
            path: media.path.clone(),
        })
        .collect()
}

/// Those of `files` whose path names no file on disk, in their order. One
/// question to the disk a file, which a network share gone away or a disk
/// asleep can hold for seconds each.
pub fn not_on_disk(files: Vec<MissingMedia>) -> Vec<MissingMedia> {
    files
        .into_iter()
        .filter(|file| !Path::new(&file.path).is_file())
        .collect()
}

/// Everything that can happen to the relink dialog.
#[derive(Clone, Debug)]
pub enum RelinkMsg {
    /// A project opened with files it cannot find.
    Show(Vec<MissingMedia>),
    /// Every file the open project cannot find now, in the bin's order,
    /// looked for again while it stayed open: see [`RelinkPane::recheck`].
    Recheck(Vec<MissingMedia>),
    /// Pick a folder and look for every missing file inside it.
    RelinkAll,
    /// The folder the picker answered with: look inside it.
    RelinkIn(PathBuf),
    /// Pick one missing file by hand.
    Locate(String),
    /// The file the picker answered with for that one: it, whatever it
    /// is called now, and its folder searched for the rest.
    Located(String, PathBuf),
    /// Take one missing file out of the project, with the clips that use
    /// it, so it is never asked after again. One undo brings both back.
    Remove(String),
    /// Not now, the close mark, a click outside or Escape: the files on
    /// the dialog are let be while they stay missing.
    Dismiss,
}

/// The relink dialog's state.
#[derive(Default)]
pub struct RelinkPane {
    pub open: bool,
    pub items: Vec<MissingMedia>,
    /// The files the person put off with Not now, by id, never on the
    /// dialog while they are here: a return to the window does not ask
    /// about them again. One leaves when its file is found - back by hand,
    /// relinked, removed - so losing it again is asked about; all leave
    /// when a project opens. Never saved: it lasts while the project is
    /// open in this window.
    put_off: HashSet<String>,
}

impl RelinkPane {
    /// Applies one message. The studio is the rest of the window; while
    /// this runs the studio's copy of the pane is a blank it must not read.
    pub fn update(&mut self, msg: RelinkMsg, studio: &mut Studio) {
        match msg {
            RelinkMsg::Show(missing) => self.ask_afresh(missing),
            // A file that is back, by hand, gets its picture, filmstrip
            // and waveform made again: those failed while it was away,
            // and a failure is not tried twice.
            RelinkMsg::Recheck(missing) => {
                let was_open = self.open;
                let back = self.recheck(missing);
                if self.open && !was_open {
                    log::info!(
                        "project: {} file(s) went missing while it was open; asking where they are",
                        self.items.len()
                    );
                }
                if !back.is_empty() {
                    studio.forget_failed_art(&back);
                    studio.request_media_art();
                    studio.request_preview();
                }
            }
            // The picker runs with the studio unborrowed and answers as a
            // message of its own; see `host::after_dialog`. It opens where
            // the missing files were, or as near there as is left: after a
            // drive was renamed or a parent moved, that is where to look.
            RelinkMsg::RelinkAll => {
                let title = t("relink.selectFolderContainingMedia");
                let near = shared_folder(&self.items);
                crate::host::after_dialog(
                    move || platform::pick_folder(&title, &near),
                    |studio, _, _, folder| {
                        studio.handle(crate::panes::Msg::Relink(RelinkMsg::RelinkIn(folder)));
                    },
                );
            }
            RelinkMsg::RelinkIn(folder) => self.relink_in(studio, folder),
            RelinkMsg::Locate(id) => {
                let Some(item) = self.items.iter().find(|item| item.id == id) else {
                    return;
                };
                let title = tf("relink.locateFile", &[&item.name]);
                crate::host::pick_files_then(title, None, move |studio, _, _, paths| {
                    if let Some(path) = paths.into_iter().next() {
                        studio.handle(crate::panes::Msg::Relink(RelinkMsg::Located(id, path)));
                    }
                });
            }
            RelinkMsg::Located(id, path) => self.located(studio, &id, path),
            RelinkMsg::Remove(id) => self.remove(studio, &id),
            RelinkMsg::Dismiss => self.put_off_listed(),
        }
    }

    /// Removes one missing file from the project, and every clip of it on
    /// every timeline, as `RemoveMedia` does; the dialog closes once
    /// nothing is left on it.
    fn remove(&mut self, studio: &mut Studio, id: &str) {
        let Some(name) = self
            .items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.name.clone())
        else {
            return;
        };
        if studio.session.is_none() {
            return;
        }
        let Some(media) = crate::doc_view::parse::<MediaId>(id) else {
            return;
        };
        studio.apply(Command::RemoveMedia { media });
        self.removed(id);
        studio.notify(&crate::i18n::tf("relink.removed", &[&name]), false);
        studio.request_media_art();
        studio.request_preview();
    }

    /// A project just opened: every file it cannot find is asked about,
    /// whatever was put off in the project before.
    fn ask_afresh(&mut self, missing: Vec<MissingMedia>) {
        self.put_off.clear();
        self.open = !missing.is_empty();
        self.items = missing;
    }

    /// `missing` - everything the project cannot find now, in the bin's
    /// order - laid over what the dialog knew. A file put off that is
    /// found again is forgotten, so losing it later is asked about; the
    /// dialog lists the rest of `missing` less what is put off, and is up
    /// exactly while that list is not empty: it opens on a newly lost
    /// file, and closes by itself once its files are all back. Gives the
    /// ids of the files the dialog knew missing that are found now.
    pub fn recheck(&mut self, missing: Vec<MissingMedia>) -> Vec<String> {
        let gone: HashSet<&str> = missing.iter().map(|item| item.id.as_str()).collect();
        let back: Vec<String> = self
            .items
            .iter()
            .map(|item| &item.id)
            .chain(&self.put_off)
            .filter(|id| !gone.contains(id.as_str()))
            .cloned()
            .collect();
        self.put_off.retain(|id| gone.contains(id.as_str()));
        let put_off = &self.put_off;
        self.items = missing
            .into_iter()
            .filter(|item| !put_off.contains(&item.id))
            .collect();
        self.open = !self.items.is_empty();
        back
    }

    /// Not now: what the dialog lists is put off, and the dialog closes.
    fn put_off_listed(&mut self) {
        self.put_off
            .extend(self.items.drain(..).map(|item| item.id));
        self.open = false;
    }

    /// The dialog's side of Remove: `id` leaves the list and what was put
    /// off, and the dialog closes once nothing is left on it. Undo puts
    /// the file back in the bin, still missing, and the next return to
    /// the window asks about it again rather than keeping quiet.
    fn removed(&mut self, id: &str) {
        self.items.retain(|item| item.id != id);
        self.put_off.remove(id);
        if self.items.is_empty() {
            self.open = false;
        }
    }

    /// Relinks missing media by searching `folder` (recursively) for files
    /// whose basename matches: each missing item looks for its own filename
    /// inside it. Successful relinks go through the editor as
    /// `UpdateMediaPath`, so undo covers the whole batch.
    fn relink_in(&mut self, studio: &mut Studio, folder: PathBuf) {
        let total = self.items.len();
        if total == 0 {
            self.open = false;
            return;
        }
        let index = index_folder(&folder, true);
        let commands = self.matches(&index, None);
        let found = commands.len();
        self.apply(studio, commands);
        if found == 0 {
            let shown = shorten(&folder.to_string_lossy());
            studio.notify(&tf("relink.notInFolder", &[&shown]), false);
        } else {
            studio.notify(&tf("relink.found", &[&found, &total]), false);
        }
    }

    /// One file picked by hand for `id`, whatever it is called now. Missing
    /// files are usually missing together - a folder moved, a drive
    /// renamed - so the folder it was found in is looked in, at its own
    /// level, for the rest, as the folder search would.
    fn located(&mut self, studio: &mut Studio, id: &str, path: PathBuf) {
        if !self.items.iter().any(|item| item.id == id) {
            return;
        }
        let total = self.items.len();
        let Some(media) = crate::doc_view::parse::<MediaId>(id) else {
            return;
        };
        let mut commands = vec![Command::UpdateMediaPath {
            media,
            path: path.to_string_lossy().to_string(),
        }];
        if let Some(folder) = path.parent() {
            commands.extend(self.matches(&index_folder(folder, false), Some(id)));
        }
        let found = commands.len();
        self.apply(studio, commands);
        if found > 1 {
            studio.notify(&tf("relink.found", &[&found, &total]), false);
        }
    }

    /// An `UpdateMediaPath` for every missing file but `skip` whose name
    /// is in `index`.
    fn matches(&self, index: &HashMap<String, PathBuf>, skip: Option<&str>) -> Vec<Command> {
        self.items
            .iter()
            .filter(|item| Some(item.id.as_str()) != skip)
            .filter_map(|item| {
                let name = Path::new(&item.path).file_name()?.to_str()?;
                let found = index.get(name)?;
                Some(Command::UpdateMediaPath {
                    media: crate::doc_view::parse(&item.id)?,
                    path: found.to_string_lossy().to_string(),
                })
            })
            .collect()
    }

    /// Applies relinks as one undo, then shows what is still missing: often
    /// nothing, and the dialog closes. A dismissal only outlives its file
    /// while that file is missing - one relinked here and lost again is
    /// news.
    fn apply(&mut self, studio: &mut Studio, commands: Vec<Command>) {
        if studio.session.is_none() {
            return;
        }
        if !commands.is_empty() {
            studio.apply(Command::Batch { commands });
        }
        let remaining = missing_media(studio.committed());
        // The rule of a return to the window: what is found is forgotten,
        // and what was put off and is still missing stays off the list.
        // The art the found files failed to make while they were missing
        // is asked for again below.
        let found = self.recheck(remaining);
        studio.forget_failed_art(&found);
        studio.request_media_art();
        studio.request_preview();
    }

    /// The dialog as Slint shows it.
    pub fn data(&self, studio: &Studio) -> RelinkData {
        // How many clips each missing file is in, across every timeline:
        // what its Remove takes with it.
        let doc = studio.committed();
        let clips_of = |id: &str| -> i32 {
            crate::doc_view::parse::<MediaId>(id)
                .map_or(0, |media| doc.items.index().using_media(media).count()) as i32
        };
        let kind_of = |id: &str| -> i32 {
            let kind = crate::doc_view::parse::<MediaId>(id)
                .and_then(|media| crate::doc_view::media(doc, media))
                .map(|media| &media.kind);
            match kind {
                Some(MediaKind::Audio) => 1,
                Some(MediaKind::Image) => 2,
                _ => 0,
            }
        };
        RelinkData {
            open: self.open,
            items: slint::ModelRc::new(VecModel::from(
                self.items
                    .iter()
                    .map(|item| MissingMediaItem {
                        id: item.id.clone().into(),
                        name: item.name.clone().into(),
                        folder: Path::new(&item.path)
                            .parent()
                            .map(|folder| shorten(&folder.to_string_lossy()))
                            .unwrap_or_default()
                            .into(),
                        kind: kind_of(&item.id),
                        clips: clips_of(&item.id),
                    })
                    .collect::<Vec<_>>(),
            )),
        }
    }
}

/// Every file under `folder` by name, the one nearest the top first when
/// a name is there twice: the likeliest right copy. `deep` goes into the
/// folders inside it; a folder found from one picked file is only looked
/// at itself, since it may be the home folder.
fn index_folder(folder: &Path, deep: bool) -> HashMap<String, PathBuf> {
    let mut index: HashMap<String, PathBuf> = HashMap::new();
    let mut queue = std::collections::VecDeque::from([folder.to_path_buf()]);
    while let Some(dir) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_dir() {
                if deep {
                    queue.push_back(path);
                }
            } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                index.entry(name.to_owned()).or_insert(path);
            }
        }
    }
    index
}

/// A path as a row shows it: the home folder as ~.
fn shorten(path: &str) -> String {
    let Some(home) = std::env::home_dir() else {
        return path.to_owned();
    };
    let home = home.to_string_lossy();
    match path.strip_prefix(home.as_ref()) {
        Some(rest) if rest.is_empty() || rest.starts_with(std::path::MAIN_SEPARATOR) => {
            format!("~{rest}")
        }
        _ => path.to_owned(),
    }
}

/// The deepest folder every one of `items` was in, as text: where a
/// search for them starts, or as near it as is still there. Empty for no
/// items, or for files that share no folder at all - two drives.
fn shared_folder(items: &[MissingMedia]) -> String {
    let mut folders = items
        .iter()
        .filter_map(|item| Path::new(&item.path).parent());
    let Some(first) = folders.next() else {
        return String::new();
    };
    let mut shared = first.to_path_buf();
    for folder in folders {
        while !folder.starts_with(&shared) {
            if !shared.pop() {
                return String::new();
            }
        }
    }
    shared.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file the project cannot find, as the dialog holds it.
    fn lost(id: &str) -> MissingMedia {
        MissingMedia {
            id: id.to_owned(),
            name: format!("{id}.mov"),
            path: format!("/Volumes/Card/{id}.mov"),
        }
    }

    fn lost_all(ids: &[&str]) -> Vec<MissingMedia> {
        ids.iter().map(|id| lost(id)).collect()
    }

    /// The ids on the dialog, in its order.
    fn listed(pane: &RelinkPane) -> Vec<&str> {
        pane.items.iter().map(|item| item.id.as_str()).collect()
    }

    fn put_off(pane: &RelinkPane) -> Vec<&str> {
        let mut ids: Vec<&str> = pane.put_off.iter().map(String::as_str).collect();
        ids.sort_unstable();
        ids
    }

    /// A file not on disk is missing; one on disk, and a template's slot,
    /// are not.
    #[test]
    fn missing_media_is_the_bin_without_its_files() {
        let mut bench = crate::doc_view::bench::Bench::new();
        let gone = bench.add_media("gone.mp4", MediaKind::Video, 2.0);
        let here = bench.add_media("here.mp4", MediaKind::Video, 2.0);
        let folder =
            std::env::temp_dir().join(format!("concat-relink-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let on_disk = folder.join("here.mp4");
        std::fs::write(&on_disk, b"x").unwrap();
        bench.apply(&Command::UpdateMediaPath {
            media: here,
            path: on_disk.to_string_lossy().into_owned(),
        });
        let missing = missing_media(bench.doc());
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].id, gone.to_string());
        assert_eq!(missing[0].name, "gone.mp4");
        bench.apply(&Command::SetMediaPlaceholder {
            media: gone,
            placeholder: true,
        });
        assert!(missing_media(bench.doc()).is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Files lost while the project was open bring the dialog up on
    /// exactly them, in the order they were found in.
    #[test]
    fn a_return_with_files_lost_lists_exactly_them_in_order() {
        let mut pane = RelinkPane::default();
        let found = pane.recheck(lost_all(&["m3", "m1", "m2"]));
        assert!(pane.open);
        assert_eq!(listed(&pane), ["m3", "m1", "m2"]);
        assert!(put_off(&pane).is_empty());
        assert!(found.is_empty());
    }

    /// Not now closes the dialog, and coming back with the same files
    /// still lost keeps it closed and empty.
    #[test]
    fn files_put_off_stay_quiet_while_they_stay_lost() {
        let mut pane = RelinkPane::default();
        pane.recheck(lost_all(&["m1"]));
        pane.put_off_listed();
        assert!(!pane.open);
        assert_eq!(put_off(&pane), ["m1"]);
        let found = pane.recheck(lost_all(&["m1"]));
        assert!(!pane.open);
        assert!(listed(&pane).is_empty());
        assert_eq!(put_off(&pane), ["m1"]);
        assert!(found.is_empty());
    }

    /// A file put off that turns up again is forgotten, and said to be
    /// back so its art is made; lost once more, it is asked about.
    #[test]
    fn a_file_put_off_and_found_is_asked_about_when_lost_again() {
        let mut pane = RelinkPane::default();
        pane.recheck(lost_all(&["m1"]));
        pane.put_off_listed();
        let found = pane.recheck(Vec::new());
        assert_eq!(found, ["m1"]);
        assert!(!pane.open);
        assert!(listed(&pane).is_empty());
        assert!(put_off(&pane).is_empty());
        pane.recheck(lost_all(&["m1"]));
        assert!(pane.open);
        assert_eq!(listed(&pane), ["m1"]);
    }

    /// A file newly lost beside one put off opens the dialog on the new
    /// one alone.
    #[test]
    fn a_newly_lost_file_is_asked_about_without_the_ones_put_off() {
        let mut pane = RelinkPane::default();
        pane.recheck(lost_all(&["m1"]));
        pane.put_off_listed();
        pane.recheck(lost_all(&["m1", "m2"]));
        assert!(pane.open);
        assert_eq!(listed(&pane), ["m2"]);
        assert_eq!(put_off(&pane), ["m1"]);
    }

    /// Every file back while the dialog was up: it empties and closes by
    /// itself, and names them as found.
    #[test]
    fn nothing_lost_closes_the_dialog_and_empties_it() {
        let mut pane = RelinkPane::default();
        pane.recheck(lost_all(&["m1", "m2"]));
        let found = pane.recheck(lost_all(&["m2"]));
        assert!(pane.open);
        assert_eq!(listed(&pane), ["m2"]);
        assert_eq!(found, ["m1"]);
        let found = pane.recheck(Vec::new());
        assert!(!pane.open);
        assert!(listed(&pane).is_empty());
        assert_eq!(found, ["m2"]);
    }

    /// Opening the project asks about everything it cannot find, whatever
    /// was put off in it before.
    #[test]
    fn opening_the_project_asks_about_everything_again() {
        let mut pane = RelinkPane::default();
        pane.recheck(lost_all(&["m1"]));
        pane.put_off_listed();
        pane.ask_afresh(lost_all(&["m1", "m2"]));
        assert!(pane.open);
        assert_eq!(listed(&pane), ["m1", "m2"]);
        assert!(put_off(&pane).is_empty());
    }

    /// A file removed from the project is not remembered as put off: an
    /// undo brings it back still lost, and the next return asks about it.
    #[test]
    fn a_removed_file_is_not_remembered() {
        let mut pane = RelinkPane::default();
        pane.recheck(lost_all(&["m1", "m2"]));
        pane.put_off_listed();
        pane.removed("m1");
        assert_eq!(put_off(&pane), ["m2"]);
        pane.recheck(lost_all(&["m1", "m2"]));
        assert!(pane.open);
        assert_eq!(listed(&pane), ["m1"]);
        // And off the list as it is shown: the dialog closes with its
        // last file.
        pane.removed("m1");
        assert!(!pane.open);
        assert!(listed(&pane).is_empty());
    }

    /// The folder search opens where every missing file was, or above
    /// them where they part; files with nothing in common give no start.
    #[test]
    fn the_folder_search_starts_where_the_files_were() {
        let at = |paths: &[&str]| {
            let items: Vec<MissingMedia> = paths
                .iter()
                .map(|path| MissingMedia {
                    id: String::new(),
                    name: String::new(),
                    path: (*path).to_owned(),
                })
                .collect();
            shared_folder(&items)
        };
        let shoot = Path::new("/Volumes").join("Card").join("shoot");
        let clip = |name: &str| shoot.join(name).to_string_lossy().into_owned();
        let day = |day: &str, name: &str| shoot.join(day).join(name).to_string_lossy().into_owned();
        assert_eq!(at(&[]), "");
        assert_eq!(at(&[&clip("a.mov")]), shoot.to_string_lossy());
        assert_eq!(
            at(&[&day("one", "a.mov"), &day("two", "b.mov")]),
            shoot.to_string_lossy()
        );
        assert_eq!(
            at(&[&day("one", "a.mov"), &clip("b.mov")]),
            shoot.to_string_lossy()
        );
        assert_eq!(at(&["a.mov", "b.mov"]), "");
    }
}
