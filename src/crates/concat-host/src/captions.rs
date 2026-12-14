// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What was said in a clip, as captions: the one way words heard become
//! captions, for every caller - the desktop's Captions sheet, the phone app
//! and an agent through the API - so captions look and time the same
//! whoever asked for them.
//!
//! Captions go on a caption lane, laid by one `PlaceCaptions`: one edit
//! however many there are, and one look the lane keeps, so restyling them
//! all is one `SetCaptionLook` rather than an edit to every caption.

use concat_doc::commands::{Command, Cue};
use concat_doc::model::{
    CaptionLook, Content, ItemId, LaneId, Model, SequenceId, TimedWord, Title, realign_words,
    word_spans,
};
use concat_doc::{Tick, TickLen};

/// Where a caption sits, by the sheet's row: a frame-height fraction from
/// the centre, positive down. Bottom, centre, top.
pub const CAPTION_OFFSETS: [f64; 3] = [0.35, 0.0, -0.35];

/// A caption's cap height by the sheet's row, as a fraction of the frame:
/// small, medium, large.
pub const CAPTION_SIZES: [f64; 3] = [0.04, 0.05, 0.065];

/// The shortest a caption stays up, in seconds: a word on its own is not a
/// flicker.
const SHORTEST: f64 = 0.2;

/// How heard words are laid into captions: a screen - one caption - is up
/// to `lines` lines, each of up to `chars_per_line` characters and
/// `words_per_line` words, up for `max_seconds` at the most. A word too
/// long for a line has a line to itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// Characters a line holds, about.
    pub chars_per_line: u32,
    /// Lines a screen holds.
    pub lines: u32,
    /// Words a line holds, or as many as fit.
    pub words_per_line: Option<u32>,
    /// Seconds a screen stays up at the most, from its first word's start
    /// to its last's end.
    pub max_seconds: f64,
}

impl Layout {
    /// One short line of a few words, read at a glance over the middle of
    /// a phone's screen.
    pub const SHORT: Layout = Layout {
        chars_per_line: 32,
        lines: 1,
        words_per_line: None,
        max_seconds: 3.0,
    };
    /// Two lines of about 42 characters each: what broadcast guidelines
    /// set for a line read at speaking pace.
    pub const TWO_LINES: Layout = Layout {
        chars_per_line: 42,
        lines: 2,
        words_per_line: None,
        max_seconds: 7.0,
    };
    /// A word at a time.
    pub const ONE_WORD: Layout = Layout {
        chars_per_line: 32,
        lines: 1,
        words_per_line: Some(1),
        max_seconds: 3.0,
    };

    /// This layout with what `with` sets in place of its own: characters
    /// a line, lines a screen and words a line, each kept within reason.
    pub fn with(self, with: LayoutChange) -> Layout {
        Layout {
            chars_per_line: with
                .chars_per_line
                .unwrap_or(self.chars_per_line)
                .clamp(1, 200),
            lines: with.lines.unwrap_or(self.lines).clamp(1, 6),
            words_per_line: match with.words_per_line {
                Some(0) => None,
                Some(words) => Some(words.min(50)),
                None => self.words_per_line,
            },
            max_seconds: self.max_seconds,
        }
    }
}

impl Default for Layout {
    fn default() -> Self {
        Layout::SHORT
    }
}

/// Some of a [`Layout`] asked for over a style's own; each field left
/// `None` is the style's. Words a line at zero is as many as fit.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct LayoutChange {
    /// Characters a line.
    pub chars_per_line: Option<u32>,
    /// Lines a screen.
    pub lines: Option<u32>,
    /// Words a line.
    pub words_per_line: Option<u32>,
}

impl LayoutChange {
    /// All of `layout` but its seconds as a change, so a picked layout
    /// lands the same over any style.
    pub fn of(layout: Layout) -> LayoutChange {
        LayoutChange {
            chars_per_line: Some(layout.chars_per_line),
            lines: Some(layout.lines),
            words_per_line: Some(layout.words_per_line.unwrap_or(0)),
        }
    }
}

