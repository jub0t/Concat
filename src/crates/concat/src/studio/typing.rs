// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah
//! Typing on the picture: a title's words edited where they are drawn.
//!
//! A double-click on a title puts a caret between two of its letters. From
//! there it is a text field that happens to be the picture: a drag or a
//! held Shift selects, a double-click takes a word and a third press the
//! line, and the inspector's typography styles what is selected, as it does
//! for words selected in its own box.
//!
//! The keys, the clipboard, undo and an input method are a text field's,
//! which the stage keeps out of sight (stage-typing.slint). What it holds
//! comes here with every key, and what the pointer and the arrows do here
//! goes back to it: only the painter knows where a letter is and where a
//! line breaks, so everything that needs that is worked out from the
//! painter's own [`Lettering`].

use std::rc::Rc;
use std::time::{Duration, Instant};

use concat_text::{Lettering, word_at};

use super::stage::{at_playhead, shown_at};
use super::*;

/// How soon after a word was taken by a double-click a press takes the
/// whole line.
const THIRD_PRESS: Duration = Duration::from_millis(450);

/// The title being typed in on the picture, and the field's side of it.
pub struct Typing {
    /// The title, by id.
    clip: String,
    /// The words as the field holds them.
    text: String,
    /// The selection's fixed end and the caret, as bytes into `text`; the
    /// same place for a caret alone.
    anchor: usize,
    cursor: usize,
    /// What an input method is still composing at the caret: drawn with
    /// the words, and not yet among them.
    composing: String,
    /// Where across the lines Up and Down are aiming, while one follows
    /// another.
    column: Option<f32>,
    /// When a double-click last took a word.
    word_taken: Option<Instant>,
}

impl Typing {
    fn new(clip: String, text: String) -> Typing {
        Typing {
            clip,
            text,
            anchor: 0,
            cursor: 0,
            composing: String::new(),
            column: None,
            word_taken: None,
        }
    }

    /// The words as they are drawn: the field's, with what is being
    /// composed at the caret.
    fn drawn(&self) -> String {
        let at = self.cursor.min(self.text.len());
        [&self.text[..at], &self.composing, &self.text[at..]].concat()
    }

    /// A place among the field's words, among the drawn ones.
    fn drawn_at(&self, at: usize) -> usize {
        if at >= self.cursor {
            at + self.composing.len()
        } else {
            at
        }
    }

    /// A place among the drawn words, among the field's.
    fn typed_at(&self, at: usize) -> usize {
        let past = self.cursor + self.composing.len();
        if at <= self.cursor {
            at
        } else if at < past {
            self.cursor
        } else {
            (at - self.composing.len()).min(self.text.len())
        }
    }

    /// The caret at `at`, the selection reaching from where it was when
    /// `extend`.
    fn go(&mut self, at: usize, extend: bool) {
        self.cursor = at;
        if !extend {
            self.anchor = at;
        }
        self.column = None;
    }

    /// The caret `by` lines on, keeping to the column it started from.
    fn line(&mut self, letters: &Lettering, by: i32, extend: bool) {
        let at = self.drawn_at(self.cursor);
        let column = self.column.unwrap_or_else(|| letters.caret(at).0);
        self.go(self.typed_at(letters.moved(at, by, column)), extend);
        self.column = Some(column);
    }

    /// The caret at its line's start, or its end.
    fn line_end(&mut self, letters: &Lettering, end: bool, extend: bool) {
        let ends = letters.line_ends(self.drawn_at(self.cursor));
        self.go(self.typed_at(if end { ends.1 } else { ends.0 }), extend);
    }

    /// The word at `at` selected.
    fn take_word(&mut self, at: usize) {
        let word = word_at(&self.text, at);
        (self.anchor, self.cursor) = (word.start, word.end);
        self.column = None;
    }

