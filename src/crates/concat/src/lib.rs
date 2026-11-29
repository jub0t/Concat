// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Concat's editor window, in Slint.
//!
//! This file is the wiring: it starts the engine's services, builds the
//! window, and binds every callback the `.slint` tree exposes to the state
//! in [`studio`]. The state reads the engine's project and writes commands
//! to it; nothing here decides what an edit means.
//!
//! A library so that every entry point is a few lines: `main.rs` on the
//! desktop and on iOS. Each one calls [`run`]. Android's app is its own,
//! over `concat-mobile`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use slint::{ModelRc, SharedString, VecModel};

// `DataTransfer` is what a drag carries. Slint keeps the platform's drag
// object opaque and leaves building and reading one to the host language.
use slint::private_unstable_api::re_exports::DataTransfer;

// Everything the .slint tree exports, in a module of its own: the workspace
// lints every public item for documentation, and the generated accessors are
// thousands of public items nobody documents. The allow covers them and
// nothing in this file.
#[allow(missing_docs)]
mod ui {
    slint::include_modules!();
}

mod batch_volume;
mod chips;
mod dock;
mod edge_tts;
mod fonts;
mod format;
mod gpu;
mod grading;
mod host;
mod i18n;
/// The iPhone's pickers and its way to Photos; see the module.
#[cfg(target_os = "ios")]
mod ios;
mod keymap;
mod meters;
mod motion_tiles;
mod platform;
/// What a phone's own crate installs before the window runs: the way to
/// the system's file picker, and where a finished export is put so the
/// phone shows it. See `platform::pick_files_async` and
/// `platform::publish_export`.
#[cfg(target_os = "ios")]
pub use platform::{
    ExportPublisher, FilePicker, PickKinds, install_export_publisher, install_file_picker,
};
#[cfg(target_os = "ios")]
pub use platform::{MicrophoneAccess, install_microphone_access};
/// What a backend's hooks say of the window, for safe start: it drew a
/// frame, or the person used it. On a desktop `DropHandler` says it. See
/// `start_watch`.
pub use start_watch::{window_drew, window_touched};
#[cfg(test)]
mod close_gate_tests;
mod panes;
mod prefs;
mod presets;
mod smoke_export;
mod source;
mod speed_ramp;
mod start_watch;
mod studio;
mod sysinfo;
mod tgs;
mod threads_assets;
mod threads_bgm;
mod threads_branding;
mod threads_karaoke;
mod threads_scraper;
mod threads_sfx;
mod vieneu_tts;
/// Native Wayland file drops, which winit does not report; see the module.
#[cfg(target_os = "linux")]
mod wayland_drop;
/// Elsewhere the listener is a name that starts nothing, so platform.rs
/// reads the same on every desktop.
#[cfg(not(target_os = "linux"))]
mod wayland_drop {
    /// Nothing to listen to: no desktop but Linux draws through Wayland.
    pub struct Listener;

    impl Listener {
        /// Never starts; see the Linux module for what it would do.
        ///
        /// # Safety
        ///
        /// Nothing is dereferenced; the contract is the Linux module's.
        pub unsafe fn start(
            _display: std::ptr::NonNull<std::ffi::c_void>,
            _surface: std::ptr::NonNull<std::ffi::c_void>,
            _sink: impl Fn(Vec<std::path::PathBuf>) + Send + 'static,
        ) -> Option<Listener> {
            None
        }
    }
}

use dock::{Dock, SEAT_MIN_GRAB, SEAT_MIN_H, SEAT_MIN_W};
use host::{Host, Shell};
use panes::Msg;
use panes::captions::CaptionsMsg;
use panes::export::ExportMsg;
use panes::media_bin::MediaMsg;
use panes::monitor::MonitorMsg;
use panes::project::ProjectMsg;
use panes::relink::RelinkMsg;
use panes::settings::SettingsMsg;
use panes::sounds::SoundsMsg;
use panes::speech::SpeechMsg;
use panes::start::StartMsg;
use panes::timeline::TimelineMsg;
use panes::voiceover::VoiceoverMsg;
use studio::{ASPECTS, Models, OUTPUTS, RATES, SIZES, Studio};
use ui::*;

/// Opens this run's log file and makes it where the app writes things down.
///
/// Each entry point calls this before [`run`], because each knows where its
/// console is: a desktop has a standard error, a phone has logcat, and that
/// is what arrives here as `extra`. Everything after it - the engine's
/// warnings, a panic, the lines below - is written down in
/// `<app data>/logs/` as well as said out loud. See `concat_host::logs`.
pub fn open_logging(extra: Option<Box<dyn log::Log>>) {
    concat_host::crash::catch();
    concat_host::logs::catch_panics();
    let opened = match concat_host::AppDirs::locate() {
        Ok(dirs) => concat_host::logs::open(&dirs, extra).map(|_| ()),
        // No directory at all: the facade still has to lead somewhere, or
        // every line disappears silently rather than loudly.
        Err(error) => concat_host::logs::open_console(extra).and(Err(error)),
    };
    if let Err(error) = opened {
        log::warn!(
            "log: wanted a file for this run's log and there is none: {error}; it goes to the console only"
        );
    }
    // The launch, timed from here to the window's first publish.
    if let Ok(mut slot) = STARTING.lock() {
        *slot = Some(concat_log::op!("start"));
    }
}

/// The launch being timed: opened with the log, done when the window is
/// first published. A launch that fails before that leaves it unfinished,
/// which its line says.
static STARTING: std::sync::Mutex<Option<concat_log::Op>> = std::sync::Mutex::new(None);

/// Whether a way out of the run has said so; see [`closing`].
static CLOSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Says, once, how this run is ending: `close: by Quit`. The first road
/// out to say wins and the rest are detail, since one quit passes through
/// several of them; a close the project's save refused takes the word back
/// (see [`close_window`]), so the next try says itself again.
pub(crate) fn closing(how: &str) {
    if CLOSING.swap(true, std::sync::atomic::Ordering::Relaxed) {
        log::debug!("close: {how}");
    } else {
        log::info!("close: {how}");
    }
}

/// Says why the window could not start, somewhere the user will see it.
///
/// [`run`] returns its failure, and a desktop binary's `main` returns that
/// to the runtime, which prints it on standard error and exits 1 - exactly
/// what a packaged GUI build has no console for. Each entry point calls
/// this on the error before letting it go, so the reason is in the log and
/// in a dialog, not only in a console that was never there.
/// https://github.com/jub0t/Concat/issues/135
pub fn report_startup_failure(error: &slint::PlatformError) {
    let error = error.to_string();
    // "could not start" right after the topic: the smoke scripts look for it.
    log::error!("start: could not start the window: {error}; Concat says so in a dialog and quits");
    platform::report_startup_failure(&error);
}

/// Builds the window, binds it to the engine, and runs it until it closes.
pub fn run() -> Result<(), slint::PlatformError> {
    run_with_project(None)
}

/// Builds the window and opens a project directory before its first frame.
///
/// Relative paths are resolved against the launcher's working directory. An
/// unreadable project leaves the launch screen open with the usual error notice.
/// Each invocation creates its own window; this does not control another instance.
pub fn run_with_project(project: Option<std::path::PathBuf>) -> Result<(), slint::PlatformError> {
    start(project, Smoke::No)
}

/// Starts the way [`run`] does, as far as the window's first publish, and
/// exits the process with status 0 there instead of entering the event
/// loop, so nothing is shown and nobody has to close anything.
///
/// For CI: a smoke run goes through everything a launch on a fresh machine
/// does - the GPU, the engine's services, the window's component, the
/// studio and its packages, every model handed to the window - and fails
/// the way a launch would, with the reason in the log and an `Err` here.
/// No project is opened, so the recents list is not touched; the
/// preferences are read, and a log file written, as on any launch.
pub fn smoke() -> Result<(), slint::PlatformError> {
    start(None, Smoke::Start)
}

/// Starts the way [`run`] does and then exports a project of `clip`, made
/// and exported by the messages the launch screen, the media bin and the
/// Export sheet send, from inside the window's event loop; the process
/// exits 0 once the file is written and 1 with the reason in the log when
/// it is not. For CI, where a launch-only run never reaches an export: an
/// export that froze the window on every phone shipped twice (#747).
pub fn smoke_export(clip: std::path::PathBuf) -> Result<(), slint::PlatformError> {
    start(None, Smoke::Export(clip))
}

/// Which of CI's runs a launch is, if any.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Smoke {
    /// A person's launch.
    No,
    /// [`smoke`]: as far as the first frame.
    Start,
    /// [`smoke_export`]: a project of this clip, exported.
    Export(std::path::PathBuf),
}

/// Runs one way out of the open project, in the order that keeps the work
/// safe: `close` writes the project and lets its session go, and `leave` -
/// hiding the window, quitting the loop, starting a replacement build - runs
/// only when that write landed.
///
/// Every path out goes through this: the title bar's X, the system's close
/// request, File › Close Window and a version switch. Before it existed, a
/// save that failed still hid the window and quit, taking whatever the
/// project held with it; a failure here leaves the session, its running jobs
/// and the window exactly as they were, and returns the reason.
pub(crate) fn close_window(
    close: impl FnOnce() -> Result<(), String>,
    leave: impl FnOnce(),
) -> Result<(), String> {
    let result = close();
    if result.is_ok() {
        leave();
    } else {
        // Not closing after all: the next way out says itself.
        CLOSING.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    result
}

/// [`run_with_project`], or [`smoke`] when `smoke` is set.
/// The frames the caches keep between them once the app has gone quiet:
/// a few seconds of scrubbing around where the monitor is, at its size.
const IDLE_FRAMES: usize = 96 * 1024 * 1024;

/// How long one callback may hold the window's thread before the log says
/// so: past about six frames a drag or a click is felt to stick.
const SLOW_CALLBACK: std::time::Duration = std::time::Duration::from_millis(100);

/// How long the window's thread may go without ticking before the log says
/// it stalled: a drag that sticks for a quarter of a second is a bug to
/// the person dragging.
const STALL: std::time::Duration = std::time::Duration::from_millis(250);

/// A callback's body as a short name for the log: its first statement,
/// whitespace folded, at most 80 characters - enough to find it by.
fn callback_name(body: &str) -> String {
    let folded: String = body
        .trim_start_matches('{')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let first = folded.split(';').next().unwrap_or(&folded).trim();
    first.chars().take(80).collect()
}

/// Watches the window's thread from another: a timer on the window's
/// thread ticks every 50 ms, and a thread of its own logs every stretch of
/// [`STALL`] or more without a tick, once it is over - a stall in a timer,
/// in a background job's arrival or in drawing, which no callback's own
/// timing sees. Returns the timer, which must be kept for the watch to run.
fn watch_window_thread() -> slint::Timer {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    let started = std::time::Instant::now();
    let ticked = Arc::new(AtomicU64::new(0));
    let tick = slint::Timer::default();
    {
        let ticked = Arc::clone(&ticked);
        tick.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(50),
            move || ticked.store(started.elapsed().as_millis() as u64, Ordering::Relaxed),
        );
    }
    let _ = std::thread::Builder::new()
        .name("concat window watch".into())
        .spawn(move || {
            let mut stalled_since: Option<u64> = None;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let now = started.elapsed().as_millis() as u64;
                let last = ticked.load(Ordering::Relaxed);
                // Not before the first tick: the window is still opening.
                if last == 0 {
                    continue;
                }
                if now.saturating_sub(last) >= STALL.as_millis() as u64 {
                    stalled_since.get_or_insert(last);
                } else if let Some(from) = stalled_since.take() {
                    log::warn!(
                        "window: the window's thread stalled for {} ms",
                        last.saturating_sub(from)
                    );
                }
            }
        });
    tick
}

