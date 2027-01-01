// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! What the window remembers between runs, as one small JSON file in the
//! app's config directory. None of it is project state: the theme, which
//! models are chosen, which languages. A missing file is the defaults,
//! never an error. One that is there and will not read - held a moment by
//! an antivirus or a sync client, most often on Windows - is waited on
//! briefly, and if it still will not read this run is on the defaults and
//! writes nothing over it until it has read it: a passing lock used to put
//! every setting back to its default, and the next save made that stick.
//!
//! A save writes what this run changed and leaves the rest as the file has
//! it now, so two windows open at once each keep what the other chose
//! rather than the last to save putting back everything the other changed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use concat_doc::model::{Color, TextAlign, TextCase, TextRun, Title};
use concat_host::AppDirs;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const FILE: &str = "settings.json";

/// The pauses between tries at a settings file that is there and will not
/// read: about a second in all, which outlasts the scan of an antivirus or
/// the upload of a sync client, and costs nothing when the file reads.
const PATIENCE: [Duration; 5] = [
    Duration::from_millis(50),
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(300),
    Duration::from_millis(350),
];

/// A load in this process has waited the whole of [`PATIENCE`] on the file
/// and given up. A launch loads the settings three times before the window
/// is up; a file that will not read at all - a folder in its place, no
/// permission - would cost a second each time, so the loads after the
/// first that gave up try once.
static GAVE_UP: AtomicBool = AtomicBool::new(false);

/// Keys an older build wrote that mean nothing now. A save leaves other
/// keys it does not know as the file has them - a newer build's settings
/// outlive a run of an older one - but these it lets go; see
/// [`Preferences::software_gpu`].
const RETIRED: [&str; 2] = ["softwareGpu", "drawInSoftware"];

/// The keys whose value is a set of choices made one at a time - the
/// voiceover panel's, the server's, each rebound shortcut - which a save
/// merges entry by entry. Every other value goes whole, the layout above
/// all: half of one window's docks and half of another's is neither.
const BY_ENTRY: [&str; 5] = [
    "voiceover",
    "server",
    "keybinds",
    "laneSizes",
    "newLaneSizes",
];

/// The interface sizes Settings > Appearance offers after System, each a
/// percent of the display's own scale, which the window is drawn at times
/// this; smallest first. The one list: the dropdown's labels are made from
/// it, the saved `uiScale` is read against it and the guard for a size too
/// big for the screen steps down it. System - nothing remembered, a
/// percent no longer here, or no settings file
/// at all - leaves the window at the scale the platform hands it. 110 is
/// for a 1x desk where 100 reads small and 125 is a size too far.
pub const UI_SCALES: [u32; 6] = [100, 110, 125, 150, 175, 200];

/// A title's look as the settings file keeps it: every field of a title,
/// colours as `#rrggbb` or `#rrggbbaa`. A field missing from the file is
/// the default title's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TitleLook {
    pub content: String,
    pub font_family: String,
    pub font_size: f64,
    pub font_weight: f64,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub color: String,
    pub opacity: f64,
    /// `left`, `center` or `right`.
    pub align: String,
    /// `upper`, `lower`, `sentence` or `original`.
    pub case: String,
    pub line_height: f64,
    pub tracking: f64,
    pub max_width: f64,
    pub max_height: f64,
    pub stroke_color: String,
    pub stroke_width: f64,
    pub shadow: bool,
    /// The plate behind the words; none for none.
    pub plate: Option<String>,
    pub plate_padding_x: f64,
    pub plate_padding_y: f64,
    pub plate_radius: f64,
    /// What the letters wear beyond the fields above.
    pub finish: Option<concat_host::finish::FinishForm>,
    pub runs: Vec<TitleLookRun>,
}

/// Some of a kept look's words in a look of their own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TitleLookRun {
    pub start: u32,
    pub end: u32,
    pub color: Option<String>,
    pub font_scale: Option<f64>,
    pub font_weight: Option<f64>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strikethrough: Option<bool>,
    pub stroke_color: Option<String>,
}

impl Default for TitleLook {
    fn default() -> TitleLook {
        TitleLook::from_title(&Title::default())
    }
}

impl TitleLook {
    /// A title's look, to keep.
    pub fn from_title(title: &Title) -> TitleLook {
        let hex = crate::doc_view::hex;
        TitleLook {
            content: title.content.clone(),
            font_family: title.font_family.clone(),
            font_size: title.font_size,
            font_weight: title.font_weight,
            italic: title.italic,
            underline: title.underline,
            strikethrough: title.strikethrough,
            color: hex(title.color),
            opacity: title.opacity,
            align: match title.align {
                TextAlign::Left => "left",
                TextAlign::Right => "right",
                TextAlign::Center | TextAlign::Unknown(_) => "center",
            }
            .to_owned(),
            case: match title.case {
                TextCase::Upper => "upper",
                TextCase::Lower => "lower",
                TextCase::Sentence => "sentence",
                TextCase::Original | TextCase::Unknown(_) => "original",
            }
            .to_owned(),
            line_height: title.line_height,
            tracking: title.tracking,
            max_width: title.max_width,
            max_height: title.max_height,
            stroke_color: hex(title.stroke_color),
            stroke_width: title.stroke_width,
            shadow: title.shadow,
            plate: title.plate.map(hex),
            plate_padding_x: title.plate_padding_x,
            plate_padding_y: title.plate_padding_y,
            plate_radius: title.plate_radius,
            finish: title
                .finish
                .as_deref()
                .map(concat_host::finish::FinishForm::of),
            runs: title
                .runs
                .iter()
                .map(|run| TitleLookRun {
                    start: run.start,
                    end: run.end,
                    color: run.color.map(hex),
                    font_scale: run.font_scale,
                    font_weight: run.font_weight,
                    italic: run.italic,
                    underline: run.underline,
                    strikethrough: run.strikethrough,
                    stroke_color: run.stroke_color.map(hex),
                })
                .collect(),
        }
    }

    /// The title the kept look makes. Numbers a hand-edited file put out of
    /// their range are held to it, and a colour that does not read is the
    /// default title's.
    pub fn to_title(&self) -> Title {
        let base = Title::default();
        let colour =
            |text: &str, fallback: Color| crate::doc_view::parse_hex(text).unwrap_or(fallback);
        let finite = |value: f64, fallback: f64| if value.is_finite() { value } else { fallback };
        let runs = self
            .runs
            .iter()
            .map(|run| TextRun {
                start: run.start,
                end: run.end,
                color: run.color.as_deref().and_then(crate::doc_view::parse_hex),
                font_scale: run
                    .font_scale
                    .map(|scale| finite(scale, 1.0).clamp(0.1, 10.0)),
                font_weight: run
                    .font_weight
                    .map(|weight| finite(weight, 400.0).clamp(100.0, 900.0)),
                italic: run.italic,
                underline: run.underline,
                strikethrough: run.strikethrough,
                stroke_color: run
                    .stroke_color
                    .as_deref()
                    .and_then(crate::doc_view::parse_hex),
            })
            .collect();
        Title {
            runs: crate::presets::tidy_runs(runs, &self.content),
            content: self.content.clone(),
            font_family: if self.font_family.trim().is_empty() {
                base.font_family.clone()
            } else {
                self.font_family.clone()
            },
            font_size: finite(self.font_size, base.font_size).clamp(0.005, 1.0),
            font_weight: finite(self.font_weight, base.font_weight).clamp(100.0, 900.0),
            italic: self.italic,
            underline: self.underline,
            strikethrough: self.strikethrough,
            color: colour(&self.color, base.color),
            opacity: finite(self.opacity, 1.0).clamp(0.0, 1.0),
            align: match self.align.as_str() {
                "left" => TextAlign::Left,
                "right" => TextAlign::Right,
                _ => TextAlign::Center,
            },
            case: match self.case.as_str() {
                "upper" => TextCase::Upper,
                "lower" => TextCase::Lower,
                "sentence" => TextCase::Sentence,
                _ => TextCase::Original,
            },
            line_height: finite(self.line_height, base.line_height).max(0.5),
            tracking: finite(self.tracking, 0.0),
            max_width: finite(self.max_width, 0.0).max(0.0),
            max_height: finite(self.max_height, 0.0).max(0.0),
            stroke_color: colour(&self.stroke_color, base.stroke_color),
            stroke_width: finite(self.stroke_width, 0.0).max(0.0),
            shadow: self.shadow,
            plate: self.plate.as_deref().and_then(crate::doc_view::parse_hex),
            plate_padding_x: finite(self.plate_padding_x, base.plate_padding_x).max(0.0),
            plate_padding_y: finite(self.plate_padding_y, base.plate_padding_y).max(0.0),
            plate_radius: finite(self.plate_radius, base.plate_radius).max(0.0),
            finish: self
                .finish
                .as_ref()
                .and_then(|finish| finish.doc().ok())
                .map(Box::new),
            words: Vec::new(),
            word_looks: None,
        }
    }
}

