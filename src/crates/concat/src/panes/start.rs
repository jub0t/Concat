// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The launch screen's sheet: a new project's name, place, shape, size
//! and rate, the verb that opens one that already exists, and the project
//! grid's own two verbs.

use std::path::{Path, PathBuf};

use concat_host::{media, projects};

use crate::i18n::{t, tf};
use crate::platform;
use crate::studio::{
    ASPECTS, RATES, SIZES, Studio, custom_frame, custom_rate, fps_of, frame_size, home_folder,
};
use crate::ui::StartData;

/// Everything that can happen to the launch screen's sheet.
#[derive(Clone, Debug)]
pub enum StartMsg {
    /// Put up the sheet a new project is described on.
    Compose,
    /// Take it down, keeping what was typed for next time.
    Dismiss,
    NameEdited(String),
    LocationEdited(String),
    /// The frame's shape: 16:9, 9:16, 1:1, 4:3.
    AspectChanged(i32),
    /// The frame's size, as the short edge: 720p, 1080p, 4K.
    SizeChanged(i32),
    RateChanged(i32),
    /// The custom frame's sides and rate, as typed.
    CustomWidth(f32),
    CustomHeight(f32),
    CustomFps(f32),
    /// What shows where no picture covers the frame, `[r, g, b, a]`.
    CanvasChanged([u8; 4]),
    DismissError,
    /// Pick where the project folder goes.
    Browse,
    /// The folder the picker answered with.
    FolderChosen(String),
    Create,
    /// Open a project that already exists, picked from disk.
    Open,
    /// The folder the Open picker answered with.
    OpenChosen(PathBuf),
    /// Make a project of a CapCut draft, picked from CapCut's drafts.
    ImportCapcut,
    /// The folder Import was answered with.
    CapcutChosen(PathBuf),
    OpenRecent(String),
    ForgetRecent(String),
    /// Show a project's folder in the file manager.
    RevealRecent(String),
    /// What the projects' search field holds now.
    SearchEdited(String),
    /// How the projects are ordered: [`SORT_RECENT`] or [`SORT_NAME`].
    Sort(i32),
    /// One of the learn-and-community cards, or the version line, by the
    /// name [`link`] knows it by.
    Link(String),
    /// Files or folders dropped on the launch screen: a project folder
    /// opens, and anything else starts a new project to go into.
    Dropped(Vec<PathBuf>),
    /// The media and the remembered project location have been checked on
    /// a worker. Neither probe nor a network folder lookup holds the window.
    QuickProbed {
        results: Vec<Result<media::MediaSummary, String>>,
        location: String,
    },
}

/// The projects in the order they were last opened, newest first.
pub const SORT_RECENT: i32 = 0;
/// The projects by name, A to Z.
pub const SORT_NAME: i32 = 1;

/// The recents the grid shows: those whose name or folder holds every
/// word of the query, ignoring case, newest first or by name. A missing
/// folder is found and sorted like any other.
pub fn shown<'a>(
    recents: &'a [projects::Recent],
    query: &str,
    sort: i32,
) -> Vec<&'a projects::Recent> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut shown: Vec<&projects::Recent> = recents
        .iter()
        .filter(|recent| {
            let name = recent.info.name.to_lowercase();
            let path = recent.info.path.to_lowercase();
            words
                .iter()
                .all(|word| name.contains(word.as_str()) || path.contains(word.as_str()))
        })
        .collect();
    if sort == SORT_NAME {
        shown.sort_by_cached_key(|recent| recent.info.name.to_lowercase());
    }
    shown
}

/// The official site, which the guides and the developer docs are pages of:
/// the same site as [`HOME`], under its own paths.
const SITE: &str = "https://concatapp.com";
/// Concat's home on the web: its library and its forum.
const HOME: &str = "https://concatapp.com/";
/// The repository: the code, the issues, the releases.
pub const REPOSITORY: &str = "https://github.com/jub0t/Concat";

/// Where each of the launch screen's links goes, by the name the screen
/// sends. One table, so a moved page is one line here. Every address is a
/// page of the website's own content - src/content/guides in its
/// repository - or the repository's, and None for a name nobody sends.
/// "shortcuts" is not here: it opens Settings, not a page.
pub fn link(name: &str) -> Option<String> {
    Some(match name {
        "guides" => format!("{SITE}/guides/"),
        "report" => format!("{SITE}/guides/report-a-problem/"),
        "github" => REPOSITORY.to_owned(),
        // The gradient card: Concat's home on the web.
        "website" => HOME.to_owned(),
        // The invite the README carries.
        "discord" => "https://discord.gg/DVuPfpXfqP".to_owned(),
        // The notes for the release this build is, under the tag the
        // release workflow pushes.
        "release-notes" => format!("{REPOSITORY}/releases/tag/v{}", env!("CARGO_PKG_VERSION")),
        _ => return None,
    })
}