/// One stretch of speech: when it starts and ends in the clip's own
/// source, in seconds, and its words.
#[derive(Clone, Debug, PartialEq)]
pub struct Heard {
    /// Seconds into the clip's sound.
    pub start: f64,
    /// Seconds into the clip's sound.
    pub end: f64,
    /// What was said.
    pub text: String,
    /// Its words each timed, where the recogniser timed them; empty where
    /// it did not.
    pub words: Vec<HeardWord>,
}

/// One word heard, timed in the clip's own source.
#[derive(Clone, Debug, PartialEq)]
pub struct HeardWord {
    /// Seconds into the clip's sound.
    pub start: f64,
    /// Seconds into the clip's sound.
    pub end: f64,
    /// The word, with the punctuation that follows it.
    pub text: String,
    /// A word that matters more than the rest, drawn in its caption's
    /// keyword look.
    pub keyword: bool,
}

/// The cues for what was heard in a clip that starts at `clip_start` on
/// the timeline and plays at `speed`: one a stretch, where it was said and
/// never shorter than a word can be read, each word timed from the cue's
/// start at the clip's speed. Stretches with no words are left out. A
/// stretch whose text was corrected keeps the times of the words still
/// in it. Each cue is heard in `clip`, when it is named, so it stays with
/// the clip as the clip is edited.
pub fn heard_cues(heard: &[Heard], clip: Option<ItemId>, clip_start: f64, speed: f64) -> Vec<Cue> {
    let speed = if speed > 0.0 { speed } else { 1.0 };
    heard
        .iter()
        .filter(|stretch| !stretch.text.trim().is_empty())
        .filter_map(|stretch| {
            let start = Tick::from_display_seconds((clip_start + stretch.start / speed).max(0.0))?;
            let seconds = ((stretch.end - stretch.start) / speed).max(SHORTEST);
            let len = TickLen::try_from(Tick::from_display_seconds(seconds)?.get()).ok()?;
            let text = stretch.text.trim();
            Some(Cue {
                start,
                len,
                words: text.to_owned(),
                times: timed(stretch, text, speed),
                heard: clip,
            })
        })
        .collect()
}

/// A stretch's words timed from its start on the timeline at `speed`,
/// over the characters of `text`: the words as heard, laid end to end
/// with a space between, moved onto `text` where it was corrected.
fn timed(stretch: &Heard, text: &str, speed: f64) -> Vec<TimedWord> {
    // A Mandarin aligner may emit a token per character. If its original
    // tokens already spell this cue exactly, preserve their spacing.
    let compact = stretch
        .words
        .iter()
        .map(|w| w.text.trim())
        .collect::<String>()
        == text;
    let mut joined = String::new();
    let mut words = Vec::with_capacity(stretch.words.len());
    let mut count = 0u32;
    for word in &stretch.words {
        let said = word.text.trim();
        if said.is_empty() || !word.start.is_finite() || !word.end.is_finite() {
            continue;
        }
        if !compact && !joined.is_empty() {
            joined.push(' ');
            count += 1;
        }
        let from = count;
        joined.push_str(said);
        count += said.chars().count() as u32;
        let start = ((word.start - stretch.start) / speed).max(0.0);
        words.push(TimedWord {
            start,
            end: ((word.end - stretch.start) / speed).max(start),
            from,
            to: count,
            keyword: word.keyword,
        });
    }
    realign_words(&joined, &words, text)
}

/// A caption lane's look: the kept look where there is one (family,
/// weight, colours, stroke, shadow, background) at the sheet's size and
/// place, the bundled face otherwise. `look` is (offset from the middle,
/// size).
pub fn caption_look(look: (f64, f64), base: Option<&Title>) -> CaptionLook {
    let (offset_y, font_size) = look;
    let title = match base {
        Some(base) => Title {
            content: String::new(),
            font_size,
            max_width: 0.0,
            max_height: 0.0,
            // Runs are some words' looks, and these are other words.
            runs: Vec::new(),
            words: Vec::new(),
            ..base.clone()
        },
        None => Title {
            content: String::new(),
            font_family: "Hanken Grotesk".to_owned(),
            font_size,
            font_weight: 600.0,
            ..Title::default()
        },
    };
    CaptionLook { title, offset_y }
}

