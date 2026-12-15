// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The captions sheet: the tray's Captions tool, as a form and then as a
//! progress report.
//!
//! One switch says what it captions: "Use Sample Voice", on, takes
//! the words from the timeline's sound; off, from a script typed in it.
//! It opens on whenever a clip on the timeline has sound. What is heard is
//! every clip with sound, one after another in the order they play, or one
//! of them, chosen in the sheet: the one clip when a clip with sound is
//! selected or a clip's menu opened the sheet on it, every clip otherwise,
//! since a finished edit is a dozen pieces and nobody means the first.
//! Either way the captions land together on one lane, one undo step.
//! The transcriber runs on a worker and reports as
//! [`CaptionsMsg::Progress`], ending as [`CaptionsMsg::Finished`].
//!
//! The sheet also reads a SubRip file in as captions, with the same look,
//! and writes the timeline's captions out as one.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use concat_core::Halt;
use concat_doc::commands::{CaptionEdit, Command, Cue};
use concat_doc::model::{ItemId, LaneId, MediaId, Title};
use concat_host::captions::{
    CAPTION_OFFSETS, CAPTION_SIZES, CaptionRow, Heard, HeardWord, caption_rows, heard_cues,
    place_captions,
};

use crate::doc_view::{self, Kind};
use crate::srt;
use concat_host::caption_styles::CaptionPackage;
use concat_host::captions::{Layout, LayoutChange};
use concat_speech::JobStage;
use concat_speech::transcribe::Segment;
use concat_speech::words::captions_with_limits;

use crate::host::{on_ui_in_project, spawn_long_in_project};
use crate::i18n::{t, tf};
use crate::panes::Msg;
use crate::panes::pace::{Pace, Stage, Timings};
use crate::panes::settings::installed;
use crate::studio::Studio;
use crate::ui::{CaptionRowData, CaptionsSheetData};

/// A rough speaking rate, for a script's timing and the speech sheet's
/// estimate.
pub const CHARS_PER_SECOND: f32 = 14.0;

/// Everything that can happen to the captions sheet.
#[derive(Clone, Debug)]
pub enum CaptionsMsg {
    /// The tray's Captions tool: the selected clip's voice when it has
    /// sound, the script otherwise.
    Open,
    /// A clip's menu: the sheet on that clip's voice.
    OpenOnClip(String),
    Close,
    /// The library's Captions page came into view, or left it: a desk's
    /// home for what the phone's sheet shows.
    Shown(bool),
    /// The "Use Sample Voice" switch.
    VoiceToggled(bool),
    /// Row in the list of clips with sound.
    SourceChanged(i32),
    TextEdited(String),
    ModelChanged(i32),
    /// Row in the language list: 0 is "Auto-detect", then
    /// [`concat_speech::transcribe::LANGUAGES`] in its order.
    LanguageChanged(i32),
    /// Row in the words-on-screen choice: see [`CaptionsPane::split`].
    SplitChanged(i32),
    /// The caption's soft lower word-count target.
    MinimumWordsChanged(i32),
    /// The caption's hard upper word-count limit.
    MaximumWordsChanged(i32),
    /// Run the pass the sheet describes.
    Begin,
    Cancel,
    /// The transcriber's worker reporting the stage it is in.
    Progress(JobStage),
    /// The transcriber's worker is done: what was said, or why not.
    Finished(Result<Vec<Segment>, Halt>),
    /// Asks for a SubRip file to read in.
    ImportSrt,
    /// The SubRip file chosen: its cues as captions.
    ImportSrtFrom(PathBuf),
    /// Asks where to write the captions as SubRip.
    ExportSrt,
    /// Where they go.
    ExportSrtTo(PathBuf),
    /// A row of the caption list clicked: with `range`, every row from the
    /// last one clicked; with `toggle`, the row added or taken out.
    ListClicked {
        /// The row.
        index: usize,
        /// Shift was held.
        range: bool,
        /// Ctrl or Cmd was held.
        toggle: bool,
    },
    /// A row's words taken up to type in: the playhead to its start.
    ListFocused(usize),
    /// A caption's words, edited in its row.
    ListText {
        /// The caption.
        item: ItemId,
        /// Its words.
        text: String,
    },
    /// Find and replace over every caption.
    ListReplace {
        /// What to find.
        find: String,
        /// What to put in its place.
        with: String,
        /// Upper and lower case told apart.
        match_case: bool,
        /// Only whole words.
        whole_word: bool,
    },
    /// The row holding the caret cut in two before the word the caret is
    /// in, the caret a byte offset into its words.
    ListSplit {
        /// The row.
        index: usize,
        /// The caret.
        caret: usize,
    },
    /// The selected captions joined, or the one holding the caret with the
    /// next.
    ListMerge {
        /// The row holding the caret, if one does.
        caret_row: Option<usize>,
    },
    /// The selected captions taken away.
    ListDelete,
    /// The selected captions moved by this many seconds.
    ListNudge(f64),
    /// The word at the caret marked as a keyword, or not.
    ListKeyword {
        /// The row.
        index: usize,
        /// The caret.
        caret: usize,
    },
}

/// The clip a transcription is running over, as the finished segments
/// need it: where it starts on the timeline and how fast it plays.
#[derive(Clone, Debug)]
struct Subject {
    /// The clip, which the captions are heard in.
    clip: Option<ItemId>,
    start: f64,
    speed: f64,
    /// The transcriber model, and the thirty-second windows whisper reads
    /// the sound in: what the run's timing is kept by.
    model: String,
    windows: f32,
}

/// Seconds whisper takes over one thirty-second window, per megabyte of
/// model, before a run on the model has been timed: about a second for
/// base and ten for medium on eight cores of a recent CPU.
const WINDOW_SECONDS_PER_MB: f32 = 1.0 / 160.0;
/// Seconds the fast model takes over thirty seconds of speech, before a
/// run has timed it: measured at 0.7 on an M5's CPU, and kept generous
/// for older machines.
const FAST_WINDOW_SECONDS: f32 = 1.5;

/// The captions sheet's state.
#[derive(Default)]
pub struct CaptionsPane {
    /// The sheet is up: a phone's, or a window too narrow for the library.
    pub open: bool,
    /// The library's Captions page is up, on a desk.
    pub shown: bool,
    /// "Use Sample Voice": the words come from [`Self::clip`]'s sound
    /// when on, from [`Self::text`] when off.
    pub from_voice: bool,
    /// The clip whose voice is transcribed: one with sound, chosen from the
    /// timeline's. Kept while the switch is off, so turning it back on
    /// returns to the same clip. The panel floats over a live editor, so
    /// a clip with sound selected since is the one shown and run instead;
    /// see [`Self::subject_clip`].
    pub clip: Option<String>,
    /// The sole selection when [`Self::clip`] was chosen - opened on, or
    /// picked from the list - so a later selection can be told from it.
    chosen_with: Option<String>,
    /// The list's first row is chosen: every clip with sound. It is offered
    /// when the timeline has more than one, and a clip with sound selected
    /// since is still the one meant; see [`Self::every_now`].
    pub every: bool,
    /// The next transcription is one selected clip, so its contiguous split
    /// pieces may be joined; an explicit every-clip run never joins them.
    join_source_chain: bool,
    /// The script's words.
    pub text: String,
    /// Row in the installed transcriber list.
    pub model: usize,
    /// The language the voice speaks, by whisper's code; `None` is
    /// whisper's to hear. Remembered across runs as
    /// `Preferences::caption_language`, so a person who captions in
    /// Indonesian says so once. An English-only model ignores it.
    pub language: Option<String>,
    /// How heard words are laid on screen: 0 as the style lays them, 1 a
    /// short line, 2 two lines, 3 one word.
    pub split: usize,
    /// The preferred minimum words in each generated caption.
    pub minimum_words: usize,
    /// The maximum words allowed in each generated caption.
    pub maximum_words: usize,
    pub running: bool,
    /// How far the running transcription looks.
    pub pace: Pace,
    /// Why the last run failed, when it did.
    pub message: String,
    /// The clip under the running transcription.
    subject: Option<Subject>,
    /// The clips a run over several has still to hear, in the order they
    /// play.
    queue: VecDeque<String>,
    /// What the run has heard so far. Laid on the timeline together when
    /// its last clip is done, so a run over twelve clips is one lane and
    /// one undo step, as a run over one is.
    cues: Vec<Cue>,
    /// The run's clips: how many, how many are finished, and how many of
    /// those could not be heard.
    total: usize,
    done: usize,
    missed: usize,
    /// The thirty-second windows in the run's clips, all of them and those
    /// in the clips finished: where one clip's bar sits in the run's.
    windows_all: f32,
    windows_done: f32,
    /// How long each model took this session, for the next run's bar.
    timings: Timings,
    /// The caption styles' cards as painted, by style id and language:
    /// painted once, and the same card handed to every publish after, so
    /// the grid is not rebuilt each time.
    pub cards: std::cell::RefCell<std::collections::HashMap<String, crate::ui::CaptionStyleCard>>,
    /// The captions selected in the caption list.
    list_selected: Vec<ItemId>,
    /// The row last clicked in it, which a Shift-click selects from.
    list_anchor: Option<usize>,
}