    /// The whole of the line typed at `at` selected, wherever it wraps.
    fn take_line(&mut self, at: usize) {
        self.anchor = self.text[..at].rfind('\n').map_or(0, |brk| brk + 1);
        self.cursor = self.text[at..]
            .find('\n')
            .map_or(self.text.len(), |brk| at + brk);
        self.column = None;
    }
}

/// How a title's letters are put on the picture: the clip's own numbers at
/// the playhead, over the painter's places for them.
#[derive(Clone, Copy, Debug)]
struct Stance {
    frame: (f64, f64),
    /// The clip's middle, in frame pixels.
    middle: (f64, f64),
    /// Clockwise degrees.
    turn: f64,
    scale: f64,
    flip: (bool, bool),
}

impl Stance {
    /// A letter's place, as a fraction of the frame.
    fn place(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let x = if self.flip.0 { -x } else { x } * self.scale;
        let y = if self.flip.1 { -y } else { y } * self.scale;
        let (sin, cos) = self.turn.to_radians().sin_cos();
        (
            (self.middle.0 + x * cos - y * sin) / self.frame.0,
            (self.middle.1 + x * sin + y * cos) / self.frame.1,
        )
    }

    /// The place among the letters of a point of the frame.
    fn read(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let dx = x * self.frame.0 - self.middle.0;
        let dy = y * self.frame.1 - self.middle.1;
        let (sin, cos) = self.turn.to_radians().sin_cos();
        let scale = self.scale.max(1e-6);
        let x = (dx * cos + dy * sin) / scale;
        let y = (dy * cos - dx * sin) / scale;
        (
            if self.flip.0 { -x } else { x },
            if self.flip.1 { -y } else { y },
        )
    }

    /// One of the letters' boxes, as the stage draws it.
    fn span(
        &self,
        letters: &Lettering,
        (left, top, right, bottom): (f32, f32, f32, f32),
    ) -> StageSpanData {
        let corner = |x: f32, y: f32| {
            let (x, y) = self.place(letters.project((f64::from(x), f64::from(y))));
            (x as f32, y as f32)
        };
        let (tl_x, tl_y) = corner(left, top);
        let (tr_x, tr_y) = corner(right, top);
        let (br_x, br_y) = corner(right, bottom);
        let (bl_x, bl_y) = corner(left, bottom);
        StageSpanData {
            tl_x,
            tl_y,
            tr_x,
            tr_y,
            br_x,
            br_y,
            bl_x,
            bl_y,
            composing: false,
        }
    }
}

/// The letters worked out last, and what for: the title, the playhead and
/// the frame's size.
type Lettered = (Title, f32, (u32, u32), Rc<Lettering>);

/// The studio's side of typing on the picture.
#[derive(Default)]
pub struct TypingState {
    now: Option<Typing>,
    /// Changes whenever the field is to take what is here, and the keys.
    token: i32,
    letters: std::cell::RefCell<Option<Lettered>>,
}

impl Studio {
    /// The title being typed in on the picture. It holds only while that
    /// title is the one thing selected, under a playhead at rest, and on
    /// the monitor: whatever changes that ends it.
    pub fn typing(&self) -> Option<&Typing> {
        let typing = self.typing.now.as_ref()?;
        (self.source.is_none()
            && !self.playing
            && self.picking.is_none()
            && self.sole_selection().as_deref() == Some(typing.clip.as_str())
            && self
                .stage_clips()
                .iter()
                .any(|(id, clip)| *id == typing.clip && !self.lane_locked(clip.lane)))
        .then_some(typing)
    }

    /// Typing that no longer holds is over; see [`Studio::typing`]. After
    /// every callback, since anything may have ended it.
    pub fn settle_typing(&mut self) {
        if self.typing.now.is_some() && self.typing().is_none() {
            self.end_typing();
        }
    }

