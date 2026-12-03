// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors
//! Projects: opening, saving, recents and templates.

use super::*;

impl Studio {
    // ── projects ──

    /// Opens a project as the session and leaves the launch screen, or
    /// says why it could not.
    pub fn open_project(&mut self, info: ProjectInfo) -> Result<(), String> {
        let name = info.name.clone();
        let began = std::time::Instant::now();
        let opened = self.open_project_timed(info);
        match &opened {
            Ok(()) => {
                if self.session.is_some() {
                    let doc = self.committed();
                    let tracks = match doc_view::lanes(doc).len() {
                        1 => "1 track".to_owned(),
                        count => format!("{count} tracks"),
                    };
                    log::info!(
                        "project: opened {name} in {} · {tracks}, {}, {}",
                        concat_log::span(began.elapsed()),
                        clips_of(doc_view::items(doc).len()),
                        concat_log::span(std::time::Duration::from_secs_f64(
                            doc_view::secs(doc_view::duration(doc)).max(0.0)
                        )),
                    );
                }
            }
            Err(error) => {
                let left = if self.session.is_some() {
                    format!("{} stays open", self.project_name)
                } else {
                    "the launch screen stays up".to_owned()
                };
                log::error!("project: opening {name} failed: {error}; {left}");
            }
        }
        // A Text to speech pane the layout brought back, or one the last
        // project left up, opens on this project's selection and bin.
        if opened.is_ok() && self.dock.contains(crate::ui::PaneKind::Speech) && !self.speech.running
        {
            self.handle(crate::panes::Msg::Speech(
                crate::panes::speech::SpeechMsg::Open,
            ));
        }
        opened
    }

    /// The project in the folder at `path`, read and opened: what Open and
    /// Recents do. A folder that will not read says so in the log as
    /// [`Studio::open_project`] does for one that will not open.
    pub fn open_project_at(&mut self, path: &str) -> Result<(), String> {
        let info = projects::open(path).inspect_err(|error| {
            let left = if self.session.is_some() {
                format!("{} stays open", self.project_name)
            } else {
                "the launch screen stays up".to_owned()
            };
            log::error!(
                "project: reading {} failed: {error}; {left}",
                file_name_of(path)
            );
        })?;
        self.open_project(info)
    }

    /// Starts a new project from a saved template, asking for one file for
    /// each placeholder slot before unpacking it.
    pub fn use_template(&mut self, path: &str) {
        let Some(info) = self
            .saved_templates
            .iter()
            .find(|template| template.path == path)
            .cloned()
        else {
            self.notify(&t("studio.templateNoLongerAvailable"), true);
            return;
        };
        // Trimmed as the sheet's Create trims it: a space around the folder
        // is never part of it.
        let location = self.start.location.trim().to_owned();
        if location.is_empty() {
            self.notify(&t("start.chooseWhereProjectFolder"), true);
            return;
        }
        let name = next_template_project_name(&info.name, &location);
        choose_template_slots(info, location, name, 0, Vec::new());
    }

    /// Asks before deleting a saved template: it holds its own copies of
    /// the music and pictures it was saved with, and is gone for good.
    pub fn ask_delete_template(&mut self, path: &str) {
        let Some(info) = self.saved_templates.iter().find(|held| held.path == path) else {
            return;
        };
        self.confirm = Some(Confirm::DeleteTemplate {
            path: info.path.clone(),
            name: info.name.clone(),
        });
    }

    /// Deletes a saved template, and reads the shelf again whether or not
    /// it went: a folder already taken away by hand leaves the shelf too.
    pub(super) fn delete_template(&mut self, path: &str) {
        let config = self.host.dirs.config.clone();
        let path = path.to_owned();
        spawn_long(
            move || {
                let deleted = templates::delete(&config, &path);
                (deleted, templates::list(&config))
            },
            |studio, _, _, (deleted, left)| {
                studio.saved_templates = left;
                if let Err(error) = deleted {
                    log::warn!("templates: a template was not deleted: {error}");
                    studio.notify(&error, true);
                }
            },
        );
    }