impl CaptionsPane {
    /// The effective word-count limits shown by the sheet and used for a run.
    /// Zero is the pane's unset value: it means the defaults, 1 and 3.
    fn word_limits(&self) -> (usize, usize) {
        let minimum = self.minimum_words.clamp(1, 50);
        let maximum = if self.maximum_words == 0 {
            3
        } else {
            self.maximum_words.clamp(minimum, 50)
        };
        (minimum, maximum.max(minimum))
    }

    /// Applies one message. The studio is the rest of the window; while
    /// this runs the studio's copy of the pane is a blank it must not read.
    pub fn update(&mut self, msg: CaptionsMsg, studio: &mut Studio) {
        match msg {
            // A run in progress is shown as it is, however the panel is
            // asked for again: closing it never stopped the run.
            CaptionsMsg::Open | CaptionsMsg::OpenOnClip(_) if self.running => {
                self.open = true;
                self.show_in_library(studio);
            }
            CaptionsMsg::Open => {
                let selected = studio.sole_selection();
                self.open_on(studio, selected, false);
                self.show_in_library(studio);
            }
            CaptionsMsg::OpenOnClip(id) => {
                self.open_on(studio, Some(id), true);
                self.show_in_library(studio);
            }
            CaptionsMsg::Close => self.open = false,
            CaptionsMsg::Shown(shown) => {
                // First shown with nothing asked for yet: the panel as the
                // tray's button would set it up, without the sheet.
                if shown
                    && !self.shown
                    && !self.open
                    && !self.running
                    && self.clip.is_none()
                    && self.text.is_empty()
                {
                    let selected = studio.sole_selection();
                    self.open_on(studio, selected, false);
                    self.open = false;
                }
                self.shown = shown;
            }
            CaptionsMsg::VoiceToggled(on) => {
                self.from_voice = on;
                self.message.clear();
                let sources = sources(studio);
                if on
                    && !self
                        .clip
                        .as_ref()
                        .is_some_and(|id| sources.iter().any(|s| &s.id == id))
                {
                    self.clip = sources.first().map(|source| source.id.clone());
                    self.chosen_with = studio.sole_selection();
                }
            }
            CaptionsMsg::SourceChanged(index) => {
                let sources = sources(studio);
                let first = every_row(sources.len());
                let Ok(index) = usize::try_from(index) else {
                    return;
                };
                if index < first {
                    self.every = true;
                } else if let Some(source) = sources.into_iter().nth(index - first) {
                    self.every = false;
                    self.clip = Some(source.id);
                } else {
                    return;
                }
                self.chosen_with = studio.sole_selection();
                self.message.clear();
            }
            CaptionsMsg::TextEdited(text) => self.text = text,
            CaptionsMsg::ModelChanged(index) => self.model = index.max(0) as usize,
            CaptionsMsg::LanguageChanged(index) => {
                self.language = language_at(index);
                studio.prefs.caption_language = self.language.clone();
                studio.prefs.save(&studio.host.dirs);
            }
            CaptionsMsg::SplitChanged(index) => self.split = (index.max(0) as usize).min(3),
            CaptionsMsg::MinimumWordsChanged(value) => {
                let (_, maximum) = self.word_limits();
                self.minimum_words = usize::try_from(value).unwrap_or(1).clamp(1, 50);
                self.maximum_words = maximum.max(self.minimum_words);
            }
            CaptionsMsg::MaximumWordsChanged(value) => {
                let (minimum, _) = self.word_limits();
                self.maximum_words = usize::try_from(value).unwrap_or(3).clamp(minimum, 50);
            }
            CaptionsMsg::Begin => {
                if self.from_voice {
                    self.run_sound(studio);
                } else {
                    self.run_script(studio);
                }
            }
            CaptionsMsg::Cancel => {
                studio.host.transcriber.cancel();
                self.running = false;
                self.queue.clear();
                self.cues.clear();
                self.open = false;
            }
            CaptionsMsg::Progress(stage) => self.pace.report(stage),
            CaptionsMsg::Finished(result) => {
                let subject = self.subject.take();
                if let (Ok(_), Some(subject)) = (&result, &subject) {
                    self.timings
                        .keep(&subject.model, self.pace.learned(subject.windows));
                }
                let windows = subject.as_ref().map_or(0.0, |subject| subject.windows);
                match result {
                    Ok(segments) => {
                        let Some(subject) = subject else {
                            self.running = false;
                            return;
                        };
                        // Each caption with its words timed, where they
                        // were heard.
                        let layout = caption_layout(studio, self.split);
                        let (minimum_words, maximum_words) = self.word_limits();
                        let heard: Vec<Heard> =
                            in_split(segments, layout, minimum_words, maximum_words)
                                .into_iter()
                                .map(|segment| Heard {
                                    start: segment.start,
                                    end: segment.end,
                                    text: segment.text,
                                    words: segment
                                        .words
                                        .into_iter()
                                        .map(|word| HeardWord {
                                            start: word.start,
                                            end: word.end,
                                            text: word.text,
                                            keyword: word.keyword,
                                        })
                                        .collect(),
                                })
                                .collect();
                        let cues = heard_cues(&heard, subject.clip, subject.start, subject.speed);
                        log::info!(
                            "captions: heard {} captions in the clip at {:.2} s",
                            cues.len(),
                            subject.start
                        );
                        self.cues.extend(cues);
                    }
                    // Asked for: the sheet is already on its way down, and
                    // what the run had heard goes with it.
                    Err(Halt::Cancelled) => {
                        self.running = false;
                        self.queue.clear();
                        self.cues.clear();
                        self.open = false;
                        return;
                    }
                    // One clip that cannot be heard costs the run that
                    // clip: the others are still wanted.
                    Err(Halt::Failed(error)) => {
                        log::warn!("captions: a clip was not heard: {error}");
                        self.missed += 1;
                        self.message = error;
                    }
                }
                self.done += 1;
                self.windows_done += windows;
                self.advance(studio);
            }
            // Asked with the studio unborrowed, on a turn of its own; see
            // `host::after_dialog`.
            CaptionsMsg::ImportSrt => crate::host::pick_files_then(
                t("captions.importSrt"),
                Some((t("captions.subRipSubtitles"), &["srt"])),
                |studio, _, _, paths| {
                    if let Some(path) = paths.into_iter().next() {
                        studio.handle(Msg::Captions(CaptionsMsg::ImportSrtFrom(path)));
                    }
                },
            ),
            CaptionsMsg::ImportSrtFrom(path) => self.import_srt(studio, &path),
            CaptionsMsg::ExportSrt => self.ask_export_srt(studio),
            CaptionsMsg::ExportSrtTo(path) => self.export_srt(studio, &path),
            CaptionsMsg::ListClicked {
                index,
                range,
                toggle,
            } => self.list_click(studio, index, range, toggle),
            CaptionsMsg::ListFocused(index) => {
                if let Some(row) = list_rows(studio).into_iter().nth(index) {
                    studio.seek(row.start as f32);
                }
            }
            CaptionsMsg::ListText { item, text } => {
                if let Some(row) = list_rows(studio).into_iter().find(|row| row.id == item) {
                    if text.trim().is_empty() {
                        edit_captions(studio, vec![CaptionEdit::Delete { items: vec![item] }]);
                    } else if text != row.text {
                        edit_captions(studio, vec![CaptionEdit::SetText { item, text }]);
                    }
                }
            }
            CaptionsMsg::ListReplace {
                find,
                with,
                match_case,
                whole_word,
            } => {
                let count: usize = list_rows(studio)
                    .iter()
                    .map(|row| {
                        concat_doc::commands::caption_matches(
                            &row.text, &find, match_case, whole_word,
                        )
                        .len()
                    })
                    .sum();
                if count == 0 {
                    studio.notify(&t("captions.nothingMatched"), false);
                    return;
                }
                edit_captions(
                    studio,
                    vec![CaptionEdit::Replace {
                        find,
                        with,
                        match_case,
                        whole_word,
                        lane: None,
                    }],
                );
                studio.notify(&tf("captions.replacedCount", &[&count]), false);
            }
            CaptionsMsg::ListSplit { index, caret } => {
                if let Some(row) = list_rows(studio).into_iter().nth(index)
                    && let Some(word) = word_at(&row.text, caret)
                    && word > 0
                {
                    edit_captions(
                        studio,
                        vec![CaptionEdit::Split {
                            item: row.id,
                            at_word: word,
                        }],
                    );
                }
            }
            CaptionsMsg::ListMerge { caret_row } => {
                let rows = list_rows(studio);
                let chosen: Vec<&CaptionRow> = rows
                    .iter()
                    .filter(|row| self.list_selected.contains(&row.id))
                    .collect();
                let edits: Vec<CaptionEdit> = match chosen.as_slice() {
                    [first, rest @ ..] if !rest.is_empty() => rest
                        .iter()
                        .map(|_| CaptionEdit::Merge { item: first.id })
                        .collect(),
                    [only] => vec![CaptionEdit::Merge { item: only.id }],
                    _ => caret_row
                        .and_then(|index| rows.get(index))
                        .map(|row| vec![CaptionEdit::Merge { item: row.id }])
                        .unwrap_or_default(),
                };
                if !edits.is_empty() {
                    edit_captions(studio, edits);
                }
            }
            CaptionsMsg::ListDelete => {
                let items = self.chosen(studio);
                if !items.is_empty() {
                    edit_captions(studio, vec![CaptionEdit::Delete { items }]);
                    self.list_selected.clear();
                }
            }
            CaptionsMsg::ListNudge(seconds) => {
                let items = self.chosen(studio);
                if let Some(by) = concat_doc::TickDur::from_display_seconds(seconds)
                    && !items.is_empty()
                {
                    edit_captions(studio, vec![CaptionEdit::Shift { items, by }]);
                }
            }
            CaptionsMsg::ListKeyword { index, caret } => {
                if let Some(row) = list_rows(studio).into_iter().nth(index)
                    && let Some(word) = word_at(&row.text, caret)
                {
                    let on = !row.words.get(word).is_some_and(|w| w.keyword);
                    edit_captions(
                        studio,
                        vec![CaptionEdit::SetKeyword {
                            item: row.id,
                            word,
                            on,
                        }],
                    );
                }
            }
        }
    }

