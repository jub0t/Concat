// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The settings sheet: the preferences, the two model lists, and the API
//! server's switch.
//!
//! Everything on the sheet is a preference or follows from one, so most
//! messages do three things: change the pane, write the preference, and
//! apply it - to the downloaders, to the server, to the words on screen.
//! The server's address and token are the exception: what is typed there
//! is a draft, checked as it is typed and applied only on Apply, because
//! applying can stop what callers are running (see [`super::server_edit`]).
//! The model lists are the one part with a worker behind them: a download
//! reports as [`SettingsMsg::ModelProgress`] and ends as
//! [`SettingsMsg::ModelFinished`], and the lists are rebuilt from what is
//! on disk after anything that could have changed it.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use concat_core::Halt;
use concat_host::models::SourcePreference;
use concat_host::updates::{self, Fixed, Installed, Release, Standing, Version};
use slint::{ModelRc, SharedString, VecModel};

use crate::close_window;
use crate::host::{on_ui, spawn_long};
use crate::i18n::{self, t, tf};
use crate::keymap;
use crate::panes::{Msg, server_edit};
use crate::platform;
use crate::prefs;
use crate::studio::Studio;
use crate::ui::{AddonData, ModelData, SettingsData, ShortcutData};

/// Everything that can happen to the settings sheet.
#[derive(Clone, Debug)]
pub enum SettingsMsg {
    /// The preferences read back on launch, and applied.
    Restore,
    /// The sheet is asked for: the menu, the tray or the shortcut.
    Open,
    Close,
    PageChanged(i32),
    /// The Shortcuts page: a row asked to hold the next key it should
    /// be bound to. The sheet closing puts the listening down too — see
    /// `Close` — so no key anywhere binds something the page stopped
    /// caring about.
    ShortcutCapture(String),
    /// One row put back as it ships, taking its chord off whoever holds
    /// it now, and every row put back at once.
    ShortcutReset(String),
    ShortcutResetAll,
    /// Show this run's log in the file manager.
    ShowLog,
    LanguageChanged(i32),
    /// The log level's row: an index into [`LOG_LEVELS`].
    LogLevelChanged(i32),
    PlayheadStopsChanged(bool),
    /// The switch over whether a click in the lanes moves the playhead; see
    /// `Preferences::click_moves_playhead`.
    ClickMovesPlayheadChanged(bool),
    /// The playhead steps' row: an index into `PlayheadStep::ALL`; see
    /// `Preferences::playhead_step`.
    PlayheadStepChanged(i32),
    /// The scrub copies switch: whether every video gets a small copy that
    /// a scrub reads; see `Preferences::scrub_copies`.
    ProxiesChanged(bool),
    /// The library switch: whether new effects, filters and transitions
    /// are fetched at start; see `Preferences::library_sync`.
    LibraryChanged(bool),
    /// The remember-layout switch: whether a launch opens on the last
    /// session's panels and window size.
    RememberLayoutChanged(bool),
    /// The GPU switch: on, the window and the compositor draw on the GPU;
    /// off, in software. Read at the next launch.
    GpuChanged(bool),
    /// The magnetic timeline switch; the tray's button is the same fact.
    MagneticChanged(bool),
    DownloadSourceChanged(i32),
    DownloadBaseEdited(String),
    ServerEnabledChanged(bool),
    /// The address half of where the server listens; the port is its own
    /// field, so a person types "127.0.0.1" and "7420" and never a colon.
    /// These four change the page's draft and nothing else.
    ServerHostEdited(String),
    ServerPortEdited(i32),
    ServerTokenEdited(String),
    ServerTokenGenerated,
    /// The draft put into effect. `stop_jobs` is the person's answer to
    /// being told that a restart stops the jobs callers are running:
    /// without it, a restart with jobs running asks first.
    ServerApply {
        stop_jobs: bool,
    },
    /// The draft dropped: the fields show what is in effect again.
    ServerRevert,
    /// Make this the model the engine uses.
    ModelActivated(String),
    ModelDownload(String),
    ModelCancel(String),
    ModelRemove(String),
    /// A failed download's way round: open the model's first source in
    /// the browser, which the network may let through where it did not
    /// let Concat ...
    ModelOpenLink(String),
    /// ... and install the file that browser saved, once it is picked.
    ModelChooseFile(String),
    ModelChosen {
        id: String,
        path: std::path::PathBuf,
    },
    /// A download's worker reporting where it is.
    ModelProgress {
        id: String,
        /// Megabytes so far.
        fetched: f32,
        /// Megabytes in all, when the server said.
        total: Option<f32>,
        unpacking: bool,
    },
    /// A download's worker is done: the model on disk, or why not.
    ModelFinished {
        id: String,
        result: Result<(), Halt>,
    },
    /// The Version page asks GitHub for the releases.
    CheckUpdates,
    /// The releases, newest first, or why they could not be had.
    UpdatesFetched(Result<Vec<Release>, String>),
    /// A release picked from the Version page's list.
    VersionChosen(i32),
    /// Put the picked release in this one's place.
    InstallVersion,
    InstallCancel,
    /// The switch's worker reporting its download, in megabytes.
    InstallProgress {
        fetched: f32,
        total: f32,
    },
    /// The switch's worker is done: what it did, or why not.
    InstallFinished {
        version: Version,
        result: Result<Installed, Halt>,
    },
    /// The Add-ons page: look for new packs now. The answer comes back as
    /// [`SettingsMsg::AddonsSynced`].
    AddonsRefresh,
    AddonsSynced(Result<concat_host::packs::Synced, String>),
    /// A pack document picked by hand, and the worker taking it in.
    AddonImport,
    AddonChosen(std::path::PathBuf),
    AddonInstalled(Result<(String, usize), String>),
    /// A pack's removal was asked for. The sheet that asks is the
    /// confirmation one, so the press comes back as the message below.
    AddonRemove(String),
    AddonRemoveConfirmed(String),
    /// Opens the folder the packs are kept in.
    AddonsFolder,
    /// Opens the guide that says how a pack is made: the PDF the window
    /// carries, written out and handed to this platform's viewer.
    AddonsDocs,
}

/// The Version page's index in the column of pages.
const VERSION_PAGE: i32 = 6;
/// The Scripts and apps page's index: leaving it drops what was typed
/// there and not applied.
const SERVER_PAGE: i32 = 4;
/// The Shortcuts page's index, which the launch screen's Keyboard
/// shortcuts card opens the sheet on.
pub const SHORTCUTS_PAGE: i32 = 7;

/// One downloadable model, as the settings sheet shows it.
#[derive(Clone, Debug)]
pub struct ModelState {
    pub id: String,
    pub name: String,
    pub note: String,
    pub megabytes: f32,
    pub accuracy: i32,
    pub installed: bool,
    pub active: bool,
    /// Megabytes fetched so far while a download runs.
    pub fetched: Option<f32>,
    pub unpacking: bool,
    /// Why the last download failed, when it failed for a reason the row
    /// can say and offer a way round.
    pub failure: Option<concat_host::models::Failure>,
}

impl ModelState {
    /// The model as one row of the sheet's list.
    fn row(&self) -> ModelData {
        let total = self.megabytes;
        let fetched = self.fetched.unwrap_or(0.0);
        ModelData {
            id: self.id.as_str().into(),
            name: self.name.as_str().into(),
            note: self.note.as_str().into(),
            size: format!("{total:.0} MB").into(),
            accuracy: self.accuracy,
            installed: self.installed,
            active: self.active && self.installed,
            downloading: self.fetched.is_some(),
            progress: if total > 0.0 {
                (fetched / total).min(1.0)
            } else {
                0.0
            },
            transferred: if self.unpacking {
                t("settings.unpacking").into()
            } else {
                tf(
                    "settings.mbOfMb",
                    &[&format!("{fetched:.0}"), &format!("{total:.0}")],
                )
                .into()
            },
            eta: SharedString::new(),
            problem: self
                .failure
                .as_ref()
                .map(failure_line)
                .unwrap_or_default()
                .into(),
            manual: self.failure.is_some() && model_sources(&self.id).is_some(),
        }
    }
}

/// What model `id` is called as a file and where it is downloaded from,
/// whichever list it is on; `None` for one that cannot be installed from
/// a single file.
fn model_sources(id: &str) -> Option<(String, Vec<String>)> {
    concat_speech::Transcriber::model_sources(id)
        .or_else(|| concat_speech::Speech::model_sources(id))
}