fn start(project: Option<std::path::PathBuf>, smoke: Smoke) -> Result<(), slint::PlatformError> {
    // What Import and a finished export reach on an iPhone. Android's own
    // crate installs its; iOS runs this crate's binary, so it is here.
    // https://github.com/jub0t/Concat/issues/332
    #[cfg(target_os = "ios")]
    ios::install();

    // The interface scale: a percent of the display's own, applied once
    // the window is up and kept through moves between monitors; see
    // `platform::apply_ui_scale`. https://github.com/jub0t/Concat/issues/320
    if let Ok(dirs) = concat_host::AppDirs::locate() {
        let percent = prefs::Preferences::load(&dirs)
            .ui_scale
            .filter(|percent| prefs::UI_SCALES.contains(percent));
        platform::set_ui_scale(percent);
    }

    // Not for a smoke run: it exits through `leave`, past the mark's drop,
    // and the mark it left put the next real launch in software for nothing.
    let (startup_mark, safe) = if smoke == Smoke::No {
        safe_start()
    } else {
        (None, false)
    };

    // The shell doesn't exist yet - it needs the window the backend is about
    // to help create - but `Shell::with` is a no-op until `Shell::install`
    // runs, and by the time an OS drop can actually happen, it has. Import
    // goes through the same `Studio::import` the Import menu uses, so a
    // dropped file gets the same probe, the same failure notice, and the
    // same "no project open yet" no-op that a picked one does.
    let gpu = platform::select_backend(
        |paths| {
            Shell::with(|shell, app| {
                {
                    let mut studio = shell.studio.borrow_mut();
                    // Sound files dropped while the library shows its
                    // Audio page go into the user's own sounds, as its
                    // Import would take them; anything else, or the page
                    // not up, into the project's bin.
                    let to_library = studio.sounds.shown
                        && !paths.is_empty()
                        && paths.iter().all(|path| concat_host::sounds::is_sound(path));
                    if studio.on_start {
                        // On the launch screen there is no project to
                        // import into: a dropped project opens, and media
                        // starts one.
                        studio.handle(Msg::Start(StartMsg::Dropped(paths)));
                    } else if to_library {
                        studio.handle(Msg::Sounds(SoundsMsg::Import(paths)));
                    } else {
                        studio.handle(Msg::Media(MediaMsg::Import(paths)));
                    }
                }
                shell.studio.borrow_mut().refresh_art();
                shell.studio.borrow().publish(&app, &shell.models);
            });
        },
        // A press anywhere but the field being typed into takes the focus
        // back, the way a browser does; the field commits on the way out.
        // See the handler in platform.rs for why this is a raw event and
        // not a TouchArea.
        || Shell::with(|_, app| app.invoke_blur()),
        // Back at the front, after Explorer or Finder: a file moved out
        // from under an open project is noticed here, and the relink
        // dialog opens on it. See `Studio::check_missing_media`.
        || {
            Shell::with(|shell, app| {
                let changed = shell.studio.borrow_mut().check_missing_media();
                if changed {
                    shell.studio.borrow().publish(&app, &shell.models);
                }
            });
        },
        // The loop ending. On a Mac, ⌘Q and the Dock's Quit end it inside
        // the system's terminate, past every close road, and `run` never
        // returns: the project is saved here or not at all. Every other way
        // out has released the session by now, so this does nothing there.
        // https://github.com/jub0t/Concat/issues/437
        || {
            let terminating = std::cell::Cell::new(false);
            // Whether the studio was free to borrow: `stop_exports` borrows it.
            let free = std::cell::Cell::new(false);
            Shell::with(|shell, _| {
                let Ok(mut studio) = shell.studio.try_borrow_mut() else {
                    closing("by Quit");
                    log::warn!(
                        "close: wanted to save the project before quitting, but an edit was under way; it was not saved"
                    );
                    return;
                };
                free.set(true);
                if studio.session.is_some() {
                    closing("by Quit");
                    terminating.set(true);
                    if let Err(error) = studio.close_project() {
                        log::error!(
                            "close: saving {} before quitting failed: {error}; Concat quits without it",
                            studio.project_name
                        );
                    }
                }
            });
            // What `run` returning would have done next, had it returned.
            if terminating.get() || (cfg!(target_os = "macos") && free.get()) {
                stop_exports();
            }
            // On a Mac the process ends here, by every road. Past this
            // hook, ⌘Q's terminate calls `exit`, and `exit` runs the C++
            // libraries' static destructors under the threads still
            // running: whisper's, with a model loaded since the first
            // caption, asserts its Metal buffers were all freed and aborts
            // ("concat quit unexpectedly"). See `leave`.
            #[cfg(target_os = "macos")]
            {
                closing("by Quit");
                log::debug!("close: event loop exiting; leaving");
                leave(0);
            }
        },
    )?;

    let host = match Host::start(gpu) {
        Ok(host) => host,
        Err(error) => {
            log::error!("start: the engine could not start: {error}; the window does not open");
            return Err(slint::PlatformError::Other(error));
        }
    };

    // The base fonts, so the preset cards can be drawn in them.
    fonts::register();
    let app = App::new()?;
    app.set_macos(platform::MACOS);
    // A phone wears the phone shell - see ui/phone/ - and its lanes keep
    // the playhead at their middle; the strip and the dock are the desk's.
    let phone = platform::phone();
    app.set_phone(phone);
    // The launch screen's version line, and whether its drop zone is
    // offered: a drag in from the system is a desk's (see platform.rs).
    app.set_app_version(env!("CARGO_PKG_VERSION").into());
    app.set_can_drop(cfg!(not(target_os = "ios")));
    app.set_capcut(concat_host::capcut::drafts_folder().is_some());

    // The user's own packages - imported looks, and any effect folder they
    // or the community wrote - sit beside the built-ins from the first
    // frame. One that will not load is skipped, and its reason is the
    // first thing the window says.
    let mut studio = Studio::new(host);
    studio.set_phone(phone);
    if safe {
        studio.notify(&i18n::t("start.safeMode"), false);
    } else if platform::no_graphics_driver() {
        // The machine's own state, not a choice: what makes Concat slow
        // here, and what fixes it, said once.
        studio.notify(&i18n::t("start.noGraphicsDriver"), false);
    }
    studio.reload_packages(false);
    studio.watch_packages();
    let dark = studio.prefs.dark.unwrap_or(true);
    app.global::<Theme>().set_dark(dark);
    motion_tiles::install(&app);
    // Windows puts a dialog's OK before its Cancel; macOS and Linux after.
    app.global::<Theme>().set_ok_first(cfg!(windows));
    // The accent is remembered by name and the names live on the Theme
    // global, so the index is looked up there rather than kept in Rust too.
    // A remembered hex is a colour picked by hand, which is the slot past
    // the names.
    {
        let theme = app.global::<Theme>();
        let names = theme.get_accent_names();
        let count = slint::Model::row_count(&names);
        match studio.prefs.custom_accent().and_then(format::parse_colour) {
            Some(colour) => {
                theme.set_accent_custom(colour);
                theme.set_accent_choice(count as i32);
            }
            None => {
                let index = studio
                    .prefs
                    .accent_index(slint::Model::iter(&names).map(|name| name.to_string()));
                theme.set_accent_choice(index as i32);
            }
        }
    }
    // The playhead is remembered the accent's way: an accent's name, worn
    // as each palette has it, or a picked colour's hex. None remembered,
    // or a name no longer on the list, is Lime, the palette's own.
    {
        let theme = app.global::<Theme>();
        let names = theme.get_accent_names();
        let count = slint::Model::row_count(&names);
        let remembered = studio.prefs.playhead.as_deref().map(str::trim);
        match remembered
            .filter(|text| text.starts_with('#'))
            .and_then(format::parse_colour)
        {
            Some(colour) => {
                theme.set_playhead_custom(colour);
                theme.set_playhead_choice(count as i32);
            }
            None => {
                let index = remembered
                    .and_then(|wanted| {
                        slint::Model::iter(&names).position(|name| {
                            prefs::Preferences::accent_id(&name) == wanted.to_lowercase()
                        })
                    })
                    .unwrap_or(0);
                theme.set_playhead_choice(index as i32);
            }
        }
    }
    // The interface scale: the row on Settings > Appearance reads the index
    // off the Theme global, and the window was already made at the scale the
    // environment asked for above, so this only lines the two up.
    // https://github.com/jub0t/Concat/issues/320
    app.global::<Theme>()
        .set_ui_scale(studio.prefs.scale_index() as i32);

    // The window at the size the last session left it, maximised if it
    // was, while Settings > General remembers the layout. A size too big
    // for this screen is maximised by `platform::fit_to_screen`.
    if !phone
        && let Some(layout) = studio
            .prefs
            .layout
            .as_ref()
            .filter(|_| studio.prefs.remembers_layout())
    {
        if let (Some(width), Some(height)) = (layout.width, layout.height)
            && width.is_finite()
            && height.is_finite()
        {
            app.window()
                .set_size(slint::LogicalSize::new(width.max(900.0), height.max(560.0)));
        }
        if layout.maximized {
            app.window().set_maximized(true);
        }
    }

    let shell = Rc::new(Shell {
        app: app.as_weak(),
        studio: RefCell::new(studio),
        models: Models::new(),
    });
    Shell::install(shell.clone());

    // The machine's fonts, for the Text inspector's picker. Read on a
    // worker: on a machine with a few thousand faces it is a moment, and
    // the window should not open a moment late for a list nobody is
    // looking at yet.
    host::spawn(
        || concat_text::Fonts::new().families(),
        |studio, _, _, families| studio.system_fonts_known(families),
    );

    // Which codecs can be written here, and which by the chip: a phone
    // finds out only by opening its encoders, two seconds or so on some,
    // and the export sheet asked on the window's first publish, before
    // the window answered a touch. Asked on a worker; the sheet offers
    // what needs no asking meanwhile (H.264, and a desktop's software
    // encoders), and the publish after this lands brings the rest.
    // And asked by a helper, this program started again, where the machine
    // can start one: opening a chip's encoder runs its driver, and a
    // driver that crashes there used to close the editor at launch. What
    // the helper found is remembered here, and the asking after it opens
    // nothing. Where no helper starts or speaks - a phone, a sandbox that
    // forbids it - the encoders are asked here, as they were.
    host::spawn_long(
        || {
            #[cfg(not(target_os = "ios"))]
            if let Ok(program) = std::env::current_exe()
                && let Err(why) =
                    concat_media::encode::apart::ask(&program, &[concat_media::encode::apart::FLAG])
            {
                log::warn!("export: the encoder helper was no use ({why}); asking here");
            }
            concat_media::encode::probe_encoders();
        },
        |_, _, _, ()| {},
    );

    // Handed over once, here, and never replaced: a fresh model is a reset,
    // and a reset rebuilds every row that hangs off it.
    {
        let editor = app.global::<Editor>();
        let models = &shell.models;
        editor.set_timeline_tabs(ModelRc::from(models.tabs.clone()));
        editor.set_tracks(ModelRc::from(models.tracks.clone()));
        editor.set_clips(ModelRc::from(models.clips.clone()));
        editor.set_stage_items(ModelRc::from(models.stage.clone()));
        editor.set_stage_guides(ModelRc::from(models.guides.clone()));
        editor.set_media(ModelRc::from(models.media.clone()));
        editor.set_frame_cards(ModelRc::from(models.frame_cards.clone()));
        editor.set_video_effects(ModelRc::from(models.video_effects.clone()));
        editor.set_audio_effects(ModelRc::from(models.audio_effects.clone()));
        editor.set_catalogue_effects(ModelRc::from(models.catalogue_effects.clone()));
        editor.set_catalogue_filters(ModelRc::from(models.catalogue_filters.clone()));
        editor.set_catalogue_luts(ModelRc::from(models.catalogue_luts.clone()));
        editor.set_catalogue_audio(ModelRc::from(models.catalogue_audio.clone()));
        editor.set_catalogue_audio_library(ModelRc::from(models.catalogue_audio_library.clone()));
        editor.set_catalogue_transitions(ModelRc::from(models.catalogue_transitions.clone()));
        editor.set_effect_groups(ModelRc::from(models.effect_groups.clone()));
        editor.set_filter_groups(ModelRc::from(models.filter_groups.clone()));
        editor.set_audio_groups(ModelRc::from(models.audio_groups.clone()));
        editor.set_transition_groups(ModelRc::from(models.transition_groups.clone()));
        editor.set_applied_visual(ModelRc::from(models.applied_visual.clone()));
        editor.set_applied_audio(ModelRc::from(models.applied_audio.clone()));
        editor.set_visual_params(ModelRc::from(models.visual_params.clone()));
        editor.set_transition_knobs(ModelRc::from(models.transition_knobs.clone()));
        editor.set_transition_choices(ModelRc::from(models.transition_choices.clone()));
        editor.set_audio_params(ModelRc::from(models.audio_params.clone()));
        editor.set_adjust_params(ModelRc::from(models.adjust_params.clone()));
        editor.set_adjust_wheels(ModelRc::from(models.adjust_wheels.clone()));
        editor.set_adjust_curves(ModelRc::from(models.adjust_curves.clone()));
        editor.set_visual_wheels(ModelRc::from(models.visual_wheels.clone()));
        editor.set_visual_curves(ModelRc::from(models.visual_curves.clone()));
        editor.set_visual_colours(ModelRc::from(models.visual_colours.clone()));
        editor.set_visual_choices(ModelRc::from(models.visual_choices.clone()));
        app.global::<Keyframes>()
            .set_rows(ModelRc::from(models.key_rows.clone()));
        app.global::<KeyEditor>()
            .set_rows(ModelRc::from(models.key_editor_rows.clone()));
        let ramp = app.global::<SpeedRamp>();
        ramp.set_points(ModelRc::from(models.ramp_points.clone()));
        ramp.set_selected(ModelRc::from(models.curve_selected.clone()));
        ramp.set_preset_names(ModelRc::from(models.preset_labels.clone()));
        editor.set_key_marks(ModelRc::from(models.key_marks.clone()));
        app.global::<Library>()
            .set_views(ModelRc::from(models.library_views.clone()));
        editor.set_menu_items(ModelRc::from(models.menu.clone()));
        app.set_caption_models(ModelRc::from(models.caption_models.clone()));
        app.set_caption_languages(ModelRc::from(models.caption_languages.clone()));
        editor.set_caption_models(ModelRc::from(models.caption_models.clone()));
        editor.set_caption_languages(ModelRc::from(models.caption_languages.clone()));
        app.global::<Speech>()
            .set_models(ModelRc::from(models.speech_models.clone()));
        app.global::<Speech>()
            .set_model_details(ModelRc::from(models.speech_model_details.clone()));
        app.global::<Speech>()
            .set_voices(ModelRc::from(models.speakers.clone()));
        app.global::<Speech>()
            .set_voice_details(ModelRc::from(models.speaker_details.clone()));
        app.global::<Speech>()
            .set_voice_avatars(ModelRc::from(models.speaker_avatars.clone()));
        app.global::<Speech>()
            .set_samples(ModelRc::from(models.speech_samples.clone()));
        app.global::<Speech>()
            .set_sample_waves(ModelRc::from(models.speech_sample_waves.clone()));
        app.global::<Speech>()
            .set_sample_details(ModelRc::from(models.speech_sample_details.clone()));
        app.global::<Sounds>()
            .set_mine(ModelRc::from(models.sounds_mine.clone()));
        app.global::<Sounds>()
            .set_voices_saved(ModelRc::from(models.voices_saved.clone()));
        app.global::<Sounds>()
            .set_concat(ModelRc::from(models.sounds_concat.clone()));
        app.global::<Sounds>()
            .set_voices_builtin(ModelRc::from(models.voices_builtin.clone()));
        app.global::<Sounds>()
            .set_styles(ModelRc::from(models.voice_styles.clone()));
        app.set_voiceover_devices(ModelRc::from(models.voiceover_devices.clone()));
        app.set_app_menu_items(ModelRc::from(models.bar.clone()));
        app.set_transcribers(ModelRc::from(models.transcribers.clone()));
        app.set_voices(ModelRc::from(models.voices.clone()));
        app.set_versions(ModelRc::from(models.versions.clone()));
        app.set_version_details(ModelRc::from(models.version_details.clone()));
        editor.set_seats(ModelRc::from(models.seats.clone()));
        editor.set_dividers(ModelRc::from(models.dividers.clone()));
        app.set_recents(ModelRc::from(models.recents.clone()));
        editor.set_text_presets(ModelRc::from(models.text_presets.clone()));
        editor.set_style_presets(ModelRc::from(models.style_presets.clone()));
        editor.set_language_presets(ModelRc::from(models.language_presets.clone()));
        editor.set_font_families(ModelRc::from(models.font_families.clone()));
        app.global::<FontSearch>()
            .set_matches(ModelRc::from(models.font_matches.clone()));
        app.global::<crate::ui::CaptionStyles>()
            .set_matches(ModelRc::from(models.caption_styles.clone()));
    }

    // Settings > About's block, gathered once: nothing in it changes while
    // the process runs.
    let facts = sysinfo::system_facts();
    app.set_system_report(
        facts
            .iter()
            .map(|(label, value)| format!("{label}: {value}"))
            .collect::<Vec<_>>()
            .join("\n")
            .into(),
    );
    app.set_system_facts(ModelRc::from(Rc::new(VecModel::from(
        facts
            .into_iter()
            .map(|(label, value)| SystemFactData {
                label: label.into(),
                value: value.into(),
            })
            .collect::<Vec<_>>(),
    ))));

    // The ladders' labels, handed over once; the index the form reports back
    // is what carries the meaning. The shapes carry their ratio as well,
    // because the form draws each one as a box of its own proportions and
    // a label is a string Slint cannot do arithmetic with.
    app.set_start_aspects(ModelRc::from(Rc::new(VecModel::from(
        ASPECTS
            .iter()
            .map(|(label, w, h)| ChipOption {
                label: SharedString::from(*label),
                ratio: *w as f32 / *h as f32,
            })
            .collect::<Vec<_>>(),
    ))));
    // A size and a rate are words and nothing else, so their chips carry no
    // shape: a zero ratio is what the form draws nothing for.
    app.set_start_sizes(ModelRc::from(Rc::new(VecModel::from(
        SIZES
            .iter()
            .map(|(label, _)| ChipOption {
                label: SharedString::from(*label),
                ratio: 0.0,
            })
            .collect::<Vec<_>>(),
    ))));
    app.set_start_rates(ModelRc::from(Rc::new(VecModel::from(
        RATES
            .iter()
            .map(|(label, _, _)| ChipOption {
                label: SharedString::from(*label),
                ratio: 0.0,
            })
            .collect::<Vec<_>>(),
    ))));
    app.set_languages(ModelRc::from(Rc::new(VecModel::from(
        shell
            .studio
            .borrow()
            .languages
            .iter()
            .map(|language| SharedString::from(language.name.as_str()))
            .collect::<Vec<_>>(),
    ))));

    // The interface's words. Every `I18n.t` in the tree asks here by its
    // key; the answer is the active locale's line, else the English. See
    // i18n.rs.
    {
        let words = app.global::<I18n>();
        words.on_lookup(|_, key| i18n::t(&key).into());
        words.on_lookup1(|_, key, a| i18n::tf(&key, &[&a]).into());
        words.on_lookup2(|_, key, a, b| i18n::tf(&key, &[&a, &b]).into());
        // Uppercased here rather than in the tree: Slint has no text
        // transform, and casing is the language's rule and not the
        // interface's to guess at.
        words.on_lookup_upper(|_, key| i18n::t(&key).to_uppercase().into());
        words.set_lang(i18n::current().into());
    }

    // The strip's drag region and double-click. Only the platform's window
    // can do either; the scene graph forwards the gestures here.
    app.on_titlebar_begin_drag({
        let weak = app.as_weak();
        move || {
            if let Some(app) = weak.upgrade() {
                platform::begin_drag(app.window());
            }
        }
    });
    app.on_titlebar_toggle_maximize({
        let weak = app.as_weak();
        move || {
            if let Some(app) = weak.upgrade() {
                platform::toggle_maximize(app.window());
                app.set_window_maximized(platform::is_maximized(app.window()));
            }
        }
    });
    // The strip's own window buttons, on the platforms whose decorations
    // were taken off. Close goes the way the File menu's Close does - the
    // project is shut first, so an autosave in flight is not orphaned.
    app.on_titlebar_minimize({
        let weak = app.as_weak();
        move || {
            if let Some(app) = weak.upgrade() {
                platform::minimize(app.window());
            }
        }
    });
    app.on_titlebar_close(|| {
        closing("by the window's close button");
        Shell::with(|shell, app| {
            shell.studio.borrow_mut().save_layout(app.window());
            let outcome = close_window(
                || shell.studio.borrow_mut().close_project(),
                || {
                    log::debug!("close: project closed, hiding window");
                    app.window().hide().ok();
                    slint::quit_event_loop().ok();
                    log::debug!("close: quit_event_loop called");
                },
            );
            if let Err(error) = outcome {
                // The save failed and `close_project` left the session
                // open, so the window stays up. Its notice is published
                // here or nobody would see it.
                log::debug!("close: not closing, project could not be saved: {error}");
                shell.studio.borrow_mut().offer_quit_without_saving(error);
                shell.studio.borrow_mut().refresh_art();
                shell.studio.borrow().publish(&app, &shell.models);
            }
        });
    });
    // System-driven close (Alt+F4, taskbar close): the same road out, and
    // refused the same way when the project cannot be saved.
    app.window().on_close_requested(|| {
        closing("by the system");
        let saved = std::cell::Cell::new(true);
        Shell::with(|shell, app| {
            shell.studio.borrow_mut().save_layout(app.window());
            let outcome = close_window(
                || shell.studio.borrow_mut().close_project(),
                || {
                    slint::quit_event_loop().ok();
                },
            );
            if let Err(error) = outcome {
                saved.set(false);
                log::debug!("close: not closing, project could not be saved: {error}");
                shell.studio.borrow_mut().offer_quit_without_saving(error);
                shell.studio.borrow_mut().refresh_art();
                shell.studio.borrow().publish(&app, &shell.models);
            }
        });
        if saved.get() {
            slint::CloseRequestResponse::HideWindow
        } else {
            slint::CloseRequestResponse::KeepWindowShown
        }
    });
    // Maximised or not is read back on every resize rather than tracked:
    // the platform can maximise the window without us - a drag to the top
    // edge, Win+Up - and the size changing is the one signal every such
    // route has in common.
    app.on_window_resized({
        let weak = app.as_weak();
        move || {
            if let Some(app) = weak.upgrade() {
                let maximized = platform::is_maximized(app.window());
                if app.get_window_maximized() != maximized {
                    app.set_window_maximized(maximized);
                }
            }
        }
    });
    app.set_own_window_buttons(platform::OWN_WINDOW_BUTTONS);

    // Mutate, then republish. Every handler is one of these three: the whole
    // window, the lanes alone (for the handlers a pointer drives directly,
    // which arrive as a stream), or the dock alone (a gutter drag).
    //
    // The body runs in a closure of its own, so a `return` in it ends the
    // handler and not the republish after it. Pasted in bare, an early
    // return skipped the publish and left the window showing the state from
    // before until the next event republished it: Generate captions from a
    // clip's menu opened the sheet only at the next click (#433).
    // Every callback from the window is timed, its three parts apart: one
    // that holds the window's thread past `SLOW_CALLBACK` is said in the
    // log by its first words, so a window that "froze for a moment" is a
    // line naming what it was doing, and not an impression. See also
    // `watch_window_thread` for a stall outside any callback.
    macro_rules! handler {
        ($publish:ident, |$state:ident $(, $arg:ident : $ty:ty)*| $body:block) => {{
            move |$($arg : $ty),*| {
                Shell::with(|shell, app| {
                    let began = std::time::Instant::now();
                    {
                        let mut $state = shell.studio.borrow_mut();
                        #[allow(clippy::redundant_closure_call)]
                        (|| $body)();
                    }
                    let handled = began.elapsed();
                    shell.studio.borrow_mut().refresh_art();
                    let refreshed = began.elapsed();
                    shell.studio.borrow().$publish(&app, &shell.models);
                    let total = began.elapsed();
                    if total >= SLOW_CALLBACK {
                        log::warn!(
                            "window: {} held the window's thread {} - {} handling, {} art, {} publishing",
                            callback_name(stringify!($body)),
                            concat_log::span(total),
                            concat_log::span(handled),
                            concat_log::span(refreshed - handled),
                            concat_log::span(total - refreshed),
                        );
                    }
                });
            }
        }};
    }
    macro_rules! on_window {
        ($($handler:tt)*) => { handler!(publish, $($handler)*) };
    }
    macro_rules! on_lanes {
        ($($handler:tt)*) => { handler!(publish_lanes, $($handler)*) };
    }
    // A dock change is remembered for the next launch, too.
    macro_rules! on_dock {
        ($($handler:tt)*) => { handler!(publish_dock_remembered, $($handler)*) };
    }

    let editor = app.global::<Editor>();

    // ── the launch screen ──
    app.on_start_compose(on_window!(|state| {
        state.handle(Msg::Start(StartMsg::Compose));
    }));
    app.on_start_threads(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::Open));
    }));
    app.on_threads_closed(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::Close));
    }));
    app.on_threads_url_edited(on_window!(|state, url: SharedString| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::UrlEdited(
            url.to_string(),
        )));
    }));
    app.on_threads_extract(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::Extract));
    }));
    app.on_threads_select_frame(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::SelectFrame(index)));
    }));
    app.on_threads_frame_author_edited(on_window!(|state, author: SharedString| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::FrameAuthorEdited(author.to_string()),
        ));
    }));
    app.on_threads_frame_text_edited(on_window!(|state, text: SharedString| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::FrameTextEdited(
            text.to_string(),
        )));
    }));
    app.on_threads_frame_spoken_text_edited(move |spoken: SharedString| {
        Shell::with(|shell, app| {
            let mut state = shell.studio.borrow_mut();
            let had_error = !state.threads.error.is_empty();
            let had_voice = state
                .threads
                .voiceovers
                .get(state.threads.selected)
                .is_some_and(Option::is_some);
            state.handle(Msg::Threads(
                panes::threads::ThreadsMsg::FrameSpokenTextEdited(spoken.to_string()),
            ));
            let has_error = !state.threads.error.is_empty();
            let has_voice = state
                .threads
                .voiceovers
                .get(state.threads.selected)
                .is_some_and(Option::is_some);
            if had_error != has_error || had_voice != has_voice {
                app.set_threads(state.threads.data());
            }
        });
    });
    app.on_threads_regenerate_scene_voice(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::RegenerateSceneVoice(index),
        ));
    }));
    app.on_threads_move_frame_up(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::MoveFrameUp(index)));
    }));
    app.on_threads_move_frame_down(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::MoveFrameDown(
            index,
        )));
    }));
    app.on_threads_remove_frame(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::RemoveFrame(index)));
    }));
    app.on_threads_add_custom_frame(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::AddCustomFrame));
    }));
    app.on_threads_add_next_comment(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::AddNextComment));
    }));
    app.on_threads_reset_frames(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::ResetFrames));
    }));
    app.on_threads_sort_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::SortChanged(index)));
    }));
    app.on_threads_card_theme_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::CardThemeChanged(index),
        ));
    }));
    app.on_threads_tts_engine_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::TtsEngineChanged(index),
        ));
    }));
    app.on_threads_choose_ref_audio(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::ChooseRefAudio));
    }));
    app.on_threads_remove_ref_audio(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::RemoveRefAudio));
    }));
    app.on_threads_voice_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::VoiceChanged(
            index,
        )));
    }));
    app.on_threads_voice_rate_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::VoiceRateChanged(index),
        ));
    }));
    app.on_threads_karaoke_style_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::KaraokeStyleChanged(index),
        ));
    }));
    app.on_threads_generate_voiceovers(on_window!(|state| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::GenerateVoiceovers,
        ));
    }));
    app.on_threads_preview_scene_voice(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::PreviewSceneVoice(index),
        ));
    }));
    app.on_threads_choose_scene_meme(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::ChooseSceneMeme(index),
        ));
    }));
    app.on_threads_remove_scene_meme(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::RemoveSceneMeme(index),
        ));
    }));
    app.on_threads_apply_meme_to_all(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::ApplyMemeToAll(index),
        ));
    }));
    app.on_threads_scene_sfx_preset_changed(on_window!(|state, index: i32, preset: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::SceneSfxPresetChanged(index, preset),
        ));
    }));
    app.on_threads_choose_scene_sfx(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::ChooseSceneSfx(index),
        ));
    }));
    app.on_threads_remove_scene_sfx(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::RemoveSceneSfx(index),
        ));
    }));
    app.on_threads_preview_scene_sfx(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::PreviewSceneSfx(index),
        ));
    }));
    app.on_threads_choose_bg_video(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::ChooseBgVideo));
    }));
    app.on_threads_choose_bg_pool(on_window!(|state| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::ChooseBgPoolFolder,
        ));
    }));
    app.on_threads_remove_bg_video(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::RemoveBgVideo));
    }));
    app.on_threads_bgm_preset_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::BgmPresetChanged(index),
        ));
    }));
    app.on_threads_choose_bgm_file(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::ChooseBgmFile));
    }));
    app.on_threads_bgm_volume_changed(on_window!(|state, volume: f32| {
        state.handle(Msg::Threads(
            panes::threads::ThreadsMsg::BgmVolumeChanged(volume),
        ));
    }));
    app.on_threads_preview_bgm(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::PreviewBgm));
    }));
    app.on_threads_create_project(on_window!(|state| {
        state.handle(Msg::Threads(panes::threads::ThreadsMsg::CreateProject));
    }));
    app.on_start_dismiss(on_window!(|state| {
        state.handle(Msg::Start(StartMsg::Dismiss));
    }));
    app.on_start_name_edited(on_window!(|state, name: SharedString| {
        state.handle(Msg::Start(StartMsg::NameEdited(name.to_string())));
    }));
    app.on_start_location_edited(on_window!(|state, path: SharedString| {
        state.handle(Msg::Start(StartMsg::LocationEdited(path.to_string())));
    }));
    app.on_start_aspect_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Start(StartMsg::AspectChanged(index)));
    }));
    app.on_start_size_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Start(StartMsg::SizeChanged(index)));
    }));
    app.on_start_custom_width_edited(on_window!(|state, width: f32| {
        state.handle(Msg::Start(StartMsg::CustomWidth(width)));
    }));
    app.on_start_custom_height_edited(on_window!(|state, height: f32| {
        state.handle(Msg::Start(StartMsg::CustomHeight(height)));
    }));
    app.on_start_custom_fps_edited(on_window!(|state, fps: f32| {
        state.handle(Msg::Start(StartMsg::CustomFps(fps)));
    }));
    app.on_start_rate_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Start(StartMsg::RateChanged(index)));
    }));
    app.on_start_dismiss_error(on_window!(|state| {
        state.handle(Msg::Start(StartMsg::DismissError));
    }));
    app.on_start_browse(on_window!(|state| {
        state.handle(Msg::Start(StartMsg::Browse));
    }));
    app.on_start_canvas_changed(on_window!(|state, colour: slint::Color| {
        state.handle(Msg::Start(StartMsg::CanvasChanged([
            colour.red(),
            colour.green(),
            colour.blue(),
            colour.alpha(),
        ])));
    }));
    app.on_start_create(on_window!(|state| {
        state.handle(Msg::Start(StartMsg::Create));
    }));
    app.on_start_open(on_window!(|state| {
        state.handle(Msg::Start(StartMsg::Open));
    }));
    app.on_start_import_capcut(on_window!(|state| {
        state.handle(Msg::Start(StartMsg::ImportCapcut));
    }));
    app.on_start_open_recent(on_window!(|state, path: SharedString| {
        state.handle(Msg::Start(StartMsg::OpenRecent(path.to_string())));
    }));
    app.on_start_forget_recent(on_window!(|state, path: SharedString| {
        state.handle(Msg::Start(StartMsg::ForgetRecent(path.to_string())));
    }));
    app.on_start_reveal_recent(on_window!(|state, path: SharedString| {
        state.handle(Msg::Start(StartMsg::RevealRecent(path.to_string())));
    }));
    app.on_start_search_edited(on_window!(|state, query: SharedString| {
        state.handle(Msg::Start(StartMsg::SearchEdited(query.to_string())));
    }));
    app.on_start_sort_changed(on_window!(|state, sort: i32| {
        state.handle(Msg::Start(StartMsg::Sort(sort)));
    }));
    app.on_start_link(on_window!(|state, name: SharedString| {
        state.handle(Msg::Start(StartMsg::Link(name.to_string())));
    }));

    // ── the workspace's arrangement ──
    editor.on_workspace_resized(on_dock!(|state, width: f32, height: f32| {
        state.workspace = (width, height);
        // A narrow window - a phone, a tablet held upright, a desktop
        // window squeezed - gets the compact dock: two seats, the monitor
        // over the timeline, with the switcher on each to bring the
        // library or the inspector into it. The wide dock waits, whole,
        // for the window to widen again; every dock operation works on
        // whichever is showing.
        state.set_compact(width < studio::COMPACT_WIDTH);
    }));
    // These three can put Text to speech in the dock or take it out, which
    // opens or puts away the tool itself, so the whole window is published
    // and not the seats alone.
    editor.on_dock_set(on_window!(|state, seat: i32, kind: PaneKind| {
        let Some(path) = state.dock.leaf_path(seat.max(0) as usize) else {
            return;
        };
        if let Dock::Leaf(held) = state.dock.at_mut(&path) {
            *held = kind;
        }
        state.speech_from_dock();
        state.remember_layout_soon();
    }));
    editor.on_dock_dropped(on_dock!(|state, from: i32, onto: i32, side: DockSide| {
        let (from, onto) = (from.max(0) as usize, onto.max(0) as usize);
        if from == onto {
            return;
        }
        let (Some(taken), Some(displaced)) = (state.dock.kind_at(from), state.dock.kind_at(onto))
        else {
            return;
        };
        if side == DockSide::Centre {
            for (index, kind) in [(from, displaced), (onto, taken)] {
                let Some(path) = state.dock.leaf_path(index) else {
                    continue;
                };
                if let Dock::Leaf(held) = state.dock.at_mut(&path) {
                    *held = kind;
                }
            }
            return;
        }
        let (Some(onto_path), Some(from_path)) =
            (state.dock.leaf_path(onto), state.dock.leaf_path(from))
        else {
            return;
        };
        state.dock.split_leaf(&onto_path, taken, side);
        state.dock.remove_leaf(&from_path);
    }));
    editor.on_dock_add(on_window!(|state, kind: PaneKind| {
        add_pane(&mut state, kind);
        state.speech_from_dock();
        state.remember_layout_soon();
    }));
    // Not on a phone or in the compact dock: there the two seats are the
    // monitor and the timeline, and a third would squeeze both.
    editor.on_key_mark_opened(on_dock!(|state| {
        if !state.compact && !state.meters.phone && !state.dock.contains(PaneKind::Keyframes) {
            add_pane(&mut state, PaneKind::Keyframes);
        }
    }));
    editor.on_dock_remove(on_window!(|state, seat: i32| {
        let Some(path) = state.dock.leaf_path(seat.max(0) as usize) else {
            return;
        };
        state.dock.remove_leaf(&path);
        state.speech_from_dock();
        state.remember_layout_soon();
    }));
    editor.on_divider_pressed(on_dock!(|state, index: i32| {
        let index = index.max(0) as usize;
        state.divider_press = match (state.split_ratio(index), state.split_extent(index)) {
            (Some(ratio), Some(extent)) => Some((index, ratio, extent)),
            _ => None,
        };
    }));
    editor.on_divider_dragged(on_dock!(|state, index: i32, delta: f32| {
        let Some((held, from, extent)) = state.divider_press else {
            return;
        };
        if held != index.max(0) as usize || extent <= 0.0 {
            return;
        }
        let Some(path) = state.dock.split_path(held) else {
            return;
        };
        let Dock::Split { columns, ratio, .. } = state.dock.at_mut(&path) else {
            return;
        };
        let wanted = if *columns { SEAT_MIN_W } else { SEAT_MIN_H };
        let floor = if wanted * 2.0 <= extent {
            wanted
        } else {
            SEAT_MIN_GRAB.min(extent / 2.0)
        } / extent;
        *ratio = (from + delta / extent).clamp(floor, 1.0 - floor);
    }));

    // ── the bin ──
    editor.on_media_filter_changed(on_window!(|state, filter: MediaFilter| {
        state.handle(Msg::Media(MediaMsg::FilterChanged(filter)));
    }));
    editor.on_frame_jump(on_window!(|state, index: i32| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::JumpFrame(index)));
    }));
    editor.on_frame_choose_meme(on_window!(|state, index: i32| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::ChooseMeme(index)));
    }));
    editor.on_frame_remove_meme(on_window!(|state, index: i32| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::RemoveMeme(index)));
    }));
    editor.on_frame_set_sfx_preset(on_window!(|state, index: i32, preset: i32| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::SetSfxPreset(
            index, preset,
        )));
    }));
    editor.on_frame_choose_sfx(on_window!(|state, index: i32| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::ChooseSfx(index)));
    }));
    editor.on_frame_remove_sfx(on_window!(|state, index: i32| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::RemoveSfx(index)));
    }));
    editor.on_frame_preview_sfx(on_window!(|state, index: i32| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::PreviewSfx(index)));
    }));
    editor.on_frame_set_motion(on_window!(|state, index: i32, motion: i32| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::SetMotion(
            index, motion,
        )));
    }));
    editor.on_frame_choose_bg_video(on_window!(|state| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::ChooseBgVideo));
    }));
    editor.on_frame_choose_bg_pool(on_window!(|state| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::ChooseBgPoolFolder));
    }));
    editor.on_frame_reset_bg_video(on_window!(|state| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::ResetBgVideo));
    }));
    editor.on_frame_toggle_auto_fit_bg(on_window!(|state| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::ToggleAutoFitBg));
    }));
    editor.on_frame_set_bgm_preset(on_window!(|state, preset: i32| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::SetBgmPreset(preset)));
    }));
    editor.on_frame_choose_bgm(on_window!(|state| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::ChooseBgmFile));
    }));
    editor.on_frame_set_bgm_volume(on_window!(|state, volume: f32| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::SetBgmVolume(volume)));
    }));
    editor.on_frame_preview_bgm(on_window!(|state| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::PreviewBgm));
    }));
    editor.on_frame_toggle_subtitles(on_window!(|state| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::ToggleSubtitles));
    }));
    editor.on_frame_edit_spoken_text(move |index: i32, text: slint::SharedString| {
        Shell::with(|shell, _| {
            shell.studio.borrow_mut().handle(Msg::Frames(
                panes::frames::FramesMsg::EditSpokenText(index, text.to_string()),
            ));
        });
    });
    editor.on_frame_regenerate_voice(on_window!(|state, index: i32| {
        state.handle(Msg::Frames(panes::frames::FramesMsg::RegenerateVoice(
            index,
        )));
    }));
    {
        use panes::branding::BrandingMsg;
        let branding = app.global::<Branding>();
        branding.on_open_profile(on_window!(|state, tab: i32| {
            state.handle(Msg::Branding(BrandingMsg::OpenProfile(tab)));
        }));
        branding.on_close_profile(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::CloseProfile));
        }));
        branding.on_select_preset(on_window!(|state, index: i32| {
            state.handle(Msg::Branding(BrandingMsg::SelectPreset(index)));
        }));
        branding.on_preset_name_edited(move |name: SharedString| {
            Shell::with(|shell, _| {
                shell
                    .studio
                    .borrow_mut()
                    .handle(Msg::Branding(BrandingMsg::PresetNameEdited(
                        name.to_string(),
                    )));
            });
        });
        branding.on_save_settings(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::SaveSettings));
        }));
        branding.on_delete_preset(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::DeletePreset));
        }));
        branding.on_set_intro_enabled(on_window!(|state, on: bool| {
            state.handle(Msg::Branding(BrandingMsg::SetIntroEnabled(on)));
        }));
        branding.on_choose_intro_image(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::ChooseIntroImage));
        }));
        branding.on_remove_intro_image(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::RemoveIntroImage));
        }));
        branding.on_intro_icon_changed(on_window!(|state, index: i32| {
            state.handle(Msg::Branding(BrandingMsg::IntroIconChanged(index)));
        }));
        branding.on_intro_title_edited(move |text: SharedString| {
            Shell::with(|shell, app| {
                let mut studio = shell.studio.borrow_mut();
                studio.handle(Msg::Branding(BrandingMsg::IntroTitleEdited(
                    text.to_string(),
                )));
                if studio.branding.profile_open {
                    studio.publish_branding(&app);
                }
            });
        });
        branding.on_intro_duration_changed(on_window!(|state, secs: f32| {
            state.handle(Msg::Branding(BrandingMsg::IntroDurationChanged(secs)));
        }));
        branding.on_choose_intro_audio(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::ChooseIntroAudio));
        }));
        branding.on_remove_intro_audio(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::RemoveIntroAudio));
        }));
        branding.on_intro_audio_volume_changed(on_window!(|state, vol: f32| {
            state.handle(Msg::Branding(BrandingMsg::IntroAudioVolumeChanged(vol)));
        }));
        branding.on_preview_intro_audio(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::PreviewIntroAudio));
        }));
        branding.on_set_logo_enabled(on_window!(|state, on: bool| {
            state.handle(Msg::Branding(BrandingMsg::SetLogoEnabled(on)));
        }));
        branding.on_choose_logo_image(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::ChooseLogoImage));
        }));
        branding.on_remove_logo_image(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::RemoveLogoImage));
        }));
        branding.on_logo_tiktok_edited(move |text: SharedString| {
            Shell::with(|shell, app| {
                let mut studio = shell.studio.borrow_mut();
                studio.handle(Msg::Branding(BrandingMsg::LogoTiktokEdited(
                    text.to_string(),
                )));
                if studio.branding.profile_open {
                    studio.publish_branding(&app);
                }
            });
        });
        branding.on_logo_fanpage_edited(move |text: SharedString| {
            Shell::with(|shell, app| {
                let mut studio = shell.studio.borrow_mut();
                studio.handle(Msg::Branding(BrandingMsg::LogoFanpageEdited(
                    text.to_string(),
                )));
                if studio.branding.profile_open {
                    studio.publish_branding(&app);
                }
            });
        });
        branding.on_logo_youtube_edited(move |text: SharedString| {
            Shell::with(|shell, app| {
                let mut studio = shell.studio.borrow_mut();
                studio.handle(Msg::Branding(BrandingMsg::LogoYoutubeEdited(
                    text.to_string(),
                )));
                if studio.branding.profile_open {
                    studio.publish_branding(&app);
                }
            });
        });
        branding.on_logo_position_changed(on_window!(|state, index: i32| {
            state.handle(Msg::Branding(BrandingMsg::LogoPositionChanged(index)));
        }));
        branding.on_logo_opacity_changed(on_window!(|state, value: f32| {
            state.handle(Msg::Branding(BrandingMsg::LogoOpacityChanged(value)));
        }));
        branding.on_logo_scale_changed(on_window!(|state, value: f32| {
            state.handle(Msg::Branding(BrandingMsg::LogoScaleChanged(value)));
        }));
        branding.on_logo_watermark_mode_changed(on_window!(|state, index: i32| {
            state.handle(Msg::Branding(BrandingMsg::LogoWatermarkModeChanged(index)));
        }));
        branding.on_set_affiliate_enabled(on_window!(|state, on: bool| {
            state.handle(Msg::Branding(BrandingMsg::SetAffiliateEnabled(on)));
        }));
        branding.on_choose_affiliate_video(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::ChooseAffiliateVideo));
        }));
        branding.on_remove_affiliate_video(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::RemoveAffiliateVideo));
        }));
        branding.on_set_affiliate_keep_audio(on_window!(|state, on: bool| {
            state.handle(Msg::Branding(BrandingMsg::SetAffiliateKeepAudio(on)));
        }));
        branding.on_affiliate_cta_edited(move |text: SharedString| {
            Shell::with(|shell, app| {
                let mut studio = shell.studio.borrow_mut();
                studio.handle(Msg::Branding(BrandingMsg::AffiliateCtaEdited(
                    text.to_string(),
                )));
                if studio.branding.profile_open {
                    studio.publish_branding(&app);
                }
            });
        });
        branding.on_set_thank_you_enabled(on_window!(|state, on: bool| {
            state.handle(Msg::Branding(BrandingMsg::SetThankYouEnabled(on)));
        }));
        branding.on_thank_you_title_edited(move |text: SharedString| {
            Shell::with(|shell, app| {
                let mut studio = shell.studio.borrow_mut();
                studio.handle(Msg::Branding(BrandingMsg::ThankYouTitleEdited(
                    text.to_string(),
                )));
                if studio.branding.profile_open {
                    studio.publish_branding(&app);
                }
            });
        });
        branding.on_thank_you_body_edited(move |text: SharedString| {
            Shell::with(|shell, app| {
                let mut studio = shell.studio.borrow_mut();
                studio.handle(Msg::Branding(BrandingMsg::ThankYouBodyEdited(
                    text.to_string(),
                )));
                if studio.branding.profile_open {
                    studio.publish_branding(&app);
                }
            });
        });
        branding.on_thank_you_cta_edited(move |text: SharedString| {
            Shell::with(|shell, app| {
                let mut studio = shell.studio.borrow_mut();
                studio.handle(Msg::Branding(BrandingMsg::ThankYouCtaEdited(
                    text.to_string(),
                )));
                if studio.branding.profile_open {
                    studio.publish_branding(&app);
                }
            });
        });
        branding.on_thank_you_duration_changed(on_window!(|state, secs: f32| {
            state.handle(Msg::Branding(BrandingMsg::ThankYouDurationChanged(secs)));
        }));
        branding.on_set_thank_you_show_socials(on_window!(|state, on: bool| {
            state.handle(Msg::Branding(BrandingMsg::SetThankYouShowSocials(on)));
        }));
        branding.on_set_thank_you_voice_enabled(on_window!(|state, on: bool| {
            state.handle(Msg::Branding(BrandingMsg::SetThankYouVoiceEnabled(on)));
        }));
        branding.on_thank_you_voice_script_edited(move |text: SharedString| {
            Shell::with(|shell, _| {
                shell.studio.borrow_mut().handle(Msg::Branding(
                    BrandingMsg::ThankYouVoiceScriptEdited(text.to_string()),
                ));
            });
        });
        branding.on_generate_outro_voice(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::GenerateOutroVoice));
        }));
        branding.on_preview_outro_voice(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::PreviewOutroVoice));
        }));
        branding.on_apply_logo_to_project(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::ApplyLogoToProject));
        }));
        branding.on_apply_outro_to_project(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::ApplyOutroToProject));
        }));
        branding.on_apply_all_to_project(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::ApplyAllToProject));
        }));
        branding.on_choose_meme_folder(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::ChooseMemeFolder));
        }));
        branding.on_refresh_meme_vault(on_window!(|state| {
            state.handle(Msg::Branding(BrandingMsg::RefreshMemeVault));
        }));
        branding.on_pick_vault_meme_for_threads(on_window!(|state, path: SharedString| {
            state.handle(Msg::Branding(BrandingMsg::PickVaultMemeForThreads(
                path.to_string(),
            )));
        }));
        branding.on_pick_vault_meme_for_frame(on_window!(|state, idx: i32, path: SharedString| {
            state.handle(Msg::Branding(BrandingMsg::PickVaultMemeForFrame(
                idx,
                path.to_string(),
            )));
        }));
        branding.on_set_meme_scale(on_window!(|state, scale: f32| {
            state.handle(Msg::Branding(BrandingMsg::SetMemeScale(scale)));
        }));
        branding.on_set_frame_meme_scale(on_window!(|state, idx: i32, scale: f32| {
            state.handle(Msg::Branding(BrandingMsg::SetFrameMemeScale(idx, scale)));
        }));
    }
    editor.on_media_sort_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Media(MediaMsg::SortChanged(index)));
    }));
    editor.on_media_select(on_window!(|state, row: i32, toggle: bool, range: bool| {
        state.handle(Msg::Media(MediaMsg::Select { row, toggle, range }));
    }));
    editor.on_media_focused(on_window!(|state| {
        state.handle(Msg::Media(MediaMsg::Focused));
    }));
    editor.on_media_band_selected(on_window!(
        |state,
         columns: i32,
         from_col: i32,
         to_col: i32,
         from_row: i32,
         to_row: i32,
         additive: bool| {
            state.handle(Msg::Media(MediaMsg::Band {
                columns,
                from_col,
                to_col,
                from_row,
                to_row,
                additive,
            }));
        }
    ));
    editor.on_media_remove(on_window!(|state, row: i32| {
        state.handle(Msg::Media(MediaMsg::Remove(row)));
    }));
    editor.on_media_remove_selected(on_window!(|state| {
        state.handle(Msg::Media(MediaMsg::RemoveSelected));
    }));
    // Not through the handler macro: nothing here changes the state, and
    // the dialog is asked on a turn of its own with the studio unborrowed;
    // a phone's picker is another screen, and its files come back later.
    // See `host::pick_files_then`.
    editor.on_import_media(|| {
        Shell::with(|shell, _| {
            if shell.studio.borrow().session.is_none() {
                return;
            }
            host::pick_files_then(
                i18n::t("lib.importMedia"),
                Some((
                    i18n::t("common.media"),
                    &[
                        "mp4", "mov", "mkv", "webm", "avi", "m4v", "mp3", "wav", "aac", "m4a",
                        "flac", "ogg", "png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff",
                        "svg",
                    ],
                )),
                |studio, _, _, paths| studio.handle(Msg::Media(MediaMsg::Import(paths))),
            );
        });
    });
    // Font files, the way media files come in: the system's picker, and
    // the answer later, on the window's thread.
    editor.on_text_style_default(on_window!(|state| {
        state.use_title_style_for_new();
    }));
    editor.on_import_font(|| {
        Shell::with(|shell, _| {
            if shell.studio.borrow().session.is_none() {
                return;
            }
            host::pick_files_then(
                i18n::t("lib.importFont"),
                Some((i18n::t("lib.fonts"), &["ttf", "otf", "ttc"])),
                |studio, _, _, paths| studio.import_fonts(paths),
            );
        });
    });
    editor.on_media_activate(on_window!(|state, id: i32| {
        state.place_at_playhead(&format!("media:{id}"));
    }));
    editor.on_media_add_picked(on_window!(|state, at_end: bool| {
        state.handle(Msg::Media(MediaMsg::AddPicked { at_end }));
    }));
    editor.on_media_clear_picks(on_window!(|state| {
        state.handle(Msg::Media(MediaMsg::ClearPicks));
    }));
    editor.on_library_add_text(on_window!(|state, preset: SharedString| {
        state.place_at_playhead(&format!("text:{preset}:Title"));
    }));
    // A figure from the Stickers page, named in the interface's language.
    editor.on_library_add_shape(on_window!(
        |state, shape: SharedString, label: SharedString| {
            state.place_at_playhead(&format!("shape:{shape}:{label}"));
        }
    ));
    // A filter is a layer over a span of the timeline; an effect goes on
    // the selected clip's chain, and audio on the sound's.
    editor.on_library_apply_filter(on_window!(
        |state, id: SharedString, label: SharedString| {
            state.place_filter_layer(id.as_str(), label.as_str());
        }
    ));
    // The Adjustments page: a layer that grades everything beneath it,
    // and a LUT onto the selected clip or, with none, as a layer.
    editor.on_library_add_adjustment(on_window!(|state, label: SharedString| {
        state.place_adjustment_layer(label.as_str());
    }));
    editor.on_library_apply_lut(on_window!(
        |state, id: SharedString, label: SharedString| {
            state.apply_lut(id.as_str(), label.as_str());
        }
    ));
    editor.on_library_audition_filter(on_window!(|state, id: SharedString| {
        state.audition_catalogue(id.as_str());
    }));
    editor.on_library_apply_effect(on_window!(|state, id: SharedString| {
        state.apply_catalogue(id.as_str(), true);
    }));
    editor.on_library_apply_audio(on_window!(|state, id: SharedString| {
        state.apply_catalogue(id.as_str(), false);
    }));
    editor.on_library_apply_transition(on_window!(|state, id: SharedString| {
        state.apply_transition(id.as_str());
    }));
    editor.on_library_save_template(on_window!(|state| {
        state.save_template();
    }));
    // Nothing borrowed: the dialog is asked on a turn of its own, and the
    // files it answers with are imported there; see `host::after_dialog`.
    editor.on_library_import_lut(Studio::import_lut);
    editor.on_library_reload_packages(on_window!(|state| {
        state.reload_packages(true);
    }));

    // ── the inspector's effect stacks ──
    editor.on_add_effect(on_window!(|state, _audio: bool| {
        state.notify(&i18n::t("lib.pickEffectFilterLibrary"), false);
    }));
    editor.on_remove_effect(on_window!(|state, id: i32| {
        state.remove_effect(id);
    }));

    // ── tabs ──
    editor.on_tab_selected(on_window!(|state, index: i32| {
        let Some(id) = state
            .project()
            .timelines
            .get(index.max(0) as usize)
            .map(|timeline| timeline.id.clone())
        else {
            return;
        };
        state.selection.clear();
        state.apply(concat_project::Command::SelectTimeline { timeline_id: id });
    }));
    editor.on_tab_renamed(on_window!(|state, index: i32, name: SharedString| {
        let trimmed = name.trim().to_string();
        let Some(id) = state
            .project()
            .timelines
            .get(index.max(0) as usize)
            .map(|timeline| timeline.id.clone())
        else {
            return;
        };
        if !trimmed.is_empty() {
            state.apply(concat_project::Command::RenameTimeline {
                timeline_id: id,
                name: trimmed,
            });
        }
    }));
    editor.on_tab_moved(on_window!(|state, from: i32, to: i32| {
        state.move_timeline(from, to);
    }));
    editor.on_tab_added(on_window!(|state| {
        if let Some(id) = state.apply(concat_project::Command::AddTimeline) {
            state.selection.clear();
            state.apply(concat_project::Command::SelectTimeline { timeline_id: id });
        }
    }));
    editor.on_tab_close_requested(on_window!(|state, index: i32| {
        let Some(id) = state
            .project()
            .timelines
            .get(index.max(0) as usize)
            .map(|timeline| timeline.id.clone())
        else {
            return;
        };
        state.selection.clear();
        state.apply(concat_project::Command::RemoveTimeline { timeline_id: id });
    }));

    // ── the tray ──
    editor.on_tool_changed(on_window!(|state, tool: TimelineTool| {
        state.handle(Msg::Timeline(TimelineMsg::ToolChanged(tool)));
    }));
    editor.on_pan_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Timeline(TimelineMsg::PanChanged(on)));
    }));
    editor.on_snap_changed(on_window!(|state, snap: bool| {
        state.handle(Msg::Timeline(TimelineMsg::SnapChanged(snap)));
    }));
    editor.on_magnetic_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Timeline(TimelineMsg::MagneticChanged(on)));
    }));
    editor.on_linkage_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Timeline(TimelineMsg::LinkageChanged(on)));
    }));
    editor.on_trim_follow_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Timeline(TimelineMsg::TrimFollowChanged(on)));
    }));
    editor.on_meters_shown_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Timeline(TimelineMsg::MetersShownChanged(on)));
    }));
    editor.on_preview_axis_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Timeline(TimelineMsg::PreviewAxisChanged(on)));
    }));
    editor.on_preview_axis_audio_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Timeline(TimelineMsg::PreviewAxisAudioChanged(on)));
    }));
    // The preview axis: on every move of the pointer across the lanes, so
    // it publishes the lanes and no more, the way a scrub does.
    editor.on_hovered(on_lanes!(|state, seconds: f32| {
        state.handle(Msg::Timeline(TimelineMsg::Hovered(seconds)));
    }));
    editor.on_hover_ended(on_lanes!(|state| {
        state.handle(Msg::Timeline(TimelineMsg::HoverEnded));
    }));
    editor.on_add_track(on_window!(|state, bottom: bool| {
        state.apply(concat_project::Command::AddTrack { bottom });
    }));
    editor.on_delete_selected(on_window!(|state| {
        state.delete_selected();
    }));
    // The tray's buttons; the menu row and ⌘Z reach the same two methods
    // through `app_menu_selected` below.
    editor.on_undo(on_window!(|state| {
        state.undo();
    }));
    editor.on_redo(on_window!(|state| {
        state.redo();
    }));
    editor.on_split(on_window!(|state| {
        let at = state.playhead;
        state.split_at(at, true);
    }));
    editor.on_merge(on_window!(|state| {
        state.merge();
    }));

    // ── the view ──
    editor.on_key_mark_moved(on_lanes!(|state, from: f32, to: f32| {
        state.move_keys_at(from, to);
    }));
    editor.on_scrubbed(on_lanes!(|state, seconds: f32| {
        state.scrub(seconds);
    }));
    editor.on_finger_held(on_lanes!(|state| {
        state.finger_held();
    }));
    editor.on_finger_lifted(on_lanes!(|state| {
        state.finger_lifted();
    }));
    editor.on_scrolled(on_lanes!(|state, seconds: f32| {
        state.handle(Msg::Timeline(TimelineMsg::Scrolled(seconds)));
    }));
    editor.on_zoom(on_lanes!(|state, factor: f32, anchor: f32| {
        state.handle(Msg::Timeline(TimelineMsg::Zoomed { factor, anchor }));
    }));
    editor.on_zoom_to_fit(on_lanes!(|state, width: f32| {
        state.handle(Msg::Timeline(TimelineMsg::ZoomToFit(width)));
    }));
    editor.on_lanes_resized(on_lanes!(|state, width: f32| {
        state.handle(Msg::Timeline(TimelineMsg::Resized(width)));
    }));

    // ── lanes ──
    editor.on_track_flag_changed(on_window!(
        |state, row: i32, visible: bool, muted: bool, locked: bool| {
            state.track_flags(row, visible, muted, locked);
        }
    ));
    editor.on_track_sized(on_window!(|state, row: i32, size: TrackSize| {
        state.set_lane_size(row, size);
    }));
    editor.on_track_removed(on_window!(|state, row: i32| {
        state.ask_remove_track(row);
    }));

    // ── the gestures ──
    editor.on_clip_pressed(on_lanes!(|state,
                                      id: SharedString,
                                      additive: bool,
                                      edge: i32| {
        state.clip_pressed(id.as_str(), additive, edge);
    }));
    editor.on_clip_split(on_lanes!(|state, id: SharedString, seconds: f32| {
        state.split_clip_at(&id, seconds);
    }));
    editor.on_clip_volume(on_lanes!(|state, id: SharedString, gain: f32| {
        state.clip_volume(&id, gain);
    }));
    editor.on_clip_fade(on_lanes!(|state,
                                   id: SharedString,
                                   out: bool,
                                   seconds: f32| {
        state.clip_fade(&id, out, seconds);
    }));
    editor.on_save_frame(on_window!(|state| {
        state.save_frame_as();
    }));
    editor.on_clip_dragged(on_lanes!(|state, seconds: f32, pixels: f32| {
        state.clip_dragged(seconds, pixels);
    }));
    editor.on_clip_released(on_window!(|state| {
        state.clip_released();
    }));

    // ── drag and drop from the library ──
    editor.on_drag_hovered(on_lanes!(|state,
                                      payload: SharedString,
                                      seconds: f32,
                                      y: f32| {
        let row = state.row_at(y);
        state.drop = state.plan(payload.as_str(), seconds, row);
    }));
    editor.on_dropped(on_window!(|state,
                                  payload: SharedString,
                                  seconds: f32,
                                  y: f32| {
        state.drop = None;
        let row = state.row_at(y);
        if let Some(plan) = state.plan(payload.as_str(), seconds, row) {
            state.place(&plan);
        }
    }));
    editor.on_band_selected(on_lanes!(
        |state, from: f32, to: f32, from_y: f32, to_y: f32, additive: bool| {
            // As on a clip press and on the stage: what the inspector still
            // holds for the selection lands before the selection moves. A
            // press on the lanes' floor is the commonest way out of a
            // title's text box, and it ends here, with the band it drew -
            // usually an empty one that clears the selection.
            state.flush_commit();
            let (from_row, to_row) = (state.row_at(from_y), state.row_at(to_y));
            let caught: Vec<String> = state
                .timeline()
                .clips
                .iter()
                .filter(|clip| {
                    let row = state.row_of(&clip.track_id);
                    row >= from_row
                        && row <= to_row
                        && (clip.start + clip.duration) as f32 >= from
                        && clip.start as f32 <= to
                        && !state.locked(&clip.track_id)
                })
                .map(|clip| clip.id.clone())
                .collect();
            if additive {
                for id in caught {
                    if !state.selection.contains(&id) {
                        state.selection.push(id);
                    }
                }
            } else {
                state.selection = caught;
                state.transition_selected = None;
            }
        }
    ));

    // ── the inspector ──
    // The keyframe cluster. Its own global, so a row deep in a panel does
    // not have to be threaded a callback to reach here.
    {
        let keys = app.global::<Keyframes>();
        keys.on_toggle(on_lanes!(|state, field: ClipField| {
            state.toggle_key(field);
        }));
        keys.on_step(on_lanes!(|state, field: ClipField, delta: i32| {
            state.step_key(field, delta);
        }));
        keys.on_clear(on_lanes!(|state, field: ClipField| {
            state.clear_keys_on(field);
        }));
        // The same three verbs for the Adjust panel's knobs, which are
        // named rather than enumerated.
        keys.on_toggle_param(on_lanes!(|state, key: SharedString| {
            state.toggle_adjust_key(key.as_str());
        }));
        keys.on_step_param(on_lanes!(|state, key: SharedString, delta: i32| {
            state.step_adjust_key(key.as_str(), delta);
        }));
        keys.on_clear_param(on_lanes!(|state, key: SharedString| {
            state.clear_adjust_keys(key.as_str());
        }));
    }
    // The background behind the main picture, and Fit and Fill: a global
    // of their own, for the Details panel, the Video panel and the phone.
    {
        let backdrop = app.global::<Backdrop>();
        backdrop.on_set_mode(on_lanes!(|state, clip: bool, mode: i32| {
            state.backdrop_set_mode(clip, mode);
        }));
        backdrop.on_set_amount(on_lanes!(|state, clip: bool, amount: f32| {
            state.backdrop_set_amount(clip, amount);
        }));
        backdrop.on_set_colour(on_lanes!(|state, clip: bool, colour: slint::Color| {
            state.backdrop_set_colour(clip, colour);
        }));
        backdrop.on_set_still(on_lanes!(|state, clip: bool, row: i32| {
            state.backdrop_set_still(clip, row);
        }));
        backdrop.on_frame(on_lanes!(|state, fill: bool| {
            state.frame_selected(fill);
        }));
    }
    // The Speed tab's curve: each verb edits the clip as it is previewed,
    // and the panel's commit lands it.
    {
        let ramp = app.global::<SpeedRamp>();
        ramp.on_toggle_curve(on_lanes!(|state, on: bool| {
            state.speed_curve_mode(on);
        }));
        ramp.on_pick_preset(on_lanes!(|state, index: i32| {
            state.speed_preset(index);
        }));
        ramp.on_move_point(on_lanes!(|state, index: i32, x: f32, y: f32| {
            state.speed_point(index, x, y);
        }));
        ramp.on_remove_point(on_lanes!(|state, index: i32| {
            state.speed_remove(index);
        }));
        ramp.on_set_eased(on_lanes!(|state, smooth: bool| {
            state.speed_smooth(smooth);
        }));
        ramp.on_set_limit(on_lanes!(|state, faster: bool, target: f32| {
            state.speed_extreme(faster, target);
        }));
        ramp.on_select(on_lanes!(|state, index: i32, add: bool| {
            state.speed_choose(index, add);
        }));
        ramp.on_select_box(on_lanes!(|state,
                                      x0: f32,
                                      y0: f32,
                                      x1: f32,
                                      y1: f32,
                                      add: bool| {
            state.speed_choose_box([x0, y0, x1, y1], add);
        }));
        ramp.on_select_all(on_lanes!(|state, all: bool| {
            state.speed_choose_all(all);
        }));
        ramp.on_begin_drag(on_lanes!(|state| {
            state.speed_grab();
        }));
        ramp.on_drag_selected(on_lanes!(|state, dx: f32, dy: f32| {
            state.speed_drag_chosen(dx, dy);
        }));
        ramp.on_remove_selected(on_lanes!(|state| {
            state.speed_remove_chosen();
        }));
    }
    // The Keyframes panel's verbs; its rows go out with every publish.
    {
        let editor = app.global::<KeyEditor>();
        editor.on_jump(on_lanes!(|state, at: f32| {
            state.jump_to_key(at);
        }));
        editor.on_move_key(on_lanes!(|state,
                                      field: ClipField,
                                      param: SharedString,
                                      from: f32,
                                      to: f32| {
            state.move_key(field, param.as_str(), from, to);
        }));
        editor.on_set_ease(on_lanes!(|state,
                                      field: ClipField,
                                      param: SharedString,
                                      at: f32,
                                      x1: f32,
                                      y1: f32,
                                      x2: f32,
                                      y2: f32| {
            state.set_key_ease(field, param.as_str(), at, [x1, y1, x2, y2]);
        }));
        editor.on_drag_key(on_lanes!(
            |state, field: ClipField, param: SharedString, from: f32, to: f32, value: f32| {
                state.drag_key(field, param.as_str(), from, to, value);
            }
        ));
        editor.on_step_all(on_lanes!(|state, delta: i32| {
            state.step_any_key(delta);
        }));
        editor.on_clear_all(on_lanes!(|state| {
            state.clear_all_keys();
        }));
    }

    // The effect libraries' search, shelves and stars. Rust does the
    // filtering, so the panel only reports what was pressed.
    {
        let library = app.global::<Library>();
        library.on_query_changed(on_window!(|state, shelf: i32, text: SharedString| {
            state.library_query(shelf, &text);
        }));
        library.on_group_changed(on_window!(|state, shelf: i32, index: i32| {
            state.library_group(shelf, index);
        }));
        library.on_favourites_changed(on_window!(|state, shelf: i32, on: bool| {
            state.library_favourites(shelf, on);
        }));
        library.on_category_changed(on_window!(|state, shelf: i32, category: SharedString| {
            state.library_category(shelf, &category);
        }));
        library.on_favourite(on_window!(|state, id: SharedString, on: bool| {
            state.library_favourite(&id, on);
        }));
    }

    editor.on_clip_set(on_lanes!(|state, field: ClipField, value: f32| {
        state.clip_set(field, value);
    }));
    editor.on_clip_set_text(on_lanes!(
        |state, field: ClipTextField, value: SharedString| {
            state.clip_set_text(field, value.as_str());
        }
    ));
    editor.on_clip_set_words(on_lanes!(|state, text: SharedString, caret: i32| {
        state.clip_set_words(text.as_str(), caret);
    }));
    editor.on_clip_select_words(on_lanes!(|state, anchor: i32, cursor: i32| {
        state.select_words(anchor, cursor);
    }));
    editor.on_clip_reset_words(on_lanes!(|state| {
        state.reset_words();
    }));
    editor.on_clip_shape_colour(on_lanes!(|state, which: i32, value: slint::Color| {
        state.clip_shape_colour(which, value);
    }));
    editor.on_clip_set_colour(on_lanes!(
        |state, field: ClipTextField, value: slint::Color| {
            state.clip_set_colour(field, value);
        }
    ));
    // Lanes only: the commit is held and lands with a full publish of its
    // own once the control's moves pause; see `Studio::clip_commit`.
    editor.on_clip_commit(on_lanes!(|state| {
        state.clip_commit();
    }));

    // ── the chains ──
    editor.on_chain_add(on_window!(|state, audio: bool, id: SharedString| {
        state.chain_add(audio, id.as_str());
    }));
    // ── Audio › Beats ──
    // The selected clip's file's own: on, that file is listened to (and
    // kept, so the next time is instant); every other file is left alone.
    editor.on_beats_on_changed(on_window!(|state, on: bool| {
        state.set_beats_on(on);
    }));
    editor.on_beats_marks_changed(on_window!(|state, index: i32| {
        state.set_beat_marks(index);
    }));
    editor.on_beats_cut(on_window!(|state| {
        state.cut_on_beats();
    }));
    editor.on_chain_toggle(on_window!(|state, audio: bool, index: i32| {
        state.chain_toggle(audio, index);
    }));
    editor.on_chain_move_by(on_window!(|state, audio: bool, index: i32, delta: i32| {
        state.chain_move(audio, index, delta);
    }));
    editor.on_chain_remove(on_window!(|state, audio: bool, index: i32| {
        state.chain_remove(audio, index);
    }));
    editor.on_chain_set_param(on_lanes!(
        |state, audio: bool, index: i32, key: SharedString, value: f32| {
            state.chain_set_param(audio, index, key.as_str(), value);
        }
    ));

    editor.on_chain_set_colour(on_lanes!(
        |state, index: i32, key: SharedString, value: slint::Color| {
            state.chain_set_colour(index, key.as_str(), value);
        }
    ));
    editor.on_chain_pick_colour(on_window!(|state, index: i32, key: SharedString| {
        state.chain_pick_colour(index, key.as_str());
    }));
    editor.on_chain_auto_colour(on_window!(|state, index: i32, key: SharedString| {
        state.chain_auto_colour(index, key.as_str());
    }));

    editor.on_adjust_set(on_lanes!(|state, key: SharedString, value: f32| {
        state.adjust_set(key.as_str(), value);
    }));
    editor.on_curve_point(on_lanes!(|state,
                                     entry: i32,
                                     key: SharedString,
                                     point: i32,
                                     x: f32,
                                     y: f32| {
        if entry < 0 {
            state.adjust_curve_point(key.as_str(), point, x, y);
        } else {
            state.chain_curve_point(entry, key.as_str(), point, x, y);
        }
    }));
    editor.on_curve_remove(on_lanes!(
        |state, entry: i32, key: SharedString, point: i32| {
            if entry < 0 {
                state.adjust_curve_remove(key.as_str(), point);
            } else {
                state.chain_curve_remove(entry, key.as_str(), point);
            }
        }
    ));

    // ── the monitor ──
    editor.on_seek(on_lanes!(|state, seconds: f32| {
        state.stop_glide();
        state.pause();
        state.seek(seconds);
    }));
    editor.on_step_frames(on_lanes!(|state, frames: f32| {
        state.stop_glide();
        state.pause();
        let fps = state.frame_rate().round().max(1.0);
        let at = (state.playhead * fps).round() + frames;
        state.seek(at / fps);
    }));
    editor.on_ratio_changed(on_window!(|state, index: i32| {
        state.set_output((index.max(0) as usize).min(OUTPUTS.len() - 1));
    }));
    editor.on_quality_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Monitor(MonitorMsg::QualityChanged(index)));
    }));
    editor.on_play_toggled(on_window!(|state| {
        state.play_toggle();
    }));
    app.global::<FontSearch>()
        .on_query_changed(on_window!(|state, text: SharedString| {
            state.font_query = text.to_string();
        }));
    app.global::<crate::ui::CaptionStyles>()
        .on_query_changed(on_window!(|state, text: SharedString| {
            state.captions.style_query = text.to_string();
        }));
    app.global::<crate::ui::CaptionStyles>()
        .on_picked(on_window!(|state, id: SharedString| {
            state.prefs.caption_style = Some(id.to_string());
            state.prefs.save(&state.host.dirs);
        }));
    app.global::<Meters>().on_clip_cleared({
        let weak = app.as_weak();
        move || {
            if let Some(app) = weak.upgrade() {
                crate::host::Shell::with(|shell, _| {
                    shell.studio.borrow_mut().meters.clear_clip(&app);
                });
            }
        }
    });
    app.global::<SourcePreview>().on_closed(on_window!(|state| {
        state.close_source();
    }));

    // ── the library's Audio page ──
    {
        let sounds = app.global::<Sounds>();
        // The picker answers on a turn of its own, the way the bin's does;
        // see `host::pick_files_then`.
        sounds.on_import(|| {
            host::pick_files_then(
                i18n::t("sounds.importSounds"),
                Some((i18n::t("common.audio"), &concat_host::sounds::EXTENSIONS)),
                |studio, _, _, paths| studio.handle(Msg::Sounds(SoundsMsg::Import(paths))),
            );
        });
        sounds.on_preview(on_window!(|state, id: SharedString| {
            state.handle(Msg::Sounds(SoundsMsg::Preview(id.to_string())));
        }));
        sounds.on_add(on_window!(|state, id: SharedString| {
            state.handle(Msg::Sounds(SoundsMsg::Add(id.to_string())));
        }));
        sounds.on_remove(on_window!(|state, id: SharedString| {
            state.handle(Msg::Sounds(SoundsMsg::Remove(id.to_string())));
        }));
        sounds.on_shown(on_window!(|state, on: bool| {
            state.handle(Msg::Sounds(SoundsMsg::Shown(on)));
        }));
        // Voices: Text to speech on the voice or style clicked.
        // Concat's own sounds: the list asked for by a click, never at
        // startup.
        sounds.on_load_concat(on_window!(|state| {
            state.handle(Msg::Sounds(SoundsMsg::LoadConcat));
        }));
        sounds.on_concat_category_changed(on_window!(|state, index: i32| {
            state.handle(Msg::Sounds(SoundsMsg::ConcatCategory(index)));
        }));
        sounds.on_voice_open(on_window!(|state, id: SharedString| {
            state.open_voice(id.as_str());
        }));
        sounds.on_voice_remove(on_window!(|state, id: SharedString| {
            state.forget_voice(id.as_str());
        }));
        // Import voice: a recording from the system's picker, sound or
        // video, and the New voice sheet on the first one picked.
        sounds.on_voice_import(|| {
            host::pick_files_then(
                i18n::t("voices.importVoice"),
                Some((
                    i18n::t("voices.recordings"),
                    &concat_host::voices::RECORDING_EXTENSIONS,
                )),
                |studio, _, _, paths| {
                    if let Some(path) = paths.into_iter().next() {
                        studio.handle(Msg::Speech(SpeechMsg::ImportVoice(path)));
                    }
                },
            );
        });
    }
    // The New voice sheet: the recording's name, a line about it, where
    // in it the voice is kept from, a picture through the same picker as
    // Text to speech's, and the save.
    app.on_new_voice_closed(on_window!(|state| {
        state.handle(Msg::Speech(SpeechMsg::NewVoiceClose));
    }));
    app.on_new_voice_name_edited(on_window!(|state, name: SharedString| {
        state.handle(Msg::Speech(SpeechMsg::NewVoiceNameEdited(name.to_string())));
    }));
    app.on_new_voice_description_edited(on_window!(|state, text: SharedString| {
        state.handle(Msg::Speech(SpeechMsg::NewVoiceDescriptionEdited(
            text.to_string(),
        )));
    }));
    app.on_new_voice_start_changed(on_window!(|state, seconds: f32| {
        state.handle(Msg::Speech(SpeechMsg::NewVoiceStartChanged(seconds)));
    }));
    app.on_new_voice_pick_picture(|| {
        host::pick_files_then(
            i18n::t("speech.picture"),
            Some((
                i18n::t("speech.picture"),
                &concat_host::voices::PICTURE_EXTENSIONS,
            )),
            |studio, _, _, paths| {
                if let Some(path) = paths.into_iter().next() {
                    studio.handle(Msg::Speech(SpeechMsg::NewVoicePicturePicked(path)));
                }
            },
        );
    });
    app.on_new_voice_save(on_window!(|state| {
        state.handle(Msg::Speech(SpeechMsg::NewVoiceSave));
    }));
    // Text to speech keeps the sample it reads in as a voice of the
    // user's own, with a name and a picture.
    app.global::<Speech>()
        .on_save_name_edited(on_window!(|state, name: SharedString| {
            state.handle(Msg::Speech(SpeechMsg::SaveNameEdited(name.to_string())));
        }));
    app.global::<Speech>().on_pick_picture(|| {
        host::pick_files_then(
            i18n::t("speech.picture"),
            Some((
                i18n::t("speech.picture"),
                &concat_host::voices::PICTURE_EXTENSIONS,
            )),
            |studio, _, _, paths| {
                if let Some(path) = paths.into_iter().next() {
                    studio.handle(Msg::Speech(SpeechMsg::PicturePicked(path)));
                }
            },
        );
    });
    app.global::<Speech>().on_save_voice(on_window!(|state| {
        state.handle(Msg::Speech(SpeechMsg::SaveVoice));
    }));
    app.global::<Speech>().on_clear_style(on_window!(|state| {
        state.handle(Msg::Speech(SpeechMsg::ClearStyle));
    }));
    {}
    app.global::<SourcePreview>()
        .on_seek(on_window!(|state, seconds: f32| {
            state.source_seek(f64::from(seconds));
        }));

    // ── the stage ──
    editor.on_stage_pressed(on_window!(|state, x: f32, y: f32, additive: bool| {
        state.stage_pressed(x, y, additive);
    }));
    editor.on_stage_grip_pressed(on_window!(
        |state, id: SharedString, grip: i32, x: f32, y: f32| {
            state.stage_grip_pressed(id.as_str(), grip, x, y);
        }
    ));
    editor.on_stage_dragged(on_lanes!(|state, x: f32, y: f32, snap: bool| {
        state.stage_dragged(x, y, snap);
    }));
    editor.on_stage_released(on_window!(|state| {
        state.stage_released();
    }));

    // ── the cutout ──
    editor.on_cutout_mode(on_window!(|state, mode: i32| {
        state.cutout_mode(mode);
    }));
    editor.on_cutout_tool(on_window!(|state, index: i32| {
        state.cutout_tool(index);
    }));
    editor.on_cutout_size(on_lanes!(|state, size: f32| {
        state.cutout_size(size);
    }));
    editor.on_cutout_painting(on_window!(|state, on: bool| {
        state.cutout_painting(on);
    }));
    editor.on_cutout_subject(on_window!(|state, index: i32| {
        state.cutout_subject(index);
    }));
    editor.on_cutout_clear(on_window!(|state| {
        state.cutout_clear();
    }));
    editor.on_clip_enhance_set(on_window!(|state, on: bool| {
        state.clip_enhance_set(on);
    }));
    editor.on_clip_enhance_scale(on_window!(|state, scale: f32| {
        state.clip_enhance_scale(scale);
    }));
    editor.on_clip_enhance_strength(on_window!(|state, strength: f32| {
        state.clip_enhance_strength(strength);
    }));
    editor.on_clip_enhance_preview(on_window!(|state| {
        state.clip_enhance_preview();
    }));
    editor.on_clip_enhance_run(on_window!(|state| {
        state.clip_enhance_run();
    }));
    editor.on_transition_remove(on_window!(|state| {
        state.remove_transition();
    }));
    editor.on_transition_duration_set(on_window!(|state, seconds: f32| {
        state.set_transition_duration(seconds as f64);
    }));
    editor.on_transition_param_set(on_window!(|state, key: SharedString, value: f32| {
        state.set_transition_param(key.as_str(), f64::from(value));
    }));

    // ── the context menu ──
    editor.on_clip_context(on_window!(|state, id: SharedString| {
        state.menu_token += 1;
        state.menu_media = None;
        if state.clip(id.as_str()).is_none() {
            state.menu_target = None;
            return;
        }
        if !state.selection.iter().any(|held| held == id.as_str()) {
            state.selection = vec![id.to_string()];
        }
        state.menu_target = Some(id.to_string());
    }));
    // The bin's cards share the menu's rows and token with the clips; which
    // one was asked for is what the two targets below remember.
    editor.on_media_context(on_window!(|state, row: i32| {
        state.menu_token += 1;
        state.menu_target = None;
        state.menu_media = state
            .media
            .by_row(state.project(), row)
            .map(|item| item.id.clone());
    }));
    editor.on_menu_selected(on_window!(|state, action: SharedString| {
        if let Some(id) = state.menu_media.clone() {
            state.media_action(&id, action.as_str());
            return;
        }
        // The clip the menu was opened on; failing that, the one clip that
        // is selected, which is what the menu was showing anyway.
        let target = state.menu_target.clone().or_else(|| state.sole_selection());
        if let Some(id) = target {
            // The captions sheet is a pane of its own, so its row goes
            // through the window's messages rather than the clip's verbs:
            // the sheet opens on this clip's voice, "Use voice from
            // timeline" on, and the clip is selected so it shows which.
            if action.as_str() == "captions" {
                state.flush_commit();
                state.transition_selected = None;
                state.selection = vec![id.clone()];
                state.handle(Msg::Captions(CaptionsMsg::OpenOnClip(id)));
                return;
            }
            state.clip_action(&id, action.as_str());
        }
    }));

    // ── the keyboard ──
    //
    // A press on any pane's floor takes focus back from the field that had
    // it; see Editor.blur. The chords that are also menu rows go through the
    // menu's handler, so the key and the row cannot come apart.
    editor.on_blur(|| Shell::with(|_, app| app.invoke_blur()));
    // A field that is done being typed into - Enter, Escape - releases the
    // focus the same way, rather than clearing it: a cleared focus is a
    // window where no key reaches anything. See Focus in util.slint.
    app.global::<Focus>()
        .on_release(|| Shell::with(|_, app| app.invoke_blur()));
    editor.on_shortcut(move |action: SharedString| match action.as_str() {
        "import" | "export" | "settings" | "zoom-in" | "zoom-out" | "start" | "end"
        | "prev-edit" | "next-edit" | "snap" | "magnetic" | "linkage" | "pan" | "preview-axis" => {
            Shell::with(|_, app| app.invoke_app_menu_selected(action.clone()));
        }
        _ => Shell::with(|shell, app| {
            shell.studio.borrow_mut().shortcut(action.as_str());
            shell.studio.borrow_mut().refresh_art();
            shell.studio.borrow().publish(&app, &shell.models);
        }),
    });
    // Every key the window did not give to a field or a binding, raw:
    // the chord, what it resolves to and where that dispatches are one
    // table now (keymap.rs), and the capture field in Settings ›
    // Shortcuts listens on this same door — binding instead of
    // dispatching while a row holds the next key. True means the key
    // was used and the scope keeps it; false lets it go on up, to a
    // popup's Escape or to nothing at all.
    editor.on_key_chord(move |text, shift, alt, control, meta, on_start| {
        let chord = keymap::chord(text.as_str(), shift, alt, control, meta);
        let mut handled = false;
        Shell::with(|shell, app| {
            // ── the capture field ──
            if shell.studio.borrow().settings.capturing.is_some() {
                // Every key while a row listens goes to the row. A
                // modifier on its own is not a chord: it waits for the
                // key it is holding out for, which is swallowed here.
                handled = true;
                let Some(chord) = chord else {
                    return;
                };
                // Escape declines; the row goes back to its chord.
                if chord == "escape" {
                    let mut state = shell.studio.borrow_mut();
                    state.settings.capturing = None;
                    state.publish(&app, &shell.models);
                    return;
                }
                // The menu bar's and the window's own chords stay
                // bindings in app.slint and would fire before this
                // callback ever ran in the editor; a row that claimed
                // one would be a row telling a lie.
                if keymap::reserved(&chord) {
                    let mut state = shell.studio.borrow_mut();
                    state.notify(&i18n::t("shortcuts.reserved"), true);
                    state.publish(&app, &shell.models);
                    return;
                }
                let mut state = shell.studio.borrow_mut();
                let Some(id) = state.settings.capturing.clone() else {
                    return;
                };
                state.settings.capturing = None;
                // The chord is one action's: whoever held it loses it,
                // and the toast says which row is now unbound.
                let lost = keymap::bind(&mut state.prefs, &id, &chord);
                match lost {
                    Some(lost) => {
                        log::info!("settings: Shortcuts {id} {chord} · taken from {lost}")
                    }
                    None => log::info!("settings: Shortcuts {id} {chord}"),
                }
                state.prefs.save(&state.host.dirs);
                if let Some(lost) = lost {
                    state.notify(
                        &i18n::tf("shortcuts.unboundNow", &[&keymap::name(lost)]),
                        false,
                    );
                }
                state.publish(&app, &shell.models);
                return;
            }

            // ── dispatch ──
            let Some(chord) = chord else {
                return;
            };
            // Escape puts an armed eyedropper down before it means anything
            // else.
            if chord == "escape" && shell.studio.borrow_mut().cancel_colour_pick() {
                handled = true;
                shell.studio.borrow().publish(&app, &shell.models);
                return;
            }
            if on_start {
                // The launch screen has no project to act on. Capture
                // is handled above, so its keys work there too.
                return;
            }
            let action = {
                let state = shell.studio.borrow();
                keymap::resolve(&state.prefs, &chord)
            };
            let Some(action) = action else {
                return;
            };
            // Save is the one chord that means the same in a field, under a
            // sheet and on the timeline. Every other chord is the editor's,
            // and a key that came out of a text field or past a sheet was
            // never meant for it: Slint's TextInput turns away the Ctrl
            // chords it has no use for, and a read-only one every key, so
            // Ctrl+B in a title split the clip and Backspace in a path field
            // deleted it; and Delete or Q with Export or Settings open cut
            // the timeline nobody could see.
            //
            // Copy / paste / select-all are the exception while typing: the
            // same chords mean clip ops on the timeline, so when they bubble
            // out of a TextInput the window would otherwise swallow them
            // (#799). Forward them to the focused field instead.
            if action != "save" && (typing(&app) || shell.studio.borrow().sheet_open()) {
                if typing(&app) && text_edit_shortcut(&app, action) {
                    handled = true;
                }
                return;
            }
            handled = true;
            match action {
                // The playhead, straight: these were never menu rows and
                // their handlers are a seek apiece.
                "play" => {
                    shell.studio.borrow_mut().play_toggle();
                    shell.studio.borrow_mut().refresh_art();
                    shell.studio.borrow().publish(&app, &shell.models);
                }
                step @ ("step-back" | "step-back-10" | "step-forward" | "step-forward-10") => {
                    let frames: f32 = match step {
                        "step-back" => -1.0,
                        "step-back-10" => -10.0,
                        "step-forward" => 1.0,
                        _ => 10.0,
                    };
                    {
                        let mut state = shell.studio.borrow_mut();
                        state.pause();
                        let fps = state.frame_rate().round().max(1.0);
                        let at = (state.playhead * fps).round() + frames;
                        state.seek(at / fps);
                    }
                    shell.studio.borrow_mut().refresh_art();
                    shell.studio.borrow().publish_lanes(&app, &shell.models);
                }
                // The chords that are also menu rows go through the
                // menu's own handler, so the key and the row cannot come
                // apart — the same door on_shortcut keeps open.
                "save" | "undo" | "redo" | "import" | "export" | "settings" | "zoom-in"
                | "zoom-out" | "start" | "end" | "prev-edit" | "next-edit" | "snap" | "pan"
                | "preview-axis" | "delete" => {
                    let _asked = studio::Asked::by("shortcut");
                    app.invoke_app_menu_selected(SharedString::from(action));
                }
                // The rest: the editor's own table, the way the phone's
                // buttons and the tray reach it.
                _ => {
                    let _asked = studio::Asked::by("shortcut");
                    shell.studio.borrow_mut().shortcut(action);
                    shell.studio.borrow_mut().refresh_art();
                    shell.studio.borrow().publish(&app, &shell.models);
                }
            }
        });
        handled
    });

    // ── the project sheet ──
    editor.on_modify_project(on_window!(|state| {
        state.handle(Msg::Project(ProjectMsg::Open));
    }));
    app.on_project_closed(on_window!(|state| {
        state.handle(Msg::Project(ProjectMsg::Close));
    }));
    app.on_project_name_edited(on_window!(|state, name: SharedString| {
        state.handle(Msg::Project(ProjectMsg::NameEdited(name.to_string())));
    }));
    app.on_project_size_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Project(ProjectMsg::SizeChanged(index)));
    }));
    app.on_project_rate_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Project(ProjectMsg::RateChanged(index)));
    }));
    app.on_project_color_space_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Project(ProjectMsg::ColorSpaceChanged(index)));
    }));
    app.on_project_canvas_changed(on_window!(|state, colour: slint::Color| {
        state.handle(Msg::Project(ProjectMsg::CanvasChanged([
            colour.red(),
            colour.green(),
            colour.blue(),
            colour.alpha(),
        ])));
    }));
    app.on_project_custom_width_edited(on_window!(|state, width: f32| {
        state.handle(Msg::Project(ProjectMsg::CustomWidth(width)));
    }));
    app.on_project_custom_height_edited(on_window!(|state, height: f32| {
        state.handle(Msg::Project(ProjectMsg::CustomHeight(height)));
    }));
    app.on_project_custom_fps_edited(on_window!(|state, fps: f32| {
        state.handle(Msg::Project(ProjectMsg::CustomFps(fps)));
    }));
    app.on_project_apply(on_window!(|state| {
        state.handle(Msg::Project(ProjectMsg::Apply));
    }));

    app.on_confirm_accepted(on_window!(|state| {
        state.confirm_accepted();
    }));
    app.on_confirm_dismissed(on_window!(|state| {
        state.confirm = None;
    }));

    app.on_relink_all(on_window!(|state| {
        state.handle(Msg::Relink(RelinkMsg::RelinkAll));
    }));
    app.on_relink_locate(on_window!(|state, id: SharedString| {
        state.handle(Msg::Relink(RelinkMsg::Locate(id.to_string())));
    }));
    app.on_relink_remove(on_window!(|state, id: SharedString| {
        state.handle(Msg::Relink(RelinkMsg::Remove(id.to_string())));
    }));
    app.on_relink_dismiss(on_window!(|state| {
        state.handle(Msg::Relink(RelinkMsg::Dismiss));
    }));

    // ── the dialogs ──
    app.on_export_clicked(on_window!(|state| {
        state.handle(Msg::Export(ExportMsg::Open));
    }));
    app.on_open_settings(on_window!(|state| {
        state.handle(Msg::Settings(SettingsMsg::Open));
    }));
    // The theme is one bool on the Theme global, and every colour in the
    // tree is a binding away from it; it is also remembered.
    app.on_settings_theme_changed({
        move |dark| {
            log::info!("settings: Theme {}", if dark { "Dark" } else { "Light" });
            Shell::with(|shell, app| {
                app.global::<Theme>().set_dark(dark);
                let mut studio = shell.studio.borrow_mut();
                studio.prefs.dark = Some(dark);
                studio.prefs.save(&studio.host.dirs);
            });
        }
    });
    // The accent is the same shape of thing: one int on the Theme global,
    // remembered under the name the global lists it by.
    app.on_settings_accent_changed({
        move |index| {
            Shell::with(|shell, app| {
                let theme = app.global::<Theme>();
                let names = theme.get_accent_names();
                let Some(name) = usize::try_from(index)
                    .ok()
                    .and_then(|row| slint::Model::row_data(&names, row))
                else {
                    return;
                };
                log::info!("settings: Accent {name}");
                theme.set_accent_choice(index);
                let mut studio = shell.studio.borrow_mut();
                studio.prefs.accent = Some(prefs::Preferences::accent_id(&name));
                studio.prefs.save(&studio.host.dirs);
            });
        }
    });
    // A picked colour is remembered as its hex, which is what tells it from
    // a name when the file is read back. Every drag on the picker's square
    // lands here, so the file is written often for a moment; it is small.
    app.on_settings_accent_custom_changed({
        move |colour| {
            Shell::with(|shell, app| {
                let theme = app.global::<Theme>();
                let count = slint::Model::row_count(&theme.get_accent_names());
                // Every drag on the picker lands here: detail, not story.
                log::debug!("settings: Accent {}", format::hex_of(colour));
                theme.set_accent_custom(colour);
                theme.set_accent_choice(count as i32);
                let mut studio = shell.studio.borrow_mut();
                studio.prefs.accent = Some(format::hex_of(colour));
                studio.prefs.save(&studio.host.dirs);
            });
        }
    });
    // The playhead's colour is the same shape of thing as the accent: one
    // int on the Theme global, remembered as the accent's name it points
    // at, or as the hex of a colour picked by hand. Lime is the palette's
    // own, and the file then names none.
    app.on_settings_playhead_chosen({
        move |index| {
            Shell::with(|shell, app| {
                let theme = app.global::<Theme>();
                let names = theme.get_accent_names();
                let Some(name) = usize::try_from(index)
                    .ok()
                    .and_then(|row| slint::Model::row_data(&names, row))
                else {
                    return;
                };
                if index > 0 {
                    log::info!("settings: Playhead colour {name}");
                } else {
                    log::info!("settings: Playhead colour the theme's own");
                }
                theme.set_playhead_choice(index);
                let mut studio = shell.studio.borrow_mut();
                studio.prefs.playhead = (index > 0).then(|| prefs::Preferences::accent_id(&name));
                studio.prefs.save(&studio.host.dirs);
            });
        }
    });
    app.on_settings_playhead_changed({
        move |colour| {
            Shell::with(|shell, app| {
                let theme = app.global::<Theme>();
                let count = slint::Model::row_count(&theme.get_accent_names());
                log::debug!("settings: Playhead colour {}", format::hex_of(colour));
                theme.set_playhead_custom(colour);
                theme.set_playhead_choice(count as i32);
                let mut studio = shell.studio.borrow_mut();
                studio.prefs.playhead = Some(format::hex_of(colour));
                studio.prefs.save(&studio.host.dirs);
            });
        }
    });
    // The interface scale is the one appearance choice a property cannot
    // express: it is the window's scale factor. The window that is up is
    // rescaled in place to the display's own scale times the choice - the
    // same physical extent laid out again in logical pixels, so the
    // interface grows within the window rather than being clipped by it.
    // Nothing is rebuilt; the window keeps its size on screen. The row
    // reads its value off the Theme global, so that is set here too.
    // https://github.com/jub0t/Concat/issues/320
    app.on_settings_scale_changed({
        move |index| {
            Shell::with(|shell, app| {
                let percent = prefs::Preferences::scale_at(usize::try_from(index).unwrap_or(0));
                match percent {
                    Some(percent) => log::info!("settings: Scale {percent}%"),
                    None => log::info!("settings: Scale System"),
                }
                {
                    let mut studio = shell.studio.borrow_mut();
                    studio.prefs.ui_scale = percent;
                    studio.prefs.save(&studio.host.dirs);
                }
                app.global::<Theme>().set_ui_scale(index);
                platform::set_ui_scale(percent);
                platform::apply_ui_scale(app.window());
            });
        }
    });
    app.on_export_closed(on_window!(|state| {
        state.handle(Msg::Export(ExportMsg::Close));
    }));
    app.on_settings_closed(on_window!(|state| {
        state.handle(Msg::Settings(SettingsMsg::Close));
    }));
    app.on_export_name_edited(on_window!(|state, name: SharedString| {
        state.handle(Msg::Export(ExportMsg::NameEdited(name.to_string())));
    }));
    app.on_export_rate_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Export(ExportMsg::RateChanged(index)));
    }));
    app.on_export_codec_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Export(ExportMsg::CodecChanged(index)));
    }));
    app.on_export_hdr_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Export(ExportMsg::HdrChanged(on)));
    }));
    app.on_export_ten_bit_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Export(ExportMsg::TenBitChanged(on)));
    }));
    app.on_export_bitrate_changed(on_window!(|state, mbps: f32| {
        state.handle(Msg::Export(ExportMsg::BitrateChanged(mbps)));
    }));
    app.on_export_apply_tiktok_preset(on_window!(|state| {
        state.handle(Msg::Export(ExportMsg::ApplyTikTokPreset));
    }));
    app.on_export_again(on_window!(|state| {
        state.handle(Msg::Export(ExportMsg::Again));
    }));
    app.on_export_browse(on_window!(|state| {
        state.handle(Msg::Export(ExportMsg::Browse));
    }));
    app.on_export_reveal(on_window!(|state| {
        state.handle(Msg::Export(ExportMsg::Reveal));
    }));
    app.on_export_cancel(on_window!(|state| {
        state.handle(Msg::Export(ExportMsg::Cancel));
    }));
    app.on_export_start(on_window!(|state| {
        state.handle(Msg::Export(ExportMsg::Start));
    }));

    // ── settings ──
    app.on_settings_page_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Settings(SettingsMsg::PageChanged(index)));
    }));
    // The Shortcuts page: a row asked for the next keys, and the two
    // ways back — one row as it ships, or all of them.
    app.on_settings_shortcut_capture(on_window!(|state, id: SharedString| {
        state.handle(Msg::Settings(SettingsMsg::ShortcutCapture(id.to_string())));
    }));
    app.on_settings_shortcut_reset(on_window!(|state, id: SharedString| {
        state.handle(Msg::Settings(SettingsMsg::ShortcutReset(id.to_string())));
    }));
    app.on_settings_shortcut_reset_all(on_window!(|state| {
        state.handle(Msg::Settings(SettingsMsg::ShortcutResetAll));
    }));
    // The notice says when it has gone, which is what lets a failure stand
    // against a confirmation until it has been seen. Nothing on screen
    // changes, so nothing is published.
    app.on_toast_gone(|token| {
        Shell::with(|shell, _app| shell.studio.borrow_mut().toast.gone(token));
    });
    app.on_settings_show_log(on_window!(|state| {
        state.handle(Msg::Settings(SettingsMsg::ShowLog));
    }));
    app.on_settings_language_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Settings(SettingsMsg::LanguageChanged(index)));
    }));
    app.on_settings_log_level_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Settings(SettingsMsg::LogLevelChanged(index)));
    }));
    app.on_settings_playhead_stops_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Settings(SettingsMsg::PlayheadStopsChanged(on)));
    }));
    app.on_settings_proxies_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Settings(SettingsMsg::ProxiesChanged(on)));
    }));
    app.on_settings_remember_layout_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Settings(SettingsMsg::RememberLayoutChanged(on)));
    }));
    app.on_settings_gpu_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Settings(SettingsMsg::GpuChanged(on)));
    }));
    app.on_settings_magnetic_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Settings(SettingsMsg::MagneticChanged(on)));
    }));
    app.on_settings_download_source_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Settings(SettingsMsg::DownloadSourceChanged(index)));
    }));
    app.on_settings_download_base_edited(on_window!(|state, text: SharedString| {
        state.handle(Msg::Settings(SettingsMsg::DownloadBaseEdited(
            text.to_string(),
        )));
    }));
    app.on_settings_server_enabled_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Settings(SettingsMsg::ServerEnabledChanged(on)));
    }));
    app.on_settings_server_host_edited(on_window!(|state, text: SharedString| {
        state.handle(Msg::Settings(SettingsMsg::ServerHostEdited(
            text.to_string(),
        )));
    }));
    app.on_settings_server_port_edited(on_window!(|state, port: i32| {
        state.handle(Msg::Settings(SettingsMsg::ServerPortEdited(port)));
    }));
    app.on_settings_server_token_edited(on_window!(|state, text: SharedString| {
        state.handle(Msg::Settings(SettingsMsg::ServerTokenEdited(
            text.to_string(),
        )));
    }));
    app.on_settings_server_token_generated(on_window!(|state| {
        state.handle(Msg::Settings(SettingsMsg::ServerTokenGenerated));
    }));
    app.on_settings_server_apply(on_window!(|state| {
        state.handle(Msg::Settings(SettingsMsg::ServerApply { stop_jobs: false }));
    }));
    app.on_settings_server_revert(on_window!(|state| {
        state.handle(Msg::Settings(SettingsMsg::ServerRevert));
    }));
    app.on_settings_check_updates(on_window!(|state| {
        state.handle(Msg::Settings(SettingsMsg::CheckUpdates));
    }));
    app.on_settings_version_chosen(on_window!(|state, index: i32| {
        state.handle(Msg::Settings(SettingsMsg::VersionChosen(index)));
    }));
    app.on_settings_install_version(on_window!(|state| {
        state.handle(Msg::Settings(SettingsMsg::InstallVersion));
    }));
    app.on_settings_install_cancel(on_window!(|state| {
        state.handle(Msg::Settings(SettingsMsg::InstallCancel));
    }));
    app.on_model_activated(on_window!(|state, id: SharedString| {
        state.handle(Msg::Settings(SettingsMsg::ModelActivated(id.to_string())));
    }));
    app.on_model_download(on_window!(|state, id: SharedString| {
        state.handle(Msg::Settings(SettingsMsg::ModelDownload(id.to_string())));
    }));
    app.on_model_cancel(on_window!(|state, id: SharedString| {
        state.handle(Msg::Settings(SettingsMsg::ModelCancel(id.to_string())));
    }));
    app.on_model_remove(on_window!(|state, id: SharedString| {
        state.handle(Msg::Settings(SettingsMsg::ModelRemove(id.to_string())));
    }));
    app.on_model_open_link(on_window!(|state, id: SharedString| {
        state.handle(Msg::Settings(SettingsMsg::ModelOpenLink(id.to_string())));
    }));
    app.on_model_choose_file(on_window!(|state, id: SharedString| {
        state.handle(Msg::Settings(SettingsMsg::ModelChooseFile(id.to_string())));
    }));

    // ── the tray's sound and word tools ──
    // The tray's panel buttons are toggles: a press opens the panel, or
    // puts it away when it is up.
    editor.on_captions(on_window!(|state| {
        let msg = if state.captions.open {
            CaptionsMsg::Close
        } else {
            CaptionsMsg::Open
        };
        state.handle(Msg::Captions(msg));
    }));
    editor.on_record_voiceover(on_window!(|state| {
        state.handle(Msg::Voiceover(VoiceoverMsg::Toggle));
    }));
    app.on_voiceover_closed(on_window!(|state| {
        state.handle(Msg::Voiceover(VoiceoverMsg::Close));
    }));
    app.on_voiceover_action(on_window!(|state, verb: SharedString| {
        let msg = match verb.as_str() {
            "record" => VoiceoverMsg::Record,
            "pause" => VoiceoverMsg::Pause,
            "resume" => VoiceoverMsg::Resume,
            "stop" => VoiceoverMsg::Stop,
            "retake" => VoiceoverMsg::Retake,
            "retry" => VoiceoverMsg::Retry,
            other => {
                log::warn!("voice: the voiceover panel asked for {other:?}, which it has no action called; nothing happened");
                return;
            }
        };
        state.handle(Msg::Voiceover(msg));
    }));
    app.on_voiceover_device_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Voiceover(VoiceoverMsg::Device(index)));
    }));
    app.on_voiceover_countdown_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Voiceover(VoiceoverMsg::Countdown(on)));
    }));
    app.on_voiceover_mute_changed(on_window!(|state, on: bool| {
        state.handle(Msg::Voiceover(VoiceoverMsg::Mute(on)));
    }));
    app.on_voiceover_gain_changed(on_window!(|state, db: f32| {
        state.handle(Msg::Voiceover(VoiceoverMsg::Gain(db)));
    }));
    app.on_voiceover_prompt_edited(on_window!(|state, text: SharedString| {
        state.handle(Msg::Voiceover(VoiceoverMsg::Prompt(text.to_string())));
    }));
    app.on_voiceover_prompt_speed_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Voiceover(VoiceoverMsg::PromptSpeed(index)));
    }));
    editor.on_speak(on_window!(|state| {
        let msg = if state.speech.open {
            SpeechMsg::Close
        } else {
            SpeechMsg::Open
        };
        state.handle(Msg::Speech(msg));
    }));

    app.on_captions_closed(on_window!(|state| {
        state.handle(Msg::Captions(CaptionsMsg::Close));
    }));
    app.on_captions_voice_toggled(on_window!(|state, on: bool| {
        state.handle(Msg::Captions(CaptionsMsg::VoiceToggled(on)));
    }));
    app.on_captions_source_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Captions(CaptionsMsg::SourceChanged(index)));
    }));
    app.on_captions_text_edited(on_window!(|state, text: SharedString| {
        state.handle(Msg::Captions(CaptionsMsg::TextEdited(text.to_string())));
    }));
    app.on_captions_model_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Captions(CaptionsMsg::ModelChanged(index)));
    }));
    app.on_captions_language_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Captions(CaptionsMsg::LanguageChanged(index)));
    }));
    app.on_captions_placement_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Captions(CaptionsMsg::PlacementChanged(index)));
    }));
    app.on_captions_size_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Captions(CaptionsMsg::SizeChanged(index)));
    }));
    app.on_captions_begin(on_window!(|state| {
        state.handle(Msg::Captions(CaptionsMsg::Begin));
    }));
    app.on_captions_cancel(on_window!(|state| {
        state.handle(Msg::Captions(CaptionsMsg::Cancel));
    }));
    app.on_captions_import_srt(on_window!(|state| {
        state.handle(Msg::Captions(CaptionsMsg::ImportSrt));
    }));
    app.on_captions_export_srt(on_window!(|state| {
        state.handle(Msg::Captions(CaptionsMsg::ExportSrt));
    }));
    // The same answers from the library's Captions page, on a desk.
    editor.on_captions_shown(on_window!(|state, shown: bool| {
        state.handle(Msg::Captions(CaptionsMsg::Shown(shown)));
    }));
    editor.on_captions_voice_toggled(on_window!(|state, on: bool| {
        state.handle(Msg::Captions(CaptionsMsg::VoiceToggled(on)));
    }));
    editor.on_captions_source_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Captions(CaptionsMsg::SourceChanged(index)));
    }));
    editor.on_captions_text_edited(on_window!(|state, text: SharedString| {
        state.handle(Msg::Captions(CaptionsMsg::TextEdited(text.to_string())));
    }));
    editor.on_captions_model_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Captions(CaptionsMsg::ModelChanged(index)));
    }));
    editor.on_captions_language_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Captions(CaptionsMsg::LanguageChanged(index)));
    }));
    editor.on_captions_placement_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Captions(CaptionsMsg::PlacementChanged(index)));
    }));
    editor.on_captions_size_changed(on_window!(|state, index: i32| {
        state.handle(Msg::Captions(CaptionsMsg::SizeChanged(index)));
    }));
    editor.on_captions_begin(on_window!(|state| {
        state.handle(Msg::Captions(CaptionsMsg::Begin));
    }));
    editor.on_captions_cancel(on_window!(|state| {
        state.handle(Msg::Captions(CaptionsMsg::Cancel));
    }));
    editor.on_captions_import_srt(on_window!(|state| {
        state.handle(Msg::Captions(CaptionsMsg::ImportSrt));
    }));
    editor.on_captions_export_srt(on_window!(|state| {
        state.handle(Msg::Captions(CaptionsMsg::ExportSrt));
    }));
    app.global::<Speech>().on_closed(on_window!(|state| {
        state.handle(Msg::Speech(SpeechMsg::Close));
    }));
    app.global::<Speech>()
        .on_text_edited(on_window!(|state, text: SharedString| {
            state.handle(Msg::Speech(SpeechMsg::TextEdited(text.to_string())));
        }));
    app.global::<Speech>()
        .on_voice_changed(on_window!(|state, index: i32| {
            state.handle(Msg::Speech(SpeechMsg::VoiceChanged(index)));
        }));
    app.global::<Speech>()
        .on_model_changed(on_window!(|state, index: i32| {
            state.handle(Msg::Speech(SpeechMsg::ModelChanged(index)));
        }));
    app.global::<Speech>()
        .on_speed_changed(on_window!(|state, value: f32| {
            state.handle(Msg::Speech(SpeechMsg::SpeedChanged(value)));
        }));
    app.global::<Speech>()
        .on_reference_start_changed(on_window!(|state, seconds: f32| {
            state.handle(Msg::Speech(SpeechMsg::ReferenceStartChanged(seconds)));
        }));
    app.global::<Speech>()
        .on_use_sample_changed(on_window!(|state, on: bool| {
            state.handle(Msg::Speech(SpeechMsg::UseSampleChanged(on)));
        }));
    app.global::<Speech>()
        .on_sample_changed(on_window!(|state, index: i32| {
            state.handle(Msg::Speech(SpeechMsg::SampleChanged(index)));
        }));
    // A string cut, and nothing of the window's: the sheet keeps the text,
    // Rust only knows where a character starts.
    app.global::<Speech>()
        .on_insert_tag(|text: SharedString, tag: SharedString, at: i32| {
            panes::speech::insert_tag(text.as_str(), tag.as_str(), at.max(0) as usize).into()
        });
    app.global::<Speech>().on_begin(on_window!(|state| {
        state.handle(Msg::Speech(SpeechMsg::Begin));
    }));
    app.global::<Speech>().on_cancel(on_window!(|state| {
        state.handle(Msg::Speech(SpeechMsg::Cancel));
    }));

    // ── the title-bar menus ──
    app.on_menu_opened(on_window!(|state, index: i32| {
        state.open_menu = index;
        state.menu_bar_token += 1;
    }));
    app.on_app_menu_selected({
        move |action| {
            log::debug!("menu: {action}");
            Shell::with(|shell, app| {
                {
                    // The edits a row makes say they were asked from the
                    // menu, unless a shortcut came in through here first.
                    let _asked = studio::Asked::by("menu");
                    let mut state = shell.studio.borrow_mut();
                    state.open_menu = -1;
                    match action.as_str() {
                        "add-selected" => state.handle(Msg::Media(MediaMsg::AddSelectedAtPlayhead)),
                        // The launch screen's own verb, from the menu bar:
                        // the picker, the check and the notice are all one
                        // implementation in panes/start.rs, so the two
                        // cannot drift into disagreeing about what a project
                        // folder is.
                        "open" => state.handle(Msg::Start(StartMsg::Open)),
                        // Asked with the studio unborrowed - it is
                        // borrowed for this whole match - and on a turn of
                        // its own; see `host::after_dialog`.
                        "import" => host::pick_files_then(
                            i18n::t("lib.importMedia"),
                            None,
                            |studio, _, _, paths| {
                                studio.handle(Msg::Media(MediaMsg::Import(paths)))
                            },
                        ),
                        "export" => state.handle(Msg::Export(ExportMsg::Open)),
                        "template" => state.save_template(),
                        "speech" => state.handle(Msg::Speech(SpeechMsg::Open)),
                        "clear-cache" => state.clear_project_cache(),
                        "settings" => state.handle(Msg::Settings(SettingsMsg::Open)),
                        "close-project" => {
                            // Back to the launch screen, not out of the
                            // app: a failed save keeps the project open and
                            // the notice below lands it on screen.
                            let _ = state.close_project();
                        }
                        "undo" => state.undo(),
                        "redo" => state.redo(),
                        "snap" => state.handle(Msg::Timeline(TimelineMsg::SnapToggled)),
                        "pan" => {
                            let on = !state.lanes.pan_mode;
                            state.handle(Msg::Timeline(TimelineMsg::PanChanged(on)))
                        }
                        "preview-axis" => {
                            let on = !state.prefs.preview_axis;
                            state.handle(Msg::Timeline(TimelineMsg::PreviewAxisChanged(on)))
                        }
                        "magnetic" => state.handle(Msg::Timeline(TimelineMsg::MagneticToggled)),
                        "linkage" => {
                            let on = !state.timeline().linkage;
                            state.handle(Msg::Timeline(TimelineMsg::LinkageChanged(on)))
                        }
                        "sort-added" => state.handle(Msg::Media(MediaMsg::SortChanged(0))),
                        "sort-name" => state.handle(Msg::Media(MediaMsg::SortChanged(1))),
                        "sort-kind" => state.handle(Msg::Media(MediaMsg::SortChanged(2))),
                        "zoom-in" => state.handle(Msg::Timeline(TimelineMsg::ZoomIn)),
                        "zoom-out" => state.handle(Msg::Timeline(TimelineMsg::ZoomOut)),
                        "start" => {
                            state.pause();
                            state.seek(0.0);
                        }
                        "end" => {
                            state.pause();
                            let end = state.duration();
                            state.seek(end);
                        }
                        edit @ ("prev-edit" | "next-edit") => {
                            state.pause();
                            let at = state.edit_point(edit == "next-edit");
                            state.seek(at);
                        }
                        "delete" => state.delete_selected(),
                        // The selected clips, as the tray's button splits, or
                        // everything under the playhead when none is.
                        "split" => {
                            let at = state.playhead;
                            state.split_at(at, true);
                        }
                        "save" => state.save(true),
                        _ => {}
                    }
                }
                if action == "close-window" {
                    closing("by Close Window");
                    shell.studio.borrow_mut().save_layout(app.window());
                    let outcome = close_window(
                        || shell.studio.borrow_mut().close_project(),
                        || {
                            app.window().hide().ok();
                            slint::quit_event_loop().ok();
                        },
                    );
                    if let Err(error) = outcome {
                        // Unsaved work is worth more than the window: the
                        // project stays open and the reason is shown.
                        log::debug!("close: not closing, project could not be saved: {error}");
                        shell.studio.borrow_mut().offer_quit_without_saving(error);
                        shell.studio.borrow_mut().refresh_art();
                        shell.studio.borrow().publish(&app, &shell.models);
                        return;
                    }
                    log::debug!("close: quit_event_loop called (menu)");
                    return;
                }
                shell.studio.borrow_mut().refresh_art();
                shell.studio.borrow().publish(&app, &shell.models);
            });
        }
    });

    // --- the pieces Slint cannot express ---------------------------------
    app.global::<Curves>().on_ease(format::bezier_y_at_x);
    app.global::<Curves>()
        .on_parse(|text, fallback| format::parse_bezier(text.as_str(), fallback));
    app.global::<Fmt>()
        .on_parse_timecode(|text| format::parse_timecode(text.as_str()));
    app.global::<Fmt>().on_tick_interval(format::tick_interval);
    app.global::<Fmt>().on_hex_of(|value, with_alpha| {
        if with_alpha {
            format::hex_rgba(value).into()
        } else {
            format::hex_of(value).into()
        }
    });
    app.global::<Fmt>()
        .on_hex_digits(|value| format::hex_of(value)[1..].into());
    app.global::<Fmt>()
        .on_color_of(|text, fallback| format::parse_colour(text.as_str()).unwrap_or(fallback));
    app.global::<Fmt>()
        .on_parse_frames(|text, rate| format::parse_frames(text.as_str(), rate));

    // The drag payloads: plain text, because a drag that says "media:12" is
    // one that can be read in a log.
    app.global::<Payload>().on_of(DataTransfer::from);
    app.global::<Payload>()
        .on_text(|payload| payload.plain_text().unwrap_or_default());
    app.global::<Payload>().on_pane_seat(|text| {
        text.strip_prefix("pane:")
            .and_then(|rest| rest.split(':').next())
            .and_then(|seat| seat.parse().ok())
            .unwrap_or(-1)
    });
    app.global::<Payload>().on_tab_index(|text| {
        text.strip_prefix("tab:")
            .and_then(|rest| rest.split(':').next())
            .and_then(|index| index.parse().ok())
            .unwrap_or(-1)
    });

    // The picture the cursor carries, resolved through the same `incoming`
    // the drop uses, memoised by theme and payload.
    app.global::<Payload>().on_preview({
        let chips: RefCell<HashMap<String, slint::Image>> = RefCell::new(HashMap::new());
        move |payload| {
            let mut result = slint::Image::default();
            Shell::with(|shell, app| {
                let theme = app.global::<Theme>();
                let key = format!("{}{payload}", if theme.get_dark() { 'd' } else { 'l' });
                if let Some(chip) = chips.borrow().get(&key) {
                    result = chip.clone();
                    return;
                }
                if let Some(rest) = payload.strip_prefix("pane:") {
                    let mut fields = rest.splitn(3, ':').skip(1);
                    let label = fields.next().unwrap_or_default();
                    let slug = fields.next().unwrap_or_default();
                    let chip = slint::Image::load_from_svg_data(
                        chips::drag_chip_svg(
                            chips::pane_glyph(slug),
                            label,
                            "",
                            theme.get_accent(),
                            theme.get_field(),
                            theme.get_raised(),
                            theme.get_fg(),
                        )
                        .as_bytes(),
                    )
                    .unwrap_or_default();
                    chips.borrow_mut().insert(key, chip.clone());
                    result = chip;
                    return;
                }
                // A timeline tab in flight wears the timeline pane's mark.
                if let Some(rest) = payload.strip_prefix("tab:") {
                    let name = rest.split_once(':').map_or("", |(_, name)| name);
                    let chip = slint::Image::load_from_svg_data(
                        chips::drag_chip_svg(
                            chips::pane_glyph("timeline"),
                            name,
                            "",
                            theme.get_accent(),
                            theme.get_field(),
                            theme.get_raised(),
                            theme.get_fg(),
                        )
                        .as_bytes(),
                    )
                    .unwrap_or_default();
                    chips.borrow_mut().insert(key, chip.clone());
                    result = chip;
                    return;
                }
                let studio = shell.studio.borrow();
                let Some(plan) = studio.incoming(payload.as_str()) else {
                    return;
                };
                let (mark, well) = match plan.kind {
                    ClipKind::Video => (theme.get_kind_video(), theme.get_kind_video_well()),
                    ClipKind::Audio => (theme.get_kind_audio(), theme.get_kind_audio_well()),
                    ClipKind::Image => (theme.get_kind_image(), theme.get_kind_image_well()),
                    ClipKind::Text => (theme.get_kind_text(), theme.get_kind_text_well()),
                    ClipKind::Filter => (theme.get_kind_filter(), theme.get_kind_filter_well()),
                    ClipKind::Effect => (theme.get_kind_effect(), theme.get_kind_effect_well()),
                    ClipKind::Adjustment => (
                        theme.get_kind_adjustment(),
                        theme.get_kind_adjustment_well(),
                    ),
                    ClipKind::Transition => (
                        theme.get_kind_transition(),
                        theme.get_kind_transition_well(),
                    ),
                    ClipKind::Shape => (theme.get_kind_shape(), theme.get_kind_shape_well()),
                    ClipKind::SoundLayer => (
                        theme.get_kind_sound_layer(),
                        theme.get_kind_sound_layer_well(),
                    ),
                };
                let wave = studio
                    .peaks
                    .get(&plan.media)
                    .filter(|_| plan.kind == ClipKind::Audio)
                    .map(|peaks| {
                        format::wave_path(peaks, 0.0, plan.duration, 32, 0.75, format::WAVE_FLOOR)
                    })
                    .unwrap_or_default();
                let document = chips::drag_chip_svg(
                    chips::chip_glyph(plan.kind),
                    &plan.label,
                    &wave,
                    mark,
                    well,
                    theme.get_raised(),
                    theme.get_fg(),
                );
                let chip =
                    slint::Image::load_from_svg_data(document.as_bytes()).unwrap_or_default();
                chips.borrow_mut().insert(key, chip.clone());
                result = chip;
            });
            result
        }
    });

    // The programme level meter has no feed yet: playback's mix does not
    // report levels. It stays parked at silence.
    app.on_meter_watched_changed({
        let weak = app.as_weak();
        move |_watched| {
            if let Some(app) = weak.upgrade() {
                app.global::<Editor>().set_level(0.0);
                app.global::<Editor>().set_peak(-1.0);
            }
        }
    });

    if let Some(path) = project {
        // Use the same loader as Open project, after all callbacks and models
        // are installed. Make the path absolute so recents never depend on the
        // launcher's working directory on a later run. Unlike canonicalize,
        // this does not introduce Windows verbatim paths into media tooling.
        let opened = std::path::absolute(&path)
            .map_err(|error| format!("{}: {error}", path.display()))
            .and_then(|path| {
                let path = path
                    .to_str()
                    .ok_or_else(|| "project directory is not valid Unicode".to_string())?;
                shell.studio.borrow_mut().open_project_at(path)
            });
        if let Err(error) = opened {
            log::debug!("start: the project it was launched with did not open: {error}");
            shell.studio.borrow_mut().notify(&error, true);
        }
    }

    {
        shell.studio.borrow_mut().refresh_art();
        shell.studio.borrow().publish(&app, &shell.models);
    }
    if let Some(op) = STARTING.lock().ok().and_then(|mut slot| slot.take()) {
        op.done("the window is up");
    }

    // As far as a smoke run goes: everything the first frame needs exists
    // and has been handed to the window. The exit is the one the event
    // loop's end takes below, for the same reason - the engine's threads
    // are not waited on.
    if smoke == Smoke::Start {
        // whisper's CPU kernels, which the x86_64 Windows and Linux bundles
        // carry as modules beside the program, one per CPU generation, for
        // ggml to choose from (#388). A bundle without them starts and
        // fails at its first transcription, so the smoke run loads them.
        // Not elsewhere: there they are linked in, and asking ggml for its
        // devices would only bring Metal up on a Mac runner for nothing.
        #[cfg(all(
            target_arch = "x86_64",
            any(target_os = "windows", target_os = "linux")
        ))]
        match concat_speech::transcribe::cpu_backend() {
            Ok(cpu) => log::info!("smoke: speech to text runs on {cpu}"),
            Err(error) => {
                log::error!(
                    "smoke: loading speech to text's CPU kernels failed: {error}; the smoke run fails"
                );
                leave(1);
            }
        }
        log::info!("smoke: ok");
        leave(0);
    }
    // An export run goes on into the loop, where its steps run on a timer
    // held for the loop's life.
    let _smoke_export = match smoke {
        Smoke::Export(clip) => Some(smoke_export::drive(clip)),
        Smoke::No | Smoke::Start => None,
    };

    // Decoders nobody has asked a frame of for ten seconds are closed,
    // looked at every five: each holds buffers of its own, and the playhead
    // leaves files behind. One reopens on its next frame. Held here, for
    // the life of the loop.
    //
    // And once nothing has asked for a frame since the last look, the app
    // has gone quiet: the frame caches go down to a working set around
    // where the monitor is, the GPU's copies of them to a quarter, and the
    // memory all of that freed goes back to the system. Open on a 4K
    // project, idle, it held 590 MB, a hundred of it freed and kept by the
    // allocator; the caches fill again as soon as frames are asked for.
    //
    // A device that ran out of memory since the last look closes every
    // reader not decoding now instead: a hardware one holds its pictures
    // on the card, and the card is what ran out (#873).
    // Every stall of the window's thread, in the log; see the function.
    let _window_watch = watch_window_thread();

    // The bin's "Preparing" while scrub copies are written: its cards
    // redrawn twice a second as long as any copy is under way, and once
    // more after the last, so the words go when the copy is there.
    let preparing = slint::Timer::default();
    let was_preparing = std::cell::Cell::new(false);
    preparing.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(500),
        move || {
            let now = concat_host::proxy::any_preparing();
            let before = was_preparing.replace(now);
            if now || before {
                Shell::with(|shell, _| shell.studio.borrow().publish_bin(&shell.models));
            }
        },
    );

    let reader_sweep = slint::Timer::default();
    let quiet = std::cell::Cell::new((u64::MAX, false));
    let pressure = std::cell::Cell::new(concat_render::memory::pressure());
    reader_sweep.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(5),
        move || {
            let pool = concat_host::scheduler().pool();
            let now = concat_render::memory::pressure();
            let idle = if now == pressure.replace(now) {
                std::time::Duration::from_secs(10)
            } else {
                std::time::Duration::ZERO
            };
            let closed = pool.close_idle(idle);
            if closed > 0 {
                log::debug!("memory: closed {closed} idle decoder(s)");
            }
            let asked = pool.asked();
            let (seen, trimmed) = quiet.get();
            if asked != seen {
                quiet.set((asked, false));
                return;
            }
            if trimmed {
                return;
            }
            quiet.set((asked, true));
            pool.trim(IDLE_FRAMES);
            Shell::with(|shell, _| shell.studio.borrow().host.monitor.shrink());
            concat_host::memory::release_freed();
            log::debug!("memory: quiet, caches trimmed and freed memory returned");
        },
    );

    // A launch whose window drew, or was used, was not killed by its
    // start: the mark goes then, so the next one is not started safe for
    // nothing. See `start_watch`.
    let startup_mark = startup_mark.map(|mark| Rc::new(start_watch::StartWatch::new(mark)));
    if let Some(watch) = &startup_mark {
        start_watch::install(watch);
    }

    // The chosen interface scale, as soon as the window is up.
    slint::Timer::single_shot(std::time::Duration::ZERO, || {
        Shell::with(|_, app| platform::apply_ui_scale(app.window()));
    });

    let result = app.run();
    drop(reader_sweep);
    if result.is_ok() {
        log::debug!("close: event loop exited (ok={})", result.is_ok());
    } else {
        log::error!("close: event loop exited (ok={})", result.is_ok());
    }
    // The loop failing is the window never having run at all - on a phone
    // whose Vulkan driver wgpu will not take, it is the whole launch, and
    // the person sees the app vanish. Its reason goes in the log before
    // anything else can end the process, and the exit says it failed.
    if let Err(error) = &result {
        log::error!(
            "close: the window could not run: {error}; Concat quits, and the next launch starts safe"
        );
        // The mark stays: the next launch starts safe.
        if let Some(watch) = &startup_mark {
            watch.keep();
        }
        leave(1);
    }
    stop_exports();
    drop(startup_mark);
    leave(0);
}