/// The workspace as the last session left it: each dock, and the window.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SavedLayout {
    /// The dock a wide window shows.
    pub wide: Option<crate::dock::SavedDock>,
    /// The dock a narrow one shows; see `studio::COMPACT_WIDTH`.
    pub compact: Option<crate::dock::SavedDock>,
    /// The window's size in logical pixels when it was last not maximised,
    /// so a maximised window restored comes back to that size.
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub maximized: bool,
}

/// The steps a scrubbed playhead moves in while the toolbar's playhead
/// snap is on: where it lands when no snap target is in reach. Counted
/// from the timeline's start, in timeline time, so frame 300 of a step of
/// one frame is frame 300 exactly, whatever the rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlayheadStep {
    /// No steps: the playhead goes where the hand puts it, unless a snap
    /// target is in reach.
    Smooth,
    /// One frame of the timeline's own rate.
    #[default]
    Frame,
    Frames5,
    Frames10,
    HalfSecond,
    Second,
}

impl PlayheadStep {
    /// Every step, in the order Settings lists them.
    pub const ALL: [PlayheadStep; 6] = [
        PlayheadStep::Smooth,
        PlayheadStep::Frame,
        PlayheadStep::Frames5,
        PlayheadStep::Frames10,
        PlayheadStep::HalfSecond,
        PlayheadStep::Second,
    ];

    /// Where this step sits in [`PlayheadStep::ALL`]: the row Settings
    /// shows it on.
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|step| *step == self).unwrap_or(0)
    }

    /// The step on Settings' row `index`; `None` for a row there is not.
    pub fn at(index: usize) -> Option<PlayheadStep> {
        Self::ALL.get(index).copied()
    }

    /// The grid this step lands on at a timeline of `rate`: a rate, and
    /// how many of its frames one step is. `None` for no steps.
    pub fn grid(self, rate: concat_doc::Rate) -> Option<(concat_doc::Rate, i64)> {
        match self {
            PlayheadStep::Smooth => None,
            PlayheadStep::Frame => Some((rate, 1)),
            PlayheadStep::Frames5 => Some((rate, 5)),
            PlayheadStep::Frames10 => Some((rate, 10)),
            PlayheadStep::HalfSecond => concat_doc::Rate::new(2, 1).ok().map(|half| (half, 1)),
            PlayheadStep::Second => concat_doc::Rate::new(1, 1).ok().map(|whole| (whole, 1)),
        }
    }
}

/// A release somebody was offered and said Later to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePutOff {
    /// Its number, `0.2.16`.
    pub version: String,
    /// When, in seconds since 1970.
    pub at: u64,
}

/// Remembered preferences.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    /// The dark theme. `None` is the app's default, which is dark.
    pub dark: Option<bool>,
    /// The accent, by the lower-cased name the theme lists it under —
    /// "lime", "sky", ... — or as "#rrggbb" for a colour picked by hand.
    /// `None`, or a name no longer on the list, is the first one, which is
    /// Lime.
    pub accent: Option<String>,
    /// The playhead's colour the accent's way: the lower-cased name of one
    /// of the accents - "sky", ... - worn as each palette has it, or
    /// "#rrggbb" for a colour picked by hand in Settings > Appearance.
    /// `None`, or a name no longer on the list, is the palette's own, which
    /// is Lime.
    pub playhead: Option<String>,
    /// The chosen transcriber model id, e.g. "base.en".
    pub transcriber_model: Option<String>,
    /// The language the captions sheet last asked the transcriber for, by
    /// whisper's code ("id", "de", ...). `None` is whisper's to hear, and
    /// so is a code whisper no longer knows.
    pub caption_language: Option<String>,
    /// The caption style captions are set in, by id; `None` and a style no
    /// longer installed are Classic.
    pub caption_look: Option<String>,
    /// The chosen speech model id.
    pub tts_model: Option<String>,
    /// The chosen voice id.
    pub tts_voice: Option<i32>,
    /// The interface's locale code ("de", "pt-BR", ...); absent is English.
    pub locale: Option<String>,
    /// The folder the last project made from the start screen went in, as
    /// an absolute path with nothing around it: what the new-project
    /// sheet's Location starts at. Read through
    /// [`Preferences::project_folder`], which answers only while it is a
    /// folder; written through [`Preferences::remember_project_folder`].
    pub last_project_location: Option<String>,
    /// The interface size picked in Settings > Appearance, as a percent of
    /// the display's own scale: one of [`UI_SCALES`]. `None` - written when
    /// System is picked, and what a file from before the choice existed
    /// reads as - is the display's own. A number the list does not have is
    /// System too, and stays in the file until the next pick. The window is
    /// set to the display's factor times [`Preferences::size_multiplier`] of
    /// it; see `platform::apply_ui_scale`.
    /// https://github.com/jub0t/Concat/issues/320
    pub ui_scale: Option<u32>,
    /// Package ids starred in the effect libraries, in no order. One list
    /// across all three shelves: a star is a fact about a package, and which
    /// library it happens to be filed in is not part of it.
    #[serde(default)]
    pub favourites: Vec<String>,
    /// The playhead stops at the end of the content instead of going where
    /// it is put. Off by default: a click past the last clip lands there, so
    /// a clip can be dropped at the playhead beyond everything else.
    pub playhead_stops_at_end: bool,
    /// A click on a clip or on an empty lane sends the playhead there, as
    /// a click on the ruler does. `None` is on, the way the timeline has
    /// always answered a click. Off, the ruler alone moves the playhead and
    /// a click in the lanes only selects: for whoever picks clips all over
    /// the cut and wants the monitor left where it was. Read it through
    /// [`Preferences::click_moves_playhead`].
    pub click_moves_playhead: Option<bool>,
    /// The playhead scrubs in steps rather than smoothly: within a few
    /// pixels of the timeline's start, a clip's edge, a beat or a key of
    /// the selected clip, it lands on it, and anywhere else it lands on the
    /// nearest step of [`Preferences::playhead_step`], a frame until
    /// Settings says otherwise. `None` is on. Off, it goes exactly where
    /// the hand puts it. Its own switch on the timeline's toolbar, apart
    /// from the one for clips: clips can snap while the playhead moves
    /// freely, or the other way round. Read it through
    /// [`Preferences::playhead_snaps`].
    pub playhead_snap: Option<bool>,
    /// How far apart the steps of a stepped scrub are; see `playhead_snap`.
    /// `None` is a frame of the timeline's rate. Read it through
    /// [`Preferences::playhead_step`].
    pub playhead_step: Option<PlayheadStep>,
    /// Whether the library's packs are brought level at start: the
    /// effects, filters and transitions beyond the built-ins, fetched from
    /// the Hub; see concat_host::packs. `None` is on. Off, no request is
    /// made and the shelves keep the packs they already have.
    pub library_sync: Option<bool>,
    /// Whether a launch asks GitHub for a newer release, to offer it; see
    /// `panes::update`. `None` is on. Read it through
    /// [`Preferences::checks_for_updates`].
    pub update_check: Option<bool>,
    /// The release last put off, and when.
    pub update_put_off: Option<UpdatePutOff>,
    /// Drawing in software: the window and the compositor on the
    /// platform's software rasteriser (WARP, lavapipe) instead of the GPU,
    /// as the person chose by turning Hardware acceleration off in
    /// Settings > General. Kept until they turn it back. Read at launch.
    ///
    /// Not the keys earlier builds wrote, `softwareGpu` and
    /// `drawInSoftware`: a safe start set the one and `--software` the
    /// other, for good, and nothing can tell those from a choice. Left
    /// behind, they give every machine trapped on the CPU one more go on
    /// its GPU - a hover drew a 14700K at "Very High" power (#476) - and
    /// a GPU that still dies starting puts it back in software by itself.
    #[serde(rename = "hardwareAccelerationOff")]
    pub software_gpu: bool,
    /// The build whose launch died while starting, which put the window in
    /// software by itself (see `safe_start`): until another build starts,
    /// or the person turns the GPU back on. A crash that an update fixed -
    /// the stray dxcompiler.dll of #418 - or a driver that a later one did
    /// would otherwise leave Concat on the CPU for good.
    pub software_after_crash: Option<String>,
    /// The graphics card a frame was left unfinished on - one it never
    /// finished, or a run that ended waiting for one, most likely with the
    /// machine frozen (see `concat_host::gpu_hang`) - which keeps Concat
    /// in software, every GPU left alone, until the person turns
    /// Hardware acceleration back on. Not undone by an update, as a crash while starting
    /// is: a card that hangs takes the whole machine with it, on every
    /// try (#994).
    pub gpu_hung: Option<String>,
    /// Who was signed in to the Hub when Concat last heard: their name,
    /// their name on the Hub and their page there. Only what the account
    /// button and its menu show, so they are right before the Hub answers
    /// and with no network; the sign-in itself is in the system's store
    /// for secrets, never here.
    pub hub_name: Option<String>,
    pub hub_username: Option<String>,
    pub hub_profile: Option<String>,
    pub hub_picture: Option<String>,
    /// The magnetic timeline: a delete and a trim close the gap they would
    /// leave, on the lane they happen on. Off by default on a desk, because
    /// a gap is sometimes the point; ⇧⌫ ripples either way.
    /// https://github.com/jub0t/Concat/issues/106
    pub magnetic: bool,
    /// Trim follow: while a clip's edge is dragged, the playhead rides the
    /// edge, so the monitor shows the exact frame the cut lands on. Off by
    /// default; the tray's button beside the hand turns it on.
    pub trim_follow: bool,
    /// The preview axis: the monitor shows the frame under the pointer as
    /// it crosses the lanes, the playhead staying where it is. Off by
    /// default: a monitor that jumps with the pointer startles whoever has
    /// not asked for it, and the tray's button is where they ask.
    pub preview_axis: bool,
    /// The preview axis plays the sound under the pointer too. Off by
    /// default: a burst of sound on every pass of the pointer is a lot to
    /// ask of a room.
    pub preview_axis_audio: bool,
    /// The VU meters at the timeline's right edge. `None` is shown: how
    /// loud the cut plays is worth seeing before anyone thinks to ask, and
    /// the tray's meter button puts them away.
    pub vu_meters: Option<bool>,
    /// Where model downloads look first: a `SourcePreference` by name.
    /// Absent is automatic.
    pub download_source: Option<String>,
    /// The base URL a custom download source appends a model's file to.
    pub download_base: Option<String>,
    /// The Concat API on a socket while the window is open.
    #[serde(default)]
    pub server: ServerPrefs,
    /// The look new titles start from and generated captions are set in,
    /// kept from a title by the Text panel's "Use for new titles"; its
    /// words are empty. None starts titles in the bundled face.
    pub title_look: Option<TitleLook>,
    /// What the log records, by the name concat_host::logs reads: `info`
    /// unless the Settings sheet was asked for more or less. CONCAT_LOG in
    /// the environment overrides it for one run.
    pub log_level: Option<String>,
    /// How the voiceover panel was last set up.
    #[serde(default)]
    pub voiceover: VoiceoverPrefs,
    /// Settings > General's "Remember layout": the next launch opens with
    /// the panels where this one left them, and the window at its size.
    /// `None` is on; read it through [`Preferences::remembers_layout`].
    pub remember_layout: Option<bool>,
    /// The arrangement that is remembered, while the switch is on.
    pub layout: Option<SavedLayout>,
    /// Rebound shortcuts, by action id: the chord each was given, or ""
    /// for an action a rebind left with none. Absent is the shipped
    /// chord — the file holds what moved, not the whole table. Written
    /// by Settings › Shortcuts; resolved in [`crate::keymap`].
    #[serde(default)]
    pub keybinds: BTreeMap<String, String>,
    /// Export › Browse destinations remembered per project path. Absent
    /// means the project's own folder (#750 / #836).
    #[serde(default)]
    pub export_folders: BTreeMap<String, String>,
    /// The heights picked for lanes on the timeline, per project path, by
    /// lane id: "small", "medium" or "large". Absent is Auto.
    #[serde(default)]
    pub lane_sizes: BTreeMap<String, BTreeMap<String, String>>,
    /// The height a lane starts at once something is first laid on it, by
    /// what it holds - "audio" or "picture" - as last picked for a lane
    /// of that kind. Absent is Auto.
    #[serde(default)]
    pub new_lane_sizes: BTreeMap<String, String>,
    /// What this run knows of the file; see [`OnDisk`].
    #[serde(skip)]
    disk: OnDisk,
}