/// A failed download, as the row under the model says it.
fn failure_line(failure: &concat_host::models::Failure) -> String {
    use concat_host::models::Failure;
    use concat_host::net::Cause;

    match failure {
        Failure::NotTheFile => t("settings.notTheModelFile"),
        Failure::Unreachable { cause, proxy } => match cause {
            Cause::Blocked => t("settings.downloadBlocked"),
            Cause::Offline => t("settings.downloadOffline"),
            Cause::Dns => t("settings.downloadDns"),
            Cause::Proxy => tf(
                "settings.downloadProxy",
                &[&proxy.as_deref().unwrap_or_default()],
            ),
            Cause::Certificate => t("settings.downloadCertificate"),
            Cause::Reset => t("settings.downloadReset"),
            Cause::Refused | Cause::Timeout => t("settings.downloadNoAnswer"),
            Cause::Status(code) => tf("settings.downloadStatus", &[code]),
            Cause::Other => t("settings.downloadFailed"),
        },
    }
}

/// A field's note on the Scripts and apps page, as the page says it
/// beside the field; empty for none.
fn note_line(note: Option<server_edit::Note>) -> String {
    match note {
        None => String::new(),
        Some(server_edit::Note::NotAnAddress) => t("settings.addressNote"),
        Some(server_edit::Note::NotAPort) => t("settings.portNote"),
        Some(server_edit::Note::WeakToken) => {
            tf("settings.tokenNote", &[&concat_server::MIN_TOKEN_CHARS])
        }
    }
}

/// An interface size as the Scale row names it: System for none, and a
/// percent written the way the interface's language writes one ("150 %",
/// "%150"). The row's choices are these over [`prefs::UI_SCALES`], so the
/// list in Rust is the only one.
pub fn scale_label(percent: Option<u32>) -> String {
    match percent {
        None => t("settings.scaleSystem"),
        Some(percent) => tf("settings.scalePercent", &[&percent]),
    }
}

/// The models of a kind that are on disk, in the settings' order: the
/// rows of a sheet's model list.
pub fn installed(models: &[ModelState]) -> Vec<&ModelState> {
    models.iter().filter(|model| model.installed).collect()
}

/// The settings sheet's state.
#[derive(Default)]
pub struct SettingsPane {
    pub open: bool,
    pub tab: i32,
    /// The Shortcuts page's row listening for its next key: the action
    /// that key will bind to. None when none is — and when the sheet
    /// closes under a listening row, so a key pressed in the editor
    /// afterwards dispatches rather than binding.
    pub capturing: Option<String>,
    pub language: usize,
    /// The switch that keeps the playhead inside the content.
    pub playhead_stops: bool,
    /// Index into `SourcePreference::ALL`: where model downloads look first.
    pub download_source: usize,
    /// The base URL of a custom download source.
    pub download_base: String,
    /// Why the server is not running when the switch is on: the bind that
    /// failed. Empty while it runs, or is off.
    pub server_error: String,
    /// The Scripts and apps page's address, port and token as typed and
    /// not yet applied.
    server_draft: server_edit::Draft,
    /// Why the last Apply did not take: the new address could not be
    /// listened on. The draft stays, and so does what was in effect.
    server_apply_error: String,
    /// The transcriber models, installed or not.
    pub transcribers: Vec<ModelState>,
    /// The voice models, installed or not.
    pub voices: Vec<ModelState>,
    /// The Version page's list: the stable releases from 0.2.5 on, newest
    /// first, once GitHub has been asked.
    pub releases: Vec<Release>,
    /// Which of `releases` the page's dropdown shows.
    pub version_choice: usize,
    /// What the Version page says under the version: looking, up to date,
    /// a newer release, or why it could not look.
    pub update_status: String,
    /// GitHub has been asked and has not answered yet.
    pub checking: bool,
    /// GitHub has answered this run: the page asks once when it is opened,
    /// and again only when the button is pressed.
    checked: bool,
    /// A switch in flight: megabytes fetched, and megabytes in all once
    /// the server has said.
    install: Option<(f32, f32)>,
    /// The running switch's stop flag.
    install_cancel: Arc<AtomicBool>,
    /// The packs kept on this computer, as the Add-ons page lists them.
    pub addons: Vec<concat_host::packs::Installed>,
    /// A check for new packs is running.
    addons_checking: bool,
    /// What the last check, import or removal said: done, or why not.
    addons_note: String,
}

