// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah
//! Speech: voices and the lines read in them.

use super::text_shelf::Fetch;
use super::*;

impl Studio {
    // ── speech ──

    /// Where the effect cards are kept: drawn once, read on every launch.
    pub fn cards_dir(dirs: &concat_host::dirs::AppDirs) -> std::path::PathBuf {
        dirs.data.join("cards")
    }

    /// Plans every picture package's card against the catalogue as it
    /// stands, sweeps away the cards no package draws any more, and draws
    /// the missing ones on a thread of their own, on a compositor sharing
    /// the monitor's device - or, while a round is drawing already, asks
    /// for another when it ends.
    fn plan_cards(&mut self) {
        let dir = Self::cards_dir(&self.host.dirs);
        let cards = concat_host::cards::cards(Catalogue::builtin(), &dir);
        concat_host::cards::prune(&dir, &cards);
        self.card_paths = cards
            .iter()
            .map(|card| (card.id.clone(), card.path.clone()))
            .collect();
        let missing: Vec<concat_host::cards::Card> =
            cards.into_iter().filter(|card| !card.is_drawn()).collect();
        if missing.is_empty() {
            return;
        }
        if self.cards_busy {
            self.cards_again = true;
            return;
        }
        self.cards_busy = true;
        // On a thread of its own, so not on the window's device on Vulkan
        // (#324).
        let compositor = self.host.monitor.off_thread();
        let spawned = std::thread::Builder::new()
            .name("concat cards".to_owned())
            .spawn(move || {
                concat_host::cards::draw_all(&dir, &missing, compositor, |ids, done| {
                    crate::host::on_ui(move |studio, _, _| studio.cards_arrived(ids, done));
                });
            });
        if let Err(error) = spawned {
            log::warn!(
                "effects: wanted a thread to draw the effect cards and got none: {error}; the cards stay undrawn"
            );
            self.cards_busy = false;
        }
    }

    /// Cards have landed: `ids` are read again the next time the shelves
    /// are built. With `done` the round is over, and another is planned
    /// when the catalogue changed while it drew.
    fn cards_arrived(&mut self, ids: Vec<String>, done: bool) {
        {
            let mut art = self.look_art.borrow_mut();
            for id in &ids {
                art.remove(id);
            }
        }
        self.cards_drawn += ids.len() as u64;
        if done {
            self.cards_busy = false;
            if std::mem::take(&mut self.cards_again) {
                self.plan_cards();
            }
        }
    }

    /// Reads the effects from `carried`, a project's copies, in place of
    /// the ones read before: the catalogue is read again when either has
    /// any. A project with none, after one with none, costs nothing.
    pub fn carry_from(&mut self, carried: Option<std::path::PathBuf>) {
        let holds = |folder: &Option<std::path::PathBuf>| {
            folder.as_deref().is_some_and(|folder| {
                concat_effects::package_folders(folder).is_ok_and(|found| !found.is_empty())
            })
        };
        let reread = holds(&self.carried) || holds(&carried);
        self.carried = carried;
        if reread {
            self.reload_packages(false);
        }
    }