    /// The typing is over, and what was typed lands.
    pub fn end_typing(&mut self) {
        if self.typing.now.take().is_none() {
            return;
        }
        *self.typing.letters.borrow_mut() = None;
        self.words = None;
        self.flush_commit();
        // The title moves as it is animated to again.
        self.request_preview();
    }

    /// The typing is over and nothing of it is kept beyond what landed:
    /// the document changed under the words.
    pub(super) fn drop_typing(&mut self) {
        self.typing.now = None;
        *self.typing.letters.borrow_mut() = None;
    }

    /// The field is to take the words and the selection, and the keys.
    pub fn push_typing(&mut self) {
        if self.typing.now.is_some() {
            self.typing.token = self.typing.token.wrapping_add(1);
        }
    }

    /// A caret in the title `id`, where it was double-clicked.
    pub(super) fn begin_typing(&mut self, id: &str, x: f64, y: f64) {
        let Some(content) = self
            .clip(id)
            .and_then(doc_view::title)
            .map(|title| title.content.clone())
        else {
            return;
        };
        self.typing.now = Some(Typing::new(id.to_owned(), content));
        let at = self.typing_hit(x, y).unwrap_or(0);
        self.typing_go(|typing, _| typing.go(at, false));
        // Its letters stand still under the caret from here on.
        self.request_preview();
    }

    /// A press on the picture while a title is typed in: on the title, the
    /// caret goes there, or the selection reaches there when `extend`.
    /// False for a press anywhere else, which ends the typing.
    pub(super) fn typing_pressed(&mut self, x: f64, y: f64, extend: bool) -> bool {
        let Some(typing) = self.typing() else {
            self.settle_typing();
            return false;
        };
        let third = typing
            .word_taken
            .is_some_and(|taken| taken.elapsed() < THIRD_PRESS);
        let on_it = self
            .clip(&typing.clip)
            .is_some_and(|clip| self.stage_contains(clip, x, y));
        let hit = on_it.then(|| self.typing_hit(x, y)).flatten();
        let Some(at) = hit else {
            self.end_typing();
            return false;
        };
        if third && !extend {
            self.gesture = Gesture::None;
            self.typing_go(|typing, _| typing.take_line(at));
        } else {
            self.gesture = Gesture::StageWords;
            self.typing_go(|typing, _| typing.go(at, extend));
        }
        if let Some(typing) = self.typing.now.as_mut() {
            typing.word_taken = None;
        }
        true
    }

    /// The pointer moved with the press held: the selection reaches it.
    pub(super) fn typing_dragged(&mut self, x: f64, y: f64) {
        if let Some(at) = self.typing_hit(x, y) {
            self.typing_go(|typing, _| typing.go(at, true));
        }
    }

    /// A double-click on the title being typed in takes the word there.
    /// False when none is.
    pub(super) fn typing_double_pressed(&mut self, x: f64, y: f64) -> bool {
        if self.typing().is_none() {
            return false;
        }
        if let Some(at) = self.typing_hit(x, y) {
            self.gesture = Gesture::None;
            self.typing_go(|typing, _| typing.take_word(at));
            if let Some(typing) = self.typing.now.as_mut() {
                typing.word_taken = Some(Instant::now());
            }
        }
        true
    }

    /// The field's words changed under a key.
    pub fn typed(&mut self, text: &str, anchor: i32, cursor: i32) {
        if self.typing().is_none() {
            return;
        }
        if let Some(typing) = self.typing.now.as_mut() {
            typing.text = text.to_owned();
            typing.composing.clear();
            typing.anchor = byte_in(text, anchor);
            typing.cursor = byte_in(text, cursor);
            typing.column = None;
        }
        self.write_typing();
    }

    /// The field's caret or its selection moved.
    pub fn typing_moved(&mut self, anchor: i32, cursor: i32) {
        if let Some(typing) = self.typing.now.as_mut() {
            let anchor = byte_in(&typing.text, anchor);
            let cursor = byte_in(&typing.text, cursor);
            if (typing.anchor, typing.cursor) == (anchor, cursor) {
                return;
            }
            (typing.anchor, typing.cursor) = (anchor, cursor);
            typing.column = None;
        }
        self.style_typing();
    }