impl SettingsPane {
    /// Applies one message. The studio is the rest of the window; while
    /// this runs the studio's copy of the pane is a blank it must not read.
    pub fn update(&mut self, msg: SettingsMsg, studio: &mut Studio) {
        match msg {
            SettingsMsg::Restore => {
                self.language = studio
                    .languages
                    .iter()
                    .position(|language| {
                        Some(language.code.as_str()) == studio.prefs.locale.as_deref()
                    })
                    .unwrap_or(0);
                self.playhead_stops = studio.prefs.playhead_stops_at_end;
                // Not a choice: the app decodes on whatever hardware the
                // platform has, and a file the hardware will not take opens
                // in software (concat_media::hardware). Linux has no default
                // device, so there this is software as before.
                concat_media::set_hardware_decode(true);
                self.download_source = Self::download_source(studio).0;
                self.download_base = studio.prefs.download_base.clone().unwrap_or_default();
                Self::apply_download_source(studio);
                self.apply_server(studio);
                self.refresh(studio);
            }
            SettingsMsg::Open => {
                self.drop_server_draft();
                self.refresh(studio);
                self.open = true;
            }
            SettingsMsg::Close => {
                // A row left listening when the sheet goes would take
                // the next key anywhere in the window; it is put down
                // with the sheet.
                self.capturing = None;
                self.open = false;
                self.drop_server_draft();
            }
            SettingsMsg::PageChanged(index) => {
                // What was typed on the server's page and not applied goes
                // with the page: an edit that waited out of sight would be
                // applied, later, by someone who forgot it was there.
                if index != SERVER_PAGE {
                    self.drop_server_draft();
                }
                self.tab = index;
                // The Version page looks for the releases the first time it
                // is opened in a run, so it has something to say and to list
                // without a press; the button looks again.
                if index == VERSION_PAGE && !self.checked {
                    self.check_updates();
                }
            }
            SettingsMsg::ShortcutCapture(id) => self.capturing = Some(id),
            SettingsMsg::ShortcutReset(id) => {
                log::info!("settings: Shortcuts {id} reset");
                self.capturing = None;
                let lost = keymap::reset(&mut studio.prefs, &id);
                studio.prefs.save(&studio.host.dirs);
                // The shipped chord came back off whoever was holding
                // it, and that row now has no key until it is reset.
                if let Some(lost) = lost {
                    studio.notify(&tf("shortcuts.unboundNow", &[&keymap::name(lost)]), false);
                }
            }
            SettingsMsg::ShortcutResetAll => {
                log::info!("settings: Shortcuts all reset");
                self.capturing = None;
                keymap::reset_all(&mut studio.prefs);
                studio.prefs.save(&studio.host.dirs);
            }
            SettingsMsg::ShowLog => {
                // The file this run is writing, when there is one, so the
                // manager opens with it selected; the folder when there is
                // not, which is still where the previous runs are.
                let target = concat_host::logs::current()
                    .map(std::path::Path::to_path_buf)
                    .unwrap_or_else(|| concat_host::logs::folder(&studio.host.dirs));
                if let Err(error) = platform::reveal(&target.to_string_lossy()) {
                    studio.notify(&i18n::tf("settings.couldNotShowLog", &[&error]), true);
                }
            }
            SettingsMsg::LanguageChanged(index) => {
                let index = index.max(0) as usize;
                if let Some(language) = studio.languages.get(index).cloned() {
                    log::info!("settings: Language {}", language.code);
                    self.language = index;
                    studio.prefs.locale = Some(language.code.clone());
                    // The words change on the publish that follows: Rust's
                    // on their way through `t`, the tree's through
                    // `I18n.lang`.
                    i18n::select(&language.code, &studio.host.dirs);
                }
                studio.prefs.save(&studio.host.dirs);
            }
            SettingsMsg::LogLevelChanged(index) => {
                let Some(level) = LOG_LEVELS.get(index.max(0) as usize) else {
                    return;
                };
                log::info!(
                    "settings: Log level {}",
                    LOG_LEVEL_NAMES[index.max(0) as usize]
                );
                studio.prefs.log_level = Some(concat_host::logs::level_name(*level).to_owned());
                studio.prefs.save(&studio.host.dirs);
                // Applied now, whatever the environment said: a person at
                // the sheet is asking for this run too.
                concat_host::logs::set_level(*level);
            }
            SettingsMsg::PlayheadStopsChanged(on) => {
                log::info!("settings: Playhead stops at the end {}", on_off(on));
                self.playhead_stops = on;
                studio.prefs.playhead_stops_at_end = on;
                studio.prefs.save(&studio.host.dirs);
                // A playhead already out past the end comes back in when
                // the switch goes on; seek does the clamp.
                let at = studio.playhead;
                studio.seek(at);
            }
            SettingsMsg::ClickMovesPlayheadChanged(on) => {
                log::info!("settings: Click moves the playhead {}", on_off(on));
                studio.prefs.click_moves_playhead = Some(on);
                studio.prefs.save(&studio.host.dirs);
            }
            SettingsMsg::PlayheadStepChanged(index) => {
                let Some(step) = usize::try_from(index)
                    .ok()
                    .and_then(crate::prefs::PlayheadStep::at)
                else {
                    return;
                };
                log::info!("settings: Playhead steps {step:?}");
                studio.prefs.playhead_step = Some(step);
                studio.prefs.save(&studio.host.dirs);
            }
            SettingsMsg::ProxiesChanged(on) => {
                log::info!("settings: Scrub copies {}", on_off(on));
                studio.prefs.scrub_copies = Some(on);
                studio.prefs.save(&studio.host.dirs);
                // On, the media already in the project gets its scrub copies
                // straight away (refresh_art's stamp holds the switch);
                // off, playback reads the files from the next frame.
            }
            SettingsMsg::LibraryChanged(on) => {
                log::info!("settings: New effects from the library {}", on_off(on));
                studio.prefs.library_sync = Some(on);
                studio.prefs.save(&studio.host.dirs);
                // On, what the library holds now arrives without a restart.
                studio.sync_library();
            }
            SettingsMsg::RememberLayoutChanged(on) => {
                log::info!("settings: Remember layout {}", on_off(on));
                studio.prefs.remember_layout = Some(on);
                // Off forgets what was kept, so turning it on again starts
                // from the arrangement on screen then, not a stale one.
                if on {
                    studio.prefs.save(&studio.host.dirs);
                    studio.remember_layout_soon();
                } else {
                    studio.prefs.layout = None;
                    studio.prefs.save(&studio.host.dirs);
                }
            }
            SettingsMsg::GpuChanged(on) => {
                log::info!(
                    "settings: Draw on the GPU {} · from the next start",
                    on_off(on)
                );
                studio.prefs.software_gpu = !on;
                studio.prefs.software_after_crash = None;
                // On again is the person's own go at the card that hung.
                if on && let Some(card) = studio.prefs.gpu_hung.take() {
                    log::info!(
                        "settings: Draw on the GPU tries {card} again, which once did not finish a frame"
                    );
                }
                studio.prefs.save(&studio.host.dirs);
                // Read only at launch: offered as a restart now, which
                // saves and reopens the project, or later.
                studio.confirm = Some(crate::studio::Confirm::Restart);
            }
            SettingsMsg::MagneticChanged(on) => {
                log::info!("settings: Magnetic timeline {}", on_off(on));
                studio.prefs.set_magnetic(on);
                studio.prefs.save(&studio.host.dirs);
            }
            SettingsMsg::DownloadSourceChanged(index) => {
                let index = (index.max(0) as usize).min(SourcePreference::ALL.len() - 1);
                self.download_source = index;
                log::info!("settings: Downloads {}", DOWNLOAD_SOURCE_NAMES[index]);
                studio.prefs.download_source = Some(SourcePreference::ALL[index].name().to_owned());
                studio.prefs.save(&studio.host.dirs);
                Self::apply_download_source(studio);
            }
            SettingsMsg::DownloadBaseEdited(text) => {
                let base = text.trim().to_owned();
                // Each keystroke lands here, and a mirror's address can
                // carry a key: neither is the story.
                log::debug!("settings: Downloads custom URL edited");
                self.download_base = base.clone();
                studio.prefs.download_base = (!base.is_empty()).then_some(base);
                studio.prefs.save(&studio.host.dirs);
                Self::apply_download_source(studio);
            }
            SettingsMsg::ServerEnabledChanged(on) => {
                log::info!("settings: Scripts and apps {}", on_off(on));
                studio.prefs.server.enabled = on;
                studio.prefs.save(&studio.host.dirs);
                self.apply_server(studio);
            }
            // A keystroke at a time, and only the draft: nothing is saved
            // and the server runs on until Apply.
            SettingsMsg::ServerHostEdited(text) => {
                log::debug!("settings: Address edited to {text:?}");
                self.server_draft.host = Some(text);
                self.server_apply_error.clear();
            }
            SettingsMsg::ServerPortEdited(port) => {
                log::debug!("settings: Port edited to {port}");
                self.server_draft.port = Some(port);
                self.server_apply_error.clear();
            }
            SettingsMsg::ServerTokenEdited(text) => {
                // Never the token itself.
                log::debug!("settings: Token edited");
                self.server_draft.token = Some(text);
                self.server_apply_error.clear();
            }
            SettingsMsg::ServerTokenGenerated => {
                log::info!("settings: New token");
                self.server_draft.token = Some(new_token());
                self.server_apply_error.clear();
            }
            SettingsMsg::ServerApply { stop_jobs } => self.apply_server_draft(studio, stop_jobs),
            SettingsMsg::ServerRevert => {
                log::info!("settings: Revert");
                self.drop_server_draft();
            }
            SettingsMsg::ModelActivated(id) => {
                if self.is_transcriber(&id) {
                    log::info!("settings: Models {id}");
                    studio.prefs.transcriber_model = Some(id);
                } else {
                    log::info!("settings: Voices {id}");
                    studio.prefs.tts_model = Some(id);
                }
                studio.prefs.save(&studio.host.dirs);
                self.refresh(studio);
            }
            SettingsMsg::ModelDownload(id) => self.download(&id, studio),
            SettingsMsg::ModelOpenLink(id) => {
                if let Some(url) = model_sources(&id).and_then(|(_, urls)| urls.into_iter().next())
                    && let Err(error) = platform::open_link(&url)
                {
                    studio.notify(&error, true);
                }
            }
            SettingsMsg::ModelChooseFile(id) => {
                crate::host::pick_files_then(
                    t("settings.chooseModelFile"),
                    None,
                    move |studio, _, _, paths| {
                        if let Some(path) = paths.into_iter().next() {
                            studio.handle(Msg::Settings(SettingsMsg::ModelChosen { id, path }));
                        }
                    },
                );
            }
            // The file goes the way a download does - into the model's
            // partial, checked against the digest, unpacked if it is an
            // archive - so a wrong file is refused the same way.
            SettingsMsg::ModelChosen { id, path } => {
                if let Some((file, _)) = model_sources(&id) {
                    concat_host::models::supply(&file, path);
                    self.download(&id, studio);
                }
            }
            SettingsMsg::ModelCancel(id) => {
                if self.is_transcriber(&id) {
                    studio.host.transcriber.cancel_download();
                } else {
                    studio.host.speech.cancel_download();
                }
            }
            SettingsMsg::ModelRemove(id) => {
                let result = if self.is_transcriber(&id) {
                    studio.host.transcriber.delete_model(&studio.host.dirs, &id)
                } else {
                    studio.host.speech.delete_model(&studio.host.dirs, &id)
                };
                match result {
                    Ok(_) => log::info!("models: removed {id}"),
                    Err(error) => {
                        log::warn!("models: removing {id} failed: {error}; it stays installed");
                        studio.notify(&error, true);
                    }
                }
                self.refresh(studio);
            }
            SettingsMsg::ModelProgress {
                id,
                fetched,
                total,
                unpacking,
            } => {
                if let Some(model) = self.model_mut(&id) {
                    model.fetched = Some(fetched);
                    model.unpacking = unpacking;
                    if let Some(total) = total {
                        model.megabytes = total;
                    }
                }
            }
            SettingsMsg::ModelFinished { id, result } => {
                // The host's account of a failed fetch, when it was the
                // network or the file and not a cancel or the disk.
                let failure = result.as_ref().err().and_then(|_| {
                    model_sources(&id)
                        .and_then(|(file, _)| concat_host::models::last_failure(&file))
                });
                if let Some(model) = self.model_mut(&id) {
                    model.fetched = None;
                    model.unpacking = false;
                    model.failure = failure.clone();
                }
                match result {
                    Ok(()) => {
                        studio.notify(&t("settings.modelReady"), false);
                        if self.is_transcriber(&id) && studio.prefs.transcriber_model.is_none() {
                            studio.prefs.transcriber_model = Some(id.clone());
                        } else if !self.is_transcriber(&id) && studio.prefs.tts_model.is_none() {
                            studio.prefs.tts_model = Some(id.clone());
                        }
                        studio.prefs.save(&studio.host.dirs);
                    }
                    // The person stopped it, and knows: nothing is said.
                    // It used to put up the downloader's own words,
                    // "download cancelled", as an error and in English
                    // whatever the language, because a cancel was an
                    // error like any other.
                    Err(Halt::Cancelled) => {}
                    Err(Halt::Failed(error)) => match &failure {
                        Some(failure) => studio.notify(&failure_line(failure), true),
                        None => studio.notify(&error, true),
                    },
                }
                self.refresh(studio);
            }
            SettingsMsg::CheckUpdates => self.check_updates(),
            SettingsMsg::UpdatesFetched(result) => {
                self.checking = false;
                match result {
                    Ok(releases) => {
                        self.checked = true;
                        let current = Version::current();
                        self.update_status = match updates::standing(current, &releases) {
                            Standing::Latest => tf("settings.upToDate", &[&current]),
                            Standing::Behind(newer) => {
                                tf("settings.updateAvailable", &[&newer, &current])
                            }
                            Standing::Ahead => tf("settings.aheadOfReleases", &[&current]),
                            Standing::NoReleases => t("settings.noReleasesYet"),
                        };
                        // The list starts on its newest release, which is
                        // the one most people opened the page for.
                        self.version_choice = 0;
                        self.releases = releases;
                    }
                    Err(error) => self.update_status = tf("settings.couldNotCheck", &[&error]),
                }
            }
            SettingsMsg::VersionChosen(index) => {
                self.version_choice =
                    (index.max(0) as usize).min(self.releases.len().saturating_sub(1));
            }
            SettingsMsg::InstallVersion => self.install_version(studio),
            SettingsMsg::InstallCancel => self.install_cancel.store(true, Ordering::Relaxed),
            SettingsMsg::InstallProgress { fetched, total } => {
                if self.install.is_some() {
                    self.install = Some((fetched, total));
                }
            }
            SettingsMsg::InstallFinished { version, result } => {
                self.install = None;
                match result {
                    Ok(Installed::InstallerRunning) => {
                        log::info!(
                            "update: the installer for {version} is running · Concat closes for it"
                        );
                        studio.notify(&tf("settings.installerOpened", &[&version]), false);
                        quit_for_switch("for an update", || {});
                    }
                    Ok(Installed::Replaced) => {
                        log::info!("update: {version} is in place · Concat starts it");
                        studio.notify(&tf("settings.versionInstalled", &[&version]), false);
                        quit_for_switch("for an update", move || {
                            if let Err(error) = updates::relaunch() {
                                log::warn!(
                                    "update: wanted {version} started after this one closes, and could not arrange it: {error}; start it by hand"
                                );
                            }
                        });
                    }
                    Ok(Installed::Opened) => {
                        studio.notify(&tf("settings.packageOpened", &[&version]), false);
                    }
                    // A cancel is a choice, not a failure worth a toast.
                    Err(Halt::Cancelled) => {
                        log::info!("update: switching to {version} cancelled");
                    }
                    Err(Halt::Failed(error)) => {
                        log::warn!(
                            "update: installing {version} failed: {error}; this version stays"
                        );
                        studio.notify(&tf("settings.couldNotInstall", &[&version, &error]), true);
                    }
                }
            }
            SettingsMsg::AddonsRefresh => self.refresh_addons(studio),
            SettingsMsg::AddonsSynced(result) => {
                self.addons_checking = false;
                match result {
                    Ok(synced) => {
                        log::info!(
                            "addons: {} packs listed, {} taken{}",
                            synced.listed,
                            synced.taken,
                            if synced.changed {
                                "; the shelves are read again"
                            } else {
                                ""
                            }
                        );
                        self.addons_note = if synced.taken > 0 {
                            tf("settings.addonsUpdated", &[&synced.taken])
                        } else {
                            t("settings.addonsUpToDate")
                        };
                        // A pack that arrived or changed is on the shelves
                        // now, its cards drawn as any package's are.
                        if synced.changed {
                            studio.reload_packages(false);
                            studio.refresh_art();
                        }
                    }
                    Err(why) => {
                        log::info!("addons: not brought level: {why}");
                        self.addons_note = tf("settings.addonsFailed", &[&why]);
                    }
                }
                self.refresh(studio);
            }
            SettingsMsg::AddonImport => {
                crate::host::pick_files_then(
                    t("settings.importAddon"),
                    Some((t("settings.addonFiles"), &["json"])),
                    |studio, _, _, paths| {
                        if let Some(path) = paths.into_iter().next() {
                            studio.handle(Msg::Settings(SettingsMsg::AddonChosen(path)));
                        }
                    },
                );
            }
            // The file is read and its packages written on a worker: a pack
            // is small, but it is a file of someone else's and the window
            // should not wait on the disk for it.
            SettingsMsg::AddonChosen(path) => {
                let dirs = studio.host.dirs.clone();
                spawn_long(
                    move || {
                        let bytes = std::fs::read(&path)
                            .map_err(|error| format!("{}: {error}", path.display()))?;
                        concat_host::packs::install_document(&dirs, &bytes)
                    },
                    |studio, _, _, result| {
                        studio.handle(Msg::Settings(SettingsMsg::AddonInstalled(result)));
                    },
                );
            }
            SettingsMsg::AddonInstalled(result) => {
                match result {
                    Ok((slug, count)) => {
                        log::info!("addons: {slug} installed with {count} packages");
                        studio.notify(&tf("settings.addonInstalled", &[&slug, &count]), false);
                        studio.reload_packages(false);
                        studio.refresh_art();
                        self.addons_note.clear();
                    }
                    Err(why) => {
                        log::warn!("addons: an add-on was not installed: {why}");
                        studio.notify(&tf("settings.addonInstallFailed", &[&why]), true);
                    }
                }
                self.refresh(studio);
            }
            SettingsMsg::AddonRemove(slug) => {
                // Asked about first: the packages are the app's to fetch
                // again, but taking them off is a delete all the same.
                if let Some(addon) = self.addons.iter().find(|addon| addon.slug == slug) {
                    studio.confirm = Some(crate::studio::Confirm::RemoveAddon {
                        slug: addon.slug.clone(),
                        name: addon.name.clone(),
                        packages: addon.packages,
                    });
                }
            }
            SettingsMsg::AddonRemoveConfirmed(slug) => {
                match concat_host::packs::remove(&studio.host.dirs, &slug) {
                    Ok(removed) => {
                        log::info!("addons: {slug} removed · {removed} packages");
                        studio.notify(&tf("settings.addonRemoved", &[&slug, &removed]), false);
                        studio.reload_packages(false);
                        studio.refresh_art();
                    }
                    Err(why) => {
                        log::warn!("addons: {slug} was not removed: {why}");
                        studio.notify(&tf("settings.addonRemoveFailed", &[&why]), true);
                    }
                }
                self.refresh(studio);
            }
            SettingsMsg::AddonsFolder => {
                let folder = concat_host::packs::effects(&studio.host.dirs);
                let shown = std::fs::create_dir_all(&folder)
                    .map_err(|error| error.to_string())
                    .and_then(|()| platform::reveal(&folder.to_string_lossy()));
                if let Err(error) = shown {
                    studio.notify(&tf("settings.addonsFolderFailed", &[&error]), true);
                }
            }
            SettingsMsg::AddonsDocs => {
                if let Err(error) = crate::guides::open_addons(&studio.host.dirs) {
                    studio.notify(&tf("settings.addonsDocsFailed", &[&error]), true);
                }
            }
        }
    }