    /// The captions the list's edits act on: those selected that are still
    /// there.
    fn chosen(&self, studio: &Studio) -> Vec<ItemId> {
        list_rows(studio)
            .into_iter()
            .map(|row| row.id)
            .filter(|id| self.list_selected.contains(id))
            .collect()
    }

    /// A row clicked: the playhead to where the caption starts, and the
    /// selection as the keys held say.
    fn list_click(&mut self, studio: &mut Studio, index: usize, range: bool, toggle: bool) {
        let rows = list_rows(studio);
        let Some(row) = rows.get(index) else {
            return;
        };
        if range && let Some(anchor) = self.list_anchor.filter(|a| *a < rows.len()) {
            let (from, to) = (anchor.min(index), anchor.max(index));
            self.list_selected = rows[from..=to].iter().map(|row| row.id).collect();
        } else if toggle {
            if let Some(at) = self.list_selected.iter().position(|id| *id == row.id) {
                self.list_selected.remove(at);
            } else {
                self.list_selected.push(row.id);
            }
            self.list_anchor = Some(index);
        } else {
            self.list_selected = vec![row.id];
            self.list_anchor = Some(index);
        }
        studio.seek(row.start as f32);
    }

    /// The caption list's rows as the window draws them.
    pub fn list_data(&self, studio: &Studio) -> Vec<CaptionRowData> {
        list_rows(studio)
            .into_iter()
            .map(|row| CaptionRowData {
                id: row.id.to_string().into(),
                time: caption_time(row.start).into(),
                text: row.text.as_str().into(),
                selected: self.list_selected.contains(&row.id),
            })
            .collect()
    }

    /// A SubRip file's cues as captions where the file times them, with
    /// the sheet's look: one batch, one undo step. A file that is not
    /// UTF-8 is read as best it can be.
    fn import_srt(&mut self, studio: &mut Studio, path: &Path) {
        let cues = std::fs::read(path)
            .map_err(|error| error.to_string())
            .map(|bytes| srt::parse(&String::from_utf8_lossy(&bytes)));
        let cues = match cues {
            Ok(cues) => cues,
            Err(error) => {
                log::warn!(
                    "captions: reading the subtitles in {} failed: {error}; no captions were placed",
                    crate::studio::file_name_of(&path.to_string_lossy())
                );
                self.message = tf("captions.couldNotReadSubtitles", &[&error]);
                return;
            }
        };
        let (base, scale) = caption_base(studio);
        let look = (self.look().0, self.look().1 * scale);
        let count = cues
            .iter()
            .filter(|cue| !cue.text.trim().is_empty())
            .count();
        let commands = srt_commands(cues, look, base.as_ref());
        if commands.is_empty() {
            self.message = t("captions.noSubtitlesInFile");
            return;
        }
        self.open = false;
        log::info!(
            "captions: placed {count} captions from the subtitles in {}",
            crate::studio::file_name_of(&path.to_string_lossy())
        );
        let _told = crate::studio::Asked::told();
        studio.apply(Command::Batch { commands });
        studio.notify(&tf("captions.addedCaptions", &[&count]), false);
    }