/// Whether a text field has the focus, read or write. Slint says it only
/// through its own window internals: the keystroke that reaches the keymap
/// carries no target, and a flag each field kept would stay set when a
/// sheet closed with its field still focused.
fn typing(app: &App) -> bool {
    use slint::private_unstable_api::re_exports::{TextInput, WindowInner};
    WindowInner::from_pub(app.window())
        .focus_item
        .borrow()
        .upgrade()
        .is_some_and(|item| item.downcast::<TextInput>().is_some())
}

/// Runs a text-editing shortcut on the focused [`TextInput`], if any.
/// Used when Ctrl+C/V/A bubble out of a field and would otherwise be
/// eaten as timeline clip actions (#799).
fn text_edit_shortcut(app: &App, action: &str) -> bool {
    use slint::private_unstable_api::re_exports::{TextInput, WindowInner};

    let inner = WindowInner::from_pub(app.window());
    let Some(item) = inner.focus_item.borrow().upgrade() else {
        return false;
    };
    let Some(input) = item.downcast::<TextInput>() else {
        return false;
    };
    let adapter = inner.window_adapter();
    match action {
        "copy" => {
            input.as_pin_ref().copy(&adapter, &item);
            true
        }
        "paste" => {
            input.as_pin_ref().paste(&adapter, &item);
            true
        }
        "select-all" => {
            input.as_pin_ref().select_all(&adapter, &item);
            true
        }
        _ => false,
    }
}