    /// An input method is composing `text` at the caret; empty when it has
    /// stopped.
    pub fn typing_composed(&mut self, text: &str) {
        if self.typing().is_none() {
            return;
        }
        match self.typing.now.as_mut() {
            Some(typing) if typing.composing != text => typing.composing = text.to_owned(),
            _ => return,
        }
        self.write_typing();
    }

    /// Up or Down: the caret `by` lines on, as the title is wrapped.
    pub fn typing_line(&mut self, by: i32, extend: bool) {
        self.typing_go(|typing, letters| typing.line(letters, by, extend));
    }

    /// Home or End: the caret at the end of its line, as it is wrapped.
    pub fn typing_line_end(&mut self, end: bool, extend: bool) {
        self.typing_go(|typing, letters| typing.line_end(letters, end, extend));
    }

    /// The field lost the keys: what was typed lands as one step. Not when
    /// it is about to be handed them back, `token` being an earlier one.
    pub fn typing_rested(&mut self, token: i32) {
        if token == self.typing.token {
            self.flush_commit();
        }
    }

    /// Moves the caret, and has the field and the typography follow.
    fn typing_go(&mut self, step: impl FnOnce(&mut Typing, &Lettering)) {
        let Some((letters, _)) = self.typing_letters() else {
            return;
        };
        if let Some(typing) = self.typing.now.as_mut() {
            step(typing, &letters);
        }
        self.style_typing();
        self.push_typing();
    }

    /// The words as drawn, onto the title.
    fn write_typing(&mut self) {
        let Some((drawn, caret)) = self
            .typing
            .now
            .as_ref()
            .map(|typing| (typing.drawn(), typing.drawn_at(typing.cursor)))
        else {
            return;
        };
        self.clip_set_words(&drawn, caret as i32);
        self.style_typing();
    }

    /// The selected characters are what the typography styles.
    fn style_typing(&mut self) {
        if let Some((anchor, cursor)) = self.typing.now.as_ref().map(|typing| {
            (
                typing.drawn_at(typing.anchor),
                typing.drawn_at(typing.cursor),
            )
        }) {
            self.select_words(anchor as i32, cursor as i32);
        }
    }

    /// The place among the field's words nearest a point of the frame.
    fn typing_hit(&self, x: f64, y: f64) -> Option<usize> {
        let (letters, stance) = self.typing_letters()?;
        let (x, y) = letters.unproject(stance.read((x, y)));
        let typing = self.typing.now.as_ref()?;
        Some(typing.typed_at(letters.hit(x as f32, y as f32)))
    }

    /// Where the letters of the title being typed in stand, and how they
    /// are put on the picture.
    fn typing_letters(&self) -> Option<(Rc<Lettering>, Stance)> {
        let typing = self.typing()?;
        let clip = self.clip(&typing.clip)?;
        let title = doc_view::title(clip)?;
        let size = self.output_size();
        let at = at_playhead(clip, self.playhead);
        let stance = Stance {
            frame: (f64::from(size.0.max(1)), f64::from(size.1.max(1))),
            middle: (
                (0.5 + shown_at(clip, KeyProperty::OffsetX, at)) * f64::from(size.0),
                (0.5 + shown_at(clip, KeyProperty::OffsetY, at)) * f64::from(size.1),
            ),
            turn: shown_at(clip, KeyProperty::Rotation, at),
            scale: shown_at(clip, KeyProperty::Scale, at),
            flip: (clip.picture.flip_h, clip.picture.flip_v),
        };
        let mut held = self.typing.letters.borrow_mut();
        if let Some((for_title, for_time, for_size, letters)) = held.as_ref()
            && for_title == title
            && *for_time == self.playhead
            && *for_size == size
        {
            return Some((Rc::clone(letters), stance));
        }
        let into = f64::from(self.playhead) - doc_view::start_s(clip);
        let id = doc_view::parse::<ItemId>(&typing.clip)?;
        let letters = self
            .host
            .titles
            .lettering(self.doc(), id, into, size.0, size.1)?;
        let letters = Rc::new(letters);
        *held = Some((title.clone(), self.playhead, size, Rc::clone(&letters)));
        Some((letters, stance))
    }