    /// [`Studio::open_project`], which says how it went.
    fn open_project_timed(&mut self, info: ProjectInfo) -> Result<(), String> {
        log::debug!("project: opening {}", info.path);
        // File › Open and Recents from a window with a project in it: that
        // project is closed first, as a close would - saved, its folder let
        // go, its jobs stopped. Swapping the session alone dropped what the
        // last autosave had not written yet and kept the old folder locked
        // against every other Concat for the rest of the run. A save that
        // fails keeps it open and the other one shut.
        if let Some(open) = self
            .session
            .as_ref()
            .map(|session| session.path().to_owned())
        {
            if same_folder(&open, &info.path) {
                log::debug!("project: {} is already open", info.name);
                return Ok(());
            }
            self.save_and_release()
                .map_err(|error| tf("studio.couldNotSave", &[&error]))?;
        }
        match self
            .host
            .open_projects
            .claim(&info.path, concat_api::Holder::Window)
        {
            Ok(()) => {}
            Err(concat_api::Refusal::Here(_)) => {
                return Err(t("studio.projectOpenThroughRemote"));
            }
            // Another process has it - a second window, an agent's
            // `concat --mcp`, the CLI - and two saving one folder lose
            // each other's work.
            Err(concat_api::Refusal::Elsewhere(owner)) => {
                let pid = owner
                    .pid
                    .map(|pid| pid.to_string())
                    .unwrap_or_else(|| "?".to_owned());
                log::debug!("project: {} is held by process {pid}", info.path);
                return Err(tf("studio.projectOpenElsewhere", &[&pid]));
            }
        }
        // When the project was last saved, read before anything opening it
        // can write: what tells a voiceover it lost from one taken out of
        // it; see `voiceover::lost_takes`.
        let saved = std::fs::metadata(projects::manifest_path(std::path::Path::new(&info.path)))
            .and_then(|meta| meta.modified())
            .ok();
        // The effects the project keeps copies of are in the catalogue
        // before it opens: what reads its links as it opens - stand-ins
        // for retired effects, the notice of ones not installed - finds
        // them there.
        self.carry_from(Some(concat_host::carried::folder(std::path::Path::new(
            &info.path,
        ))));
        match Session::open_info(&info) {
            Ok(session) => {
                if let Err(error) = projects::remember(&self.host.dirs.config, &info) {
                    log::warn!(
                        "project: adding {} to Recents failed: {error}; it opens all the same",
                        info.name
                    );
                }
                self.pause();
                // Copies of every video, which earlier builds wrote here on
                // import: gigabytes nothing reads any more.
                let copies = std::path::Path::new(session.path())
                    .join("cache")
                    .join("proxy");
                crate::host::spawn_detached(move || {
                    if copies.is_dir()
                        && let Err(error) = std::fs::remove_dir_all(&copies)
                    {
                        log::warn!("project: {} was not removed: {error}", copies.display());
                    }
                });
                self.session = Some(session);
                self.refresh_document();
                self.unread_pending = None;
                // The dialog starts this project blank: nothing put off in
                // another is carried in, and what this one cannot find is
                // asked about below.
                self.relink = Default::default();
                crate::host::next_project_epoch();
                self.forget_art();
                self.art_failed.clear();
                self.art_stamp = None;
                self.window_failed.clear();
                self.echo = None;
                self.dirty = false;
                self.script = None;
                self.project_name = info.name.clone();
                self.export.name = projects::folder_name(&info.name);
                // Destination: a Browse pick remembered for this project, or
                // the project folder - also when the pick has since gone (a
                // drive unplugged, a folder deleted), so an export is never
                // sent somewhere it cannot be written. Resolution is set when
                // the sheet opens.
                self.export.folder = self
                    .prefs
                    .export_folders
                    .get(&info.path)
                    .filter(|folder| std::path::Path::new(folder.as_str()).is_dir())
                    .cloned()
                    .unwrap_or_else(|| info.path.clone());
                self.selection.clear();
                self.transition_selected = None;
                self.media.reset();
                self.playhead = 0.0;
                self.handle(crate::panes::Msg::Timeline(
                    crate::panes::timeline::TimelineMsg::Reset,
                ));
                self.on_start = false;
                self.handle(crate::panes::Msg::Monitor(
                    crate::panes::monitor::MonitorMsg::Opened,
                ));
                self.recents = projects::recents(&self.host.dirs.config);
                self.host.monitor.clear();
                self.audition = None;
                self.revision += 1;
                self.flat = None;
                self.sync_audio();
                self.request_media_art();
                self.request_preview();
                self.fetch_project_fonts();
                self.ensure_cutouts();
                self.ensure_stabilizers();
                self.ensure_voices();
                self.ensure_regions();
                self.follow_transcript();

                // Effects this build no longer has, named once as the project
                // opens: their links stay in the clips, marked not installed.
                let retired = retired_effects(self.committed());
                if !retired.is_empty() {
                    self.notify(&tf("studio.retiredEffects", &[&retired.join(", ")]), false);
                }
                // Effects that open as the ones standing in for them: the
                // document changes when it is next saved, so say so.
                let upgraded = self
                    .session
                    .as_ref()
                    .map(|session| upgraded_effects(session.upgraded()))
                    .unwrap_or_default();
                if !upgraded.is_empty() {
                    self.notify(
                        &tf("studio.upgradedEffects", &[&upgraded.join(", ")]),
                        false,
                    );
                }
                // Parts of the file this build cannot read - from a newer
                // Concat, or damaged - are kept in it unchanged, and the
                // person told once, after the other notices of this open.
                // A project of an earlier Concat, just made into one of
                // this one, is said instead: its document is new, so it
                // has nothing unread.
                let unread = self.session.as_ref().and_then(|session| {
                    session
                        .imported()
                        .map(earlier_notice)
                        .or_else(|| unread_notice(session.notes()))
                });

                // Files that are gone are asked after.
                if self.session.is_some() {
                    let missing = crate::panes::relink::missing_media(self.committed());
                    if !missing.is_empty() {
                        self.handle(crate::panes::Msg::Relink(
                            crate::panes::relink::RelinkMsg::Show(missing),
                        ));
                    }
                }
                // The relink dialog opening now would hide the notice while
                // the person deals with it: it waits for the dialog to close.
                if let Some(notice) = unread {
                    if self.relink.open {
                        self.unread_pending = Some(notice);
                    } else {
                        self.warn(&notice);
                    }
                }
                // Voiceovers still recording when Concat last let this
                // project go without them - a crash, a quit without saving
                // - go back in Media.
                crate::panes::voiceover::recover_lost_takes(self, saved);
                Ok(())
            }
            Err(error) => {
                self.host.open_projects.release(&info.path);
                Err(error)
            }
        }
    }

