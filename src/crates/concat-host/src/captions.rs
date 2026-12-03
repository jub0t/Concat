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
use concat_doc::model::{CaptionLook, Color, TimedWord, Title, WordHighlight, realign_words};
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
}

/// The cues for what was heard in a clip that starts at `clip_start` on
/// the timeline and plays at `speed`: one a stretch, where it was said and
/// never shorter than a word can be read, each word timed from the cue's
/// start at the clip's speed. Stretches with no words are left out. A
/// stretch whose text was corrected keeps the times of the words still
/// in it.
pub fn heard_cues(heard: &[Heard], clip_start: f64, speed: f64) -> Vec<Cue> {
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
            })
        })
        .collect()
}

/// A stretch's words timed from its start on the timeline at `speed`,
/// over the characters of `text`: the words as heard, laid end to end
/// with a space between, moved onto `text` where it was corrected.
fn timed(stretch: &Heard, text: &str, speed: f64) -> Vec<TimedWord> {
    let mut joined = String::new();
    let mut words = Vec::with_capacity(stretch.words.len());
    let mut count = 0u32;
    for word in &stretch.words {
        let said = word.text.trim();
        if said.is_empty() || !word.start.is_finite() || !word.end.is_finite() {
            continue;
        }
        if !joined.is_empty() {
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
        });
    }
    realign_words(&joined, &words, text)
}

/// One of the built-in caption styles: everything a caption lane's look
/// is but where it sits and its size, which are the sheet's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptionStyle {
    /// What it is asked for by, in the API and in preferences.
    pub id: &'static str,
    /// The key its name is translated under.
    pub name: &'static str,
    /// The family.
    pub font_family: &'static str,
    /// The weight, 100 to 900.
    pub font_weight: f64,
    /// Its size as a multiple of the size the sheet picks.
    pub size: f64,
    /// The words' fill, `[r, g, b, a]`.
    pub color: [u8; 4],
    /// The outline's colour and thickness, a share of the frame's height;
    /// none for none.
    pub outline: Option<([u8; 4], f64)>,
    /// A drop shadow.
    pub shadow: bool,
    /// A plate behind the whole caption, or none.
    pub plate: Option<[u8; 4]>,
    /// The spoken word's fill, or the caption's.
    pub spoken_color: Option<[u8; 4]>,
    /// A rounded box behind the spoken word, or none.
    pub spoken_plate: Option<[u8; 4]>,
    /// The spoken word's size as a multiple of the caption's, or its own.
    pub spoken_scale: Option<f64>,
}

const WHITE: [u8; 4] = [0xff, 0xff, 0xff, 0xff];
const INK: [u8; 4] = [0x00, 0x00, 0x00, 0xff];
const YELLOW: [u8; 4] = [0xff, 0xd6, 0x0a, 0xff];

/// The built-in caption styles, first the plain one: the one list the
/// window, the phone and the API all offer.
pub const STYLES: &[CaptionStyle] = &[
    CaptionStyle {
        id: "classic",
        name: "captionStyle.classic",
        font_family: "Hanken Grotesk",
        font_weight: 700.0,
        size: 1.0,
        color: WHITE,
        outline: Some((INK, 0.005)),
        shadow: true,
        plate: None,
        spoken_color: None,
        spoken_plate: None,
        spoken_scale: None,
    },
    CaptionStyle {
        id: "highlight",
        name: "captionStyle.highlight",
        font_family: "Hanken Grotesk",
        font_weight: 800.0,
        size: 1.0,
        color: WHITE,
        outline: Some((INK, 0.005)),
        shadow: true,
        plate: None,
        spoken_color: Some(YELLOW),
        spoken_plate: None,
        spoken_scale: None,
    },
    CaptionStyle {
        id: "box",
        name: "captionStyle.box",
        font_family: "Hanken Grotesk",
        font_weight: 800.0,
        size: 1.0,
        color: WHITE,
        outline: Some((INK, 0.003)),
        shadow: false,
        plate: None,
        spoken_color: None,
        spoken_plate: Some([0x8b, 0x5c, 0xf6, 0xff]),
        spoken_scale: None,
    },
    CaptionStyle {
        id: "pop",
        name: "captionStyle.pop",
        font_family: "Hanken Grotesk",
        font_weight: 900.0,
        size: 1.0,
        color: WHITE,
        outline: Some((INK, 0.006)),
        shadow: true,
        plate: None,
        spoken_color: Some([0x36, 0xe2, 0x6b, 0xff]),
        spoken_plate: None,
        spoken_scale: Some(1.15),
    },
    CaptionStyle {
        id: "subtle",
        name: "captionStyle.subtle",
        font_family: "Hanken Grotesk",
        font_weight: 500.0,
        size: 0.85,
        color: WHITE,
        outline: None,
        shadow: false,
        plate: Some([0x00, 0x00, 0x00, 0x99]),
        spoken_color: None,
        spoken_plate: None,
        spoken_scale: None,
    },
    CaptionStyle {
        id: "karaoke",
        name: "captionStyle.karaoke",
        font_family: "Hanken Grotesk",
        font_weight: 800.0,
        size: 1.0,
        color: [0x9a, 0x9a, 0x9a, 0xff],
        outline: Some((INK, 0.004)),
        shadow: true,
        plate: None,
        spoken_color: Some(WHITE),
        spoken_plate: None,
        spoken_scale: None,
    },
];