    /// What the stage draws of the typing and what its field holds, and the
    /// boxes over the selected characters and under the composed ones.
    pub(super) fn typing_shown(&self) -> (StageTypingData, Vec<StageSpanData>) {
        let Some(((letters, stance), typing)) = self.typing_letters().zip(self.typing.now.as_ref())
        else {
            return Default::default();
        };
        let (from, to) = (
            typing.anchor.min(typing.cursor),
            typing.anchor.max(typing.cursor),
        );
        let mut spans: Vec<StageSpanData> = letters
            .boxes(typing.drawn_at(from), typing.drawn_at(to))
            .into_iter()
            .filter(|_| from < to)
            .map(|span| stance.span(&letters, span))
            .collect();
        if !typing.composing.is_empty() {
            let end = typing.cursor + typing.composing.len();
            spans.extend(
                letters
                    .boxes(typing.cursor, end)
                    .into_iter()
                    .map(|span| StageSpanData {
                        composing: true,
                        ..stance.span(&letters, span)
                    }),
            );
        }
        let (x, top, bottom) = letters.caret(typing.drawn_at(typing.cursor));
        let caret = stance.span(&letters, (x, top, x, bottom));
        let dx = (caret.bl_x - caret.tl_x) * stance.frame.0 as f32;
        let dy = (caret.bl_y - caret.tl_y) * stance.frame.1 as f32;
        let mark = self
            .clip(&typing.clip)
            .map(|clip| self.footprint(clip))
            .unwrap_or(Footprint {
                cx: 0.0,
                cy: 0.0,
                w: 0.0,
                h: 0.0,
                rotation: 0.0,
            });
        let data = StageTypingData {
            live: true,
            token: self.typing.token,
            text: typing.text.as_str().into(),
            anchor: typing.anchor as i32,
            cursor: typing.cursor as i32,
            caret: from == to,
            caret_x: (caret.tl_x + caret.bl_x) * 0.5,
            caret_y: (caret.tl_y + caret.bl_y) * 0.5,
            caret_h: dx.hypot(dy) / stance.frame.1 as f32,
            caret_turn: (-dx).atan2(dy).to_degrees(),
            cx: mark.cx as f32,
            cy: mark.cy as f32,
            w: mark.w as f32,
            h: mark.h as f32,
            rotation: stance.turn as f32,
        };
        (data, spans)
    }

    /// Whether a flattened clip is the title being typed in, which is
    /// drawn at rest: an entrance half played, or a fade, would have the
    /// letters away from the caret, or not there to be typed among.
    pub(super) fn typing_rests(&self) -> Option<impl Fn(&concat_export::ExportClip) -> bool> {
        let clip = self.clip(&self.typing()?.clip)?;
        let doc = self.doc();
        let sequence = doc_view::showing(doc)?;
        let track = doc
            .lanes
            .index()
            .of(sequence)
            .position(|(lane, _)| lane == clip.lane)?;
        let start = doc_view::start_s(clip);
        let end = start + doc_view::len_s(clip);
        Some(move |flat: &concat_export::ExportClip| {
            flat.track == track
                && flat.start >= start - 1e-6
                && flat.start + flat.duration <= end + 1e-6
        })
    }
}