    /// Looks again for the files the open project uses, now the window is
    /// back in front: one moved, renamed or deleted in another program
    /// meanwhile is asked about on the person's return, not at the next
    /// open, while the preview fails on it unexplained. Nothing on the
    /// launch screen.
    ///
    /// The files are looked for on a worker. A network share gone away or
    /// a disk asleep holds each look for seconds, and the window froze for
    /// that long every time it was brought back. One look runs at a time:
    /// a return while one runs asks for one more after it, never a queue.
    /// What a look finds lands only while its project is still the open
    /// one, and is published only when it changes the dialog.
    pub fn look_for_lost_media(&mut self) {
        if self.on_start || self.session.is_none() {
            return;
        }
        let epoch = crate::host::project_epoch();
        if let Some(running) = self
            .lost_look
            .as_mut()
            .filter(|running| running.epoch == epoch)
        {
            running.again = true;
            return;
        }
        self.lost_look = Some(LostLook {
            epoch,
            again: false,
        });
        let files = crate::panes::relink::files_to_look_for(self.committed());
        let changed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let shown = Arc::clone(&changed);
        crate::host::spawn_in_project_publishing(
            move || crate::panes::relink::not_on_disk(files),
            move |studio, _, _, lost| {
                let again = studio
                    .lost_look
                    .take()
                    .is_some_and(|finished| finished.again);
                let moved = studio.lay_lost_media(lost);
                shown.store(moved, std::sync::atomic::Ordering::Relaxed);
                if again {
                    studio.look_for_lost_media();
                }
            },
            move |studio, app, models| {
                if changed.load(std::sync::atomic::Ordering::Relaxed) {
                    studio.publish(app, models);
                }
            },
        );
    }

