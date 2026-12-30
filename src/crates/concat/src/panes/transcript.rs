// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The library's Transcript page: everything said on the timeline as text,
//! and the edits made by it. Words taken out of the text are taken out of
//! the video; pauses and fillers go together, each in one undo step.
//!
//! What a file sounds like and what is said in it are facts about the
//! file, kept by `concat-footage`: found once by a worker here, and read
//! from there ever after. Opening the page shows what is known already and
//! works nothing out: hearing an hour of sound through is a minute of the
//! processor's, and is done when a button asks for it - the pauses alone,
//! or the words, which need them.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use concat_core::Halt;
use concat_doc::commands::{Command, Cue, made};
use concat_doc::model::{CaptionLook, ItemId, Model, SequenceId};
use concat_doc::{Document, Tick, TickDur};
use concat_footage::edits::{Plan, seconds, window};
use concat_footage::fillers::{self, Kind};
use concat_footage::moments::{self, Lengths, Moment};
use concat_footage::pauses::Pauses;
use concat_footage::people::People;
use concat_footage::reframe;
use concat_footage::shots::Shots;
use concat_footage::sound::Sound;
use concat_footage::transcript::{self, Facts, Known, Line, Placed, Source};
use concat_footage::words::{Listener, Said, Word};
use concat_speech::JobStage;
use concat_speech::transcribe::{TranscribeRequest, hearing};

use crate::doc_view;
use crate::host::{on_ui_in_project, spawn_long_in_project};
use crate::i18n::{t, tf};
use crate::panes::Msg;
use crate::panes::settings::{SettingsMsg, installed};
use crate::studio::Studio;

/// Everything that can happen to the Transcript page.
#[derive(Debug)]
pub enum TranscriptMsg {
    /// The page came into view, or left it.
    Shown(bool),
    /// Row in the language list, as the Captions page counts them.
    LanguageChanged(i32),
    /// Fetch what hears the words.
    Download,
    /// Listen for the words not heard yet.
    Listen,
    /// Find the pauses, and nothing more.
    FindPauses,
    /// Stop listening. What was heard by then is kept.
    Cancel,
    /// What a worker found out about one file.
    Found(Box<Found>),
    /// How far the listening is, and where its step under way ends.
    Progress(f32, f32),
    /// A worker is done with the files it was given.
    Ended(Result<(), Halt>),
    /// The shortest pause taken out, in seconds.
    ShortestChanged(f64),
    /// Every pause taken out.
    CutPauses,
    /// A kind of filler ticked, or not: its place in [`KINDS`].
    KindToggled(usize),
    /// Every filler of the kinds ticked taken out.
    CutFillers,
    /// A word pressed; with `extend`, the selection reaches to it.
    Pressed {
        /// Its line.
        line: usize,
        /// Its place in the line.
        word: usize,
        /// Shift was held.
        extend: bool,
    },
    /// The pointer dragged over a word.
    Dragged {
        /// Its line.
        line: usize,
        /// Its place in the line.
        word: usize,
    },
    /// Every word selected.
    SelectAll,
    /// Nothing selected.
    SelectNone,
    /// The selection taken out.
    CutSelected,
    /// Words to find.
    Find(String),
    /// The next place they are said, or the one before.
    FindNext(bool),
    /// How long the shorts offered are: a place in [`LENGTHS`].
    ShortLength(usize),
    /// The frame they are made in: a place in [`FRAMES`], or past it for
    /// the timeline's own.
    ShortFrame(usize),
    /// Captions on them, or not.
    ShortCaptions,
    /// A short offered, chosen: its words selected, the playhead there.
    ShortChosen(usize),
    /// A short offered, made.
    MakeOffered(usize),
    /// The selection made a short of.
    MakeShort,
    /// Every short offered, made.
    MakeShorts,
    /// How far the looking for people is.
    Framing(f32),
    /// What was found of who is in the shorts asked for.
    Framed(Result<Pictured, Halt>),
    /// Stop looking, and make no short.
    CancelFraming,
}

/// A stretch of a file's picture: the file, and from where to where in
/// thousandths of its seconds.
type Seen = (String, i64, i64);

/// Who is in the stretches looked at, and where those are cut.
pub type Pictured = BTreeMap<Seen, (People, Shots)>;

/// Shorts asked for, while the people in them are looked for.
struct Asked {
    /// The edits that make them.
    commands: Vec<Command>,
    cancel: Arc<AtomicBool>,
    /// How much was looked at.
    progress: f32,
}

/// The lengths the shorts offered may have, in seconds.
pub const LENGTHS: [Lengths; 3] = [
    Lengths {
        least: 12.0,
        most: 30.0,
    },
    Lengths {
        least: 30.0,
        most: 60.0,
    },
    Lengths {
        least: 60.0,
        most: 90.0,
    },
];

/// The frames a short is made in: what phones show whole.
pub const FRAMES: [(u32, u32); 3] = [(1080, 1920), (1080, 1350), (1080, 1080)];

/// The most shorts offered at once: the best of them. Further down the
/// list nothing stands out, and it is not read.
const OFFERED: usize = 12;

/// What a worker found out about one file's sound.
#[derive(Debug)]
pub struct Found {
    source: Source,
    path: String,
    what: Learnt,
}

/// What a worker learnt of a file.
#[derive(Debug)]
enum Learnt {
    /// All there is to know.
    Known(Known),
    /// Nobody heard it yet, and the worker was not asked to.
    Unheard,
    /// It could not be read; the log says why.
    Failed,
}

/// The fillers the page offers, in its order.
pub const KINDS: [Kind; 3] = [Kind::Hesitation, Kind::Repeat, Kind::Phrase];

/// One piece of a line as the page lays it out.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    /// A word, or a sound no word was written for.
    Said(Placed),
    /// A pause, and the part of it that goes when it is cut.
    Pause((Tick, Tick)),
}

impl Piece {
    fn from(&self) -> Tick {
        match self {
            Piece::Said(word) => word.from,
            Piece::Pause((from, _)) => *from,
        }
    }

    fn to(&self) -> Tick {
        match self {
            Piece::Said(word) => word.to,
            Piece::Pause((_, to)) => *to,
        }
    }
}