    /// Asks where to write the captions, offering the project's folder
    /// and its name. A phone has no such dialog: the file is written
    /// beside the project under a name nothing there has, and handed to
    /// the phone to put where its file manager shows it.
    fn ask_export_srt(&mut self, studio: &mut Studio) {
        if export_lane(studio).is_none() {
            self.message = t("captions.noCaptionsToExport");
            return;
        }
        let name = format!("{}.srt", file_stem(studio));
        // No project, no project folder: Documents, as anywhere else a
        // file is written with nothing better to offer.
        let folder = studio
            .session
            .as_ref()
            .map(|session| PathBuf::from(session.path()))
            .unwrap_or_else(|| PathBuf::from(crate::studio::home_folder("Documents")));
        let title = t("captions.exportSrt");
        let family = t("captions.subRipSubtitles");
        crate::host::after_dialog(
            move || {
                let chosen = crate::platform::save_file(
                    &title,
                    &folder,
                    &name,
                    (family.as_str(), &["srt"]),
                )?;
                Some(
                    if chosen
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("srt"))
                    {
                        chosen
                    } else {
                        chosen.with_extension("srt")
                    },
                )
            },
            |studio, _, _, path| studio.handle(Msg::Captions(CaptionsMsg::ExportSrtTo(path))),
        );
    }

    /// Writes the captions to `path` as SubRip, and says how many and
    /// where.
    fn export_srt(&mut self, studio: &mut Studio, path: &Path) {
        let Some(lane) = export_lane(studio) else {
            self.message = t("captions.noCaptionsToExport");
            return;
        };
        let cues = srt::title_cues(studio.doc(), Some(lane.lane));
        if let Err(error) = std::fs::write(path, srt::write(&cues)) {
            log::warn!(
                "captions: writing the subtitles to {} failed: {error}; nothing was exported",
                crate::studio::file_name_of(&path.to_string_lossy())
            );
            self.message = tf("captions.couldNotWriteSubtitles", &[&error]);
            return;
        }
        log::info!(
            "captions: exported {} captions to {}",
            cues.len(),
            crate::studio::file_name_of(&path.to_string_lossy())
        );
        self.open = false;
        let count = cues.len();
        // Which lane was written goes without saying when it was the
        // selected title's, or the only lane with titles; otherwise the
        // notice says it was the busiest, and how to pick another.
        let busiest = lane.busiest && srt::title_lanes(studio.doc()) > 1;
        // Each key spelled out where it is used: scripts/locales.py finds
        // the strings the source asks for by reading it.
        let place = path.display().to_string();
        let said = if busiest {
            tf("captions.exportedBusiestLane", &[&count, &place])
        } else {
            tf("captions.exportedCaptions", &[&count, &place])
        };
        studio.notify(&said, false);
    }

    /// The sheet opened afresh. `clip` is the clip it was opened on, if
    /// any: the switch starts on when that clip has sound, or when a clip's
    /// menu asked for its voice (`voice`), in which case a clip without
    /// sound falls to the first clip that has some.
    /// On a desk the panel is the library's Captions page, not a sheet:
    /// the library is put in the dock if it was taken out, and turned to
    /// that page. A window too narrow for the library beside the work
    /// keeps the sheet.
    fn show_in_library(&mut self, studio: &mut Studio) {
        if studio.compact {
            return;
        }
        self.open = false;
        if !studio.dock.contains(crate::ui::PaneKind::Media) {
            crate::add_pane(studio, crate::ui::PaneKind::Media);
            studio.remember_layout_soon();
        }
        studio.captions_jump += 1;
    }

    fn open_on(&mut self, studio: &Studio, clip: Option<String>, voice: bool) {
        let installed = installed(&studio.settings.transcribers);
        let model = installed.iter().position(|model| model.active).unwrap_or(0);
        let sources = sources(studio);
        let sounding = clip.filter(|id| sources.iter().any(|source| &source.id == id));
        // A timeline with sound is captioned from its sound: the script is
        // for one that has none, or for whoever turns the switch off.
        let from_voice = voice || !sources.is_empty();
        // No one clip was meant, so all of them are.
        let every = sounding.is_none();
        let clip = sounding.or_else(|| {
            from_voice
                .then(|| sources.first().map(|source| source.id.clone()))
                .flatten()
        });
        let (minimum_words, maximum_words) = self.word_limits();
        *self = CaptionsPane {
            open: true,
            from_voice,
            clip,
            every,
            minimum_words,
            maximum_words,
            chosen_with: studio.sole_selection(),
            model,
            // A code the list no longer has is heard instead.
            language: studio
                .prefs
                .caption_language
                .clone()
                .filter(|code| language_row(Some(code)) > 0),
            timings: std::mem::take(&mut self.timings),
            shown: self.shown,
            ..CaptionsPane::default()
        };
    }

    /// The clip the panel transcribes, and the one its list shows - the
    /// same answer for both, so it never runs a clip it is not showing.
    /// The editor stays live under the panel: a clip with sound selected
    /// since the panel's clip was chosen is the one meant now, and is
    /// taken. Otherwise the chosen clip while it is still on the timeline
    /// with sound, and none - nothing to run - when it is not.
    fn subject_clip(&self, studio: &Studio, sources: &[Source]) -> Option<String> {
        follow_selection(
            studio.sole_selection(),
            self.chosen_with.as_deref(),
            self.clip.as_deref(),
            |id| sources.iter().any(|source| source.id == id),
        )
    }

    /// Whether the run is over every clip with sound: the first row is
    /// chosen, the timeline has more than one, and no clip with sound has
    /// been selected since - that one is the one meant, as it is for a
    /// chosen clip.
    fn every_now(&self, studio: &Studio, sources: &[Source]) -> bool {
        self.every
            && every_row(sources.len()) == 1
            && newly_selected(studio.sole_selection(), self.chosen_with.as_deref(), |id| {
                sources.iter().any(|source| source.id == id)
            })
            .is_none()
    }

    /// Where a caption sits and its size, before its style's own: low on
    /// the frame, at the middle size. Moved and sized after on the canvas.
    fn look(&self) -> (f64, f64) {
        (CAPTION_OFFSETS[0], CAPTION_SIZES[1])
    }

    /// The script as titles, one after another from the playhead.
    fn run_script(&mut self, studio: &mut Studio) {
        let lines = script_captions(&self.text);
        if lines.is_empty() {
            self.message = t("captions.nothingToCaptionYet");
            return;
        }
        let (base, scale) = caption_base(studio);
        let look = (self.look().0, self.look().1 * scale);
        let mut at = f64::from(studio.playhead);
        let cues: Vec<Cue> = lines
            .into_iter()
            .map(|(text, seconds)| {
                let cue = Cue {
                    start: doc_view::tick(at),
                    len: doc_view::len(seconds),
                    words: text,
                    times: Vec::new(),
                    heard: None,
                };
                at += seconds;
                cue
            })
            .collect();
        let count = cues.len();
        let commands: Vec<Command> = place_captions(cues, look, base.as_ref())
            .into_iter()
            .collect();
        self.open = false;
        log::info!(
            "captions: placed {count} captions from a script, from {:.2} s",
            studio.playhead
        );
        let _told = crate::studio::Asked::told();
        studio.apply(Command::Batch { commands });
        studio.notify(&tf("captions.addedCaptions", &[&count]), false);
    }

    /// The sheet's clip through the transcriber on a worker, reporting into
    /// the sheet as it goes.
    /// Begins a run over the timeline's sound: every clip with sound, or
    /// the one the panel shows.
    fn run_sound(&mut self, studio: &mut Studio) {
        let sources = sources(studio);
        let every = self.every_now(studio, &sources);
        let queue: VecDeque<String> = if every {
            sources.iter().map(|source| source.id.clone()).collect()
        } else {
            // The clip the panel shows, and no other: see `subject_clip`.
            self.subject_clip(studio, &sources).into_iter().collect()
        };
        if queue.is_empty() {
            self.message = t("captions.clipNoLongerTimeline");
            return;
        }
        if installed(&studio.settings.transcribers)
            .get(self.model)
            .is_none()
        {
            self.message = t("captions.downloadTranscriberModelFirst");
            return;
        }
        self.cues.clear();
        self.total = queue.len();
        self.done = 0;
        self.missed = 0;
        self.windows_done = 0.0;
        self.windows_all = queue
            .iter()
            .filter_map(|id| studio.clip(id))
            .map(|clip| windows_in(heard_seconds(clip)))
            .sum();
        self.join_source_chain = !every && queue.len() == 1;
        self.queue = queue;
        self.message.clear();
        self.advance(studio);
    }

    /// Starts on the next clip of the run that can be started, and when
    /// there is none left lays down what the run heard.
    fn advance(&mut self, studio: &mut Studio) {
        while let Some(id) = self.queue.pop_front() {
            match self.run_clip(studio, &id) {
                Ok(()) => return,
                Err(why) => {
                    log::warn!("captions: a clip was not started on: {why}");
                    self.missed += 1;
                    self.done += 1;
                    self.message = why;
                }
            }
        }
        self.running = false;
        let (base, scale) = caption_base(studio);
        let look = self.look();
        let look = (look.0, look.1 * scale);
        let cues = std::mem::take(&mut self.cues);
        let count = cues
            .iter()
            .filter(|cue| !cue.words.trim().is_empty())
            .count();
        let Some(command) = place_captions(cues, look, base.as_ref()) else {
            if self.missed > 0 {
                // Nothing to show for the run, and a reason: the panel
                // says it, and the notice when the panel is not there to.
                if !self.open {
                    studio.notify(&self.message, true);
                }
            } else {
                self.open = false;
                log::info!("captions: placed none · nothing was said");
                studio.notify(&t("captions.nothingSaidClip"), true);
            }
            return;
        };
        self.open = false;
        self.message.clear();
        log::info!(
            "captions: placed {count} captions from {} of {} clips",
            self.total - self.missed,
            self.total
        );
        let _told = crate::studio::Asked::told();
        studio.apply(command);
        if self.missed > 0 {
            studio.notify(
                &tf("captions.addedCaptionsMissed", &[&count, &self.missed]),
                true,
            );
        } else {
            studio.notify(&tf("captions.addedCaptions", &[&count]), false);
        }
    }

    /// Starts the transcriber on one clip, or says why it cannot be.
    fn run_clip(&mut self, studio: &mut Studio, id: &str) -> Result<(), String> {
        let Some(clip) = studio.clip(id).cloned() else {
            return Err(t("captions.clipNoLongerTimeline"));
        };
        let Some(media) = doc_view::media_of(studio.committed(), &clip).cloned() else {
            return Err(t("captions.clipHasNoFile"));
        };
        let stream = match &clip.content {
            concat_doc::model::Content::Media(cut) => cut.stream,
            _ => None,
        };
        let speed = doc_view::speed(&clip);
        let single_window = heard_seconds(&clip);
        let chain = if self.join_source_chain {
            let selected =
                doc_view::parse::<ItemId>(id).ok_or_else(|| t("captions.clipNoLongerTimeline"))?;
            caption_source_chain(&caption_source_parts(studio), selected)
        } else {
            Vec::new()
        };
        let (source_start, window, caption_start) = if chain.len() > 1 {
            let first = &chain[0];
            let window: f64 = chain
                .iter()
                .map(|part| part.source_end - part.source_start)
                .sum();
            (first.source_start, window, first.timeline_start)
        } else {
            (
                doc_view::in_point_s(&clip),
                single_window,
                doc_view::start_s(&clip),
            )
        };
        if !window.is_finite() || window <= 0.0 {
            return Err(t("captions.clipHasNoFile"));
        }
        let Some((model, megabytes)) = installed(&studio.settings.transcribers)
            .get(self.model)
            .map(|model| (model.id.clone(), model.megabytes))
        else {
            return Err(t("captions.downloadTranscriberModelFirst"));
        };
        let request = concat_speech::transcribe::TranscribeRequest {
            path: media.path.clone(),
            audio_stream: stream,
            source_start,
            window,
            model_id: model.clone(),
            language: (!concat_speech::transcribe::english_only(&model))
                .then(|| self.language.clone())
                .flatten(),
        };
        let dirs = studio.host.dirs.clone();
        let transcriber = Arc::clone(&studio.host.transcriber);
        // The run as the bar lays it out: the sound read in at a few
        // hundred times its length, the model loaded unless it still is,
        // and whisper a window at a time - at the pace the last run on
        // this model measured, or the estimate by its size.
        let windows = windows_in(request.window);
        let learned = self.timings.get(&model);
        let loaded = studio.host.transcriber.loaded_model().as_deref() == Some(model.as_str());
        let load = if loaded {
            0.0
        } else {
            learned.load.unwrap_or(0.5 + megabytes / 400.0)
        };
        // The fast model hears thirty seconds in under a second on a
        // laptop's CPU, whatever its size on disk.
        let per_window = learned
            .per_unit
            .unwrap_or(if model == concat_speech::parakeet::ID {
                FAST_WINDOW_SECONDS
            } else {
                0.3 + megabytes * WINDOW_SECONDS_PER_MB
            });
        self.pace = Pace::new(vec![
            (Stage::Reading, 0.2 + request.window as f32 / 400.0),
            (Stage::Loading, load),
            (Stage::Working, windows * per_window),
        ]);
        self.subject = Some(Subject {
            clip: id.parse().ok(),
            start: caption_start,
            speed,
            model,
            windows,
        });
        self.running = true;
        self.message.clear();
        let epoch = crate::host::project_epoch();
        spawn_long_in_project(
            move || {
                let report = move |stage: JobStage| {
                    on_ui_in_project(epoch, move |studio, _, _| {
                        studio.handle(Msg::Captions(CaptionsMsg::Progress(stage)));
                    });
                };
                // In a process of its own where the machine can start one:
                // whisper failing there costs the captions one run and never
                // the editor (#673, #736, #715). CONCAT_TRANSCRIBE_IN_PROCESS
                // keeps it here.
                if std::env::var_os("CONCAT_TRANSCRIBE_IN_PROCESS").is_none()
                    && let Ok(program) = std::env::current_exe()
                    && let Some(heard) =
                        concat_speech::apart::transcribe(&program, &dirs, &request, report)
                {
                    return heard;
                }
                transcriber.transcribe(&dirs, &request, report)
            },
            |studio, _, _, result| studio.handle(Msg::Captions(CaptionsMsg::Finished(result))),
        );
        Ok(())
    }

    /// Whether the model the sheet has chosen hears only English.
    fn english_only(&self, studio: &Studio) -> bool {
        installed(&studio.settings.transcribers)
            .get(self.model)
            .is_some_and(|model| concat_speech::transcribe::english_only(&model.id))
    }

    /// The sheet's language list: "Auto-detect", then every language
    /// whisper knows by its own name. An English-only model hears English
    /// and nothing else, so its list is English alone, and is not a choice.
    /// Empty while the sheet is closed, which is most of the time.
    pub fn language_rows(&self, studio: &Studio) -> Vec<slint::SharedString> {
        if !self.open && !self.shown {
            return Vec::new();
        }
        if self.english_only(studio) {
            return vec![ENGLISH.into()];
        }
        std::iter::once(t("captions.autoDetect").into())
            .chain(
                concat_speech::transcribe::LANGUAGES
                    .iter()
                    .map(|(_, name)| (*name).into()),
            )
            .collect()
    }

    /// The sheet as Slint shows it.
    pub fn data(&self, studio: &Studio) -> CaptionsSheetData {
        let sources = if self.open || self.shown {
            sources(studio)
        } else {
            Vec::new()
        };
        let first = every_row(sources.len());
        let source = if self.every_now(studio, &sources) {
            0
        } else {
            self.subject_clip(studio, &sources)
                .and_then(|id| sources.iter().position(|source| source.id == id))
                .map_or(-1, |index| (index + first) as i32)
        };
        let labels: Vec<slint::SharedString> = (first == 1)
            .then(|| t("captions.everyClip").into())
            .into_iter()
            .chain(sources.into_iter().map(|source| source.label.into()))
            .collect();
        // One clip's bar, where it sits in the run's.
        let windows = self.subject.as_ref().map_or(0.0, |subject| subject.windows);
        let (before, share) = within(self.windows_done, windows, self.windows_all);
        let rest = (self.windows_all - self.windows_done - windows).max(0.0);
        let left = match self.subject.as_ref() {
            _ if self.pace.left < 0.0 => -1.0,
            _ if rest <= 0.0 => self.pace.left,
            Some(subject) => match self.timings.get(&subject.model).per_unit {
                Some(per) => self.pace.left + rest * per,
                None => -1.0,
            },
            None => -1.0,
        };
        let english_only = self.english_only(studio);
        let (minimum_words, maximum_words) = self.word_limits();
        CaptionsSheetData {
            open: self.open,
            from_voice: self.from_voice,
            sources: std::rc::Rc::new(slint::VecModel::from(labels)).into(),
            source,
            text: self.text.as_str().into(),
            model: self.model as i32,
            language: if english_only {
                0
            } else {
                language_row(self.language.as_deref()) as i32
            },
            language_fixed: english_only,
            split: self.split as i32,
            minimum_words: minimum_words as f32,
            maximum_words: maximum_words as f32,
            running: self.running,
            progress: before + share * self.pace.floor,
            ceiling: before + share * self.pace.ceiling,
            step: self.pace.step,
            left,
            stage: match self.pace.stage() {
                Some(Stage::Loading) => t("captions.loadingTheModel"),
                Some(Stage::Working) if self.total > 1 => tf(
                    "captions.transcribingClipOf",
                    &[&(self.done + 1).min(self.total), &self.total],
                ),
                Some(Stage::Working) => t("captions.transcribing"),
                _ => t("captions.readingTheSound"),
            }
            .into(),
            ready: !installed(&studio.settings.transcribers).is_empty(),
            message: self.message.as_str().into(),
        }
    }
}