    /// What a look found lost, laid over the Missing Media dialog (see
    /// `RelinkPane::recheck`). True when the dialog opened, closed or now
    /// lists other files: nothing else a look changes is drawn.
    fn lay_lost_media(&mut self, lost: Vec<crate::panes::relink::MissingMedia>) -> bool {
        // The bin may have moved on while the look ran: a file relinked or
        // removed meanwhile is not lost under the path it was looked for at.
        let doc = self.committed();
        let lost: Vec<crate::panes::relink::MissingMedia> = lost
            .into_iter()
            .filter_map(|mut file| {
                let media = doc_view::parse::<MediaId>(&file.id)
                    .and_then(|id| doc_view::media(doc, id))
                    .filter(|media| !media.placeholder && media.path == file.path)?;
                file.name.clone_from(&media.name);
                Some(file)
            })
            .collect();
        let shown = |pane: &crate::panes::relink::RelinkPane| {
            let ids: Vec<String> = pane.items.iter().map(|item| item.id.clone()).collect();
            (pane.open, ids)
        };
        let before = shown(&self.relink);
        self.handle(crate::panes::Msg::Relink(
            crate::panes::relink::RelinkMsg::Recheck(lost),
        ));
        shown(&self.relink) != before
    }

    /// Clears all cached artwork and waveforms from the current project.
    pub fn clear_project_cache(&mut self) {
        let Some(path) = self
            .session
            .as_ref()
            .map(|session| session.path().to_string())
        else {
            return;
        };
        match concat_host::projects::clear_cache(&path) {
            Ok(count) => self.notify(&format!("Cleared {count} cache files"), false),
            Err(error) => self.notify(&format!("Cache clear failed: {error}"), true),
        }
        self.request_media_art();
        self.request_preview();
    }

    /// Saves, then closes the session and returns to the launch screen.
    ///
    /// The save is made here and now, on this thread, and nothing is let
    /// go unless it landed: a save that fails keeps the project open - its
    /// session, its edits, its history and its jobs - says why in a
    /// notice, and gives the reason back to the way out that asked, which
    /// may offer to quit without it.
    pub fn close_project(&mut self) -> Result<(), String> {
        self.save_and_release().inspect_err(|error| {
            self.notify(&tf("studio.couldNotSave", &[error]), true);
        })
    }

    /// [`Studio::close_project`] without the notice: the project saved, then
    /// let go, or left open when the save fails.
    fn save_and_release(&mut self) -> Result<(), String> {
        log::debug!("project: closing {}", self.project_name);
        // Words still being typed land in the save, not on the floor.
        self.flush_commit();
        // So does a voiceover still being recorded, or stopped a moment ago
        // and not landed yet: put in this project's bin and on its
        // timeline as Stop would, for the save below to keep. Left to
        // Stop's own way, it was dropped on its way back and its file sat
        // in the audio folder unseen.
        if self.voiceover.holds_take() {
            self.handle(crate::panes::Msg::Voiceover(
                crate::panes::voiceover::VoiceoverMsg::ProjectClosing,
            ));
        }
        self.pause();
        // Captured after every autosave still on its way, so one that
        // reaches the disk later is passed over rather than put back.
        if let Some(session) = self.session.as_mut() {
            let pending = session.prepare_save(None);
            if let Err(error) = concat_host::session::write_save(&pending) {
                log::error!(
                    "project: saving {} to close it failed: {error}; it stays open",
                    self.project_name
                );
                self.dirty = true;
                return Err(error);
            }
        }
        let name = self.session.is_some().then(|| self.project_name.clone());
        self.release_project();
        if let Some(name) = name {
            log::info!("project: closed {name}");
        }
        Ok(())
    }

    /// Asks whether to quit though the project could not be saved: the
    /// window's ways out call it when `close_project` refused.
    pub fn offer_quit_without_saving(&mut self, error: String) {
        self.confirm = Some(Confirm::QuitWithoutSaving { error });
    }