/// What a run knows of the settings file: how the settings stood when it
/// last read or wrote it, so a save can tell this run's changes from
/// another window's, and whether it has managed to read it at all.
#[derive(Default)]
struct OnDisk(Mutex<Seen>);

#[derive(Clone, Default)]
struct Seen {
    /// The settings as last read from the file or written to it, in the
    /// file's own shape. `None` for preferences that never came from the
    /// file, whose starting point is the defaults.
    last: Option<Map<String, Value>>,
    /// The file was there and would not read, so this run is on the
    /// defaults, and nothing it saves may go over the file until a save
    /// has read it.
    unread: bool,
}

impl OnDisk {
    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Clone for OnDisk {
    fn clone(&self) -> Self {
        OnDisk(Mutex::new(self.seen().clone()))
    }
}

impl std::fmt::Debug for OnDisk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let seen = self.seen();
        f.debug_struct("OnDisk")
            .field("read", &seen.last.is_some())
            .field("unread", &seen.unread)
            .finish()
    }
}

/// The voiceover panel's choices, kept from one take to the next and one
/// run to the next: a microphone picked once stays picked.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VoiceoverPrefs {
    /// The microphone, by the name the system gives it. None, or one that
    /// is no longer plugged in, is the system's default.
    pub device: Option<String>,
    /// Three seconds counted in before a take starts. On by default: the
    /// breath before the first word is what a count-in is for.
    pub countdown: bool,
    /// The timeline is silent while a take records, so the speakers do not
    /// bleed into the microphone. On by default; off is for headphones.
    pub mute: bool,
    /// The input gain, in decibels.
    pub gain_db: f32,
    /// How fast the teleprompter scrolls: 0 slow, 1 steady, 2 fast.
    pub prompt_speed: u8,
}

impl Default for VoiceoverPrefs {
    fn default() -> Self {
        VoiceoverPrefs {
            device: None,
            countdown: true,
            mute: true,
            gain_db: 0.0,
            prompt_speed: 1,
        }
    }
}

impl Preferences {
    /// Whether the timeline shows its VU meters; see `vu_meters`.
    pub fn meters_shown(&self) -> bool {
        self.vu_meters.unwrap_or(true)
    }

    /// Whether a click in the lanes moves the playhead; see the field of
    /// the same name.
    pub fn click_moves_playhead(&self) -> bool {
        self.click_moves_playhead.unwrap_or(true)
    }

    /// Whether a scrubbed playhead snaps and steps; see `playhead_snap`.
    pub fn playhead_snaps(&self) -> bool {
        self.playhead_snap.unwrap_or(true)
    }

    /// The steps a scrubbed playhead moves in while it snaps; see
    /// `playhead_step`.
    pub fn playhead_step(&self) -> PlayheadStep {
        self.playhead_step.unwrap_or_default()
    }

    /// Whether a launch looks for a newer release; see `update_check`.
    pub fn checks_for_updates(&self) -> bool {
        self.update_check.unwrap_or(true)
    }

    /// Whether the library's packs are fetched; see `library_sync`.
    pub fn syncs_library(&self) -> bool {
        self.library_sync.unwrap_or(true)
    }

    /// Which of `names` — the theme's accents, in its order — the remembered
    /// accent is. The first when nothing is remembered, and the first when
    /// the name is one the list no longer has: it is the default, and a
    /// choice that has gone away should fall back to the default rather
    /// than to whatever happens to sit at its old position.
    pub fn accent_index(&self, names: impl IntoIterator<Item = impl AsRef<str>>) -> usize {
        let Some(wanted) = self.accent.as_deref().map(str::trim) else {
            return 0;
        };
        names
            .into_iter()
            .position(|name| Self::accent_id(name.as_ref()) == wanted.to_lowercase())
            .unwrap_or(0)
    }

    /// The id an accent is remembered under: its name, lower-cased, so the
    /// file reads `"accent": "sky"` and a hand-typed capital still matches.
    pub fn accent_id(name: &str) -> String {
        name.trim().to_lowercase()
    }

    /// The remembered accent when it is a colour rather than a name: the
    /// hex, for the caller to parse. A hash is what tells the two apart,
    /// and no name on the list starts with one.
    pub fn custom_accent(&self) -> Option<&str> {
        self.accent
            .as_deref()
            .map(str::trim)
            .filter(|text| text.starts_with('#'))
    }