/// Adds a pane of `kind` beside the largest seat: to its right when that
/// seat is wide enough to halve across, else below it.
pub(crate) fn add_pane(state: &mut Studio, kind: PaneKind) {
    let seats = state.dock_layout().seats;
    let Some(biggest) = seats
        .iter()
        .max_by(|a, b| (a.width * a.height).total_cmp(&(b.width * b.height)))
    else {
        return;
    };
    let across = biggest.width >= SEAT_MIN_W * 2.0;
    let down = biggest.height >= SEAT_MIN_H * 2.0;
    let side = if biggest.width >= biggest.height && (across || !down) {
        DockSide::Right
    } else {
        DockSide::Bottom
    };
    let Some(path) = state.dock.leaf_path(biggest.index.max(0) as usize) else {
        return;
    };
    state.dock.split_leaf(&path, kind, side);
}

/// How long a quit waits for an export it cancelled to stop.
const EXPORT_PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);

/// Ends what is still rendering before the process goes, so a quit in the
/// middle of an export leaves no half-written `.{name}.concat-*` file
/// beside the output: the window's export is cancelled, and the API's
/// server is stopped - its jobs cancelled, the caller of each told
/// `export.failed`, the callers hung up (#431). A render stops at its next
/// frame and removes its files on the way out; one that does not stop
/// within [`EXPORT_PATIENCE`] does not keep the quit from quitting.
fn stop_exports() {
    let mut held = None;
    Shell::with(|shell, _| {
        let mut studio = shell.studio.borrow_mut();
        held = Some((studio.host.exporter.clone(), studio.host.server.take()));
    });
    let Some((exporter, server)) = held else {
        return;
    };
    if !exporter.is_busy() && server.is_none() {
        return;
    }
    let until = std::time::Instant::now() + EXPORT_PATIENCE;
    // The server first: it cancels its own jobs, so each ends as a cancel
    // its caller can tell apart from a failure.
    if let Some(server) = server {
        log::debug!("close: stopping the API's server");
        let (stopped, wait) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("concat server stop".to_owned())
            .spawn(move || {
                server.stop();
                let _ = stopped.send(());
            });
        let _ = wait.recv_timeout(EXPORT_PATIENCE);
    }
    exporter.cancel();
    while exporter.is_busy() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if exporter.is_busy() {
        log::warn!(
            "close: wanted the export stopped before quitting, but it ran on past {}; Concat quits anyway",
            concat_log::span(EXPORT_PATIENCE)
        );
    }
}