/// English, as the language list names it.
const ENGLISH: &str = "English";

/// The language list's row for `code`: 0, "Auto-detect", for none and
/// for a code the list does not have.
fn language_row(code: Option<&str>) -> usize {
    code.and_then(|code| {
        concat_speech::transcribe::LANGUAGES
            .iter()
            .position(|(known, _)| *known == code)
    })
    .map_or(0, |index| index + 1)
}

/// The language at row `index` of the list; `None` for "Auto-detect" and
/// for a row past its end.
fn language_at(index: i32) -> Option<String> {
    usize::try_from(index)
        .ok()
        .and_then(|row| row.checked_sub(1))
        .and_then(|row| concat_speech::transcribe::LANGUAGES.get(row))
        .map(|(code, _)| (*code).to_owned())
}

/// Imported cues keep the file's timing, including captions shorter than
/// generated speech segments. The title command applies the engine's minimum
/// clip duration where needed.
fn srt_commands(cues: Vec<srt::Cue>, look: (f64, f64), base: Option<&Title>) -> Vec<Command> {
    place_captions(concat_host::srt::to_captions(cues), look, base)
        .into_iter()
        .collect()
}

/// The lane an SRT export writes out.
struct ExportLane {
    lane: LaneId,
    /// Chosen as the lane with the most titles, not by a selected title.
    busiest: bool,
}