    /// Lets the open project go, unsaved: what `close_project` does once
    /// the save has landed, and what quitting without saving does instead.
    pub(super) fn release_project(&mut self) {
        self.host.cutouts.cancel();
        self.host.stabilizers.cancel();
        self.host.enhancers.cancel();
        self.host.reversers.cancel();
        self.enhance_jobs.clear();
        self.enhance_preview = None;
        self.enhance_previewing = None;
        self.enhance_tried = None;
        self.reverse_jobs.clear();
        self.let_merge_go();
        self.cutout_jobs.clear();
        self.stabilize_jobs.clear();
        self.stabilize_retry.clear();
        self.failed_analyses.clear();
        self.cancel_voices();
        self.region_job = None;
        self.picking = None;
        self.autosave.stop();
        // The launch screen's card for this project is read again: the
        // edit just made may have moved its first frame and its length.
        // The old poster stays up until the new one replaces it.
        if let Some(session) = self.session.as_ref() {
            self.cards.remove(session.path());
        }
        if let Some(session) = self.session.as_ref() {
            self.host.open_projects.release(session.path());
        }
        self.session = None;
        self.refresh_document();
        // No question about this project's files stays up over the launch
        // screen, and none of its answers outlive it.
        self.relink = Default::default();
        // Whatever a worker still brings back for this project is dropped
        // at delivery; the sheets that were waiting on one stop waiting.
        crate::host::next_project_epoch();
        self.forget_art();
        self.art_failed.clear();
        self.art_stamp = None;
        self.window_failed.clear();
        self.captions.running = false;
        self.transcript.forget();
        self.captions.pace = Default::default();
        self.speech.running = false;
        self.speech.pace = Default::default();
        self.source = None;
        // A take running as the project closes without a save - Quit
        // without saving - stops, keeping its file for the next open to
        // put back; the next project's speakers are not left silent.
        self.voiceover = Default::default();
        self.host.playback.set_muted(false);
        self.echo = None;
        self.dirty = false;
        self.script = None;
        self.selection.clear();
        self.transition_selected = None;
        self.gesture = Gesture::None;
        self.handle(crate::panes::Msg::Monitor(
            crate::panes::monitor::MonitorMsg::Closed,
        ));
        self.host.monitor.clear();
        self.audition = None;
        self.revision += 1;
        self.flat = None;
        self.host
            .playback
            .set_clips(std::path::PathBuf::new(), Vec::new());
        self.on_start = true;
        self.recents = projects::recents(&self.host.dirs.config);
    }

    /// Posters, the running time and the size on disk, for the recents not
    /// yet looked at, read on a worker. A missing folder has none to give.
    pub(super) fn request_posters(&mut self) {
        let wanted: Vec<String> = self
            .recents
            .iter()
            .filter(|recent| recent.present)
            .map(|recent| recent.info.path.clone())
            .filter(|path| !self.cards.contains_key(path) && !self.posters_pending.contains(path))
            .collect();
        for path in wanted {
            self.posters_pending.insert(path.clone());
            spawn(
                move || {
                    let cached = media::poster_cache(&path);
                    // A project with no poster - nothing on it, or nothing
                    // but black - keeps the film mark; see `poster_frame`.
                    let made = media::poster_frame(&path).is_ok();
                    let facts = ProjectFacts {
                        seconds: media::timeline_seconds(&path),
                        bytes: media::folder_bytes(std::path::Path::new(&path)),
                    };
                    (path, made.then_some(cached), facts)
                },
                |studio, _, _, (path, cached, facts)| {
                    studio.posters_pending.remove(&path);
                    if let Some(poster) = cached.and_then(|cached| image_at(&cached)) {
                        studio.posters.insert(path.clone(), poster);
                    }
                    studio.cards.insert(path, facts);
                },
            );
        }
    }