    /// Rebuilds the catalogue from the built-ins and the packages in
    /// `AppDirs::effects`, and says in the window what would not load: the first
    /// reason and how many more, with every reason in the log, so an
    /// author sees a manifest or shader fault where they are looking
    /// rather than in a file they may not know exists. Returns how many
    /// failed. With `announce`, a clean reload is reported too, with the
    /// folder, which is how a newcomer learns where packages go.
    pub fn reload_packages(&mut self, announce: bool) -> usize {
        /// A custom package's shader runs once over a picture this many
        /// pixels a side before the package is offered: enough that a loop
        /// bounded in the thousands per pixel shows, and a real frame's
        /// worth of work does not.
        const TRIAL_SIDE: u32 = 512;
        /// How long that trial may take before the package is refused.
        const TRIAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
        let dir = self.host.dirs.effects();
        // Looks an earlier build imported, onto the format 2 look first.
        for id in concat_effects::looks::upgrade(&dir) {
            log::info!("effects: the imported look {id} now reads its table in light");
        }
        // The trials run on a compositor of their own on the window's
        // device, never the monitor's: one that times out is dead from
        // then on, and a refused package must not take the preview with
        // it (audit 2026-10-04, #6). They run on the window's thread, so
        // one that times out is the last of this round: a device that
        // ran a trial past its time is not one to wait on again, and a
        // round of them on a device that has stopped held the window for
        // the whole round, a trial's time each. The rest are offered
        // untried, as with no device, and tried at the next start.
        let monitor = &self.host.monitor;
        let mut trialist = None;
        let mut gave_up = false;
        // The library's packages are tried once each, not at every start:
        // there may be hundreds, and a trial is a pipeline built and run.
        let mut trials = concat_host::packs::Trials::open(&self.host.dirs);
        let library = concat_host::packs::effects(&self.host.dirs);
        let recalled = concat_host::packs::recalled(&self.host.dirs);
        // The copies the project open keeps of the effects it uses: the
        // folder of the project open, or of the one about to open.
        let carried = self.carried.clone();
        let sources = concat_effects::Sources {
            own: &dir,
            library: &library,
            carried: carried.as_deref(),
            recalled: &recalled,
        };
        let refused = Catalogue::install_with(&sources, &mut |package| {
            let kept = package.folder.as_deref().filter(|_| package.library);
            if kept.is_some_and(|folder| trials.passed(folder)) {
                return Ok(());
            }
            for pass in package.trial_passes() {
                if trialist.is_none() && !gave_up {
                    trialist = monitor.sibling();
                }
                let Some(gpu) = trialist.as_mut() else {
                    return Ok(());
                };
                let tried = gpu.trial_at(&pass, TRIAL_SIDE, TRIAL_TIMEOUT);
                if gpu.is_dead() {
                    trialist = None;
                    gave_up = true;
                }
                if let Err(why) = tried {
                    return Err(format!("its shader failed its trial: {why}"));
                }
            }
            // Only with a device to try it on: a pass given for want of
            // one is not a trial passed.
            if let (Some(folder), true) = (kept, trialist.is_some()) {
                trials.pass(folder);
            }
            Ok(())
        });
        trials.save();
        if !refused.recalled.is_empty() {
            log::info!(
                "effects: the library has taken back {}; they are not offered",
                refused.recalled.join(", ")
            );
        }
        for error in &refused.library {
            log::warn!("effects: a package of the library was refused: {error}; it is not offered");
        }
        let errors = refused.imported;
        for error in &errors {
            log::warn!("effects: an imported package was refused: {error}; it is not offered");
        }
        // Every picture package's card: those drawn before are read as the
        // shelves need them, the rest drawn on a thread of their own.
        self.plan_cards();
        // A changed shader means a changed card: the stills are read again.
        self.look_art.borrow_mut().clear();
        // The folder as the watch will next see it, cards included, so a
        // reload does not read as a change and set off another.
        self.packages_seen = concat_effects::package_stamp(&dir);
        self.packages_pending = None;
        if let Some(first) = errors.first() {
            let message = if errors.len() == 1 {
                tf("studio.customPackageDidNot", &[first])
            } else {
                tf("studio.customPackagesDidNot", &[&errors.len(), first])
            };
            self.notify(&message, true);
        } else if announce {
            let count = Catalogue::builtin()
                .packages()
                .filter(|package| package.folder.is_some() && !package.library)
                .count();
            self.notify(
                &tf("studio.loadedCustomPackagesFrom", &[&count, &dir.display()]),
                false,
            );
        }
        errors.len()
    }

    /// Brings the library's packs level with what the Hub lists, on the
    /// long lane: when a pack arrived or changed, the catalogue and the
    /// text presets are read again, so its effects and looks are on the
    /// shelves beside the built-ins. Then the fonts the looks are set in,
    /// each look showing once its own is here. Once a launch, when the
    /// switch in Settings is turned on, and when the Text page asks for
    /// looks that did not come; nothing is asked while the switch is off
    /// (`Preferences::library_sync`). What is here is never asked for
    /// again, so a Hub that does not answer costs only what is new, and is
    /// said on the Text page alone, while looks are missing there.
    pub fn sync_library(&mut self) {
        /// How many fonts come between one reading of the presets and the
        /// next: a few times over a whole library, not for every file.
        const FONTS_A_READING: usize = 24;
        self.count_styles();
        if !self.prefs.syncs_library() || matches!(self.text_shelf.fetch, Fetch::Under(_)) {
            return;
        }
        self.text_shelf.fetch = Fetch::Under(0.0);
        let dirs = self.host.dirs.clone();
        crate::host::spawn_long(
            move || {
                let hub = concat_host::account::Hub::new();
                match concat_host::packs::sync(&hub, &dirs) {
                    Ok(synced) => {
                        log::info!(
                            "library: {} packs listed, {} taken{}",
                            synced.listed,
                            synced.taken,
                            if synced.changed {
                                "; the shelves are read again"
                            } else {
                                ""
                            }
                        );
                        if synced.changed {
                            crate::host::on_ui(|studio, _, _| {
                                studio.reload_packages(false);
                                studio.refresh_art();
                            });
                            Self::reread_text_presets(&dirs);
                        }
                    }
                    Err(why) => {
                        log::info!("library: not brought level this launch: {why}");
                        return Fetch::Failed;
                    }
                }
                let mut read = 0;
                let fetched = concat_host::packs::sync_fonts(&hub, &dirs, &mut |far| {
                    if far.came >= read + FONTS_A_READING {
                        read = far.came;
                        Self::reread_text_presets(&dirs);
                    }
                    let done = far.came as f32 / far.wanted.max(1) as f32;
                    crate::host::on_ui(move |studio, _, _| {
                        studio.text_shelf.fetch = Fetch::Under(done);
                    });
                });
                if fetched.came > 0 {
                    log::info!("library: {} fonts taken", fetched.came);
                    if fetched.came > read {
                        Self::reread_text_presets(&dirs);
                    }
                }
                if fetched.came < fetched.wanted {
                    Fetch::Failed
                } else {
                    Fetch::Done
                }
            },
            |studio, _, _, fetch| {
                studio.count_styles();
                studio.text_shelf.fetch = fetch;
            },
        );
    }