/// A line of the page.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Where it starts.
    pub at: Tick,
    /// What is in it.
    pub pieces: Vec<Piece>,
}

/// A place in the text: a line, and a piece in it.
type Place = (usize, usize);

/// A file with sound on the timeline that was not listened to yet.
struct Unheard {
    source: Source,
    path: String,
    sound: Arc<Sound>,
    /// The stretches of it in use, in its own seconds.
    windows: Vec<(f64, f64)>,
    /// How many seconds of them are still to be listened to.
    left: f64,
}

/// What the page's workers are at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Work {
    /// Nothing.
    #[default]
    Idle,
    /// Reading what the store knows of each file.
    Recalling,
    /// Finding what each file sounds like.
    Looking,
    /// Listening for words.
    Listening,
}

/// What the page has to offer, as it shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// No clip has sound.
    Silent = 0,
    /// Finding the pauses.
    Looking = 1,
    /// Nothing is installed that hears words.
    NoModel = 2,
    /// It is being fetched.
    Fetching = 3,
    /// Words are there to be listened for.
    Ready = 4,
    /// Listening.
    Listening = 5,
    /// Everything was heard.
    Heard = 6,
}

/// The page's state.
pub struct TranscriptPane {
    /// The page is up.
    pub shown: bool,
    facts: Facts,
    /// The file each fact is of: a clip linked to another file is looked
    /// at again.
    paths: BTreeMap<Source, String>,
    /// Files that could not be read, so they are not asked again.
    failed: BTreeSet<Source>,
    /// Files whose sound nobody heard yet, with their paths.
    unheard: BTreeMap<Source, String>,
    work: Work,
    cancel: Arc<AtomicBool>,
    /// Listen as soon as the model is here: it was fetched to.
    then_listen: bool,
    /// How far the listening is, and where its step ends.
    pub progress: (f32, f32),
    /// Why the last listening failed, when it did.
    pub message: String,
    settings: Pauses,
    /// The kinds of filler ticked, as [`KINDS`] orders them. A phrase may
    /// be meant, so it is ticked by the person.
    pub kinds: [bool; 3],
    /// The lines as said, and as the page lays them out.
    lines: Vec<Line>,
    pub rows: Vec<Row>,
    /// Counts the changes of `rows`: the window lays them out again when
    /// it moves.
    pub laid: u64,
    /// What taking every pause out would do, and every filler ticked.
    pauses: Option<Plan>,
    fillers: Option<Plan>,
    /// How many fillers there are of each kind.
    pub counts: [usize; 3],
    selected: Option<(Place, Place)>,
    /// How much shorter taking the selection out leaves the video, in
    /// seconds.
    pub saving: f64,
    /// The timeline the text is of, and how many times it was another.
    of: Option<SequenceId>,
    pub turned: i32,
    /// The shorts offered, the best first, and how they are made.
    pub shorts: Vec<Moment>,
    pub short_length: usize,
    pub short_frame: usize,
    pub short_captions: bool,
    asked: Option<Asked>,
    /// The words to find, where they are, and the one gone to.
    query: String,
    finds: Vec<(Place, Place)>,
    find: usize,
}

impl Default for TranscriptPane {
    fn default() -> Self {
        TranscriptPane {
            shown: false,
            facts: Facts::new(),
            paths: BTreeMap::new(),
            failed: BTreeSet::new(),
            unheard: BTreeMap::new(),
            work: Work::Idle,
            cancel: Arc::default(),
            then_listen: false,
            progress: (0.0, 0.0),
            message: String::new(),
            settings: Pauses::default(),
            kinds: [true, true, false],
            lines: Vec::new(),
            rows: Vec::new(),
            laid: 0,
            pauses: None,
            fillers: None,
            counts: [0; 3],
            selected: None,
            saving: 0.0,
            of: None,
            turned: 0,
            shorts: Vec::new(),
            short_length: 1,
            short_frame: 0,
            short_captions: true,
            asked: None,
            query: String::new(),
            finds: Vec::new(),
            find: 0,
        }
    }
}

impl TranscriptPane {
    /// Applies one message.
    pub fn update(&mut self, msg: TranscriptMsg, studio: &mut Studio) {
        let before = self.selected;
        self.take(msg, studio);
        if self.selected != before {
            self.saving = self
                .selected
                .map_or(0.0, |_| seconds(self.strike(studio.committed()).saved()));
        }
    }