/// Safe start: whether this launch draws on the software rasteriser
/// because the last one died while starting, and the mark that says this
/// one is starting.
///
/// Every recent release met a Windows driver that closed the app in its
/// first seconds - a new one each time (#339, #378, #389, #242) - and a
/// launch check on a CI machine meets none of them. A launch that dies
/// before it counts as started - its window drawing for a few seconds, or
/// used; see `start_watch` - leaves its mark; the next one finds it, draws
/// on WARP or lavapipe instead of the GPU, and keeps doing so for that build -
/// a driver that killed one launch kills the next, and starting on the GPU
/// every other time would crash every other time. Slower, and it opens.
/// The next build tries the GPU again: 0.2.8 kept the CPU for good, and a
/// Task Manager kill or a crash an update fixed left fast machines drawing
/// every hover on it (#476). Settings > General's GPU switch goes back
/// sooner. On Windows and Linux, which have a software rasteriser to draw
/// on. A Mac draws the window on Skia's own
/// rasteriser and keeps the compositor on Metal: an Iris Pro or a patched
/// Radeon whose Metal compiler failed as the device opened never showed a
/// window at all (#600, #423).
fn safe_start() -> (Option<concat_host::jobs::Tripwire>, bool) {
    if !cfg!(any(windows, target_os = "linux", target_os = "macos")) {
        return (None, false);
    }
    let Ok(dirs) = concat_host::AppDirs::locate() else {
        return (None, false);
    };
    let mark = dirs.data.join("startup");
    let mut preferences = prefs::Preferences::load(&dirs);
    let died = concat_host::jobs::Tripwire::tripped(&mark);
    let changed = preferences.settle_start(died, &concat_host::machine::build());
    if changed {
        preferences.save(&dirs);
    }
    // Who asked for software, said once: the window's and the compositor's
    // own lines only say that it is so. A person on a fast GPU drawing on
    // the CPU, and nothing in the log saying why, could not be told apart
    // from a driver that would not open.
    let how = "drawing in software";
    match std::env::var("CONCAT_GPU") {
        // Set before Concat started: it wins over the setting either way.
        Ok(value) if value.trim().eq_ignore_ascii_case("software") => {
            log::info!("start: {how} · CONCAT_GPU=software was set in the environment");
        }
        Ok(value) => {
            if preferences.draws_in_software() {
                log::info!(
                    "start: CONCAT_GPU={} set in the environment wins over the setting that would draw in software",
                    value.trim()
                );
            }
        }
        // The setting does not record who turned it off: the switch in
        // Settings, `--software`, or Concat 0.2.8, which turned it off for
        // good after any start that failed. So the line says all three.
        Err(_) if preferences.software_gpu => {
            log::info!(
                "start: {how} · the setting that draws on the GPU is off (turned off in Settings, by --software, or by Concat 0.2.8 after a start that failed)"
            );
        }
        // The launch that set it has said so in `settle_start` already.
        Err(_) if preferences.software_after_crash.is_some() && !changed => {
            log::warn!("start: {how} · the last launch of this build closed while starting");
        }
        Err(_) => {}
    }
    if preferences.draws_in_software() && std::env::var_os("CONCAT_GPU").is_none() {
        // SAFETY: on a desk the process is single-threaded here, as for the
        // scale above.
        unsafe { std::env::set_var("CONCAT_GPU", "software") };
    }
    // Said on every launch it holds, not only the first: the person on
    // the CPU is the one who wants to know why the window is slow.
    let safe = preferences.software_after_crash.is_some() && !preferences.software_gpu;
    (Some(concat_host::jobs::Tripwire::arm(&mark)), safe)
}