    /// The Scale row's choice for the remembered size; see
    /// [`Preferences::scale_row`].
    pub fn chosen_row(&self) -> usize {
        Self::scale_row(self.ui_scale)
    }

    /// The Scale row's choice for a size: 0, System, for none, and for a
    /// percent the list no longer has - a choice that has gone falls back
    /// to the default, not to whatever sits at its old place - and the
    /// percent's place in [`UI_SCALES`] after System otherwise.
    pub fn scale_row(percent: Option<u32>) -> usize {
        percent
            .and_then(|percent| UI_SCALES.iter().position(|known| *known == percent))
            .map_or(0, |place| place + 1)
    }

    /// The size on the Scale row's choice `row`, as the window hands it:
    /// none for System, for a row before it and for one past the list.
    pub fn scale_at(row: i32) -> Option<u32> {
        let place = usize::try_from(row).ok()?.checked_sub(1)?;
        UI_SCALES.get(place).copied()
    }

    /// What the display's own scale is multiplied by for a size.
    pub fn size_multiplier(percent: u32) -> f64 {
        f64::from(percent) / 100.0
    }

    /// The largest size on [`UI_SCALES`], no larger than `percent`, that
    /// leaves the window at least `least` of the screen: `room` is the
    /// screen at the display's own scale, both in the window's units. None
    /// when not even the smallest does, which is the display's own. A
    /// saved size picked on a large monitor is brought down this way on a
    /// small one, rather than opening a window larger than the screen with
    /// the Settings sheet, the only way back, out of reach.
    pub fn scale_that_fits(percent: u32, room: (f64, f64), least: (f64, f64)) -> Option<u32> {
        UI_SCALES
            .iter()
            .rev()
            .copied()
            .filter(|size| *size <= percent)
            .find(|size| {
                let factor = Self::size_multiplier(*size);
                room.0 / factor >= least.0 && room.1 / factor >= least.1
            })
    }
}

/// The Settings sheet's Automation page: whether the API is served while the
/// window is open, where, and behind which token.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ServerPrefs {
    /// Serve while the window is open.
    pub enabled: bool,
    /// The TCP address JSON-RPC lines are served on.
    pub listen: String,
    /// What a connection presents first. Empty means none chosen: the
    /// server makes one up each time it starts. Only ever a token that
    /// passed the check, since Apply refuses one that does not.
    pub token: String,
}

impl Default for ServerPrefs {
    fn default() -> Self {
        ServerPrefs {
            enabled: false,
            listen: DEFAULT_LISTEN.to_owned(),
            token: String::new(),
        }
    }
}

/// Where the window's server listens unless told otherwise: loopback, on
/// the port `concat-cli serve` uses too.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7420";

impl Preferences {
    /// The remembered project folder while it is a folder, at the moment
    /// of asking: none when nothing is remembered, when it is gone - an
    /// unplugged drive - and when a file has taken its name. Asks the
    /// disk, which for a folder on a network share that is offline can
    /// take as long as the system's time-out: never on the window's
    /// thread at launch.
    pub fn project_folder(&self) -> Option<&str> {
        self.last_project_location
            .as_deref()
            .filter(|folder| Path::new(folder).is_dir())
    }

    /// Remembers the folder `project`, a project just made, went in: its
    /// parent, made absolute against the folder this run works in, which is
    /// what a relative path was made against - remembered as typed, it
    /// meant another folder when Concat was started from elsewhere. Whether
    /// that changed anything and wants saving.
    pub fn remember_project_folder(&mut self, project: &Path) -> bool {
        let Some(folder) = std::path::absolute(project)
            .ok()
            .and_then(|project| project.parent().map(Path::to_path_buf))
            .map(|folder| folder.to_string_lossy().into_owned())
            .filter(|folder| !folder.is_empty())
        else {
            return false;
        };
        if self.last_project_location.as_deref() == Some(folder.as_str()) {
            return false;
        }
        self.last_project_location = Some(folder);
        true
    }

    /// Whether the magnet is on.
    pub fn magnetic(&self) -> bool {
        self.magnetic
    }

    /// Whether a launch opens on the last session's layout.
    pub fn remembers_layout(&self) -> bool {
        self.remember_layout.unwrap_or(true)
    }

    /// Sets the magnetic timeline by the person's choice.
    pub fn set_magnetic(&mut self, on: bool) {
        self.magnetic = on;
    }

    /// Who was signed in to the Hub when Concat last heard, as far as the
    /// account button needs.
    pub fn hub_person(&self) -> Option<concat_host::account::Person> {
        let name = self.hub_name.clone()?;
        Some(concat_host::account::Person {
            name,
            username: self.hub_username.clone().unwrap_or_default(),
            picture: self.hub_picture.clone(),
            profile: self.hub_profile.clone().unwrap_or_default(),
            publishes: false,
        })
    }

    /// Remembers who is signed in, or that nobody is; whether that changed
    /// anything and wants saving.
    pub fn set_hub_person(&mut self, person: Option<&concat_host::account::Person>) -> bool {
        let kept = (
            person.map(|person| person.name.clone()),
            person.map(|person| person.username.clone()),
            person.map(|person| person.profile.clone()),
            person.and_then(|person| person.picture.clone()),
        );
        let had = (
            self.hub_name.clone(),
            self.hub_username.clone(),
            self.hub_profile.clone(),
            self.hub_picture.clone(),
        );
        if kept == had {
            return false;
        }
        (
            self.hub_name,
            self.hub_username,
            self.hub_profile,
            self.hub_picture,
        ) = kept;
        true
    }

    /// Whether this launch draws in software: by choice, after a crash
    /// while starting, or after a frame the GPU never finished.
    pub fn draws_in_software(&self) -> bool {
        self.software_gpu || self.software_after_crash.is_some() || self.gpu_hung.is_some()
    }

    /// Settles how this launch draws, from whether the last one died while
    /// starting and which build this is; whether anything changed and
    /// wants saving. A death puts the window in software for this build. A
    /// different build tries the GPU again, and a death on it puts the
    /// window back.
    pub fn settle_start(&mut self, died_starting: bool, build: &str) -> bool {
        if self.software_gpu {
            return false;
        }
        match &self.software_after_crash {
            Some(crashed) if crashed != build => {
                log::info!(
                    "start: back on the GPU · {crashed} closed while starting and drew in software, and {build} tries the GPU again"
                );
                self.software_after_crash = None;
                true
            }
            None if died_starting => {
                log::warn!(
                    "start: the last launch closed while starting; this build draws in software until the next one, or until Hardware acceleration is turned back on"
                );
                self.software_after_crash = Some(build.to_owned());
                true
            }
            _ => false,
        }
    }

    /// Reads the file, or the defaults when there is none or it will not
    /// read; see the module's notes.
    pub fn load(dirs: &AppDirs) -> Self {
        let patience: &[Duration] = if GAVE_UP.load(Ordering::Relaxed) {
            &[]
        } else {
            &PATIENCE
        };
        let preferences = Self::load_reading(dirs, |path| std::fs::read(path), patience);
        if preferences.disk.seen().unread {
            GAVE_UP.store(true, Ordering::Relaxed);
        }
        preferences
    }