/// `cues` laid on a new caption lane in `look` over `base`, as one edit.
/// None when no cue has words.
pub fn place_captions(cues: Vec<Cue>, look: (f64, f64), base: Option<&Title>) -> Option<Command> {
    let cues: Vec<Cue> = cues
        .into_iter()
        .filter(|cue| !cue.words.trim().is_empty())
        .collect();
    (!cues.is_empty()).then(|| Command::PlaceCaptions {
        lane: None,
        look: caption_look(look, base),
        cues,
    })
}

/// One caption as a caption list shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptionRow {
    /// The caption.
    pub id: ItemId,
    /// Its caption lane.
    pub lane: LaneId,
    /// Where it starts on the timeline, in seconds.
    pub start: f64,
    /// Where it ends, in seconds.
    pub end: f64,
    /// What it says.
    pub text: String,
    /// Its words, as whitespace parts them, in order.
    pub words: Vec<CaptionWord>,
    /// The clip it was heard in, which it stays with; none for one placed
    /// by hand, from a script or from a file.
    pub heard_in: Option<ItemId>,
}

/// One word of a caption.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptionWord {
    /// The word.
    pub text: String,
    /// Where on the timeline it starts being said, in seconds, where that
    /// is known.
    pub start: Option<f64>,
    /// Where it has been said.
    pub end: Option<f64>,
    /// Drawn in its caption's keyword look.
    pub keyword: bool,
}

/// Every caption on the caption lanes of a sequence, or of one of them,
/// in time order, lower lane first at one time.
pub fn caption_rows(model: &Model, sequence: SequenceId, lane: Option<LaneId>) -> Vec<CaptionRow> {
    let lanes: Vec<LaneId> = model
        .lanes
        .index()
        .of(sequence)
        .map(|(id, _)| id)
        .filter(|id| lane.is_none_or(|only| only == *id))
        .filter(|id| model.lanes.get(*id).is_some_and(|l| l.captions.is_some()))
        .collect();
    let mut rows = Vec::new();
    for (order, lane) in lanes.iter().enumerate() {
        for (id, _, _) in model.items.index().on_lane(*lane) {
            let Some(item) = model.items.get(id) else {
                continue;
            };
            let Content::Title(title) = &item.content else {
                continue;
            };
            let zero = (item.start.get() - item.offset.get()) as f64 / TICKS as f64;
            let words = word_spans(&title.content)
                .into_iter()
                .map(|(text, from, _)| {
                    let timed = title.words.iter().find(|w| w.from == from);
                    CaptionWord {
                        text,
                        start: timed.map(|w| zero + w.start),
                        end: timed.map(|w| zero + w.end),
                        keyword: timed.is_some_and(|w| w.keyword),
                    }
                })
                .collect();
            let end = item.end().unwrap_or(item.start);
            rows.push((
                order,
                CaptionRow {
                    id,
                    lane: *lane,
                    start: item.start.display_seconds(),
                    end: end.display_seconds(),
                    text: title.content.clone(),
                    words,
                    heard_in: item.heard.map(|heard| heard.clip),
                },
            ));
        }
    }
    rows.sort_by(|(a, x), (b, y)| x.start.total_cmp(&y.start).then(a.cmp(b)));
    rows.into_iter().map(|(_, row)| row).collect()
}