/// The sheet on the launch screen.
pub struct StartPane {
    /// The sheet is up. Down again once the project it describes opens,
    /// and not before: a create that fails keeps the form, and its notice,
    /// on screen.
    pub composing: bool,
    pub name: String,
    /// Whether `name` is the person's: typed into the field, and not
    /// blank or a name of the sheet's own. A name the sheet made up moves
    /// on whenever the sheet comes up - past the folders already there,
    /// and into the language chosen since - whatever language it was made
    /// in; the person's is kept as typed.
    typed: bool,
    pub location: String,
    /// Index into [`ASPECTS`].
    pub aspect: usize,
    /// Index into [`SIZES`], or one past its end for a custom frame.
    pub size: usize,
    /// Index into [`RATES`], or one past its end for a custom rate.
    pub rate: usize,
    /// The custom frame, even on both sides; seeded from the preset that
    /// was picked when Custom was, so the fields start from a real frame.
    pub custom_size: (u32, u32),
    /// The custom rate, as an exact fraction.
    pub custom_rate: (i64, i64),
    /// What shows where no picture covers the frame (#456): black, as
    /// every project before it had.
    pub canvas: [u8; 4],
    pub busy: bool,
    pub error: String,
    /// The projects' search, as typed; empty shows them all.
    pub query: String,
    /// [`SORT_RECENT`] or [`SORT_NAME`].
    pub sort: i32,
    /// Media dropped on the launch screen, waiting for the project the
    /// sheet is about to make: imported into it once it opens, and let go
    /// if the sheet is put down instead.
    pub dropped: Vec<PathBuf>,
}

impl Default for StartPane {
    fn default() -> Self {
        Self {
            composing: false,
            name: untitled_word(),
            typed: false,
            location: default_location(),
            aspect: 0,
            // 1080p, not the first of the three. The size everything else
            // in the app assumes, and the one a phone and a desk agree on.
            size: 1,
            rate: 3,
            custom_size: (1920, 1080),
            custom_rate: (30, 1),
            canvas: [0, 0, 0, 255],
            busy: false,
            error: String::new(),
            query: String::new(),
            sort: SORT_RECENT,
            dropped: Vec::new(),
        }
    }
}

/// Puts the folder the last project went in into the sheet's Location in
/// place of `default`, once a thread of its own has found it is still a
/// folder. Looking can take the system's network time-out - tens of
/// seconds for a mapped drive whose share is offline - so the launch never
/// waits on it: until the answer, and when the folder is gone or the look
/// never comes back, the sheet offers the default. A Location typed or
/// chosen meanwhile is left as it is.
pub fn offer_remembered_folder(prefs: &crate::prefs::Preferences, default: &str) {
    if prefs.last_project_location.is_none() {
        return;
    }
    let prefs = prefs.clone();
    let default = default.to_owned();
    let looked = std::thread::Builder::new()
        .name("project folder".to_owned())
        .spawn(move || {
            let Some(folder) = prefs.project_folder().map(str::to_owned) else {
                log::info!(
                    "start: the folder the last project went in is not there now; new projects go in the default"
                );
                return;
            };
            crate::host::on_ui(move |studio, _, _| {
                if studio.start.location == default && !studio.start.busy {
                    studio.start.location = folder;
                }
            });
        });
    if let Err(error) = looked {
        log::warn!(
            "start: wanted to look for the folder the last project went in and could not start a thread to ({error}); new projects go in the default"
        );
    }
}

/// Where a new project goes unless told otherwise; see [`location_on`].
fn default_location() -> String {
    location_on(dirs::desktop_dir(), home_folder)
}

/// Quick edits use the last saved project folder, even when opened before
/// the new-project sheet's asynchronous location lookup has finished.
/// Call this on a worker: the remembered folder might be on a network drive.
fn quick_location(prefs: &crate::prefs::Preferences, default: String) -> String {
    prefs.project_folder().map(str::to_owned).unwrap_or(default)
}

/// Where a new project goes: a Concat folder on the desktop. The desktop
/// the system names, not `~/Desktop`: on Windows OneDrive often moves it,
/// and on Linux it is called what the desktop's language calls it.
fn location_on(desktop: Option<PathBuf>, home: impl Fn(&str) -> String) -> String {
    desktop
        .map(|desktop| desktop.join("Concat").to_string_lossy().into_owned())
        .unwrap_or_else(|| home("Desktop/Concat"))
}

/// What a project is called before anyone names it, in the interface's
/// language: the sheet's suggestion, numbered when taken, and the
/// window's name for the project before one opens.
pub fn untitled_word() -> String {
    t("common.untitledProject")
}

/// Whether `name` is one this sheet made up rather than one somebody
/// typed: "Untitled project", or that with a number after it.
fn is_untitled(name: &str) -> bool {
    let name = name.trim();
    let word = untitled_word();
    name.is_empty()
        || name == word
        || name
            .strip_prefix(word.as_str())
            .and_then(|rest| rest.strip_prefix(' '))
            .is_some_and(|number| number.parse::<u32>().is_ok_and(|n| n >= 2))
}