    /// [`Preferences::load`] through `read`, pausing `patience` between
    /// tries at a file that is there and will not read.
    fn load_reading(
        dirs: &AppDirs,
        read: impl Fn(&Path) -> std::io::Result<Vec<u8>>,
        patience: &[Duration],
    ) -> Self {
        let path = dirs.config.join(FILE);
        let mut waits = patience.iter();
        let mut tries = 1;
        let bytes = loop {
            match read(&path) {
                Ok(bytes) => break bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Self::default().seen_as(false);
                }
                Err(error) => match waits.next() {
                    Some(wait) => {
                        if tries == 1 {
                            log::info!(
                                "settings: the saved settings in {} would not read ({error}); trying again for a second",
                                path.display()
                            );
                        }
                        std::thread::sleep(*wait);
                        tries += 1;
                    }
                    None => {
                        log::warn!(
                            "settings: wanted the saved settings in {} and they would not read ({error}); this run uses the defaults and saves nothing over the file until it reads",
                            path.display()
                        );
                        return Self::default().seen_as(true);
                    }
                },
            }
        };
        if tries > 1 {
            log::info!("settings: the saved settings read on try {tries}");
        }
        if let Ok(preferences) = serde_json::from_slice::<Self>(&bytes) {
            return preferences.seen_as(false);
        }
        // One value of the wrong shape - a field an older or newer build
        // wrote differently, a hand edit - failed the whole file, and every
        // setting went back to its default at once. The ones that still
        // read are kept, and the file as it was is set aside rather than
        // overwritten by the next save.
        let _ = std::fs::copy(&path, path.with_extension("json.unreadable"));
        let preferences = match serde_json::from_slice(&bytes) {
            Ok(Value::Object(found)) => salvage(found),
            _ => Self::default(),
        };
        log::warn!(
            "settings: wanted the saved settings in {} and only part of them read; the rest are back to their defaults, and the file is kept beside it as .json.unreadable",
            path.display()
        );
        preferences.seen_as(false)
    }

    /// These preferences as the file holds them now; `unread` when it
    /// would not read and they are the defaults in its place.
    fn seen_as(self, unread: bool) -> Self {
        *self.disk.seen() = Seen {
            last: as_map(&self),
            unread,
        };
        self
    }

    /// Writes the file. Best effort: a preference that did not stick is
    /// not worth interrupting anyone over. Written beside the file and
    /// moved over it, so a crash or a second window saving at the same
    /// moment leaves one whole file, never half of one; and readable by
    /// this account alone where the platform has the notion, since it
    /// holds the remote API's token.
    ///
    /// The file is read first and only what this run changed since it last
    /// read or wrote it is laid over it: a second window's choices stay,
    /// and so do keys a newer build wrote. A file that would not read when
    /// this run loaded and still will not is left alone; this run's
    /// changes go out with the first save that reads it.
    pub fn save(&self, dirs: &AppDirs) {
        self.save_reading(dirs, |path| std::fs::read(path));
    }

    /// [`Preferences::save`] through `read`; whether the file was written.
    fn save_reading(
        &self,
        dirs: &AppDirs,
        read: impl Fn(&Path) -> std::io::Result<Vec<u8>>,
    ) -> bool {
        let Some(now) = as_map(self) else {
            return false;
        };
        let path = dirs.config.join(FILE);
        // Held to the end: a clone saving at the same moment waits, rather
        // than both laying their changes over the same reading.
        let mut seen = self.disk.seen();
        let mut merged = match read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(Value::Object(mut found)) => {
                    let last = seen
                        .last
                        .clone()
                        .or_else(|| as_map(&Self::default()))
                        .unwrap_or_default();
                    lay_changes(&mut found, &last, &now, true);
                    found
                }
                // Not settings at all: the load that met it set it aside.
                _ => now.clone(),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => now.clone(),
            Err(error) if seen.unread => {
                log::debug!(
                    "settings: the saved settings still would not read ({error}); this run's changes wait for a save that can read them"
                );
                return false;
            }
            // It read when this run loaded it, so this run's settings are
            // the file's plus what it changed: written as they are rather
            // than the change dropped.
            Err(error) => {
                log::warn!(
                    "settings: wanted the saved settings read before saving over them and they would not read ({error}); saved as this window has them"
                );
                now.clone()
            }
        };
        for key in RETIRED {
            merged.remove(key);
        }
        // A value of the wrong shape the file had and this run did not
        // touch would fail the whole file at the next load: the file is
        // written as the values that read.
        if serde_json::from_value::<Self>(Value::Object(merged.clone())).is_err() {
            match as_map(&salvage(merged)) {
                Some(salvaged) => merged = salvaged,
                None => return false,
            }
        }
        let _ = std::fs::create_dir_all(&dirs.config);
        let Ok(encoded) = serde_json::to_vec_pretty(&merged) else {
            return false;
        };
        let staging = dirs
            .config
            .join(format!("{FILE}.{}.part", std::process::id()));
        if write_private(&staging, &encoded).is_err() || std::fs::rename(&staging, &path).is_err() {
            let _ = std::fs::remove_file(&staging);
            return false;
        }
        *seen = Seen {
            last: Some(now),
            unread: false,
        };
        true
    }
}