    /// Routes one message to its pane and applies it. The pane is taken out
    /// of the studio for the duration, so its `update` can be handed the
    /// rest of the window without borrowing itself twice; a pane never
    /// reads its own slot on the studio.
    pub fn handle(&mut self, msg: crate::panes::Msg) {
        // The activity trail: what the person did, for the log. A burst
        // - a wheel's zooms - is one line and a count; see `Burst`.
        if let Some(activity) = crate::panes::activity(&msg) {
            self.note_activity(activity);
        }
        match msg {
            crate::panes::Msg::Export(msg) => {
                let mut pane = std::mem::take(&mut self.export);
                pane.update(msg, self);
                self.export = pane;
            }
            crate::panes::Msg::Settings(msg) => {
                let mut pane = std::mem::take(&mut self.settings);
                pane.update(msg, self);
                self.settings = pane;
                // What the Transcript page was waiting for may be here.
                if self.transcript.waits() {
                    self.follow_transcript();
                }
            }
            crate::panes::Msg::Captions(msg) => {
                let mut pane = std::mem::take(&mut self.captions);
                pane.update(msg, self);
                self.captions = pane;
            }
            crate::panes::Msg::Speech(msg) => {
                let mut pane = std::mem::take(&mut self.speech);
                pane.update(msg, self);
                self.speech = pane;
                self.speech_to_dock();
            }
            crate::panes::Msg::Voiceover(msg) => {
                let mut pane = std::mem::take(&mut self.voiceover);
                pane.update(msg, self);
                self.voiceover = pane;
            }
            crate::panes::Msg::Sounds(msg) => {
                let mut pane = std::mem::take(&mut self.sounds);
                pane.update(msg, self);
                self.sounds = pane;
            }
            crate::panes::Msg::Transcript(msg) => {
                let mut pane = std::mem::take(&mut self.transcript);
                pane.update(msg, self);
                self.transcript = pane;
            }
            crate::panes::Msg::Account(msg) => {
                let mut pane = std::mem::take(&mut self.account);
                pane.update(msg, self);
                self.account = pane;
            }
            crate::panes::Msg::Update(msg) => {
                let mut pane = std::mem::take(&mut self.update);
                pane.update(msg, self);
                self.update = pane;
            }
            crate::panes::Msg::Relink(msg) => {
                let mut pane = std::mem::take(&mut self.relink);
                pane.update(msg, self);
                self.relink = pane;
                // However the dialog closed - every file found, the last one
                // removed, dismissed - the notice it held back goes up now.
                if !self.relink.open
                    && let Some(notice) = self.unread_pending.take()
                {
                    self.warn(&notice);
                }
            }
            crate::panes::Msg::Project(msg) => {
                let mut pane = std::mem::take(&mut self.project_sheet);
                pane.update(msg, self);
                self.project_sheet = pane;
            }
            crate::panes::Msg::Start(msg) => {
                let mut pane = std::mem::take(&mut self.start);
                pane.update(msg, self);
                self.start = pane;
            }
            crate::panes::Msg::Media(msg) => {
                let mut pane = std::mem::take(&mut self.media);
                pane.update(msg, self);
                self.media = pane;
                // An edit the bin made gave its new files their rows on the
                // stand-in it left behind. Given again here, or a card just
                // imported is published without one, and the lanes refuse a
                // drag of it until something else publishes the bin.
                self.assign_media_rows();
            }
            crate::panes::Msg::Monitor(msg) => {
                let mut pane = std::mem::take(&mut self.monitor);
                pane.update(msg, self);
                self.monitor = pane;
            }
            crate::panes::Msg::Timeline(msg) => {
                let mut pane = std::mem::take(&mut self.lanes);
                pane.update(msg, self);
                self.lanes = pane;
            }
        }
    }
}

/// A look for lost media on its way: the project epoch it was made in,
/// and whether the window came back again while it ran, which asks for
/// one more look once it lands. See [`Studio::look_for_lost_media`].
pub(super) struct LostLook {
    epoch: u64,
    again: bool,
}

fn next_template_project_name(template_name: &str, location: &str) -> String {
    let mut suffix = 1u32;
    loop {
        let name = if suffix == 1 {
            template_name.to_owned()
        } else {
            format!("{template_name} {suffix}")
        };
        if !std::path::Path::new(location)
            .join(projects::folder_name(&name))
            .exists()
        {
            return name;
        }
        suffix += 1;
    }
}