    /// Reads the text presets and the fonts again where it is called, and
    /// hands them to the window.
    pub(super) fn reread_text_presets(dirs: &concat_host::dirs::AppDirs) {
        let found = presets::all(dirs);
        let fonts = presets::installed_fonts(dirs);
        crate::host::on_ui(move |studio, _, _| {
            studio.text_presets = found;
            studio.installed_fonts = fonts;
            studio.paint_text_cards();
        });
    }

    /// Starts the watch on the effects folder: a poll every two seconds,
    /// and a reload once two polls in a row see the same changed folder.
    /// A package written or dropped in while the app runs then shows up on
    /// its own, and one that will not load says why, without a restart or
    /// the button.
    pub fn watch_packages(&mut self) {
        self.packages_watch.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_secs(2),
            || {
                crate::host::Shell::with(|shell, app| {
                    let changed = shell.studio.borrow_mut().poll_packages();
                    if changed {
                        shell.studio.borrow_mut().refresh_art();
                        shell.studio.borrow().publish(&app, &shell.models);
                    }
                });
            },
        );
    }

    /// One tick of the watch: whether the catalogue was rebuilt.
    fn poll_packages(&mut self) -> bool {
        let now = concat_effects::package_stamp(&self.host.dirs.effects());
        if now == self.packages_seen {
            self.packages_pending = None;
            return false;
        }
        if self.packages_pending != Some(now) {
            // Seen once; a copy may still be in progress. Next tick decides.
            self.packages_pending = Some(now);
            return false;
        }
        self.reload_packages(true);
        true
    }

    /// Asks for `.cube` files to import as looks. The dialog is asked with
    /// the studio unborrowed - on a phone it is the system's picker, which
    /// answers later - and the files come back to [`import_luts`]; see
    /// `host::pick_files_then`.
    ///
    /// [`import_luts`]: Studio::import_luts
    pub fn import_lut() {
        crate::host::pick_files_then(
            t("studio.importLut"),
            Some((t("studio.lut"), &["cube"])),
            |studio, _, _, paths| studio.import_luts(paths),
        );
    }

    /// Imports one or more `.cube` tables as looks: each becomes a package
    /// folder under `AppDirs::effects` - a manifest that names the table, a shader
    /// that reads it, the table (see `concat_effects::looks`) - and the
    /// catalogue is rebuilt so the Adjustments page's LUTs shelf shows
    /// them, their cards drawn by their own shaders. Says how many arrived.
    pub fn import_luts(&mut self, paths: Vec<std::path::PathBuf>) {
        let dir = self.host.dirs.effects();
        let mut imported = 0;
        for path in paths {
            match concat_effects::looks::import(&dir, &path) {
                Ok(id) => {
                    self.look_art.borrow_mut().remove(&id);
                    imported += 1;
                }
                Err(error) => {
                    self.notify(
                        &tf("studio.couldNotImport", &[&path.display(), &error]),
                        true,
                    );
                }
            }
        }
        if imported == 0 {
            return;
        }
        // A look that will not load has its reason on screen; the count of
        // the rest would only cover it.
        if self.reload_packages(false) > 0 {
            return;
        }
        self.notify(&tf("studio.importedLutsFindThem", &[&imported]), false);
    }

    pub fn save_template(&mut self) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let document = session.document();
        let settings = session.frame();
        let path = session.path().to_owned();
        let name = format!("{} template", self.project_name);
        let config = self.host.dirs.config.clone();
        spawn_long(
            move || templates::save(&config, &document, &settings, &path, &name),
            |studio, _, _, result| match result {
                Ok(info) => {
                    studio.notify(&tf("studio.savedTemplate", &[&info.name]), false);
                    studio.saved_templates = templates::list(&studio.host.dirs.config);
                }
                Err(error) => studio.notify(&error, true),
            },
        );
    }

    /// Whether a sheet covers the editor - Export, Settings, the project
    /// sheet, a relink, a question or the Voices shelf's New voice - so
    /// the editor's keys are not its own. The tool cards are not sheets:
    /// the timeline is worked beside them.
    pub fn sheet_open(&self) -> bool {
        self.export.open
            || self.settings.open
            || self.project_sheet.open
            || self.relink.open
            || self.confirm.is_some()
            || self.speech.new_voice.open
    }
}