/// A text field's byte offset, held to `text` and to a whole character.
fn byte_in(text: &str, at: i32) -> usize {
    let mut at = usize::try_from(at).unwrap_or(0).min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;
    use concat_text::{Align, Fonts, TitleStyle};

    fn letters(content: &str) -> Lettering {
        let style = TitleStyle {
            content: content.to_owned(),
            font_family: "Hanken Grotesk".to_owned(),
            font_size: 0.1,
            font_weight: 600.0,
            italic: false,
            underline: false,
            strikethrough: false,
            color: "#ffffff".to_owned(),
            align: Align::Left,
            stroke_width: 0.0,
            stroke_color: String::new(),
            shadow: false,
            background: String::new(),
            background_radius: 0.0,
            background_padding_x: 0.0,
            background_padding_y: 0.0,
            line_height: 1.2,
            tracking: 0.0,
            max_width: 0.0,
            max_height: 0.0,
            corners: None,
            runs: Vec::new(),
            finish: None,
        };
        concat_text::lettering(&Fonts::bundled(), &style, 640, 360).expect("laid out")
    }

    fn typing(text: &str) -> Typing {
        Typing::new("title".to_owned(), text.to_owned())
    }

    #[test]
    fn a_point_on_a_turned_title_is_read_back_where_it_was_placed() {
        for flip in [(false, false), (true, false), (true, true)] {
            let stance = Stance {
                frame: (1080.0, 1920.0),
                middle: (300.0, 1500.0),
                turn: 37.0,
                scale: 1.8,
                flip,
            };
            let (x, y) = stance.read(stance.place((-41.0, 17.0)));
            assert!((x + 41.0).abs() < 1e-6 && (y - 17.0).abs() < 1e-6);
        }
    }

    #[test]
    fn shift_reaches_and_a_plain_move_lets_go() {
        let text = "one two\nthree";
        let (letters, mut typing) = (letters(text), typing(text));
        typing.go(4, false);
        typing.line_end(&letters, true, true);
        assert_eq!((typing.anchor, typing.cursor), (4, 7));
        typing.line(&letters, 1, true);
        assert_eq!(typing.anchor, 4);
        assert!(typing.cursor > 8);
        typing.line_end(&letters, false, false);
        assert_eq!((typing.anchor, typing.cursor), (8, 8));
    }

    /// Up and Down through a short line come out in the column they went
    /// in at; any other move forgets it.
    #[test]
    fn a_column_is_kept_through_a_short_line() {
        let text = "wide words\nw\nwide words";
        let (letters, mut typing) = (letters(text), typing(text));
        typing.go(7, false);
        typing.line(&letters, 1, false);
        assert_eq!(typing.cursor, 12);
        typing.line(&letters, 1, false);
        assert_eq!(typing.cursor, 20);
    }

    #[test]
    fn a_word_then_its_line_are_taken() {
        let mut typing = typing("a big cat\nsat");
        typing.take_word(3);
        assert_eq!((typing.anchor, typing.cursor), (2, 5));
        typing.take_line(3);
        assert_eq!((typing.anchor, typing.cursor), (0, 9));
        typing.take_line(11);
        assert_eq!((typing.anchor, typing.cursor), (10, 13));
    }

    /// Text being composed is drawn at the caret, and no place is counted
    /// among it.
    #[test]
    fn composed_text_is_drawn_and_not_counted() {
        let mut typing = typing("ab");
        typing.go(1, false);
        typing.composing = "\u{304b}\u{306a}".to_owned();
        assert_eq!(typing.drawn(), "a\u{304b}\u{306a}b");
        assert_eq!(typing.drawn_at(1), 7);
        assert_eq!(
            [0, 1, 4, 7, 8].map(|at| typing.typed_at(at)),
            [0, 1, 1, 1, 2]
        );
    }

    #[test]
    fn an_offset_is_held_to_whole_characters() {
        assert_eq!(byte_in("a\u{e9}b", 2), 1);
        assert_eq!(byte_in("ab", 9), 2);
        assert_eq!(byte_in("ab", -1), 0);
    }
}