/// The lane whose titles are written out as captions: the selected
/// title's; or with no title selected, the lane with the most titles -
/// captions come many to a lane, a title card one or two, and nothing
/// else in the document tells them apart (see `srt::busiest_title_lane`).
/// None when the timeline has no title.
fn export_lane(studio: &Studio) -> Option<ExportLane> {
    let selected = studio
        .sole_selection()
        .and_then(|id| studio.clip(&id))
        .filter(|clip| studio.kind(clip) == Kind::Text)
        .map(|clip| clip.lane);
    match selected {
        Some(lane) => Some(ExportLane {
            lane,
            busiest: false,
        }),
        None => srt::busiest_title_lane(studio.doc()).map(|lane| ExportLane {
            lane,
            busiest: true,
        }),
    }
}

/// The name an export is offered under: the project's, as one file name,
/// or "captions" with no project or no usable name.
fn file_stem(studio: &Studio) -> String {
    let name = studio
        .session
        .as_ref()
        .map(|session| session.name().to_owned())
        .unwrap_or_default();
    let stem: String = name
        .trim()
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = stem.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if stem.is_empty() {
        "captions".to_owned()
    } else {
        stem.to_owned()
    }
}

/// [`CaptionsPane::subject_clip`] with the studio taken out: `selected`
/// the sole selection, `chosen_with` the selection when `clip` was chosen,
/// and `sounds` whether a clip is on the timeline with sound.
fn follow_selection(
    selected: Option<String>,
    chosen_with: Option<&str>,
    clip: Option<&str>,
    sounds: impl Fn(&str) -> bool,
) -> Option<String> {
    if let Some(selected) = newly_selected(selected, chosen_with, &sounds) {
        return Some(selected);
    }
    clip.filter(|id| sounds(id)).map(str::to_owned)
}

/// The clip with sound selected since the panel's choice was made, when
/// one has been: `selected` the sole selection now, `chosen_with` what it
/// was then.
fn newly_selected(
    selected: Option<String>,
    chosen_with: Option<&str>,
    sounds: impl Fn(&str) -> bool,
) -> Option<String> {
    selected
        .filter(|id| sounds(id))
        .filter(|id| Some(id.as_str()) != chosen_with)
}

/// How many rows the clip list has before its clips: one, "Every clip
/// with sound", when there is more than one clip to mean by it.
fn every_row(clips: usize) -> usize {
    usize::from(clips > 1)
}

/// The seconds of its file a clip plays, which is what is heard of it.
fn heard_seconds(clip: &concat_doc::model::Item) -> f64 {
    doc_view::covered(clip).map_or_else(
        || doc_view::len_s(clip) * doc_view::speed(clip).abs(),
        |(_, span)| doc_view::dur_secs(span).abs(),
    )
}

/// The thirty-second windows the transcriber reads `seconds` of sound in.
fn windows_in(seconds: f64) -> f32 {
    (seconds / 30.0).ceil().max(1.0) as f32
}

/// Where one clip's bar sits in a run's: the part of the run before it,
/// and the part that is it, by their windows. The whole bar when the run
/// is the one clip.
fn within(done: f32, clip: f32, all: f32) -> (f32, f32) {
    if all <= 0.0 || clip >= all {
        return (0.0, 1.0);
    }
    ((done / all).clamp(0.0, 1.0), (clip / all).clamp(0.0, 1.0))
}

/// A clip on the timeline whose voice can be captioned, as the sheet's
/// list shows it.
struct Source {
    id: String,
    label: String,
}

/// The clips on the current timeline that have sound, in the order they
/// play: an audio clip, or a video whose file has an audio stream.
fn sources(studio: &Studio) -> Vec<Source> {
    let doc = studio.doc();
    let mut clips: Vec<_> = doc_view::items(doc)
        .into_iter()
        .filter(|(_, clip)| studio.clip_has_sound(clip))
        .map(|(id, clip)| {
            let name = doc_view::media_of(doc, clip)
                .map_or(clip.name.as_str(), |media| media.name.as_str());
            (clip.start, id, name.to_owned())
        })
        .collect();
    clips.sort_by_key(|(start, id, _)| (*start, *id));
    clips
        .into_iter()
        .map(|(start, id, name)| Source {
            id: id.to_string(),
            label: source_label(&name, doc_view::secs(start)),
        })
        .collect()
}

/// A clip as the list names it: its file and where it starts on the
/// timeline, so two clips of one file are told apart.
fn source_label(name: &str, start: f64) -> String {
    let seconds = start.max(0.0).floor() as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{name} · {hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{name} · {minutes}:{seconds:02}")
    }
}

/// A constant-speed piece of a file on the timeline. These are the only
/// pieces eligible to be joined for one transcription: speed curves and
/// reverse playback keep the established single-clip path.
#[derive(Clone, Copy, Debug)]
struct CaptionSourcePart {
    id: ItemId,
    lane: LaneId,
    media: MediaId,
    stream: Option<u32>,
    speed: f64,
    timeline_start: f64,
    timeline_end: f64,
    source_start: f64,
    source_end: f64,
}

/// Adjacent pieces may differ by a tick after conversion to seconds, but
/// may not contain a real gap or overlap.
const CAPTION_SOURCE_JOIN_EPSILON: f64 = 1e-6;

/// The constant-speed media pieces of the showing sequence, with both
/// their timeline and source ranges.
fn caption_source_parts(studio: &Studio) -> Vec<CaptionSourcePart> {
    doc_view::items(studio.doc())
        .into_iter()
        .filter_map(|(id, item)| {
            let concat_doc::model::Content::Media(cut) = &item.content else {
                return None;
            };
            let speed = doc_view::constant_speed(item)?.display();
            if !speed.is_finite() || speed <= 0.0 {
                return None;
            }
            let (_, span) = doc_view::covered(item)?;
            let source_span = doc_view::dur_secs(span);
            let source_start = doc_view::in_point_s(item);
            let timeline_start = doc_view::start_s(item);
            let timeline_end = doc_view::end_s(item);
            if !source_span.is_finite()
                || source_span <= 0.0
                || !source_start.is_finite()
                || !timeline_start.is_finite()
                || !timeline_end.is_finite()
            {
                return None;
            }
            Some(CaptionSourcePart {
                id,
                lane: item.lane,
                media: cut.media,
                stream: cut.stream,
                speed,
                timeline_start,
                timeline_end,
                source_start,
                source_end: source_start + source_span,
            })
        })
        .collect()
}

/// The contiguous run containing `selected`: same lane, file, audio
/// stream and forward constant speed, touching in both timeline and source
/// time. It works from any piece in the run, not only its first one.
fn caption_source_chain(parts: &[CaptionSourcePart], selected: ItemId) -> Vec<CaptionSourcePart> {
    let Some(chosen) = parts.iter().find(|part| part.id == selected).copied() else {
        return Vec::new();
    };
    let mut matching: Vec<CaptionSourcePart> = parts
        .iter()
        .filter(|part| {
            part.lane == chosen.lane
                && part.media == chosen.media
                && part.stream == chosen.stream
                && (part.speed - chosen.speed).abs() <= 1e-9
        })
        .copied()
        .collect();
    matching.sort_by(|left, right| left.timeline_start.total_cmp(&right.timeline_start));
    let Some(mut first) = matching.iter().position(|part| part.id == selected) else {
        return Vec::new();
    };
    let mut last = first;
    let touches = |left: &CaptionSourcePart, right: &CaptionSourcePart| {
        (left.timeline_end - right.timeline_start).abs() <= CAPTION_SOURCE_JOIN_EPSILON
            && (left.source_end - right.source_start).abs() <= CAPTION_SOURCE_JOIN_EPSILON
    };
    while first > 0 && touches(&matching[first - 1], &matching[first]) {
        first -= 1;
    }
    while last + 1 < matching.len() && touches(&matching[last], &matching[last + 1]) {
        last += 1;
    }
    matching[first..=last].to_vec()
}