/// `concat --software`: Settings > General's GPU switch turned off before
/// the window opens, so this launch and every one after it draws in
/// software - the way into a window that a driver draws as coloured
/// squares, where the switch itself cannot be seen. The switch turns it
/// back on. Nothing where [`safe_start`] has no software rasteriser.
pub fn draw_in_software() {
    if !cfg!(any(windows, target_os = "linux", target_os = "macos")) {
        log::warn!(
            "start: --software asked to draw in software, but there is no software rasteriser here; nothing changed"
        );
        return;
    }
    let Ok(dirs) = concat_host::AppDirs::locate() else {
        return;
    };
    let mut preferences = prefs::Preferences::load(&dirs);
    if !preferences.software_gpu {
        log::warn!("start: drawing in software from now on, as --software asks");
        preferences.software_gpu = true;
        preferences.save(&dirs);
    }
}

/// Ends the process with `code`, the log flushed first, and the threads
/// still running - the GPU's, the engine's, the audio output's - not
/// waited on.
///
/// On Linux it is `_exit`, not `exit`: `exit` runs the C libraries' exit
/// handlers under those threads, and they are not written for it - most
/// likely Mesa's llvmpipe, tearing its LLVM down while its rasteriser
/// threads are still drawing. On an arm64 machine with no GPU,
/// v0.2.7-rc.2's `concat --smoke` logged "smoke: ok" and then died of a
/// segmentation fault on its way out; a person closing the window there
/// would have had the same crash. Nothing those handlers do is anything
/// a closing app needs: the log is flushed here, and the files a project
/// writes are written before the window closes.
///
/// On a Mac too, for the C++ libraries' static destructors: whisper.cpp's
/// Metal device is a static whose destructor asserts that every Metal
/// buffer was freed, and the model a caption loaded stays loaded for the
/// rest of the run - so a quit after any transcription died of SIGABRT in
/// `exit`, and macOS said Concat had quit unexpectedly. macOS ends an app
/// that way itself when it opts into sudden termination.
fn leave(code: i32) -> ! {
    // The log's last line: a run that got here ended in order, whatever
    // its code, and the next run reads the lack of this line as a crash.
    concat_host::logs::end();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        // SAFETY: `_exit` ends the process there and then; nothing of
        // this one's is touched after it.
        unsafe { libc::_exit(code) }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::close_window;
    use std::cell::{Cell, RefCell};
    use std::path::Path;

    use concat_host::{Session, projects};

    /// A scratch folder that removes itself when the test ends, pass, fail or
    /// panic. Its name carries the process id and the thread's so two tests
    /// running at once never share one, and it sits under `temp_dir`, which
    /// the isolated run points into the approved directory.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "concat-close-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("a scratch folder");
            Self(path)
        }

        fn location(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            // Best effort: a leftover scratch must not fail a run that its
            // test already decided.
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Saves the session the slot holds and, only when the write lands, lets
    /// it go - the contract `Studio::close_project` keeps for every way out.
    /// The write is `concat_host`'s own, so nothing here fabricates a
    /// failure or a success.
    fn save_then_release(slot: &RefCell<Option<Session>>) -> Result<(), String> {
        let mut slot = slot.borrow_mut();
        let result = match slot.as_mut() {
            Some(session) => session.save(None),
            None => Ok(()),
        };
        if result.is_ok() {
            *slot = None;
        }
        result
    }

    fn tracks(session: &Session) -> usize {
        session.project().active().tracks.len()
    }

    /// The regression this gate exists for, over a real project on disk: a
    /// close used to hide the window and quit whatever the save did. The
    /// write here is `concat_host`'s own - a real [`Session`] through
    /// `projects::save` - and it is made to fail by a directory standing
    /// where the manifest must go, a block at the destination the save
    /// renames onto, so the failure holds whatever the save calls its
    /// temporary file (the old `.saving` or the current per-call name). A
    /// failed write must leave the session open, keep the edit it holds and
    /// never leave; the retry, unblocked, must land the edit and then leave.
    ///
    /// The gate is what is under test, not a Slint handler: there is no
    /// window, no event loop and no `Studio` here, only the real session and
    /// the real filesystem.
    #[test]
    fn a_failed_save_keeps_the_real_session_and_its_edit() {
        let scratch = Scratch::new("session");
        let info = projects::create(
            &scratch.location(),
            "Closing",
            1920,
            1080,
            30,
            1,
            [0, 0, 0, 255],
        )
        .expect("creates the project");
        let manifest = projects::manifest_path(Path::new(&info.path));

        // A real session, saved once; then an edit that lives in memory
        // only, so the disk holds the project without it.
        let mut session = Session::open_info(&info).expect("opens the session");
        let unedited = tracks(&session);
        session.save(None).expect("the baseline write lands");
        let baseline = std::fs::read(&manifest).expect("reads the baseline manifest");
        session
            .apply(concat_project::Command::AddTrack { bottom: false })
            .expect("adds a track");
        let edited = tracks(&session);
        assert_eq!(edited, unedited + 1, "the edit really changed the project");

        // Block the destination: a directory where the manifest must go. The
        // save writes its temporary, flushes it, and cannot rename it over a
        // directory, so it fails for real and leaves no partial manifest.
        std::fs::remove_file(&manifest).expect("removes the manifest");
        std::fs::create_dir(&manifest).expect("blocks the manifest path");

        let slot = RefCell::new(Some(session));
        let left = Cell::new(false);
        let outcome = close_window(|| save_then_release(&slot), || left.set(true));

        let failed_at = manifest.display().to_string();
        assert!(outcome.is_err(), "a blocked write is a failure");
        assert!(
            outcome.as_ref().unwrap_err().contains(failed_at.as_str()),
            "the failure is the real one from the blocked destination: {outcome:?}"
        );
        assert!(manifest.is_dir(), "the block is untouched, nothing landed");
        {
            let held = slot.borrow();
            let session = held.as_ref().expect("the session is kept");
            assert_eq!(
                tracks(session),
                edited,
                "the kept session still holds the edit"
            );
        }
        assert!(!left.get(), "nothing leaves on a failed save");

        // Restore the baseline that the test removed to install its block.
        // This checks recovery; it does not claim that a manifest deleted
        // by the test itself was preserved by the failed write.
        std::fs::remove_dir(&manifest).expect("clears the block");
        std::fs::write(&manifest, &baseline).expect("restores the manifest");
        let reopened = Session::open_info(&info).expect("reopens the old document");
        assert_eq!(
            tracks(&reopened),
            unedited,
            "the failed write saved nothing over the old one"
        );
        drop(reopened);

        // The retry, unblocked: the same gate, now landing. Only a landed
        // save lets the session go and leaves, and the edit is on disk for
        // the next open.
        let outcome = close_window(|| save_then_release(&slot), || left.set(true));
        assert!(outcome.is_ok(), "the retry lands: {outcome:?}");
        assert!(slot.borrow().is_none(), "a landed save lets the session go");
        assert!(left.get(), "and only then leaves");
        let reopened = Session::open_info(&info).expect("reopens the saved project");
        assert_eq!(
            tracks(&reopened),
            edited,
            "the edit is on disk after the retry"
        );
    }

    /// Exercise the capture-before-dispatch contract with real session
    /// snapshots: a queued autosave must not replace the newer close save,
    /// even if its worker only starts writing after close has succeeded.
    #[test]
    fn a_delayed_autosave_cannot_replace_the_close_snapshot() {
        let scratch = Scratch::new("ordered-close");
        let info = projects::create(
            &scratch.location(),
            "Ordered",
            1920,
            1080,
            30,
            1,
            [0, 0, 0, 255],
        )
        .expect("creates the project");
        let mut session = Session::open_info(&info).expect("opens the session");
        let (old_path, old_document) = session.prepare_save(None);
        let old_ticket = projects::ticket();
        session
            .apply(concat_project::Command::AddTrack { bottom: false })
            .expect("adds the unsaved track");
        let edited = tracks(&session);
        let (new_path, new_document) = session.prepare_save(None);
        let new_ticket = projects::ticket();

        let (release, delayed) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            delayed.recv().expect("releases the delayed autosave");
            projects::save_ordered(&old_path, &old_document, old_ticket)
        });
        let left = Cell::new(false);
        let outcome = close_window(
            || projects::save_ordered(&new_path, &new_document, new_ticket).map(|_| ()),
            || left.set(true),
        );
        // Always release and join the worker before asserting, including
        // when the close write unexpectedly fails.
        release.send(()).expect("releases the worker");
        let late = worker.join().expect("the worker completes");
        assert!(outcome.is_ok(), "the close save succeeds: {outcome:?}");
        assert!(left.get());
        assert_eq!(late, Ok(projects::Saved::Superseded));
        let reopened = Session::open_info(&info).expect("reopens the latest snapshot");
        assert_eq!(tracks(&reopened), edited, "the last edit survives close");
    }

    /// The version switch schedules its relaunch inside the leave, so a
    /// failed save starts no replacement build over the running one.
    #[test]
    fn a_failed_save_does_not_schedule_the_relaunch() {
        let relaunched = Cell::new(false);
        let outcome = close_window(
            || Err("could not write the project".to_owned()),
            || relaunched.set(true),
        );
        assert!(outcome.is_err());
        assert!(!relaunched.get(), "nothing is relaunched on a failed save");
    }
}