/// The first of "Untitled project", "Untitled project 2", ... whose folder
/// is not `taken`. A second new project in the same place used to be
/// refused as "already exists" until it was renamed by hand.
/// https://github.com/jub0t/Concat/issues/151
fn first_free_untitled(taken: impl Fn(&str) -> bool) -> String {
    let word = untitled_word();
    std::iter::once(word.clone())
        .chain((2u32..).map(|count| format!("{word} {count}")))
        .find(|name| !taken(&projects::folder_name(name)))
        .expect("the numbers do not run out")
}

/// A quick edit is named after its first readable file, without reusing an
/// existing project or other folder.
fn quick_names(path: &Path) -> impl Iterator<Item = String> {
    let name = path
        .file_stem()
        .map(|stem| projects::folder_name(&stem.to_string_lossy()))
        .unwrap_or_else(untitled_word);
    std::iter::once(name.clone()).chain((2u32..).map(move |count| format!("{name} {count}")))
}

/// Keep the source's exact frame rate when it is in the editor's range,
/// including NTSC fractions. The canvas obeys the same limits as a custom
/// project, so odd source dimensions cannot make an unexportable project.
fn quick_settings(video: &media::VideoStreamInfo) -> ((u32, u32), (i64, i64)) {
    let size = custom_frame(video.width as f32, video.height as f32);
    let rate = video
        .frame_rate_fraction
        .split_once('/')
        .and_then(|(num, den)| concat_doc::Rate::new(num.parse().ok()?, den.parse().ok()?).ok())
        .filter(|rate| {
            let (low, high) = crate::studio::FRAME_RATES;
            (low..=high).contains(&(f64::from(rate.num()) / f64::from(rate.den())))
        })
        .map(|rate| (i64::from(rate.num()), i64::from(rate.den())))
        .unwrap_or_else(|| custom_rate(video.frame_rate));
    (size, rate)
}

/// Reserve the folder before writing its manifest, so two quick edits of
/// the same file (from two Explorer windows, for example) cannot share it.
fn make_quick_project(
    location: &str,
    source: &Path,
    size: (u32, u32),
    rate: (i64, i64),
) -> Result<projects::ProjectInfo, String> {
    let parent = Path::new(location);
    std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    for name in quick_names(source) {
        let folder = parent.join(projects::folder_name(&name));
        match std::fs::create_dir(&folder) {
            Ok(()) => {
                let made = projects::create(
                    location,
                    &name,
                    size.0,
                    size.1,
                    rate.0,
                    rate.1,
                    [0, 0, 0, 255],
                );
                if made.is_err() {
                    // Only remove our own empty reservation.
                    let _ = std::fs::remove_dir(&folder);
                }
                return made;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("{}: {error}", folder.display())),
        }
    }
    unreachable!("the numbers do not run out")
}