/// The look captions are set in, before their own size and place: the
/// picked caption style's, with its words' looks, and the style's own
/// size as a multiple of the middle one.
fn caption_base(studio: &Studio) -> (Option<Title>, f64) {
    match picked_style(studio) {
        Some(style) => (Some(style.title(CAPTION_SIZES[1])), style.size),
        None => (None, 1.0),
    }
}

/// How heard words are laid on screen: the picked style's layout - a
/// short line for a text preset - or the one the sheet's words-on-screen
/// row picks over it.
fn caption_layout(studio: &Studio, row: usize) -> Layout {
    let base = picked_style(studio).map_or(Layout::SHORT, |style| style.layout);
    let over = match row {
        1 => Layout::SHORT,
        2 => Layout::TWO_LINES,
        3 => Layout::ONE_WORD,
        _ => return base,
    };
    base.with(LayoutChange::of(over))
}

/// The lines heard laid out afresh in `layout`: each run of lines that
/// carry their words cut again from the words, any line without kept as
/// it is.
fn in_split(
    segments: Vec<Segment>,
    split: Layout,
    min_words: usize,
    max_words: usize,
) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut words = Vec::new();
    for segment in segments {
        if segment.words.is_empty() {
            out.extend(captions_with_limits(
                &std::mem::take(&mut words),
                split,
                min_words,
                max_words,
            ));
            out.push(segment);
        } else {
            words.extend(segment.words);
        }
    }
    out.extend(captions_with_limits(&words, split, min_words, max_words));
    out
}

/// The style captions are first set in, before one is picked.
const FIRST_STYLE: &str = "concat.classic";

/// The caption style the sheet shows as picked and captions are set in:
/// the one remembered, while it is still installed, else Classic.
pub fn caption_style_id(studio: &Studio) -> &str {
    studio
        .prefs
        .caption_look
        .as_deref()
        .filter(|id| concat_host::caption_styles::find(&studio.host.dirs, id).is_some())
        .unwrap_or(FIRST_STYLE)
}

/// The picked caption style itself.
fn picked_style(studio: &Studio) -> Option<CaptionPackage> {
    concat_host::caption_styles::find(&studio.host.dirs, caption_style_id(studio))
}

/// Longest a caption line gets before it is wrapped: about what two lines
/// of broadcast subtitle hold, and what a reader takes in at a glance.
const CAPTION_CHARS: usize = 42;

/// A script as caption lines, each with how long it stays up: a line's
/// reading time at [`CHARS_PER_SECOND`], held to one second at least so
/// a short word is not a flicker, and seven at most so a long line does
/// not hang. A line break in the script is a break the author asked for;
/// within a paragraph a sentence is a caption, and a long sentence wraps
/// at its words.
fn script_captions(text: &str) -> Vec<(String, f64)> {
    text.lines()
        .flat_map(sentences)
        .flat_map(|sentence| wrap_caption(&sentence))
        .map(|line| {
            let seconds =
                (line.chars().count() as f64 / f64::from(CHARS_PER_SECOND)).clamp(1.0, 7.0);
            (line, seconds)
        })
        .collect()
}

/// A paragraph's sentences. A full stop, question or exclamation mark ends
/// one when it is followed by space or by the end - so "3.5" and "e.g." hold
/// together - and the CJK marks end one on their own.
fn sentences(paragraph: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = paragraph.chars().peekable();
    while let Some(ch) = chars.next() {
        current.push(ch);
        let ends = match ch {
            '。' | '！' | '？' => true,
            '.' | '!' | '?' => chars.peek().is_none_or(|next| next.is_whitespace()),
            _ => false,
        };
        if ends {
            let sentence = current.trim();
            if !sentence.is_empty() {
                out.push(sentence.to_owned());
            }
            current.clear();
        }
    }
    let rest = current.trim();
    if !rest.is_empty() {
        out.push(rest.to_owned());
    }
    out
}