/// The built-in style `id` names, if one does.
pub fn caption_style(id: &str) -> Option<&'static CaptionStyle> {
    STYLES.iter().find(|style| style.id == id)
}

impl CaptionStyle {
    /// The style as a caption's title with no words, at `font_size` (the
    /// sheet's) times its own size.
    pub fn title(&self, font_size: f64) -> Title {
        let color = |[r, g, b, a]: [u8; 4]| Color { r, g, b, a };
        let highlight = (self.spoken_color.is_some()
            || self.spoken_plate.is_some()
            || self.spoken_scale.is_some())
        .then(|| WordHighlight {
            color: self.spoken_color.map(color),
            plate: self.spoken_plate.map(color),
            scale: self.spoken_scale,
        });
        Title {
            content: String::new(),
            font_family: self.font_family.to_owned(),
            font_size: font_size * self.size,
            font_weight: self.font_weight,
            color: color(self.color),
            stroke_color: self.outline.map_or(Color::BLACK, |(c, _)| color(c)),
            stroke_width: self.outline.map_or(0.0, |(_, width)| width),
            shadow: self.shadow,
            plate: self.plate.map(color),
            highlight,
            ..Title::default()
        }
    }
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
        };
        let stretch = Heard {
            words: vec![
                word(2.0, 2.5, "we"),
                word(3.0, 3.5, "went"),
                word(4.0, 5.0, "home."),
            ],
            ..heard(2.0, 5.0, "we went home.")
        };
        let cues = heard_cues(std::slice::from_ref(&stretch), 10.0, 2.0);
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
        let cues = heard_cues(&[corrected], 10.0, 2.0);
        let kept: Vec<(u32, u32)> = cues[0].times.iter().map(|w| (w.from, w.to)).collect();
        assert_eq!(kept, [(0, 2), (10, 15)]);
    }

    #[test]
    fn the_styles_are_six_and_each_is_a_caption_look() {
        assert_eq!(STYLES.len(), 6);
        assert_eq!(STYLES[0].id, "classic");
        let classic = caption_style("classic").expect("classic").title(0.05);
        assert!(classic.highlight.is_none() && classic.stroke_width > 0.0);
        let highlight = caption_style("highlight").expect("highlight").title(0.05);
        assert_eq!(
            highlight.highlight.and_then(|h| h.color),
            Some(Color::rgb(0xff, 0xd6, 0x0a))
        );
        let subtle = caption_style("subtle").expect("subtle").title(0.05);
        assert!(subtle.font_size < 0.05 && subtle.plate.is_some());
        assert!(
            caption_style("box")
                .expect("box")
                .title(0.05)
                .highlight
                .unwrap()
                .plate
                .is_some()
        );
        assert_eq!(
            caption_style("pop")
                .expect("pop")
                .title(0.05)
                .highlight
                .unwrap()
                .scale,
            Some(1.15)
        );
        assert!(caption_style("nope").is_none());
        for style in STYLES {
            assert!(style.name.starts_with("captionStyle."), "{}", style.id);
        }
    }

    #[test]
    fn a_stretch_with_no_words_is_left_out() {
        assert!(heard_cues(&[heard(0.0, 1.0, "   ")], 0.0, 1.0).is_empty());
        assert!(place_captions(Vec::new(), (0.0, 0.05), None).is_none());
    }

    /// Placed captions are one edit on one new caption lane, each a title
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
        assert_eq!(doc.model().lanes.len(), lanes + 1, "one new lane");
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