/// Preferences in the file's shape: a key per setting.
fn as_map(preferences: &Preferences) -> Option<Map<String, Value>> {
    match serde_json::to_value(preferences) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// Lays over `file` what changed from `last` to `now`: a key changed is
/// set, a key gone is removed, and the rest are left as `file` has them.
/// At the top level the values under [`BY_ENTRY`] are merged an entry at a
/// time; everything else goes whole.
fn lay_changes(
    file: &mut Map<String, Value>,
    last: &Map<String, Value>,
    now: &Map<String, Value>,
    top: bool,
) {
    let keys: BTreeSet<&String> = last.keys().chain(now.keys()).collect();
    let none = Map::new();
    for key in keys {
        let was = last.get(key);
        let is = now.get(key);
        if was == is {
            continue;
        }
        match is {
            None => {
                file.remove(key);
            }
            Some(Value::Object(is)) if top && BY_ENTRY.contains(&key.as_str()) => {
                let was = match was {
                    Some(Value::Object(was)) => was,
                    _ => &none,
                };
                match file.get_mut(key) {
                    Some(Value::Object(there)) => lay_changes(there, was, is, false),
                    _ => {
                        file.insert(key.clone(), Value::Object(is.clone()));
                    }
                }
            }
            Some(is) => {
                file.insert(key.clone(), is.clone());
            }
        }
    }
}

/// The fields of a settings file that read, on the defaults: each top-level
/// value is laid over them in turn and kept only if the whole still reads.
fn salvage(found: Map<String, Value>) -> Preferences {
    let Some(mut kept) = as_map(&Preferences::default()) else {
        return Preferences::default();
    };
    for (key, value) in found {
        let before = kept.insert(key.clone(), value);
        if serde_json::from_value::<Preferences>(Value::Object(kept.clone())).is_err() {
            match before {
                Some(before) => kept.insert(key, before),
                None => kept.remove(&key),
            };
        }
    }
    serde_json::from_value(Value::Object(kept)).unwrap_or_default()
}

/// Writes a new file only this account can read, on Unix; elsewhere as
/// the platform makes files, which on Windows is the profile's own folder.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A settings file that says nothing about clicks in the lanes moves
    /// the playhead with them, as the timeline always has; the switch's Off
    /// is written as `clickMovesPlayhead` and read back.
    #[test]
    fn a_click_moves_the_playhead_until_it_is_switched_off() {
        let untouched: Preferences = serde_json::from_str("{}").unwrap();
        assert!(untouched.click_moves_playhead());

        let off = Preferences {
            click_moves_playhead: Some(false),
            ..Preferences::default()
        };
        let text = serde_json::to_string(&off).unwrap();
        assert!(text.contains("\"clickMovesPlayhead\":false"), "{text}");
        let back: Preferences = serde_json::from_str(&text).unwrap();
        assert!(!back.click_moves_playhead());
    }

    /// The playhead snaps as it is scrubbed until its toolbar button says
    /// otherwise, and the Off is kept.
    #[test]
    fn the_playhead_snaps_until_it_is_switched_off() {
        let untouched: Preferences = serde_json::from_str("{}").unwrap();
        assert!(untouched.playhead_snaps());
        let back: Preferences = serde_json::from_str(r#"{"playheadSnap":false}"#).unwrap();
        assert!(!back.playhead_snaps());
    }

    /// A settings file that says nothing about the playhead's steps scrubs
    /// it a frame at a time; a step chosen in Settings is written as
    /// `playheadStep` and read back, every one of them.
    #[test]
    fn the_playhead_steps_a_frame_until_settings_says_otherwise() {
        let untouched: Preferences = serde_json::from_str("{}").unwrap();
        assert_eq!(untouched.playhead_step(), PlayheadStep::Frame);

        let half = Preferences {
            playhead_step: Some(PlayheadStep::HalfSecond),
            ..Preferences::default()
        };
        let text = serde_json::to_string(&half).unwrap();
        assert!(text.contains(r#""playheadStep":"halfSecond""#), "{text}");

        for step in PlayheadStep::ALL {
            let chosen = Preferences {
                playhead_step: Some(step),
                ..Preferences::default()
            };
            let text = serde_json::to_string(&chosen).unwrap();
            let back: Preferences = serde_json::from_str(&text).unwrap();
            assert_eq!(back.playhead_step(), step, "{text}");
            assert_eq!(PlayheadStep::at(step.index()), Some(step));
        }
        assert_eq!(PlayheadStep::at(PlayheadStep::ALL.len()), None);
    }

    /// A kept look comes back as the title it was kept from, through the
    /// settings file's own text; a file without one is no look.
    #[test]
    fn a_kept_title_look_comes_back_whole() {
        let title = Title {
            content: String::new(),
            color: Color::rgb(255, 0, 0),
            plate: Some(Color {
                r: 1,
                g: 2,
                b: 3,
                a: 128,
            }),
            case: TextCase::Upper,
            align: TextAlign::Left,
            runs: vec![TextRun {
                start: 0,
                end: 0,
                ..TextRun::default()
            }],
            ..Title::default()
        };
        let prefs = Preferences {
            title_look: Some(TitleLook::from_title(&title)),
            ..Preferences::default()
        };
        let text = serde_json::to_string(&prefs).unwrap();
        let back: Preferences = serde_json::from_str(&text).unwrap();
        let kept = back.title_look.expect("kept").to_title();
        // The empty run is tidied away; the rest is as it was.
        assert_eq!(
            kept,
            Title {
                runs: Vec::new(),
                ..title
            }
        );
        let none: Preferences = serde_json::from_str(r#"{"titleStyle": {"fontSize": 3}}"#).unwrap();
        assert!(none.title_look.is_none());
    }

    /// One value of the wrong shape costs that value, not every setting,
    /// and the file is set aside before anything writes over it.
    #[test]
    fn a_settings_file_that_does_not_read_whole_keeps_what_does() {
        let root =
            std::env::temp_dir().join(format!("concat-settings-salvage-{}", std::process::id()));
        let dirs = AppDirs {
            config: root.join("config"),
            data: root.join("data"),
        };
        std::fs::create_dir_all(&dirs.config).expect("a config folder");
        std::fs::write(
            dirs.config.join(FILE),
            r#"{"magnetic": true, "dark": "very", "lastProjectLocation": "/films"}"#,
        )
        .expect("a settings file");
        let prefs = Preferences::load(&dirs);
        assert!(prefs.magnetic);
        assert_eq!(prefs.last_project_location.as_deref(), Some("/films"));
        assert_eq!(
            prefs.dark, None,
            "the value that did not read is the default"
        );
        assert!(dirs.config.join("settings.json.unreadable").is_file());

        prefs.save(&dirs);
        assert!(Preferences::load(&dirs).magnetic);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dirs.config.join(FILE))
                .expect("saved")
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "nobody else reads it");
        }
        let leftovers = std::fs::read_dir(&dirs.config)
            .expect("listed")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".part"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(root);
    }

    /// The folder the last project went in rides along with the rest of
    /// the file, through a load, a save and a load again.
    #[test]
    fn the_remembered_project_folder_round_trips() {
        let dirs = scratch("settings-folder");
        let folder = dirs.data.join("Films");
        std::fs::create_dir_all(&folder).expect("a folder");
        let folder = folder.to_string_lossy().into_owned();
        let written = serde_json::json!({ "dark": false, "lastProjectLocation": folder });
        std::fs::write(dirs.config.join(FILE), written.to_string()).expect("written");

        let prefs = Preferences::load(&dirs);
        assert_eq!(prefs.project_folder(), Some(folder.as_str()));
        assert_eq!(prefs.dark, Some(false));
        prefs.save(&dirs);
        assert_eq!(on_disk(&dirs)["lastProjectLocation"], folder.as_str());
        assert_eq!(
            Preferences::load(&dirs).project_folder(),
            Some(folder.as_str())
        );
        let _ = std::fs::remove_dir_all(dirs.config.parent().expect("a root"));
    }

    /// The reader answers with the folder only while there is a folder
    /// there: not before it is made, not after it is gone, and not when a
    /// file has its name.
    #[test]
    fn the_remembered_folder_is_offered_only_while_it_is_a_folder() {
        let dirs = scratch("settings-folder-there");
        let path = dirs.data.join("Elsewhere");
        let prefs = Preferences {
            last_project_location: Some(path.to_string_lossy().into_owned()),
            ..Preferences::default()
        };
        assert_eq!(prefs.project_folder(), None, "not made yet");
        std::fs::create_dir_all(&path).expect("made");
        assert_eq!(
            prefs.project_folder(),
            Some(path.to_string_lossy().as_ref())
        );
        std::fs::remove_dir(&path).expect("removed");
        assert_eq!(prefs.project_folder(), None, "gone");
        std::fs::write(&path, b"not a folder").expect("a file");
        assert_eq!(prefs.project_folder(), None, "a file");
        let _ = std::fs::remove_dir_all(dirs.config.parent().expect("a root"));
    }

    /// A file from before the folder was remembered has none.
    #[test]
    fn an_older_file_remembers_no_folder() {
        let older: Preferences = serde_json::from_str(r#"{"dark": false}"#).unwrap();
        assert_eq!(older.last_project_location, None);
        assert_eq!(older.project_folder(), None);
    }

    /// What is remembered is the folder the project was made in, absolute,
    /// however the Location was written; the same folder again is no
    /// change.
    #[test]
    fn the_folder_a_project_was_made_in_is_remembered_absolute() {
        let mut prefs = Preferences::default();
        let made = Path::new("Films").join("Untitled project");
        assert!(prefs.remember_project_folder(&made));
        let remembered = prefs.last_project_location.clone().expect("remembered");
        assert!(Path::new(&remembered).is_absolute(), "{remembered}");
        assert_eq!(
            Path::new(&remembered),
            std::env::current_dir().expect("a folder").join("Films")
        );
        assert!(!prefs.remember_project_folder(&made), "no change");
    }

    const NAMES: [&str; 3] = ["Lime", "Sky", "Violet"];

    /// Nothing remembered is the first accent, which is the default.
    #[test]
    fn no_accent_is_the_first() {
        assert_eq!(Preferences::default().accent_index(NAMES), 0);
    }

    /// A remembered name finds its row whatever its case or spacing, since
    /// the file is plain JSON somebody may have edited.
    #[test]
    fn accent_matches_by_name_not_by_case() {
        for spelled in ["violet", "Violet", "VIOLET", "  violet\n"] {
            let prefs = Preferences {
                accent: Some(spelled.to_owned()),
                ..Preferences::default()
            };
            assert_eq!(prefs.accent_index(NAMES), 2, "{spelled:?}");
        }
    }

    /// A name the list no longer has falls back to the default rather than
    /// to a position, and an empty list cannot be indexed into at all.
    #[test]
    fn unknown_or_empty_accent_falls_back() {
        let prefs = Preferences {
            accent: Some("chartreuse".to_owned()),
            ..Preferences::default()
        };
        assert_eq!(prefs.accent_index(NAMES), 0);
        assert_eq!(prefs.accent_index(Vec::<String>::new()), 0);
        let blank = Preferences {
            accent: Some(String::new()),
            ..Preferences::default()
        };
        assert_eq!(blank.accent_index(NAMES), 0);
    }

    /// The id is what gets written and what gets matched, so the two have
    /// to agree on one spelling.
    #[test]
    fn accent_id_round_trips_through_the_file() {
        let prefs = Preferences {
            accent: Some(Preferences::accent_id("Sky")),
            ..Preferences::default()
        };
        let text = serde_json::to_string(&prefs).unwrap();
        assert!(text.contains("\"accent\":\"sky\""), "{text}");
        let back: Preferences = serde_json::from_str(&text).unwrap();
        assert_eq!(back.accent_index(NAMES), 1);
    }

    /// A hex is a picked colour and a word is not, whatever else is around
    /// it; and a picked colour is no name, so the index falls back to the
    /// default until the caller has parsed it.
    #[test]
    fn a_hash_means_a_picked_colour() {
        let picked = Preferences {
            accent: Some("  #FF00AA ".to_owned()),
            ..Preferences::default()
        };
        assert_eq!(picked.custom_accent(), Some("#FF00AA"));
        assert_eq!(picked.accent_index(NAMES), 0);
        let named = Preferences {
            accent: Some("sky".to_owned()),
            ..Preferences::default()
        };
        assert_eq!(named.custom_accent(), None);
        assert_eq!(Preferences::default().custom_accent(), None);
        let blank = Preferences {
            accent: Some(String::new()),
            ..Preferences::default()
        };
        assert_eq!(blank.custom_accent(), None);
    }

    /// A file from before the accent existed still loads, and reads as the
    /// default.
    #[test]
    fn older_file_without_an_accent_is_the_default() {
        let back: Preferences = serde_json::from_str(r#"{"dark": false}"#).unwrap();
        assert_eq!(back.dark, Some(false));
        assert_eq!(back.accent, None);
        assert_eq!(back.accent_index(NAMES), 0);
    }

    /// A picked playhead colour is written as its hex and read back as
    /// one, and a file from before it existed reads as the palette's own.
    #[test]
    fn a_picked_playhead_round_trips_and_an_older_file_has_none() {
        let prefs = Preferences {
            playhead: Some("#ff453a".to_owned()),
            ..Preferences::default()
        };
        let text = serde_json::to_string(&prefs).unwrap();
        assert!(text.contains("\"playhead\":\"#ff453a\""), "{text}");
        let back: Preferences = serde_json::from_str(&text).unwrap();
        assert_eq!(back.playhead.as_deref(), Some("#ff453a"));
        let older: Preferences = serde_json::from_str(r#"{"dark": true}"#).unwrap();
        assert_eq!(older.playhead, None);
    }

    /// Settings as they come, but for the interface size.
    fn sized(size: Option<u32>) -> Preferences {
        Preferences {
            ui_scale: size,
            ..Default::default()
        }
    }

    /// The row a remembered size shows on: System for none, its place on
    /// the list after System, and System again for a percent the list does
    /// not have rather than whatever sits near it.
    #[test]
    fn a_remembered_size_shows_on_its_row() {
        let rows = [
            (None, 0),
            (Some(100), 1),
            (Some(110), 2),
            (Some(200), 6),
            // Not on the list: System.
            (Some(133), 0),
        ];
        for (size, row) in rows {
            assert_eq!(sized(size).chosen_row(), row, "{size:?}");
        }
    }

    /// A row of the dropdown is the size it names: System is none, and so
    /// is a row before it or past the list.
    #[test]
    fn a_row_names_its_size() {
        for (row, size) in [
            (-1, None),
            (0, None),
            (1, Some(100)),
            (2, Some(110)),
            (6, Some(200)),
            (7, None),
        ] {
            assert_eq!(Preferences::scale_at(row), size, "row {row}");
        }
        for (place, percent) in UI_SCALES.iter().enumerate() {
            let row = Preferences::scale_row(Some(*percent));
            assert_eq!(row, place + 1);
            assert_eq!(Preferences::scale_at(row as i32), Some(*percent));
        }
    }

    /// A size multiplies the display's own scale by its percent over a
    /// hundred, exactly.
    #[test]
    fn a_size_is_its_percent_as_a_multiplier() {
        for (percent, times) in [(100, 1.0), (110, 1.1), (150, 1.5), (200, 2.0)] {
            assert_eq!(Preferences::size_multiplier(percent), times);
        }
    }

    /// A size picked is written as `uiScale` and read back on its row;
    /// System is written as null and read back as none; a file from before
    /// the choice existed is System.
    #[test]
    fn a_picked_size_round_trips_and_an_older_file_is_system() {
        let through = |prefs: &Preferences| {
            let written = serde_json::to_string(prefs).expect("settings are written");
            let read: Preferences = serde_json::from_str(&written).expect("and read back");
            (written, read)
        };
        let (text, back) = through(&sized(Some(150)));
        assert!(text.contains(r#""uiScale":150"#), "{text}");
        assert_eq!((back.ui_scale, back.chosen_row()), (Some(150), 4));

        let system = Preferences::default();
        let text = serde_json::to_string(&system).unwrap();
        assert!(text.contains("\"uiScale\":null"), "{text}");
        let back: Preferences = serde_json::from_str(&text).unwrap();
        assert_eq!(back.ui_scale, None);

        let older: Preferences = serde_json::from_str(r#"{"dark": true}"#).unwrap();
        assert_eq!(older.ui_scale, None);
        assert_eq!(older.chosen_row(), 0);
    }

    /// A size too big for the screen is brought down to the largest on
    /// the list that leaves the window its room, and to the display's own
    /// when none does; one that fits is kept.
    #[test]
    fn a_size_too_big_for_the_screen_is_brought_down() {
        let least = (900.0, 600.0);
        // A 1366x768 laptop at its own 100 %.
        let laptop = (1366.0, 768.0);
        assert_eq!(Preferences::scale_that_fits(200, laptop, least), Some(125));
        assert_eq!(Preferences::scale_that_fits(125, laptop, least), Some(125));
        assert_eq!(Preferences::scale_that_fits(110, laptop, least), Some(110));
        // A large monitor keeps the largest.
        let monitor = (2560.0, 1440.0);
        assert_eq!(Preferences::scale_that_fits(200, monitor, least), Some(200));
        // A screen smaller than the window at its own scale: the display's.
        assert_eq!(
            Preferences::scale_that_fits(150, (800.0, 600.0), least),
            None
        );
        // A size between two on the list steps down to the one below.
        assert_eq!(Preferences::scale_that_fits(160, monitor, least), Some(150));
    }

    /// The shortcuts a person rebound ride along, one chord per action,
    /// and a file from before the shortcuts page existed loads with the
    /// table as it ships.
    #[test]
    fn rebound_shortcuts_round_trip_and_an_older_file_has_none() {
        let mut prefs = Preferences {
            dark: Some(true),
            ..Preferences::default()
        };
        prefs.keybinds.insert("delete-left".into(), "j".into());
        prefs.keybinds.insert("mute".into(), String::new());
        let text = serde_json::to_string(&prefs).unwrap();
        assert!(text.contains("\"keybinds\""), "{text}");
        let back: Preferences = serde_json::from_str(&text).unwrap();
        assert_eq!(
            back.keybinds.get("delete-left").map(String::as_str),
            Some("j")
        );
        assert_eq!(back.keybinds.get("mute").map(String::as_str), Some(""));
        let older: Preferences = serde_json::from_str(r#"{"dark": false}"#).unwrap();
        assert!(older.keybinds.is_empty());
    }

    #[test]
    fn lane_heights_are_kept_per_project_and_by_kind() {
        let dirs = scratch("settings-lanes");
        std::fs::write(
            dirs.config.join(FILE),
            br#"{"laneSizes": {"/p/a": {"t1": "large"}}}"#,
        )
        .expect("written");
        let mut first = Preferences::load(&dirs);
        let mut second = Preferences::load(&dirs);
        assert_eq!(first.lane_sizes["/p/a"]["t1"], "large");
        assert!(first.new_lane_sizes.is_empty());

        // Two windows, two projects: neither loses the other's heights.
        first
            .lane_sizes
            .entry("/p/a".into())
            .or_default()
            .insert("t2".into(), "small".into());
        first.new_lane_sizes.insert("audio".into(), "small".into());
        first.save(&dirs);
        second
            .lane_sizes
            .entry("/p/b".into())
            .or_default()
            .insert("t1".into(), "medium".into());
        second
            .new_lane_sizes
            .insert("picture".into(), "large".into());
        second.save(&dirs);

        let both = Preferences::load(&dirs);
        assert_eq!(both.lane_sizes["/p/a"]["t1"], "large");
        assert_eq!(both.lane_sizes["/p/a"]["t2"], "small");
        assert_eq!(both.lane_sizes["/p/b"]["t1"], "medium");
        assert_eq!(both.new_lane_sizes["audio"], "small");
        assert_eq!(both.new_lane_sizes["picture"], "large");

        let older: Preferences = serde_json::from_str(r#"{"dark": false}"#).unwrap();
        assert!(older.lane_sizes.is_empty() && older.new_lane_sizes.is_empty());
        let _ = std::fs::remove_dir_all(dirs.config.parent().expect("a root"));
    }

    /// A launch that died while starting puts the window in software for
    /// its build only: the next build tries the GPU again, and a death on
    /// that one puts it back. The person's own choice is never touched.
    #[test]
    fn a_crash_draws_in_software_until_another_build() {
        let mut prefs = Preferences::default();
        assert!(!prefs.settle_start(false, "a"));
        assert!(!prefs.draws_in_software());

        assert!(prefs.settle_start(true, "a"));
        assert!(prefs.draws_in_software());
        assert!(
            !prefs.settle_start(false, "a"),
            "same build stays in software"
        );
        assert!(
            !prefs.settle_start(true, "a"),
            "a death in software changes nothing"
        );
        assert!(prefs.draws_in_software());

        assert!(prefs.settle_start(false, "b"));
        assert!(!prefs.draws_in_software(), "a new build tries the GPU");
        assert!(prefs.settle_start(true, "b"));
        assert_eq!(prefs.software_after_crash.as_deref(), Some("b"));

        let mut chosen = Preferences {
            software_gpu: true,
            ..Preferences::default()
        };
        assert!(!chosen.settle_start(true, "a"));
        assert!(!chosen.settle_start(false, "b"));
        assert!(chosen.draws_in_software());
        assert_eq!(chosen.software_after_crash, None);
    }

    /// A card that never finished a frame keeps the window in software on
    /// every build after, until the person turns the GPU back on.
    #[test]
    fn a_card_that_hung_keeps_software_across_builds() {
        let mut prefs = Preferences {
            gpu_hung: Some("Radeon Pro 580X".to_owned()),
            ..Preferences::default()
        };
        assert!(prefs.draws_in_software());
        prefs.settle_start(false, "a");
        prefs.settle_start(false, "b");
        assert!(prefs.draws_in_software(), "an update does not undo it");
        let text = serde_json::to_string(&prefs).unwrap();
        assert!(text.contains("\"gpuHung\":\"Radeon Pro 580X\""), "{text}");
        let back: Preferences = serde_json::from_str(&text).unwrap();
        assert!(back.draws_in_software());
    }

    /// The keys earlier builds wrote are let go, safe start's and the
    /// person's alike, so the GPU gets one more go; the new key round-trips.
    #[test]
    fn the_old_software_keys_are_let_go() {
        for key in RETIRED {
            let older: Preferences = serde_json::from_str(&format!("{{\"{key}\": true}}")).unwrap();
            assert!(!older.draws_in_software(), "{key}");
        }
        let prefs = Preferences {
            software_gpu: true,
            ..Preferences::default()
        };
        let text = serde_json::to_string(&prefs).unwrap();
        assert!(text.contains("\"hardwareAccelerationOff\":true"), "{text}");
        let back: Preferences = serde_json::from_str(&text).unwrap();
        assert!(back.software_gpu);
    }

    /// A config folder of its own under the temp dir, empty.
    fn scratch(name: &str) -> AppDirs {
        let root = std::env::temp_dir().join(format!("concat-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dirs = AppDirs {
            config: root.join("config"),
            data: root.join("data"),
        };
        std::fs::create_dir_all(&dirs.config).expect("a config folder");
        dirs
    }

    fn locked(_: &Path) -> std::io::Result<Vec<u8>> {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "held by another process",
        ))
    }

    fn on_disk(dirs: &AppDirs) -> Value {
        serde_json::from_slice(&std::fs::read(dirs.config.join(FILE)).expect("a settings file"))
            .expect("settings that read")
    }

    /// A file that is there and will not read - an antivirus holding it -
    /// is the defaults for the run and is never saved over, however many
    /// saves the run makes; the first save that can read it lays this
    /// run's change over what it holds.
    #[test]
    fn a_file_that_would_not_read_is_never_saved_over() {
        let dirs = scratch("settings-locked");
        let written =
            br#"{"magnetic": true, "magneticChosen": true, "hardwareAccelerationOff": true}"#;
        std::fs::write(dirs.config.join(FILE), written).expect("a settings file");

        let prefs = Preferences::load_reading(&dirs, locked, &[Duration::ZERO; 3]);
        assert!(!prefs.magnetic, "the run is on the defaults");
        assert!(!prefs.software_gpu);
        assert!(prefs.disk.seen().unread);

        let mut prefs = prefs;
        prefs.dark = Some(false);
        assert!(!prefs.save_reading(&dirs, locked));
        assert!(!prefs.save_reading(&dirs, locked), "nor the next save");
        assert_eq!(
            std::fs::read(dirs.config.join(FILE)).expect("still there"),
            written.to_vec(),
            "the file is as it was"
        );

        // The lock lets go: the choice made meanwhile lands, and nothing
        // the run never touched goes back to its default.
        assert!(prefs.save_reading(&dirs, |path| std::fs::read(path)));
        let saved = on_disk(&dirs);
        assert_eq!(saved["dark"], false);
        assert_eq!(saved["magnetic"], true);
        assert_eq!(saved["hardwareAccelerationOff"], true);
        let _ = std::fs::remove_dir_all(dirs.config.parent().expect("a root"));
    }

    /// A lock that lets go while the load waits on it costs nothing: the
    /// settings read on a later try and the run is on them.
    #[test]
    fn a_file_that_reads_on_a_later_try_is_loaded() {
        let dirs = scratch("settings-later");
        std::fs::write(dirs.config.join(FILE), br#"{"magnetic": true}"#).expect("written");
        let tries = std::cell::Cell::new(0);
        let prefs = Preferences::load_reading(
            &dirs,
            |path| {
                tries.set(tries.get() + 1);
                if tries.get() < 3 {
                    locked(path)
                } else {
                    std::fs::read(path)
                }
            },
            &[Duration::ZERO; 5],
        );
        assert_eq!(tries.get(), 3);
        assert!(prefs.magnetic);
        assert!(!prefs.disk.seen().unread);
        let _ = std::fs::remove_dir_all(dirs.config.parent().expect("a root"));
    }

    /// No file is a first run: the defaults, and the first save makes the
    /// file.
    #[test]
    fn no_file_is_the_defaults_and_a_save_makes_one() {
        let dirs = scratch("settings-none");
        let mut prefs = Preferences::load(&dirs);
        assert!(!prefs.disk.seen().unread);
        assert_eq!(prefs.dark, None);
        prefs.set_magnetic(true);
        prefs.save(&dirs);
        assert_eq!(on_disk(&dirs)["magnetic"], true);
        assert!(Preferences::load(&dirs).magnetic);
        let _ = std::fs::remove_dir_all(dirs.config.parent().expect("a root"));
    }

    /// Two windows open at once, each changing something else: both
    /// choices survive whichever saves last, down to one panel setting
    /// each and one shortcut each. The same setting changed in both is the
    /// last one's.
    #[test]
    fn two_windows_keep_each_others_changes() {
        let dirs = scratch("settings-two");
        std::fs::write(
            dirs.config.join(FILE),
            br#"{"accent": "sky", "keybinds": {"mute": "m"}}"#,
        )
        .expect("written");
        let mut first = Preferences::load(&dirs);
        let mut second = Preferences::load(&dirs);

        first.dark = Some(false);
        first.voiceover.countdown = false;
        first.keybinds.insert("split".into(), "s".into());
        first.save(&dirs);

        second.set_magnetic(true);
        second.voiceover.gain_db = 6.0;
        second.keybinds.remove("mute");
        second.save(&dirs);

        let both = Preferences::load(&dirs);
        assert_eq!(both.dark, Some(false), "the first window's theme");
        assert!(both.magnetic, "the second window's magnet");
        assert!(!both.voiceover.countdown);
        assert_eq!(both.voiceover.gain_db, 6.0);
        assert_eq!(both.keybinds.get("split").map(String::as_str), Some("s"));
        assert!(!both.keybinds.contains_key("mute"));
        assert_eq!(both.accent.as_deref(), Some("sky"), "untouched by either");

        // The first saves again over the second's work: still only its own
        // changes, which now include the accent both chose.
        first.accent = Some("violet".into());
        first.save(&dirs);
        second.accent = Some("lime".into());
        second.save(&dirs);
        let last = Preferences::load(&dirs);
        assert!(last.magnetic);
        assert_eq!(last.dark, Some(false));
        assert_eq!(last.accent.as_deref(), Some("lime"), "the last to choose");
        let _ = std::fs::remove_dir_all(dirs.config.parent().expect("a root"));
    }

    /// A newer build's keys outlive a save by this one; the key 0.2.8 wrote
    /// does not.
    #[test]
    fn a_save_keeps_keys_it_does_not_know_but_lets_the_retired_one_go() {
        let dirs = scratch("settings-unknown");
        std::fs::write(
            dirs.config.join(FILE),
            br#"{"softwareGpu": true, "fromANewerBuild": {"on": true}}"#,
        )
        .expect("written");
        let prefs = Preferences::load(&dirs);
        prefs.save(&dirs);
        let saved = on_disk(&dirs);
        assert_eq!(saved["fromANewerBuild"]["on"], true);
        assert!(saved.get("softwareGpu").is_none());
        let _ = std::fs::remove_dir_all(dirs.config.parent().expect("a root"));
    }

    /// A write that fails half way leaves the file as it was and nothing
    /// beside it: the new settings go to a file of their own first, and
    /// only a whole one is moved over the old.
    #[test]
    fn a_save_that_cannot_finish_leaves_the_file_whole() {
        let dirs = scratch("settings-atomic");
        let written = br#"{"magnetic": true}"#;
        std::fs::write(dirs.config.join(FILE), written).expect("written");
        let mut prefs = Preferences::load(&dirs);
        prefs.dark = Some(true);
        // Something in the way of the staging file: it cannot be written.
        let staging = dirs
            .config
            .join(format!("{FILE}.{}.part", std::process::id()));
        std::fs::create_dir(&staging).expect("in the way");
        assert!(!prefs.save_reading(&dirs, |path| std::fs::read(path)));
        assert_eq!(
            std::fs::read(dirs.config.join(FILE)).expect("still there"),
            written.to_vec()
        );
        std::fs::remove_dir(&staging).expect("out of the way");
        // And the change was not counted as saved: the next save has it.
        prefs.save(&dirs);
        assert_eq!(on_disk(&dirs)["dark"], true);
        assert_eq!(on_disk(&dirs)["magnetic"], true);
        let leftovers = std::fs::read_dir(&dirs.config)
            .expect("listed")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".part"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(dirs.config.parent().expect("a root"));
    }
}