impl StartPane {
    /// Applies one message. The studio is the rest of the window; while
    /// this runs the studio's copy of the pane is a blank it must not read.
    pub fn update(&mut self, msg: StartMsg, studio: &mut Studio) {
        match msg {
            StartMsg::Compose => self.compose(),
            StartMsg::Dismiss => {
                self.composing = false;
                // The notice belongs to the attempt it reported on, not to
                // the next time the sheet comes up; and so do the files
                // dropped to start it.
                self.error.clear();
                self.dropped.clear();
            }
            StartMsg::NameEdited(name) => self.name_edited(name),
            StartMsg::LocationEdited(path) => self.location = path,
            StartMsg::AspectChanged(index) => {
                self.aspect = (index.max(0) as usize).min(ASPECTS.len() - 1);
            }
            StartMsg::SizeChanged(index) => {
                let index = (index.max(0) as usize).min(SIZES.len());
                if index == SIZES.len() && !self.custom_frame() {
                    self.custom_size = self.frame();
                }
                self.size = index;
            }
            StartMsg::RateChanged(index) => {
                let index = (index.max(0) as usize).min(RATES.len());
                if index == RATES.len() && !self.custom_rate_on() {
                    self.custom_rate = self.rate();
                }
                self.rate = index;
            }
            StartMsg::CustomWidth(width) => {
                self.custom_size = custom_frame(width, self.custom_size.1 as f32);
            }
            StartMsg::CustomHeight(height) => {
                self.custom_size = custom_frame(self.custom_size.0 as f32, height);
            }
            StartMsg::CustomFps(fps) => self.custom_rate = custom_rate(f64::from(fps)),
            StartMsg::CanvasChanged(canvas) => self.canvas = canvas,
            StartMsg::DismissError => self.error.clear(),
            // The picker runs with the studio unborrowed and answers as a
            // message of its own; see `host::after_dialog`.
            StartMsg::Browse => {
                let title = t("start.whereShouldProjectFolder");
                let current = self.location.clone();
                crate::host::after_dialog(
                    move || platform::pick_folder(&title, &current),
                    |studio, _, _, folder| {
                        studio.handle(crate::panes::Msg::Start(StartMsg::FolderChosen(
                            folder.to_string_lossy().into_owned(),
                        )));
                    },
                );
            }
            StartMsg::FolderChosen(folder) => self.location = folder,
            StartMsg::Create => self.create(studio),
            StartMsg::Open => self.open(),
            StartMsg::OpenChosen(folder) => Self::open_chosen(&folder, &self.location, studio),
            // Anything but a draft says it is not one, rather than that it is
            // no Concat project.
            StartMsg::CapcutChosen(folder) => {
                Self::import_capcut(&folder, &self.location, studio);
            }
            StartMsg::ImportCapcut => {
                let title = t("start.importCapcut");
                let drafts = concat_host::capcut::drafts_folder()
                    .map(|folder| folder.to_string_lossy().into_owned())
                    .unwrap_or_default();
                crate::host::after_dialog(
                    move || platform::pick_folder(&title, &drafts),
                    |studio, _, _, folder| {
                        studio.handle(crate::panes::Msg::Start(StartMsg::CapcutChosen(folder)));
                    },
                );
            }
            // Both of the grid's verbs report through the toast, as Open
            // does: the sheet is down while a card is pressed, and a notice
            // inside it would go unseen.
            StartMsg::OpenRecent(path) => {
                // A folder that has gone says so in words, not as the
                // manifest file it could not read.
                if !projects::is_project(Path::new(&path)) {
                    studio.notify(&tf("start.folderMissing", &[&path]), true);
                    studio.recents = projects::recents(&studio.host.dirs.config);
                    return;
                }
                if let Err(error) = studio.open_project_at(&path) {
                    studio.notify(&error, true);
                }
            }
            StartMsg::ForgetRecent(path) => {
                if let Err(error) = projects::forget(&studio.host.dirs.config, &path) {
                    studio.notify(&error, true);
                }
                studio.recents = projects::recents(&studio.host.dirs.config);
            }
            StartMsg::RevealRecent(path) => {
                if let Err(error) = platform::reveal(&path) {
                    studio.notify(&error, true);
                }
            }
            StartMsg::SearchEdited(query) => self.query = query,
            StartMsg::Sort(sort) => {
                self.sort = if sort == SORT_NAME {
                    SORT_NAME
                } else {
                    SORT_RECENT
                };
            }
            StartMsg::Link(name) => {
                if name == "shortcuts" {
                    use crate::panes::settings::{SHORTCUTS_PAGE, SettingsMsg};
                    studio.handle(crate::panes::Msg::Settings(SettingsMsg::Open));
                    studio.handle(crate::panes::Msg::Settings(SettingsMsg::PageChanged(
                        SHORTCUTS_PAGE,
                    )));
                    return;
                }
                let Some(url) = link(&name) else {
                    log::warn!(
                        "start: the launch screen asked for a link called {name:?}, which there is none of; nothing opened"
                    );
                    return;
                };
                if let Err(error) = platform::open_link(&url) {
                    studio.notify(&tf("start.couldNotOpenLink", &[&url, &error]), true);
                }
            }
            StartMsg::Dropped(paths) => self.dropped_on(paths, studio),
            StartMsg::QuickProbed { results, location } => {
                self.quick_probed(results, location, studio);
            }
        }
    }

    /// The name field as the person left it: only they edit it. Emptied,
    /// or left as one of the sheet's own names, it is the sheet's to
    /// suggest again.
    fn name_edited(&mut self, name: String) {
        self.typed = !is_untitled(&name);
        self.name = name;
    }

    /// Puts the sheet up. A name somebody typed is kept for next time; one
    /// the sheet made up is made again, in the language the interface is
    /// in now, past the folders already in the location: the one made at
    /// start-up, or before the language last changed, is no longer right.
    fn compose(&mut self) {
        self.composing = true;
        if !self.typed {
            self.name = self.free_untitled();
        }
    }

    /// Files or folders dropped on the launch screen. A project folder
    /// among them opens, the first if there are several, as Open would;
    /// media starts a quick edit unless the person is already composing a
    /// project of their own.
    fn dropped_on(&mut self, paths: Vec<PathBuf>, studio: &mut Studio) {
        if self.busy {
            return;
        }
        if let Some(folder) = paths
            .iter()
            .find(|path| projects::is_project(path) || concat_host::capcut::is_draft(path))
        {
            self.dropped.clear();
            self.composing = false;
            Self::open_chosen(folder, &self.location, studio);
            return;
        }
        let media: Vec<PathBuf> = paths.into_iter().filter(|path| path.exists()).collect();
        if media.is_empty() {
            studio.notify(&t("start.dropNothingToOpen"), true);
            return;
        }
        if self.composing {
            // An explicitly opened new-project sheet retains its settings.
            for path in media {
                if !self.dropped.contains(&path) {
                    self.dropped.push(path);
                }
            }
            return;
        }

        // Probe before creating anything: a corrupt or unsupported file
        // should not leave an empty project behind. The window stays free.
        self.busy = true;
        self.error.clear();
        let epoch = crate::host::project_epoch();
        let prefs = studio.prefs.clone();
        let default = default_location();
        crate::host::spawn(
            move || {
                let results = media
                    .iter()
                    .map(|path| {
                        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
                        let path = path
                            .to_str()
                            .ok_or_else(|| "media file path is not valid Unicode".to_owned())?;
                        concat_host::media::probe(path)
                    })
                    .collect::<Vec<_>>();
                // Do not wait for a possibly offline share when none of
                // the files could be read and there will be no project.
                let location = if results.iter().any(Result::is_ok) {
                    quick_location(&prefs, default)
                } else {
                    default
                };
                (results, location)
            },
            move |studio, _, _, (results, location)| {
                if epoch == crate::host::project_epoch() {
                    studio.handle(crate::panes::Msg::Start(StartMsg::QuickProbed {
                        results,
                        location,
                    }));
                } else {
                    studio.start.busy = false;
                }
            },
        );
    }