/// Ticks in a second.
const TICKS: i64 = concat_doc::TICKS_PER_SECOND;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_doc::Doc;
    use concat_doc::model::{Color, Content, LaneId};

    fn heard(start: f64, end: f64, text: &str) -> Heard {
        Heard {
            start,
            end,
            text: text.to_owned(),
            words: Vec::new(),
        }
    }

    fn secs(len: TickLen) -> f64 {
        concat_doc::TickDur::from(len).display_seconds()
    }

    #[test]
    fn a_stretch_lands_where_it_was_said_at_the_clips_speed() {
        let cues = heard_cues(
            &[heard(2.0, 4.0, " hello "), heard(5.0, 5.05, "hi")],
            None,
            10.0,
            2.0,
        );
        assert_eq!(cues[0].start.display_seconds(), 11.0);
        assert_eq!(secs(cues[0].len), 1.0);
        assert_eq!(cues[0].words, "hello");
        assert_eq!(cues[1].start.display_seconds(), 12.5);
        assert_eq!(secs(cues[1].len), SHORTEST, "long enough to read");
    }

    /// Words land timed from their caption's start at the clip's speed,
    /// and a corrected word loses its times while the rest keep theirs.
    #[test]
    fn words_are_timed_from_their_caption_at_the_clips_speed() {
        let word = |start: f64, end: f64, text: &str| HeardWord {
            start,
            end,
            text: text.to_owned(),
            keyword: false,
        };
        let stretch = Heard {
            words: vec![
                word(2.0, 2.5, "we"),
                word(3.0, 3.5, "went"),
                word(4.0, 5.0, "home."),
            ],
            ..heard(2.0, 5.0, "we went home.")
        };
        let cues = heard_cues(std::slice::from_ref(&stretch), None, 10.0, 2.0);
        let times: Vec<(f64, f64, u32, u32)> = cues[0]
            .times
            .iter()
            .map(|w| (w.start, w.end, w.from, w.to))
            .collect();
        assert_eq!(
            times,
            [(0.0, 0.25, 0, 2), (0.5, 0.75, 3, 7), (1.0, 1.5, 8, 13)]
        );
        let corrected = Heard {
            text: "we walked home.".to_owned(),
            ..stretch
        };
        let cues = heard_cues(&[corrected], None, 10.0, 2.0);
        let kept: Vec<(u32, u32)> = cues[0].times.iter().map(|w| (w.from, w.to)).collect();
        assert_eq!(kept, [(0, 2), (10, 15)]);
    }

    #[test]
    fn a_stretch_with_no_words_is_left_out() {
        assert!(heard_cues(&[heard(0.0, 1.0, "   ")], None, 0.0, 1.0).is_empty());
        assert!(place_captions(Vec::new(), (0.0, 0.05), None).is_none());
    }

    /// Placed captions are one edit on one caption lane, the empty lane on
    /// top and no new one beside it, each a title
    /// in the lane's look with its own words; one change to the look
    /// restyles them all and keeps their words.
    #[test]
    fn captions_are_one_lane_one_edit_and_one_look() {
        let mut doc = Doc::new();
        let lanes = doc.model().lanes.len();
        let cues = heard_cues(
            &[
                heard(0.0, 1.5, "one"),
                heard(1.0, 3.0, "two"),
                heard(4.0, 5.0, "three"),
            ],
            None,
            0.0,
            1.0,
        );
        let command = place_captions(cues, (CAPTION_OFFSETS[0], CAPTION_SIZES[1]), None)
            .expect("words to place");
        let lane: LaneId = doc
            .apply(command)
            .created
            .expect("the lane")
            .typed()
            .expect("a lane");
        assert_eq!(
            doc.model().lanes.len(),
            lanes,
            "the empty top lane, no new one"
        );
        let on = |doc: &Doc| -> Vec<(String, Color, f64)> {
            doc.model()
                .items
                .index()
                .on_lane(lane)
                .filter_map(|(id, _, _)| doc.model().items.get(id).cloned())
                .map(|item| match &item.content {
                    Content::Title(title) => (
                        title.content.clone(),
                        title.color,
                        item.picture.offset_y.value,
                    ),
                    _ => panic!("a title"),
                })
                .collect()
        };
        let captions = on(&doc);
        assert_eq!(captions.len(), 3);
        assert!(captions.iter().all(|c| c.2 == CAPTION_OFFSETS[0]));
        let mut look = doc
            .model()
            .lanes
            .get(lane)
            .and_then(|lane| lane.captions.clone())
            .expect("a caption lane");
        let gold = Color::rgb(0xff, 0xd6, 0x0a);
        look.title.color = gold;
        look.offset_y = -0.3;
        doc.apply(Command::SetCaptionLook {
            lane,
            look: Some(look),
        });
        assert_eq!(
            on(&doc),
            vec![
                ("one".to_owned(), gold, -0.3),
                ("two".to_owned(), gold, -0.3),
                ("three".to_owned(), gold, -0.3),
            ]
        );
    }
}