    /// Asks GitHub for the releases on a worker; the answer comes back as
    /// [`SettingsMsg::UpdatesFetched`].
    fn check_updates(&mut self) {
        if self.checking {
            return;
        }
        self.checking = true;
        self.update_status = t("settings.checkingForUpdates");
        spawn_long(updates::fetch_releases, |studio, _, _, result| {
            studio.handle(Msg::Settings(SettingsMsg::UpdatesFetched(result)));
        });
    }

    /// Asks the Hub for its library's packs on a worker; the answer comes
    /// back as [`SettingsMsg::AddonsSynced`]. A check already running is
    /// not asked twice, and one the person asked for runs whether or not
    /// the launch's own sync is switched on: the switch is about what
    /// arrives at start, not about what a press may fetch.
    fn refresh_addons(&mut self, studio: &mut Studio) {
        if self.addons_checking {
            return;
        }
        self.addons_checking = true;
        self.addons_note.clear();
        let dirs = studio.host.dirs.clone();
        spawn_long(
            move || concat_host::packs::sync(&concat_host::account::Hub::new(), &dirs),
            |studio, _, _, result| {
                studio.handle(Msg::Settings(SettingsMsg::AddonsSynced(result)));
            },
        );
    }

    /// Fetches the chosen release's package for this machine on a worker,
    /// checks it against the release's digest, and puts it in place. The
    /// download reports as [`SettingsMsg::InstallProgress`] and the whole
    /// ends as [`SettingsMsg::InstallFinished`].
    fn install_version(&mut self, studio: &mut Studio) {
        if self.install.is_some() {
            return;
        }
        let Some(release) = self.releases.get(self.version_choice).cloned() else {
            return;
        };
        let kind = match updates::installed_as() {
            Ok(kind) => kind,
            Err(why) => {
                studio.notify(&fixed_note(why), true);
                return;
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.install_cancel = Arc::clone(&cancel);
        self.install = Some((0.0, 0.0));
        let folder = updates::folder(&studio.host.dirs);
        let version = release.version;
        log::info!(
            "update: switching to {version} · its {} package",
            kind.key()
        );
        spawn_long(
            move || {
                let result = updates::fetch_package(&release, kind)
                    .map_err(Halt::Failed)
                    .and_then(|package| {
                        let mut report = |received: u64, total: u64| {
                            let msg = SettingsMsg::InstallProgress {
                                fetched: received as f32 / 1_000_000.0,
                                total: total as f32 / 1_000_000.0,
                            };
                            on_ui(move |studio, _, _| studio.handle(Msg::Settings(msg)));
                        };
                        updates::download_package(&package, &folder, &cancel, &mut report)
                    })
                    .and_then(|path| updates::install(&path, kind).map_err(Halt::Failed));
                (version, result)
            },
            |studio, _, _, (version, result)| {
                studio.handle(Msg::Settings(SettingsMsg::InstallFinished {
                    version,
                    result,
                }));
            },
        );
    }

    /// The Version page's list: each release's number.
    pub fn version_rows(&self) -> Vec<SharedString> {
        self.releases
            .iter()
            .map(|release| release.version.to_string().into())
            .collect()
    }

    /// Beside each release: the day it came out, or that it is this one.
    pub fn version_details(&self) -> Vec<SharedString> {
        let current = Version::current();
        self.releases
            .iter()
            .map(|release| {
                if release.version == current {
                    t("settings.thisVersion").into()
                } else {
                    release.published.as_str().into()
                }
            })
            .collect()
    }

    /// The remembered download source: its place in the menu, and itself.
    pub fn download_source(studio: &Studio) -> (usize, SourcePreference) {
        let preference =
            SourcePreference::parse(studio.prefs.download_source.as_deref().unwrap_or_default());
        let index = SourcePreference::ALL
            .iter()
            .position(|candidate| *candidate == preference)
            .unwrap_or(0);
        (index, preference)
    }

    /// Tells the downloaders where to look first, from the preferences.
    fn apply_download_source(studio: &Studio) {
        let (_, preference) = Self::download_source(studio);
        concat_host::models::set_preference(
            preference,
            studio.prefs.download_base.as_deref().unwrap_or_default(),
        );
    }

    /// Drops what was typed on the server's page and not applied.
    fn drop_server_draft(&mut self) {
        self.server_draft = server_edit::Draft::default();
        self.server_apply_error.clear();
    }

    /// The server's address and token as they are in effect, which the
    /// draft is shown over and compared with.
    fn server_applied(studio: &Studio) -> (String, String) {
        let prefs = &studio.prefs.server;
        let token = match &studio.host.server {
            // A token the server minted for itself is shown where a
            // chosen one would be typed: it is how a caller gets in.
            Some(server) if prefs.token.is_empty() => server.token(),
            _ => prefs.token.clone(),
        };
        (prefs.listen.clone(), token)
    }

    /// Apply: the draft checked once more, and then put into effect with
    /// as little stopped as it takes - nothing for a token, a restart only
    /// for an address the server does not listen on, and that asked about
    /// first while callers have jobs running.
    fn apply_server_draft(&mut self, studio: &mut Studio, stop_jobs: bool) {
        let (listen, token) = Self::server_applied(studio);
        let applied = server_edit::Applied {
            listen: &listen,
            token: &token,
        };
        let plan = match self.server_draft.plan(applied) {
            Ok(Some(plan)) => plan,
            Ok(None) => {
                self.drop_server_draft();
                return;
            }
            // The button is not pressable while a field is wrong; a press
            // that arrives anyway saves nothing.
            Err(note) => {
                log::debug!("settings: Apply refused, {note:?}");
                return;
            }
        };
        let state = match (&studio.host.server, studio.prefs.server.enabled) {
            (Some(_), _) => server_edit::Server::Running,
            (None, true) => server_edit::Server::Failed,
            (None, false) => server_edit::Server::Off,
        };
        let step = server_edit::step(state, &plan);
        let jobs = studio
            .host
            .server
            .as_ref()
            .map_or(0, concat_server::Server::running_jobs);
        if step == server_edit::Step::Restart && jobs > 0 && !stop_jobs {
            log::info!("settings: Apply asks first, {jobs} running jobs would stop");
            studio.confirm = Some(crate::studio::Confirm::StopServerJobs { jobs });
            return;
        }
        log::info!(
            "settings: Apply, {}{}",
            if plan.moved {
                format!("address {}", plan.listen)
            } else {
                "same address".to_owned()
            },
            if plan.token.is_some() {
                ", new token"
            } else {
                ""
            }
        );
        let before = studio.prefs.server.clone();
        studio.prefs.server.listen.clone_from(&plan.listen);
        if let Some(token) = &plan.token {
            studio.prefs.server.token.clone_from(token);
        }
        match step {
            server_edit::Step::Save => {}
            server_edit::Step::SwapToken => {
                let Some(server) = &studio.host.server else {
                    return;
                };
                let chosen = Some(studio.prefs.server.token.as_str()).filter(|t| !t.is_empty());
                if let Err(error) = server.set_token(chosen) {
                    // Checked as typed, so not expected; nothing changed.
                    log::warn!("settings: the token was not taken, {error}");
                    studio.prefs.server = before;
                    self.server_apply_error = error;
                    return;
                }
                log::info!(
                    "server: the token changed while it runs; {} callers already in stay in, and {} running jobs run on",
                    server.connections(),
                    server.running_jobs()
                );
                // Said, because a token is often changed to shut someone
                // out, and changing it does not hang up who is in already:
                // the switch does.
                studio.notify(&t("settings.tokenApplied"), false);
            }
            server_edit::Step::Restart | server_edit::Step::Start => {
                let restarting = studio.host.server.is_some();
                if jobs > 0 {
                    log::info!("server: restarting for a new address stops {jobs} running jobs");
                }
                if let Err(error) = self.restart_server(studio) {
                    // The new address could not be listened on: what was
                    // in effect comes back, and the draft stays to be
                    // corrected, with why beside Apply.
                    log::warn!("server: could not listen on {}: {error}", plan.listen);
                    studio.prefs.server = before;
                    if restarting {
                        let _ = self.restart_server(studio);
                    }
                    self.server_apply_error = error;
                    return;
                }
                if let Some(address) = studio.host.server.as_ref().and_then(|s| s.json_addr()) {
                    log::info!("server: restarted, listening on {address}");
                }
            }
        }
        studio.prefs.save(&studio.host.dirs);
        self.drop_server_draft();
    }

    /// Starts or stops the API's server to match the preferences, as the
    /// switch and the launch do. A bind that fails turns the switch back
    /// off and says why on the page.
    fn apply_server(&mut self, studio: &mut Studio) {
        if let Err(error) = self.restart_server(studio) {
            studio.prefs.server.enabled = false;
            studio.prefs.save(&studio.host.dirs);
            studio.notify(&error, true);
        }
    }

    /// The server stopped, if one runs, and started again on the
    /// preferences if the switch is on. Why it could not start, if it
    /// could not; the page's line under the switch says so either way.
    fn restart_server(&mut self, studio: &mut Studio) -> Result<(), String> {
        // Detached: the address is free again when this returns, and a
        // call or an export the old server was in the middle of is
        // cancelled and finished off the event loop, not waited for on it.
        if let Some(server) = studio.host.server.take() {
            server.stop_detached();
        }
        self.server_error.clear();
        let exporter = studio.host.exporter.clone();
        let open_projects = studio.host.open_projects.clone();
        let dirs = studio.host.dirs.clone();
        let prefs = &studio.prefs.server;
        if !prefs.enabled {
            return Ok(());
        }
        // Only a preferences file from before Apply checked the token, or
        // one edited by hand, can hold a weak one: the switch stays on and
        // the page says what the token needs.
        if !prefs.token.is_empty() && concat_server::check_token(&prefs.token).is_err() {
            self.server_error = tf("settings.tokenTooWeak", &[&concat_server::MIN_TOKEN_CHARS]);
            return Ok(());
        }
        let started = prefs
            .listen
            .trim()
            .parse::<std::net::SocketAddr>()
            .map_err(|_| tf("settings.notAnAddress", &[&prefs.listen]))
            .and_then(|address| {
                let config = concat_server::Config {
                    json: Some(address),
                    token: Some(prefs.token.clone()).filter(|token| !token.is_empty()),
                    // Where `concat --mcp`, started by an agent, finds this
                    // server rather than opening projects behind its back.
                    discovery: Some(concat_server::discovery::path_in(&dirs.config)),
                    ..concat_server::Config::default()
                };
                // The window's export slot and its register of open
                // projects, so one export at a time holds across the two
                // and a caller never edits the project on screen.
                concat_server::Server::start(config, move |events| {
                    let mut api = concat_api::Api::new(events)?;
                    api.share_exporter(exporter);
                    api.share_open_projects(open_projects);
                    Ok(api)
                })
            });
        match started {
            Ok(server) => {
                studio.host.server = Some(server);
                Ok(())
            }
            Err(error) => {
                self.server_error = error.clone();
                Err(error)
            }
        }
    }

    /// What the Automation page says under the switch.
    fn server_status(&self, studio: &Studio) -> String {
        match &studio.host.server {
            Some(server) => {
                let address = server
                    .json_addr()
                    .map(|address| address.to_string())
                    .unwrap_or_default();
                tf(
                    "settings.listeningOnConnected",
                    &[&address, &server.connections()],
                )
            }
            None if !self.server_error.is_empty() => self.server_error.clone(),
            None => t("settings.off"),
        }
    }

    /// The two model lists, from what is on disk. A download in flight
    /// keeps its progress across the rebuild.
    fn refresh(&mut self, studio: &mut Studio) {
        let dirs = &studio.host.dirs;
        self.addons = concat_host::packs::installed(dirs);
        let downloading: HashMap<String, (Option<f32>, bool)> = self
            .transcribers
            .iter()
            .chain(self.voices.iter())
            .filter(|model| model.fetched.is_some())
            .map(|model| (model.id.clone(), (model.fetched, model.unpacking)))
            .collect();
        let failed: HashMap<String, concat_host::models::Failure> = self
            .transcribers
            .iter()
            .chain(self.voices.iter())
            .filter_map(|model| Some((model.id.clone(), model.failure.clone()?)))
            .collect();
        let chosen_transcriber = studio.prefs.transcriber_model.clone();
        let chosen_voice = studio.prefs.tts_model.clone();
        if let Ok(status) = concat_speech::Transcriber::status(dirs) {
            self.transcribers = status
                .models
                .iter()
                .map(|model| {
                    let (fetched, unpacking) =
                        downloading.get(&model.id).copied().unwrap_or((None, false));
                    // The fast model is named for what it does, in the
                    // reader's language; whisper's sizes by the engine's
                    // table.
                    let fast = model.id == concat_speech::parakeet::ID;
                    ModelState {
                        id: model.id.clone(),
                        name: if fast {
                            t("settings.fastCaptionsModel")
                        } else {
                            model.label.clone()
                        },
                        note: if fast {
                            t("settings.fastCaptionsModelNote")
                        } else {
                            model.blurb.clone()
                        },
                        megabytes: model.size_bytes as f32 / 1_000_000.0,
                        accuracy: if model.id.starts_with("tiny") {
                            2
                        } else if model.id.starts_with("base") {
                            3
                        } else {
                            4
                        },
                        installed: model.downloaded,
                        active: chosen_transcriber.as_deref() == Some(model.id.as_str()),
                        fetched,
                        unpacking,
                        failure: failed.get(&model.id).cloned(),
                    }
                })
                .collect();
        }
        if let Ok(status) = concat_speech::Speech::status(dirs) {
            studio.speech.speakers = status.voices.clone();
            self.voices = status
                .models
                .iter()
                .map(|model| {
                    let (fetched, unpacking) =
                        downloading.get(&model.id).copied().unwrap_or((None, false));
                    // Named in the reader's language; the phone's voice,
                    // which only a phone offers, by the engine's table.
                    let (name, note) = match model.family {
                        concat_speech::tts::Family::Chatterbox => {
                            (t("settings.voiceStudio"), t("settings.voiceStudioNote"))
                        }
                        concat_speech::tts::Family::Kokoro => {
                            (t("settings.voiceMany"), t("settings.voiceManyNote"))
                        }
                        concat_speech::tts::Family::Pocket => {
                            (t("settings.voiceQuick"), t("settings.voiceQuickNote"))
                        }
                        concat_speech::tts::Family::System => {
                            (model.label.clone(), model.blurb.clone())
                        }
                    };
                    ModelState {
                        id: model.id.clone(),
                        name,
                        note,
                        megabytes: model.size_bytes as f32 / 1_000_000.0,
                        accuracy: if model.id.contains("int8") { 4 } else { 5 },
                        installed: model.downloaded,
                        active: chosen_voice.as_deref() == Some(model.id.as_str()),
                        fetched,
                        unpacking,
                        failure: failed.get(&model.id).cloned(),
                    }
                })
                .collect();
        }
        // With no voice model chosen, someone whose interface is in a
        // language other than English that the many-voices model reads
        // starts on it: the other models read English best.
        if !self
            .voices
            .iter()
            .any(|model| model.active && model.installed)
        {
            use concat_speech::tts::{Family, family_of};
            let codes: Vec<&str> = studio
                .speech
                .speakers
                .iter()
                .filter(|speaker| speaker.family == Family::Kokoro)
                .filter_map(|speaker| speaker.language.as_deref())
                .collect();
            let theirs = crate::panes::speech::language_for_locale(&crate::i18n::current(), &codes);
            if theirs.is_some_and(|code| !code.starts_with("en"))
                && let Some(kokoro) = self
                    .voices
                    .iter_mut()
                    .find(|model| model.installed && family_of(&model.id) == Family::Kokoro)
            {
                kokoro.active = true;
            }
        }
        // An engine with nothing chosen falls back to whatever is installed,
        // rather than silently having no model at all.
        for list in [&mut self.transcribers, &mut self.voices] {
            if !list.iter().any(|model| model.active && model.installed)
                && let Some(first) = list.iter_mut().find(|model| model.installed)
            {
                first.active = true;
            }
        }
    }

    fn is_transcriber(&self, id: &str) -> bool {
        self.transcribers.iter().any(|model| model.id == id)
    }

    fn model_mut(&mut self, id: &str) -> Option<&mut ModelState> {
        self.transcribers
            .iter_mut()
            .chain(self.voices.iter_mut())
            .find(|model| model.id == id)
    }

    /// Starts a download on a worker. Its reports come back as messages.
    fn download(&mut self, id: &str, studio: &Studio) {
        let transcriber = self.is_transcriber(id);
        let Some(model) = self.model_mut(id) else {
            return;
        };
        if model.installed || model.fetched.is_some() {
            return;
        }
        model.fetched = Some(0.0);
        model.failure = None;
        let id = id.to_owned();
        let dirs = studio.host.dirs.clone();
        let whisper = Arc::clone(&studio.host.transcriber);
        let speech = Arc::clone(&studio.host.speech);
        spawn_long(
            move || {
                let report = |progress: concat_speech::DownloadProgress| {
                    let msg = SettingsMsg::ModelProgress {
                        id: progress.id,
                        fetched: progress.received as f32 / 1_000_000.0,
                        total: (progress.total > 0).then(|| progress.total as f32 / 1_000_000.0),
                        unpacking: progress.unpacking,
                    };
                    on_ui(move |studio, _, _| studio.handle(Msg::Settings(msg)));
                };
                let result = if transcriber {
                    whisper.download_model(&dirs, &id, report)
                } else {
                    speech.download_model(&dirs, &id, report)
                };
                (id, result)
            },
            |studio, _, _, (id, result)| {
                studio.handle(Msg::Settings(SettingsMsg::ModelFinished { id, result }));
            },
        );
    }

    /// The transcriber list's rows.
    pub fn transcriber_rows(&self) -> Vec<ModelData> {
        self.transcribers.iter().map(ModelState::row).collect()
    }

    /// The voice list's rows.
    pub fn voice_rows(&self) -> Vec<ModelData> {
        self.voices.iter().map(ModelState::row).collect()
    }

    /// The sheet as Slint shows it.
    pub fn data(&self, studio: &Studio) -> SettingsData {
        let (listen, token) = Self::server_applied(studio);
        let applied = server_edit::Applied {
            listen: &listen,
            token: &token,
        };
        let server_host = self.server_draft.host(applied);
        let server_notes = self.server_draft.notes(applied);
        SettingsData {
            open: self.open,
            tab: self.tab,
            // The keymap's rows as the page draws them: the chord each
            // action is on now, and whether that moved from the one it
            // ships on — which is the row's cue to offer its reset.
            shortcuts: ModelRc::from(Rc::new(VecModel::from(
                keymap::ACTIONS
                    .iter()
                    .map(|action| ShortcutData {
                        id: action.id.into(),
                        label: keymap::name(action.id).into(),
                        keys: keymap::bound(&studio.prefs, action.id)
                            .map(keymap::display)
                            .unwrap_or_default()
                            .into(),
                        custom: studio.prefs.keybinds.contains_key(action.id),
                    })
                    .collect::<Vec<_>>(),
            ))),
            capturing: self.capturing.clone().unwrap_or_default().into(),
            addons: ModelRc::from(Rc::new(VecModel::from(
                self.addons
                    .iter()
                    .map(|addon| AddonData {
                        slug: addon.slug.as_str().into(),
                        name: addon.name.as_str().into(),
                        version: addon.version.as_str().into(),
                        detail: match addon.packages {
                            1 => tf("settings.addonDetailOne", &[&size_text(addon.bytes)]),
                            count => tf("settings.addonDetail", &[&count, &size_text(addon.bytes)]),
                        }
                        .into(),
                    })
                    .collect::<Vec<_>>(),
            ))),
            addons_summary: {
                let packages: usize = self.addons.iter().map(|addon| addon.packages).sum();
                let bytes: u64 = self.addons.iter().map(|addon| addon.bytes).sum();
                if self.addons.is_empty() {
                    t("settings.noAddonsYet")
                } else if self.addons.len() == 1 {
                    tf("settings.addonsSummaryOne", &[&packages, &size_text(bytes)])
                } else {
                    tf(
                        "settings.addonsSummary",
                        &[&self.addons.len(), &packages, &size_text(bytes)],
                    )
                }
                .into()
            },
            addons_checking: self.addons_checking,
            addons_note: self.addons_note.as_str().into(),
            language: self.language as i32,
            log_level: LOG_LEVELS
                .iter()
                .position(|level| *level == log::max_level())
                .unwrap_or(2) as i32,
            playhead_stops: self.playhead_stops,
            click_moves_playhead: studio.prefs.click_moves_playhead(),
            playhead_snap: studio.prefs.playhead_snaps(),
            playhead_step: studio.prefs.playhead_step().index() as i32,
            scales: ModelRc::new(VecModel::from(
                std::iter::once(None)
                    .chain(prefs::UI_SCALES.iter().copied().map(Some))
                    .map(|percent| SharedString::from(scale_label(percent)))
                    .collect::<Vec<_>>(),
            )),
            scale_by_environment: platform::ui_scale_by_environment(),
            proxies: studio.prefs.scrub_copies(),
            library: studio.prefs.syncs_library(),
            remember_layout: studio.prefs.remembers_layout(),
            gpu: !studio.prefs.draws_in_software(),
            gpu_switchable: cfg!(any(windows, target_os = "linux", target_os = "macos")),
            magnetic: studio.prefs.magnetic(),
            download_source: self.download_source as i32,
            download_base: self.download_base.as_str().into(),
            server_enabled: studio.prefs.server.enabled,
            server_host: server_host.as_str().into(),
            server_port: self.server_draft.port(applied),
            server_token: self.server_draft.token(applied).into(),
            server_host_note: note_line(server_notes[0]).into(),
            server_port_note: note_line(server_notes[1]).into(),
            server_token_note: note_line(server_notes[2]).into(),
            server_pending: self.server_draft.pending(applied),
            server_can_apply: matches!(self.server_draft.plan(applied), Ok(Some(_))),
            server_apply_error: self.server_apply_error.as_str().into(),
            server_status: self.server_status(studio).into(),
            server_state: match &studio.host.server {
                Some(_) => 1,
                None if !self.server_error.is_empty() => 2,
                None => 0,
            },
            server_local: is_loopback(&server_host),
            disk: {
                let on_disk: Vec<&ModelState> = installed(&self.transcribers)
                    .into_iter()
                    .chain(installed(&self.voices))
                    .collect();
                let megabytes: f32 = on_disk.iter().map(|model| model.megabytes).sum();
                tf(
                    "settings.installedMbOnDisk",
                    &[&on_disk.len(), &format!("{megabytes:.0}")],
                )
                .into()
            },
            version: env!("CARGO_PKG_VERSION").into(),
            update_status: self.update_status.as_str().into(),
            checking: self.checking,
            version_choice: self.version_choice as i32,
            installing: self.install.is_some(),
            install_progress: match self.install {
                Some((fetched, total)) if total > 0.0 => (fetched / total).min(1.0),
                _ => 0.0,
            },
            install_transferred: match self.install {
                Some((fetched, total)) if total > 0.0 => tf(
                    "settings.mbOfMb",
                    &[&format!("{fetched:.0}"), &format!("{total:.0}")],
                ),
                Some(_) => tf(
                    "settings.downloadingVersion",
                    &[&self
                        .releases
                        .get(self.version_choice)
                        .map(|release| release.version.to_string())
                        .unwrap_or_default()],
                ),
                None => String::new(),
            }
            .into(),
            can_install: self.install.is_none()
                && !self.releases.is_empty()
                && updates::installed_as().is_ok(),
            install_note: updates::installed_as()
                .err()
                .map(fixed_note)
                .unwrap_or_default()
                .into(),
        }
    }
}

/// Why the Install button is off, in words.
fn fixed_note(why: Fixed) -> String {
    match why {
        Fixed::Flatpak => t("settings.fromFlatpak"),
        Fixed::Store => t("settings.fromStore"),
        Fixed::NotFromPackage => t("settings.notFromPackage"),
    }
}

/// Saves, quits and starts Concat again on `project`; see
/// `updates::restart`. A save that fails keeps the window, as any close.
pub(crate) fn restart(project: Option<std::path::PathBuf>) {
    quit_for_switch("restarting for a setting", move || {
        if let Err(error) = updates::restart(project.as_deref()) {
            log::warn!(
                "close: wanted Concat started again after this one closes, and could not arrange it: {error}; start it by hand"
            );
        }
    });
}

/// Closes the window to make way for another start of Concat - `how`, as
/// [`crate::closing`] says it - and runs `after` once the project is saved.
///
/// On a turn of the window's own, with the studio free: the message that
/// asks for it is still being handled. The next Concat starts - or the
/// installer is left to finish - only once the save landed; one that
/// failed keeps this window, offering to quit without saving.
fn quit_for_switch(how: &'static str, after: impl FnOnce() + Send + 'static) {
    on_ui(move |studio, app, _| {
        crate::closing(how);
        studio.save_layout(slint::ComponentHandle::window(app));
        let closed = close_window(
            || studio.close_project(),
            || {
                after();
                slint::ComponentHandle::window(app).hide().ok();
                slint::quit_event_loop().ok();
            },
        );
        if let Err(error) = closed {
            log::debug!("close: not switching, project could not be saved: {error}");
            studio.offer_quit_without_saving(error);
            studio.refresh_art();
        }
    });
}

/// A fresh token: 128 bits from the OS's randomness, as the standard
/// library hands it out through its hasher's seed, spelled in hex.
/// The log level row's choices, in the order the sheet lists them:
/// errors only, warnings, normal, debug, everything.
/// https://github.com/jub0t/Concat/issues/223
/// [`LOG_LEVELS`] as the sheet names them, for the log's line.
const LOG_LEVEL_NAMES: [&str; 5] = ["Errors only", "Warnings", "Normal", "Debug", "Everything"];

/// The download sources as the sheet names them, in
/// [`SourcePreference::ALL`]'s order, for the log's line.
const DOWNLOAD_SOURCE_NAMES: [&str; 5] = [
    "Automatic",
    "Concat's mirror",
    "hf-mirror.com",
    "Original source",
    "Custom URL",
];

/// A switch's state as the log says it.
fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// Bytes as the Add-ons page writes them: the unit that keeps the number
/// short, and one decimal where a pack is measured in megabytes.
fn size_text(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1000 {
        format!("{} KB", bytes / 1000)
    } else {
        format!("{bytes} B")
    }
}

const LOG_LEVELS: [log::LevelFilter; 5] = [
    log::LevelFilter::Error,
    log::LevelFilter::Warn,
    log::LevelFilter::Info,
    log::LevelFilter::Debug,
    log::LevelFilter::Trace,
];

pub fn new_token() -> String {
    // The server's own minting, from the operating system's randomness.
    // The hasher's seed below is the fallback for a platform where that
    // fails, which none the app ships on does.
    if let Ok(token) = concat_server::mint_token() {
        return token;
    }
    use std::hash::{BuildHasher, Hasher};
    let word = |salt: u64| {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(salt);
        hasher.finish()
    };
    format!("{:016x}{:016x}", word(1), word(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_thirty_two_hex_digits_and_never_the_same_twice() {
        let a = new_token();
        let b = new_token();
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn a_row_shows_the_download_as_a_fraction_of_the_whole() {
        let model = ModelState {
            id: "base".into(),
            name: "Base".into(),
            note: String::new(),
            megabytes: 200.0,
            accuracy: 3,
            installed: false,
            active: true,
            fetched: Some(50.0),
            unpacking: false,
            failure: None,
        };
        let row = model.row();
        assert!(row.downloading);
        assert!(!row.active, "a model that is not installed is not active");
        assert!((row.progress - 0.25).abs() < 1e-6);
        assert!(row.problem.is_empty() && !row.manual);
    }

    #[test]
    fn a_failed_download_says_why_and_offers_the_way_round() {
        use concat_host::models::Failure;
        use concat_host::net::Cause;
        let _english = crate::i18n::language_lock();

        let failed = |id: &str, failure| ModelState {
            id: id.into(),
            name: id.into(),
            note: String::new(),
            megabytes: 75.0,
            accuracy: 2,
            installed: false,
            active: false,
            fetched: None,
            unpacking: false,
            failure: Some(failure),
        };
        let blocked = Failure::Unreachable {
            cause: Cause::Blocked,
            proxy: None,
        };
        let row = failed("tiny", blocked.clone()).row();
        assert_eq!(row.problem.as_str(), t("settings.downloadBlocked"));
        assert!(
            row.manual,
            "a whisper model is one file, so it can be chosen"
        );
        let row = failed("no-such-model", blocked).row();
        assert!(!row.problem.is_empty());
        assert!(
            !row.manual,
            "nothing to download it from, nothing to choose"
        );
        let proxy = Failure::Unreachable {
            cause: Cause::Proxy,
            proxy: Some("127.0.0.1:7890".into()),
        };
        assert!(failure_line(&proxy).contains("127.0.0.1:7890"));
        assert!(
            failure_line(&Failure::Unreachable {
                cause: Cause::Status(404),
                proxy: None
            })
            .contains("404")
        );
    }

    #[test]
    fn installed_keeps_the_settings_order() {
        let model = |id: &str, installed: bool| ModelState {
            id: id.into(),
            name: id.into(),
            note: String::new(),
            megabytes: 1.0,
            accuracy: 1,
            installed,
            active: false,
            fetched: None,
            unpacking: false,
            failure: None,
        };
        let list = [model("a", true), model("b", false), model("c", true)];
        let ids: Vec<&str> = installed(&list).iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["a", "c"]);
    }
}

/// The listen address as its two halves: the host and the port. The
/// stored form is one string, "127.0.0.1:7420", because that is what the
/// server binds and the CLI takes; the sheet shows and edits the halves.
/// A bracketed IPv6 host keeps its brackets. An address with no port, or
/// a port that is not a number, gets the default port; an empty host gets
/// loopback.
/// Whether a listening host is this computer's alone: a loopback address
/// or "localhost". Anything else - 0.0.0.0, a LAN address, a name - can
/// be reached from the network, and the Automation page says so.
pub fn is_loopback(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

pub fn split_listen(listen: &str) -> (String, u16) {
    let (default_host, default_port) = match split_once_port(prefs::DEFAULT_LISTEN) {
        Some((host, Some(port))) => (host, port),
        _ => ("127.0.0.1", 7420),
    };
    let listen = listen.trim();
    // A host with a port that does not parse keeps the host: "host:" or
    // "host:abc" is a host and the default port, not a host of that name.
    let (host, port) = match split_once_port(listen) {
        Some((host, port)) => (host, port.unwrap_or(default_port)),
        None => (listen, default_port),
    };
    let host = host.trim();
    (
        if host.is_empty() {
            default_host.to_owned()
        } else {
            host.to_owned()
        },
        port,
    )
}

/// The host before the last colon and the port after it, when there is
/// such a place for a port: `None` for text with no colon or a bare IPv6
/// address, and a `None` port when what follows the colon is not one.
fn split_once_port(listen: &str) -> Option<(&str, Option<u16>)> {
    let (host, port) = listen.rsplit_once(':')?;
    // "::1" with no brackets is all colons; only a bracketed IPv6 host, or
    // a plain host, has a port after its last colon.
    if host.contains(':') && !host.ends_with(']') {
        return None;
    }
    Some((host, port.trim().parse().ok()))
}

/// The inverse of [`split_listen`]: the one string the server binds.
pub fn join_listen(host: &str, port: u16) -> String {
    let host = host.trim();
    let host = if host.is_empty() {
        split_listen(prefs::DEFAULT_LISTEN).0
    } else if host.contains(':') && !host.starts_with('[') {
        // A bare IPv6 address needs its brackets to take a port.
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    format!("{host}:{port}")
}

#[cfg(test)]
mod listen_tests {
    use super::*;

    #[test]
    fn a_listen_address_splits_into_host_and_port_and_joins_back() {
        assert_eq!(
            split_listen("127.0.0.1:7420"),
            ("127.0.0.1".to_owned(), 7420)
        );
        assert_eq!(split_listen("0.0.0.0:80"), ("0.0.0.0".to_owned(), 80));
        assert_eq!(split_listen("[::1]:7420"), ("[::1]".to_owned(), 7420));
        assert_eq!(
            split_listen("  10.0.0.5 : 9000 "),
            ("10.0.0.5".to_owned(), 9000)
        );
        assert_eq!(join_listen("127.0.0.1", 7420), "127.0.0.1:7420");
        assert_eq!(join_listen("[::1]", 1), "[::1]:1");
        assert_eq!(
            join_listen("::1", 7420),
            "[::1]:7420",
            "brackets are put on"
        );
        for listen in ["127.0.0.1:7420", "[::1]:7420", "0.0.0.0:65535"] {
            let (host, port) = split_listen(listen);
            assert_eq!(join_listen(&host, port), listen);
        }
    }

    /// The Automation page warns for any host past this computer.
    #[test]
    fn only_a_loopback_host_is_this_computer_alone() {
        for host in [
            "127.0.0.1",
            "127.0.0.2",
            "[::1]",
            "::1",
            "localhost",
            " LocalHost ",
        ] {
            assert!(is_loopback(host), "{host}");
        }
        for host in ["0.0.0.0", "192.168.1.9", "[::]", "example.com", ""] {
            assert!(!is_loopback(host), "{host}");
        }
    }

    #[test]
    fn a_missing_or_bad_half_gets_the_default() {
        assert_eq!(
            split_listen("192.168.1.9"),
            ("192.168.1.9".to_owned(), 7420)
        );
        assert_eq!(
            split_listen("192.168.1.9:"),
            ("192.168.1.9".to_owned(), 7420)
        );
        assert_eq!(
            split_listen("192.168.1.9:abc"),
            ("192.168.1.9".to_owned(), 7420)
        );
        assert_eq!(
            split_listen("192.168.1.9:70000"),
            ("192.168.1.9".to_owned(), 7420)
        );
        assert_eq!(split_listen(":9000"), ("127.0.0.1".to_owned(), 9000));
        assert_eq!(split_listen(""), ("127.0.0.1".to_owned(), 7420));
        assert_eq!(
            split_listen("::1"),
            ("::1".to_owned(), 7420),
            "bare IPv6 is a host"
        );
        assert_eq!(join_listen("", 9000), "127.0.0.1:9000");
    }
}