    /// Opens the project and puts the already-probed files on its timeline.
    fn quick_probed(
        &mut self,
        results: Vec<Result<media::MediaSummary, String>>,
        location: String,
        studio: &mut Studio,
    ) {
        self.busy = false;
        if !studio.on_start || studio.session.is_some() {
            return;
        }
        let Some(first) = results.iter().find_map(|result| result.as_ref().ok()) else {
            if let Some(error) = results.iter().find_map(|result| result.as_ref().err()) {
                self.error = crate::host::probe_error(error);
                studio.notify(&self.error, true);
            }
            return;
        };
        let ((width, height), (num, den)) = results
            .iter()
            .filter_map(|result| result.as_ref().ok())
            .find(|summary| summary.kind == media::FileKind::Video)
            .and_then(|summary| summary.video.as_ref())
            .map(quick_settings)
            .unwrap_or(((1920, 1080), (30, 1)));
        let made = make_quick_project(
            &location,
            Path::new(&first.path),
            (width, height),
            (num, den),
        );
        let project = made.as_ref().ok().map(|info| PathBuf::from(&info.path));
        if let Err(error) = made.and_then(|info| studio.open_project(info)) {
            log::error!("project: quick edit failed: {error}");
            self.error = error;
            studio.notify(&self.error, true);
            return;
        }
        self.composing = false;
        self.error.clear();
        self.typed = false;
        if let Some(project) = project
            && studio.prefs.remember_project_folder(&project)
        {
            studio.prefs.save(&studio.host.dirs);
        }
        self.location = location;
        studio.handle(crate::panes::Msg::Media(
            crate::panes::media_bin::MediaMsg::Imported {
                into: None,
                files: results
                    .into_iter()
                    .map(|file| crate::panes::media_bin::Found {
                        under: Vec::new(),
                        file,
                    })
                    .collect(),
            },
        ));
        let media = crate::doc_view::bin(studio.committed())
            .map(|(id, _)| id)
            .collect();
        studio.apply(concat_doc::commands::Command::AddClipsInSequence {
            media,
            lane: None,
            start: crate::doc_view::tick(0.0),
            ripple: false,
        });
    }

    /// Makes the project the sheet describes and opens it. The sheet comes
    /// down with the project open behind it; a failure leaves it up, with
    /// the reason in its notice.
    fn create(&mut self, studio: &mut Studio) {
        let name = self.name.trim().to_owned();
        let name = if name.is_empty() {
            self.free_untitled()
        } else {
            name
        };
        let (width, height) = self.frame();
        let (num, den) = self.rate();
        // A space typed or pasted around the folder is never part of it: it
        // would make a folder of that name beside the one meant.
        let location = self.location.trim().to_owned();
        if location.is_empty() {
            self.error = t("start.chooseWhereProjectFolder");
            return;
        }
        let made = projects::create(&location, &name, width, height, num, den, self.canvas)
            .inspect_err(|error| {
                log::error!(
                    "project: making {name} failed: {error}; the new-project sheet stays up"
                );
            });
        let project = made.as_ref().ok().map(|info| PathBuf::from(&info.path));
        let opened = made.and_then(|info| studio.open_project(info));
        self.busy = false;
        match opened {
            Ok(()) => {
                self.composing = false;
                self.error.clear();
                // A typed name is spent once its project is made: kept, the
                // next new project would be refused as already there.
                self.typed = false;
                // The next new project starts where this one went, as an
                // absolute folder, at the next launch too.
                if let Some(project) = project
                    && studio.prefs.remember_project_folder(&project)
                {
                    studio.prefs.save(&studio.host.dirs);
                }
                self.location = location;
                // What was dropped to start it goes in, the way an import
                // does: probed on a worker, with its own notice.
                let dropped = std::mem::take(&mut self.dropped);
                if !dropped.is_empty() {
                    studio.handle(crate::panes::Msg::Media(
                        crate::panes::media_bin::MediaMsg::Import(dropped),
                    ));
                }
            }
            Err(error) => self.error = error,
        }
    }