    fn take(&mut self, msg: TranscriptMsg, studio: &mut Studio) {
        match msg {
            TranscriptMsg::Shown(shown) => {
                self.shown = shown;
                self.follow(studio);
            }
            TranscriptMsg::LanguageChanged(index) => {
                let language = crate::panes::captions::language_at(index);
                studio.prefs.caption_language = language.clone();
                studio.captions.language = language;
                studio.prefs.save(&studio.host.dirs);
                // Another language's words are another fact of each file.
                self.facts.clear();
                self.follow(studio);
            }
            TranscriptMsg::Download => {
                self.then_listen = true;
                let id = best_model(studio).to_owned();
                studio.handle(Msg::Settings(SettingsMsg::ModelDownload(id)));
            }
            TranscriptMsg::Listen => {
                self.then_listen = true;
                self.follow(studio);
            }
            TranscriptMsg::FindPauses => self.hear(studio),
            TranscriptMsg::Cancel => {
                self.then_listen = false;
                self.cancel.store(true, Ordering::Relaxed);
                studio.host.transcriber.cancel();
            }
            TranscriptMsg::Found(found) => {
                let Found { source, path, what } = *found;
                self.unheard.remove(&source);
                match what {
                    Learnt::Known(known) => {
                        self.facts.insert(source, known);
                        self.paths.insert(source, path);
                    }
                    Learnt::Unheard => {
                        self.unheard.insert(source, path);
                    }
                    Learnt::Failed => {
                        self.failed.insert(source);
                    }
                }
                self.lay(studio);
            }
            TranscriptMsg::Progress(done, next) => self.progress = (done, next),
            TranscriptMsg::Ended(result) => {
                self.work = Work::Idle;
                if let Err(Halt::Failed(error)) = result {
                    log::warn!("transcript: not everything was heard: {error}");
                    self.message = error;
                }
                // What was put on the timeline meanwhile.
                self.follow(studio);
            }
            TranscriptMsg::ShortestChanged(shortest) => {
                self.settings.shortest = shortest.clamp(0.2, 3.0);
                self.lay(studio);
            }
            TranscriptMsg::CutPauses => {
                let plan = self.pauses.take();
                self.make(plan, studio);
            }
            TranscriptMsg::KindToggled(kind) => {
                if let Some(on) = self.kinds.get_mut(kind) {
                    *on = !*on;
                }
                self.lay(studio);
            }
            TranscriptMsg::CutFillers => {
                let plan = self.fillers.take();
                self.make(plan, studio);
            }
            TranscriptMsg::Pressed { line, word, extend } => {
                let Some(piece) = self.piece((line, word)) else {
                    return;
                };
                let at = doc_view::secs(piece.from()) as f32;
                match &mut self.selected {
                    Some((_, head)) if extend => *head = (line, word),
                    _ => {
                        self.selected = Some(((line, word), (line, word)));
                        studio.seek(at);
                    }
                }
            }
            TranscriptMsg::Dragged { line, word } => {
                if self.piece((line, word)).is_some()
                    && let Some((_, head)) = &mut self.selected
                {
                    *head = (line, word);
                }
            }
            TranscriptMsg::SelectAll => {
                self.selected = self.rows.last().map(|row| {
                    (
                        (0, 0),
                        (self.rows.len() - 1, row.pieces.len().saturating_sub(1)),
                    )
                });
            }
            TranscriptMsg::SelectNone => self.selected = None,
            TranscriptMsg::CutSelected => {
                let plan = self.strike(studio.committed());
                let at = plan.spans.first().map(|(from, _)| *from);
                if self.make(Some(plan), studio)
                    && let Some(at) = at
                {
                    studio.seek(doc_view::secs(at) as f32);
                }
            }
            TranscriptMsg::Find(query) => {
                // The first from the playhead on; typed further, from the one
                // it is on, which may still be it.
                let now = self
                    .finds
                    .get(self.find)
                    .and_then(|(from, _)| self.piece(*from))
                    .map_or_else(|| doc_view::tick(f64::from(studio.playhead)), Piece::from);
                self.query = query;
                self.finds = found(&self.rows, &self.query);
                self.find = self
                    .finds
                    .iter()
                    .position(|(from, _)| self.piece(*from).is_some_and(|p| p.from() >= now))
                    .unwrap_or(0);
                self.go_to_find(studio);
            }
            TranscriptMsg::FindNext(forward) => {
                let count = self.finds.len();
                if count > 0 {
                    let step = if forward { 1 } else { count - 1 };
                    self.find = (self.find + step) % count;
                    self.go_to_find(studio);
                }
            }
            TranscriptMsg::ShortLength(length) => {
                self.short_length = length.min(LENGTHS.len() - 1);
                self.lay(studio);
            }
            TranscriptMsg::ShortFrame(frame) => self.short_frame = frame.min(FRAMES.len()),
            TranscriptMsg::ShortCaptions => self.short_captions = !self.short_captions,
            TranscriptMsg::ShortChosen(index) => {
                if let Some(short) = self.shorts.get(index) {
                    let (from, to) = (short.from, short.to);
                    self.selected = self.said_in(from, to);
                    studio.seek(doc_view::secs(from) as f32);
                }
            }
            TranscriptMsg::MakeOffered(index) => {
                let short = self.shorts.get(index).cloned();
                self.make_shorts(short.as_slice(), studio);
            }
            TranscriptMsg::MakeShort => {
                let short = self.selected_moment();
                self.make_shorts(short.as_slice(), studio);
            }
            TranscriptMsg::MakeShorts => {
                // In the order they are said, so their tabs are too.
                let mut shorts = self.shorts.clone();
                shorts.sort_by_key(|short| short.from);
                self.make_shorts(&shorts, studio);
            }
            TranscriptMsg::Framing(done) => {
                if let Some(asked) = &mut self.asked {
                    asked.progress = done;
                }
            }
            TranscriptMsg::Framed(found) => {
                let Some(asked) = self.asked.take() else {
                    return;
                };
                let found = match found {
                    Ok(found) => found,
                    Err(Halt::Cancelled) => return,
                    Err(Halt::Failed(error)) => {
                        log::warn!("transcript: the shorts are framed from the middle: {error}");
                        Pictured::new()
                    }
                };
                self.make_framed(asked.commands, &found, studio);
            }
            TranscriptMsg::CancelFraming => {
                if let Some(asked) = self.asked.take() {
                    asked.cancel.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    /// The first word and the last said from `from` to `to`.
    fn said_in(&self, from: Tick, to: Tick) -> Option<(Place, Place)> {
        let mut places = self
            .said()
            .filter(|(_, word)| word.from >= from && word.to <= to)
            .map(|(place, _)| place);
        let first = places.next()?;
        Some((first, places.last().unwrap_or(first)))
    }

    /// Every word of the text with its place, in order.
    fn said(&self) -> impl Iterator<Item = (Place, &Placed)> {
        self.rows.iter().enumerate().flat_map(|(line, row)| {
            row.pieces
                .iter()
                .enumerate()
                .filter_map(move |(word, piece)| match piece {
                    Piece::Said(said) => Some(((line, word), said)),
                    Piece::Pause(_) => None,
                })
        })
    }

    /// The selection as a moment: from its first word to its last, with a
    /// breath either side. One of those offered is that one.
    fn selected_moment(&self) -> Option<Moment> {
        let range = self.selected_range()?;
        if let Some(short) = self
            .shorts
            .iter()
            .find(|short| self.said_in(short.from, short.to) == Some(range))
        {
            return Some(short.clone());
        }
        let within = |place: &Place| (range.0..=range.1).contains(place);
        let mut words = self.said().filter(|(place, _)| within(place));
        let (first, opening) = words.next()?;
        let (last, closing) = words.last().unwrap_or((first, opening));
        let before = self.said().take_while(|(place, _)| *place < first).last();
        let after = self.said().find(|(place, _)| *place > last);
        let (from, to) = moments::aired(
            (opening.from, closing.to),
            before.map(|(_, word)| word.to),
            after.map(|(_, word)| word.from),
        );
        let said = self.said().filter(|(place, _)| within(place));
        Some(Moment {
            from,
            to,
            title: moments::title(said.map(|(_, word)| &*word.text)),
            weight: 0.0,
        })
    }

    /// Makes each of `shorts` a timeline of its own. In a frame that shows
    /// less than the picture, the people in it are looked for first.
    fn make_shorts(&mut self, shorts: &[Moment], studio: &mut Studio) {
        let Some(sequence) = doc_view::showing(studio.committed()) else {
            return;
        };
        let size = FRAMES.get(self.short_frame).and_then(|(width, height)| {
            Some((NonZeroU32::new(*width)?, NonZeroU32::new(*height)?))
        });
        let commands: Vec<Command> = shorts
            .iter()
            .map(|short| Command::ExcerptTimeline {
                sequence,
                span: Some((short.from, short.to)),
                name: short.title.clone(),
                size,
                captions: self.captions_for(short, studio),
            })
            .collect();
        if commands.is_empty() || self.asked.is_some() {
            return;
        }
        let wanted: BTreeSet<Seen> = studio
            .session
            .as_ref()
            .and_then(|session| shorts_of(&session.document(), &commands))
            .map(|(after, shorts)| {
                shorts
                    .iter()
                    .flat_map(|short| reframe::overflowing(after.tables(), *short))
                    .map(|clip| seen(&clip))
                    .collect()
            })
            .unwrap_or_default();
        if wanted.is_empty() {
            self.make_framed(commands, &Pictured::new(), studio);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.asked = Some(Asked {
            commands,
            cancel: Arc::clone(&cancel),
            progress: 0.0,
        });
        let dirs = studio.host.dirs.clone();
        let epoch = crate::host::project_epoch();
        spawn_long_in_project(
            move || pictured(&dirs, wanted, &cancel, epoch),
            |studio, _, _, found| {
                studio.handle(Msg::Transcript(TranscriptMsg::Framed(found)));
            },
        );
    }

    /// Makes the shorts with the people found in them kept in the frame,
    /// all in one step, and shows the first.
    fn make_framed(&mut self, mut commands: Vec<Command>, found: &Pictured, studio: &mut Studio) {
        let count = commands.len();
        if !found.is_empty()
            && let Some(session) = studio.session.as_ref()
            && let Some((after, shorts)) = shorts_of(&session.document(), &commands)
        {
            let after = after.tables();
            for clip in shorts
                .iter()
                .flat_map(|short| reframe::overflowing(after, *short))
            {
                if let Some((people, shots)) = found.get(&seen(&clip)) {
                    commands.extend(reframe::command(after, clip.clip, shots, people));
                }
            }
        }
        let before = studio.committed().view.tabs.len();
        log::info!("transcript: {count} shorts made");
        let _told = crate::studio::Asked::told();
        if studio.apply(Command::Batch { commands }).is_none() {
            return;
        }
        studio.selection.clear();
        self.selected = None;
        if count > 1
            && let Some(first) = studio.committed().view.tabs.get(before).copied()
        {
            studio.apply(Command::SelectTimeline { sequence: first });
            studio.notify(&tf("transcript.shortsMade", &[&count]), false);
        }
        studio.seek(0.0);
        self.follow(studio);
    }

    /// The captions of a short, when they are wanted and the timeline has
    /// none of its own there.
    fn captions_for(&self, short: &Moment, studio: &Studio) -> Option<(Vec<Cue>, CaptionLook)> {
        if !self.short_captions {
            return None;
        }
        let doc = studio.committed();
        let sequence = doc_view::showing(doc)?;
        let captioned = doc.lanes.index().of(sequence).any(|(lane, _)| {
            doc.lanes
                .get(lane)
                .is_some_and(|lane| lane.captions.is_some())
                && doc
                    .items
                    .index()
                    .overlapping(lane, short.from, short.to)
                    .into_iter()
                    .filter_map(|(id, _, _)| doc.items.get(id))
                    .any(|item| doc.is_caption(item))
        });
        if captioned {
            return None;
        }
        // Each clip's words are heard in it, and a caption is of one clip.
        let mut runs: Vec<(ItemId, Vec<Word>)> = Vec::new();
        for (_, word) in self.said().filter(|(_, word)| {
            word.from >= short.from
                && word.to <= short.to
                && !word.text.is_empty()
                && word.filler != Some(Kind::Hesitation)
        }) {
            let said = Word {
                start: doc_view::secs(word.from),
                end: doc_view::secs(word.to),
                text: word.text.clone(),
                confidence: 1.0,
                keyword: false,
            };
            match runs.last_mut() {
                Some((clip, run)) if *clip == word.spot.clip => run.push(said),
                _ => runs.push((word.spot.clip, vec![said])),
            }
        }
        // A sentence picked out of a longer one begins like any other.
        if let Some(first) = runs.first_mut().and_then(|(_, run)| run.first_mut()) {
            first.text = moments::capital(&first.text);
        }
        let frame = FRAMES
            .get(self.short_frame)
            .map(|(width, height)| f64::from(*width) / f64::from(*height));
        crate::panes::captions::cues_for(studio, &runs, frame)
    }

    /// Lets go of a project's files, and stops what is being found out
    /// about them. The page and its settings stay.
    pub fn forget(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(asked) = &self.asked {
            asked.cancel.store(true, Ordering::Relaxed);
        }
        *self = TranscriptPane {
            shown: self.shown,
            settings: self.settings,
            kinds: self.kinds,
            short_length: self.short_length,
            short_frame: self.short_frame,
            short_captions: self.short_captions,
            laid: self.laid + 1,
            turned: self.turned,
            ..TranscriptPane::default()
        };
    }

    /// Whether it is to listen as soon as a model is here.
    pub fn waits(&self) -> bool {
        self.then_listen
    }

    /// Brings the page up to the timeline: what is known laid out again,
    /// and a worker sent for what is not.
    pub fn follow(&mut self, studio: &Studio) {
        if !self.shown {
            return;
        }
        let doc = studio.committed();
        let paths = &self.paths;
        self.facts.retain(|source, _| {
            doc.media
                .get(source.0)
                .is_some_and(|media| paths.get(source) == Some(&media.path))
        });
        self.unheard.retain(|source, path| {
            doc.media
                .get(source.0)
                .is_some_and(|media| *path == media.path)
        });
        self.lay(studio);
        if self.work == Work::Idle {
            let unknown: Vec<(Source, String)> = files(doc)
                .into_iter()
                .filter(|(source, _)| {
                    !self.facts.contains_key(source)
                        && !self.failed.contains(source)
                        && !self.unheard.contains_key(source)
                })
                .filter_map(|(source, _)| Some((source, doc.media.get(source.0)?.path.clone())))
                .collect();
            if !unknown.is_empty() {
                self.look(unknown, false, studio);
            } else if self.then_listen && fetched(studio).is_none() {
                // Here, or not to be had; the window said which.
                if model(studio).is_some() && self.to_hear(studio) {
                    self.hear(studio);
                } else {
                    self.then_listen = false;
                    self.listen(studio);
                }
            }
        }
    }

    /// Whether the timeline has sound nobody heard yet, which is where its
    /// pauses are still to be found.
    pub fn to_hear(&self, studio: &Studio) -> bool {
        files(studio.committed())
            .keys()
            .any(|source| self.unheard.contains_key(source))
    }

    /// Hears the sound on the timeline that nobody heard yet.
    fn hear(&mut self, studio: &Studio) {
        if self.work != Work::Idle {
            return;
        }
        let files: Vec<(Source, String)> = files(studio.committed())
            .into_keys()
            .filter_map(|source| Some((source, self.unheard.get(&source)?.clone())))
            .collect();
        if !files.is_empty() {
            self.look(files, true, studio);
        }
    }

    /// Finds out what the store knows of each file, its sound and its
    /// words; with `hear`, a sound it does not know is heard through.
    fn look(&mut self, files: Vec<(Source, String)>, hear: bool, studio: &Studio) {
        self.work = if hear { Work::Looking } else { Work::Recalling };
        self.message.clear();
        self.progress = (0.0, 0.05);
        self.cancel = Arc::default();
        let cancel = Arc::clone(&self.cancel);
        let dirs = studio.host.dirs.clone();
        let language = language(studio);
        let heard_by = hearing(
            &dirs,
            model(studio).as_deref().unwrap_or_default(),
            language.as_deref(),
        )
        .0;
        let epoch = crate::host::project_epoch();
        spawn_long_in_project(
            move || {
                let share = 1.0 / files.len() as f32;
                for (index, (source, path)) in files.into_iter().enumerate() {
                    let file = Path::new(&path);
                    let mut report = |part: f32| {
                        let done = share * (index as f32 + part);
                        tell(epoch, TranscriptMsg::Progress(done, (done + 0.02).min(1.0)));
                    };
                    let sound = if hear {
                        Sound::of(&dirs, file, source.1, &cancel, &mut report).map(Some)
                    } else {
                        Ok(Sound::known(&dirs, file, source.1))
                    };
                    let what = match sound {
                        Ok(Some(sound)) => {
                            let said =
                                Said::known(&dirs, file, source.1, &heard_by, language.as_deref());
                            Learnt::Known(known(sound, said, language.as_deref()))
                        }
                        Ok(None) => Learnt::Unheard,
                        Err(Halt::Cancelled) => return Err(Halt::Cancelled),
                        Err(Halt::Failed(error)) => {
                            log::warn!("transcript: a file's sound was not read: {error}");
                            Learnt::Failed
                        }
                    };
                    tell(
                        epoch,
                        TranscriptMsg::Found(Box::new(Found { source, path, what })),
                    );
                }
                Ok(())
            },
            |studio, _, _, result| {
                studio.handle(Msg::Transcript(TranscriptMsg::Ended(result)));
            },
        );
    }

    /// Listens for the words of every stretch on the timeline that was not
    /// listened to yet.
    fn listen(&mut self, studio: &Studio) {
        let Some(model_id) = model(studio) else {
            return;
        };
        if self.work != Work::Idle {
            return;
        }
        let jobs: Vec<Unheard> = files(studio.committed())
            .into_iter()
            .filter_map(|(source, windows)| {
                let known = self.facts.get(&source)?;
                let left = left(known, &windows);
                let path = self.paths.get(&source)?.clone();
                (left > 0.0).then(|| Unheard {
                    source,
                    path,
                    sound: Arc::clone(&known.sound),
                    windows,
                    left,
                })
            })
            .collect();
        let whole: f64 = jobs.iter().map(|job| job.left).sum();
        if whole <= 0.0 {
            return;
        }
        self.work = Work::Listening;
        self.message.clear();
        // Loading the model is the first of it, and says nothing.
        self.progress = (0.0, 0.1);
        self.cancel = Arc::default();
        let cancel = Arc::clone(&self.cancel);
        let dirs = studio.host.dirs.clone();
        let transcriber = Arc::clone(&studio.host.transcriber);
        let language = language(studio);
        let (heard_by, exact) = hearing(&dirs, &model_id, language.as_deref());
        let epoch = crate::host::project_epoch();
        log::info!("transcript: listening to {whole:.0} s of sound");
        spawn_long_in_project(
            move || {
                let mut before = 0.0;
                for job in jobs {
                    let Unheard {
                        source,
                        path,
                        sound,
                        windows,
                        left,
                    } = job;
                    let mut within = 0.0;
                    let mut listen = |from: f64, long: f64| {
                        let request = TranscribeRequest {
                            path: path.clone(),
                            audio_stream: source.1,
                            source_start: from,
                            window: long,
                            model_id: model_id.clone(),
                            language: (!concat_speech::transcribe::english_only(&model_id))
                                .then(|| language.clone())
                                .flatten(),
                            speech: Some(
                                sound
                                    .speech
                                    .iter()
                                    .map(|s| (s.0.max(from) - from, s.1.min(from + long) - from))
                                    .filter(|(start, end)| start < end)
                                    .collect(),
                            ),
                        };
                        let (low, share) = ((before + within) / whole, long / whole);
                        let report = move |stage: JobStage| {
                            if let JobStage::Working { done, next } = stage {
                                let at = |part: f32| {
                                    (low + share * f64::from(part)).clamp(0.0, 1.0) as f32
                                };
                                tell(epoch, TranscriptMsg::Progress(at(done), at(next)));
                            }
                        };
                        let heard = apart(&dirs, &request, report)
                            .unwrap_or_else(|| transcriber.transcribe(&dirs, &request, report));
                        within += long;
                        heard
                    };
                    let mut listener = Listener {
                        model: &heard_by,
                        language: language.as_deref(),
                        exact,
                        listen: &mut listen,
                    };
                    let said = Said::of(
                        &dirs,
                        Path::new(&path),
                        source.1,
                        &sound,
                        &windows,
                        &mut listener,
                        &cancel,
                    )?;
                    let known = known((*sound).clone(), Some(said), language.as_deref());
                    tell(
                        epoch,
                        TranscriptMsg::Found(Box::new(Found {
                            source,
                            path: path.clone(),
                            what: Learnt::Known(known),
                        })),
                    );
                    before += left;
                }
                Ok(())
            },
            |studio, _, _, result| {
                studio.handle(Msg::Transcript(TranscriptMsg::Ended(result)));
            },
        );
    }

    /// Lays the text out from what is known, and works out what each
    /// button would cut.
    fn lay(&mut self, studio: &Studio) {
        let doc = studio.committed();
        let Some(sequence) = doc_view::showing(doc) else {
            return;
        };
        if self.of.replace(sequence) != Some(sequence) {
            self.turned += 1;
        }
        self.lines = transcript::lines(doc, sequence, &self.facts);
        let pauses = transcript::pauses(doc, sequence, &self.facts, &self.settings);
        let rows = laid(&self.lines, &pauses.spans);
        for (count, kind) in self.counts.iter_mut().zip(KINDS) {
            *count = transcript::fillers(&self.lines, &[kind]).len();
        }
        let wanted: Vec<Kind> = KINDS
            .iter()
            .zip(self.kinds)
            .filter_map(|(kind, on)| on.then_some(*kind))
            .collect();
        let gone = transcript::fillers(&self.lines, &wanted);
        self.fillers = Some(transcript::strike(doc, &self.facts, &gone));
        self.pauses = Some(pauses);
        let lengths = LENGTHS[self.short_length];
        // One that is short already is not offered as a short of itself.
        self.shorts = if doc_view::secs(doc_view::duration(doc)) <= lengths.most {
            Vec::new()
        } else {
            let language = language(studio);
            moments::find(doc, &self.lines, &self.facts, lengths, language.as_deref())
        };
        self.shorts.truncate(OFFERED);
        if rows != self.rows {
            self.rows = rows;
            self.laid += 1;
            // The places moved under the selection.
            self.selected = None;
            self.finds = found(&self.rows, &self.query);
            self.find = self.find.min(self.finds.len().saturating_sub(1));
        }
    }

    /// Makes a cut, and says how much shorter it left the video. Whether
    /// there was anything to cut.
    fn make(&mut self, plan: Option<Plan>, studio: &mut Studio) -> bool {
        let saved = plan.as_ref().map_or(0.0, |plan| seconds(plan.saved()));
        let Some(command) = plan.and_then(Plan::command) else {
            studio.notify(&t("transcript.nothingToCut"), true);
            return false;
        };
        if let Command::CutOut { spans, .. } = &command {
            log::info!(
                "transcript: {} stretches cut, {saved:.2} s in all",
                spans.len()
            );
        }
        self.selected = None;
        let _told = crate::studio::Asked::told();
        studio.apply(command);
        // The pieces left are the whole video: selected, the next Delete
        // would take all of it.
        studio.selection.clear();
        studio.notify(&tf("transcript.shorter", &[&format!("{saved:.1}")]), false);
        self.follow(studio);
        true
    }

    /// What taking the selection out cuts: its words with the quiet
    /// around them, and the pauses selected with them.
    fn strike(&self, doc: &Model) -> Plan {
        let mut words = Vec::new();
        let mut quiet = Vec::new();
        for piece in self.selection() {
            match piece {
                Piece::Said(word) => words.push(word.spot),
                Piece::Pause(span) => quiet.push(*span),
            }
        }
        let mut plan = transcript::strike(doc, &self.facts, &words);
        if !quiet.is_empty()
            && let Some(sequence) = doc_view::showing(doc)
        {
            let touched = |id: &ItemId| {
                doc.items.get(*id).is_some_and(|item| {
                    let end = item.start + item.len;
                    quiet
                        .iter()
                        .any(|(from, to)| *from < end && *to > item.start)
                })
            };
            plan.clips.extend(
                transcript::clips(doc, sequence)
                    .into_iter()
                    .map(|(id, _)| id)
                    .filter(touched),
            );
            plan.clips.sort();
            plan.clips.dedup();
            plan.spans.extend(quiet);
            plan.spans.sort();
            let mut joined: Vec<(Tick, Tick)> = Vec::new();
            for (from, to) in plan.spans.drain(..) {
                match joined.last_mut() {
                    Some(last) if from <= last.1 => last.1 = last.1.max(to),
                    _ => joined.push((from, to)),
                }
            }
            plan.spans = joined;
        }
        plan
    }

    /// What is selected, in order.
    fn selection(&self) -> impl Iterator<Item = &Piece> {
        let (from, to) = self.selected_range().unwrap_or(((1, 0), (0, 0)));
        self.rows
            .iter()
            .enumerate()
            .flat_map(|(line, row)| {
                row.pieces
                    .iter()
                    .enumerate()
                    .map(move |(word, piece)| ((line, word), piece))
            })
            .filter(move |(place, _)| (from..=to).contains(place))
            .map(|(_, piece)| piece)
    }

    /// The selection's first piece and its last.
    pub fn selected_range(&self) -> Option<(Place, Place)> {
        self.selected.map(|(a, b)| (a.min(b), a.max(b)))
    }

    fn piece(&self, (line, word): Place) -> Option<&Piece> {
        self.rows.get(line)?.pieces.get(word)
    }

    /// Selects the find it is on, and takes the playhead there.
    fn go_to_find(&mut self, studio: &mut Studio) {
        self.selected = self.finds.get(self.find).copied();
        if let Some(piece) = self.selected.and_then(|(from, _)| self.piece(from)) {
            studio.seek(doc_view::secs(piece.from()) as f32);
        }
    }

    /// Where the words looked for are: the one it is on, from one, of how
    /// many. None when nothing is looked for.
    pub fn find_of(&self) -> Option<(usize, usize)> {
        (!plain(&self.query).is_empty()).then(|| {
            let count = self.finds.len();
            ((self.find + 1).min(count), count)
        })
    }

    /// The word being said at `playhead`.
    pub fn playing(&self, playhead: f32) -> Option<Place> {
        if !self.shown {
            return None;
        }
        let at = doc_view::tick(f64::from(playhead));
        let line = self
            .rows
            .partition_point(|row| row.at <= at)
            .checked_sub(1)?;
        let pieces = &self.rows[line].pieces;
        let word = pieces
            .partition_point(|piece| piece.from() <= at)
            .checked_sub(1)?;
        let linger = TickDur::from_millis(400)?;
        (at < pieces[word].to() + linger).then_some((line, word))
    }

    /// The shortest pause taken out, in seconds.
    pub fn shortest(&self) -> f64 {
        self.settings.shortest
    }

    /// How many pauses there are, and the seconds they take.
    pub fn pauses(&self) -> (usize, f64) {
        told(self.pauses.as_ref())
    }

    /// How many stretches the fillers ticked are, and their seconds.
    pub fn fillers(&self) -> (usize, f64) {
        told(self.fillers.as_ref())
    }

    /// How far the looking for people in the shorts asked for is, while it
    /// runs.
    pub fn framing(&self) -> Option<f32> {
        self.asked.as_ref().map(|asked| asked.progress)
    }

    /// What the page offers now.
    pub fn stage(&self, studio: &Studio) -> Stage {
        let files = files(studio.committed());
        if files.is_empty() {
            return Stage::Silent;
        }
        match self.work {
            Work::Looking => return Stage::Looking,
            Work::Listening => return Stage::Listening,
            Work::Idle | Work::Recalling => {}
        }
        let everything = files.iter().all(|(source, windows)| {
            self.failed.contains(source)
                || self
                    .facts
                    .get(source)
                    .is_some_and(|known| left(known, windows) <= 0.0)
        });
        if everything {
            Stage::Heard
        } else if fetched(studio).is_some() {
            Stage::Fetching
        } else if model(studio).is_none() {
            Stage::NoModel
        } else {
            Stage::Ready
        }
    }
}

/// A plan as the page tells it.
fn told(plan: Option<&Plan>) -> (usize, f64) {
    plan.map_or((0, 0.0), |plan| (plan.spans.len(), seconds(plan.saved())))
}

/// The document with `commands` made on it, and the timelines they made: a
/// look ahead, with the names the edit itself will give them.
fn shorts_of(
    document: &Document<Model>,
    commands: &[Command],
) -> Option<(Document<Model>, Vec<SequenceId>)> {
    let before = document.tables().view.tabs.len();
    let commands = commands.to_vec();
    let (after, _) = made(document, &Command::Batch { commands })
        .inspect_err(|error| log::warn!("transcript: no shorts can be made: {error:?}"))
        .ok()?;
    let shorts = after.tables().view.tabs.get(before..)?.to_vec();
    Some((after, shorts))
}

/// The stretch of a file a clip shows, as [`Pictured`] names it.
fn seen(clip: &reframe::Overflow) -> Seen {
    let ms = |at: f64| (at * 1000.0).round() as i64;
    (clip.path.clone(), ms(clip.window.0), ms(clip.window.1))
}

/// Looks for the people in each stretch. A file that cannot be looked at
/// is left out: its clips stay framed from the middle.
fn pictured(
    dirs: &concat_host::dirs::AppDirs,
    wanted: BTreeSet<Seen>,
    cancel: &AtomicBool,
    epoch: u64,
) -> Result<Pictured, Halt> {
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get());
    let whole: i64 = wanted.iter().map(|(_, from, to)| to - from).sum();
    let mut before = 0;
    let mut found = Pictured::new();
    for stretch in wanted {
        let (path, from, to) = &stretch;
        let long = to - from;
        let mut told = 0.0;
        let mut progress = |done: f32| {
            let share = (before as f32 + done * long as f32) / whole.max(1) as f32;
            if share - told >= 0.01 {
                told = share;
                tell(epoch, TranscriptMsg::Framing(share));
            }
        };
        let window = (*from as f64 / 1000.0, *to as f64 / 1000.0);
        match People::within(
            dirs,
            Path::new(path),
            window,
            threads,
            cancel,
            &mut progress,
        ) {
            Ok(seen) => {
                found.insert(stretch.clone(), seen);
            }
            Err(Halt::Cancelled) => return Err(Halt::Cancelled),
            Err(Halt::Failed(error)) => {
                log::warn!("transcript: nobody was looked for in a file: {error}");
            }
        }
        before += long;
    }
    Ok(found)
}

/// Hands a worker's message to the page, while its project is open.
fn tell(epoch: u64, msg: TranscriptMsg) {
    on_ui_in_project(epoch, move |studio, _, _| {
        studio.handle(Msg::Transcript(msg));
    });
}

/// Hears in a process of its own where the machine can start one, as the
/// captions do: a recogniser failing there never takes the editor along.
fn apart(
    dirs: &concat_host::dirs::AppDirs,
    request: &TranscribeRequest,
    report: impl FnMut(JobStage),
) -> Option<Result<Vec<concat_speech::transcribe::Segment>, Halt>> {
    if std::env::var_os("CONCAT_TRANSCRIBE_IN_PROCESS").is_some() {
        return None;
    }
    let program = std::env::current_exe().ok()?;
    concat_speech::apart::transcribe(&program, dirs, request, report)
}

/// Everything known of a file, from its sound and its words.
fn known(sound: Sound, said: Option<Said>, language: Option<&str>) -> Known {
    let fillers = said
        .as_ref()
        .map(|said| fillers::find(said, &sound, language))
        .unwrap_or_default();
    Known {
        sound: Arc::new(sound),
        said: said.map(Arc::new),
        fillers: fillers.into(),
    }
}

/// The files heard on the timeline, each with the stretches of it that
/// are.
fn files(doc: &Model) -> BTreeMap<Source, Vec<(f64, f64)>> {
    let mut out: BTreeMap<Source, Vec<(f64, f64)>> = BTreeMap::new();
    let Some(sequence) = doc_view::showing(doc) else {
        return out;
    };
    for (clip, source) in transcript::clips(doc, sequence) {
        if let Some(window) = doc.items.get(clip).and_then(|item| window(item)) {
            out.entry(source).or_default().push(window);
        }
    }
    out
}

/// The seconds of `windows` nobody listened to yet.
fn left(known: &Known, windows: &[(f64, f64)]) -> f64 {
    match &known.said {
        Some(said) => said.left(windows, &known.sound),
        None => Said::default().left(windows, &known.sound),
    }
}

/// The transcriber chosen, as the Captions page chooses it.
fn model(studio: &Studio) -> Option<String> {
    let installed = installed(&studio.settings.transcribers);
    installed
        .iter()
        .find(|model| model.active)
        .or_else(|| installed.first())
        .map(|model| model.id.clone())
}

/// The language the person said is spoken; `None` to tell by ear.
fn language(studio: &Studio) -> Option<String> {
    studio
        .prefs
        .caption_language
        .clone()
        .filter(|code| !code.is_empty())
}

/// What to fetch for somebody with nothing installed: what times words
/// best in their language.
pub fn best_model(studio: &Studio) -> &'static str {
    let covered = language(studio).is_none_or(|code| concat_speech::parakeet::covers(&code));
    if covered {
        concat_speech::parakeet::ID
    } else {
        "small"
    }
}

/// How much of a model being fetched is here, 0 to 1.
pub fn fetched(studio: &Studio) -> Option<f32> {
    studio
        .settings
        .transcribers
        .iter()
        .find_map(|model| Some(model.fetched? / model.megabytes.max(1.0)))
        .map(|part| part.clamp(0.0, 1.0))
}

/// The lines with the pauses between their words.
fn laid(lines: &[Line], pauses: &[(Tick, Tick)]) -> Vec<Row> {
    let mut rows: Vec<Row> = lines
        .iter()
        .map(|line| Row {
            at: line.start(),
            pieces: line.words.iter().cloned().map(Piece::Said).collect(),
        })
        .collect();
    for pause in pauses {
        // After what was said last before it; one before anything is said
        // begins the first line.
        let line = rows
            .partition_point(|row| row.at <= pause.0)
            .saturating_sub(1);
        if let Some(row) = rows.get_mut(line) {
            let at = row.pieces.partition_point(|piece| piece.from() <= pause.0);
            row.pieces.insert(at, Piece::Pause(*pause));
            row.at = row.at.min(pause.0);
        }
    }
    rows
}

/// The letters and digits of a text, small: what a search goes by.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Where `query` is said: its words one after another, the last of them as
/// far as it is typed.
fn found(rows: &[Row], query: &str) -> Vec<(Place, Place)> {
    let wanted: Vec<String> = query
        .split_whitespace()
        .map(plain)
        .filter(|word| !word.is_empty())
        .collect();
    let Some((last, first)) = wanted.split_last() else {
        return Vec::new();
    };
    let said: Vec<(Place, String)> = rows
        .iter()
        .enumerate()
        .flat_map(|(line, row)| {
            row.pieces
                .iter()
                .enumerate()
                .filter_map(move |(word, piece)| match piece {
                    Piece::Said(said) if !said.text.is_empty() => {
                        Some(((line, word), plain(&said.text)))
                    }
                    _ => None,
                })
        })
        .collect();
    said.windows(wanted.len())
        .filter(|run| {
            run.iter().zip(first).all(|((_, word), want)| word == want)
                && run.last().is_some_and(|(_, word)| word.starts_with(last))
        })
        .filter_map(|run| Some((run.first()?.0, run.last()?.0)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use concat_doc::TypedId;
    use concat_footage::transcript::{Spot, What};

    fn word(index: usize, from: f64, text: &str) -> Placed {
        let at = |s: f64| Tick::from_display_seconds(s).unwrap();
        Placed {
            spot: Spot {
                clip: ItemId::from_raw(concat_doc::RawId::from_bits(1).unwrap()),
                what: What::Word(index),
            },
            text: text.into(),
            from: at(from),
            to: at(from + 0.4),
            filler: None,
        }
    }

    fn rows() -> Vec<Row> {
        let lines = [
            Line {
                words: vec![word(0, 1.0, "So,"), word(1, 1.5, "we")],
            },
            Line {
                words: vec![
                    word(2, 5.0, "We"),
                    word(3, 5.5, "can't"),
                    word(4, 6.0, "go."),
                ],
            },
        ];
        let at = |s: f64| Tick::from_display_seconds(s).unwrap();
        laid(&lines, &[(at(0.0), at(0.9)), (at(2.0), at(4.9))])
    }

    #[test]
    fn pauses_stand_where_they_are_heard() {
        let rows = rows();
        assert_eq!(rows.len(), 2);
        assert!(matches!(rows[0].pieces[0], Piece::Pause(_)));
        assert!(matches!(rows[0].pieces[3], Piece::Pause(_)));
        assert_eq!(rows[0].at, Tick::ZERO, "the line begins with its pause");
        assert_eq!(rows[1].pieces.len(), 3);
    }

    #[test]
    fn words_are_found_across_lines_as_they_are_typed() {
        let rows = rows();
        assert_eq!(found(&rows, ""), []);
        assert_eq!(found(&rows, "we"), [((0, 2), (0, 2)), ((1, 0), (1, 0))]);
        assert_eq!(found(&rows, "WE ca"), [((1, 0), (1, 1))]);
        assert_eq!(found(&rows, "we we cant g"), [((0, 2), (1, 2))]);
        assert_eq!(found(&rows, "gone"), []);
    }

    #[test]
    fn the_word_under_the_playhead_is_the_one_playing() {
        let pane = TranscriptPane {
            shown: true,
            rows: rows(),
            ..TranscriptPane::default()
        };
        assert_eq!(pane.playing(1.2), Some((0, 1)));
        assert_eq!(pane.playing(3.0), Some((0, 3)), "the pause");
        assert_eq!(pane.playing(5.6), Some((1, 1)));
        assert_eq!(pane.playing(9.0), None);
    }
}