/// A sentence in lines of at most [`CAPTION_CHARS`], broken between words;
/// a word longer than a line, or a run of CJK with no spaces, is broken
/// where it must be.
fn wrap_caption(sentence: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut line_chars = 0;
    for word in sentence.split_whitespace() {
        let word_chars = word.chars().count();
        if line_chars > 0 && line_chars + 1 + word_chars > CAPTION_CHARS {
            lines.push(std::mem::take(&mut line));
            line_chars = 0;
        }
        if word_chars > CAPTION_CHARS {
            let mut piece = String::new();
            for ch in word.chars() {
                piece.push(ch);
                if piece.chars().count() == CAPTION_CHARS {
                    lines.push(std::mem::take(&mut piece));
                }
            }
            line = piece;
            line_chars = line.chars().count();
            continue;
        }
        if line_chars > 0 {
            line.push(' ');
            line_chars += 1;
        }
        line.push_str(word);
        line_chars += word_chars;
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Every caption of the timeline showing, in time order.
fn list_rows(studio: &Studio) -> Vec<CaptionRow> {
    let doc = studio.doc();
    doc.view
        .showing
        .map(|sequence| caption_rows(doc, sequence, None))
        .unwrap_or_default()
}

/// The caption list's edits as one step.
fn edit_captions(studio: &mut Studio, edits: Vec<CaptionEdit>) {
    studio.apply(Command::EditCaptions { edits });
}

/// The word of `text` a caret at byte `caret` is in, or the next one
/// when it is between words, counted as whitespace parts them.
fn word_at(text: &str, caret: usize) -> Option<usize> {
    let at = text
        .char_indices()
        .take_while(|(byte, _)| *byte < caret)
        .count() as u32;
    let spans = concat_doc::model::word_spans(text);
    spans
        .iter()
        .position(|(_, from, to)| at >= *from && at <= *to)
        .or_else(|| spans.iter().position(|(_, from, _)| *from >= at))
}

/// Where a caption starts, as the list shows it: minutes, seconds and
/// hundredths.
fn caption_time(seconds: f64) -> String {
    let hundredths = (seconds.max(0.0) * 100.0).round() as u64;
    format!(
        "{}:{:02}.{:02}",
        hundredths / 6000,
        hundredths / 100 % 60,
        hundredths % 100
    )
}

#[cfg(test)]
mod tests {
    use super::{
        CaptionSourcePart, caption_source_chain, every_row, newly_selected, script_captions,
        source_label, within,
    };

    fn source_part(
        id: &str,
        lane: &str,
        media: &str,
        stream: Option<u32>,
        speed: f64,
        timeline_start: f64,
        source_start: f64,
        duration: f64,
    ) -> CaptionSourcePart {
        CaptionSourcePart {
            id: crate::doc_view::parse(id).unwrap(),
            lane: crate::doc_view::parse(lane).unwrap(),
            media: crate::doc_view::parse(media).unwrap(),
            stream,
            speed,
            timeline_start,
            timeline_end: timeline_start + duration,
            source_start,
            source_end: source_start + duration * speed,
        }
    }

    #[test]
    fn a_split_clip_transcribes_the_whole_contiguous_source_chain_from_any_piece() {
        let parts = [
            source_part("c1", "t1", "m1", Some(0), 1.0, 0.0, 0.0, 5.0),
            source_part("c2", "t1", "m1", Some(0), 1.0, 5.0, 5.0, 4.0),
            source_part("c3", "t1", "m1", Some(0), 1.0, 9.0, 9.0, 6.0),
            // Same file, but a separate occurrence later on the timeline.
            source_part("c4", "t1", "m1", Some(0), 1.0, 30.0, 30.0, 5.0),
        ];
        let expected = ["c1", "c2", "c3"];
        for selected in ["c1", "c2", "c3"] {
            let id = crate::doc_view::parse(selected).unwrap();
            let chain = caption_source_chain(&parts, id);
            let ids: Vec<String> = chain.iter().map(|part| part.id.to_string()).collect();
            assert_eq!(ids, expected);
            assert_eq!(chain[0].timeline_start, 0.0);
            assert_eq!(chain[0].source_start, 0.0);
            assert_eq!(
                chain
                    .iter()
                    .map(|part| part.source_end - part.source_start)
                    .sum::<f64>(),
                15.0
            );
        }
    }

    #[test]
    fn split_clip_chain_does_not_cross_a_gap_or_mismatch() {
        let selected = source_part("c1", "t1", "m1", Some(0), 1.0, 0.0, 0.0, 5.0);
        let parts = [
            selected,
            // Timeline gap.
            source_part("c2", "t1", "m1", Some(0), 1.0, 6.0, 5.0, 5.0),
            // Different stream.
            source_part("c3", "t1", "m1", Some(1), 1.0, 5.0, 5.0, 5.0),
            // Different lane.
            source_part("c4", "t2", "m1", Some(0), 1.0, 5.0, 5.0, 5.0),
            // Different speed.
            source_part("c5", "t1", "m1", Some(0), 2.0, 5.0, 5.0, 5.0),
            // Different file.
            source_part("c6", "t1", "m2", Some(0), 1.0, 5.0, 5.0, 5.0),
        ];
        let chain = caption_source_chain(&parts, selected.id);
        assert_eq!(chain.len(), 1);
        assert_eq!(chain[0].id, selected.id);
    }

    /// A file's cues land as one edit, a short one and a two-line one
    /// kept as they were, and the captions written out read back as the
    /// file's own cues.
    #[test]
    fn imported_srt_preserves_short_cues_and_multiline_text() {
        let cues = crate::srt::parse(
            "1\n00:00:01,000 --> 00:00:01,100\nOlá\nAção\n\n2\n00:00:02,000 --> 00:00:03,000\nFim\n",
        );
        let commands = super::srt_commands(cues.clone(), (0.35, 0.04), None);
        assert_eq!(commands.len(), 1, "one edit, so one undo takes them all");
        let mut bench = crate::doc_view::bench::Bench::new();
        bench.apply(&concat_doc::commands::Command::Batch { commands });
        let exported = crate::srt::write(&crate::srt::title_cues(bench.doc(), None));
        assert_eq!(crate::srt::parse(&exported), cues);
        assert_eq!(crate::srt::title_cues(bench.doc(), None).len(), 2);
    }

    /// The panel floats over a live editor: a clip with sound selected
    /// since the panel's clip was chosen is the one it shows and runs; a
    /// pick from its list holds until the selection moves again; and a
    /// chosen clip gone from the timeline is not run unseen.
    #[test]
    fn the_captioned_clip_follows_a_new_selection_of_a_clip_with_sound() {
        let sounds = |id: &str| ["a", "b", "c"].contains(&id);
        let follow = |selected: Option<&str>, chosen_with: Option<&str>, clip: Option<&str>| {
            super::follow_selection(selected.map(str::to_owned), chosen_with, clip, sounds)
        };
        // Opened on A, A still selected: A.
        assert_eq!(
            follow(Some("a"), Some("a"), Some("a")).as_deref(),
            Some("a")
        );
        // B selected on the timeline since: B.
        assert_eq!(
            follow(Some("b"), Some("a"), Some("a")).as_deref(),
            Some("b")
        );
        // C picked from the list with B selected: C, until the selection moves.
        assert_eq!(
            follow(Some("b"), Some("b"), Some("c")).as_deref(),
            Some("c")
        );
        // A title selected - no sound - leaves the choice alone.
        assert_eq!(
            follow(Some("t"), Some("b"), Some("c")).as_deref(),
            Some("c")
        );
        // The chosen clip deleted: nothing to run, rather than a clip unseen.
        assert_eq!(follow(None, None, Some("gone")), None);
    }

    /// Row 0 is "Auto-detect", and a language's row reads back as the
    /// same language; a code the list lacks, or a row past it, is heard.
    #[test]
    fn every_clip_is_offered_only_when_there_is_more_than_one() {
        assert_eq!(every_row(0), 0);
        assert_eq!(every_row(1), 0);
        assert_eq!(every_row(12), 1);
    }

    #[test]
    fn a_clip_selected_since_the_choice_is_the_one_meant_over_every_clip() {
        let sounds = |id: &str| id != "title";
        // Nothing selected since: the choice stands.
        assert_eq!(newly_selected(None, None, sounds), None);
        assert_eq!(newly_selected(Some("a".into()), Some("a"), sounds), None);
        // A clip with sound picked on the timeline since is meant instead.
        assert_eq!(
            newly_selected(Some("b".into()), Some("a"), sounds).as_deref(),
            Some("b")
        );
        // One without sound is not.
        assert_eq!(
            newly_selected(Some("title".into()), Some("a"), sounds),
            None
        );
    }

    #[test]
    fn a_clips_bar_sits_in_its_runs_by_the_sound_in_each() {
        // One clip is the whole bar.
        assert_eq!(within(0.0, 4.0, 4.0), (0.0, 1.0));
        assert_eq!(within(0.0, 0.0, 0.0), (0.0, 1.0));
        // The third of three, a long one after two short: the last half.
        assert_eq!(within(4.0, 4.0, 8.0), (0.5, 0.5));
        // A run's bar only goes forward from clip to clip.
        let (first, share) = within(0.0, 2.0, 8.0);
        let (second, _) = within(2.0, 2.0, 8.0);
        assert!((first + share - second).abs() < 1e-6);
    }

    #[test]
    fn a_language_row_reads_back_as_its_code() {
        assert_eq!(super::language_row(None), 0);
        assert_eq!(super::language_row(Some("klingon")), 0);
        assert_eq!(super::language_at(0), None);
        assert_eq!(super::language_at(-1), None);
        assert_eq!(super::language_at(100_000), None);
        let row = super::language_row(Some("id"));
        assert!(row > 0);
        assert_eq!(super::language_at(row as i32).as_deref(), Some("id"));
        assert_eq!(
            concat_speech::transcribe::LANGUAGES[row - 1].1,
            "Bahasa Indonesia"
        );
    }

    #[test]
    fn imported_srt_ignores_empty_captions() {
        let cues = vec![crate::srt::Cue {
            start: concat_doc::Tick::ZERO,
            end: crate::doc_view::tick(1.0),
            text: "  ".into(),
        }];
        assert!(super::srt_commands(cues, (0.35, 0.04), None).is_empty());
    }

    /// A clip in the voice list is its file and where it starts, in
    /// minutes and seconds, with hours once there are any.
    #[test]
    fn a_voice_is_named_by_its_file_and_where_it_starts() {
        assert_eq!(source_label("Interview.mp4", 0.0), "Interview.mp4 · 0:00");
        assert_eq!(source_label("Interview.mp4", 72.9), "Interview.mp4 · 1:12");
        assert_eq!(source_label("Talk.wav", 3_725.0), "Talk.wav · 1:02:05");
        assert_eq!(source_label("Talk.wav", -1.0), "Talk.wav · 0:00");
    }

    /// A script becomes one caption per sentence, a hand line break is
    /// kept, a long sentence wraps at its words, and each line is held for
    /// its reading time within one to seven seconds.
    #[test]
    fn a_script_is_cut_into_readable_lines() {
        let lines = script_captions(
            "Hello there. This is version 3.5, mind!\n\nA sentence that runs on for far \
             longer than a caption line has any business running on for. Ok?",
        );
        let text: Vec<&str> = lines.iter().map(|(line, _)| line.as_str()).collect();
        assert_eq!(
            text,
            [
                "Hello there.",
                "This is version 3.5, mind!",
                "A sentence that runs on for far longer",
                "than a caption line has any business",
                "running on for.",
                "Ok?",
            ]
        );
        assert!(
            lines
                .iter()
                .all(|(_, seconds)| (1.0..=7.0).contains(seconds))
        );
        assert_eq!(lines[0].1, 1.0);
        assert!(lines[2].1 > lines[0].1);
        assert!(script_captions("  \n ").is_empty());
        assert_eq!(script_captions("你好。再见！").len(), 2);
    }
}