    /// Opens a project folder that already exists.
    ///
    /// The folder is checked before it is read, so picking the wrong one
    /// says which folder and what was wrong with it rather than reporting a
    /// missing file by its path — which is what `projects::open` has to say
    /// about a folder that was never a project in the first place.
    ///
    /// This is also what File › Open project does, from the menu bar of a
    /// window that already has a project in it. That is why it reports
    /// through the toast rather than through the sheet's notice: the sheet
    /// is down when this is pressed, and half the presses of this never see
    /// the launch screen at all.
    ///
    /// The picker runs with the studio unborrowed, as Browse's does, and
    /// the folder comes back as [`StartMsg::OpenChosen`]; see
    /// `host::after_dialog`.
    fn open(&self) {
        let title = t("start.openAProject");
        let current = self.location.clone();
        crate::host::after_dialog(
            move || platform::pick_folder(&title, &current),
            |studio, _, _, folder| {
                studio.handle(crate::panes::Msg::Start(StartMsg::OpenChosen(folder)));
            },
        );
    }

    /// The folder Open was answered with: checked, then opened. A CapCut
    /// draft is made a project of first, under `location` - where a new
    /// project goes - and the draft itself is left as it was (#477).
    fn open_chosen(folder: &Path, location: &str, studio: &mut Studio) {
        let path = folder.to_string_lossy().into_owned();
        if !projects::is_project(folder) && concat_host::capcut::is_draft(folder) {
            Self::import_capcut(folder, location, studio);
            return;
        }
        if !projects::is_project(folder) {
            studio.notify(&tf("start.notConcatProjectFolder", &[&path]), true);
            return;
        }
        if let Err(error) = studio.open_project_at(&path) {
            studio.notify(&error, true);
        }
    }

    /// Makes a project of the CapCut draft in `folder` and opens it, saying
    /// how much of it came across: what did not is named in the log.
    fn import_capcut(folder: &Path, location: &str, studio: &mut Studio) {
        let imported = concat_host::capcut::import(folder, location);
        match imported {
            Ok(import) => {
                let left = import.notes.len();
                if let Err(error) = studio.open_project(import.project) {
                    studio.notify(&error, true);
                    return;
                }
                let said = if left == 0 {
                    t("start.capcutImported")
                } else {
                    tf("start.capcutImportedSome", &[&left])
                };
                studio.notify(&said, false);
            }
            Err(error) => {
                log::error!(
                    "project: making a project of the draft {} failed: {error}; nothing was made",
                    folder.display()
                );
                studio.notify(&tf("start.capcutImportFailed", &[&error]), true);
            }
        }
    }

    /// The first untitled name with no folder of that name where the sheet
    /// says the project goes. Any folder counts, not only a project: a new
    /// project is not made inside something that is already there.
    fn free_untitled(&self) -> String {
        let location = self.location.trim();
        if location.is_empty() {
            return untitled_word();
        }
        first_free_untitled(|folder| Path::new(location).join(folder).exists())
    }

    /// Whether the frame is typed rather than picked.
    fn custom_frame(&self) -> bool {
        self.size >= SIZES.len()
    }

    /// Whether the rate is typed rather than picked.
    fn custom_rate_on(&self) -> bool {
        self.rate >= RATES.len()
    }

    /// The frame the sheet describes: the typed one, or the shape at the
    /// size.
    fn frame(&self) -> (u32, u32) {
        if self.custom_frame() {
            self.custom_size
        } else {
            frame_size(self.aspect, self.size)
        }
    }

    /// The rate the sheet describes, as an exact fraction.
    fn rate(&self) -> (i64, i64) {
        if self.custom_rate_on() {
            self.custom_rate
        } else {
            let (_, num, den) = RATES[self.rate];
            (num, den)
        }
    }