fn choose_template_slots(
    info: concat_host::templates::TemplateInfo,
    location: String,
    name: String,
    index: usize,
    fills: Vec<concat_host::templates::SlotFill>,
) {
    let Some(slot) = info.slots.get(index).cloned() else {
        let template_path = info.path;
        let saved_location = location.clone();
        spawn_long(
            move || templates::instantiate(&template_path, &location, &name, fills),
            move |studio, _, _, result| match result {
                Ok(project) => {
                    let made = std::path::PathBuf::from(&project.path);
                    match studio.open_project(project) {
                        Ok(()) => {
                            studio.start.location = saved_location;
                            // Remembered as the sheet's Create remembers:
                            // the absolute folder the project went in.
                            if studio.prefs.remember_project_folder(&made) {
                                studio.prefs.save(&studio.host.dirs);
                            }
                        }
                        Err(error) => studio.notify(&error, true),
                    }
                }
                Err(error) => studio.notify(&error, true),
            },
        );
        return;
    };

    let title = tf("studio.chooseTemplateSlot", &[&slot.name]);
    crate::host::pick_files_then(title, None, move |studio, _, _, paths| {
        // A dialog closed without a file ends the new project quietly.
        if paths.is_empty() {
            return;
        }
        if paths.len() > 1 {
            studio.notify(&t("studio.chooseOneTemplateFile"), true);
            return;
        }
        let file = paths[0].to_string_lossy().into_owned();
        spawn(
            move || {
                let summary = media::probe(&file)?;
                if summary.kind != slot.kind {
                    return Err(tf("studio.templateSlotWrongKind", &[&slot.name]));
                }
                let media_id = slot
                    .media_id
                    .parse::<MediaId>()
                    .map_err(|error| format!("invalid template slot id: {error}"))?;
                Ok(concat_host::templates::SlotFill {
                    media_id,
                    item: summary.to_new_media(),
                })
            },
            move |studio, _, _, result| match result {
                Ok(fill) => {
                    let mut fills = fills;
                    fills.push(fill);
                    choose_template_slots(info, location, name, index + 1, fills);
                }
                Err(error) => studio.notify(&error, true),
            },
        );
    });
}

/// What the person is told when part of the project opened cannot be shown,
/// or None when all of it can.
/// The open's notes are the document's own words - what it set aside or
/// put right, and where - said in full in the notice, each once.
pub(super) fn unread_notice(notes: &[concat_doc::file::Note]) -> Option<String> {
    let mut said: Vec<String> = Vec::new();
    for note in notes {
        let line = note.to_string();
        if !said.contains(&line) {
            said.push(line);
        }
    }
    (!said.is_empty()).then(|| tf("studio.unreadKept", &[&said.join("; ")]))
}

/// What the person is told when the project opened was made with an
/// earlier Concat: that it is one of this Concat's now, that its original
/// file is kept in the project folder, and how many parts came over only
/// approximately. The log lists each of those.
pub(super) fn earlier_notice(notes: &[concat_doc::file::Note]) -> String {
    match notes.len() {
        0 => t("studio.earlierProject"),
        1 => t("studio.earlierProjectOne"),
        n => tf("studio.earlierProjectMany", &[&n.to_string()]),
    }
}

/// The Details panel's short count of what the project holds and cannot
/// show, or empty when it shows everything.
pub(super) fn unread_count(notes: &[concat_doc::file::Note]) -> String {
    match notes.len() {
        0 => String::new(),
        1 => t("configPane.notShownPartOne"),
        n => tf("configPane.notShownPartsMany", &[&n.to_string()]),
    }
}

#[cfg(test)]
mod tests {
    use super::{earlier_notice, unread_count, unread_notice};
    use concat_doc::file::Note;

    #[test]
    fn a_project_of_an_earlier_concat_says_how_many_parts_came_over_approximately() {
        let note = Note {
            place: "clip \"a.mov\"".to_owned(),
            what: "its speed curve is approximated".to_owned(),
        };
        let none = earlier_notice(&[]);
        let one = earlier_notice(std::slice::from_ref(&note));
        let three = earlier_notice(&[note.clone(), note.clone(), note]);
        assert!(!none.is_empty());
        assert!(none != one && one != three);
        assert!(three.contains('3'), "{three}");
    }

    #[test]
    fn a_project_that_opened_whole_says_nothing() {
        assert_eq!(unread_notice(&[]), None);
        assert_eq!(unread_count(&[]), "");
    }

    #[test]
    fn each_note_is_said_once() {
        let note = Note {
            place: "item c12".to_owned(),
            what: "an effect this build cannot read is kept".to_owned(),
        };
        let notice = unread_notice(&[note.clone(), note.clone()]).expect("a notice");
        assert_eq!(notice.matches("item c12").count(), 1);
        assert!(!unread_count(&[note]).is_empty());
    }
}