    /// The sheet as Slint shows it.
    pub fn data(&self) -> StartData {
        let (width, height) = self.frame();
        let (num, den) = self.rate();
        StartData {
            composing: self.composing,
            name: self.name.as_str().into(),
            location: self.location.as_str().into(),
            aspect: self.aspect as i32,
            size: self.size as i32,
            rate: self.rate as i32,
            size_readout: format!("{width} x {height}").into(),
            canvas: slint::Color::from_argb_u8(
                self.canvas[3],
                self.canvas[0],
                self.canvas[1],
                self.canvas[2],
            ),
            custom_width: width as f32,
            custom_height: height as f32,
            custom_fps: fps_of(num, den) as f32,
            frame_aspect: width as f32 / height.max(1) as f32,
            rate_readout: format!("{num}/{den} fps").into(),
            rate_options: slint::ModelRc::from(std::rc::Rc::new(slint::VecModel::from(
                RATES
                    .iter()
                    .map(|(label, _, _)| slint::SharedString::from(format!("{label} fps")))
                    .chain(std::iter::once(t("common.custom").into()))
                    .collect::<Vec<_>>(),
            ))),
            busy: self.busy,
            error: self.error.as_str().into(),
            dropped: self.dropped.len() as i32,
            query: self.query.as_str().into(),
            sort: self.sort,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// New projects go on the desktop the system names, or under the home
    /// folder's Desktop when it names none.
    #[test]
    fn new_projects_go_on_the_desktop() {
        let home = |name: &str| format!("/home/{name}");
        assert_eq!(
            PathBuf::from(location_on(Some(PathBuf::from("/desk")), home)),
            Path::new("/desk").join("Concat")
        );
        assert_eq!(location_on(None, home), "/home/Desktop/Concat");
    }

    /// The next untitled name skips every folder already there, and starts
    /// over at the plain name once that is free again.
    #[test]
    fn a_second_untitled_project_gets_a_name_of_its_own() {
        // The names are the interface's words: English, held so, while
        // another test may be choosing a language.
        let _english = crate::i18n::language_lock();
        assert_eq!(first_free_untitled(|_| false), "Untitled project");
        let taken = ["Untitled project", "Untitled project 2"];
        assert_eq!(
            first_free_untitled(|folder| taken.contains(&folder)),
            "Untitled project 3"
        );
        let taken = ["Untitled project 2"];
        assert_eq!(
            first_free_untitled(|folder| taken.contains(&folder)),
            "Untitled project"
        );
    }

    #[test]
    fn quick_edits_resolve_the_remembered_folder_before_creating() {
        let root =
            std::env::temp_dir().join(format!("concat-quick-location-{}", std::process::id()));
        let remembered = root.join("projects");
        let fallback = root.join("default").to_string_lossy().into_owned();
        std::fs::create_dir_all(&remembered).unwrap();
        let mut prefs = crate::prefs::Preferences::default();
        assert!(prefs.remember_project_folder(&remembered.join("previous")));
        assert_eq!(
            PathBuf::from(quick_location(&prefs, fallback.clone())),
            remembered
        );
        std::fs::remove_dir(&remembered).unwrap();
        assert_eq!(quick_location(&prefs, fallback.clone()), fallback);
        prefs.last_project_location = None;
        assert_eq!(quick_location(&prefs, fallback.clone()), fallback);
        let _ = std::fs::remove_dir(&root);
    }

    #[test]
    fn quick_edits_skip_existing_folders() {
        let root =
            std::env::temp_dir().join(format!("concat-quick-project-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let taken = root.join("My clip");
        std::fs::create_dir(&taken).unwrap();
        let sentinel = taken.join("keep.txt");
        std::fs::write(&sentinel, b"existing file").unwrap();
        let location = root.to_str().unwrap();
        let source = Path::new("videos/My clip.mp4");
        let first = make_quick_project(location, source, (1920, 1080), (30, 1)).unwrap();
        let second = make_quick_project(location, source, (1920, 1080), (30, 1)).unwrap();
        assert_eq!(first.name, "My clip 2");
        assert_eq!(second.name, "My clip 3");
        assert!(projects::is_project(Path::new(&first.path)));
        assert!(projects::is_project(Path::new(&second.path)));
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"existing file");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn quick_edits_keep_portrait_and_fractional_frame_rate() {
        let video = media::VideoStreamInfo {
            index: 0,
            codec: "h264".into(),
            width: 1080,
            height: 1920,
            frame_rate: 29.97,
            frame_rate_fraction: "30000/1001".into(),
            color_range: None,
            color_space: media::ColorSpace::Sdr,
        };
        assert_eq!(quick_settings(&video), ((1080, 1920), (30000, 1001)));
    }

    /// The search finds by every word, in the name or the folder, and the
    /// sort by name ignores case; the list's own order is the recent one.
    #[test]
    fn the_projects_search_and_sort() {
        let recent = |name: &str, path: &str| projects::Recent {
            info: projects::ProjectInfo {
                canvas: [0, 0, 0, 255],
                path: path.into(),
                name: name.into(),
                width: 1920,
                height: 1080,
                rate_num: 30,
                rate_den: 1,
                opened_at: 0,
            },
            present: true,
            edited_at: None,
        };
        let list = [
            recent("beach vlog", "/v/summer/beach"),
            recent("Podcast 12", "/v/pods/12"),
            recent("Apple ad", "/v/clients/apple"),
        ];
        let names = |shown: Vec<&projects::Recent>| -> Vec<String> {
            shown
                .iter()
                .map(|recent| recent.info.name.clone())
                .collect()
        };
        assert_eq!(
            names(shown(&list, "", SORT_RECENT)),
            ["beach vlog", "Podcast 12", "Apple ad"]
        );
        assert_eq!(
            names(shown(&list, "", SORT_NAME)),
            ["Apple ad", "beach vlog", "Podcast 12"]
        );
        assert_eq!(names(shown(&list, "SUMMER", SORT_RECENT)), ["beach vlog"]);
        assert_eq!(names(shown(&list, "pod 12", SORT_RECENT)), ["Podcast 12"]);
        assert!(shown(&list, "nothing", SORT_RECENT).is_empty());
    }

    /// Every link the launch screen sends goes somewhere, and the release
    /// notes are this build's tag.
    #[test]
    fn every_link_has_an_address() {
        for name in [
            "guides",
            "report",
            "github",
            "discord",
            "website",
            "release-notes",
        ] {
            assert!(
                link(name).is_some_and(|url| url.starts_with("https://")),
                "{name}"
            );
        }
        assert_eq!(
            link("release-notes").unwrap(),
            format!("{REPOSITORY}/releases/tag/v{}", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(link("nowhere"), None);
    }

    /// Only a name the sheet made up is replaced; a typed one is kept.
    #[test]
    fn only_a_made_up_name_moves_on() {
        let _english = crate::i18n::language_lock();
        for name in [
            "",
            "  ",
            "Untitled project",
            "Untitled project 2",
            "Untitled project 41",
        ] {
            assert!(is_untitled(name), "{name:?}");
        }
        for name in [
            "My film",
            "Untitled project 1",
            "Untitled project two",
            "Untitled projects",
            "Untitled project 2 final",
        ] {
            assert!(!is_untitled(name), "{name:?}");
        }
    }

    /// Composing again after a project was made in the same place offers
    /// the next free name, not the one that would be refused.
    #[test]
    fn compose_offers_a_name_that_is_free_in_the_location() {
        let _english = crate::i18n::language_lock();
        let root = std::env::temp_dir().join(format!("concat-untitled-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Untitled project")).unwrap();
        let pane = StartPane {
            location: root.to_string_lossy().into_owned(),
            ..StartPane::default()
        };
        assert_eq!(pane.free_untitled(), "Untitled project 2");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The language chosen for the interface, for as long as the value
    /// lives, in a scratch config folder; English again after, whatever
    /// happens in between.
    struct Chosen {
        dirs: concat_host::AppDirs,
        root: PathBuf,
        _held: std::sync::MutexGuard<'static, ()>,
    }

    impl Chosen {
        fn language(code: &str, tag: &str) -> Chosen {
            let held = crate::i18n::language_lock();
            let root =
                std::env::temp_dir().join(format!("concat-start-{tag}-{}", std::process::id()));
            let dirs = concat_host::AppDirs::under(&root);
            crate::i18n::select(code, &dirs);
            Chosen {
                dirs,
                root,
                _held: held,
            }
        }
    }

    impl Drop for Chosen {
        fn drop(&mut self) {
            crate::i18n::select(crate::i18n::ENGLISH, &self.dirs);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// In another language the sheet suggests that language's word, then
    /// it numbered, past a folder of the word already in the location.
    #[test]
    fn the_suggested_name_is_in_the_chosen_language() {
        let chosen = Chosen::language("de", "de");
        let word = untitled_word();
        assert_eq!(word, "Unbenanntes Projekt");
        assert_eq!(first_free_untitled(|_| false), word);
        assert_eq!(
            first_free_untitled(|folder| folder == word),
            format!("{word} 2")
        );
        let location = chosen.root.join("projects");
        std::fs::create_dir_all(location.join(&word)).unwrap();
        let pane = StartPane {
            location: location.to_string_lossy().into_owned(),
            ..StartPane::default()
        };
        assert_eq!(pane.name, word);
        assert_eq!(pane.free_untitled(), format!("{word} 2"));
        let nowhere = StartPane {
            location: String::new(),
            ..StartPane::default()
        };
        assert_eq!(nowhere.free_untitled(), word);
    }

    /// A name the sheet made up in one language is still the sheet's in
    /// another: the sheet coming up again makes it afresh, in the language
    /// chosen since and past the folders there. A sheet made before the
    /// language was chosen - at start-up - does the same, so its first
    /// suggestion is never left in English.
    #[test]
    fn a_made_up_name_follows_the_language() {
        let chosen = Chosen::language(crate::i18n::ENGLISH, "follow");
        let location = chosen.root.join("projects");
        std::fs::create_dir_all(location.join("Untitled project")).unwrap();
        let mut pane = StartPane {
            location: location.to_string_lossy().into_owned(),
            ..StartPane::default()
        };
        pane.compose();
        assert_eq!(pane.name, "Untitled project 2");

        crate::i18n::select("pt-BR", &chosen.dirs);
        let word = untitled_word();
        assert_eq!(word, "Projeto sem título");
        std::fs::create_dir_all(location.join(&word)).unwrap();
        pane.compose();
        assert_eq!(pane.name, format!("{word} 2"));
    }

    /// What the person types is kept, whatever the language; blank, or
    /// left as one of the sheet's own names, it is the sheet's again.
    #[test]
    fn a_typed_name_is_kept_and_a_cleared_one_is_suggested_again() {
        let chosen = Chosen::language("fr", "typed");
        let mut pane = StartPane {
            location: chosen.root.join("projects").to_string_lossy().into_owned(),
            ..StartPane::default()
        };
        pane.name_edited("Untitled project".to_owned());
        pane.compose();
        assert_eq!(pane.name, "Untitled project", "typed, in another language");
        pane.name_edited("  ".to_owned());
        pane.compose();
        assert_eq!(pane.name, untitled_word());
        pane.name_edited(format!("{} 3", untitled_word()));
        pane.compose();
        assert_eq!(pane.name, untitled_word());
    }
}
